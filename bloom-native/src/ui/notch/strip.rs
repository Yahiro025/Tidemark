//! The resting notch pill: a centered matte-black housing with a hairline
//! border, a status dot, the agent label, and the quota indicator.
//!
//! Hover drives a Framer-constant spring, so width and vertical reveal move
//! exactly like the shipping panel (`QuotaPanel.tsx:1600`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{div, prelude::*, px, rgb, Context, FontWeight, Render, SharedString, Window};

use crate::model::motion::{Spring, PANEL};
use crate::model::theme;

const FRAME_MS: u64 = 16;

/// The spring integrates in pixel space. `SETTLE_EPSILON` is 0.5, so a 0.0..1.0
/// normalized range would be declared settled before the pill moved.
const RESTING_PX: f32 = 340.0;
const HOVER_PX: f32 = 360.0;

pub struct NotchStrip {
    hover: Spring,
    hovered: bool,
    animating: bool,
    label: SharedString,
    quota: SharedString,
}

impl NotchStrip {
    pub fn new() -> Self {
        Self {
            hover: Spring::with_config(RESTING_PX, PANEL),
            hovered: false,
            animating: false,
            label: SharedString::from("BLOOM"),
            quota: SharedString::from("--"),
        }
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered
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

impl Render for NotchStrip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        static FIRST_RENDER: AtomicBool = AtomicBool::new(false);
        if !FIRST_RENDER.swap(true, Ordering::SeqCst) {
            crate::mark("first_render_ms");
        }

        let value = ((self.hover.value - RESTING_PX) / (HOVER_PX - RESTING_PX)).clamp(0.0, 1.2);
        let pill_w = RESTING_PX + 20.0 * value;
        let pill_h = 40.0 + 4.0 * value;

        let pill = div()
            .w(px(pill_w))
            .h(px(pill_h))
            .mt(px(theme::SPACE_1 - 2.0 * value))
            .rounded(px(pill_h * 0.5))
            .bg(rgb(theme::PILL_BG))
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
