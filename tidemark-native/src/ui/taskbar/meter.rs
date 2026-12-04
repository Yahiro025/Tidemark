//! The LED-segment usage meter, ported from `20253ea:QuotaPanel.tsx Meter`.
//!
//! The reference draws 24 whole segments and lights at least one for any
//! reading above zero so `1%` never looks like `0%`. This build keeps that
//! shape at the popover reference's `20` segments (the taskbar spec's own
//! count): tall rectangular bars with a 2 px gap, filled in the row's band and
//! unfilled on a muted track.
//!
//! `lit_segments` is the whole rule, so the paint and the tests read one
//! function.

use gpui::{div, prelude::*, px, rgb, AnyElement};

use crate::model::quota::{band_for, clamp_percent, QuotaBand};
use crate::model::theme;

/// One meter's segment count.
pub const SEGMENTS: usize = 20;
/// Each segment: `4 x 12`, a rectangle rather than a pill.
pub const SEGMENT_W: f32 = 4.0;
pub const SEGMENT_H: f32 = 12.0;
pub const SEGMENT_GAP: f32 = 2.0;
pub const LIGHT_METER_W: f32 = 100.0;

/// The lit segment count for a reading. `0` lights none; anything above zero
/// lights at least one.
pub fn lit_segments(used: f64) -> usize {
    let pct = used.clamp(0.0, 100.0).round() as usize;
    if pct == 0 {
        return 0;
    }
    ((pct * SEGMENTS).div_ceil(100)).clamp(1, SEGMENTS)
}

/// The filled colour for a band on the popover's cream rows.
pub fn light_fill(used: f64) -> u32 {
    match band_for(used) {
        QuotaBand::Green => theme::ACCENT,
        QuotaBand::Amber => theme::WARN,
        QuotaBand::Red => theme::DANGER,
    }
}

/// The filled colour for a band inside the dark hero card.
pub fn dark_fill(used: f64) -> u32 {
    match band_for(used) {
        QuotaBand::Green => theme::DARK_OK,
        QuotaBand::Amber => theme::DARK_AMBER,
        QuotaBand::Red => theme::DARK_RED,
    }
}

/// The share of the track a reading fills: what is *left*, so the bar drains
/// as usage grows, like the ring arc beside it. Rounds `used` first, like
/// `left_percent`, so the meter and the printed number never disagree by one
/// at a half-percent boundary. The colour still grades `used`.
pub fn fill_share(used: f64) -> f64 {
    100.0 - clamp_percent(used).round()
}

/// One meter row for a window that reports `used`. `dark` selects the hero
/// card's light-ink palette.
pub fn meter(used: f64, dark: bool) -> AnyElement {
    if !dark {
        let width = LIGHT_METER_W;
        return div()
            .w(px(width))
            .h(px(4.0))
            .rounded_full()
            .bg(rgb(theme::TRACK))
            .child(
                div()
                    .h_full()
                    .w(px(width * (fill_share(used) / 100.0) as f32))
                    .rounded_full()
                    .bg(rgb(light_fill(used))),
            )
            .into_any_element();
    }
    let lit = lit_segments(fill_share(used));
    let fill = dark_fill(used);
    let track = super::alpha(0xffffff, theme::CARD_DARK_TRACK_ALPHA);
    let mut row = div().flex().flex_row().items_center().gap(px(SEGMENT_GAP));
    for index in 0..SEGMENTS {
        let color = if index < lit {
            rgb(fill)
        } else {
            rgb(0xffffff)
        };
        let mut segment = div()
            .w(px(SEGMENT_W))
            .h(px(SEGMENT_H))
            .rounded(px(1.0))
            .flex_shrink_0();
        segment = if index < lit {
            segment.bg(color)
        } else {
            segment.bg(track)
        };
        row = row.child(segment);
    }
    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_above_zero_always_lights_one_segment() {
        assert_eq!(lit_segments(0.0), 0);
        // The reference rounds first, so a sub-half-percent reading is zero.
        assert_eq!(lit_segments(0.4), 0);
        assert_eq!(lit_segments(0.6), 1);
        assert_eq!(lit_segments(1.0), 1);
        assert_eq!(lit_segments(5.0), 1);
        assert_eq!(lit_segments(50.0), 10);
        assert_eq!(lit_segments(100.0), SEGMENTS);
        // Malformed readings clamp instead of painting outside the meter.
        assert_eq!(lit_segments(-20.0), 0);
        assert_eq!(lit_segments(400.0), SEGMENTS);
    }

    #[test]
    fn the_two_surfaces_pick_their_own_band_palette() {
        assert_eq!(light_fill(10.0), theme::ACCENT);
        assert_eq!(light_fill(75.0), theme::WARN);
        assert_eq!(light_fill(95.0), theme::DANGER);
        assert_eq!(dark_fill(10.0), theme::DARK_OK);
        assert_eq!(dark_fill(75.0), theme::DARK_AMBER);
        assert_eq!(dark_fill(95.0), theme::DARK_RED);
    }

    #[test]
    fn the_meter_fills_what_is_left_and_still_grades_what_is_used() {
        assert_eq!(fill_share(0.0), 100.0);
        assert_eq!(fill_share(14.0), 86.0);
        assert_eq!(fill_share(100.0), 0.0);
        // Malformed readings never paint outside the track.
        assert_eq!(fill_share(-20.0), 100.0);
        assert_eq!(fill_share(400.0), 0.0);
        assert_eq!(fill_share(f64::NAN), 100.0);
        // A spent window is an empty meter; an untouched one is full.
        assert_eq!(lit_segments(fill_share(100.0)), 0);
        assert_eq!(lit_segments(fill_share(0.0)), SEGMENTS);
        assert_eq!(lit_segments(fill_share(96.0)), 1);
        assert_eq!(dark_fill(96.0), theme::DARK_RED);
        // Half-percent boundaries round like the printed number: 99.5 used
        // prints 0 left and empties the meter, 69.5 prints 30 left and lights 6.
        assert_eq!(fill_share(99.5), 0.0);
        assert_eq!(lit_segments(fill_share(99.5)), 0);
        assert_eq!(fill_share(69.5), 30.0);
        assert_eq!(lit_segments(fill_share(69.5)), 6);
    }

    #[test]
    fn the_meter_is_twenty_pills_at_the_reference_width() {
        assert_eq!(SEGMENTS, 20);
        let width = SEGMENTS as f32 * SEGMENT_W + (SEGMENTS - 1) as f32 * SEGMENT_GAP;
        assert!((width - 118.0).abs() < 0.01, "meter width {width}");
    }
}
