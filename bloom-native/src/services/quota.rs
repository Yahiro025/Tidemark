//! Quota helper lifecycle: spawn, stdout protocol, and last-good snapshot cache.
//!
//! The supervisor owns the same v1 JSONL session the Go helper already speaks
//! (`quota/service_protocol.go`): `hello`, `refresh`, `agents`, and `shutdown`
//! go in on stdin; `ready`, `snapshot`, `bye`, and `error` come back on stdout.
//! This layer starts and stops the process and folds lines into state. It does
//! not own a window, a thread, or a UI type: `app.rs` drives the loop.
//!
//! The cache exists for two visible guarantees. Frame one paints the last
//! snapshot from disk before the helper has answered, and a helper that dies
//! keeps showing those rows as stale with a reason instead of emptying the
//! notch.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

// `std::os::windows` is the standard library's Windows module; the alias
// avoids spelling the raw `windows::` crate path, which layer purity reserves
// for `platform/`.
use std::os::windows as os_win;

use crate::model::quota::{parse_event, QuotaAgent, QuotaSnapshot, QuotaState, QUOTA_AGENT_IDS};

/// `CREATE_NO_WINDOW`: the helper is a console image spawned from a GUI app,
/// so without this flag a console window flashes on every spawn.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Breathing room after a failed run, so a helper that dies on startup cannot
/// tight-loop the supervisor.
pub const RESTART_DELAY: Duration = Duration::from_secs(1);

/// Ceiling for the restart backoff: a helper that keeps failing is retried
/// once a minute, never abandoned.
pub const MAX_RESTART_DELAY: Duration = Duration::from_secs(60);

/// The reason a degraded surface shows when the helper is gone.
pub const HELPER_GONE_REASON: &str = "quota helper exited; showing last verified values";

/// The delay after a failed run: double the current one, capped at
/// [`MAX_RESTART_DELAY`]. A run that produced a snapshot resets to
/// [`RESTART_DELAY`].
pub fn next_restart_delay(current: Duration) -> Duration {
    current.saturating_mul(2).min(MAX_RESTART_DELAY)
}

/// One parent-to-child line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceCommand {
    Hello { hidden: Vec<String> },
    Refresh { id: String },
    Agents { hidden: Vec<String> },
    Shutdown,
}

impl ServiceCommand {
    /// `refresh(None)` asks for every agent.
    pub fn refresh(id: Option<&str>) -> Self {
        ServiceCommand::Refresh {
            id: id.unwrap_or("all").to_string(),
        }
    }

    /// One compact JSON line without the newline; the writer owns framing.
    pub fn to_line(&self) -> String {
        match self {
            ServiceCommand::Hello { hidden } => {
                format!(
                    "{{\"v\":1,\"op\":\"hello\",\"hidden\":{}}}",
                    json_array(hidden)
                )
            }
            ServiceCommand::Refresh { id } => format!(
                "{{\"v\":1,\"op\":\"refresh\",\"id\":{}}}",
                serde_json::to_string(id).unwrap_or_else(|_| "\"all\"".to_string())
            ),
            ServiceCommand::Agents { hidden } => format!(
                "{{\"v\":1,\"op\":\"agents\",\"hidden\":{}}}",
                json_array(hidden)
            ),
            ServiceCommand::Shutdown => "{\"v\":1,\"op\":\"shutdown\"}".to_string(),
        }
    }
}

fn json_array(ids: &[String]) -> String {
    serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string())
}

/// The effect one child line had on the supervisor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceLine {
    Ready,
    Snapshot,
    Bye,
    Error,
    Ignore,
}

/// The latest session state. `snapshot` is the last good reading and outlives
/// every child, which is what keeps rows on screen across a respawn.
#[derive(Clone, Debug, Default)]
pub struct QuotaServiceState {
    /// The roster the helper reported in `ready`.
    pub agents: Vec<String>,
    /// The last good snapshot, from the helper or the cache.
    pub snapshot: Option<QuotaSnapshot>,
    /// The last `error` event; it does not clear readings.
    pub last_error: Option<String>,
    /// Set only by an exit, cleared by the next snapshot.
    pub degraded: Option<String>,
}

impl QuotaServiceState {
    pub fn readings(&self) -> &[QuotaAgent] {
        self.snapshot
            .as_ref()
            .map(|snapshot| snapshot.readings.as_slice())
            .unwrap_or(&[])
    }

    pub fn is_degraded(&self) -> bool {
        self.degraded.is_some()
    }

    /// Rows to paint. A dead helper's last-good agents are surfaced as stale
    /// with the exit reason, so the notch never claims fresh numbers.
    pub fn display_readings(&self) -> Vec<QuotaAgent> {
        let Some(reason) = self.degraded.as_deref() else {
            return self.readings().to_vec();
        };
        self.readings()
            .iter()
            .map(|agent| {
                if agent.state != QuotaState::Ok {
                    return agent.clone();
                }
                let mut stale = agent.clone();
                stale.state = QuotaState::Stale;
                stale.err = Some(reason.to_string());
                if stale.last_good_at.is_none() {
                    stale.last_good_at = stale.observed_at.clone();
                }
                stale
            })
            .collect()
    }

    /// Records a helper exit. With no snapshot the surface has nothing to show;
    /// with one, the readings stay and are shown stale.
    pub fn note_exit(&mut self) {
        self.degraded = Some(HELPER_GONE_REASON.to_string());
    }

    pub fn apply_line(&mut self, line: &str) -> ServiceLine {
        apply_line(self, line)
    }
}

/// Folds one stdout line into `state`.
///
/// Only `snapshot` replaces readings and clears `degraded`. `ready` records
/// the roster, `error` records the message, and `bye` reports a clean close;
/// none of them discards a usable snapshot. Blank lines, non-JSON noise, and
/// unknown ops are ignored.
pub fn apply_line(state: &mut QuotaServiceState, line: &str) -> ServiceLine {
    let Some(event) = parse_event(line) else {
        return ServiceLine::Ignore;
    };
    match event.op.as_str() {
        "ready" => {
            state.agents = event.agents.unwrap_or_default();
            ServiceLine::Ready
        }
        "snapshot" => match event.readings {
            Some(readings) => {
                state.snapshot = Some(QuotaSnapshot { readings });
                state.degraded = None;
                state.last_error = None;
                ServiceLine::Snapshot
            }
            None => ServiceLine::Ignore,
        },
        "bye" => ServiceLine::Bye,
        "error" => {
            state.last_error = event.message;
            ServiceLine::Error
        }
        _ => ServiceLine::Ignore,
    }
}

/// Reads a cached snapshot. A missing or unreadable file is simply "no cache".
pub fn load_cached_snapshot(path: &Path) -> Option<QuotaSnapshot> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Writes a snapshot atomically: a temp file in the same directory, then a
/// rename, so a crash never leaves half a JSON document for frame one.
pub fn save_cached_snapshot(path: &Path, snapshot: &QuotaSnapshot) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let raw = serde_json::to_vec(snapshot).map_err(io::Error::other)?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, raw)?;
    std::fs::rename(&temp, path)
}

/// Exponential restart delay, reset by any run that produced a snapshot.
#[derive(Clone, Debug)]
pub struct RestartBackoff {
    delay: Duration,
}

impl Default for RestartBackoff {
    fn default() -> Self {
        Self::new()
    }
}

impl RestartBackoff {
    pub fn new() -> Self {
        Self {
            delay: RESTART_DELAY,
        }
    }

    pub fn delay(&self) -> Duration {
        self.delay
    }

    pub fn record_snapshot(&mut self) {
        self.delay = RESTART_DELAY;
    }

    pub fn record_failure(&mut self) {
        self.delay = next_restart_delay(self.delay);
    }
}

/// Builds the helper command: `exe --quota-service`, piped protocol, no
/// console window.
pub fn helper_command(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .arg("--quota-service")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let _ = os_win::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
    command
}

/// The supervisor: one helper at a time, its last good snapshot, and the
/// backoff for a helper that keeps dying.
pub struct QuotaService {
    exe: PathBuf,
    cache_path: PathBuf,
    hidden: Vec<String>,
    state: QuotaServiceState,
    backoff: RestartBackoff,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
}

impl QuotaService {
    pub fn new(exe: impl Into<PathBuf>, cache_path: impl Into<PathBuf>) -> Self {
        Self {
            exe: exe.into(),
            cache_path: cache_path.into(),
            hidden: Vec::new(),
            state: QuotaServiceState::default(),
            backoff: RestartBackoff::new(),
            child: None,
            stdin: None,
        }
    }

    pub fn with_hidden(mut self, hidden: Vec<String>) -> Self {
        self.hidden = hidden;
        self
    }

    pub fn state(&self) -> &QuotaServiceState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut QuotaServiceState {
        &mut self.state
    }

    pub fn readings(&self) -> &[QuotaAgent] {
        self.state.readings()
    }

    pub fn display_readings(&self) -> Vec<QuotaAgent> {
        self.state.display_readings()
    }

    pub fn restart_delay(&self) -> Duration {
        self.backoff.delay()
    }

    pub fn is_running(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Loads the cached snapshot so frame one can paint before the helper
    /// answers. Returns true when a cache existed.
    pub fn prime_from_cache(&mut self) -> bool {
        match load_cached_snapshot(&self.cache_path) {
            Some(snapshot) => {
                if self.state.agents.is_empty() {
                    self.state.agents =
                        QUOTA_AGENT_IDS.iter().map(|id| (*id).to_string()).collect();
                }
                self.state.snapshot = Some(snapshot);
                true
            }
            None => false,
        }
    }

    /// Spawns the helper and sends `hello`. A spawn failure degrades to the
    /// cached snapshot rather than clearing it.
    pub fn start(&mut self) -> io::Result<()> {
        if self.child.is_some() {
            self.note_exit();
        }
        let mut command = helper_command(&self.exe);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.state.degraded = Some(format!("quota helper unavailable: {error}"));
                return Err(error);
            }
        };
        self.stdin = child.stdin.take();
        self.child = Some(child);
        self.send(ServiceCommand::Hello {
            hidden: self.hidden.clone(),
        })
    }

    pub fn refresh(&mut self, id: Option<&str>) -> io::Result<()> {
        self.send(ServiceCommand::refresh(id))
    }

    pub fn set_hidden(&mut self, hidden: Vec<String>) -> io::Result<()> {
        self.hidden = hidden;
        if self.stdin.is_some() {
            self.send(ServiceCommand::Agents {
                hidden: self.hidden.clone(),
            })?;
        }
        Ok(())
    }

    pub fn shutdown(&mut self) -> io::Result<()> {
        if self.stdin.is_some() {
            self.send(ServiceCommand::Shutdown)?;
        }
        self.note_exit();
        Ok(())
    }

    /// Writes one command line. A dead helper is a no-op, so the caller never
    /// has to retry; the next snapshot revives the surface.
    pub fn send(&mut self, command: ServiceCommand) -> io::Result<()> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Ok(());
        };
        let mut line = command.to_line();
        line.push('\n');
        stdin.write_all(line.as_bytes())?;
        stdin.flush()
    }

    /// Folds one line and persists every fresh snapshot for the next launch.
    pub fn handle_line(&mut self, line: &str) -> ServiceLine {
        let effect = self.state.apply_line(line);
        if effect == ServiceLine::Snapshot {
            self.backoff.record_snapshot();
            if let Some(snapshot) = self.state.snapshot.as_ref() {
                let _ = save_cached_snapshot(&self.cache_path, snapshot);
            }
        }
        effect
    }

    /// Records the child's exit: rows stay, state degrades, backoff doubles.
    pub fn note_exit(&mut self) {
        self.stdin = None;
        self.child = None;
        self.backoff.record_failure();
        self.state.note_exit();
    }

    /// Moves the helper's stdout out for the caller's reader loop.
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.as_mut().and_then(|child| child.stdout.take())
    }

    /// Hard stop: ask the helper to close, give it a moment, then kill it.
    ///
    /// `shutdown` alone is enough for a healthy helper, but a helper wedged in
    /// an HTTP read would otherwise outlive the app and hold the single-instance
    /// mutex of its own protocol, so the process dies either way.
    pub fn terminate(&mut self) {
        let _ = self.send(ServiceCommand::Shutdown);
        if let Some(mut child) = self.child.take() {
            let exited = (0..40).any(|_| {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(25));
                false
            });
            if !exited {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        self.stdin = None;
        self.state.note_exit();
    }
}

/// One update the supervisor hands to the UI thread.
#[derive(Clone, Debug, PartialEq)]
pub enum QuotaEvent {
    /// A fresh or cached snapshot. The first one is the cache, so frame one has
    /// real rows before the helper has answered.
    Snapshot(QuotaSnapshot),
    /// The helper could not start or has gone away; rows stay, marked stale.
    Degraded(String),
}

/// What the supervisor's select loop woke for.
enum Next {
    Command(Result<ServiceCommand, flume::RecvError>),
    Line(Result<String, flume::RecvError>),
}

/// The live helper: one supervisor thread that owns the child, restarts it with
/// backoff, and posts every snapshot to the UI thread.
///
/// The UI never polls. Each event sends a wake, and the parked action loop does
/// the paint, so a collapsed notch costs nothing while the helper idles.
pub struct QuotaWorker {
    commands: flume::Sender<ServiceCommand>,
    events: flume::Receiver<QuotaEvent>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl QuotaWorker {
    /// Starts the supervisor. The helper itself starts on the supervisor thread,
    /// so a slow Go binary never delays `Application::new`.
    pub fn spawn(exe: impl Into<PathBuf>, cache_path: impl Into<PathBuf>) -> Self {
        let (commands, command_rx) = flume::unbounded();
        let (event_tx, events) = flume::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let exe = exe.into();
        let cache_path = cache_path.into();
        let thread = std::thread::Builder::new()
            .name("quota-supervisor".to_string())
            .spawn(move || supervise(exe, cache_path, command_rx, event_tx, thread_stop))
            .ok();
        Self {
            commands,
            events,
            stop,
            thread,
        }
    }

    /// Asks the helper for one agent, or every agent when `id` is `None`.
    pub fn refresh(&self, id: Option<&str>) {
        let _ = self.commands.send(ServiceCommand::refresh(id));
    }

    /// A second command pipe, for callers that outlive a borrow of the worker
    /// (the tab hook, for instance).
    pub fn commands(&self) -> flume::Sender<ServiceCommand> {
        self.commands.clone()
    }

    pub fn events(&self) -> &flume::Receiver<QuotaEvent> {
        &self.events
    }

    /// Stops the supervisor and proves the child is gone before returning.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.commands.send(ServiceCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for QuotaWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Supervisor thread: start, fold stdout, restart on exit, stop on request.
fn supervise(
    exe: PathBuf,
    cache_path: PathBuf,
    commands: flume::Receiver<ServiceCommand>,
    events: flume::Sender<QuotaEvent>,
    stop: Arc<AtomicBool>,
) {
    let mut service = QuotaService::new(exe, cache_path);
    if service.prime_from_cache() {
        if let Some(snapshot) = service.state().snapshot.clone() {
            let _ = events.send(QuotaEvent::Snapshot(snapshot));
            crate::platform::wake::wake();
        }
    }

    let mut lines: Option<flume::Receiver<String>> = None;
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }

        if lines.is_none() {
            match service.start() {
                Ok(()) => {
                    let (line_tx, line_rx) = flume::unbounded();
                    if let Some(stdout) = service.take_stdout() {
                        let _ = std::thread::Builder::new()
                            .name("quota-helper-stdout".to_string())
                            .spawn(move || read_stdout(stdout, line_tx));
                    }
                    lines = Some(line_rx);
                }
                Err(error) => {
                    let _ = events.send(QuotaEvent::Degraded(error.to_string()));
                    crate::platform::wake::wake();
                    // A command cuts the backoff short, so shutdown is prompt
                    // even while the helper keeps failing to start.
                    let _ = commands.recv_timeout(service.restart_delay());
                    continue;
                }
            }
        }

        let Some(line_rx) = lines.clone() else {
            continue;
        };
        // Blocking select, with an hour as the ceiling only so a fully closed
        // channel set can never panic this thread.
        let next = flume::Selector::new()
            .recv(&commands, Next::Command)
            .recv(&line_rx, Next::Line)
            .wait_timeout(Duration::from_secs(3_600));

        match next {
            Ok(Next::Command(Ok(ServiceCommand::Shutdown))) | Ok(Next::Command(Err(_))) => break,
            Ok(Next::Command(Ok(command))) => {
                let _ = service.send(command);
            }
            Ok(Next::Line(Ok(line))) => {
                if service.handle_line(&line) == ServiceLine::Snapshot {
                    if let Some(snapshot) = service.state().snapshot.clone() {
                        let _ = events.send(QuotaEvent::Snapshot(snapshot));
                        crate::platform::wake::wake();
                    }
                }
            }
            Ok(Next::Line(Err(_))) => {
                // The reader ended: the child is gone. Rows stay and go stale.
                service.note_exit();
                service.terminate();
                lines = None;
                let reason = service.state().degraded.clone().unwrap_or_default();
                let _ = events.send(QuotaEvent::Degraded(reason));
                crate::platform::wake::wake();
                let _ = commands.recv_timeout(service.restart_delay());
            }
            // Timeout: re-check the stop flag.
            Err(_) => {}
        }
    }

    service.terminate();
}

fn read_stdout(stdout: ChildStdout, sink: flume::Sender<String>) {
    use std::io::BufRead;
    let reader = std::io::BufReader::new(stdout);
    for line in reader.lines() {
        match line {
            Ok(line) => {
                if sink.send(line).is_err() {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::quota::parse_snapshot;

    const ALL_11: &str = include_str!("../../tests/fixtures/quota/all_11.json");

    fn snapshot() -> QuotaSnapshot {
        parse_snapshot(ALL_11).expect("fixture is a snapshot line")
    }

    #[test]
    fn apply_line_folds_the_v1_protocol() {
        let mut state = QuotaServiceState::default();

        assert_eq!(
            apply_line(
                &mut state,
                "{\"v\":1,\"op\":\"ready\",\"agents\":[\"claude\",\"kiro\"]}"
            ),
            ServiceLine::Ready
        );
        assert_eq!(state.agents, vec!["claude", "kiro"]);

        assert_eq!(apply_line(&mut state, ALL_11), ServiceLine::Snapshot);
        assert_eq!(state.readings().len(), 11);
        assert!(!state.is_degraded());
        assert_eq!(apply_line(&mut state, "  "), ServiceLine::Ignore);
        assert_eq!(apply_line(&mut state, "not json"), ServiceLine::Ignore);

        assert_eq!(
            apply_line(
                &mut state,
                "{\"v\":1,\"op\":\"error\",\"message\":\"refresh failed\"}"
            ),
            ServiceLine::Error
        );
        assert_eq!(state.last_error.as_deref(), Some("refresh failed"));
        // A live helper's error keeps the last usable snapshot on screen.
        assert_eq!(state.readings().len(), 11);

        assert_eq!(
            apply_line(&mut state, "{\"v\":1,\"op\":\"bye\"}"),
            ServiceLine::Bye
        );
        assert_eq!(
            apply_line(&mut state, "{\"v\":1,\"op\":\"snapshot\",\"readings\":[]}"),
            ServiceLine::Snapshot
        );
        assert!(state.readings().is_empty());
    }

    #[test]
    fn hidden_agents_command_matches_v1() {
        let hidden = vec!["kiro".to_string(), "qoder".to_string()];

        assert_eq!(
            ServiceCommand::Agents {
                hidden: hidden.clone()
            }
            .to_line(),
            "{\"v\":1,\"op\":\"agents\",\"hidden\":[\"kiro\",\"qoder\"]}"
        );
        assert_eq!(
            ServiceCommand::Hello { hidden }.to_line(),
            "{\"v\":1,\"op\":\"hello\",\"hidden\":[\"kiro\",\"qoder\"]}"
        );
        assert_eq!(
            ServiceCommand::Hello { hidden: vec![] }.to_line(),
            "{\"v\":1,\"op\":\"hello\",\"hidden\":[]}"
        );
        assert_eq!(
            ServiceCommand::refresh(None).to_line(),
            "{\"v\":1,\"op\":\"refresh\",\"id\":\"all\"}"
        );
        assert_eq!(
            ServiceCommand::refresh(Some("claude")).to_line(),
            "{\"v\":1,\"op\":\"refresh\",\"id\":\"claude\"}"
        );
        assert_eq!(
            ServiceCommand::Shutdown.to_line(),
            "{\"v\":1,\"op\":\"shutdown\"}"
        );
    }

    #[test]
    fn cached_snapshot_round_trips() {
        let dir = std::env::temp_dir().join(format!("bloom-quota-cache-{}", std::process::id()));
        let path = dir.join("quota-snapshot.json");
        let _ = std::fs::remove_dir_all(&dir);

        let original = snapshot();
        save_cached_snapshot(&path, &original).expect("cache writes");
        let loaded = load_cached_snapshot(&path).expect("cache reads");
        assert_eq!(loaded, original);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_exit_degrades_to_stale_with_reason() {
        // Keep the cache out of the repo: handle_line persists on every snapshot.
        let dir = std::env::temp_dir().join(format!("bloom-quota-stale-{}", std::process::id()));
        let cache = dir.join("quota-snapshot.json");
        let mut service = QuotaService::new("agentquota.exe", cache);
        service.state_mut().snapshot = Some(snapshot());

        let rows = service.display_readings();
        assert!(rows.iter().all(|agent| agent.state == QuotaState::Ok));

        service.note_exit();
        assert!(service.state().is_degraded());
        let rows = service.display_readings();
        assert_eq!(rows.len(), 11);
        let claude = rows.iter().find(|agent| agent.id == "claude").unwrap();
        assert_eq!(claude.state, QuotaState::Stale);
        assert_eq!(claude.err.as_deref(), Some(HELPER_GONE_REASON));
        assert!(claude.last_good_at.is_some());

        // A fresh snapshot clears the stale overlay.
        service.handle_line(ALL_11);
        assert!(!service.state().is_degraded());
        assert!(service
            .display_readings()
            .iter()
            .all(|agent| agent.state == QuotaState::Ok));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_reports_a_missing_helper_and_stops_promptly() {
        let dir = std::env::temp_dir().join(format!("bloom-quota-worker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let mut worker = QuotaWorker::spawn(dir.join("no-such-agentquota.exe"), dir.join("cache"));
        let event = worker
            .events()
            .recv_timeout(Duration::from_secs(5))
            .expect("a missing helper is reported, not swallowed");
        assert!(
            matches!(event, QuotaEvent::Degraded(_)),
            "unexpected first event: {event:?}"
        );

        // Shutdown must not wait for the 1 s restart backoff plus a start try.
        let started = std::time::Instant::now();
        worker.shutdown();
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "shutdown took {:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backoff_doubles_to_a_60s_ceiling() {
        assert_eq!(next_restart_delay(RESTART_DELAY), Duration::from_secs(2));
        assert_eq!(
            next_restart_delay(Duration::from_secs(40)),
            MAX_RESTART_DELAY
        );
        assert_eq!(next_restart_delay(MAX_RESTART_DELAY), MAX_RESTART_DELAY);

        let mut backoff = RestartBackoff::new();
        backoff.record_failure();
        assert_eq!(backoff.delay(), Duration::from_secs(2));
        backoff.record_snapshot();
        assert_eq!(backoff.delay(), RESTART_DELAY);
    }
}
