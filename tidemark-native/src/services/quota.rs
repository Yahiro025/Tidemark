//! Quota polling: Shape 1 runs `tidemark-quota`'s poller in this process.
//!
//! There is no helper daemon. The worker owns one [`Poller`] over the eleven
//! readers, a 30-second ticker with a command pipe, and the local watch (one
//! thread for provider files, the status-line relays' named events, and the
//! due-read tick). Every settled reading becomes one
//! [`tidemark_quota::protocol::ServiceAgent`], converted into the notch's
//! [`QuotaSnapshot`], cached atomically, and posted to the UI thread. The UI
//! never polls: each snapshot sends a wake.
//!
//! The cache exists for two visible guarantees. Frame one paints the last
//! snapshot from disk before the first reader answers, and a reader that fails
//! keeps its last good row as stale with its own reason instead of emptying the
//! notch.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use arc_swap::ArcSwapOption;

use tidemark_quota::local_watch::{start_local_watch, LocalWatch};
use tidemark_quota::model as wire;
use tidemark_quota::protocol::{Service, ServiceAgent, ServiceEvent};
use tidemark_quota::readers::default_readers;
use tidemark_quota::schedule::{visibility_on, Poller, Visibility};

use crate::model::quota::{
    QuotaAgent, QuotaDetail, QuotaGroup, QuotaSnapshot, QuotaState, QuotaWindow, ResetCreditGrant,
    ResetCreditKind, ResetCreditStatus, ResetCredits,
};

/// One parent-side request for the poller thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuotaCommand {
    /// One agent, or every agent when `None`.
    Refresh(Option<String>),
    /// Re-read every shown provider whose reading is older than its floor.
    /// Floor-guarded: unlike [`QuotaCommand::Refresh`], never forces a read.
    RefreshStale,
    Shutdown,
}

/// The in-process quota worker: poller, cache, command pipe, and wake sources.
pub struct QuotaWorker {
    commands: flume::Sender<QuotaCommand>,
    events: flume::Receiver<QuotaSnapshot>,
    latest: Arc<ArcSwapOption<QuotaSnapshot>>,
    thread: Option<JoinHandle<()>>,
    watchers: Option<LocalWatch>,
    /// Keeps the service alive: the poller's changed callback reaches it
    /// through a `Weak`, so dropping this would silence every snapshot.
    _service: Arc<Service>,
}

impl QuotaWorker {
    /// Live Shape 1: the eleven real readers, the local watch, and one
    /// in-process ticker. Starts no child process.
    pub fn spawn(cache_path: impl Into<PathBuf>) -> Self {
        let readers: Arc<Vec<Box<dyn wire::QuotaReader>>> = Arc::new(default_readers());
        Self::build(
            move |id| {
                readers
                    .iter()
                    .find(|reader| reader.id() == id)
                    .map(|reader| {
                        tidemark_quota::renew::read_renewing(
                            reader.as_ref(),
                            tidemark_quota::time_parse::utc_now(),
                        )
                    })
                    .unwrap_or_else(|| wire::Reading::fail("Unknown quota agent."))
            },
            cache_path.into(),
            true,
        )
    }

    /// A worker over explicit readers, for deterministic tests and benches.
    /// `watch_local` false skips the local watch thread, so a test owns every
    /// thread it starts.
    pub fn with_reader(
        read: impl Fn(&str) -> wire::Reading + Send + Sync + 'static,
        cache_path: impl Into<PathBuf>,
        watch_local: bool,
    ) -> Self {
        Self::build(read, cache_path.into(), watch_local)
    }

    fn build(
        read: impl Fn(&str) -> wire::Reading + Send + Sync + 'static,
        cache_path: PathBuf,
        watch_local: bool,
    ) -> Self {
        let visible = Visibility::new();
        let latest: Arc<ArcSwapOption<QuotaSnapshot>> = Arc::new(ArcSwapOption::from(
            load_cached_snapshot(&cache_path).map(Arc::new),
        ));
        let (event_tx, events) = flume::unbounded();
        let poller = Poller::new(read, visibility_on(&visible), || {});
        let service = Service::with_visibility(Arc::clone(&poller), visible);

        {
            let weak = Arc::downgrade(&service);
            let latest = Arc::clone(&latest);
            let cache_path = cache_path.clone();
            poller.set_changed(move || {
                let Some(service) = weak.upgrade() else {
                    return;
                };
                let snapshot = snapshot_from_event(&service.snapshot());
                // The poller serializes this callback, so a cache write and the
                // latest-snapshot store can never interleave.
                let _ = save_cached_snapshot(&cache_path, &snapshot);
                latest.store(Some(Arc::new(snapshot.clone())));
                let _ = event_tx.send(snapshot);
                crate::platform::wake::wake();
            });
        }

        let (commands, command_rx) = flume::unbounded();
        let thread = {
            let poller = Arc::clone(&poller);
            std::thread::Builder::new()
                .name("quota-poller".to_string())
                .spawn(move || run_poller(poller, command_rx))
                .ok()
        };
        let watchers = watch_local.then(|| start_local_watch(Arc::clone(&poller)));

        // In flight before `Application::new`: the first snapshot should already
        // be on the command pipe while the notch window is created.
        poller.refresh(true);

        Self {
            commands,
            events,
            latest,
            thread,
            watchers,
            _service: service,
        }
    }

    pub fn refresh(&self, id: Option<&str>) {
        let _ = self
            .commands
            .send(QuotaCommand::Refresh(id.map(str::to_string)));
    }

    /// The command pipe, for callers that outlive a borrow of the worker.
    pub fn commands(&self) -> flume::Sender<QuotaCommand> {
        self.commands.clone()
    }

    pub fn events(&self) -> &flume::Receiver<QuotaSnapshot> {
        &self.events
    }

    /// The newest snapshot, cached atomically for a caller that cannot wait.
    pub fn latest_snapshot(&self) -> Option<Arc<QuotaSnapshot>> {
        self.latest.load_full()
    }

    /// Stops the poller and the local watch; a detached reader that is still in
    /// flight is bounded by its own timeout and cannot outlive exit.
    pub fn shutdown(&mut self) {
        let _ = self.commands.send(QuotaCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Some(mut watchers) = self.watchers.take() {
            watchers.stop();
        }
    }
}

impl Drop for QuotaWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The poller thread: one tick every 30 seconds plus immediate commands.
fn run_poller(poller: Arc<Poller>, commands: flume::Receiver<QuotaCommand>) {
    loop {
        match commands.recv_timeout(tidemark_quota::roster::TICK) {
            Ok(QuotaCommand::Refresh(Some(id))) if id != "all" => poller.refresh_one(&id),
            Ok(QuotaCommand::Refresh(_)) => poller.refresh(true),
            Ok(QuotaCommand::RefreshStale) => poller.refresh_stale(),
            Ok(QuotaCommand::Shutdown) | Err(flume::RecvTimeoutError::Disconnected) => return,
            Err(flume::RecvTimeoutError::Timeout) => poller.refresh(false),
        }
    }
}

// MARK: Wire to notch conversion

/// Converts one service event into the notch model. The wire type is the
/// single source: no field is re-parsed from JSON here.
pub fn snapshot_from_event(event: &ServiceEvent) -> QuotaSnapshot {
    QuotaSnapshot {
        readings: event.readings.iter().map(agent_from_wire).collect(),
    }
}

fn agent_from_wire(agent: &ServiceAgent) -> QuotaAgent {
    QuotaAgent {
        id: agent.id.clone(),
        state: match agent.state {
            wire::State::Waiting => QuotaState::Waiting,
            wire::State::Ok => QuotaState::Ok,
            wire::State::Stale => QuotaState::Stale,
            wire::State::Failed => QuotaState::Failed,
        },
        busy: agent.busy,
        used: agent.used,
        detail: text(&agent.detail),
        err: text(&agent.err),
        help: text(&agent.help),
        plan: text(&agent.plan),
        summary: text(&agent.summary),
        reset_label: text(&agent.reset_label),
        reset_5h: agent.reset5h.map(tidemark_quota::protocol::time_text),
        observed_at: agent.observed_at.map(tidemark_quota::protocol::time_text),
        last_good_at: agent.last_good_at.map(tidemark_quota::protocol::time_text),
        buckets: agent.windows.iter().map(window_from_wire).collect(),
        groups: agent.groups.iter().map(group_from_wire).collect(),
        details: agent.details.iter().map(detail_from_wire).collect(),
        reset_credits: agent.reset_credits.as_ref().map(credits_from_wire),
    }
}

fn text(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_string())
}

fn window_from_wire(window: &wire::Window) -> QuotaWindow {
    QuotaWindow {
        label: window.label.clone(),
        used: window.used,
    }
}

fn group_from_wire(group: &wire::Group) -> QuotaGroup {
    QuotaGroup {
        name: group.name.clone(),
        buckets: group.windows.iter().map(window_from_wire).collect(),
    }
}

fn detail_from_wire(detail: &wire::Detail) -> QuotaDetail {
    QuotaDetail {
        label: detail.label.clone(),
        value: detail.value.clone(),
        reset_at: detail.reset_at.map(tidemark_quota::protocol::time_text),
        reset_text: text(&detail.reset_text),
    }
}

fn credits_from_wire(credits: &wire::ResetCredits) -> ResetCredits {
    ResetCredits {
        status: match credits.status {
            wire::ResetCreditStatus::Available => ResetCreditStatus::Available,
            wire::ResetCreditStatus::Stale => ResetCreditStatus::Stale,
            wire::ResetCreditStatus::Unsupported => ResetCreditStatus::Unsupported,
            wire::ResetCreditStatus::Unavailable => ResetCreditStatus::Unavailable,
        },
        reason: text(&credits.reason),
        observed_at: credits.observed_at.map(tidemark_quota::protocol::time_text),
        grants: credits.grants.iter().map(grant_from_wire).collect(),
    }
}

fn grant_from_wire(grant: &wire::ResetCreditGrant) -> ResetCreditGrant {
    ResetCreditGrant {
        kind: match grant.kind {
            wire::ResetCreditKind::Session => ResetCreditKind::Session,
            wire::ResetCreditKind::Weekly => ResetCreditKind::Weekly,
            wire::ResetCreditKind::Fable => ResetCreditKind::Fable,
            wire::ResetCreditKind::Full => ResetCreditKind::Full,
            wire::ResetCreditKind::Unknown => ResetCreditKind::Unknown,
        },
        count: u32::try_from(grant.count).unwrap_or(u32::MAX),
        expires_at: grant.expires_at.map(tidemark_quota::protocol::time_text),
    }
}

// MARK: Snapshot cache

/// Reads a cached snapshot. A missing or unreadable file is simply "no cache".
pub fn load_cached_snapshot(path: &Path) -> Option<QuotaSnapshot> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Writes a snapshot atomically: a temp file in the same directory, then a
/// rename, so a crash never leaves half a JSON document for frame one.
pub fn save_cached_snapshot(path: &Path, snapshot: &QuotaSnapshot) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let raw = serde_json::to_vec(snapshot).map_err(std::io::Error::other)?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, raw)?;
    std::fs::rename(&temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::quota::QUOTA_AGENT_IDS;
    use std::time::{Duration, Instant};

    const ALL_11: &str = include_str!("../../tests/fixtures/quota/all_11.json");

    fn snapshot() -> QuotaSnapshot {
        crate::model::quota::parse_snapshot(ALL_11).expect("fixture is a snapshot line")
    }

    #[test]
    fn roster_has_one_rust_source_of_truth() {
        // The notch roster and the poller roster are one list in one language.
        // No Go fixture is read, so deleting the Go tree cannot break this.
        assert_eq!(QUOTA_AGENT_IDS, tidemark_quota::roster::ITEM_ALL);
    }

    #[test]
    fn shape_1_has_no_daemon() {
        let dir = std::env::temp_dir().join(format!("tidemark-shape1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = dir.join("quota-snapshot.json");
        let mut worker = QuotaWorker::with_reader(
            |id| wire::Reading::new(7.0, format!("{id} ok")),
            &cache,
            false,
        );

        // The first snapshots arrive one reader at a time; wait for the settled
        // roster instead of asserting on whichever thread won the race.
        let deadline = Instant::now() + Duration::from_secs(10);
        let settled = loop {
            let event = worker
                .events()
                .recv_timeout(Duration::from_secs(5))
                .expect("an in-process reader must post a snapshot");
            if event.readings.len() == QUOTA_AGENT_IDS.len()
                && event
                    .readings
                    .iter()
                    .all(|agent| agent.state == QuotaState::Ok)
            {
                break event;
            }
            assert!(Instant::now() < deadline, "the poller never settled");
        };

        let ids: Vec<&str> = settled
            .readings
            .iter()
            .map(|agent| agent.id.as_str())
            .collect();
        assert_eq!(ids, QUOTA_AGENT_IDS);
        assert!(settled.readings.iter().all(|agent| agent.used == Some(7.0)));
        assert!(cache.is_file(), "the last good snapshot is cached");
        assert_eq!(
            worker
                .latest_snapshot()
                .map(|snapshot| snapshot.readings.len()),
            Some(QUOTA_AGENT_IDS.len())
        );

        // Shape 1 proof: no child daemon exists, because no spawn path exists.
        let children = crate::platform::procinfo::child_process_names();
        assert!(
            !children
                .iter()
                .any(|name| tidemark_quota::legacy::is_helper_exe_name(name.as_str())),
            "the in-process poller must spawn no quota daemon: {children:?}"
        );

        let started = Instant::now();
        worker.shutdown();
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "shutdown took {:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quota_service_protocol_fixtures_match() {
        let line =
            include_str!("../../../crates/tidemark-quota/tests/fixtures/parity/go-snapshot.jsonl");
        let event = tidemark_quota::protocol::decode_event(line).expect("the Go snapshot decodes");
        assert_eq!(event.op, "snapshot");

        let snapshot = snapshot_from_event(&event);
        assert_eq!(snapshot.readings.len(), QUOTA_AGENT_IDS.len());
        let ids: Vec<&str> = snapshot
            .readings
            .iter()
            .map(|agent| agent.id.as_str())
            .collect();
        assert_eq!(ids, QUOTA_AGENT_IDS);

        let claude = snapshot
            .readings
            .iter()
            .find(|agent| agent.id == "claude")
            .expect("claude");
        assert_eq!(claude.state, QuotaState::Ok);
        assert_eq!(claude.used, Some(22.0));
        assert!(claude
            .detail
            .as_deref()
            .unwrap_or_default()
            .starts_with("Pro · 5h 0% · week 22%"));
        assert_eq!(claude.plan.as_deref(), Some("Pro"));
        assert_eq!(claude.buckets.len(), 2);
        assert_eq!(claude.buckets[1].label, "week");
        assert_eq!(claude.buckets[1].used, 22.0);
        assert_eq!(claude.details.len(), 2);
        let credits = claude.reset_credits.as_ref().expect("credits");
        assert_eq!(credits.status, ResetCreditStatus::Unavailable);
        assert!(credits
            .reason
            .as_deref()
            .unwrap_or_default()
            .contains("Sign in"));

        let codex = snapshot
            .readings
            .iter()
            .find(|agent| agent.id == "codex")
            .expect("codex");
        assert_eq!(codex.reset_5h.as_deref(), Some("2026-12-01T09:44:33Z"));
        assert_eq!(
            codex.last_good_at.as_deref(),
            Some("2026-12-01T06:01:36.0824768Z")
        );
        let credits = codex.reset_credits.as_ref().expect("banked resets");
        assert_eq!(credits.status, ResetCreditStatus::Available);
        assert_eq!(credits.grants.len(), 1);
        assert_eq!(credits.grants[0].kind, ResetCreditKind::Unknown);
        assert_eq!(credits.grants[0].count, 2);

        let kiro = snapshot
            .readings
            .iter()
            .find(|agent| agent.id == "kiro")
            .expect("kiro");
        assert_eq!(kiro.state, QuotaState::Failed);
        assert_eq!(
            kiro.err.as_deref(),
            Some("kiro-cli isn’t installed or isn’t on PATH.")
        );
        assert!(kiro
            .help
            .as_deref()
            .unwrap_or_default()
            .contains("Check Kiro"));

        let qoder = snapshot
            .readings
            .iter()
            .find(|agent| agent.id == "qoder")
            .expect("qoder");
        assert_eq!(qoder.details[0].label, "Plan credits");
        assert_eq!(qoder.details[0].value, "0% used · 0 / 0 credits");
    }

    #[test]
    fn cached_snapshot_round_trips() {
        let dir = std::env::temp_dir().join(format!("tidemark-quota-cache-{}", std::process::id()));
        let path = dir.join("quota-snapshot.json");
        let _ = std::fs::remove_dir_all(&dir);

        let original = snapshot();
        save_cached_snapshot(&path, &original).expect("cache writes");
        let loaded = crate::services::quota::load_cached_snapshot(&path).expect("cache reads");
        assert_eq!(loaded, original);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_stale_is_guarded_while_refresh_forces() {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};

        let counts: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let dir = std::env::temp_dir().join(format!("tidemark-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut worker = QuotaWorker::with_reader(
            {
                let counts = Arc::clone(&counts);
                move |id| {
                    *counts
                        .lock()
                        .expect("counts")
                        .entry(id.to_string())
                        .or_insert(0) += 1;
                    let mut reading = wire::Reading::new(7.0, format!("{id} ok"));
                    reading.observed_at = Some(tidemark_quota::time_parse::utc_now());
                    reading
                }
            },
            dir.join("quota-snapshot.json"),
            false,
        );
        let reads = |id: &str| counts.lock().expect("counts").get(id).copied().unwrap_or(0);

        // Wait for the forced initial pass to settle on every agent.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let event = worker
                .events()
                .recv_timeout(Duration::from_secs(5))
                .expect("a counting reader posts snapshots");
            if event.readings.len() == QUOTA_AGENT_IDS.len()
                && event
                    .readings
                    .iter()
                    .all(|agent| agent.state == QuotaState::Ok)
            {
                break;
            }
            assert!(Instant::now() < deadline, "the poller never settled");
        }
        for id in QUOTA_AGENT_IDS {
            assert_eq!(reads(id), 1, "{id} reads once on the forced pass");
        }

        // Seconds after the pass every floor still holds, so the guarded path
        // starts nothing.
        worker
            .commands()
            .send(QuotaCommand::RefreshStale)
            .expect("poller takes commands");
        std::thread::sleep(Duration::from_millis(1500));
        for id in QUOTA_AGENT_IDS {
            assert_eq!(reads(id), 1, "{id} stays put on a guarded refresh");
        }

        // The forced path re-reads everything: the contrast proves the guarded
        // command maps to `refresh_stale`, not `refresh(true)`.
        worker
            .commands()
            .send(QuotaCommand::Refresh(None))
            .expect("poller takes commands");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if QUOTA_AGENT_IDS.iter().all(|id| reads(id) >= 2) {
                break;
            }
            assert!(Instant::now() < deadline, "the forced refresh never landed");
            std::thread::sleep(Duration::from_millis(50));
        }

        worker.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
