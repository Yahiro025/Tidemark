//! Top-only corner rounding for the notch housing.
//!
//! The radii are folded into the notch paint as four corner props, so no
//! second layered window is needed and the pill never exposes a bottom
//! artifact. Geometry is pure: mode and scale in, radii out.

use gpui::{px, Div, Styled};

use crate::model::layout::PILL_HEIGHT;
use crate::model::notch::{pill_radius, ContentExtent, NotchMode};

/// The four corner radii of the pill, in physical pixels. Bottom corners are
/// always zero: the housing sits flush with the top edge of the work area.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TopCornerRadii {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_left: f32,
    pub bottom_right: f32,
}

impl TopCornerRadii {
    /// Applies the plan to a GPUI element. Zero bottom radii are left implicit:
    /// an unset corner already paints square, and explicitly zeroing it would
    /// only add a style layer for the same result.
    pub fn apply(&self, element: Div) -> Div {
        element
            .rounded_tl(px(self.top_left.max(0.0)))
            .rounded_tr(px(self.top_right.max(0.0)))
    }
}

/// Solves the notch corner radii for one mode and display scale.
pub struct TopRoundingPlan;

impl TopRoundingPlan {
    /// `corners_enabled` is `bloom-corners-enabled`. When it is false every
    /// corner stays square. Otherwise the top radii follow the capsule of the
    /// mode's pill height, capped at 20 logical px and scaled with the display.
    pub fn solve(mode: NotchMode, scale: f32, corners_enabled: bool) -> TopCornerRadii {
        if !corners_enabled {
            return TopCornerRadii::default();
        }
        let scale = if scale.is_finite() {
            scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let logical_h = mode.pill_height(ContentExtent {
            w: 0.0,
            h: PILL_HEIGHT,
        });
        let radius = pill_radius(logical_h * scale, scale);
        TopCornerRadii {
            top_left: radius,
            top_right: radius,
            bottom_left: 0.0,
            bottom_right: 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn top_only_rounding_geometry_matches_all_modes() {
        let scales = [1.0_f32, 1.25, 1.5, 2.0];

        for mode in [NotchMode::Fixed, NotchMode::Smart, NotchMode::Peek] {
            let mut previous = 0.0;
            for scale in scales {
                let radii = TopRoundingPlan::solve(mode, scale, true);

                // Bottom corners never round, at any mode or scale.
                assert_eq!(radii.bottom_left, 0.0, "{mode:?} @ {scale}");
                assert_eq!(radii.bottom_right, 0.0, "{mode:?} @ {scale}");

                // Both top corners agree and are the capsule of the pill.
                assert!(close(radii.top_left, radii.top_right), "{mode:?} @ {scale}");
                let expected = match mode {
                    NotchMode::Peek => 6.0 * scale,
                    NotchMode::Fixed | NotchMode::Smart => 20.0 * scale,
                };
                assert!(
                    close(radii.top_left, expected),
                    "{mode:?} @ {scale}: {} != {expected}",
                    radii.top_left
                );

                // Scaling is monotonic across 100/125/150/200%.
                assert!(radii.top_left > previous, "{mode:?} @ {scale}");
                previous = radii.top_left;
            }
        }

        // The shipping default is square corners; nothing rounds.
        let off = TopRoundingPlan::solve(NotchMode::Fixed, 1.5, false);
        assert_eq!(off, TopCornerRadii::default());

        // A bad scale falls back to 100% instead of emitting an undefined radius.
        let nan = TopRoundingPlan::solve(NotchMode::Fixed, f32::NAN, true);
        assert!(close(nan.top_left, 20.0), "{nan:?}");
    }
}
