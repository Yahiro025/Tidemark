//! Retention for the backup executables kept beside Bloom's live exe.
//!
//! Every release leaves a copy in `%LOCALAPPDATA%\bloom\`:
//! `bloom.exe.bak`, `bloom.exe.bak-<stamp>`, `bloom.exe.before-<slug>.bak`,
//! `bloom-<slug>-<stamp>.exe` and its `.exe.bak` form. Without a cap the folder
//! grows without bound, so prune keeps only the newest few.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How many backup executables are kept by default.
pub const DEFAULT_KEEP_NEWEST: usize = 5;

/// True for the backup executable names observed in `%LOCALAPPDATA%\bloom\`.
/// The live `bloom.exe` and anything that is not one of these is never matched.
fn is_backup_executable(file_name: &str) -> bool {
    let name = file_name.to_ascii_lowercase();
    if name == "bloom.exe" {
        return false;
    }
    if name == "bloom.exe.bak"
        || name.starts_with("bloom.exe.bak-")
        || (name.starts_with("bloom.exe.before-") && name.ends_with(".bak"))
    {
        return true;
    }
    name.starts_with("bloom-") && name.contains(".exe")
}

/// Removes all but the `keep_newest` most recently modified backup executables
/// in `dir`, and returns how many were removed. `bloom.exe`, directories such as
/// `EBWebView`, and every other file are left untouched.
pub fn prune_backup_executables(dir: &Path, keep_newest: usize) -> std::io::Result<usize> {
    let mut backups: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !is_backup_executable(&name) {
            continue;
        }
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        backups.push((modified, entry.path()));
    }
    if backups.len() <= keep_newest {
        return Ok(0);
    }
    // Newest first. The name breaks ties so the kept set is deterministic even
    // when a copy tool lands several files in the same clock tick.
    backups.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.file_name().cmp(&a.1.file_name()))
    });

    let mut removed = 0;
    for (_, path) in backups.into_iter().skip(keep_newest) {
        match std::fs::remove_file(&path) {
            Ok(()) => removed += 1,
            // A concurrent prune may have taken it already.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => eprintln!("Could not prune {}: {err}", path.display()),
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("bloom-{tag}-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn backup_retention_keeps_newest_and_never_deletes_live_exe() {
        let dir = temp_dir("backup-retention");
        std::fs::create_dir_all(dir.join("EBWebView")).unwrap();
        std::fs::write(dir.join("bloom.exe"), b"live").unwrap();

        // 61 backups across every observed name shape, each with its own
        // modification time so "newest" is unambiguous.
        let mut expected_newest = Vec::new();
        for i in 0..61u64 {
            let name = match i % 3 {
                0 => format!("bloom-pre-{i:02}-20261130.exe"),
                1 => format!("bloom.exe.bak-20261130-{i:02}"),
                _ => format!("bloom.exe.before-{i:02}.bak"),
            };
            let path = dir.join(&name);
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(1_000 + i))
                .unwrap();
            if i >= 56 {
                expected_newest.push(path);
            }
        }

        let removed = prune_backup_executables(&dir, DEFAULT_KEEP_NEWEST).unwrap();
        assert_eq!(removed, 56);

        assert!(dir.join("bloom.exe").exists(), "live exe must survive");
        assert!(dir.join("EBWebView").is_dir(), "webview data must survive");
        for path in &expected_newest {
            assert!(path.exists(), "{} must be kept", path.display());
        }
        let remaining = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry.path().is_file()
                    && !entry
                        .file_name()
                        .to_string_lossy()
                        .eq_ignore_ascii_case("bloom.exe")
            })
            .count();
        assert_eq!(remaining, 5, "only the newest five backups remain");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
