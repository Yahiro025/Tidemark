//! P13 status-line relay and feed-install checks.
//!
//! Every installer test points at a temporary config folder, so the user's real
//! `~/.claude/settings.json` is never opened.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

use tidemark_quota::hooks_statusline::{
    claude_statusline_backup_path, install_claude_feed_at, original_claude_statusline,
    run_statusline_command_via_timeout, wait_for_snapshot, wait_for_snapshot_with,
    CLAUDE_STATUSLINE_MAX_RUN, CLAUDE_STATUSLINE_SNAPSHOT_WAIT,
};

fn fixtures_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude")
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixtures_dir().join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).expect("settings read")).expect("settings json")
}

fn sorted_pairs(value: &Value) -> Vec<(String, Value)> {
    let object = value.as_object().expect("object");
    let mut pairs: Vec<(String, Value)> = object
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    pairs
}

#[test]
fn statusline_backup_saves_only_status_line() {
    let config = tempfile::tempdir().expect("config");
    let support = tempfile::tempdir().expect("support");
    let settings_path = config.path().join("settings.json");
    let before = fixture("settings-user-renderer.json");
    std::fs::write(&settings_path, &before).expect("settings");
    let exe = Path::new(r"C:\Program Files\tidemark-quota.exe");

    install_claude_feed_at(config.path(), support.path(), exe).expect("install");

    let backup_path = claude_statusline_backup_path(config.path(), support.path());
    let backup = read_json(&backup_path);
    let keys: Vec<&str> = backup
        .as_object()
        .expect("backup object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys.len(), 3, "backup keys: {keys:?}");
    assert!(backup.get("scope").is_some());
    assert_eq!(backup.get("present").and_then(Value::as_bool), Some(true));
    let saved_status = backup.get("statusLine").expect("saved statusLine");
    let before_value: Value = serde_json::from_slice(&before).expect("before");
    assert_eq!(
        sorted_pairs(saved_status),
        sorted_pairs(before_value.get("statusLine").expect("prior statusLine"))
    );
    let backup_text = std::fs::read_to_string(&backup_path).expect("backup text");
    assert!(!backup_text.contains("\"env\""));
    assert!(!backup_text.contains("\"other\""));

    let installed = read_json(&settings_path);
    assert_eq!(
        installed.get("env").and_then(|env| env.get("keep")),
        Some(&Value::String("value".to_string()))
    );
    assert_eq!(installed.get("other"), before_value.get("other"));
    let status = installed.get("statusLine").expect("installed status");
    assert_eq!(status.get("padding").and_then(Value::as_u64), Some(7));
    assert_eq!(
        status.get("refreshInterval").and_then(Value::as_u64),
        Some(13)
    );
    assert_eq!(
        status.get("custom"),
        before_value
            .get("statusLine")
            .and_then(|status| status.get("custom"))
    );
    let command = status
        .get("command")
        .and_then(Value::as_str)
        .expect("command");
    assert!(command.contains("--claude-statusline"), "{command}");
    assert!(command.contains("tidemark-quota.exe"), "{command}");
    assert_eq!(
        original_claude_statusline(config.path(), support.path()),
        "old hud"
    );

    let first_settings = std::fs::read(&settings_path).expect("settings");
    let first_backup = std::fs::read(&backup_path).expect("backup");
    install_claude_feed_at(config.path(), support.path(), exe).expect("repeat install");
    assert_eq!(
        std::fs::read(&settings_path).expect("settings"),
        first_settings
    );
    assert_eq!(std::fs::read(&backup_path).expect("backup"), first_backup);
}

#[test]
fn statusline_install_refuses_invalid_settings_without_changing_them() {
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
            install_claude_feed_at(
                config.path(),
                support.path(),
                Path::new(r"C:\tidemark-quota.exe")
            )
            .is_err(),
            "{input} was accepted"
        );
        assert_eq!(std::fs::read(&path).expect("settings"), input.as_bytes());
    }
}

#[test]
fn statusline_relay_preserves_input_and_output() {
    let script = "$i=[Console]::OpenStandardInput();$o=[Console]::OpenStandardOutput();$i.CopyTo($o);[Console]::Error.WriteLine('renderer stderr')";
    let input = b"{\"model\":\"test\",\"nested\":[1,true]}\n";
    let (stdout, stderr) =
        run_statusline_command_via_timeout(None, script, input, Duration::from_secs(5))
            .expect("relay");
    assert_eq!(stdout, input);
    assert_eq!(String::from_utf8_lossy(&stderr).trim(), "renderer stderr");
}

#[test]
fn statusline_renderer_times_out_at_10_s() {
    assert_eq!(CLAUDE_STATUSLINE_MAX_RUN, Duration::from_secs(10));
    let started = Instant::now();
    let result = run_statusline_command_via_timeout(
        None,
        "Start-Sleep -Seconds 5",
        b"{}",
        Duration::from_millis(150),
    );
    assert!(result.is_err(), "a slow renderer did not time out");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "timeout took {:?}",
        started.elapsed()
    );
}

#[test]
fn statusline_snapshot_wait_caps_at_150_ms() {
    assert_eq!(CLAUDE_STATUSLINE_SNAPSHOT_WAIT, Duration::from_millis(150));
    let (_sender, receiver) = std::sync::mpsc::channel();
    let started = Instant::now();
    assert!(!wait_for_snapshot_with(receiver, Duration::from_millis(30)));
    assert!(started.elapsed() >= Duration::from_millis(25));

    let (sender, receiver) = std::sync::mpsc::channel();
    sender.send(()).expect("send");
    assert!(wait_for_snapshot_with(receiver, Duration::from_millis(30)));

    let (_sender, receiver) = std::sync::mpsc::channel();
    let started = Instant::now();
    assert!(!wait_for_snapshot(receiver));
    assert!(started.elapsed() >= Duration::from_millis(140));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn statusline_backup_is_scoped_by_config_folder() {
    let config_a = tempfile::tempdir().expect("config a");
    let config_b = tempfile::tempdir().expect("config b");
    let support = tempfile::tempdir().expect("support");
    let path_a = claude_statusline_backup_path(config_a.path(), support.path());
    let path_b = claude_statusline_backup_path(config_b.path(), support.path());
    assert_ne!(path_a, path_b);
    let name = path_a
        .file_name()
        .and_then(|name| name.to_str())
        .expect("name");
    assert!(name.starts_with("claude-statusline.json-"));
    assert_eq!(name.len(), "claude-statusline.json-".len() + 64);
}
