//! The dual-arc quota ring: two asymmetric arcs on one 28-unit circle.
//!
//! Ported from `20253ea:bloom/src/quota/QuotaPanel.tsx` (`RING_UPPER`,
//! `RING_LOWER`, `ringArc`): the short window owns the narrow upper arc and the
//! long window the wide lower arc, with a gap above the horizontal on each side
//! so the pair never reads as one continuous ring. Arc length is *remaining
//! headroom* - the reference fills `100 - used` - while the band still grades
//! consumption.
//!
//! Painted through a GPUI `canvas` with `PathBuilder::stroke`, so every arc is a
//! real round-capped stroke at the reference's 2.2 unit width.

use std::f32::consts::PI;

use gpui::{canvas, div, point, prelude::*, px, Bounds, PathBuilder, Pixels, Window};

/// One side of a `Pixels` box as a plain number.
fn side(value: Pixels) -> f32 {
    f32::from(value)
}

use crate::model::quota::{band_for, QuotaArcs, QuotaBand};

use super::RingPalette;

/// The 28-unit canvas the reference's `viewBox` uses, at the ring's own size.
pub const VIEW: f32 = 28.0;
/// Radius inside that view box (`RING_RADIUS`).
pub const RADIUS: f32 = 12.0;
/// The reference's `stroke-width: 2.2`.
pub const STROKE: f32 = 2.2;

/// `RING_UPPER = ringArc(-141, 94)`.
pub const UPPER_START: f32 = -141.0;
pub const UPPER_SWEEP: f32 = 94.0;
/// `RING_LOWER = ringArc(-27, 220)`.
pub const LOWER_START: f32 = -27.0;
pub const LOWER_SWEEP: f32 = 220.0;

/// One point on the 28-unit circle, degrees measured from +x.
pub fn ring_point(center: f32, degrees: f32, radius: f32) -> (f32, f32) {
    let radians = degrees * PI / 180.0;
    (
        center + radius * radians.cos(),
        center + radius * radians.sin(),
    )
}

/// The remaining share an arc fills: `100 - used`, rounded like the reference,
/// and `None` when the window is exhausted (the reference drops a zero fill).
pub fn arc_fill(used: Option<f64>) -> Option<f64> {
    let used = used?;
    let left = 100.0 - (used.clamp(0.0, 100.0)).round();
    (left > 0.0).then_some(left / 100.0)
}

/// The band colour for an arc, in the palette's own band.
pub fn arc_color(palette: RingPalette, used: f64) -> u32 {
    match band_for(used) {
        QuotaBand::Green => palette.green,
        QuotaBand::Amber => palette.amber,
        QuotaBand::Red => palette.red,
    }
}

struct RingPaint {
    palette: RingPalette,
    inner: Option<f64>,
    outer: Option<f64>,
    /// A 0..1 sweep applied to both fills, so a new reading animates.
    sweep: f32,
    dim: f32,
}

/// Builds one arc's stroke path inside `bounds`.
fn arc_path(bounds: Bounds<Pixels>, start: f32, sweep: f32, stroke: f32) -> gpui::Path<Pixels> {
    let size = side(bounds.size.width).min(side(bounds.size.height));
    let unit = size / VIEW;
    let center = VIEW / 2.0;
    let radius = RADIUS;
    let (from_x, from_y) = ring_point(center, start, radius);
    let (to_x, to_y) = ring_point(center, start + sweep, radius);
    let large = sweep > 180.0;
    let to = point(
        bounds.origin.x + px(to_x * unit),
        bounds.origin.y + px(to_y * unit),
    );
    let mut builder = PathBuilder::stroke(px(stroke * unit));
    builder.move_to(point(
        bounds.origin.x + px(from_x * unit),
        bounds.origin.y + px(from_y * unit),
    ));
    builder.arc_to(
        point(px(radius * unit), px(radius * unit)),
        px(0.0),
        large,
        true,
        to,
    );
    builder.build().unwrap_or_else(|_| {
        let empty = PathBuilder::stroke(px(0.0));
        empty.build().unwrap_or_else(|_| unreachable!())
    })
}

/// The ring element: track pair, both fills, and nothing else. The mark is the
/// caller's child, so one ring serves the pill and the hero card.
pub fn ring(
    size: f32,
    arcs: QuotaArcs,
    palette: RingPalette,
    sweep: f32,
    dim: f32,
) -> impl IntoElement {
    let paint = ring_paint(arcs, palette, sweep, dim);
    canvas(
        move |_bounds, _window, _cx| paint,
        |bounds, paint, window, _cx| {
            paint_ring(window, bounds, &paint);
        },
    )
    .w(px(size))
    .h(px(size))
}

/// The arcs laid *over* their parent rather than beside it: the caller's box is
/// already the ring's diameter, so an in-flow canvas would push the mark out of
/// the circle and paint the two side by side.
pub fn ring_overlay(
    arcs: QuotaArcs,
    palette: RingPalette,
    sweep: f32,
    dim: f32,
) -> impl IntoElement {
    let paint = ring_paint(arcs, palette, sweep, dim);
    div().absolute().inset_0().child(
        canvas(
            move |_bounds, _window, _cx| paint,
            |bounds, paint, window, _cx| {
                paint_ring(window, bounds, &paint);
            },
        )
        .size_full(),
    )
}

fn ring_paint(arcs: QuotaArcs, palette: RingPalette, sweep: f32, dim: f32) -> RingPaint {
    RingPaint {
        palette,
        inner: arcs.inner,
        outer: arcs.outer,
        sweep: sweep.clamp(0.0, 1.0),
        dim,
    }
}

fn paint_ring(window: &mut Window, bounds: Bounds<Pixels>, paint: &RingPaint) {
    let track_width = STROKE;
    // Tracks: both arcs at the reference's 2.2 width.
    for (start, sweep) in [(UPPER_START, UPPER_SWEEP), (LOWER_START, LOWER_SWEEP)] {
        let path = arc_path(bounds, start, sweep, track_width);
        window.paint_path(path, paint.palette.track);
    }

    // Fills: `100 - used` of each arc, in the band of the used share.
    let mut draw_fill = |used: Option<f64>, start: f32, sweep: f32| {
        let Some(used) = used else {
            return;
        };
        let Some(fill) = arc_fill(Some(used)) else {
            return;
        };
        let painted = fill * f64::from(paint.sweep);
        if painted <= 0.0 {
            return;
        }
        let degrees = sweep * painted as f32;
        let path = arc_path(bounds, start, degrees.max(0.5), track_width);
        let mut color: gpui::Hsla = gpui::rgb(arc_color(paint.palette, used)).into();
        color.a = paint.dim;
        window.paint_path(path, color);
    };
    draw_fill(paint.inner, UPPER_START, UPPER_SWEEP);
    draw_fill(paint.outer, LOWER_START, LOWER_SWEEP);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_arc_fills_remaining_headroom_and_vanishes_when_exhausted() {
        assert_eq!(arc_fill(None), None);
        assert!((arc_fill(Some(0.0)).unwrap() - 1.0).abs() < 1e-6);
        assert!((arc_fill(Some(42.0)).unwrap() - 0.58).abs() < 1e-6);
        assert_eq!(arc_fill(Some(100.0)), None);
        // Out-of-range readings clamp rather than paint a negative arc.
        assert_eq!(arc_fill(Some(140.0)), None);
        assert!((arc_fill(Some(-5.0)).unwrap() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn the_two_arcs_are_the_reference_angles() {
        // The gaps sit above the horizontal on each side, so the pair never
        // reads as one ring: upper ends at -47, lower starts at -27.
        assert_eq!(UPPER_START + UPPER_SWEEP, -47.0);
        assert_eq!(LOWER_START, -27.0);
        let upper_end = ring_point(14.0, -47.0, 12.0);
        let lower_start = ring_point(14.0, -27.0, 12.0);
        assert!(upper_end.1 < lower_start.1, "the gap is above the middle");
    }

    #[test]
    fn the_band_grades_the_consumed_share() {
        let palette = RingPalette::light();
        assert_eq!(arc_color(palette, 10.0), palette.green);
        assert_eq!(arc_color(palette, 75.0), palette.amber);
        assert_eq!(arc_color(palette, 95.0), palette.red);
        let dark = RingPalette::dark();
        assert_eq!(arc_color(dark, 10.0), crate::model::theme::DARK_GREEN);
    }
}
