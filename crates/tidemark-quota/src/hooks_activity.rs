//! Claude Code activity hooks for Tidemark (`claude_activity.go`).
//!
//! `--claude-activity-bridge` writes one JSON line to
//! `\\.\pipe\tidemark-agent-activity` with a 1 s deadline and always exits 0: a
//! missing pipe, a busy pipe, malformed input, or oversized input is never the
//! hook's problem. Install and uninstall touch only Tidemark's three entries and
//! keep an older helper's hook path either recognised or replaced.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::claude_snapshot::claude_home;
use crate::core_io;
use crate::hooks_statusline::{
    claude_git_bash_path, command_tokens, read_bounded_file, read_claude_settings,
    write_sorted_settings, CLAUDE_STATUSLINE_MAX_SETTINGS,
};

pub const TIDEMARK_ACTIVITY_PIPE_NAME: &str = r"\\.\pipe\tidemark-agent-activity";
pub const CLAUDE_ACTIVITY_MANIFEST_FILE: &str = "claude-activity-manifest.json";
pub const CLAUDE_ACTIVITY_MAX_INPUT_BYTES: usize = 64 * 1024;
pub const CLAUDE_ACTIVITY_MAX_PAYLOAD_BYTES: usize = 2048;
pub const CLAUDE_ACTIVITY_PIPE_DEADLINE: Duration = Duration::from_secs(1);
pub const CLAUDE_ACTIVITY_BRIDGE_FLAG: &str = "--claude-activity-bridge";
const CLAUDE_ACTIVITY_EVENTS: [&str; 3] = ["Notification", "UserPromptSubmit", "Stop"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityHookRecord {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityManifest {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub installed_at: String,
    #[serde(default)]
    pub hooks: Option<BTreeMap<String, ActivityHookRecord>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActivityPayload {
    pub v: u32,
    pub agent_id: &'static str,
    pub session_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prompt_id: String,
    pub state: &'static str,
    pub phase: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub client_pid: u32,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

pub fn claude_activity_manifest_path(support_dir: &Path) -> PathBuf {
    support_dir.join(CLAUDE_ACTIVITY_MANIFEST_FILE)
}

/// PowerShell's call operator for the bridge, or a bare quoted path under Git Bash.
pub fn claude_activity_bridge_command(exe: &Path, has_git_bash: bool) -> String {
    let quoted = format!("\"{}\"", exe.to_string_lossy().replace('\\', "/"));
    if has_git_bash {
        format!("{quoted} {CLAUDE_ACTIVITY_BRIDGE_FLAG}")
    } else {
        format!("& {quoted} {CLAUDE_ACTIVITY_BRIDGE_FLAG}")
    }
}

/// `--claude-activity-bridge`: the internal activity hook bridge.
pub fn run_activity_bridge() -> i32 {
    run_activity_bridge_with(TIDEMARK_ACTIVITY_PIPE_NAME, CLAUDE_ACTIVITY_PIPE_DEADLINE)
}

fn run_activity_bridge_with(pipe_name: &str, deadline: Duration) -> i32 {
    run_activity_bridge_stdin(&mut std::io::stdin().lock(), pipe_name, deadline)
}

/// The same bridge over any reader, for tests.
pub fn run_activity_bridge_stdin(
    reader: &mut impl Read,
    pipe_name: &str,
    deadline: Duration,
) -> i32 {
    let mut raw = Vec::new();
    let read = reader
        .take((CLAUDE_ACTIVITY_MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut raw);
    if read.is_err() || raw.len() > CLAUDE_ACTIVITY_MAX_INPUT_BYTES {
        return 0;
    }
    let Some(payload) = parse_claude_activity_event(&raw) else {
        return 0;
    };
    let Some(encoded) = encode_bounded_activity_payload(&payload) else {
        return 0;
    };
    let _ = send_activity_pipe_to(pipe_name, &encoded, deadline);
    0
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn is_owned_activity_command(
    command: &str,
    manifest: Option<&ActivityManifest>,
    event: &str,
    expected_exe: &Path,
) -> bool {
    if let Some(record) = manifest
        .and_then(|manifest| manifest.hooks.as_ref())
        .and_then(|hooks| hooks.get(event))
    {
        if !record.sha256.is_empty() && sha256_hex(command) == record.sha256 {
            return true;
        }
    }
    let expected = std::path::absolute(expected_exe).unwrap_or_else(|_| expected_exe.to_path_buf());
    let mut has_flag = false;
    let mut has_exe = false;
    for token in command_tokens(command) {
        if token == CLAUDE_ACTIVITY_BRIDGE_FLAG {
            has_flag = true;
        }
        let base = token
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(token.as_str())
            .to_lowercase();
        if crate::legacy::is_helper_exe_name(&base) {
            has_exe = true;
        }
        if let Ok(candidate) = std::path::absolute(Path::new(&token)) {
            if candidate
                .to_string_lossy()
                .eq_ignore_ascii_case(&expected.to_string_lossy())
            {
                has_exe = true;
            }
        }
    }
    has_flag && has_exe
}

pub fn read_activity_manifest(path: &Path) -> Option<ActivityManifest> {
    let bytes = read_bounded_file(path, CLAUDE_STATUSLINE_MAX_SETTINGS).ok()?;
    let manifest: ActivityManifest = serde_json::from_slice(&bytes).ok()?;
    manifest.hooks.as_ref()?;
    Some(manifest)
}

/// `--install-claude-activity`.
pub fn install_claude_activity() -> i32 {
    let result = std::env::current_exe()
        .map_err(|error| format!("could not resolve tidemark-quota executable: {error}"))
        .and_then(|exe| {
            install_claude_activity_at(
                &claude_home().join("settings.json"),
                &claude_activity_manifest_path(core_io::support_dir()),
                &exe,
                claude_git_bash_path().is_some(),
            )
        });
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

/// `--uninstall-claude-activity`.
pub fn uninstall_claude_activity() -> i32 {
    let exe = std::env::current_exe().unwrap_or_default();
    let result = uninstall_claude_activity_at(
        &claude_home().join("settings.json"),
        &claude_activity_manifest_path(core_io::support_dir()),
        &exe,
    );
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

pub fn install_claude_activity_at(
    settings_path: &Path,
    manifest_path: &Path,
    exe: &Path,
    has_git_bash: bool,
) -> Result<(), String> {
    let absolute_exe = std::path::absolute(exe)
        .map_err(|_| "could not resolve tidemark-quota executable".to_string())?;
    let mut root = read_claude_settings(settings_path, true)?;
    let existing_manifest = read_activity_manifest(manifest_path);
    let mut hooks = match root.get("hooks") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Some(_) => return Err("unexpected hooks setting in Claude settings.json".to_string()),
    };
    let command = claude_activity_bridge_command(&absolute_exe, has_git_bash);
    let command_hash = sha256_hex(&command);
    let mut records = BTreeMap::new();
    for event in CLAUDE_ACTIVITY_EVENTS {
        let entries = match hooks.get(event) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items.clone(),
            Some(_) => return Err(format!("unexpected hooks entry list for {event}")),
        };
        let mut filtered =
            filter_event_hook_entries(entries, existing_manifest.as_ref(), event, &absolute_exe);
        let mut owned = Map::new();
        owned.insert("command".to_string(), Value::String(command.clone()));
        owned.insert("timeout".to_string(), Value::from(5));
        owned.insert("type".to_string(), Value::String("command".to_string()));
        let mut group = Map::new();
        group.insert(
            "hooks".to_string(),
            Value::Array(vec![Value::Object(owned)]),
        );
        filtered.push(Value::Object(group));
        hooks.insert(event.to_string(), Value::Array(filtered));
        records.insert(
            event.to_string(),
            ActivityHookRecord {
                command: command.clone(),
                sha256: command_hash.clone(),
            },
        );
    }
    let manifest = ActivityManifest {
        version: 1,
        installed_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        hooks: Some(records),
    };
    let encoded_manifest =
        serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?;
    let hooks_value = Value::Object(hooks.into_iter().collect());
    root.insert("hooks".to_string(), hooks_value);
    core_io::write_atomic(manifest_path, &encoded_manifest).map_err(|error| error.to_string())?;
    write_sorted_settings(settings_path, &root).map_err(|error| error.to_string())
}

pub fn uninstall_claude_activity_at(
    settings_path: &Path,
    manifest_path: &Path,
    exe: &Path,
) -> Result<(), String> {
    let manifest = read_activity_manifest(manifest_path);
    if !settings_path.exists() {
        let _ = std::fs::remove_file(manifest_path);
        return Ok(());
    }
    let mut root = read_claude_settings(settings_path, false)?;
    let mut hooks: BTreeMap<String, Value> = match root.get("hooks") {
        None | Some(Value::Null) => {
            let _ = std::fs::remove_file(manifest_path);
            return Ok(());
        }
        Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Some(_) => return Err("unexpected hooks setting in Claude settings.json".to_string()),
    };
    let mut changed = false;
    for event in CLAUDE_ACTIVITY_EVENTS {
        let Some(value) = hooks.get(event) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let Value::Array(entries) = value else {
            continue;
        };
        let entries = entries.clone();
        let filtered = filter_event_hook_entries(entries.clone(), manifest.as_ref(), event, exe);
        if filtered.len() != entries.len() || filtered != entries {
            changed = true;
        }
        if filtered.is_empty() {
            hooks.remove(event);
        } else {
            hooks.insert(event.to_string(), Value::Array(filtered));
        }
    }
    if changed {
        if hooks.is_empty() {
            root.remove("hooks");
        } else {
            root.insert(
                "hooks".to_string(),
                Value::Object(hooks.into_iter().collect()),
            );
        }
        write_sorted_settings(settings_path, &root).map_err(|error| error.to_string())?;
    }
    let _ = std::fs::remove_file(manifest_path);
    Ok(())
}

fn filter_event_hook_entries(
    entries: Vec<Value>,
    manifest: Option<&ActivityManifest>,
    event: &str,
    exe: &Path,
) -> Vec<Value> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let Value::Object(mut object) = entry else {
            out.push(entry);
            continue;
        };
        if let Some(command) = object.get("command").and_then(Value::as_str) {
            if is_owned_activity_command(command, manifest, event, exe) {
                continue;
            }
        }
        if let Some(Value::Array(nested)) = object.get("hooks") {
            let mut kept: Vec<Value> = Vec::with_capacity(nested.len());
            for item in nested {
                let owned = item
                    .as_object()
                    .and_then(|hook| hook.get("command"))
                    .and_then(Value::as_str)
                    .is_some_and(|command| {
                        is_owned_activity_command(command, manifest, event, exe)
                    });
                if !owned {
                    kept.push(item.clone());
                }
            }
            if kept.is_empty() {
                continue;
            }
            if kept.len() != nested.len() {
                object.insert("hooks".to_string(), Value::Array(kept));
                out.push(Value::Object(object));
                continue;
            }
        }
        out.push(Value::Object(object));
    }
    out
}

#[derive(Deserialize)]
struct ActivityInput {
    #[serde(default)]
    hook_event_name: Option<String>,
    #[serde(default)]
    event: Option<String>,
    #[serde(default)]
    notification_type: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    prompt_id: Option<String>,
    #[serde(default)]
    turn_id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
}

pub fn parse_claude_activity_event(raw: &[u8]) -> Option<ActivityPayload> {
    if raw.is_empty() || raw.len() > CLAUDE_ACTIVITY_MAX_INPUT_BYTES {
        return None;
    }
    let input: ActivityInput = serde_json::from_slice(raw).ok()?;
    let trimmed = |value: Option<String>| {
        value
            .map(|value| value.trim().to_string())
            .unwrap_or_default()
    };
    let event = {
        let hook = trimmed(input.hook_event_name);
        if hook.is_empty() {
            trimmed(input.event)
        } else {
            hook
        }
    };
    let notification = trimmed(input.notification_type);
    let (state, phase) = match event.as_str() {
        "UserPromptSubmit" => ("running", "Prompt active"),
        "Notification" => (
            "waiting_input",
            match notification.as_str() {
                "permission_prompt" => "Permission needed",
                "idle_prompt" => "Waiting for input",
                _ => "Notification",
            },
        ),
        "Stop" => ("completed", "Turn finished"),
        _ => return None,
    };
    let mut session_id = trimmed(input.session_id);
    if session_id.is_empty() {
        session_id = "claude-default".to_string();
    }
    let mut prompt_id = trimmed(input.prompt_id);
    if prompt_id.is_empty() {
        prompt_id = trimmed(input.turn_id);
    }
    Some(ActivityPayload {
        v: 1,
        agent_id: "claude",
        session_id: truncate_utf8(&session_id, 128),
        prompt_id: truncate_utf8(&prompt_id, 128),
        state,
        phase,
        cwd: trimmed(input.cwd),
        client_pid: parent_pid(),
    })
}

pub fn encode_bounded_activity_payload(payload: &ActivityPayload) -> Option<Vec<u8>> {
    let mut bytes = serde_json::to_vec(payload).ok()?;
    if bytes.len() < CLAUDE_ACTIVITY_MAX_PAYLOAD_BYTES {
        return Some(bytes);
    }
    let mut fitted = payload.clone();
    if !fitted.cwd.is_empty() {
        let overflow = bytes.len() as i64 - (CLAUDE_ACTIVITY_MAX_PAYLOAD_BYTES as i64 - 64);
        if overflow > 0 && (overflow as usize) < fitted.cwd.len() {
            fitted.cwd = truncate_utf8(&fitted.cwd, fitted.cwd.len() - overflow as usize);
        } else {
            fitted.cwd = String::new();
        }
        bytes = serde_json::to_vec(&fitted).ok()?;
        if bytes.len() < CLAUDE_ACTIVITY_MAX_PAYLOAD_BYTES {
            return Some(bytes);
        }
    }
    fitted.cwd = String::new();
    fitted.prompt_id = String::new();
    bytes = serde_json::to_vec(&fitted).ok()?;
    (bytes.len() < CLAUDE_ACTIVITY_MAX_PAYLOAD_BYTES).then_some(bytes)
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// Write one line to the pipe, retrying only while Windows says it is busy.
pub fn send_activity_pipe_to(name: &str, line: &[u8], deadline: Duration) -> bool {
    use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_BUSY, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_MODE, OPEN_EXISTING,
    };
    use windows::Win32::System::Pipes::WaitNamedPipeW;

    let mut wide: Vec<u16> = name.encode_utf16().collect();
    wide.push(0);
    let deadline_at = Instant::now() + deadline;
    loop {
        match unsafe {
            CreateFileW(
                windows::core::PCWSTR(wide.as_ptr()),
                GENERIC_WRITE.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        } {
            Ok(handle) => {
                let mut message = Vec::with_capacity(line.len() + 1);
                message.extend_from_slice(line);
                message.push(b'\n');
                let written = unsafe { WriteFile(handle, Some(&message), None, None) };
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return written.is_ok();
            }
            Err(error) => {
                if win32_code(&error) != ERROR_PIPE_BUSY.0 as i32 {
                    return false;
                }
                let remaining = deadline_at.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return false;
                }
                let wait = u32::try_from(remaining.as_millis())
                    .unwrap_or(u32::MAX)
                    .max(1);
                let waited = unsafe { WaitNamedPipeW(windows::core::PCWSTR(wide.as_ptr()), wait) };
                if !waited.as_bool() {
                    return false;
                }
            }
        }
    }
}

fn win32_code(error: &windows::core::Error) -> i32 {
    let hresult = error.code().0 as u32;
    if hresult & 0xFFFF_0000 == 0x8007_0000 {
        (hresult & 0xFFFF) as i32
    } else {
        hresult as i32
    }
}

#[repr(C)]
struct ProcessBasicInformation {
    exit_status: i32,
    _padding: i32,
    peb_base_address: *mut c_void,
    affinity_mask: usize,
    base_priority: i32,
    _priority_padding: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        process: *mut c_void,
        information_class: u32,
        information: *mut c_void,
        information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

fn parent_pid() -> u32 {
    let mut info = ProcessBasicInformation {
        exit_status: 0,
        _padding: 0,
        peb_base_address: std::ptr::null_mut(),
        affinity_mask: 0,
        base_priority: 0,
        _priority_padding: 0,
        unique_process_id: 0,
        inherited_from_unique_process_id: 0,
    };
    let mut returned = 0u32;
    let process = unsafe { windows::Win32::System::Threading::GetCurrentProcess() };
    let status = unsafe {
        NtQueryInformationProcess(
            process.0,
            0,
            &mut info as *mut _ as *mut c_void,
            std::mem::size_of::<ProcessBasicInformation>() as u32,
            &mut returned,
        )
    };
    if status < 0 {
        return 0;
    }
    u32::try_from(info.inherited_from_unique_process_id).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_activity_event_mapping_and_bounds() {
        let cases = [
            (
                r#"{"hook_event_name":"UserPromptSubmit","session_id":"s1","prompt_id":"p1","cwd":"C:\\repo"}"#,
                Some(("running", "Prompt active")),
            ),
            (
                r#"{"hook_event_name":"Notification","notification_type":"permission_prompt","session_id":"s1"}"#,
                Some(("waiting_input", "Permission needed")),
            ),
            (
                r#"{"hook_event_name":"Notification","notification_type":"idle_prompt","session_id":"s1"}"#,
                Some(("waiting_input", "Waiting for input")),
            ),
            (
                r#"{"hook_event_name":"Stop","session_id":"s1","stop_reason":"sensitive_reason_must_be_ignored"}"#,
                Some(("completed", "Turn finished")),
            ),
            (
                r#"{"hook_event_name":"PreToolUse","session_id":"s1"}"#,
                None,
            ),
        ];
        for (raw, want) in cases {
            let payload = parse_claude_activity_event(raw.as_bytes());
            match want {
                None => assert!(payload.is_none(), "{raw}"),
                Some((state, phase)) => {
                    let payload = payload.unwrap_or_else(|| panic!("{raw} did not parse"));
                    assert_eq!(payload.state, state);
                    assert_eq!(payload.phase, phase);
                    assert_eq!(payload.agent_id, "claude");
                    assert_eq!(payload.v, 1);
                    let encoded = encode_bounded_activity_payload(&payload).expect("bounded");
                    assert!(encoded.len() < CLAUDE_ACTIVITY_MAX_PAYLOAD_BYTES);
                    assert!(!String::from_utf8_lossy(&encoded).contains("sensitive_reason"));
                }
            }
        }
        let huge = format!(
            r#"{{"hook_event_name":"UserPromptSubmit","session_id":"s1","cwd":"{}"}}"#,
            "a".repeat(5000)
        );
        let payload = parse_claude_activity_event(huge.as_bytes()).expect("huge cwd parses");
        let encoded = encode_bounded_activity_payload(&payload).expect("bounded huge cwd");
        assert!(encoded.len() < CLAUDE_ACTIVITY_MAX_PAYLOAD_BYTES);
    }
}
