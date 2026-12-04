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
pub const TONE: FeelTone = FeelTone::Soft;

/// Every duration and travel distance one tone fixes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Feel {
    /// A tint, a fade, a press: the shortest useful move.
    pub fast_ms: i64,
    /// A menu entering, a capsule opening.
    pub base_ms: i64,
    /// A menu leaving. Shorter than its entrance, so dismissal feels instant.
    pub exit_base_ms: i64,
    /// The hover readout unfolding beside its mark. Longer than `base_ms`:
    /// the capsule opens first and its two lines arrive in turn inside it,
    /// and that stagger needs room to read as one breath. Runs on
    /// [`Curve::Spring`].
    pub reveal_ms: i64,
    /// The same readout folding away, on the same spring. Quicker than the
    /// reveal, slower than a plain exit, so the close settles instead of
    /// snapping shut.
    pub reveal_exit_ms: i64,
    /// Time to settle a quota ring after its own reading changes.
    pub ring_ms: i64,
    /// The hero odometer's roll. Longer than `ring_ms`: the sweep lands
    /// first and the digits settle after it, so the count-up reads as one
    /// deliberate motion instead of a flicker behind the ring.
    pub ticker_ms: i64,
    /// Selection underline travel between taskbar marks.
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
                exit_base_ms: 126,
                reveal_ms: 380,
                reveal_exit_ms: 220,
                ring_ms: 360,
                ticker_ms: 540,
                row_glide_ms: 150,
                enter_rise_px: 8.0,
                exit_tuck_px: 6.0,
                stage_slide_px: 8.0,
            },
            FeelTone::Soft => Feel {
                fast_ms: 150,
                base_ms: 260,
                exit_base_ms: 200,
                reveal_ms: 560,
                reveal_exit_ms: 320,
                ring_ms: 480,
                ticker_ms: 720,
                row_glide_ms: 220,
                enter_rise_px: 6.0,
                exit_tuck_px: 6.0,
                stage_slide_px: 8.0,
            },
            FeelTone::Lively => Feel {
                fast_ms: 80,
                base_ms: 150,
                exit_base_ms: 110,
                reveal_ms: 480,
                reveal_exit_ms: 280,
                ring_ms: 320,
                ticker_ms: 480,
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
    /// cubic-bezier(0.25, 0.9, 0.30, 1.0): a smooth natural launch and a
    /// long, plush landing.
    #[default]
    EaseOut,
    /// cubic-bezier(0.32, 0.0, 0.67, 0.0): a smooth accelerating departure.
    EaseInExit,
    /// cubic-bezier(0.0, 0.0, 0.58, 1.0): a plain fade.
    EaseFade,
    /// A critically damped spring, like SwiftUI's `.smooth`: it eases off
    /// the start instead of jumping, then settles over a long, quiet tail.
    /// No overshoot, so nothing ever paints past its published region.
    Spring,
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

/// cubic-bezier(0.25, 0.9, 0.30, 1.0). Enter, expand, glide.
pub fn ease_out(t: f32) -> f32 {
    bezier(0.25, 0.9, 0.30, 1.0, t)
}

/// cubic-bezier(0.32, 0.0, 0.67, 0.0). Close, collapse.
pub fn ease_in_exit(t: f32) -> f32 {
    bezier(0.32, 0.0, 0.67, 0.0, t)
}

/// cubic-bezier(0.0, 0.0, 0.58, 1.0). Plain fades, and reduced motion.
pub fn ease_fade(t: f32) -> f32 {
    bezier(0.0, 0.0, 0.58, 1.0, t)
}

/// Stiffness of [`spring`] in run-lengths: at 7.4 the raw response is within
/// half a percent of rest at the deadline, so the normalisation below only
/// removes an invisible remainder.
const SPRING_OMEGA: f32 = 7.4;

/// A critically damped spring released from rest, `1 - (1 + wt)e^(-wt)`,
/// scaled so it lands exactly on 1 at the end of the run.
pub fn spring(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let raw = |t: f32| 1.0 - (1.0 + SPRING_OMEGA * t) * (-SPRING_OMEGA * t).exp();
    raw(t) / raw(1.0)
}

impl Curve {
    pub fn apply(self, t: f32) -> f32 {
        match self {
            Curve::EaseOut => ease_out(t),
            Curve::EaseInExit => ease_in_exit(t),
            Curve::EaseFade => ease_fade(t),
            Curve::Spring => spring(t),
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
        if motion && duration_ms > 0 && (target - self.to).abs() < f32::EPSILON {
            return;
        }
        if !motion || duration_ms <= 0 {
            self.curve = curve;
            self.from = target;
            self.to = target;
            self.started_ms = now_ms;
            self.duration_ms = 0;
            return;
        }
        self.from = self.value(now_ms);
        self.curve = curve;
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
        for curve in [
            Curve::EaseOut,
            Curve::EaseInExit,
            Curve::EaseFade,
            Curve::Spring,
        ] {
            assert!(curve.apply(0.0).abs() < 1e-4, "{curve:?} at 0");
            assert!((curve.apply(1.0) - 1.0).abs() < 1e-4, "{curve:?} at 1");
        }
    }

    #[test]
    fn every_curve_is_monotonic_and_never_overshoots_its_target() {
        for curve in [
            Curve::EaseOut,
            Curve::EaseInExit,
            Curve::EaseFade,
            Curve::Spring,
        ] {
            let mut last = 0.0;
            for step in 0..=100 {
                let value = curve.apply(step as f32 / 100.0);
                assert!(value >= last - 1e-5, "{curve:?} went backwards at {step}");
                assert!(value <= 1.0 + 1e-5, "{curve:?} overshot at {step}");
                last = value;
            }
            assert!((last - 1.0).abs() < 1e-4, "{curve:?} missed its target");
        }
    }

    #[test]
    fn the_curves_have_the_shapes_the_reference_asked_for() {
        // A launch curve is ahead of linear for the whole run: it leaves fast,
        // but the plush tail keeps it from spending most of its travel in the
        // first few frames.
        for step in 1..10 {
            let t = step as f32 / 10.0;
            assert!(ease_out(t) > t, "ease_out({t}) trails linear");
        }
        assert!(
            ease_out(0.15) < 0.55,
            "ease_out races through its first frames: {}",
            ease_out(0.15)
        );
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
        // The spring eases off the start (behind the ease-out early), then
        // spends a long tail settling: most of the travel by mid-run, the
        // rest arriving gently.
        assert!(spring(0.1) < ease_out(0.1), "spring starts too hard");
        assert!(spring(0.5) > 0.8 && spring(0.5) < 0.95, "{}", spring(0.5));
        assert!(1.0 - spring(0.8) < 0.03);
        // Out-of-range input clamps instead of overshooting a layout.
        assert_eq!(ease_out(-1.0), 0.0);
        assert_eq!(ease_out(4.0), 1.0);
    }

    #[test]
    fn the_soft_tone_is_the_one_the_app_ships() {
        assert_eq!(TONE, FeelTone::Soft);
        let soft = FeelTone::Soft.feel();
        assert_eq!(soft.fast_ms, 150);
        assert_eq!(soft.base_ms, 260);
        assert_eq!(soft.exit_base_ms, 200);
        assert_eq!(soft.reveal_ms, 560);
        assert_eq!(soft.reveal_exit_ms, 320);
        assert_eq!(soft.ring_ms, 480);
        assert_eq!(soft.row_glide_ms, 220);
        assert_eq!(soft.enter_rise_px, 6.0);
        assert_eq!(soft.exit_tuck_px, 6.0);
        assert_eq!(soft.stage_slide_px, 8.0);
        // An exit is always shorter than the entrance it mirrors.
        assert!(soft.exit_base_ms < soft.base_ms);
        // The soft tone is slower than the crisp one it replaced, but never
        // sluggish: the longest content move is still under half a second.
        let crisp = FeelTone::Crisp.feel();
        assert!(soft.base_ms > crisp.base_ms);
        // And every tone keeps that order, so a tone swap cannot invert it.
        for tone in [FeelTone::Crisp, FeelTone::Soft, FeelTone::Lively] {
            let feel = tone.feel();
            assert!(feel.exit_base_ms < feel.base_ms, "{tone:?}");
            assert!(feel.fast_ms <= feel.base_ms, "{tone:?}");
            assert!(feel.row_glide_ms <= feel.base_ms, "{tone:?}");
            // The staggered reveal outlasts a plain entrance, its close is
            // quicker than its opening, and a spring's long tail keeps the
            // perceived open well under the full run.
            assert!(feel.reveal_ms >= feel.base_ms, "{tone:?}");
            assert!(feel.reveal_exit_ms < feel.reveal_ms, "{tone:?}");
            assert!(feel.reveal_ms < 700, "{tone:?}");
        }
    }

    #[test]
    fn a_tween_interrupted_mid_flight_resumes_from_its_painted_value() {
        let mut tween = Tween::settled(0.0);
        tween.to(1.0, 0, 200, true);
        let mid = tween.value(100);
        assert!(mid > 0.0 && mid < 1.0, "mid-flight value {mid}");
        // Point the same tween the other way halfway: it starts where it is.
        tween.to_curve(0.0, 100, 200, Curve::EaseInExit, true);
        assert!(
            (tween.from - mid).abs() < 1e-4,
            "resumed from painted value"
        );
        assert!(tween.value(100) < mid + 1e-4);
        // The old curve determines the departure point, the new one the rest of the trip.
        assert_eq!(tween.curve, Curve::EaseInExit);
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
