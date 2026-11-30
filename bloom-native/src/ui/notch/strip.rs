//! The resting notch pill: a centered matte-black housing with a hairline
//! border, a status dot, the agent label, and the quota indicator.
//!
//! Hover drives a Framer-constant spring, so width and vertical reveal move
//! exactly like the shipping panel (`QuotaPanel.tsx:1600`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    div, linear_color_stop, linear_gradient, prelude::*, px, rgb, rgba, Context, FontWeight,
    Render, Rgba, SharedString, Window,
};

use crate::model::layout::PILL_HEIGHT;
use crate::model::motion::{Spring, PANEL};
use crate::model::notch::{ContentExtent, NotchMode};
use crate::model::theme;

use super::rounding::TopRoundingPlan;

const FRAME_MS: u64 = 16;

/// The spring integrates in pixel space. `SETTLE_EPSILON` is 0.5, so a 0.0..1.0
/// normalized range would be declared settled before the pill moved.
const RESTING_PX: f32 = 340.0;
const HOVER_PX: f32 = 360.0;

/// Without browser `backdrop-filter` the fill has to stay opaque on its own.
/// 3.11's `bloom-theme-opacity` was written for a blurred backdrop, so 0.80
/// over a white document would leave the pill near mid-grey and drop muted text
/// under WCAG AA. The floor keeps the worst case (`#0a0a0c` at 0.94 over
/// `#ffffff` → `#19191b`) at 4.5:1 for both text colours.
pub const MIN_FILL_ALPHA: f32 = 0.94;

pub struct NotchStrip {
    hover: Spring,
    hovered: bool,
    animating: bool,
    label: SharedString,
    quota: SharedString,
    mode: NotchMode,
    opacity: f32,
    corners_enabled: bool,
    scale: f32,
}

impl NotchStrip {
    pub fn new() -> Self {
        Self {
            hover: Spring::with_config(RESTING_PX, PANEL),
            hovered: false,
            animating: false,
            label: SharedString::from("BLOOM"),
            quota: SharedString::from("--"),
            mode: NotchMode::Fixed,
            opacity: 1.0,
            corners_enabled: true,
            scale: 1.0,
        }
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered
    }

    pub fn label(&self) -> &str {
        self.label.as_ref()
    }

    pub fn mode(&self) -> NotchMode {
        self.mode
    }

    pub fn set_label(&mut self, label: impl Into<SharedString>, cx: &mut Context<Self>) {
        let label = label.into();
        if self.label != label {
            self.label = label;
            cx.notify();
        }
    }

    /// Settings edits reach the pill through these setters, so the notch
    /// repaints on the same frame the Settings window records the change.
    pub fn set_mode(&mut self, mode: NotchMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            cx.notify();
        }
    }

    pub fn set_opacity(&mut self, opacity: f32, cx: &mut Context<Self>) {
        let opacity = clamp_fill_alpha(opacity);
        if (self.opacity - opacity).abs() > f32::EPSILON {
            self.opacity = opacity;
            cx.notify();
        }
    }

    /// `bloom-corners-enabled`. The radii are folded into this paint, so the
    /// pill never needs a second layered window to square or round its top.
    pub fn set_corners_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.corners_enabled != enabled {
            self.corners_enabled = enabled;
            cx.notify();
        }
    }

    /// `bloom-scale`. Display scale the top radii are solved against.
    pub fn set_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        let scale = if scale.is_finite() { scale } else { 1.0 };
        if (self.scale - scale).abs() > f32::EPSILON {
            self.scale = scale;
            cx.notify();
        }
    }

    /// Live quota summary. `--` is the frame-one placeholder, so the
    /// data-complete mark fires only for a real reading.
    pub fn set_quota(&mut self, quota: impl Into<SharedString>, cx: &mut Context<Self>) {
        let quota = quota.into();
        if self.quota != quota {
            self.quota = quota;
            cx.notify();
        }
    }

    fn set_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.hovered = hovered;
        self.hover
            .set_target(if hovered { HOVER_PX } else { RESTING_PX });
        if self.animating {
            return;
        }
        self.animating = true;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(FRAME_MS))
                .await;
            let settled = this.update(cx, |strip, cx| {
                strip.hover.step(Duration::from_millis(FRAME_MS));
                cx.notify();
                if strip.hover.settled() {
                    strip.animating = false;
                    true
                } else {
                    false
                }
            });
            match settled {
                Ok(true) => break,
                Ok(false) => {}
                // The view was dropped; the spring has nothing left to move.
                Err(_) => break,
            }
        })
        .detach();
    }
}

impl Default for NotchStrip {
    fn default() -> Self {
        Self::new()
    }
}

/// `bloom-theme-opacity` clamped to the no-blur floor. A non-finite value keeps
/// the floor rather than painting an undefined alpha.
pub fn clamp_fill_alpha(opacity: f32) -> f32 {
    if opacity.is_finite() {
        opacity.clamp(MIN_FILL_ALPHA, 1.0)
    } else {
        MIN_FILL_ALPHA
    }
}

/// The pill fill at the requested alpha, as `0xRRGGBBAA`.
fn fill_color(opacity: f32) -> Rgba {
    let alpha = (clamp_fill_alpha(opacity) * 255.0).round() as u32;
    rgba((theme::PILL_BG << 8) | alpha)
}

impl Render for NotchStrip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        static FIRST_RENDER: AtomicBool = AtomicBool::new(false);
        if !FIRST_RENDER.swap(true, Ordering::SeqCst) {
            crate::mark("first_render_ms");
        }
        // Frame one and a failed helper both paint `--`; the mark means a real
        // reading reached the notch, not that the window opened.
        static DATA_COMPLETE: AtomicBool = AtomicBool::new(false);
        if self.quota.as_ref() != "--" && !DATA_COMPLETE.swap(true, Ordering::SeqCst) {
            crate::mark("data_complete_ms");
        }

        let value = ((self.hover.value - RESTING_PX) / (HOVER_PX - RESTING_PX)).clamp(0.0, 1.2);
        let pill_w = RESTING_PX + 20.0 * value;
        let base_h = self.mode.pill_height(ContentExtent {
            w: RESTING_PX,
            h: PILL_HEIGHT,
        });
        let pill_h = base_h + 4.0 * value;
        let radii = TopRoundingPlan::solve(self.mode, self.scale, self.corners_enabled);

        let pill = radii
            .apply(
                div()
                    .w(px(pill_w))
                    .h(px(pill_h))
                    .mt(px(theme::SPACE_1 - 2.0 * value))
                    .bg(fill_color(self.opacity))
                    .border_1()
                    .border_color(rgb(theme::PILL_BORDER))
                    .flex()
                    .flex_row()
                    .items_center()
                    .px(px(theme::SPACE_3))
                    .gap(px(theme::SPACE_2))
                    .child(
                        div()
                            .w(px(8.0))
                            .h(px(8.0))
                            .rounded(px(4.0))
                            .bg(rgb(theme::STATUS_ACTIVE)),
                    )
                    .child(
                        div()
                            .text_size(px(theme::TYPE_LABEL))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child(self.label.clone()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(theme::TYPE_VALUE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(self.quota.clone()),
                    ),
            )
            .id("bloom-notch")
            .on_hover(
                cx.listener(|strip, hovered: &bool, _window, cx| strip.set_hovered(*hovered, cx)),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .child(pill)
    }
}

// The P2 no-blur material decision, exactly as the evidence table quotes it.
pub const MATERIAL_FILL: u32 = 0x0a0a0cf0;
pub const MATERIAL_BORDER: u32 = 0x27272a;
pub const MATERIAL_TEXT: u32 = 0xf4f4f5;
pub const MATERIAL_MUTED: u32 = 0xa1a1aa;

pub const MATERIAL_PANEL_W: f32 = 220.0;
pub const MATERIAL_PANEL_H: f32 = 300.0;
pub const MATERIAL_PILL_W: f32 = 200.0;
pub const MATERIAL_PILL_H: f32 = 40.0;

/// Background of one reference panel in the material comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialBg {
    Solid(u32),
    Gradient(u32, u32),
}

/// The five reference backgrounds the operator compares the pill against.
pub const MATERIAL_PANELS: [(&str, MaterialBg); 5] = [
    ("Light document  #f4f4f5", MaterialBg::Solid(0xf4f4f5)),
    ("Dark document  #18181b", MaterialBg::Solid(0x18181b)),
    (
        "Photo / colour  #2563eb → #f59e0b",
        MaterialBg::Gradient(0x2563eb, 0xf59e0b),
    ),
    ("Pure white  #ffffff", MaterialBg::Solid(0xffffff)),
    ("Pure black  #000000", MaterialBg::Solid(0x000000)),
];

/// `--material-shots` root view: the matte pill over every reference
/// background, with no blur anywhere.
pub struct MaterialPreview;

fn material_pill() -> impl IntoElement {
    div()
        .absolute()
        .top(px((MATERIAL_PANEL_H - MATERIAL_PILL_H) / 2.0))
        .left(px((MATERIAL_PANEL_W - MATERIAL_PILL_W) / 2.0))
        .w(px(MATERIAL_PILL_W))
        .h(px(MATERIAL_PILL_H))
        .rounded(px(MATERIAL_PILL_H * 0.5))
        .bg(rgba(MATERIAL_FILL))
        .border_1()
        .border_color(rgb(MATERIAL_BORDER))
        .flex()
        .flex_row()
        .items_center()
        .px(px(theme::SPACE_3))
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .w(px(8.0))
                .h(px(8.0))
                .rounded(px(4.0))
                .bg(rgb(theme::STATUS_ACTIVE)),
        )
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MATERIAL_TEXT))
                .child("BLOOM"),
        )
        .child(div().flex_1())
        .child(
            div()
                .text_size(px(theme::TYPE_VALUE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(MATERIAL_MUTED))
                .child("--"),
        )
}

fn material_panel(title: &str, background: MaterialBg) -> impl IntoElement {
    let panel = match background {
        MaterialBg::Solid(color) => div().bg(rgb(color)),
        MaterialBg::Gradient(from, to) => div().bg(linear_gradient(
            90.0,
            linear_color_stop(rgb(from), 0.0),
            linear_color_stop(rgb(to), 1.0),
        )),
    };

    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1))
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(MATERIAL_MUTED))
                .child(String::from(title)),
        )
        .child(
            panel
                .relative()
                .w(px(MATERIAL_PANEL_W))
                .h(px(MATERIAL_PANEL_H))
                .rounded(px(10.0))
                .border_1()
                .border_color(rgb(0x2a2a30))
                .child(material_pill()),
        )
}

impl Render for MaterialPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = div().flex().flex_row().gap(px(theme::SPACE_3));
        for (title, background) in MATERIAL_PANELS {
            row = row.child(material_panel(title, background));
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_3))
            .p(px(16.0))
            .bg(rgb(0x141418))
            .text_color(rgb(MATERIAL_TEXT))
            .child(div().text_size(px(theme::TYPE_VALUE)).child(
                "Bloom notch material without backdrop-filter: #0a0a0c @ 0.94, 1 px #27272a border",
            ))
            .child(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_rounding_plan_sets_only_the_top_style_corners() {
        use gpui::{AbsoluteLength, Styled};

        let radii = TopRoundingPlan::solve(NotchMode::Fixed, 1.0, true);
        let mut element = radii.apply(div());
        let style = element.style();
        assert_eq!(
            style.corner_radii.top_left,
            Some(AbsoluteLength::Pixels(px(20.0)))
        );
        assert_eq!(
            style.corner_radii.top_right,
            Some(AbsoluteLength::Pixels(px(20.0)))
        );
        assert_eq!(style.corner_radii.bottom_left, None);
        assert_eq!(style.corner_radii.bottom_right, None);
    }

    #[test]
    fn fill_alpha_never_drops_below_the_contrast_floor() {
        assert_eq!(clamp_fill_alpha(0.80), MIN_FILL_ALPHA);
        assert_eq!(clamp_fill_alpha(0.94), 0.94);
        assert_eq!(clamp_fill_alpha(1.5), 1.0);
        assert_eq!(clamp_fill_alpha(f32::NAN), MIN_FILL_ALPHA);
    }

    #[test]
    fn fill_color_carries_the_alpha_in_the_low_byte() {
        // 0.94 * 255 = 239.7, which rounds to 240 = 0xf0.
        assert_eq!(fill_color(0.94), rgba(0x0a0a0cf0));
        assert_eq!(fill_color(1.0), rgba(0x0a0a0cff));
        assert_eq!(rgba(MATERIAL_FILL), fill_color(MIN_FILL_ALPHA));
    }

    #[test]
    fn notch_mode_sets_the_resting_pill_height() {
        let extent = ContentExtent {
            w: RESTING_PX,
            h: PILL_HEIGHT,
        };
        assert_eq!(NotchMode::Fixed.pill_height(extent), 40.0);
        assert_eq!(NotchMode::Smart.pill_height(extent), 40.0);
        assert_eq!(NotchMode::Peek.pill_height(extent), 12.0);
    }

    #[test]
    fn material_panels_are_the_five_reference_backgrounds() {
        assert_eq!(MATERIAL_PANELS.len(), 5);
        assert_eq!(MATERIAL_PANELS[0].1, MaterialBg::Solid(0xf4f4f5));
        assert_eq!(MATERIAL_PANELS[1].1, MaterialBg::Solid(0x18181b));
        assert_eq!(
            MATERIAL_PANELS[2].1,
            MaterialBg::Gradient(0x2563eb, 0xf59e0b)
        );
        assert_eq!(MATERIAL_PANELS[3].1, MaterialBg::Solid(0xffffff));
        assert_eq!(MATERIAL_PANELS[4].1, MaterialBg::Solid(0x000000));
    }
}
