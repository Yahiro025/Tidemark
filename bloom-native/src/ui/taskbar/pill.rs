//! The taskbar capsule: one 32 px ring mark per visible agent, the hover
//! capsule that expands inline, and the terracotta selection underline.
//!
//! Dimensions come from `20253ea:bloom/src/taskbar.css`: the pill is the slot
//! minus 8 px, `padding: 0 4px`, `border-radius: 12px`; each segment is a
//! `42 x 40` target holding a 32 px ring; hover grows the segment inline with a
//! two-line readout and never moves the outer window.

use gpui::{div, prelude::*, px, rgb, AnyElement, Context, IntoElement, MouseButton, MouseUpEvent};

use crate::model::quota::{band_for, QuotaAgent, QuotaBand, QuotaState};
use crate::model::theme;
use crate::ui::marks::{agent_mark, INK};

use super::ring::ring_overlay;
use super::{
    alpha, expand_for, strip_fit, PillState, RingPalette, TaskbarPill, MORE_W, PILL_PAD_X,
    TASKBAR_EXPAND_RESERVE,
};

/// The ring's own box inside a segment.
const RING: f32 = theme::RING_SIZE;
/// The mark's inset inside the ring, matching `.qs-mark { inset: 4px }`.
const MARK: f32 = RING - theme::RING_MARK_INSET * 2.0;

impl TaskbarPill {
    /// The capsule's paint: the cream surface, its hairline, and the strip.
    pub(crate) fn capsule(&self, width: f32, height: f32, child: AnyElement) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .w(px(width))
            .h(px(height))
            .px(px(PILL_PAD_X))
            .rounded(px(theme::RADIUS_PILL))
            .bg(super::alpha(theme::SURFACE, 0.96))
            .border_1()
            .border_color(alpha(theme::TEXT_PRIMARY, 0.1))
            .shadow(vec![gpui::BoxShadow {
                color: alpha(theme::TEXT_PRIMARY, 0.06),
                offset: gpui::point(px(0.0), px(1.0)),
                blur_radius: px(2.0),
                spread_radius: px(0.0),
            }])
            .child(child)
            .into_any_element()
    }

    /// Every mark, or the folded counter, or the single status dot.
    pub(crate) fn horizontal_strip(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.state;
        let fit = strip_fit(state, width);
        let mut row = div().flex().flex_row().items_center().h_full();

        if fit.dot {
            let band = worst_band(state);
            let color = match band {
                Some(QuotaBand::Green) => theme::ACCENT,
                Some(QuotaBand::Amber) => theme::WARN,
                Some(QuotaBand::Red) => theme::DANGER,
                None => theme::CARD_DARK_MUTED,
            };
            let pressed = state.pressed_id.as_deref() == Some("pill-dot");
            row = row.child(
                div()
                    .id("pill-dot")
                    .relative()
                    .top(px(if pressed && !state.reduced_motion {
                        1.0
                    } else {
                        0.0
                    }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(super::DOT_W))
                    .h_full()
                    .rounded(px(theme::RADIUS_BADGE))
                    .cursor_pointer()
                    .when(pressed, |element| {
                        element.bg(alpha(theme::TEXT_PRIMARY, 0.14))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|pill, _: &gpui::MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            pill.set_pressed(Some("pill-dot".to_string()), cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|pill, _: &MouseUpEvent, _window, cx| {
                            cx.stop_propagation();
                            pill.set_pressed(None, cx);
                            pill.set_expanded(!pill.state.expanded, cx);
                        }),
                    )
                    .on_hover(cx.listener(|pill, hovered: &bool, _window, cx| {
                        if !*hovered && pill.is_pressed("pill-dot") {
                            pill.set_pressed(None, cx);
                        }
                    }))
                    .child(div().size(px(8.0)).rounded_full().bg(rgb(color))),
            );
            return self.capsule(width, height, row.into_any_element());
        }

        let visible = state.visible();
        for id in &fit.shown {
            if let Some(agent) = visible.iter().find(|agent| &agent.id == id) {
                row = row.child(self.segment(agent, cx));
            }
        }
        if fit.hidden > 0 {
            let pressed = state.pressed_id.as_deref() == Some("pill-more");
            row = row.child(
                div()
                    .id("pill-more")
                    .relative()
                    .top(px(if pressed && !state.reduced_motion {
                        1.0
                    } else {
                        0.0
                    }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(MORE_W))
                    .h_full()
                    .rounded(px(theme::RADIUS_BADGE))
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::TEXT_MUTED))
                    .cursor_pointer()
                    .when(pressed, |element| {
                        element.bg(alpha(theme::TEXT_PRIMARY, 0.14))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|pill, _: &gpui::MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            pill.set_pressed(Some("pill-more".to_string()), cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|pill, _: &MouseUpEvent, _window, cx| {
                            cx.stop_propagation();
                            pill.set_pressed(None, cx);
                            pill.set_expanded(true, cx);
                        }),
                    )
                    .on_hover(cx.listener(|pill, hovered: &bool, _window, cx| {
                        if !*hovered && pill.is_pressed("pill-more") {
                            pill.set_pressed(None, cx);
                        }
                    }))
                    .child(format!("+{}", fit.hidden)),
            );
        }
        // No trailing filler: the capsule's own width is the segments plus the
        // open readout, so resting has no blank space at the end.
        self.capsule(width, height, row.into_any_element())
    }

    /// The side-bar stack: one row per agent, folding into `+N` or a dot.
    pub(crate) fn vertical_strip(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.state;
        let visible = state.visible();
        let fit = crate::model::taskbar::fit_taskbar_stack(visible.len(), height);
        let mut column = div()
            .flex()
            .flex_col()
            .items_center()
            .w(px(width))
            .py(px(PILL_PAD_X))
            .rounded(px(theme::RADIUS_PILL))
            .bg(alpha(theme::SURFACE, 0.96))
            .border_1()
            .border_color(alpha(theme::TEXT_PRIMARY, 0.1));
        match fit.stage {
            crate::model::taskbar::StackStage::Dot => {
                let color = match worst_band(state) {
                    Some(QuotaBand::Green) => theme::ACCENT,
                    Some(QuotaBand::Amber) => theme::WARN,
                    Some(QuotaBand::Red) => theme::DANGER,
                    None => theme::CARD_DARK_MUTED,
                };
                column = column.child(div().size(px(8.0)).rounded_full().bg(rgb(color)));
            }
            _ => {
                for agent in visible.iter().take(fit.shown) {
                    column = column.child(self.segment(agent, cx));
                }
                if fit.hidden > 0 {
                    column = column.child(
                        div()
                            .id("pill-more")
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(format!("+{}", fit.hidden)),
                    );
                }
            }
        }
        column.into_any_element()
    }

    /// One mark: ring, mark, selection underline, and the hover capsule.
    fn segment(&self, agent: &QuotaAgent, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.state;
        let selected = state.selected_id.as_deref() == Some(agent.id.as_str());
        // The readout stays mounted on the capsule id while the close plays,
        // so a 126 ms collapse slides shut instead of vanishing on frame one.
        let capsule = state.capsule_id() == Some(agent.id.as_str());
        let expand = if capsule { expand_for(state) } else { 0.0 };
        let press_id = format!("pill-segment-{}", agent.id);
        let pressed = state.pressed_id.as_deref() == Some(press_id.as_str());
        let shift = pressed && !state.reduced_motion;
        let arcs = state.swept_arcs(agent);
        let waiting = matches!(agent.state, QuotaState::Waiting);
        let failed = matches!(agent.state, QuotaState::Failed);
        let palette = if failed {
            RingPalette {
                track: alpha(theme::FAILED_TRACK_RED, 0.4),
                ..RingPalette::light()
            }
        } else {
            RingPalette::light()
        };
        let sweep = state.fill_t.value(state.now_ms);

        let mut body = div()
            .relative()
            .top(px(if shift { 1.0 } else { 0.0 }))
            .flex()
            .items_center()
            .flex_shrink_0()
            .h_full()
            .rounded(px(theme::RADIUS_BADGE))
            .cursor_pointer()
            .pl(px(5.0))
            .pr(px(5.0));
        // No row gap here: the readout carries the 8 px itself, so a hovered
        // segment grows by exactly `TASKBAR_EXPAND_RESERVE` and the published
        // region never falls 8 px short of the capsule's paint.

        if pressed {
            body = body.bg(alpha(theme::TEXT_PRIMARY, 0.14));
        } else if expand > 0.01 {
            body = body.bg(alpha(theme::TEXT_PRIMARY, theme::HOVER_WASH_ALPHA * expand));
        }

        let ring_block = div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size(px(RING))
            .flex_shrink_0()
            .opacity(if waiting { theme::WAITING_OPACITY } else { 1.0 })
            .child(ring_overlay(arcs, palette, sweep, 1.0))
            .child(agent_mark(&agent.id, MARK, INK))
            .when(selected, |element| {
                element.child(
                    div()
                        .absolute()
                        .left(px((RING - theme::SELECTION_BAR_W) * 0.5))
                        .bottom(px(-2.0))
                        .w(px(theme::SELECTION_BAR_W))
                        .h(px(theme::SELECTION_BAR_H))
                        .rounded_full()
                        .bg(rgb(theme::SELECTION)),
                )
            });

        body = body.child(ring_block);

        if expand > 0.01 {
            body = body.child(self.readout(agent, expand));
        }

        body.id(gpui::SharedString::from(press_id.clone()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener({
                    let press_id = press_id.clone();
                    move |pill, _: &gpui::MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        pill.set_pressed(Some(press_id.clone()), cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener({
                    let id = agent.id.clone();
                    let press_id = press_id.clone();
                    move |pill, _: &MouseUpEvent, _window, cx| {
                        cx.stop_propagation();
                        if pill.is_pressed(&press_id) {
                            pill.set_pressed(None, cx);
                        }
                        pill.mark_clicked(&id, cx);
                    }
                }),
            )
            .on_hover(cx.listener({
                let id = agent.id.clone();
                let press_id = press_id.clone();
                move |pill, hovered: &bool, _window, cx| {
                    if *hovered {
                        pill.set_hovered(Some(id.clone()), cx);
                    } else {
                        // Only clear when this mark is still the hovered one. The
                        // pointer's exit from A can arrive after its entry into B,
                        // and an unconditional clear would collapse B's capsule.
                        pill.clear_hovered(&id, cx);
                        if pill.is_pressed(&press_id) {
                            pill.set_pressed(None, cx);
                        }
                    }
                }
            }))
            .into_any_element()
    }

    /// The two-line readout revealed by the hover capsule.
    fn readout(&self, agent: &QuotaAgent, expand: f32) -> AnyElement {
        let summary = crate::model::quota::taskbar_inline_limits(agent);
        let name = crate::model::quota::agent_name(&agent.id);
        let mut limits = div()
            .flex()
            .flex_row()
            .items_baseline()
            .gap(px(4.0))
            .text_size(px(10.5))
            .font_weight(gpui::FontWeight::MEDIUM);

        if summary.items.is_empty() {
            let color = if summary.state == QuotaState::Failed {
                theme::STRIP_RED
            } else {
                theme::TEXT_MUTED
            };
            limits = limits.child(
                div()
                    .text_size(px(10.0))
                    .text_color(rgb(color))
                    .child(summary.text.unwrap_or_default()),
            );
        } else {
            for (index, limit) in summary.items.iter().enumerate() {
                if index > 0 {
                    limits = limits.child(
                        div()
                            .text_color(alpha(theme::TEXT_PRIMARY, 0.28))
                            .child("\u{00b7}"),
                    );
                }
                limits = limits.child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(9.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(limit.label),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(band_text(limit.used as f64)))
                                .child(format!("{}%", limit.used)),
                        ),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .items_start()
            .justify_center()
            .gap(px(2.0))
            // The reserve plus the 8 px gap the segment used to carry. The
            // painted readout and the published capsule therefore agree on the
            // hovered segment's width to the pixel.
            .w(px(TASKBAR_EXPAND_RESERVE * expand))
            .flex_shrink_0()
            .overflow_hidden()
            .opacity(expand)
            // Left padding only kicks in once the box has opened, so the
            // collapsing capsule closes straight onto its ring.
            .when(expand > 0.01, |element| element.pl(px(8.0 * expand)))
            .child(
                div()
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .whitespace_nowrap()
                    .child(name.to_string()),
            )
            .child(limits)
            .into_any_element()
    }
}

/// The compact text colour for a band on the cream strip.
fn band_text(used: f64) -> u32 {
    match band_for(used) {
        QuotaBand::Green => 0x15803d,
        QuotaBand::Amber => theme::STRIP_AMBER,
        QuotaBand::Red => theme::STRIP_RED,
    }
}

/// The band of the fullest visible reading, for the single status dot.
fn worst_band(state: &PillState) -> Option<QuotaBand> {
    let worst = state
        .visible()
        .iter()
        .filter_map(|agent| match agent.state {
            QuotaState::Ok | QuotaState::Stale => agent.used_percent(),
            _ => None,
        })
        .fold(None::<f64>, |best, used| {
            Some(best.map_or(used, |best| best.max(used)))
        });
    worst.map(band_for)
}

/// The width the capsule wants for `state` inside `slot_w`, exposed for tests.
pub fn desired_width(state: &PillState, slot_w: f32) -> f32 {
    super::pill_width(state, slot_w).0
}
