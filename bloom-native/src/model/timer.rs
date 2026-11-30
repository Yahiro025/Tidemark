//! Pure timer model: countdown and stopwatch state and formatting.
//!
//! The model never reads a clock. Every transition takes an explicit monotonic
//! millisecond value, so wall-clock jumps and suspend gaps are decided by the
//! caller's monotonic source and can be replayed exactly in tests. A two-hour
//! suspend therefore arrives as one large tick and drains the countdown without
//! underflow; a clock that steps backwards credits nothing.
//!
//! Nothing here may touch GPUI or Win32.

pub const DEFAULT_COUNTDOWN_MS: u64 = 5 * 60 * 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerKind {
    Countdown,
    Stopwatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerStatus {
    Idle,
    Running,
    Paused,
    Finished,
}

impl TimerStatus {
    pub fn is_running(self) -> bool {
        self == TimerStatus::Running
    }
}

/// Countdown or stopwatch, driven only by [`TimerModel::tick`].
///
/// `accumulated_ms` is the countdown's remaining time or the stopwatch's
/// elapsed time, whichever `kind` says. `last_tick_ms` is the monotonic stamp
/// of the last credit; it is `None` whenever the timer is not running, so a
/// pause can never bank the wall-clock time spent paused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimerModel {
    kind: TimerKind,
    status: TimerStatus,
    duration_ms: u64,
    accumulated_ms: u64,
    last_tick_ms: Option<u64>,
}

impl TimerModel {
    pub fn countdown(duration_ms: u64) -> Self {
        Self {
            kind: TimerKind::Countdown,
            status: TimerStatus::Idle,
            duration_ms,
            accumulated_ms: duration_ms,
            last_tick_ms: None,
        }
    }

    pub fn stopwatch() -> Self {
        Self {
            kind: TimerKind::Stopwatch,
            status: TimerStatus::Idle,
            duration_ms: 0,
            accumulated_ms: 0,
            last_tick_ms: None,
        }
    }

    pub fn kind(&self) -> TimerKind {
        self.kind
    }

    pub fn status(&self) -> TimerStatus {
        self.status
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    /// Remaining milliseconds for a countdown, elapsed for a stopwatch.
    pub fn value_ms(&self) -> u64 {
        self.accumulated_ms
    }

    /// Replaces a countdown's target and returns it to idle. A stopwatch has no
    /// target, so this leaves it unchanged.
    pub fn set_countdown(&mut self, duration_ms: u64) {
        if self.kind != TimerKind::Countdown {
            return;
        }
        self.duration_ms = duration_ms;
        self.accumulated_ms = duration_ms;
        self.status = TimerStatus::Idle;
        self.last_tick_ms = None;
    }

    /// Starts or resumes. Restarting a finished countdown reloads its target;
    /// starting an already running timer only re-anchors the tick, so a stray
    /// double click cannot double count.
    pub fn start(&mut self, monotonic_ms: u64) {
        match self.status {
            TimerStatus::Running => {
                self.last_tick_ms = Some(monotonic_ms);
            }
            TimerStatus::Finished if self.kind == TimerKind::Countdown => {
                self.accumulated_ms = self.duration_ms;
                self.status = if self.duration_ms == 0 {
                    TimerStatus::Finished
                } else {
                    TimerStatus::Running
                };
                self.last_tick_ms = Some(monotonic_ms);
            }
            _ => {
                self.status = TimerStatus::Running;
                self.last_tick_ms = Some(monotonic_ms);
            }
        }
    }

    /// Credits the time up to `monotonic_ms`, then holds the value.
    pub fn pause(&mut self, monotonic_ms: u64) {
        self.tick(monotonic_ms);
        if self.status == TimerStatus::Running {
            self.status = TimerStatus::Paused;
        }
        self.last_tick_ms = None;
    }

    /// Start when idle, paused, or finished; pause when running.
    pub fn toggle(&mut self, monotonic_ms: u64) {
        if self.status == TimerStatus::Running {
            self.pause(monotonic_ms);
        } else {
            self.start(monotonic_ms);
        }
    }

    /// Returns the timer to its starting value and stops it.
    pub fn reset(&mut self) {
        self.accumulated_ms = match self.kind {
            TimerKind::Countdown => self.duration_ms,
            TimerKind::Stopwatch => 0,
        };
        self.status = TimerStatus::Idle;
        self.last_tick_ms = None;
    }

    /// Credits the elapsed monotonic time. A value that did not advance (or
    /// stepped backwards, which a real monotonic source never does) credits
    /// nothing and leaves the anchor alone, so a later forward tick cannot
    /// count the same span twice.
    pub fn tick(&mut self, monotonic_ms: u64) {
        if self.status != TimerStatus::Running {
            return;
        }
        let Some(last) = self.last_tick_ms else {
            self.last_tick_ms = Some(monotonic_ms);
            return;
        };
        if monotonic_ms <= last {
            return;
        }
        let delta = monotonic_ms - last;
        self.last_tick_ms = Some(monotonic_ms);
        self.apply_elapsed(delta);
    }

    fn apply_elapsed(&mut self, delta_ms: u64) {
        match self.kind {
            TimerKind::Countdown => {
                self.accumulated_ms = self.accumulated_ms.saturating_sub(delta_ms);
                if self.accumulated_ms == 0 {
                    self.status = TimerStatus::Finished;
                    self.last_tick_ms = None;
                }
            }
            TimerKind::Stopwatch => {
                self.accumulated_ms = self.accumulated_ms.saturating_add(delta_ms);
            }
        }
    }

    /// Countdown completion in `0.0..=1.0`. A stopwatch has no target, so it
    /// reports `0.0` until it would overflow, which no session reaches.
    pub fn progress(&self) -> f32 {
        if self.kind != TimerKind::Countdown || self.duration_ms == 0 {
            return if self.kind == TimerKind::Countdown {
                1.0
            } else {
                0.0
            };
        }
        let spent = self.duration_ms - self.accumulated_ms;
        (spent as f32 / self.duration_ms as f32).clamp(0.0, 1.0)
    }

    /// `m:ss` under an hour, `h:mm:ss` from an hour up. Whole seconds, rounded
    /// up so a fresh ten-minute countdown reads `10:00`, not `9:59`.
    pub fn display(&self) -> String {
        format_duration(self.accumulated_ms)
    }
}

/// Formats milliseconds as `m:ss` or `h:mm:ss`. Sub-second remainders round up,
/// which keeps a countdown from showing `0:00` while it still has time left.
pub fn format_duration(ms: u64) -> String {
    let total_seconds = ms.div_ceil(1_000);
    let hours = total_seconds / 3_600;
    let minutes = (total_seconds % 3_600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: u64 = 60_000;
    const HOUR: u64 = 3_600_000;

    #[test]
    fn timer_math_survives_suspend_and_clock_change() {
        // A 30-minute countdown, then a two-hour suspend with no ticks in
        // between: the next tick drains it to zero instead of underflowing.
        let mut timer = TimerModel::countdown(30 * MINUTE);
        timer.start(1_000);
        timer.tick(1_500);
        assert_eq!(timer.value_ms(), 30 * MINUTE - 500);
        assert_eq!(timer.status(), TimerStatus::Running);

        timer.tick(1_500 + 2 * HOUR);
        assert_eq!(timer.value_ms(), 0, "suspend must drain, not underflow");
        assert_eq!(timer.status(), TimerStatus::Finished);
        assert_eq!(timer.display(), "0:00");

        // A pause across the same suspend banks nothing.
        let mut paused = TimerModel::countdown(10 * MINUTE);
        paused.start(0);
        paused.tick(1_000);
        paused.pause(1_000);
        paused.tick(1_000 + 2 * HOUR);
        assert_eq!(paused.value_ms(), 10 * MINUTE - 1_000);

        // A stopwatch credits the suspend exactly once.
        let mut watch = TimerModel::stopwatch();
        watch.start(0);
        watch.tick(2_000);
        watch.tick(2_000 + 2 * HOUR);
        assert_eq!(watch.value_ms(), 2_000 + 2 * HOUR);

        // A source that steps backwards credits nothing and does not rewind the
        // anchor, so the following forward tick counts only its own span.
        let mut jumping = TimerModel::countdown(MINUTE);
        jumping.start(10_000);
        jumping.tick(10_500);
        jumping.tick(9_000);
        assert_eq!(jumping.value_ms(), MINUTE - 500);
        jumping.tick(10_600);
        assert_eq!(jumping.value_ms(), MINUTE - 600);

        // Restarting a finished countdown reloads the full target.
        jumping.tick(10_600 + HOUR);
        assert_eq!(jumping.status(), TimerStatus::Finished);
        jumping.start(20_000);
        assert_eq!(jumping.value_ms(), MINUTE);
        assert_eq!(jumping.status(), TimerStatus::Running);

        // An equal tick is not a negative delta.
        jumping.tick(20_000);
        assert_eq!(jumping.value_ms(), MINUTE);
    }

    #[test]
    fn toggle_pauses_without_banking_the_pause() {
        let mut timer = TimerModel::countdown(MINUTE);
        timer.toggle(0);
        timer.tick(5_000);
        timer.toggle(5_000);
        assert_eq!(timer.status(), TimerStatus::Paused);
        timer.toggle(5_000 + HOUR);
        timer.tick(5_000 + HOUR + 1_000);
        assert_eq!(timer.value_ms(), MINUTE - 6_000);
    }

    #[test]
    fn display_rounds_up_so_a_live_timer_never_reads_zero() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(1), "0:01");
        assert_eq!(format_duration(599_000), "9:59");
        assert_eq!(format_duration(599_999), "10:00");
        assert_eq!(format_duration(HOUR + MINUTE + 7_000), "1:01:07");
        assert_eq!(TimerModel::countdown(MINUTE).display(), "1:00");
        assert_eq!(TimerModel::stopwatch().display(), "0:00");
    }

    #[test]
    fn progress_tracks_the_countdown_only() {
        let mut timer = TimerModel::countdown(10_000);
        assert_eq!(timer.progress(), 0.0);
        timer.start(0);
        timer.tick(2_500);
        assert!((timer.progress() - 0.25).abs() < f32::EPSILON);
        timer.tick(20_000);
        assert_eq!(timer.progress(), 1.0);
        assert_eq!(TimerModel::stopwatch().progress(), 0.0);
    }
}
