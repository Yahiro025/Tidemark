//! Claude Code status-line relay and feed installer (`claude_statusline.go`).
//!
//! `--claude-statusline` forwards Claude's original JSON to the user's existing
//! renderer through Git Bash when installed, otherwise PowerShell, relays both
//! streams, bounds the renderer at 10 s, and caps the snapshot wait at 150 ms.
//! `--install-claude-feed` backs up only the `statusLine` object and keeps every
//! other setting byte-for-byte as a value.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::claude_snapshot::{capture_claude_snapshot, claude_home};
use crate::core_io;
use crate::proc_win::CREATE_NO_WINDOW_FLAG;

pub const CLAUDE_STATUSLINE_MAX_INPUT: usize = 1 << 20;
pub const CLAUDE_STATUSLINE_MAX_SETTINGS: u64 = 1 << 20;
pub const CLAUDE_STATUSLINE_MAX_RUN: Duration = Duration::from_secs(10);
pub const CLAUDE_STATUSLINE_BACKUP_NAME: &str = "claude-statusline.json";
pub const CLAUDE_STATUSLINE_SNAPSHOT_WAIT: Duration = Duration::from_millis(150);

/// `--claude-statusline`: forward stdin/stdout through the user's renderer.
pub fn run_statusline() -> i32 {
    let mut input = Vec::new();
    let read = std::io::stdin()
        .lock()
        .take((CLAUDE_STATUSLINE_MAX_INPUT + 1) as u64)
        .read_to_end(&mut input);
    if read.is_err() || input.len() > CLAUDE_STATUSLINE_MAX_INPUT {
        return 0;
    }
    let (done, wait) = std::sync::mpsc::channel();
    let captured = input.clone();
    let capture = std::thread::Builder::new().spawn(move || {
        if capture_claude_snapshot(&captured, Utc::now()) {
            // Wake a running Tidemark now; with no Tidemark the open fails in under a
            // millisecond and the status line is unaffected.
            let _ = crate::claude_watch::signal_claude_snapshot_event();
        }
        let _ = done.send(());
    });
    let command = original_claude_statusline(&claude_home(), core_io::support_dir());
    if !command.is_empty() {
        let mut stdout = std::io::stdout().lock();
        let mut stderr = std::io::stderr().lock();
        let _ = run_statusline_command(&command, &input, &mut stdout, &mut stderr);
    }
    if capture.is_ok() {
        wait_for_snapshot(wait);
    }
    0
}

/// `--install-claude-feed`: connect Claude Code's statusLine to Tidemark.
pub fn install_claude_feed() -> i32 {
    let result = std::env::current_exe()
        .map_err(|error| format!("could not resolve Tidemark executable: {error}"))
        .and_then(|exe| install_claude_feed_at(&claude_home(), core_io::support_dir(), &exe));
    match result {
        Ok(()) => 0,
        Err(_) => {
            eprintln!("Could not connect Claude Code to Tidemark.");
            1
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct StatuslineBackup {
    scope: String,
    present: bool,
    #[serde(rename = "statusLine", skip_serializing_if = "Option::is_none")]
    status_line: Option<Value>,
}

/// Install the relay and save only the previous `statusLine` object.
pub fn install_claude_feed_at(
    config_dir: &Path,
    support_dir: &Path,
    exe: &Path,
) -> Result<(), String> {
    let settings_path = config_dir.join("settings.json");
    let mut root = read_claude_settings(&settings_path, true)?;
    let status = root.get("statusLine").cloned();
    let has_status = status.is_some();
    let mut status_fields: Option<Map<String, Value>> = None;
    if let Some(status) = &status {
        let fields = status
            .as_object()
            .cloned()
            .ok_or_else(|| "unexpected statusLine setting".to_string())?;
        if let Some(kind) = fields.get("type") {
            if kind.as_str() != Some("command") {
                return Err("unexpected statusLine type".to_string());
            }
        }
        if let Some(command) = fields.get("command") {
            let command = command
                .as_str()
                .ok_or_else(|| "unexpected statusLine command".to_string())?;
            if is_claude_statusline_bridge(command, exe) {
                return Ok(());
            }
        }
        status_fields = Some(fields);
    }

    let scope = std::path::absolute(config_dir)
        .map_err(|_| "could not resolve Claude config scope".to_string())?;
    let backup = StatuslineBackup {
        scope: scope.to_string_lossy().into_owned(),
        present: has_status,
        status_line: status.clone(),
    };
    let encoded = serde_json::to_vec(&backup)
        .map_err(|_| "could not save existing Claude statusLine".to_string())?;
    core_io::write_atomic(
        &claude_statusline_backup_path(config_dir, support_dir),
        &encoded,
    )
    .map_err(|_| "could not save existing Claude statusLine".to_string())?;

    let absolute_exe = std::path::absolute(exe)
        .map_err(|_| "could not resolve Tidemark executable".to_string())?;
    let command = claude_bridge_command(&absolute_exe, claude_git_bash_path().is_some());
    let mut fields = status_fields.unwrap_or_default();
    fields.insert("type".to_string(), Value::String("command".to_string()));
    fields.insert("command".to_string(), Value::String(command));
    root.insert("statusLine".to_string(), Value::Object(fields));
    write_sorted_settings(&settings_path, &root)
        .map_err(|_| "could not update Claude settings".to_string())
}

/// `claude-statusline.json-<sha256(scope)>`, scoped to the config folder.
pub fn claude_statusline_backup_path(config_dir: &Path, support_dir: &Path) -> PathBuf {
    let scope = std::path::absolute(config_dir)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| config_dir.to_string_lossy().into_owned());
    let scope = scope.to_lowercase();
    support_dir.join(format!(
        "{CLAUDE_STATUSLINE_BACKUP_NAME}-{}",
        hex(&Sha256::digest(scope.as_bytes()))
    ))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn read_claude_settings(
    path: &Path,
    missing_is_empty: bool,
) -> Result<BTreeMap<String, Value>, String> {
    let bytes = match read_bounded_file(path, CLAUDE_STATUSLINE_MAX_SETTINGS) {
        Ok(bytes) => bytes,
        Err(error) if missing_is_empty && error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(BTreeMap::new())
        }
        Err(_) => return Err("could not read Claude settings".to_string()),
    };
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| "invalid Claude settings".to_string())?;
    let Value::Object(map) = value else {
        return Err("invalid Claude settings".to_string());
    };
    Ok(map.into_iter().collect())
}

pub(crate) fn read_bounded_file(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut file = core_io::share_open(path)?;
    let mut bytes = Vec::new();
    (&mut file).take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "settings exceed size limit",
        ));
    }
    Ok(bytes)
}

pub(crate) fn write_sorted_settings(
    path: &Path,
    root: &BTreeMap<String, Value>,
) -> std::io::Result<()> {
    let value = Value::Object(root.iter().map(|(k, v)| (k.clone(), sorted(v))).collect());
    let encoded = serde_json::to_vec_pretty(&value).map_err(std::io::Error::other)?;
    core_io::write_atomic(path, &encoded)
}

fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for key in keys {
                out.insert(key.clone(), sorted(&map[key]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// Whether a command is Tidemark's own status-line bridge, by flag plus the
/// executable's name or absolute path.
pub fn is_claude_statusline_bridge(command: &str, expected_exe: &Path) -> bool {
    let expected = std::path::absolute(expected_exe).unwrap_or_else(|_| expected_exe.to_path_buf());
    let mut has_flag = false;
    let mut has_exe = false;
    for token in command_tokens(command) {
        if token == "--claude-statusline" {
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

/// Shell-like tokenisation of a settings command: quotes group, `''` inside a
/// single-quoted run is a literal quote, and `\"` inside double quotes escapes.
pub fn command_tokens(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut quote: Option<char> = None;
    let chars: Vec<char> = command.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        let current = chars[index];
        match quote {
            None => {
                if current.is_ascii_whitespace() {
                    if !token.is_empty() {
                        tokens.push(std::mem::take(&mut token));
                    }
                } else if current == '"' || current == '\'' {
                    quote = Some(current);
                } else {
                    token.push(current);
                }
            }
            Some(open) if current == open => {
                if open == '\'' && chars.get(index + 1) == Some(&open) {
                    token.push(current);
                    index += 1;
                } else {
                    quote = None;
                }
            }
            Some('"') if current == '\\' && chars.get(index + 1) == Some(&'"') => {
                token.push('"');
                index += 1;
            }
            Some(_) => token.push(current),
        }
        index += 1;
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    tokens
}

/// The user's renderer when Tidemark currently owns `statusLine`; empty when
/// there is none or it cannot be recovered.
pub fn original_claude_statusline(config_dir: &Path, support_dir: &Path) -> String {
    let Ok(root) = read_claude_settings(&config_dir.join("settings.json"), false) else {
        return String::new();
    };
    let current = root
        .get("statusLine")
        .and_then(|status| status.get("command"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let exe = std::env::current_exe().unwrap_or_default();
    if !is_claude_statusline_bridge(current, &exe) {
        return current.to_string();
    }
    let Ok(bytes) = read_bounded_file(
        &claude_statusline_backup_path(config_dir, support_dir),
        CLAUDE_STATUSLINE_MAX_SETTINGS,
    ) else {
        return String::new();
    };
    let Ok(backup) = serde_json::from_slice::<StatuslineBackup>(&bytes) else {
        return String::new();
    };
    if !backup.present {
        return String::new();
    }
    let Ok(scope) = std::path::absolute(config_dir) else {
        return String::new();
    };
    if !scope.to_string_lossy().eq_ignore_ascii_case(&backup.scope) {
        return String::new();
    }
    backup
        .status_line
        .and_then(|status| {
            status
                .get("command")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// Wait at most 150 ms for the snapshot writer.
pub fn wait_for_snapshot(done: Receiver<()>) -> bool {
    wait_for_snapshot_with(done, CLAUDE_STATUSLINE_SNAPSHOT_WAIT)
}

pub fn wait_for_snapshot_with(done: Receiver<()>, wait: Duration) -> bool {
    done.recv_timeout(wait).is_ok()
}

/// Run the user's renderer with the default 10 s bound and relay both streams.
pub fn run_statusline_command(
    command: &str,
    input: &[u8],
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> Result<(), String> {
    let (output, errors) =
        run_statusline_command_via(claude_git_bash_path().as_deref(), command, input)?;
    let _ = stdout.write_all(&output);
    let _ = stdout.flush();
    let _ = stderr.write_all(&errors);
    let _ = stderr.flush();
    Ok(())
}

/// The same relay with an explicit shell and bound, for tests and bounded use.
pub fn run_statusline_command_via(
    git_bash: Option<&Path>,
    command: &str,
    input: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), String> {
    run_statusline_command_via_timeout(git_bash, command, input, CLAUDE_STATUSLINE_MAX_RUN)
}

pub fn run_statusline_command_via_timeout(
    git_bash: Option<&Path>,
    command: &str,
    input: &[u8],
    timeout: Duration,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    if command.is_empty() || input.len() > CLAUDE_STATUSLINE_MAX_INPUT {
        return Err("invalid statusLine invocation".to_string());
    }
    let mut process = match git_bash {
        Some(bash) => {
            let mut process = Command::new(bash);
            process.args(["-c", command]);
            process
        }
        None => {
            let mut process = Command::new("powershell.exe");
            process.args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                command,
            ]);
            process
        }
    };
    let mut child = process
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .spawn()
        .map_err(|_| "could not start statusLine renderer".to_string())?;
    let job = RendererJob::create();
    if let Some(job) = &job {
        job.assign(child.id());
    }
    let Some(mut stdin) = child.stdin.take() else {
        return Err("could not connect statusLine renderer".to_string());
    };
    let Some(mut stdout) = child.stdout.take() else {
        return Err("could not connect statusLine renderer".to_string());
    };
    let Some(mut stderr) = child.stderr.take() else {
        return Err("could not connect statusLine renderer".to_string());
    };
    let input = input.to_vec();
    let input_writer = std::thread::spawn(move || {
        let result = stdin.write_all(&input).and_then(|()| stdin.flush());
        drop(stdin);
        result
    });
    let stdout_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() >= deadline => {
                timed_out = true;
                if let Some(job) = &job {
                    job.terminate();
                }
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => {
                timed_out = true;
                break;
            }
        }
    }
    let input_result = input_writer
        .join()
        .map_err(|_| "could not send statusLine input".to_string())?;
    let output = stdout_reader.join().unwrap_or_default();
    let errors = stderr_reader.join().unwrap_or_default();
    if timed_out {
        return Err("statusLine renderer timed out".to_string());
    }
    input_result.map_err(|_| "could not send statusLine input".to_string())?;
    Ok((output, errors))
}

struct RendererJob(windows::Win32::Foundation::HANDLE);

impl RendererJob {
    fn create() -> Option<Self> {
        use windows::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let job = unsafe { CreateJobObjectW(None, None) }.ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if set.is_err() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(job);
            }
            return None;
        }
        Some(RendererJob(job))
    }

    fn assign(&self, pid: u32) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::JobObjects::AssignProcessToJobObject;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };
        let Ok(process) =
            (unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) })
        else {
            return;
        };
        let _ = unsafe { AssignProcessToJobObject(self.0, process) };
        unsafe {
            let _ = CloseHandle(process);
        }
    }

    fn terminate(&self) {
        let _ = unsafe { windows::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
    }
}

impl Drop for RendererJob {
    fn drop(&mut self) {
        self.terminate();
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// `"C:/path/tidemark-quota.exe" --claude-statusline` for Git Bash, or PowerShell's
/// call operator form.
pub fn claude_bridge_command(exe: &Path, has_git_bash: bool) -> String {
    let quoted = format!("\"{}\"", exe.to_string_lossy().replace('\\', "/"));
    if has_git_bash {
        format!("{quoted} --claude-statusline")
    } else {
        format!("& {quoted} --claude-statusline")
    }
}

/// Git Bash installed under Git, never WSL's `System32\bash.exe`.
pub fn claude_git_bash_path() -> Option<PathBuf> {
    if let Ok(configured) = std::env::var("CLAUDE_CODE_GIT_BASH_PATH") {
        if !configured.is_empty() {
            return is_file(Path::new(&configured)).then_some(PathBuf::from(configured));
        }
    }
    for root in [
        std::env::var_os("ProgramFiles").map(PathBuf::from),
        std::env::var_os("ProgramFiles(x86)").map(PathBuf::from),
        std::env::var_os("LOCALAPPDATA").map(|root| PathBuf::from(root).join("Programs")),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(found) = git_bash_in_install(&root.join("Git")) {
            return Some(found);
        }
    }
    let git = crate::proc_win::on_path("git")?;
    git_bash_beside_git(&git)
}

pub fn git_bash_beside_git(git_exe: &Path) -> Option<PathBuf> {
    let dir = git_exe.parent()?;
    let name = dir.file_name()?.to_string_lossy().to_lowercase();
    if name != "cmd" && name != "bin" {
        return None;
    }
    let root = dir.parent()?;
    git_bash_in_install(root)
}

pub fn git_bash_in_install(root: &Path) -> Option<PathBuf> {
    if root.as_os_str().is_empty()
        || (!is_file(&root.join("cmd").join("git.exe"))
            && !is_file(&root.join("bin").join("git.exe")))
    {
        return None;
    }
    [
        root.join("bin").join("bash.exe"),
        root.join("usr").join("bin").join("bash.exe"),
    ]
    .into_iter()
    .find(|candidate| is_file(candidate))
}

fn is_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| !metadata.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_statusline_command_tokens_preserve_quotes_and_flags() {
        assert_eq!(
            command_tokens(r#""C:/Program Files/tidemark-quota.exe" --claude-statusline"#),
            vec![
                "C:/Program Files/tidemark-quota.exe".to_string(),
                "--claude-statusline".to_string()
            ]
        );
        assert_eq!(
            command_tokens(r#"'a b' "c\"d" e"#),
            vec!["a b".to_string(), "c\"d".to_string(), "e".to_string()]
        );
        let legacy_command = format!(
            r#""C:/Old/{}" --claude-statusline"#,
            crate::legacy::LEGACY_HELPER_EXE
        );
        assert!(is_claude_statusline_bridge(
            &legacy_command,
            Path::new(r"C:\New\tidemark-quota.exe")
        ));
        assert!(!is_claude_statusline_bridge(
            r#""C:/Old/renderer.exe" --claude-statusline-theme compact"#,
            Path::new(r"C:\New\tidemark-quota.exe")
        ));
    }

    #[test]
    fn claude_statusline_bridge_commands_match_go() {
        let oldest = crate::legacy::LEGACY_HELPER_EXE_OLDEST;
        let exe: std::path::PathBuf = format!(r"C:\Program Files\Tidemark\{oldest}").into();
        assert_eq!(
            claude_bridge_command(&exe, false),
            format!(r#"& "C:/Program Files/Tidemark/{oldest}" --claude-statusline"#)
        );
        assert_eq!(
            claude_bridge_command(&exe, true),
            format!(r#""C:/Program Files/Tidemark/{oldest}" --claude-statusline"#)
        );
    }
}
