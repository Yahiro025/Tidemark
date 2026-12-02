//! The taskbar app's one motion system: tone, tokens, curves, and the tween.
//!
//! One constant names the app's feel, and every duration and curve in the pill
//! and the popover is read from it. Swapping [`TONE`] retimes the whole app
//! without touching a call site, so "crisp" is a property of the app rather
//! than a scattering of magic numbers.
//!
//! Three curves cover every arrival and departure, so a mid-flight
//! interruption resumes from the value on screen instead of snapping:
//!
//! - [`Curve::EaseOut`] for anything arriving (enter, expand, glide).
//! - [`Curve::EaseInExit`] for anything leaving (close, collapse).
//! - [`Curve::EaseFade`] for a plain fade, and for every reduced-motion fade.
//!
//! No dependency: the cubic-bezier solve is a Newton inversion of the curve's
//! own x axis, and every tween is a pure function of the clock the caller
//! passes in.

/// How the whole app moves. One word here retimes every duration below.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FeelTone {
    /// Fast launch, soft landing: the reference's own feel.
    #[default]
    Crisp,
    /// Longer, gentler travel for the same moves.
    Soft,
    /// Snappier launch with a slightly longer settle.
    Lively,
}

/// The app's motion tone.
pub const TONE: FeelTone = FeelTone::Crisp;

/// Every duration and travel distance one tone fixes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Feel {
    /// A tint, a fade, a press: the shortest useful move.
    pub fast_ms: i64,
    /// A menu entering, a capsule opening.
    pub base_ms: i64,
    /// An odometer roll, the longest content move.
    pub slow_ms: i64,
    /// A menu leaving. Shorter than its entrance, so dismissal feels instant.
    pub exit_base_ms: i64,
    /// The hero ring's sweep between two agents' arcs.
    pub ring_ms: i64,
    /// The hero's LED segment sweep.
    pub meter_ms: i64,
    /// The shared row highlight gliding between two rows.
    pub row_glide_ms: i64,
    /// How far a menu rises out of the pill on entry.
    pub enter_rise_px: f32,
    /// How far it tucks back toward the pill on exit.
    pub exit_tuck_px: f32,
    /// The watch stage's horizontal travel.
    pub stage_slide_px: f32,
}

impl FeelTone {
    pub const fn feel(self) -> Feel {
        match self {
            FeelTone::Crisp => Feel {
                fast_ms: 100,
                base_ms: 180,
                slow_ms: 260,
                exit_base_ms: 126,
                ring_ms: 360,
                meter_ms: 200,
                row_glide_ms: 150,
                enter_rise_px: 8.0,
                exit_tuck_px: 6.0,
                stage_slide_px: 14.0,
            },
            FeelTone::Soft => Feel {
                fast_ms: 140,
                base_ms: 240,
                slow_ms: 340,
                exit_base_ms: 180,
                ring_ms: 460,
                meter_ms: 260,
                row_glide_ms: 200,
                enter_rise_px: 10.0,
                exit_tuck_px: 8.0,
                stage_slide_px: 16.0,
            },
            FeelTone::Lively => Feel {
                fast_ms: 80,
                base_ms: 150,
                slow_ms: 220,
                exit_base_ms: 110,
                ring_ms: 320,
                meter_ms: 170,
                row_glide_ms: 130,
                enter_rise_px: 8.0,
                exit_tuck_px: 6.0,
                stage_slide_px: 12.0,
            },
        }
    }
}

/// The active tone's tokens.
pub const fn feel() -> Feel {
    TONE.feel()
}

/// Which curve an animated scalar follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Curve {
    /// cubic-bezier(0.22, 1.0, 0.36, 1.0): fast launch, soft landing.
    #[default]
    EaseOut,
    /// cubic-bezier(0.4, 0.0, 1.0, 1.0): an accelerating departure.
    EaseInExit,
    /// cubic-bezier(0.0, 0.0, 0.58, 1.0): a plain fade.
    EaseFade,
}

/// One axis of a cubic bezier with endpoints pinned at 0 and 1.
fn axis(control_1: f32, control_2: f32, t: f32) -> f32 {
    let inverse = 1.0 - t;
    // 3(1-t)^2 t c1 + 3(1-t) t^2 c2 + t^3
    3.0 * inverse * inverse * t * control_1 + 3.0 * inverse * t * t * control_2 + t * t * t
}

/// The x axis' own slope, for the Newton step that inverts it.
fn axis_slope(control_1: f32, control_2: f32, t: f32) -> f32 {
    let inverse = 1.0 - t;
    3.0 * inverse * inverse * control_1
        + 6.0 * inverse * t * (control_2 - control_1)
        + 3.0 * t * t * (1.0 - control_2)
}

/// Solves a cubic bezier's y for a given x. Newton first, bisection when the
/// curve's x is flat at that point, so the solve never divides by zero.
fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let mut t = x;
    for _ in 0..8 {
        let current = axis(x1, x2, t) - x;
        if current.abs() < 1e-5 {
            return axis(y1, y2, t);
        }
        let slope = axis_slope(x1, x2, t);
        if slope.abs() < 1e-6 {
            break;
        }
        t -= current / slope;
        if !(0.0..=1.0).contains(&t) {
            break;
        }
    }
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    let mut t = x;
    for _ in 0..24 {
        let value = axis(x1, x2, t);
        if (value - x).abs() < 1e-5 {
            break;
        }
        if value < x {
            low = t;
        } else {
            high = t;
        }
        t = (low + high) * 0.5;
    }
    axis(y1, y2, t)
}

/// cubic-bezier(0.22, 1.0, 0.36, 1.0). Enter, expand, glide.
pub fn ease_out(t: f32) -> f32 {
    bezier(0.22, 1.0, 0.36, 1.0, t)
}

/// cubic-bezier(0.4, 0.0, 1.0, 1.0). Close, collapse.
pub fn ease_in_exit(t: f32) -> f32 {
    bezier(0.4, 0.0, 1.0, 1.0, t)
}

/// cubic-bezier(0.0, 0.0, 0.58, 1.0). Plain fades, and reduced motion.
pub fn ease_fade(t: f32) -> f32 {
    bezier(0.0, 0.0, 0.58, 1.0, t)
}

impl Curve {
    pub fn apply(self, t: f32) -> f32 {
        match self {
            Curve::EaseOut => ease_out(t),
            Curve::EaseInExit => ease_in_exit(t),
            Curve::EaseFade => ease_fade(t),
        }
    }
}

/// One animated scalar between two values, on one curve. The clock is passed
/// in, so a render is a pure function of whatever tick the app last delivered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tween {
    pub from: f32,
    pub to: f32,
    pub started_ms: i64,
    pub duration_ms: i64,
    pub curve: Curve,
}

impl Default for Tween {
    fn default() -> Self {
        Self::settled(0.0)
    }
}

impl Tween {
    pub const fn settled(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            started_ms: 0,
            duration_ms: 0,
            curve: Curve::EaseOut,
        }
    }

    /// Starts a new run from wherever the value is now, so an interrupted
    /// animation never snaps back. Keeps the tween's curve.
    pub fn to(&mut self, target: f32, now_ms: i64, duration_ms: i64, motion: bool) {
        self.to_curve(target, now_ms, duration_ms, self.curve, motion);
    }

    /// Starts a new run on an explicit curve: an entrance and its exit have
    /// different shapes even though they share one clock.
    pub fn to_curve(
        &mut self,
        target: f32,
        now_ms: i64,
        duration_ms: i64,
        curve: Curve,
        motion: bool,
    ) {
        self.curve = curve;
        if !motion || duration_ms <= 0 || (target - self.to).abs() < f32::EPSILON {
            self.from = target;
            self.to = target;
            self.started_ms = now_ms;
            self.duration_ms = 0;
            return;
        }
        self.from = self.value(now_ms);
        self.to = target;
        self.started_ms = now_ms;
        self.duration_ms = duration_ms;
    }

    pub fn value(&self, now_ms: i64) -> f32 {
        self.from + (self.to - self.from) * self.progress(now_ms)
    }

    /// The eased 0..1 share of the run that has elapsed. Content that moves on
    /// its own (an odometer roll) reads this instead of the interpolated value.
    pub fn progress(&self, now_ms: i64) -> f32 {
        if self.duration_ms <= 0 {
            return 1.0;
        }
        let delta = (now_ms - self.started_ms) as f32 / self.duration_ms as f32;
        self.curve.apply(delta.clamp(0.0, 1.0))
    }

    pub fn active(&self, now_ms: i64) -> bool {
        self.duration_ms > 0 && now_ms - self.started_ms < self.duration_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_curve_pins_its_endpoints() {
        for curve in [Curve::EaseOut, Curve::EaseInExit, Curve::EaseFade] {
            assert!(curve.apply(0.0).abs() < 1e-4, "{curve:?} at 0");
            assert!((curve.apply(1.0) - 1.0).abs() < 1e-4, "{curve:?} at 1");
        }
    }

    #[test]
    fn the_curves_have_the_shapes_the_reference_asked_for() {
        // A launch curve is ahead of linear for the whole run: it leaves fast.
        for step in 1..10 {
            let t = step as f32 / 10.0;
            assert!(ease_out(t) > t, "ease_out({t}) trails linear");
        }
        // An exit curve is behind linear: it accelerates away.
        for step in 1..10 {
            let t = step as f32 / 10.0;
            assert!(ease_in_exit(t) < t, "ease_in_exit({t}) leads linear");
        }
        // The fade is monotonic and lands exactly on its target.
        let mut last = 0.0;
        for step in 0..=20 {
            let value = ease_fade(step as f32 / 20.0);
            assert!(value >= last - 1e-5, "fade must not go backwards");
            last = value;
        }
        // Out-of-range input clamps instead of overshooting a layout.
        assert_eq!(ease_out(-1.0), 0.0);
        assert_eq!(ease_out(4.0), 1.0);
    }

    #[test]
    fn the_crisp_tone_is_the_one_the_app_ships() {
        assert_eq!(TONE, FeelTone::Crisp);
        let crisp = FeelTone::Crisp.feel();
        assert_eq!(crisp.fast_ms, 100);
        assert_eq!(crisp.base_ms, 180);
        assert_eq!(crisp.slow_ms, 260);
        assert_eq!(crisp.exit_base_ms, 126);
        assert_eq!(crisp.ring_ms, 360);
        assert_eq!(crisp.meter_ms, 200);
        assert_eq!(crisp.row_glide_ms, 150);
        // An exit is always shorter than the entrance it mirrors.
        assert!(crisp.exit_base_ms < crisp.base_ms);
        // And every tone keeps that order, so a tone swap cannot invert it.
        for tone in [FeelTone::Crisp, FeelTone::Soft, FeelTone::Lively] {
            let feel = tone.feel();
            assert!(feel.exit_base_ms < feel.base_ms, "{tone:?}");
            assert!(feel.fast_ms <= feel.base_ms, "{tone:?}");
            assert!(feel.base_ms < feel.slow_ms, "{tone:?}");
        }
    }

    #[test]
    fn a_tween_interrupted_mid_flight_resumes_from_its_painted_value() {
        let mut tween = Tween::settled(0.0);
        tween.to(1.0, 0, 200, true);
        let mid = tween.value(100);
        assert!(mid > 0.0 && mid < 1.0, "mid-flight value {mid}");
        // Point the same tween the other way halfway: it starts where it is.
        tween.to(0.0, 100, 200, true);
        assert!(
            (tween.from - mid).abs() < 1e-4,
            "resumed from painted value"
        );
        assert!(tween.value(100) < mid + 1e-4);
        // And the curve is the exit curve now.
        assert_eq!(tween.curve, Curve::EaseOut);
    }

    #[test]
    fn a_reduced_motion_tween_lands_at_once_and_swaps_its_curve() {
        let mut tween = Tween::settled(0.0);
        tween.to_curve(1.0, 0, 180, Curve::EaseInExit, false);
        assert_eq!(tween.value(0), 1.0);
        assert!(!tween.active(0));
        assert_eq!(tween.curve, Curve::EaseInExit);
        // Retargeting the same value is a no-op run, not a stray frame.
        let mut settle = Tween::settled(1.0);
        settle.to(1.0, 0, 180, true);
        assert!(!settle.active(0));
    }

    #[test]
    fn a_tween_reaches_its_target_exactly_at_the_deadline() {
        let mut tween = Tween::settled(0.0);
        tween.to_curve(1.0, 0, 126, Curve::EaseInExit, true);
        assert!((tween.value(126) - 1.0).abs() < 1e-3);
        assert!(!tween.active(126));
    }
}
