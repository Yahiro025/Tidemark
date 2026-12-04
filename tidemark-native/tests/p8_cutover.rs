//! P8 cutover gates: the repository ships the native app and the Rust quota
//! crate, and nothing that needs Tauri, a bundler, or a WebView2 runtime.
//!
//! These are text gates, not build gates. They fail on the day someone
//! reintroduces a dead reference, a Bun step, or an installer manifest that
//! forgets the quota helper or the rollback paths.

use std::fs;
use std::path::{Path, PathBuf};

/// Tokens that only ever appear in the deleted 3.11 shell. A line that also
/// mentions `EBWebView` or `3.11` is a rollback or preservation note and is
/// allowed, because that history is exactly what keeps a downgrade possible.
const BANNED: [&str; 4] = ["@tauri-apps", "tauri::", "src-tauri", "tauri-plugin"];
const ROLLBACK_MARKERS: [&str; 2] = ["ebwebview", "3.11"];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("tidemark-native lives inside the repository")
        .to_path_buf()
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

/// Every text file under `dir`, skipping build output and version control.
fn collect(dir: &Path, found: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|err| panic!("read {}: {err}", dir.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|err| panic!("entry in {}: {err}", dir.display()));
        let path = entry.path();
        if path.is_dir() {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if matches!(name, "target" | "node_modules" | ".git") {
                continue;
            }
            collect(&path, found);
        } else if path.is_file() {
            found.push(path);
        }
    }
}

#[test]
fn no_tauri_or_webview_references() {
    let root = repo_root();
    let mut scanned: Vec<PathBuf> = Vec::new();
    for dir in [
        "tidemark-native/src",
        "tidemark-native/scripts",
        "tidemark/scripts",
    ] {
        collect(&root.join(dir), &mut scanned);
    }
    for file in [
        ".github/workflows/ci.yml",
        "tidemark/AGENTS.md",
        "AGENTS.md",
        "tidemark/SETTINGS.md",
    ] {
        scanned.push(root.join(file));
    }
    assert!(
        scanned.len() > 20,
        "the scan must cover the shipped tree, found {} files",
        scanned.len()
    );

    let mut offenders = Vec::new();
    for path in &scanned {
        let text = read(path);
        for (index, line) in text.lines().enumerate() {
            let lower = line.to_ascii_lowercase();
            if ROLLBACK_MARKERS.iter().any(|marker| lower.contains(marker)) {
                continue;
            }
            for token in BANNED {
                if lower.contains(token) {
                    offenders.push(format!(
                        "{}:{}: {token} in {:?}",
                        path.display(),
                        index + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "shipped code, scripts, or docs still reference the deleted Tauri shell:\n{}",
        offenders.join("\n")
    );

    // The cutover itself: the deleted surfaces must stay deleted.
    for gone in [
        "tidemark/src-tauri",
        "tidemark/src",
        "tidemark/e2e",
        "tidemark/package.json",
        "tidemark/bun.lock",
        "tidemark/vite.config.ts",
        "tidemark/playwright.config.ts",
    ] {
        assert!(!root.join(gone).exists(), "{gone} must stay deleted by P8");
    }
}

#[test]
fn ci_has_no_bun_vite_playwright() {
    let root = repo_root();
    let ci = read(&root.join(".github/workflows/ci.yml"));
    let lower = ci.to_ascii_lowercase();
    for banned in ["setup-bun", "bun ", "vite", "playwright"] {
        assert!(
            !lower.contains(banned),
            ".github/workflows/ci.yml still runs {banned:?}"
        );
    }
    for required in [
        "crates/tidemark-quota",
        "tidemark-native",
        "cargo fmt",
        "cargo check --locked",
        "cargo clippy --locked --all-targets",
        "cargo test --locked",
    ] {
        assert!(
            lower.contains(required),
            ".github/workflows/ci.yml is missing the {required:?} gate"
        );
    }
}

#[test]
fn installer_manifest_lists_native_binary_and_helper() {
    let root = repo_root();
    let script = read(&root.join("tidemark-native/scripts/package-release.ps1"));
    for required in [
        "tidemark.exe",
        "tidemark-quota.exe",
        "crates\\tidemark-quota",
        "EBWebView",
        "settings.json",
    ] {
        assert!(
            script.contains(required),
            "package-release.ps1 must mention {required:?}"
        );
    }
    assert!(
        !script.contains("./cmd/quota-service"),
        "package-release.ps1 must stage the Rust quota binary, not the deleted Go tree"
    );
}

#[test]
fn licenses_include_marks_attribution() {
    let root = repo_root();
    let attribution = root.join("tidemark-native/assets/marks/ATTRIBUTION.md");
    let license = root.join("tidemark/LICENSE");
    assert!(
        attribution.is_file(),
        "missing marks attribution at {}",
        attribution.display()
    );
    assert!(
        license.is_file(),
        "missing license at {}",
        license.display()
    );
    assert!(
        !read(&attribution).trim().is_empty(),
        "marks attribution must name every bundled asset"
    );

    let script = read(&root.join("tidemark-native/scripts/package-release.ps1"));
    for required in ["ATTRIBUTION.md", "assets\\marks", "LICENSE"] {
        assert!(
            script.contains(required),
            "package-release.ps1 must ship {required:?}"
        );
    }
}
