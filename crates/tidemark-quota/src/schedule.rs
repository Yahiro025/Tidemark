//! The readings book and the poller (`quota/schedule.go`).
//!
//! Unlike Hover, the last good reading is kept beside the latest attempt: a
//! failed re-read goes [`State::Stale`] instead of wiping a good number. At most
//! one read per agent is in flight.
//!
//! When a read starts follows ADR 0001 (`docs/adr/0001-quota-freshness-signals.md`)
//! through [`roster::policy`]: a heartbeat that runs faster while the provider
//! shows local activity, a debounced activity trigger, a wake just after a quota
//! window resets, and a re-read when the popover opens on an old reading. Every
//! wake except a forced refresh honours the provider's floor, so local activity
//! cannot drive a provider into a 429, and no reading replaces one observed later.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::model::{Reading, State};
use crate::roster::{self, Policy, PushRule, ACTIVE_WINDOW, DEBOUNCE, ITEM_ALL, RESET_GRACE};

#[derive(Clone, Debug)]
struct Stamped {
    reading: Reading,
    at: DateTime<Utc>,
}

/// The readings, which reads are under way, and what each provider's next read
/// is waiting for.
#[derive(Default)]
pub struct Book {
    readings: HashMap<String, Stamped>,
    good: HashMap<String, Stamped>,
    busy: HashSet<String>,
    /// When the newest read started. Heartbeats and floors count from here, so
    /// a slow read never stretches the interval.
    started: HashMap<String, DateTime<Utc>>,
    /// Replay seeds start no scheduled read before this instant.
    held: HashMap<String, DateTime<Utc>>,
    /// The newest local activity: a trigger, a push, or the provider's app running.
    active: HashMap<String, DateTime<Utc>>,
    /// An unanswered trigger: when its activity began and when it last moved.
    pending: HashMap<String, (DateTime<Utc>, DateTime<Utc>)>,
    /// The observation time of the newest accepted push.
    pushed: HashMap<String, DateTime<Utc>>,
    /// Just after the earliest future reset in the good reading.
    reset_wake: HashMap<String, DateTime<Utc>>,
}

impl Book {
    pub fn new() -> Self {
        Self::default()
    }

    /// The display state, the reading to show (last good when stale), the
    /// latest error detail, and whether there is any reading at all.
    pub fn state_of(&self, id: &str) -> (State, Reading, String, bool) {
        let Some(latest) = self.readings.get(id) else {
            return (State::Waiting, Reading::default(), String::new(), false);
        };
        if latest.reading.ok() {
            return (State::Ok, latest.reading.clone(), String::new(), true);
        }
        if let Some(good) = self.good.get(id) {
            return (
                State::Stale,
                good.reading.clone(),
                latest.reading.detail.clone(),
                true,
            );
        }
        (
            State::Failed,
            Reading::default(),
            latest.reading.detail.clone(),
            true,
        )
    }

    /// Whether the latest read failed while an earlier one was good.
    pub fn stale(&self, id: &str) -> bool {
        match self.readings.get(id) {
            Some(latest) if !latest.reading.ok() => self.good.contains_key(id),
            _ => false,
        }
    }

    /// The newest good reading and when it was kept.
    pub fn last_good(&self, id: &str) -> Option<(Reading, DateTime<Utc>)> {
        self.good
            .get(id)
            .map(|stamped| (stamped.reading.clone(), stamped.at))
    }

    /// Drop what is off, then mark the ids due for a read, in the order given.
    /// Returns whether anything was dropped and the ids to start.
    pub fn refresh(&mut self, on: &[&str], force: bool, now: DateTime<Utc>) -> (bool, Vec<String>) {
        let keep = |id: &String| on.contains(&id.as_str());
        let shown = self.readings.len() + self.good.len();
        self.readings.retain(|id, _| keep(id));
        self.good.retain(|id, _| keep(id));
        let dropped = self.readings.len() + self.good.len() != shown;
        // The schedule goes with the reading, so a provider shown again is due at once.
        for times in [
            &mut self.started,
            &mut self.held,
            &mut self.active,
            &mut self.pushed,
            &mut self.reset_wake,
        ] {
            times.retain(|id, _| keep(id));
        }
        self.pending.retain(|id, _| keep(id));
        let mut start = Vec::new();
        for id in on {
            if self.refresh_one(id, force, now) {
                start.push((*id).to_string());
            }
        }
        (dropped, start)
    }

    /// Start one provider's read when it is due, or now when forced, without
    /// pruning or starting any other provider.
    pub fn refresh_one(&mut self, id: &str, force: bool, now: DateTime<Utc>) -> bool {
        if self.busy.contains(id) || !(force || self.due(id, now)) {
            return false;
        }
        self.start(id, now);
        true
    }

    fn start(&mut self, id: &str, now: DateTime<Utc>) {
        self.busy.insert(id.to_string());
        self.started.insert(id.to_string(), now);
        // This read answers every wake that was waiting for one.
        self.pending.remove(id);
        self.reset_wake.remove(id);
        self.held.remove(id);
    }

    /// Whether a read is owed now: the heartbeat, or a trigger or reset wake
    /// that the provider's floor allows.
    fn due(&self, id: &str, now: DateTime<Utc>) -> bool {
        if self.held.get(id).is_some_and(|until| now < *until) {
            return false;
        }
        let policy = roster::policy(id);
        let floor = span(policy.floor);
        let started = self.started.get(id).copied();
        if started.is_none_or(|at| now >= at + floor) {
            let triggered = self
                .pending
                .get(id)
                .is_some_and(|&(first, last)| now >= last + span(DEBOUNCE) || now >= first + floor);
            let resetting = self.reset_wake.get(id).is_some_and(|at| now >= *at);
            if triggered || resetting {
                return true;
            }
        }
        let since = match policy.push {
            // The push stands in for a read, so the heartbeat runs from the newer.
            PushRule::Replaces => started.max(self.pushed.get(id).copied()),
            PushRule::None | PushRule::Slows(_) => started,
        };
        since.is_none_or(|since| now >= since + self.heartbeat(id, policy, now))
    }

    /// The heartbeat now: slower while a push that leaves rows out is fresh,
    /// faster while the provider shows local activity.
    fn heartbeat(&self, id: &str, policy: Policy, now: DateTime<Utc>) -> chrono::Duration {
        if let PushRule::Slows(interval) = policy.push {
            if self
                .pushed
                .get(id)
                .is_some_and(|at| now - *at < span(interval))
            {
                return span(interval);
            }
        }
        let active = self
            .active
            .get(id)
            .is_some_and(|at| now - *at < span(ACTIVE_WINDOW));
        span(if active { policy.active } else { policy.idle })
    }

    /// A read finished; keep it only while the quota is still on. Good readings
    /// also refresh the last-good slot; failures leave it so the widget can go
    /// stale.
    pub fn finished(
        &mut self,
        id: &str,
        reading: Reading,
        still_on: bool,
        now: DateTime<Utc>,
    ) -> bool {
        self.busy.remove(id);
        if !still_on || self.older_than_good(id, &reading) {
            return false;
        }
        self.keep(id, reading, now);
        true
    }

    /// Store a quota push seen outside a provider read. It moves the widget only
    /// forward, answers a trigger whose activity it already reflects, and marks
    /// the provider active. It never starts a read or touches the busy flag.
    pub fn observed(&mut self, id: &str, reading: Reading, now: DateTime<Utc>) -> bool {
        let Some(observed_at) = reading.observed_at else {
            return false;
        };
        let previous = self.good.get(id).and_then(|good| good.reading.observed_at);
        if !reading.ok() || previous.is_some_and(|previous| observed_at <= previous) {
            return false;
        }
        self.pushed.insert(id.to_string(), observed_at);
        let active = self.active.entry(id.to_string()).or_insert(observed_at);
        *active = (*active).max(observed_at);
        if self
            .pending
            .get(id)
            .is_some_and(|&(first, _)| first <= observed_at)
        {
            self.pending.remove(id);
        }
        self.keep(id, reading, now);
        true
    }

    /// Store the latest reading. A good one becomes the last good and moves the
    /// reset wake to its earliest future reset.
    fn keep(&mut self, id: &str, reading: Reading, now: DateTime<Utc>) {
        self.readings.insert(
            id.to_string(),
            Stamped {
                reading: reading.clone(),
                at: now,
            },
        );
        if !reading.ok() {
            return;
        }
        match next_reset(&reading, now) {
            Some(reset) => {
                self.reset_wake
                    .insert(id.to_string(), reset + span(RESET_GRACE));
            }
            None => {
                self.reset_wake.remove(id);
            }
        }
        self.good
            .insert(id.to_string(), Stamped { reading, at: now });
    }

    /// No good reading dated before the one already shown may move the widget
    /// back: a slow read that started before a push can finish after it.
    fn older_than_good(&self, id: &str, reading: &Reading) -> bool {
        let previous = self.good.get(id).and_then(|good| good.reading.observed_at);
        match (previous, reading.observed_at) {
            (Some(previous), Some(observed)) => reading.ok() && observed < previous,
            _ => false,
        }
    }

    /// Local activity: one read once it pauses for [`DEBOUNCE`], or once the
    /// floor has passed since it began, and the active heartbeat meanwhile.
    pub fn trigger(&mut self, id: &str, now: DateTime<Utc>) {
        self.active.insert(id.to_string(), now);
        self.pending
            .entry(id.to_string())
            .and_modify(|(_, last)| *last = now)
            .or_insert((now, now));
    }

    /// The provider's app is running: the active heartbeat, no read of its own.
    pub fn alive(&mut self, id: &str, now: DateTime<Utc>) {
        self.active.insert(id.to_string(), now);
    }

    /// The popover opened: start a read for each id whose shown reading is at
    /// least its floor old, when the floor allows a read.
    pub fn refresh_stale(&mut self, on: &[&str], now: DateTime<Utc>) -> Vec<String> {
        let mut start = Vec::new();
        for id in on {
            let floor = span(roster::policy(id).floor);
            let fresh = self
                .good
                .get(*id)
                .is_some_and(|good| now - good.reading.observed_at.unwrap_or(good.at) < floor);
            let allowed = self.started.get(*id).is_none_or(|at| now >= *at + floor);
            if !fresh && allowed && !self.busy.contains(*id) {
                self.start(id, now);
                start.push((*id).to_string());
            }
        }
        start
    }

    /// Drop everything about a provider that went off. Returns whether it
    /// showed a reading.
    fn forget(&mut self, id: &str) -> bool {
        let shown = self.readings.remove(id).is_some() | self.good.remove(id).is_some();
        for times in [
            &mut self.started,
            &mut self.held,
            &mut self.active,
            &mut self.pushed,
            &mut self.reset_wake,
        ] {
            times.remove(id);
        }
        self.pending.remove(id);
        shown
    }

    pub fn busy(&self, id: &str) -> bool {
        self.busy.contains(id)
    }

    /// Seed a reading as already settled, with no scheduled read for an hour.
    /// Replay uses this so a scripted session is deterministic and starts no reads.
    pub fn seed(&mut self, id: &str, reading: Reading, at: DateTime<Utc>) {
        self.readings.insert(
            id.to_string(),
            Stamped {
                reading: reading.clone(),
                at,
            },
        );
        if reading.ok() {
            self.good.insert(id.to_string(), Stamped { reading, at });
        }
        self.held
            .insert(id.to_string(), at + chrono::Duration::hours(1));
    }
}

/// The earliest window reset still ahead in `reading`.
fn next_reset(reading: &Reading, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    reading
        .reset5h
        .into_iter()
        .chain(reading.details.iter().filter_map(|detail| detail.reset_at))
        .filter(|reset| *reset > now)
        .min()
}

/// Roster spans are seconds to minutes, far inside chrono's range.
fn span(duration: Duration) -> chrono::Duration {
    chrono::Duration::from_std(duration).expect("roster spans are minutes")
}

/// The book, the reader and a callback for changes.
pub struct Poller {
    book: Mutex<Book>,
    read: Box<dyn Fn(&str) -> Reading + Send + Sync>,
    is_on: Box<dyn Fn(&str) -> bool + Send + Sync>,
    changed: Mutex<Box<dyn Fn() + Send + Sync>>,
    frozen: std::sync::atomic::AtomicBool,
}

impl Poller {
    pub fn new(
        read: impl Fn(&str) -> Reading + Send + Sync + 'static,
        is_on: impl Fn(&str) -> bool + Send + Sync + 'static,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Poller {
            book: Mutex::new(Book::new()),
            read: Box::new(read),
            is_on: Box::new(is_on),
            changed: Mutex::new(Box::new(changed)),
            frozen: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Replay mode: readings are a static snapshot source, so no scheduled or
    /// forced read starts. Keeps a scripted protocol session deterministic.
    pub fn freeze_reads(&self) {
        self.frozen.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn reads_frozen(&self) -> bool {
        self.frozen.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Replace the changed callback, used by the service to install its writer.
    pub fn set_changed(&self, changed: impl Fn() + Send + Sync + 'static) {
        *self.changed.lock().unwrap_or_else(|e| e.into_inner()) = Box::new(changed);
    }

    fn changed(&self) {
        let guard = self.changed.lock().unwrap_or_else(|e| e.into_inner());
        guard();
    }

    pub fn reading(&self, id: &str) -> Option<Reading> {
        self.book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .readings
            .get(id)
            .map(|stamped| stamped.reading.clone())
    }

    /// What the widget paints: state + reading to show + error + presence.
    pub fn display(&self, id: &str) -> (State, Reading, String, bool) {
        self.book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state_of(id)
    }

    pub fn busy(&self, id: &str) -> bool {
        self.book.lock().unwrap_or_else(|e| e.into_inner()).busy(id)
    }

    /// The newest good reading and its time, for "last good N min ago".
    pub fn last_good_at(&self, id: &str) -> Option<(Reading, DateTime<Utc>)> {
        self.book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_good(id)
    }

    pub fn stale(&self, id: &str) -> bool {
        self.book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stale(id)
    }

    /// Seed a reading for replay; see [`Book::seed`].
    pub fn seed(&self, id: &str, reading: Reading, at: DateTime<Utc>) {
        self.book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .seed(id, reading, at);
    }

    /// Whether `id` is shown, so a local watch can skip a hidden provider's files.
    pub fn is_on(&self, id: &str) -> bool {
        (self.is_on)(id)
    }

    /// Start whatever is due, or every shown provider when forced. The local
    /// watch calls this each tick, so a debounced trigger or a reset wake starts
    /// within one tick.
    pub fn refresh(self: &Arc<Self>, force: bool) {
        if self.reads_frozen() {
            return;
        }
        let on: Vec<&str> = ITEM_ALL
            .iter()
            .copied()
            .filter(|id| (self.is_on)(id))
            .collect();
        let (dropped, start) = {
            let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
            book.refresh(&on, force, Utc::now())
        };
        if dropped {
            self.changed();
        }
        run_detached(Arc::clone(self), start);
    }

    /// Request a read of just `id`; other readings and in-flight work stay.
    pub fn refresh_one(self: &Arc<Self>, id: &str) {
        if self.reads_frozen() {
            return;
        }
        if !(self.is_on)(id) {
            let changed = self
                .book
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .forget(id);
            if changed {
                self.changed();
            }
            return;
        }
        let start = {
            let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
            if book.refresh_one(id, true, Utc::now()) {
                vec![id.to_string()]
            } else {
                Vec::new()
            }
        };
        run_detached(Arc::clone(self), start);
    }

    /// The popover opened: re-read each shown provider whose reading is older
    /// than its floor, when the floor allows. Unlike Refresh, this can never
    /// push a provider into a 429.
    pub fn refresh_stale(self: &Arc<Self>) {
        if self.reads_frozen() {
            return;
        }
        let on: Vec<&str> = ITEM_ALL
            .iter()
            .copied()
            .filter(|id| (self.is_on)(id))
            .collect();
        let start = self
            .book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .refresh_stale(&on, Utc::now());
        run_detached(Arc::clone(self), start);
    }

    /// Hand the poller a quota push seen outside a read; see [`Book::observed`].
    pub fn observe(&self, id: &str, reading: Reading) {
        if !(self.is_on)(id) {
            return;
        }
        let kept = self
            .book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .observed(id, reading, Utc::now());
        if kept {
            self.changed();
        }
    }

    /// Local activity for `id`; a later [`Poller::refresh`] starts its read once
    /// the debounce and the floor allow.
    pub fn trigger(&self, id: &str) {
        if (self.is_on)(id) {
            self.book
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .trigger(id, Utc::now());
        }
    }

    /// `id`'s app is running, so it keeps its active heartbeat.
    pub fn alive(&self, id: &str) {
        if (self.is_on)(id) {
            self.book
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .alive(id, Utc::now());
        }
    }
}

/// A read whose work runs on its own thread, as Go's poller does.
pub fn run_detached(poller: Arc<Poller>, ids: Vec<String>) {
    for id in ids {
        let poller = Arc::clone(&poller);
        std::thread::spawn(move || {
            let read = &poller.read;
            // A panicking reader is one failed row, not a dead poller: the
            // thread boundary is the containment point, and `finished` always
            // clears the busy flag so the agent cannot wedge.
            let reading = catch_unwind(AssertUnwindSafe(|| read(&id)))
                .unwrap_or_else(|payload| Reading::fail(panic_detail(payload.as_ref())));
            if !reading.ok() {
                crate::logf!("quota {id}: {}", reading.detail);
            }
            let still_on = (poller.is_on)(&id);
            let kept = poller
                .book
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .finished(&id, reading, still_on, Utc::now());
            if kept {
                poller.changed();
            }
        });
    }
}

/// The message a panicking reader left behind, so its failed row explains itself.
fn panic_detail(payload: &(dyn Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "reader panicked".to_string());
    format!("quota reader panicked: {text}")
}

/// The parent's hidden set, shared with the poller's `is_on`.
#[derive(Clone, Default)]
pub struct Visibility {
    hidden: Arc<std::sync::RwLock<HashSet<String>>>,
}

impl Visibility {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `id` should be polled and shown.
    pub fn on(&self, id: &str) -> bool {
        !self
            .hidden
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(id)
    }

    /// Replace the hidden set. Ids outside `ITEM_ALL` are ignored, so a newer
    /// parent may name an agent this build does not have.
    pub fn set_hidden(&self, ids: &[String]) {
        let next: HashSet<String> = ids
            .iter()
            .filter(|id| crate::roster::is_known(id))
            .cloned()
            .collect();
        *self.hidden.write().unwrap_or_else(|e| e.into_inner()) = next;
    }
}

/// A `Visibility`'s `on` as a boxed closure for [`Poller::new`].
pub fn visibility_on(visible: &Visibility) -> impl Fn(&str) -> bool + Send + Sync + 'static {
    let visible = visible.clone();
    move |id| visible.on(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_700_000_000 + secs, 0).unwrap()
    }

    #[test]
    fn reads_what_is_on_once_the_interval_has_passed() {
        let mut book = Book::new();
        let t0 = at(0);
        let both = ["kiro", "antigravity"];
        assert_eq!(
            book.refresh(&both, false, t0),
            (false, vec!["kiro".into(), "antigravity".into()])
        );
        // Under way: not started twice, even when forced.
        assert_eq!(book.refresh(&both, true, t0), (false, vec![]));
        assert!(book.finished("kiro", Reading::fail("x"), true, t0));
        assert!(book.finished("antigravity", Reading::fail("y"), true, t0));
        assert_eq!(book.refresh(&both, false, at(299)), (false, vec![]));
        assert_eq!(
            book.refresh(&both, false, at(300)),
            (false, vec!["kiro".into(), "antigravity".into()])
        );
    }

    #[test]
    fn a_failed_reread_goes_stale_and_keeps_the_good_number() {
        let mut book = Book::new();
        let t0 = at(0);
        assert!(book.refresh_one("copilot", true, t0));
        assert!(book.finished("copilot", Reading::new(42.0, "ok"), true, t0));
        assert!(book.refresh_one("copilot", true, at(31)));
        assert!(book.finished("copilot", Reading::fail("offline"), true, at(31)));
        let (state, reading, err, present) = book.state_of("copilot");
        assert!(present);
        assert_eq!(state, State::Stale);
        assert_eq!(reading.used, Some(42.0));
        assert_eq!(err, "offline");
        assert!(book.stale("copilot"));
    }

    #[test]
    fn claude_interval_is_five_minutes() {
        let mut book = Book::new();
        let t0 = at(0);
        assert!(book.refresh_one("claude", false, t0));
        assert!(book.finished("claude", Reading::new(30.0, "ok"), true, at(2)));
        assert!(!book.refresh_one("claude", false, at(30)));
        assert!(!book.refresh_one("claude", false, at(240)));
        assert!(book.refresh_one("claude", false, at(300)));
        assert!(book.finished("claude", Reading::new(30.0, "ok"), true, at(302)));
        assert!(book.refresh_one("claude", true, at(310)));
    }

    #[test]
    fn a_slower_claude_read_does_not_move_the_widget_back() {
        let mut book = Book::new();
        let mut newer = Reading::new(20.0, "newer");
        newer.observed_at = Some(at(100));
        assert!(book.finished("claude", newer, true, at(0)));
        let mut older = Reading::new(30.0, "older");
        older.observed_at = Some(at(50));
        assert!(!book.finished("claude", older, true, at(1)));
        assert_eq!(book.state_of("claude").1.used, Some(20.0));
    }

    #[test]
    fn observe_only_moves_forward() {
        let mut book = Book::new();
        let mut first = Reading::new(10.0, "first");
        first.observed_at = Some(at(10));
        assert!(book.observed("claude", first.clone(), at(10)));
        assert!(!book.observed("claude", first.clone(), at(11)));
        let mut next = Reading::new(20.0, "next");
        next.observed_at = Some(at(20));
        assert!(book.observed("claude", next, at(20)));
        let mut undated = Reading::new(30.0, "undated");
        undated.observed_at = None;
        assert!(!book.observed("claude", undated, at(30)));
    }

    #[test]
    fn visibility_ignores_unknown_ids_and_filters_reads() {
        let visible = Visibility::new();
        visible.set_hidden(&["claude".into(), "nope".into()]);
        assert!(!visible.on("claude"));
        assert!(visible.on("nope"));
        assert!(visible.on("kiro"));
        visible.set_hidden(&[]);
        assert!(visible.on("claude"));
    }

    #[test]
    fn poller_catches_reader_panic_and_clears_busy() {
        let visible = Visibility::new();
        let (changed, notified) = std::sync::mpsc::channel();
        let poller = Poller::new(
            |id| {
                if id == "copilot" || id == "kiro" {
                    panic!("reader bomb");
                }
                Reading::new(1.0, "ok")
            },
            visibility_on(&visible),
            move || {
                let _ = changed.send(());
            },
        );
        let wait = || {
            notified
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("a panicking reader must still notify a change")
        };

        // No earlier good reading: the row explains the panic and is Failed.
        poller.refresh_one("copilot");
        wait();
        assert!(!poller.busy("copilot"));
        let (state, reading, err, present) = poller.display("copilot");
        assert!(present);
        assert_eq!(state, State::Failed);
        assert!(reading.used.is_none());
        assert!(err.contains("reader bomb"), "{err}");

        // A good reading comes first: the panic goes Stale and keeps the number.
        poller.seed("kiro", Reading::new(42.0, "good"), at(0));
        poller.refresh_one("kiro");
        wait();
        assert!(!poller.busy("kiro"));
        let (state, reading, err, _) = poller.display("kiro");
        assert_eq!(state, State::Stale);
        assert_eq!(reading.used, Some(42.0));
        assert!(err.contains("reader bomb"), "{err}");

        // The panic does not poison the poller: another agent still reads.
        poller.refresh_one("devin");
        wait();
        assert!(!poller.busy("devin"));
        assert_eq!(poller.display("devin").0, State::Ok);
    }

    #[test]
    fn a_trigger_waits_for_quiet_and_for_its_floor() {
        // Devin: floor 15 s, active heartbeat 30 s.
        let mut book = Book::new();
        assert!(book.refresh_one("devin", true, at(0)));
        assert!(book.finished("devin", Reading::new(1.0, "ok"), true, at(1)));
        book.trigger("devin", at(5));
        assert!(
            !book.refresh_one("devin", false, at(6)),
            "inside the debounce"
        );
        assert!(
            !book.refresh_one("devin", false, at(14)),
            "inside the floor"
        );
        assert!(book.refresh_one("devin", false, at(15)));
        assert!(book.finished("devin", Reading::new(2.0, "ok"), true, at(16)));
        // Activity that never pauses still reads once the floor has passed since it began.
        for second in 20..35 {
            book.trigger("devin", at(second));
            assert!(!book.refresh_one("devin", false, at(second)), "{second}");
        }
        book.trigger("devin", at(35));
        assert!(book.refresh_one("devin", false, at(35)));
    }

    #[test]
    fn activity_speeds_the_heartbeat_until_it_ages_out() {
        // Grok Bot: one minute while running, three idle.
        let mut book = Book::new();
        assert!(book.refresh_one("grokbot", true, at(0)));
        assert!(book.finished("grokbot", Reading::new(1.0, "ok"), true, at(1)));
        assert!(!book.refresh_one("grokbot", false, at(60)), "idle");
        assert!(book.refresh_one("grokbot", false, at(180)));
        assert!(book.finished("grokbot", Reading::new(1.0, "ok"), true, at(181)));
        book.alive("grokbot", at(200));
        for start in [240, 300, 360, 420, 480] {
            assert!(book.refresh_one("grokbot", false, at(start)), "{start}");
            assert!(book.finished("grokbot", Reading::new(1.0, "ok"), true, at(start + 1)));
        }
        // Last seen running at 200, so from 500 the heartbeat is idle again.
        assert!(!book.refresh_one("grokbot", false, at(540)));
        assert!(book.refresh_one("grokbot", false, at(660)));
    }

    #[test]
    fn a_fresh_push_slows_claude_and_stands_in_for_antigravity() {
        let mut book = Book::new();
        for id in ["claude", "antigravity"] {
            assert!(book.refresh_one(id, true, at(0)));
            assert!(book.finished(id, Reading::new(1.0, "ok"), true, at(1)));
        }
        let mut claude = Reading::new(2.0, "status line");
        claude.observed_at = Some(at(100));
        assert!(book.observed("claude", claude, at(100)));
        let mut antigravity = Reading::new(2.0, "status line");
        antigravity.observed_at = Some(at(200));
        assert!(book.observed("antigravity", antigravity, at(200)));
        // The status line has no Fable or banked resets: Claude still reads,
        // every ten minutes instead of five.
        assert!(!book.refresh_one("claude", false, at(300)));
        assert!(book.refresh_one("claude", false, at(600)));
        // The relay carries every bucket: five minutes from the push.
        assert!(!book.refresh_one("antigravity", false, at(300)));
        assert!(book.refresh_one("antigravity", false, at(500)));
    }

    #[test]
    fn a_reset_wakes_one_read_just_after_the_window_rolls_over() {
        let mut book = Book::new();
        let mut reading = Reading::new(90.0, "ok");
        reading.reset5h = Some(at(100));
        assert!(book.refresh_one("codex", true, at(0)));
        assert!(book.finished("codex", reading, true, at(1)));
        assert!(!book.refresh_one("codex", false, at(104)));
        assert!(book.refresh_one("codex", false, at(105)));
        assert!(book.finished("codex", Reading::new(0.0, "rolled over"), true, at(106)));
        assert!(
            !book.refresh_one("codex", false, at(200)),
            "the wake is spent"
        );
    }

    #[test]
    fn a_push_answers_a_trigger_that_began_before_it() {
        let mut book = Book::new();
        assert!(book.refresh_one("grokbot", true, at(0)));
        assert!(book.finished("grokbot", Reading::new(1.0, "ok"), true, at(1)));
        book.trigger("grokbot", at(20));
        let mut pushed = Reading::new(2.0, "cache");
        pushed.observed_at = Some(at(21));
        assert!(book.observed("grokbot", pushed, at(21)));
        assert!(
            !book.refresh_one("grokbot", false, at(30)),
            "answered by the push"
        );
        assert!(
            book.refresh_one("grokbot", false, at(60)),
            "active heartbeat"
        );
    }

    #[test]
    fn opening_the_popover_rereads_only_what_is_older_than_its_floor() {
        let mut book = Book::new();
        let on = ["copilot", "devin"];
        for id in on {
            assert!(book.refresh_one(id, true, at(0)));
            let mut reading = Reading::new(1.0, "ok");
            reading.observed_at = Some(at(0));
            assert!(book.finished(id, reading, true, at(1)));
        }
        assert!(book.refresh_stale(&on, at(10)).is_empty());
        assert_eq!(book.refresh_stale(&on, at(20)), vec!["devin".to_string()]);
        assert!(
            book.refresh_stale(&on, at(21)).is_empty(),
            "devin is in flight"
        );
        assert_eq!(book.refresh_stale(&on, at(60)), vec!["copilot".to_string()]);
    }

    #[test]
    fn a_slow_read_never_moves_any_provider_back() {
        let mut book = Book::new();
        assert!(book.refresh_one("grokbot", true, at(90)));
        let mut pushed = Reading::new(20.0, "cache");
        pushed.observed_at = Some(at(100));
        assert!(book.observed("grokbot", pushed, at(100)));
        let mut slow = Reading::new(10.0, "slow read");
        slow.observed_at = Some(at(90));
        assert!(!book.finished("grokbot", slow, true, at(101)));
        assert!(!book.busy("grokbot"));
        assert_eq!(book.state_of("grokbot").1.used, Some(20.0));
    }

    #[test]
    fn hiding_a_provider_drops_its_schedule() {
        let mut book = Book::new();
        assert!(book.refresh_one("devin", true, at(0)));
        assert!(book.finished("devin", Reading::new(1.0, "ok"), true, at(1)));
        book.trigger("devin", at(2));
        assert_eq!(book.refresh(&[], false, at(3)), (true, vec![]));
        assert_eq!(
            book.refresh(&["devin"], false, at(4)),
            (false, vec!["devin".to_string()])
        );
    }
}
