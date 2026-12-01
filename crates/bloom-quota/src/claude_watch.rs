//! Active `.claude.json` watch for Claude Code's account-bound usage cache
//! (`quota/claude_watch.go`).
//!
//! The watcher polls the active config and the sign-in file by stat only, reads
//! the config when either changes, and pushes a reading only when the cache is
//! fresh and bound to the signed-in account. Backups are never read, and a push
//! moves only Claude: it never starts a provider read or touches another agent.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use chrono::{DateTime, Utc};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
};

use crate::claude_reset_cache::claude_reset_history;
use crate::claude_snapshot::{
    claude_credential_identity, claude_credentials_path, from_unix_ms, normalize_claude_org_type,
    snapshot_fresh,
};
use crate::core_io;
use crate::model::{Reading, ResetCreditStatus};
use crate::readers::claude::{claude_sign_in, parse_claude_usage_value};
use crate::roster::CLAUDE;
use crate::schedule::Poller;

/// A stat every 500 ms: one syscall, no HTTP request, no process, and no handle
/// held between ticks. Claude Code replaces these files by rename, which would
/// end a change-notification handle without an error.
pub const CLAUDE_WATCH_POLL: Duration = Duration::from_millis(500);

/// Re-reads of a config that is still being written: four ticks, about 2 s.
pub const CLAUDE_CONFIG_RETRIES: u32 = 4;

/// One config read is capped at 8 MiB; the config on this machine is about 200 KB.
pub const CLAUDE_CONFIG_MAX_BYTES: u64 = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeConfigOutcome {
    /// Nothing to show from the config now; wait for the next change.
    Ineligible,
    /// The cache belongs to the signed-in account and is fresh.
    Verified,
    /// A read or parse failed, probably mid-write; try again next tick.
    Retry,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FileStamp {
    modified: i64,
    size: u64,
    present: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WatchStamp {
    config: FileStamp,
    credentials: FileStamp,
}

fn file_stamp(path: &Path) -> FileStamp {
    let Ok(metadata) = std::fs::metadata(path) else {
        return FileStamp::default();
    };
    if !metadata.is_file() {
        return FileStamp::default();
    }
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|age| age.as_nanos() as i64)
        .unwrap_or(0);
    FileStamp {
        modified,
        size: metadata.len(),
        present: true,
    }
}

fn watch_stamp() -> WatchStamp {
    let config = claude_active_config_path()
        .map(|path| file_stamp(&path))
        .unwrap_or_default();
    WatchStamp {
        config,
        credentials: file_stamp(&claude_credentials_path()),
    }
}

/// The global config Claude Code reads now: `CLAUDE_CONFIG_DIR/.claude.json`
/// when that is set, else `~/.claude.json`. Backups are never read.
pub fn claude_active_config_path() -> Option<PathBuf> {
    match std::env::var("CLAUDE_CONFIG_DIR") {
        Ok(dir) if !dir.trim().is_empty() => Some(PathBuf::from(dir.trim()).join(".claude.json")),
        _ => {
            let home = crate::proc_win::home_dir();
            if home.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(home).join(".claude.json"))
            }
        }
    }
}

/// A read of the sign-in file. The seam lets a test change the sign-in between
/// the watcher's two reads.
pub type CredentialReader = fn() -> io::Result<Vec<u8>>;

pub fn read_claude_credentials() -> io::Result<Vec<u8>> {
    core_io::share_read_file(&claude_credentials_path())
}

/// One published reading from the config cache. `None` means nothing may move
/// the widget; `Verified` only when the cache names the signed-in account.
pub fn claude_config_push(
    now: DateTime<Utc>,
    read_credentials: impl Fn() -> io::Result<Vec<u8>>,
) -> (Option<Reading>, ClaudeConfigOutcome) {
    let Some(path) = claude_active_config_path() else {
        return (None, ClaudeConfigOutcome::Ineligible);
    };
    let before = match read_credentials() {
        Ok(bytes) => bytes,
        Err(error) => return (None, read_outcome(&error)),
    };
    let identity = claude_credential_identity(&core_io::text_of(&before));
    if identity.is_empty() {
        return (None, ClaudeConfigOutcome::Ineligible);
    }
    let raw = match read_config_bounded(&path) {
        Ok(bytes) => bytes,
        Err(error) => return (None, read_outcome(&error)),
    };
    let Ok(config) = serde_json::from_slice::<crate::claude_snapshot::ClaudeConfigCache>(&raw)
    else {
        return (None, ClaudeConfigOutcome::Retry);
    };
    let after = match read_credentials() {
        Ok(bytes) => bytes,
        Err(error) => return (None, read_outcome(&error)),
    };
    if claude_credential_identity(&core_io::text_of(&after)) != identity {
        return (None, ClaudeConfigOutcome::Retry);
    }
    let credentials_info = match std::fs::metadata(claude_credentials_path()) {
        Ok(metadata) => metadata,
        Err(error) => return (None, read_outcome(&error)),
    };
    let (Some(account), Some(cache)) = (
        config.oauth_account.as_ref(),
        config.cached_usage_utilization.as_ref(),
    ) else {
        return (None, ClaudeConfigOutcome::Ineligible);
    };
    if account.account_uuid.is_empty()
        || cache.account_uuid != account.account_uuid
        || cache.fetched_at_ms <= 0
    {
        return (None, ClaudeConfigOutcome::Ineligible);
    }
    let Some(utilization) = cache.utilization.as_ref() else {
        return (None, ClaudeConfigOutcome::Ineligible);
    };
    if utilization.is_null() {
        return (None, ClaudeConfigOutcome::Ineligible);
    }
    let Some(observed_at) = from_unix_ms(cache.fetched_at_ms) else {
        return (None, ClaudeConfigOutcome::Ineligible);
    };
    let signed_in_at = credentials_info
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|age| DateTime::from_timestamp(age.as_secs() as i64, age.subsec_nanos()));
    if let Some(signed_in_at) = signed_in_at {
        if observed_at < signed_in_at {
            return (None, ClaudeConfigOutcome::Ineligible);
        }
    }
    if observed_at > now + chrono::Duration::seconds(30) || now - observed_at > snapshot_fresh() {
        return (None, ClaudeConfigOutcome::Ineligible);
    }
    let mut plan = claude_sign_in(&core_io::text_of(&before))
        .plan
        .map(|plan| plan.trim().to_string())
        .unwrap_or_default();
    if plan.is_empty() {
        plan = normalize_claude_org_type(&account.organization_type);
    }
    let plan = (!plan.is_empty()).then_some(plan.as_str());
    let mut reading = parse_claude_usage_value(utilization, plan, now, true);
    if !reading.ok() {
        return (None, ClaudeConfigOutcome::Ineligible);
    }
    // The reading keeps the cache's own time, so the widget reports the data's
    // age, not the time the file was seen.
    reading.observed_at = Some(observed_at);
    if let Some(history) = claude_reset_history(&identity, now) {
        if let Some(credits) = history.reset_credits {
            if !credits.grants.is_empty() {
                let mut verified = credits;
                // The grants were Available when verified; their own observation
                // time shows how old they are.
                verified.status = ResetCreditStatus::Available;
                reading.reset_credits = Some(verified);
                return (Some(reading), ClaudeConfigOutcome::Verified);
            }
        }
    }
    reading.reset_credits = Some(crate::model::ResetCredits {
        status: ResetCreditStatus::Unavailable,
        reason: "Banked resets have not been verified for this sign-in.".to_string(),
        observed_at: None,
        grants: Vec::new(),
    });
    (Some(reading), ClaudeConfigOutcome::Verified)
}

fn read_config_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = core_io::share_open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > CLAUDE_CONFIG_MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Claude config is not a regular file within the read cap",
        ));
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(CLAUDE_CONFIG_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > CLAUDE_CONFIG_MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Claude config is not a regular file within the read cap",
        ));
    }
    Ok(bytes)
}

fn read_outcome(error: &io::Error) -> ClaudeConfigOutcome {
    if error.kind() == io::ErrorKind::NotFound || error.kind() == io::ErrorKind::InvalidData {
        ClaudeConfigOutcome::Ineligible
    } else {
        ClaudeConfigOutcome::Retry
    }
}

type WatchRead = Box<dyn Fn(DateTime<Utc>) -> (Option<Reading>, ClaudeConfigOutcome)>;

/// Reads the config only when one of its files changed, or while an incomplete
/// read is being retried. Tests drive `tick` directly, so no timing is involved.
pub struct ClaudeConfigWatch {
    poller: Arc<Poller>,
    read: WatchRead,
    seen: WatchStamp,
    retries: u32,
}

impl ClaudeConfigWatch {
    pub fn new(poller: Arc<Poller>) -> Self {
        Self::with_reader(poller, |now| {
            claude_config_push(now, read_claude_credentials)
        })
    }

    pub fn with_reader(
        poller: Arc<Poller>,
        read: impl Fn(DateTime<Utc>) -> (Option<Reading>, ClaudeConfigOutcome) + 'static,
    ) -> Self {
        ClaudeConfigWatch {
            poller,
            read: Box::new(read),
            seen: WatchStamp::default(),
            retries: 0,
        }
    }

    pub fn tick(&mut self, now: DateTime<Utc>) {
        let stamp = watch_stamp();
        if stamp != self.seen {
            self.seen = stamp;
            self.retries = CLAUDE_CONFIG_RETRIES;
        } else if self.retries == 0 {
            return;
        }
        let (reading, outcome) = (self.read)(now);
        match outcome {
            ClaudeConfigOutcome::Verified => {
                self.retries = 0;
                if let Some(reading) = reading {
                    // Observe moves the widget only for a newer observation, so
                    // an unchanged cache re-read after a redraw raises no change.
                    self.poller.observe(CLAUDE, reading);
                }
            }
            ClaudeConfigOutcome::Retry => self.retries = self.retries.saturating_sub(1),
            ClaudeConfigOutcome::Ineligible => self.retries = 0,
        }
    }
}

/// Push Claude Code's cached usage to `poller` until `stop` closes its sender.
pub fn watch_claude_config(poller: Arc<Poller>, stop: Receiver<()>) {
    let mut watch = ClaudeConfigWatch::new(poller);
    loop {
        match stop.recv_timeout(CLAUDE_WATCH_POLL) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => watch.tick(Utc::now()),
        }
    }
}

/// The status-line bridge's wake event. `agentquota.exe` signals it after
/// writing a snapshot; Bloom waits on it so a status-line update refreshes
/// Claude immediately instead of on the five-minute cadence.
pub const CLAUDE_SNAPSHOT_EVENT: &str = "Local\\BloomClaudeSnapshotUpdated";

/// How long one event wait runs before the watcher re-checks its stop channel.
pub const CLAUDE_SNAPSHOT_WAIT: Duration = Duration::from_millis(250);

fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A private event name for a test, so parallel runs never share one wait.
pub fn claude_snapshot_event_name_for(scope: &str) -> String {
    format!("{CLAUDE_SNAPSHOT_EVENT}-{scope}")
}

/// An event handle owned by its creator; the watcher opens or creates the same
/// auto-reset event by name.
pub struct ClaudeSnapshotEvent(HANDLE);

impl ClaudeSnapshotEvent {
    /// Creates the event, or opens the existing one. `None` only when the name
    /// cannot be created, which leaves the config watch as the only source.
    pub fn create(name: &str) -> Option<Self> {
        let event_wide = wide(name);
        unsafe { CreateEventW(None, false, false, PCWSTR(event_wide.as_ptr())) }
            .ok()
            .map(ClaudeSnapshotEvent)
    }

    pub fn signal(&self) -> bool {
        unsafe { SetEvent(self.0).is_ok() }
    }
}

impl Drop for ClaudeSnapshotEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Signals the named event. A Bloom that is not running means no event exists,
/// so this is a failed `OpenEventW` and returns in well under a millisecond.
pub fn signal_claude_snapshot_event_named(name: &str) -> bool {
    let event_wide = wide(name);
    unsafe {
        let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_wide.as_ptr())) else {
            return false;
        };
        let signalled = SetEvent(event).is_ok();
        let _ = CloseHandle(event);
        signalled
    }
}

/// Signals the shipping wake event. Never fails the caller.
pub fn signal_claude_snapshot_event() -> bool {
    signal_claude_snapshot_event_named(CLAUDE_SNAPSHOT_EVENT)
}

/// Wait on the shipping event and refresh only Claude.
pub fn watch_claude_snapshot_event(poller: Arc<Poller>, stop: Receiver<()>) {
    watch_claude_snapshot_event_named(CLAUDE_SNAPSHOT_EVENT, poller, stop);
}

/// Wait on `event_name` and refresh only Claude. A status-line update carries
/// nothing for the other ten agents, so none of them may be re-read.
pub fn watch_claude_snapshot_event_named(
    event_name: &str,
    poller: Arc<Poller>,
    stop: Receiver<()>,
) {
    let Some(event) = ClaudeSnapshotEvent::create(event_name) else {
        return;
    };
    loop {
        match stop.try_recv() {
            Ok(()) | Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        let waited =
            unsafe { WaitForSingleObject(event.0, CLAUDE_SNAPSHOT_WAIT.as_millis() as u32) };
        if waited == WAIT_OBJECT_0 {
            poller.refresh_one(CLAUDE);
        } else if waited != WAIT_TIMEOUT {
            // A broken handle must not spin; keep the config watch alive.
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Both Claude wake sources with one stop switch. Dropping the value joins
/// both threads, so a shutdown never leaves a watcher behind.
#[derive(Default)]
pub struct ClaudeWatchers {
    stops: Vec<Sender<()>>,
    threads: Vec<JoinHandle<()>>,
}

impl ClaudeWatchers {
    pub fn stop(&mut self) {
        self.stops.clear();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for ClaudeWatchers {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts the config watch and the status-line wake watch. Neither thread
/// starts a provider read: the config watch observes a verified cache, and the
/// event watch refreshes Claude alone.
pub fn start_claude_watchers(poller: Arc<Poller>) -> ClaudeWatchers {
    let mut watchers = ClaudeWatchers::default();

    let (stop, stopped) = std::sync::mpsc::channel();
    watchers.stops.push(stop);
    let for_config = Arc::clone(&poller);
    if let Ok(thread) = std::thread::Builder::new()
        .name("claude-config-watch".to_string())
        .spawn(move || watch_claude_config(for_config, stopped))
    {
        watchers.threads.push(thread);
    }

    let (stop, stopped) = std::sync::mpsc::channel();
    watchers.stops.push(stop);
    let for_event = Arc::clone(&poller);
    if let Ok(thread) = std::thread::Builder::new()
        .name("claude-snapshot-watch".to_string())
        .spawn(move || watch_claude_snapshot_event(for_event, stopped))
    {
        watchers.threads.push(thread);
    }

    watchers
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Reading;
    use crate::schedule::Poller;

    #[test]
    fn snapshot_event_wakes_only_claude_refresh() {
        let name = claude_snapshot_event_name_for(&format!("wake-{}", std::process::id()));
        let event = ClaudeSnapshotEvent::create(&name).expect("test event");
        let (reads, read_log) = std::sync::mpsc::channel();
        let poller = Poller::new(
            move |id| {
                let _ = reads.send(id.to_string());
                Reading::new(5.0, "ok")
            },
            |_| true,
            || {},
        );

        let (stop, stopped) = std::sync::mpsc::channel();
        let watcher = std::thread::spawn({
            let poller = Arc::clone(&poller);
            move || watch_claude_snapshot_event_named(&name, poller, stopped)
        });

        // The watcher opens this same event; a signal that lands before its
        // first wait still wakes it, because the event stays signalled. Retry
        // only until the watcher thread has reached its wait.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let first = loop {
            assert!(event.signal(), "the test event must stay signalable");
            if let Ok(id) = read_log.recv_timeout(Duration::from_millis(100)) {
                break id;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the watcher never refreshed Claude"
            );
        };
        assert_eq!(first, "claude", "only Claude may be re-read");
        assert!(
            read_log.recv_timeout(Duration::from_millis(300)).is_err(),
            "a snapshot wake must touch no other reader"
        );

        drop(stop);
        watcher.join().expect("the watcher stops on its channel");
    }

    #[test]
    fn signalling_without_a_listener_is_a_fast_no_op() {
        let name = claude_snapshot_event_name_for(&format!("absent-{}", std::process::id()));
        let started = std::time::Instant::now();
        assert!(!signal_claude_snapshot_event_named(&name));
        assert!(started.elapsed() < Duration::from_millis(50));
    }
}
