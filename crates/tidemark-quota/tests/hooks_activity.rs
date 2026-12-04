//! P13 Claude activity hook checks.
//!
//! The installer tests use temporary settings and manifest paths. The bridge
//! checks use a nonexistent or deliberately busy pipe name, never Tidemark's real
//! `\\.\pipe\tidemark-agent-activity`.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

use tidemark_quota::hooks_activity::{
    claude_activity_manifest_path, install_claude_activity_at, read_activity_manifest,
    run_activity_bridge_stdin, uninstall_claude_activity_at, CLAUDE_ACTIVITY_MAX_INPUT_BYTES,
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

fn settings_text(path: &Path) -> String {
    std::fs::read_to_string(path).expect("settings text")
}

fn bridge_count(path: &Path) -> usize {
    settings_text(path)
        .matches("--claude-activity-bridge")
        .count()
}

#[test]
fn install_activity_preserves_existing_hooks() {
    let config = tempfile::tempdir().expect("config");
    let support = tempfile::tempdir().expect("support");
    let settings_path = config.path().join("settings.json");
    let manifest_path = claude_activity_manifest_path(support.path());
    std::fs::write(&settings_path, fixture("settings-activity-hooks.json")).expect("settings");
    let exe = Path::new(r"C:\Program Files\Tidemark\tidemark-quota.exe");

    install_claude_activity_at(&settings_path, &manifest_path, exe, true).expect("install");
    install_claude_activity_at(&settings_path, &manifest_path, exe, true).expect("repeat install");

    let text = settings_text(&settings_path);
    assert!(text.contains("echo other-notify"), "{text}");
    assert!(text.contains("echo other-stop"), "{text}");
    assert!(text.contains("echo keep-me"), "{text}");
    assert_eq!(bridge_count(&settings_path), 3, "{text}");
    let installed = read_json(&settings_path);
    assert_eq!(installed.get("theme").and_then(Value::as_str), Some("dark"));
    let hooks = installed.get("hooks").expect("hooks");
    for event in ["Notification", "UserPromptSubmit", "Stop"] {
        let entries = hooks
            .get(event)
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("{event} missing"));
        assert!(
            entries.iter().any(
                |entry| entry
                    .get("hooks")
                    .and_then(Value::as_array)
                    .is_some_and(|nested| nested.iter().any(|hook| hook
                        .get("command")
                        .and_then(Value::as_str)
                        .is_some_and(|command| command.contains("--claude-activity-bridge"))))
            ),
            "{event} has no Tidemark hook"
        );
    }
    let manifest = read_activity_manifest(&manifest_path).expect("manifest");
    assert_eq!(manifest.version, 1);
    assert_eq!(manifest.hooks.as_ref().map(|hooks| hooks.len()), Some(3));
    assert!(manifest.hooks.as_ref().is_some_and(|hooks| hooks
        .values()
        .all(|record| record.command.contains("--claude-activity-bridge"))));
}

#[test]
fn uninstall_activity_removes_only_tidemark_entries() {
    let config = tempfile::tempdir().expect("config");
    let support = tempfile::tempdir().expect("support");
    let settings_path = config.path().join("settings.json");
    let manifest_path = claude_activity_manifest_path(support.path());
    let exe = Path::new(r"C:\Program Files\Tidemark\tidemark-quota.exe");
    std::fs::write(&settings_path, fixture("settings-activity-hooks.json")).expect("settings");
    install_claude_activity_at(&settings_path, &manifest_path, exe, true).expect("install");
    uninstall_claude_activity_at(&settings_path, &manifest_path, exe).expect("uninstall");

    let text = settings_text(&settings_path);
    assert!(!text.contains("--claude-activity-bridge"), "{text}");
    assert!(text.contains("echo other-notify"), "{text}");
    assert!(text.contains("echo other-stop"), "{text}");
    assert!(text.contains("echo keep-me"), "{text}");
    assert_eq!(
        read_json(&settings_path)
            .get("theme")
            .and_then(Value::as_str),
        Some("dark")
    );
    assert!(!manifest_path.exists(), "manifest survived uninstall");
}

#[test]
fn legacy_helper_hook_path_is_migrated_or_kept_valid() {
    let config = tempfile::tempdir().expect("config");
    let support = tempfile::tempdir().expect("support");
    let settings_path = config.path().join("settings.json");
    let manifest_path = claude_activity_manifest_path(support.path());
    std::fs::write(&settings_path, fixture("settings-activity-hooks.json")).expect("settings");
    let exe = Path::new(r"C:\Program Files\Tidemark\tidemark-quota.exe");
    install_claude_activity_at(&settings_path, &manifest_path, exe, true).expect("install");
    let text = settings_text(&settings_path);
    assert!(
        !text.contains(&format!(
            "C:/Old/{}",
            tidemark_quota::legacy::LEGACY_HELPER_EXE
        )),
        "the old hook path was not migrated: {text}"
    );
    assert_eq!(bridge_count(&settings_path), 3, "{text}");

    // An uninstall with no manifest still recognizes the old executable name
    // and flag, so an upgrade never strands a hook.
    std::fs::write(&settings_path, fixture("settings-activity-hooks.json")).expect("settings");
    let _ = std::fs::remove_file(&manifest_path);
    uninstall_claude_activity_at(&settings_path, &manifest_path, exe).expect("uninstall");
    let text = settings_text(&settings_path);
    assert!(!text.contains("--claude-activity-bridge"), "{text}");
    assert!(text.contains("echo other-stop"), "{text}");
    assert!(text.contains("echo other-notify"), "{text}");
}

#[test]
fn activity_bridge_always_exits_zero() {
    let missing = format!(
        r"\\.\pipe\tidemark-agent-activity-test-{}-missing",
        std::process::id()
    );
    let deadline = Duration::from_millis(100);

    let mut malformed: &[u8] = b"{";
    assert_eq!(
        run_activity_bridge_stdin(&mut malformed, &missing, deadline),
        0
    );
    let oversized = vec![b'a'; CLAUDE_ACTIVITY_MAX_INPUT_BYTES + 1];
    let mut oversized: &[u8] = &oversized;
    assert_eq!(
        run_activity_bridge_stdin(&mut oversized, &missing, deadline),
        0
    );
    let mut unknown: &[u8] = br#"{"hook_event_name":"PreToolUse","session_id":"s"}"#;
    assert_eq!(
        run_activity_bridge_stdin(&mut unknown, &missing, deadline),
        0
    );
    let mut valid: &[u8] =
        br#"{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt_id":"p"}"#;
    let started = Instant::now();
    assert_eq!(run_activity_bridge_stdin(&mut valid, &missing, deadline), 0);
    assert!(started.elapsed() < Duration::from_secs(2));

    let busy = format!(
        r"\\.\pipe\tidemark-agent-activity-test-{}-busy",
        std::process::id()
    );
    let server = BusyPipe::create(&busy);
    let mut valid: &[u8] = br#"{"hook_event_name":"Stop","session_id":"s","prompt_id":"p"}"#;
    let started = Instant::now();
    assert_eq!(run_activity_bridge_stdin(&mut valid, &busy, deadline), 0);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "busy pipe took {:?}",
        started.elapsed()
    );
    drop(server);
}

/// One named-pipe instance with a client already connected: a second client is
/// refused with `ERROR_PIPE_BUSY` until the server disconnects.
struct BusyPipe {
    server: windows::Win32::Foundation::HANDLE,
    client: windows::Win32::Foundation::HANDLE,
}

impl BusyPipe {
    fn create(name: &str) -> Self {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_MODE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
        };
        use windows::Win32::System::Pipes::{
            CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
        };
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        wide.push(0);
        let server = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                4096,
                4096,
                0,
                None,
            )
        };
        assert!(
            server != windows::Win32::Foundation::INVALID_HANDLE_VALUE,
            "CreateNamedPipeW failed"
        );
        let client = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .expect("connect the first pipe client");
        BusyPipe { server, client }
    }
}

impl Drop for BusyPipe {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.client);
            let _ = windows::Win32::Foundation::CloseHandle(self.server);
        }
    }
}

#[test]
fn activity_manifest_round_trips_and_is_removed() {
    let config = tempfile::tempdir().expect("config");
    let support = tempfile::tempdir().expect("support");
    let settings_path = config.path().join("settings.json");
    let manifest_path = claude_activity_manifest_path(support.path());
    let exe = Path::new(r"C:\Tidemark\tidemark-quota.exe");
    install_claude_activity_at(&settings_path, &manifest_path, exe, false)
        .expect("install into a missing settings file");
    let installed = read_json(&settings_path);
    let command = installed
        .get("hooks")
        .and_then(|hooks| hooks.get("UserPromptSubmit"))
        .and_then(Value::as_array)
        .and_then(|entries| entries.first())
        .and_then(|entry| entry.get("hooks"))
        .and_then(Value::as_array)
        .and_then(|nested| nested.first())
        .and_then(|hook| hook.get("command"))
        .and_then(Value::as_str)
        .expect("installed command");
    assert_eq!(
        command,
        "& \"C:/Tidemark/tidemark-quota.exe\" --claude-activity-bridge"
    );
    uninstall_claude_activity_at(&settings_path, &manifest_path, exe).expect("uninstall");
    assert!(!manifest_path.exists());
    assert!(
        read_json(&settings_path).get("hooks").is_none(),
        "an emptied hooks map stayed in settings.json"
    );
}
