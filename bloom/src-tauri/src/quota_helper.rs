//! Supervisor for the headless agentquota helper.
//!
//! Bloom is the only installed executable. It carries the quota worker inside
//! itself and writes that worker to `%LOCALAPPDATA%\com.sehaz.bloom` before
//! spawning `agentquota.exe --quota-service`. The worker stays a separate
//! process so a reader crash cannot close the notch, and Bloom keeps it alive
//! for the app's lifetime. The helper speaks one JSON
//! object per line on stdout (see the Protocol section of
//! `docs/superpowers/specs/2026-10-22-bloom-agent-quota-design.md`); stderr
//! is logs only and never enters the protocol. When the helper dies, the
//! last snapshot stays visible and the supervisor respawns after a short
//! delay, so a missing or crashing helper degrades quota to "unavailable"
//! without touching any other panel.

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

/// `hello` opens every session: the helper answers `ready`, then one
/// snapshot of its current book, then starts a refresh of every agent.
pub fn hello_line(hidden: &[String]) -> String {
    let hidden = serde_json::json!(hidden);
    format!("{{\"v\":1,\"op\":\"hello\",\"hidden\":{hidden}}}\n")
}

/// Tauri event carrying the readings array to the frontend. The payload is
/// strictly the `QuotaAgent[]`, so helper availability travels separately.
const EVENT_SNAPSHOT: &str = "quota-snapshot";

/// Tauri event carrying the helper's availability to the frontend as
/// `{ "unavailable": bool }`. Emitted only on a transition.
const EVENT_STATUS: &str = "quota-helper-status";

/// Settings key holding the agents the frontend has switched off, as a JSON
/// array string. The helper needs it too: it is what stops the reads.
pub const HIDDEN_AGENTS_KEY: &str = "bloom-quota-hidden-agents";

/// Breathing room between a helper exit and the next spawn, so a helper
/// that dies on startup cannot tight-loop the supervisor thread.
const RESTART_DELAY: Duration = Duration::from_secs(1);

/// Ceiling for the restart backoff: a helper that keeps failing is retried
/// once a minute instead of every second, but never abandoned.
const MAX_RESTART_DELAY: Duration = Duration::from_secs(60);

/// The delay after a failed run: double the current one, capped at
/// [`MAX_RESTART_DELAY`]. The supervisor resets to [`RESTART_DELAY`] after
/// any run that produced a snapshot.
fn next_restart_delay(current: Duration) -> Duration {
    current.saturating_mul(2).min(MAX_RESTART_DELAY)
}

/// The resting notch height in unscaled px — the same 420
/// `change_notch_mode` multiplies by bloom scale and the monitor's scale
/// factor. `clamp_height` never lets the quota space shrink below it.
pub const NORMAL_HEIGHT: u32 = 420;

/// The running helper's stdin. `pump` parks it here after HELLO so the pipe
/// stays open for the child's whole life — dropping the handle would close
/// the pipe and make the helper exit — and so `refresh_quota` can write to
/// it. `note_exit` clears it once the child is gone.
static HELPER_STDIN: Mutex<Option<ChildStdin>> = Mutex::new(None);

/// One parsed line's effect on the supervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    Ready,
    Snapshot,
    Bye,
    Error,
    Ignore,
}

/// The last snapshot the helper sent, plus whether quota is unavailable.
///
/// `unavailable` is only ever set by `note_exit` (helper gone with nothing
/// to show) and cleared by the next snapshot, so it can only be true while
/// `readings` is empty.
#[derive(Default)]
pub struct HelperState {
    pub readings: Vec<Value>,
    pub unavailable: bool,
}

/// Builds the helper process command: `exe --quota-service`, pipes for the
/// protocol, and no console window — the helper is a console binary spawned
/// from a GUI app, so without CREATE_NO_WINDOW a console would flash open.
pub fn helper_command(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .arg("--quota-service")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Folds one stdout line into `state`.
///
/// Only a `snapshot` line mutates `readings`: it replaces them wholesale
/// and clears `unavailable`, whether or not `ready` arrived first. `ready`,
/// `bye`, and `error` never touch `readings` and never set `unavailable` —
/// only `note_exit` can — so a live helper's error keeps the last snapshot
/// on screen. Blank lines, non-JSON noise, and unknown ops are ignored.
pub fn apply_line(state: &mut HelperState, line: &str) -> Apply {
    let line = line.trim();
    if line.is_empty() {
        return Apply::Ignore;
    }
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        return Apply::Ignore;
    };
    match message.get("op").and_then(Value::as_str) {
        Some("ready") => Apply::Ready,
        Some("snapshot") => match message.get("readings").and_then(Value::as_array) {
            Some(readings) => {
                state.readings = readings.clone();
                state.unavailable = false;
                Apply::Snapshot
            }
            None => Apply::Ignore,
        },
        Some("bye") => Apply::Bye,
        Some("error") => Apply::Error,
        _ => Apply::Ignore,
    }
}

/// Records a helper exit. With no snapshot on file the quota surface is
/// unavailable; with one, the last readings stay and `unavailable` stays
/// false so the panel keeps showing slightly-stale data until respawn.
/// Also drops the dead child's stdin so a refresh can never write to a
/// closed pipe.
pub fn note_exit(state: &mut HelperState) {
    if let Ok(mut slot) = HELPER_STDIN.lock() {
        *slot = None;
    }
    if state.readings.is_empty() {
        state.unavailable = true;
    }
}

/// One refresh request line for the helper's stdin: `id` names a single
/// agent, `None` asks for every agent at once.
pub fn refresh_line(id: Option<&str>) -> String {
    // json! owns the id's escaping so it can never corrupt the line; the
    // envelope stays literal so the field order is byte-exact whatever map
    // order serde_json was built with.
    let id = serde_json::json!(id.unwrap_or("all"));
    format!("{{\"v\":1,\"op\":\"refresh\",\"id\":{id}}}\n")
}

/// Ids a settings value hides. The frontend stores a JSON string; an array is
/// accepted too, and anything unreadable hides nothing (the old behavior).
pub fn hidden_ids(value: &Value) -> Vec<String> {
    let raw = match value {
        Value::String(raw) => raw.clone(),
        other => other.to_string(),
    };
    serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default()
}

fn current_hidden_ids() -> Vec<String> {
    let value = crate::state::SETTINGS_CACHE
        .get()
        .and_then(|cache| cache.lock().ok()?.get(HIDDEN_AGENTS_KEY).cloned())
        .unwrap_or(Value::Null);
    hidden_ids(&value)
}

/// One agents request line. It always carries the whole hidden set, so a
/// toggle that turns an agent back on needs no separate message.
pub fn agents_line(hidden: &[String]) -> String {
    let hidden = serde_json::json!(hidden);
    format!("{{\"v\":1,\"op\":\"agents\",\"hidden\":{hidden}}}\n")
}

/// Sends the current hidden list to the running helper. A dead or restarting
/// helper is a no-op; the next spawn reads the same setting from disk.
pub fn sync_hidden_agents() -> Result<(), String> {
    let Ok(mut slot) = HELPER_STDIN.lock() else {
        return Err("quota helper stdin lock poisoned".to_string());
    };
    let Some(stdin) = slot.as_mut() else {
        return Ok(());
    };
    // Read after acquiring the pipe lock: a delayed settings event must not
    // restore an older hidden list over a newer saved value.
    let line = agents_line(&current_hidden_ids());
    stdin
        .write_all(line.as_bytes())
        .and_then(|()| stdin.flush())
        .map_err(|e| e.to_string())
}

/// Fits a requested quota-space height between the resting notch height and
/// the monitor, so an over-tall panel scrolls instead of overflowing the
/// screen and a collapsed one lands back at the normal height.
pub fn clamp_height(requested: u32, monitor: u32) -> u32 {
    requested.max(NORMAL_HEIGHT).min(monitor)
}

/// Writes one refresh line to the running helper's stdin. A dead or
/// restarting helper is a no-op: the next snapshot revives the button, so
/// the caller never has to retry.
pub fn write_refresh(id: Option<&str>) -> Result<(), String> {
    let Ok(mut slot) = HELPER_STDIN.lock() else {
        return Err("quota helper stdin lock poisoned".to_string());
    };
    let Some(stdin) = slot.as_mut() else {
        return Ok(());
    };
    let line = refresh_line(id);
    stdin
        .write_all(line.as_bytes())
        .and_then(|()| stdin.flush())
        .map_err(|e| e.to_string())
}

/// Starts the supervisor on its own thread and returns at once. Setup must
/// not block on the helper: the notch opens whether or not agentquota.exe
/// exists.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || supervise(&app));
}

/// The spawn-read-restart loop. `state` outlives every child, which is what
/// keeps the last snapshot on screen across restarts.
fn supervise(app: &AppHandle) {
    let mut state = HelperState::default();
    let mut restart_delay = RESTART_DELAY;
    let mut last_log: Option<String> = None;
    loop {
        let mut saw_snapshot = false;
        let message = match helper_exe() {
            Ok(exe) => match run_once(&exe, app, &mut state, &mut saw_snapshot) {
                Ok(()) => "helper exited".to_string(),
                Err(err) => format!("helper failed: {err}"),
            },
            Err(err) => format!("helper unavailable: {err}"),
        };
        // One line per state transition: a helper that fails the same way
        // every retry must not flood the diagnostics log.
        if last_log.as_deref() != Some(message.as_str()) {
            crate::diagnostics::record("quota_helper", &message);
            last_log = Some(message);
        }

        let was_unavailable = state.unavailable;
        note_exit(&mut state);
        if state.unavailable && !was_unavailable {
            let _ = app.emit(EVENT_STATUS, serde_json::json!({ "unavailable": true }));
        }

        // A snapshot proves the helper works; retry briskly after it goes.
        // Otherwise back off exponentially, sleeping the current delay
        // before doubling it for the next consecutive failure.
        if saw_snapshot {
            restart_delay = RESTART_DELAY;
        }
        std::thread::sleep(restart_delay);
        if !saw_snapshot {
            restart_delay = next_restart_delay(restart_delay);
        }
    }
}

/// Bytes of the Go helper produced by `build.rs`. One installed program
/// carries its own worker instead of shipping a second exe beside it.
const EMBEDDED_HELPER: &[u8] = include_bytes!(env!("AGENTQUOTA_HELPER"));

/// Writes `embedded` into `dir\agentquota.exe` when the copy there is missing
/// or different, and returns the path to spawn. A running worker locks the
/// destination on Windows; that launch keeps the copy already on disk and the
/// next start replaces it.
pub fn place_helper(dir: &Path, embedded: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let dest = dir.join("agentquota.exe");
    if std::fs::read(&dest).ok().as_deref() == Some(embedded) {
        return Ok(dest);
    }
    let tmp = dir.join("agentquota.exe.new");
    std::fs::write(&tmp, embedded)?;
    match std::fs::rename(&tmp, &dest) {
        Ok(()) => Ok(dest),
        Err(err) if dest.exists() => {
            let _ = std::fs::remove_file(&tmp);
            let _ = err;
            Ok(dest)
        }
        Err(err) => Err(err),
    }
}

/// Private folder for the extracted worker. The install directory stays a
/// single `bloom.exe`.
fn helper_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("com.sehaz.bloom")
}

/// The helper Bloom spawns: the embedded worker, materialized into the
/// private app folder. A write failure is returned to the supervisor, which
/// backs off and retries, so a transient `%LOCALAPPDATA%` lock cannot
/// permanently disable quota.
pub(crate) fn helper_exe() -> std::io::Result<PathBuf> {
    place_helper(&helper_dir(), EMBEDDED_HELPER)
}

/// One helper lifetime: spawn, say hello, consume stdout until EOF or bye,
/// then reap. A kill is only sent on abnormal ends — after `bye` the child
/// is already on its way out and killing it could interrupt its cleanup.
fn run_once(
    exe: &Path,
    app: &AppHandle,
    state: &mut HelperState,
    saw_snapshot: &mut bool,
) -> std::io::Result<()> {
    let hidden = current_hidden_ids();
    let agents = hello_line(&hidden);
    let mut child = helper_command(exe).spawn()?;
    let result = pump(&mut child, app, state, saw_snapshot, &agents);
    if result.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    result
}

/// Writes HELLO, then parks the child's stdin in HELPER_STDIN so
/// `write_refresh` can reach it. A poisoned lock cannot hold the pipe, so
/// the handle comes back to the caller, which must keep it alive until
/// the read loop ends — dropping it closes the pipe and the helper exits.
fn open_pipe(child: &mut Child, agents: &str) -> std::io::Result<Option<ChildStdin>> {
    let Some(mut stdin) = child.stdin.take() else {
        return Ok(None);
    };
    // One hello installs visibility before starting any reads.
    stdin.write_all(agents.as_bytes())?;
    stdin.flush()?;
    match HELPER_STDIN.lock() {
        Ok(mut slot) => {
            *slot = Some(stdin);
            Ok(None)
        }
        Err(_) => Ok(Some(stdin)),
    }
}

/// The protocol half of one helper lifetime: hello, then one line at a
/// time. After HELLO the child's stdin moves into HELPER_STDIN — dropping
/// it would close the pipe and make the helper exit — and stderr is left
/// unread at NUL.
fn pump(
    child: &mut Child,
    app: &AppHandle,
    state: &mut HelperState,
    saw_snapshot: &mut bool,
    agents: &str,
) -> std::io::Result<()> {
    // Parked at pump scope: when HELPER_STDIN is poisoned the pipe comes
    // back in _keep_open, which must live until the read loop ends —
    // dropping it earlier would close the pipe and make the helper exit.
    let _keep_open = open_pipe(child, agents)?;
    // A save between spawn and parking stdin must reach this lifetime too.
    let _ = sync_hidden_agents();
    let Some(stdout) = child.stdout.take() else {
        return Ok(());
    };
    for line in BufReader::new(stdout).lines() {
        let line = line?;
        let was_unavailable = state.unavailable;
        match apply_line(state, &line) {
            Apply::Snapshot => {
                *saw_snapshot = true;
                let _ = app.emit(EVENT_SNAPSHOT, state.readings.clone());
                if was_unavailable {
                    let _ = app.emit(EVENT_STATUS, serde_json::json!({ "unavailable": false }));
                }
            }
            // The message field is a reason, never a reading body, and the
            // protocol carries no credentials — it is safe to log.
            Apply::Error => {
                let message = serde_json::from_str::<Value>(&line)
                    .ok()
                    .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_default();
                crate::diagnostics::record(
                    "quota_helper",
                    &format!("helper reported error: {message}"),
                );
            }
            Apply::Ready => crate::diagnostics::record("quota_helper", "helper ready"),
            Apply::Bye => break,
            Apply::Ignore => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_helper_writes_and_replaces_the_private_copy() {
        let dir = std::env::temp_dir().join(format!("bloom-helper-place-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let first = place_helper(&dir, b"one").unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), b"one");

        // Same bytes leave the file in place.
        let again = place_helper(&dir, b"one").unwrap();
        assert_eq!(again, first);
        assert_eq!(std::fs::read(&first).unwrap(), b"one");

        let replaced = place_helper(&dir, b"two").unwrap();
        assert_eq!(std::fs::read(&replaced).unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hello_installs_visibility_in_the_first_message() {
        let line = hello_line(&["claude".into(), "quoted\"id".into()]);
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["op"], "hello");
        assert_eq!(value["hidden"], serde_json::json!(["claude", "quoted\"id"]));
        assert_eq!(line.lines().count(), 1);
    }

    #[test]
    fn helper_argv_is_quota_service() {
        let command = helper_command(Path::new("C:/helpers/agentquota.exe"));
        assert_eq!(
            command.get_program(),
            std::ffi::OsStr::new("C:/helpers/agentquota.exe")
        );
        let args: Vec<&std::ffi::OsStr> = command.get_args().collect();
        assert_eq!(args, [std::ffi::OsStr::new("--quota-service")]);
    }

    #[test]
    fn snapshot_replaces_readings() {
        let mut state = HelperState::default();

        // A snapshot may arrive before ready.
        let first = apply_line(
            &mut state,
            r#"{"v":1,"op":"snapshot","readings":[{"id":"claude","state":"ok","used":42.0}]}"#,
        );
        assert_eq!(first, Apply::Snapshot);
        assert_eq!(state.readings.len(), 1);
        assert_eq!(state.readings[0]["id"], "claude");

        // Ready does not clear readings.
        assert_eq!(
            apply_line(&mut state, r#"{"v":1,"op":"ready","agents":["claude"]}"#),
            Apply::Ready
        );
        assert_eq!(state.readings.len(), 1);

        // A later snapshot replaces them again.
        let second = apply_line(
            &mut state,
            r#"{"v":1,"op":"snapshot","readings":[{"id":"kiro","state":"failed","err":"timeout"},{"id":"codex","state":"ok","used":7.0}]}"#,
        );
        assert_eq!(second, Apply::Snapshot);
        assert_eq!(state.readings.len(), 2);
        assert_eq!(state.readings[0]["id"], "kiro");

        // Bye does not clear readings and does not set unavailable.
        assert_eq!(apply_line(&mut state, r#"{"v":1,"op":"bye"}"#), Apply::Bye);
        assert_eq!(state.readings.len(), 2);
        assert!(!state.unavailable);
    }

    #[test]
    fn exit_keeps_last_snapshot() {
        let mut state = HelperState::default();
        apply_line(
            &mut state,
            r#"{"v":1,"op":"snapshot","readings":[{"id":"codex","state":"stale","used":71.5}]}"#,
        );

        // An error line and a non-JSON line keep the snapshot and leave
        // unavailable false.
        assert_eq!(
            apply_line(
                &mut state,
                r#"{"v":1,"op":"error","message":"kiro timeout"}"#
            ),
            Apply::Error
        );
        assert_eq!(state.readings.len(), 1);
        assert!(!state.unavailable);
        assert_eq!(apply_line(&mut state, "not json at all"), Apply::Ignore);
        assert_eq!(state.readings.len(), 1);
        assert!(!state.unavailable);

        note_exit(&mut state);
        assert_eq!(state.readings.len(), 1);
        assert_eq!(state.readings[0]["id"], "codex");
        assert!(!state.unavailable);
    }

    #[test]
    fn refresh_line_defaults_to_all() {
        assert_eq!(
            refresh_line(None),
            "{\"v\":1,\"op\":\"refresh\",\"id\":\"all\"}\n"
        );
    }

    #[test]
    fn refresh_line_carries_one_agent() {
        assert!(refresh_line(Some("devin")).contains("\"id\":\"devin\""));
    }

    #[test]
    fn refresh_line_escapes_the_id() {
        // An id must stay inside its JSON string whatever it contains.
        let line = refresh_line(Some("de\"vin"));
        let parsed: Value = serde_json::from_str(line.trim_end()).unwrap();
        assert_eq!(parsed["v"], 1);
        assert_eq!(parsed["op"], "refresh");
        assert_eq!(parsed["id"], "de\"vin");
    }

    #[test]
    fn open_pipe_parks_stdin_until_the_lock_is_poisoned() {
        let spawn = || {
            Command::new("cmd.exe")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap()
        };

        // Healthy lock: the pipe moves into HELPER_STDIN for refresh.
        let mut child = spawn();
        assert!(open_pipe(&mut child, &hello_line(&[])).unwrap().is_none());
        assert!(HELPER_STDIN.lock().unwrap().is_some());
        *HELPER_STDIN.lock().unwrap() = None;
        let _ = child.kill();
        let _ = child.wait();

        // Poisoned lock: the pipe comes back and stays writable, where an
        // early drop would have closed it.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = HELPER_STDIN.lock().unwrap();
            panic!("poison the helper stdin lock");
        }));
        let mut child = spawn();
        let mut stdin = open_pipe(&mut child, &hello_line(&[]))
            .unwrap()
            .expect("poisoned lock returns the pipe to hold");
        stdin.write_all(b"echo alive\r\n").unwrap();
        drop(stdin);
        let _ = child.wait();
    }

    #[test]
    fn clamp_height_bounds_between_normal_and_monitor() {
        assert_eq!(clamp_height(2000, 1080), 1080);
        assert_eq!(clamp_height(0, 1080), NORMAL_HEIGHT);
    }

    #[test]
    fn restart_delay_doubles_and_caps() {
        assert_eq!(next_restart_delay(RESTART_DELAY), Duration::from_secs(2));
        assert_eq!(
            next_restart_delay(Duration::from_secs(2)),
            Duration::from_secs(4)
        );
        assert_eq!(
            next_restart_delay(Duration::from_secs(30)),
            MAX_RESTART_DELAY
        );
        assert_eq!(next_restart_delay(MAX_RESTART_DELAY), MAX_RESTART_DELAY);
    }

    #[test]
    fn note_exit_sets_unavailable_only_without_readings() {
        let mut empty = HelperState::default();
        note_exit(&mut empty);
        assert!(empty.unavailable);

        let mut with_snapshot = HelperState {
            readings: vec![serde_json::json!({ "id": "codex", "state": "ok" })],
            unavailable: false,
        };
        note_exit(&mut with_snapshot);
        assert!(!with_snapshot.readings.is_empty());
        assert!(!with_snapshot.unavailable);
    }

    #[test]
    fn exit_without_snapshot_is_unavailable() {
        let mut state = HelperState::default();

        // A blank line returns Ignore and changes nothing.
        assert_eq!(apply_line(&mut state, "   "), Apply::Ignore);
        assert!(state.readings.is_empty());
        assert!(!state.unavailable);

        note_exit(&mut state);
        assert!(state.readings.is_empty());
        assert!(state.unavailable);
    }
}
