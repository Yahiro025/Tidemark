//! Antigravity status-line feed checks (ADR 0001).
//!
//! Every test points at temporary config and support folders and calls the
//! library directly, so the real `~/.gemini` settings and the real `%APPDATA%`
//! folder are never touched. The one test that exercises the process-global
//! `support_dir` override serializes on the file lock and restores the
//! environment afterwards.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{TimeZone, Utc};

use tidemark_quota::antigravity_feed::{
    antigravity_snapshot_reading_at, antigravity_statusline_backup_path,
    antigravity_statusline_push, capture_antigravity_snapshot_at, install_antigravity_feed_at,
    original_antigravity_statusline, run_antigravity_statusline_at, ANTIGRAVITY_SNAPSHOT_NAME,
    ANTIGRAVITY_STATUSLINE_MAX_INPUT,
};
use tidemark_quota::readers::antigravity::parse_output;

static TEST_ENV_LOCK: Mutex<()> = Mutex::new(());

fn lock_env() -> std::sync::MutexGuard<'static, ()> {
    TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

struct EnvGuard {
    key: &'static str,
    old: Option<OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &Path) -> Self {
        let old = std::env::var_os(key);
        std::env::set_var(key, value);
        EnvGuard { key, old }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.old.take() {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

fn usage_envelope() -> String {
    r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.75,"reset_time":"2026-10-20T08:00:00Z"},{"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":0.2,"reset_time":"2026-10-13T06:00:00Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.5,"reset_time":"2026-10-19T08:00:00Z"}]}]}}}"#.to_string()
}

/// Status-line-shaped stdin: quota buckets plus transcript text the snapshot
/// must never persist.
fn statusline_stdin() -> Vec<u8> {
    serde_json::json!({
        "model": "Gemini 4 Neon (XHigh)",
        "transcript": "junk-transcript-marker-xyz",
        "secret": "token-SECRET-ABC-123",
        "quota": [
            {"id": "gemini-weekly", "label": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.75, "reset_time": "2026-10-20T08:00:00Z"},
            {"id": "gemini-5h", "label": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 0.2, "reset_time": "2026-10-13T06:00:00Z"}
        ],
        "quotas": {
            "extra": {"id": "3p-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.5, "reset_time": "2026-10-19T08:00:00Z"}
        }
    })
    .to_string()
    .into_bytes()
}

fn snapshot_bytes(support: &Path) -> Option<Vec<u8>> {
    std::fs::read(support.join(ANTIGRAVITY_SNAPSHOT_NAME)).ok()
}

fn write_settings(config: &Path, body: &str) {
    std::fs::write(config.join("settings.json"), body).expect("settings write");
}

#[test]
fn relay_snapshots_only_quota_fields() {
    let _guard = lock_env();
    let config = tempfile::tempdir().expect("config");
    let support = tempfile::tempdir().expect("support");
    write_settings(
        config.path(),
        r#"{"other":"keep","statusLine":{"type":"","command":"","enabled":true}}"#,
    );
    let now = Utc.with_ymd_and_hms(2026, 10, 13, 0, 0, 0).unwrap();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run_antigravity_statusline_at(
        &statusline_stdin(),
        config.path(),
        support.path(),
        now,
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, 0);
    // No original renderer configured, so the relay prints nothing.
    assert!(stdout.is_empty());
    let bytes = snapshot_bytes(support.path()).expect("snapshot written");
    let text = String::from_utf8_lossy(&bytes);
    for want in [
        "gemini-weekly",
        "gemini-5h",
        "3p-weekly",
        "Weekly Limit Remaining",
        "Five Hour Limit Remaining",
    ] {
        assert!(text.contains(want), "missing {want}: {text}");
    }
    for forbidden in [
        "junk-transcript-marker-xyz",
        "token-SECRET-ABC-123",
        "transcript",
        "Gemini 4 Neon",
    ] {
        assert!(!text.contains(forbidden), "leaked {forbidden}: {text}");
    }
}

#[test]
fn relay_keeps_original_time_for_identical_buckets() {
    let _guard = lock_env();
    let config = tempfile::tempdir().expect("config");
    let support = tempfile::tempdir().expect("support");
    write_settings(config.path(), r#"{"other":"keep"}"#);
    let input = statusline_stdin();
    let first = Utc.with_ymd_and_hms(2026, 10, 13, 0, 0, 0).unwrap();
    let second = Utc.with_ymd_and_hms(2026, 10, 13, 0, 5, 0).unwrap();
    assert!(capture_antigravity_snapshot_at(
        &input,
        support.path(),
        first
    ));
    let before = snapshot_bytes(support.path()).expect("snapshot");
    // Timer redraws repeat the same observation: nothing is rewritten.
    assert!(!capture_antigravity_snapshot_at(
        &input,
        support.path(),
        second
    ));
    assert_eq!(snapshot_bytes(support.path()).expect("snapshot"), before);
    let reading = antigravity_snapshot_reading_at(support.path(), second).expect("push");
    assert_eq!(reading.observed_at, Some(first));

    // A changed bucket updates the observation time.
    let changed = String::from_utf8(input)
        .expect("stdin is utf8")
        .replace("0.75", "0.7")
        .into_bytes();
    let third = Utc.with_ymd_and_hms(2026, 10, 13, 0, 6, 0).unwrap();
    assert!(capture_antigravity_snapshot_at(
        &changed,
        support.path(),
        third
    ));
    assert_ne!(snapshot_bytes(support.path()).expect("snapshot"), before);
    let reading = antigravity_snapshot_reading_at(support.path(), third).expect("push");
    assert_eq!(reading.observed_at, Some(third));
    assert_eq!(reading.used, Some(80.0));
}

#[test]
fn relay_drops_malformed_and_oversize_stdin() {
    let _guard = lock_env();
    let config = tempfile::tempdir().expect("config");
    let support = tempfile::tempdir().expect("support");
    write_settings(config.path(), r#"{"other":"keep"}"#);
    let now = Utc.with_ymd_and_hms(2026, 10, 13, 0, 0, 0).unwrap();
    for input in [
        b"not json{{{".to_vec(),
        b"{\"model\":\"x\",\"transcript\":\"only junk here\"}".to_vec(),
        b"".to_vec(),
    ] {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        assert_eq!(
            run_antigravity_statusline_at(
                &input,
                config.path(),
                support.path(),
                now,
                &mut stdout,
                &mut stderr
            ),
            0
        );
        assert!(!support.path().join(ANTIGRAVITY_SNAPSHOT_NAME).exists());
    }
    let mut oversize = vec![b'x'; ANTIGRAVITY_STATUSLINE_MAX_INPUT + 1];
    oversize[0] = b'{';
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    assert_eq!(
        run_antigravity_statusline_at(
            &oversize,
            config.path(),
            support.path(),
            now,
            &mut stdout,
            &mut stderr
        ),
        0
    );
    assert!(!support.path().join(ANTIGRAVITY_SNAPSHOT_NAME).exists());
}

#[test]
fn push_matches_usage_reader_for_equivalent_buckets() {
    let _guard = lock_env();
    let config = tempfile::tempdir().expect("config");
    let support = tempfile::tempdir().expect("support");
    write_settings(config.path(), r#"{}"#);
    let now = Utc.with_ymd_and_hms(2026, 10, 13, 0, 0, 0).unwrap();
    let envelope = usage_envelope();
    assert!(capture_antigravity_snapshot_at(
        envelope.as_bytes(),
        support.path(),
        now
    ));
    let pushed = antigravity_snapshot_reading_at(support.path(), now).expect("push");
    let (usage, model_turn) = parse_output(&envelope, now);
    assert!(!model_turn);
    assert!(usage.ok());
    assert_eq!(pushed.used, usage.used);
    assert_eq!(pushed.detail, usage.detail);
    assert_eq!(pushed.reset5h, usage.reset5h);
    assert_eq!(pushed.windows, usage.windows);
    assert_eq!(pushed.groups, usage.groups);
    assert_eq!(pushed.details, usage.details);
    assert_eq!(pushed.observed_at, Some(now));
    assert_eq!(pushed.used, Some(80.0));
}

#[test]
fn push_rejects_snapshots_older_than_five_minutes() {
    let _guard = lock_env();
    let support = tempfile::tempdir().expect("support");
    assert!(antigravity_snapshot_reading_at(
        support.path(),
        Utc.with_ymd_and_hms(2026, 10, 13, 0, 0, 0).unwrap()
    )
    .is_none());
    let written = Utc.with_ymd_and_hms(2026, 10, 13, 0, 0, 0).unwrap();
    assert!(capture_antigravity_snapshot_at(
        usage_envelope().as_bytes(),
        support.path(),
        written
    ));
    let stale = Utc.with_ymd_and_hms(2026, 10, 13, 0, 5, 1).unwrap();
    assert!(antigravity_snapshot_reading_at(support.path(), stale).is_none());
    let fresh = Utc.with_ymd_and_hms(2026, 10, 13, 0, 4, 59).unwrap();
    assert!(antigravity_snapshot_reading_at(support.path(), fresh).is_some());
}

#[test]
fn installer_preserves_keys_and_backs_up_only_status_line() {
    let _guard = lock_env();
    let config = tempfile::tempdir().expect("config");
    let support = tempfile::tempdir().expect("support");
    let before = r#"{"env":{"keep":"value"},"other":[1,2],"statusLine":{"type":"command","command":"old hud","custom":"mine","padding":7,"enabled":false}}"#;
    write_settings(config.path(), before);
    let exe = PathBuf::from(r"C:\Program Files\tidemark-quota.exe");

    install_antigravity_feed_at(config.path(), support.path(), &exe).expect("install");

    let backup_path = antigravity_statusline_backup_path(config.path(), support.path());
    let backup: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&backup_path).expect("backup")).expect("backup json");
    let keys: Vec<&str> = backup
        .as_object()
        .expect("backup object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys.len(), 3, "backup keys: {keys:?}");
    assert!(backup.get("scope").is_some());
    assert_eq!(
        backup.get("present").and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let before_value: serde_json::Value = serde_json::from_str(before).expect("before");
    assert_eq!(
        backup.get("statusLine"),
        before_value.get("statusLine"),
        "backup must hold only the prior statusLine"
    );
    let backup_text = std::fs::read_to_string(&backup_path).expect("backup text");
    assert!(!backup_text.contains("\"env\""));
    assert!(!backup_text.contains("\"other\""));

    let installed: serde_json::Value = serde_json::from_slice(
        &std::fs::read(config.path().join("settings.json")).expect("settings"),
    )
    .expect("settings json");
    assert_eq!(
        installed.get("env").and_then(|env| env.get("keep")),
        Some(&serde_json::Value::String("value".to_string()))
    );
    assert_eq!(installed.get("other"), before_value.get("other"));
    let status = installed.get("statusLine").expect("installed status");
    assert_eq!(
        status.get("type").and_then(serde_json::Value::as_str),
        Some("command")
    );
    assert_eq!(
        status.get("enabled").and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        status
            .get("stack_with_default")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        status.get("custom"),
        before_value
            .get("statusLine")
            .and_then(|status| status.get("custom"))
    );
    assert_eq!(
        status.get("padding").and_then(serde_json::Value::as_u64),
        Some(7)
    );
    let command = status
        .get("command")
        .and_then(serde_json::Value::as_str)
        .expect("command");
    assert!(command.contains("--antigravity-statusline"), "{command}");
    assert!(command.contains("tidemark-quota.exe"), "{command}");
    assert_eq!(
        original_antigravity_statusline(config.path(), support.path()),
        "old hud"
    );

    // Re-running changes nothing and keeps the first backup.
    let first_settings = std::fs::read(config.path().join("settings.json")).expect("settings");
    let first_backup = std::fs::read(&backup_path).expect("backup");
    install_antigravity_feed_at(config.path(), support.path(), &exe).expect("repeat install");
    assert_eq!(
        std::fs::read(config.path().join("settings.json")).expect("settings"),
        first_settings
    );
    assert_eq!(std::fs::read(&backup_path).expect("backup"), first_backup);
}

#[test]
fn installer_refuses_invalid_settings_without_writing() {
    let _guard = lock_env();
    for input in [
        "{",
        "[]",
        r#"{"statusLine":"unexpected"}"#,
        r#"{"statusLine":{"command":false}}"#,
        r#"{"statusLine":{"type":"statusline"}}"#,
    ] {
        let config = tempfile::tempdir().expect("config");
        let support = tempfile::tempdir().expect("support");
        let path = config.path().join("settings.json");
        std::fs::write(&path, input).expect("settings");
        assert!(
            install_antigravity_feed_at(
                config.path(),
                support.path(),
                Path::new(r"C:\tidemark-quota.exe")
            )
            .is_err(),
            "{input} was accepted"
        );
        assert_eq!(std::fs::read(&path).expect("settings"), input.as_bytes());
        assert!(
            !antigravity_statusline_backup_path(config.path(), support.path()).exists(),
            "{input} wrote a backup"
        );
    }
}

#[test]
fn global_push_honors_the_support_dir_override() {
    let _guard = lock_env();
    let support = tempfile::tempdir().expect("support");
    let _env = EnvGuard::set("TIDEMARK_DATA_DIR", support.path());
    let now = Utc.with_ymd_and_hms(2026, 10, 13, 0, 0, 0).unwrap();
    assert!(antigravity_statusline_push(now).is_none());
    assert!(capture_antigravity_snapshot_at(
        usage_envelope().as_bytes(),
        support.path(),
        now
    ));
    let pushed = antigravity_statusline_push(now).expect("global push");
    assert_eq!(pushed.used, Some(80.0));
    assert_eq!(pushed.observed_at, Some(now));
}
