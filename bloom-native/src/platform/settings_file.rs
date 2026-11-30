//! The settings file: its path, its load rules, its atomic write, and its
//! external-change watcher.
//!
//! Load rules mirror `bloom/src-tauri/src/utils.rs:862`:
//! - a missing file means defaults and is not written back;
//! - a corrupt or truncated file means defaults plus a reported error, and the
//!   bytes stay on disk untouched so the next save cannot destroy preferences
//!   that a user could still repair by hand.
//!
//! Writes go through a sibling temp file, `sync_all`, then a rename, so a
//! crash leaves either the old file or the new one, never half of each.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use anyhow::{anyhow, Result};

use crate::model::settings::Settings;

/// `%APPDATA%\com.sehaz.bloom\settings.json`, the file 3.11 watches.
pub fn default_settings_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("com.sehaz.bloom")
            .join("settings.json"),
    )
}

/// What a load produced. `dirty` marks the one case where the in-memory values
/// are newer than the disk: the file was absent, so a later user edit must
/// create it. A corrupt file never sets `dirty`, which is what keeps the bad
/// bytes from being overwritten by a background save.
#[derive(Clone, Debug)]
pub struct LoadOutcome {
    pub settings: Settings,
    pub error: Option<String>,
    pub dirty: bool,
}

pub fn load_default() -> LoadOutcome {
    match default_settings_path() {
        Some(path) => load_at(&path),
        None => LoadOutcome {
            settings: Settings::default(),
            error: Some("APPDATA is not set".to_string()),
            dirty: false,
        },
    }
}

pub fn load_at(path: &Path) -> LoadOutcome {
    match fs::read_to_string(path) {
        Ok(raw) => match Settings::from_json_str(&raw) {
            Ok(settings) => LoadOutcome {
                settings,
                error: None,
                dirty: false,
            },
            Err(error) => LoadOutcome {
                settings: Settings::default(),
                error: Some(format!("Invalid settings file: {error}")),
                dirty: false,
            },
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => LoadOutcome {
            settings: Settings::default(),
            error: None,
            dirty: true,
        },
        Err(error) => LoadOutcome {
            settings: Settings::default(),
            error: Some(format!("Could not read settings file: {error}")),
            dirty: false,
        },
    }
}

pub fn save_atomic(path: &Path, settings: &Settings) -> Result<()> {
    let mut bytes = settings.to_json_string_pretty().into_bytes();
    bytes.push(b'\n');
    atomic_write_bytes_with_hook(path, &bytes, || Ok(()))
}

/// The write path with a seam for tests: `before_rename` runs after the temp
/// file is complete and synced, so a failing hook simulates a crash exactly at
/// the one moment the old file must still win.
pub(crate) fn atomic_write_bytes_with_hook<F>(
    path: &Path,
    bytes: &[u8],
    before_rename: F,
) -> Result<()>
where
    F: FnOnce() -> Result<()>,
{
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| anyhow!("could not create {}: {error}", parent.display()))?;
    }

    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("settings.json");
    let temp = path.with_file_name(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));

    let written = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(anyhow!("could not write {}: {error}", temp.display()));
    }

    if let Err(error) = before_rename() {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }

    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(anyhow!("could not replace {}: {error}", path.display()));
    }

    if let Some(stamp) = stamp(path) {
        self_writes().lock().unwrap().insert(path_key(path), stamp);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn stamp(path: &Path) -> Option<FileStamp> {
    let metadata = fs::metadata(path).ok()?;
    Some(FileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// Stamps written by this process, so the watcher does not echo our own save
/// back as an external change.
fn self_writes() -> &'static Mutex<HashMap<PathBuf, FileStamp>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, FileStamp>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn path_key(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn is_self_write(path: &Path, observed: FileStamp) -> bool {
    self_writes()
        .lock()
        .ok()
        .and_then(|registry| registry.get(&path_key(path)).copied())
        .is_some_and(|recorded| recorded == observed)
}

/// The stateful half of the watcher, without a thread, so change detection is
/// testable. `poll` returns settings only for an external, readable change.
pub struct SettingsWatch {
    path: PathBuf,
    last: Option<FileStamp>,
}

impl SettingsWatch {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let last = stamp(&path);
        SettingsWatch { path, last }
    }

    /// `None` means nothing changed, the change was ours, or the file is
    /// unreadable right now (a corrupt edit still waits for a human).
    pub fn poll(&mut self) -> Option<Settings> {
        let observed = stamp(&self.path);
        if observed == self.last {
            return None;
        }
        self.last = observed;
        let observed = observed?;
        if is_self_write(&self.path, observed) {
            return None;
        }
        let outcome = load_at(&self.path);
        if outcome.error.is_some() {
            return None;
        }
        Some(outcome.settings)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// A lightweight polling watcher. `ReadDirectoryChangesW` would also work, but
/// the real 3.11 app re-reads on a timer and settings edits are rare, so a
/// stamp poll keeps this module free of Win32 state and testable.
pub struct SettingsWatcher {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl SettingsWatcher {
    pub fn start<F>(path: impl Into<PathBuf>, interval: Duration, mut on_change: F) -> Self
    where
        F: FnMut(Settings) + Send + 'static,
    {
        let path = path.into();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("settings-watch".to_string())
            .spawn(move || {
                let mut watch = SettingsWatch::new(path);
                while !thread_stop.load(Ordering::SeqCst) {
                    std::thread::sleep(interval);
                    if thread_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Some(settings) = watch.poll() {
                        on_change(settings);
                    }
                }
            })
            .ok();
        SettingsWatcher { stop, handle }
    }

    /// Stops the thread and waits for it. Joining takes at most one interval.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SettingsWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::notch::NotchMode;
    use crate::model::settings::KNOWN_KEYS;
    use serde_json::{json, Value};
    use std::sync::atomic::AtomicU64;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "bloom-settings-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).expect("temp dir");
            TempDir { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("settings")
            .join(name)
    }

    fn stray_temp_files(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .expect("read temp dir")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".tmp-"))
            .collect()
    }

    #[test]
    fn settings_round_trip_preserves_unknown_keys() {
        let raw = fs::read_to_string(fixture("unknown_keys.json")).expect("unknown fixture");
        let original = Settings::from_json_str(&raw).expect("fixture parses");

        let dir = TempDir::new("round-trip");
        let path = dir.path().join("settings.json");
        save_atomic(&path, &original).expect("save");

        let outcome = load_at(&path);
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        let reloaded = outcome.settings;
        assert_eq!(reloaded, original, "typed values survive");

        let value = reloaded.to_json_value();
        let object = value.as_object().expect("object");
        assert_eq!(object.len(), 44, "41 known plus 3 unknown keys");

        let source: Value = serde_json::from_str(&raw).expect("source json");
        for (key, expected) in source.as_object().expect("source object") {
            assert_eq!(object.get(key), Some(expected), "changed value for {key}");
        }

        // The extras kept the non-string forms verbatim.
        assert_eq!(
            reloaded.extras.get("bloom-weather-cached-temp"),
            Some(&json!(22))
        );
        assert_eq!(
            reloaded.extras.get("bloom-extension-config"),
            Some(&json!({"enabled": true, "slots": [1, 2]}))
        );
    }

    #[test]
    fn settings_corrupt_file_falls_back_to_defaults_without_overwrite() {
        let bytes = fs::read(fixture("corrupt.json")).expect("corrupt fixture");
        let dir = TempDir::new("corrupt");
        let path = dir.path().join("settings.json");
        fs::write(&path, &bytes).expect("seed corrupt file");

        let outcome = load_at(&path);
        assert_eq!(outcome.settings, Settings::default());
        let error = outcome.error.expect("corrupt file reports an error");
        assert!(error.contains("Invalid settings file"), "{error}");
        assert!(!outcome.dirty, "a corrupt file must not be marked for save");

        assert_eq!(
            fs::read(&path).expect("re-read"),
            bytes,
            "file bytes untouched"
        );
    }

    #[test]
    fn settings_atomic_write_leaves_no_partial_file() {
        let dir = TempDir::new("atomic");
        let path = dir.path().join("settings.json");
        let original = Settings {
            scale: 1.1,
            ..Settings::default()
        };
        save_atomic(&path, &original).expect("first save");
        let before = fs::read(&path).expect("read original");

        let replacement = Settings {
            scale: 1.2,
            ..Settings::default()
        };
        let mut bytes = replacement.to_json_string_pretty().into_bytes();
        bytes.push(b'\n');

        let error = atomic_write_bytes_with_hook(&path, &bytes, || Err(anyhow!("simulated crash")))
            .expect_err("hook failure must fail the write");
        assert!(error.to_string().contains("simulated crash"));

        assert_eq!(
            fs::read(&path).expect("re-read"),
            before,
            "previous file bytes stay intact"
        );
        assert_eq!(load_at(&path).settings, original);
        assert!(
            stray_temp_files(dir.path()).is_empty(),
            "leftover temp files: {:?}",
            stray_temp_files(dir.path())
        );
    }

    #[test]
    fn settings_missing_file_loads_defaults_without_writing() {
        let dir = TempDir::new("missing");
        let path = dir.path().join("settings.json");

        let outcome = load_at(&path);
        assert_eq!(outcome.settings, Settings::default());
        assert!(outcome.error.is_none());
        assert!(outcome.dirty, "a missing file is the one save-needed case");
        assert!(!path.exists(), "load must not create the file");
    }

    #[test]
    fn settings_real_fixture_preserves_unknown_values() {
        let raw = fs::read_to_string(fixture("real_redacted.json")).expect("real fixture");
        let settings = Settings::from_json_str(&raw).expect("real fixture parses");

        assert_eq!(
            settings.extras.get("bloom-weather-cached-temp"),
            Some(&json!(27)),
            "integer weather cache survives as a number"
        );
        assert!(
            matches!(
                settings.extras.get("bloom-weather-cached-temp"),
                Some(Value::Number(_))
            ),
            "a numeric unknown key must not become a string"
        );
        assert_eq!(
            settings.extras.get("bloom-weather-city"),
            Some(&json!("Sample City"))
        );
        assert_eq!(
            settings.extras.get("bloom-quota-hidden-agents"),
            Some(&json!(
                "[\"kiro\",\"copilot\",\"devin\",\"commandcode\",\"qoder\",\"claude\"]"
            ))
        );
        assert_eq!(
            settings.extras.get("bloom-agent-activity-enabled"),
            Some(&json!("true"))
        );

        // Known keys still parse out of the same file.
        assert_eq!(settings.notch_mode, NotchMode::Smart);
        assert!(settings.quota_compact);
        assert_eq!(settings.low_battery_threshold, 30);
        assert_eq!(
            settings.notch_last_panel,
            Some(crate::model::settings::PanelKind::Quotas)
        );

        // And a write keeps the redacted fixture's unknowns intact.
        let value = settings.to_json_value();
        assert_eq!(value["bloom-weather-cached-temp"], json!(27));
        assert_eq!(value["bloom-weather-city"], json!("Sample City"));
        assert!(KNOWN_KEYS.iter().all(|key| value
            .as_object()
            .is_some_and(|object| object.contains_key(*key))));
    }

    #[test]
    fn settings_watch_ignores_self_writes_and_sees_external_edits() {
        let dir = TempDir::new("watch");
        let path = dir.path().join("settings.json");
        save_atomic(&path, &Settings::default()).expect("seed file");

        let mut watch = SettingsWatch::new(path.clone());
        let mine = Settings {
            scale: 1.2,
            ..Settings::default()
        };
        save_atomic(&path, &mine).expect("self save");
        assert!(watch.poll().is_none(), "our own save must not reload");

        std::thread::sleep(Duration::from_millis(20));
        fs::write(
            &path,
            "{\"bloom-notch-mode\":\"peek\",\"bloom-upstream-flag\":\"on\"}",
        )
        .expect("external edit");

        let reloaded = watch.poll().expect("external edit reloads");
        assert_eq!(reloaded.notch_mode, NotchMode::Peek);
        assert_eq!(reloaded.extras["bloom-upstream-flag"], json!("on"));
    }
}
