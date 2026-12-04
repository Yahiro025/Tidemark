//! P14 Rust-only gates: the repository has one language and one quota roster.
//!
//! These are tree and text gates. They fail on the day a Go file, a Go module,
//! a Go toolchain invocation, or a second roster source reappears. The saved
//! parity fixtures stay: they are the golden contract, not build inputs.

use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("tidemark-native lives inside the repository")
        .to_path_buf()
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

/// Every file under `dir`, skipping version control and build output.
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
fn no_go_files_remain() {
    let root = repo_root();
    let mut files = Vec::new();
    collect(&root, &mut files);
    assert!(
        files.len() > 100,
        "the walk must cover the repository, found {} files",
        files.len()
    );

    let mut offenders = Vec::new();
    for path in &files {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let is_go_module = matches!(name, "go.mod" | "go.sum");
        let is_go_source = name.ends_with(".go");
        if is_go_module || is_go_source {
            offenders.push(
                path.strip_prefix(&root)
                    .unwrap_or(path)
                    .display()
                    .to_string(),
            );
        }
    }
    assert!(
        offenders.is_empty(),
        "the repository must contain no Go source or module files, found:\n{}",
        offenders.join("\n")
    );
}

/// True when `text` calls `needle` as a command. A plain substring test would
/// also match `cargo test` and `cargo build`, whose tails spell two of these.
fn calls(text: &str, needle: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.match_indices(needle).any(|(at, _)| {
        at == 0
            || !lower[..at]
                .chars()
                .next_back()
                .is_some_and(|prev| prev.is_ascii_alphanumeric() || prev == '_' || prev == '-')
    })
}

#[test]
fn no_go_toolchain_reference() {
    let root = repo_root();
    const BANNED: [&str; 4] = ["setup-go", "go test", "go vet", "go build"];

    let mut scanned = vec![
        root.join(".github/workflows/ci.yml"),
        root.join("AGENTS.md"),
        root.join("tidemark/AGENTS.md"),
        root.join("tidemark/RELEASE_CHECKLIST.md"),
    ];
    for dir in ["tidemark-native/scripts", "tidemark/scripts", "scripts"] {
        let mut found = Vec::new();
        collect(&root.join(dir), &mut found);
        scanned.extend(found);
    }

    let mut offenders = Vec::new();
    for path in &scanned {
        let text = read(path);
        for (index, line) in text.lines().enumerate() {
            for needle in BANNED {
                if calls(line, needle) {
                    offenders.push(format!(
                        "{}:{}: {needle:?} in {:?}",
                        path.strip_prefix(&root).unwrap_or(path).display(),
                        index + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "CI, docs, and scripts must not call a Go toolchain:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn package_script_stages_rust_tidemark_quota_not_go() {
    let root = repo_root();
    let script = read(&root.join("tidemark-native/scripts/package-release.ps1"));
    for required in [
        "crates\\tidemark-quota",
        "tidemark-quota.exe",
        "ATTRIBUTION.md",
    ] {
        assert!(
            script.contains(required),
            "package-release.ps1 must reference {required:?}"
        );
    }
    assert!(
        !calls(&script, "go build"),
        "package-release.ps1 must not build the deleted Go helper"
    );
    assert!(
        script.contains("%LOCALAPPDATA%\\com.sehaz.tidemark\\tidemark-quota.exe"),
        "package-release.ps1 must document the in-place hook-binary replacement"
    );
    for preserved in ["EBWebView", "settings.json"] {
        assert!(
            script.contains(preserved),
            "package-release.ps1 must keep the {preserved:?} rollback path"
        );
    }
}

#[test]
fn roster_has_one_rust_source_of_truth_integration() {
    assert_eq!(
        tidemark_native::model::quota::QUOTA_AGENT_IDS,
        tidemark_quota::roster::ITEM_ALL,
        "the notch roster and the poller roster must stay one Rust list"
    );
}
