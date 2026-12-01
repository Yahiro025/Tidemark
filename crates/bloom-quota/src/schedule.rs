//! The readings book and the poller (`quota/schedule.go`).
//!
//! Unlike Hover, the last good reading is kept beside the latest attempt: a
//! failed re-read goes [`State::Stale`] instead of wiping a good number. At most
//! one read per agent is in flight. The cadence is 30 seconds for Copilot,
//! Devin and Grok Bot and five minutes for the rate-limited and heavy readers.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};

use crate::model::{Reading, State};
use crate::roster::{cadence, CLAUDE, ITEM_ALL};

#[derive(Clone, Debug)]
struct Stamped {
    reading: Reading,
    at: DateTime<Utc>,
}

/// The readings and which reads are under way.
#[derive(Default)]
pub struct Book {
    readings: HashMap<String, Stamped>,
    good: HashMap<String, Stamped>,
    busy: HashSet<String>,
    next: HashMap<String, DateTime<Utc>>,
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
        let mut dropped = false;
        self.readings.retain(|id, _| {
            let keep = on.contains(&id.as_str());
            dropped |= !keep;
            keep
        });
        self.good.retain(|id, _| {
            let keep = on.contains(&id.as_str());
            dropped |= !keep;
            keep
        });
        self.next.retain(|id, _| on.contains(&id.as_str()));
        let mut start = Vec::new();
        for id in on {
            if self.refresh_one(id, force, now) {
                start.push((*id).to_string());
            }
        }
        (dropped, start)
    }

    /// Mark one provider for an immediate read without pruning or starting any
    /// other provider.
    pub fn refresh_one(&mut self, id: &str, force: bool, now: DateTime<Utc>) -> bool {
        if self.busy.contains(id) {
            return false;
        }
        let interval = cadence(id);
        if !force {
            let due = self.next.get(id).copied().or_else(|| {
                self.readings
                    .get(id)
                    .map(|stamped| stamped.at + chrono::Duration::from_std(interval).unwrap())
            });
            if let Some(due) = due {
                if now < due {
                    return false;
                }
            }
        }
        self.busy.insert(id.to_string());
        // Scheduling from completion would skip the next tick after any nonzero
        // read duration, turning a 30-second interval into 60 seconds.
        self.next.insert(
            id.to_string(),
            now + chrono::Duration::from_std(interval).unwrap(),
        );
        true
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
        self.readings.insert(
            id.to_string(),
            Stamped {
                reading: reading.clone(),
                at: now,
            },
        );
        if reading.ok() {
            self.good
                .insert(id.to_string(), Stamped { reading, at: now });
        }
        true
    }

    /// Store a reading seen outside a provider read. It moves the widget only
    /// forward and leaves the schedule and busy flag alone.
    pub fn observed(&mut self, id: &str, reading: Reading, now: DateTime<Utc>) -> bool {
        let Some(observed_at) = reading.observed_at else {
            return false;
        };
        if !reading.ok() {
            return false;
        }
        if let Some(good) = self.good.get(id) {
            if let Some(previous) = good.reading.observed_at {
                if observed_at <= previous {
                    return false;
                }
            }
        }
        self.readings.insert(
            id.to_string(),
            Stamped {
                reading: reading.clone(),
                at: now,
            },
        );
        self.good
            .insert(id.to_string(), Stamped { reading, at: now });
        true
    }

    /// A Claude reading dated before the good one already shown must not move
    /// the widget back. Other providers keep their order.
    fn older_than_good(&self, id: &str, reading: &Reading) -> bool {
        if id != CLAUDE || !reading.ok() {
            return false;
        }
        let (Some(good), Some(observed)) = (self.good.get(id), reading.observed_at) else {
            return false;
        };
        match good.reading.observed_at {
            Some(previous) => observed < previous,
            None => false,
        }
    }

    pub fn busy(&self, id: &str) -> bool {
        self.busy.contains(id)
    }

    /// Seed a reading as already settled, with its next slot an hour out. Replay
    /// uses this so a scripted session is deterministic and starts no reads.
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
        self.next
            .insert(id.to_string(), at + chrono::Duration::hours(1));
    }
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
            let changed = {
                let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
                let had_reading = book.readings.remove(id).is_some();
                let had_good = book.good.remove(id).is_some();
                book.next.remove(id);
                had_reading || had_good
            };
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

    /// Hand the poller a reading seen outside a read.
    pub fn observe(&self, id: &str, reading: Reading) {
        if !(self.is_on)(id) {
            return;
        }
        let Some(now) = reading.observed_at else {
            return;
        };
        let kept = self
            .book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .observed(id, reading, now);
        if kept {
            self.changed();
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
}
