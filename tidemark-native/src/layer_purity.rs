//! Layer purity, enforced on every `cargo test`.
//!
//! Four rules from the migration plan §3.3:
//! 1. `model/` may not touch `gpui`, `windows`, filesystem, process, network,
//!    threads, `reqwest`, or `tokio`.
//! 2. `model/`, `platform/`, and `services/` may not reach into `ui/`.
//! 3. `ui/` may not reach `services/` or `platform/`; `app.rs` holds the typed
//!    facades.
//! 4. Raw `windows::` calls live only in `platform/`, and `std::process` only in
//!    `services/` and `platform/`.

use std::fs;
use std::path::{Path, PathBuf};

const MODEL_FORBIDDEN: &[&str] = &[
    "gpui",
    "windows",
    "std::fs",
    "std::process",
    "std::net",
    "std::thread",
    "reqwest",
    "tokio",
];

/// Reports every purity violation in one file. Paths are crate-relative, e.g.
/// `src/model/layout.rs`, and each message carries the 1-based line.
pub fn check_source_purity(rel_path: &str, content: &str) -> Vec<String> {
    let normalized = rel_path.replace('\\', "/");
    let rel = normalized
        .strip_prefix("src/")
        .unwrap_or(&normalized)
        .to_string();

    // `main.rs` is the composition root (it owns `process::exit`), and this file
    // inevitably quotes the forbidden tokens in its own rule table.
    if rel == "main.rs" || rel == "layer_purity.rs" {
        return Vec::new();
    }

    let in_model = rel.starts_with("model/");
    let in_platform = rel.starts_with("platform/");
    let in_services = rel.starts_with("services/");
    let in_ui = rel.starts_with("ui/");

    let mut violations = Vec::new();
    for (index, line) in content.lines().enumerate() {
        let code = line.split("//").next().unwrap_or(line);
        if code.trim().is_empty() {
            continue;
        }
        let location = format!("{normalized}:{}", index + 1);
        let mut record = |detail: &str| violations.push(format!("{location}: {detail}"));

        if in_model {
            for token in MODEL_FORBIDDEN {
                if code.contains(token) {
                    record(&format!("model layer must not reference {token}"));
                }
            }
        }

        if (in_model || in_platform || in_services) && code.contains("crate::ui") {
            record("only app/main may depend on ui");
        }

        if in_ui {
            if code.contains("crate::services") {
                record("ui must use a typed facade, not services");
            }
            if code.contains("crate::platform") {
                record("ui must use a typed facade, not platform");
            }
        }

        if !in_platform && code.contains("windows::") {
            record("raw Win32 calls belong to platform/");
        }
        if !in_platform && !in_services && code.contains("std::process") {
            record("process spawning belongs to services/ or platform/");
        }
    }
    violations
}

fn rust_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = fs::read_dir(root) else {
        return files;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(rust_files(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
    files
}

#[test]
fn layer_purity() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = rust_files(&src);
    files.sort();

    let mut violations = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&src)
            .expect("file lives under src/")
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(content) = fs::read_to_string(&file) else {
            continue;
        };
        violations.extend(check_source_purity(&format!("src/{rel}"), &content));
    }

    assert!(
        violations.is_empty(),
        "layer purity violations:\n{}",
        violations.join("\n")
    );
}

#[test]
fn layer_purity_rejects_gpui_in_model() {
    let violations = check_source_purity(
        "src/model/planted.rs",
        "use gpui::div;\n\npub fn planted() {}\n",
    );
    assert!(
        violations
            .iter()
            .any(|line| line.contains("src/model/planted.rs:1") && line.contains("gpui")),
        "planted gpui import in model/ must fail: {violations:?}"
    );

    // Platform may use raw Win32; ui may not reach platform; services may not
    // reach ui.
    assert!(check_source_purity(
        "src/platform/planted.rs",
        "use windows::Win32::Foundation::HWND;\n"
    )
    .is_empty());
    assert!(!check_source_purity("src/ui/planted.rs", "use crate::platform::window;\n").is_empty());
    assert!(!check_source_purity(
        "src/services/planted.rs",
        "use crate::ui::taskbar::TaskbarPill;\n"
    )
    .is_empty());
}
