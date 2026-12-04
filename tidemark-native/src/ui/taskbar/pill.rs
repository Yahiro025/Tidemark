//! The taskbar capsule: one 32 px ring mark per visible agent, the hover
//! capsule that expands inline, and the slate selection underline.
//!
//! Dimensions come from `20253ea:tidemark/src/taskbar.css`: the pill is the slot
//! minus 8 px, `padding: 0 4px`, `border-radius: 12px`; each segment is a
//! `42 x 40` target holding a 32 px ring; hover grows the segment inline with a
//! two-line readout and never moves the outer window.

use gpui::{
    div, prelude::*, px, rgb, AnyElement, Context, Div, IntoElement, MouseButton, MouseUpEvent,
    Stateful,
};

use crate::model::quota::{band_for, QuotaAgent, QuotaBand, QuotaState};
use crate::model::theme;
use crate::ui::marks::{agent_mark, INK};

use super::ring::ring_overlay;
use super::{
    alpha, marks_budget, readout_fits, readout_reserve, readout_reserve_for, resting_width,
    strip_fit, total_expand, visual_capsule_width, PillState, RingPalette, StripFit, TaskbarPill,
    MORE_W, PILL_PAD_X, SEGMENT_W, TASKBAR_EXPAND_RESERVE,
};

/// The ring's own box inside a segment.
const RING: f32 = theme::RING_SIZE;
/// The mark's inset inside the ring, matching `.qs-mark { inset: 4px }`.
const MARK: f32 = RING - theme::RING_MARK_INSET * 2.0;
/// A failed mark's error dot: small enough to sit on the quiet track's edge
/// without reading as a third arc.
const FAILED_DOT: f32 = 5.0;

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
            .px(px(PILL_PAD_X - 1.0))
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

    /// The folded `+N` counter's shared press feedback and click behaviour:
    /// a press tint with a 1 px shift, and `+N` means "show me the rest".
    /// Takes the chip with its layout already applied and adds the rest.
    fn more_chip(&self, chip: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let pressed = self.state.pressed_id.as_deref() == Some("pill-more");
        chip.relative()
            .top(px(if pressed && !self.state.reduced_motion {
                1.0
            } else {
                0.0
            }))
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
                    pill.more_clicked(cx);
                }),
            )
            .on_hover(cx.listener(|pill, hovered: &bool, _window, cx| {
                if !*hovered && pill.is_pressed("pill-more") {
                    pill.set_pressed(None, cx);
                }
            }))
    }

    /// Every mark, or the folded counter, or the single status dot.
    pub(crate) fn horizontal_strip(
        &self,
        width: f32,
        height: f32,
        slot_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.state;
        // The fold budgets the hover reserve up front: marks fit into the
        // slot minus the widest readout, so the fitted set stays put while
        // the capsule breathes around it.
        let fit = strip_fit(state, marks_budget(slot_w));
        // The reserved region contains the entire trailing readout throughout its transition.
        let rest = resting_width(&fit);
        // Every readout's share together, so a handoff between marks keeps
        // the capsule's width continuous. The reserve is the widest involved
        // readout, so one short column no longer funds a 128 px capsule.
        let expand = total_expand(state);
        let visual_w = visual_capsule_width(rest, width, expand, readout_reserve(state));
        let mut row = div().relative().flex().flex_row().items_center().h_full();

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
                    .w(px((visual_w - PILL_PAD_X * 2.0).clamp(0.0, super::DOT_W)))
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
            return strip_frame(
                width,
                height,
                self.capsule(visual_w, height, row.into_any_element()),
            );
        }

        let visible = state.visible();
        // The budgeted fit leaves readout room by construction. Recheck in
        // logical units all the same: the rounded painted width once let a
        // fraction of a pixel open a readout with no room for it.
        let can_expand = readout_fits(state, &fit, slot_w);
        for id in &fit.shown {
            if let Some(agent) = visible.iter().find(|agent| &agent.id == id) {
                row = row.child(self.segment(agent, cx, false, can_expand));
            }
        }
        if fit.hidden > 0 {
            row = row.child(
                self.more_chip(
                    div()
                        .id("pill-more")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(MORE_W))
                        .h_full()
                        .rounded(px(theme::RADIUS_BADGE))
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_MUTED)),
                    cx,
                )
                .child(format!("+{}", fit.hidden)),
            );
        }
        // One shared slate underline for the whole strip: it glides
        // between the marks' ring centres instead of teleporting on a select,
        // and follows marks shifted right by an inline hover readout.
        if let Some(bar) = self.selection_bar(&fit, can_expand) {
            row = row.child(bar);
        }
        // No trailing filler: the capsule's own width is the segments plus the
        // inline open readout, so resting has no blank space at the end.
        strip_frame(
            width,
            height,
            self.capsule(visual_w, height, row.into_any_element()),
        )
    }

    /// The slate underline shared by every mark, positioned from the
    /// animated selected index. `selected_bar_t` holds a visible mark index, so
    /// a select glides and a refold snaps in one place.
    fn selection_bar(&self, fit: &StripFit, can_expand: bool) -> Option<AnyElement> {
        let state = &self.state;
        if fit.dot || fit.shown.is_empty() {
            return None;
        }
        let selected = state.selected_id.as_deref()?;
        if !fit.shown.iter().any(|id| id == selected) {
            return None;
        }
        // `selected_bar_t` lives in visible-index space. A refolded strip paints
        // a subset of those marks, so the underline glides between the two
        // painted neighbours that bracket the animated index instead of
        // assuming the visible index is a painted position.
        let visible = state.visible();
        let mut painted: Vec<(f32, usize)> = fit
            .shown
            .iter()
            .enumerate()
            .filter_map(|(position, id)| {
                visible
                    .iter()
                    .position(|agent| &agent.id == id)
                    .map(|index| (index as f32, position))
            })
            .collect();
        if painted.is_empty() {
            return None;
        }
        painted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let first = painted[0].0;
        let last = painted[painted.len() - 1].0;
        let index = state.selected_bar_t.value(state.now_ms).clamp(first, last);
        let (mut from, mut to) = (painted[0], painted[0]);
        for pair in painted.windows(2) {
            if index >= pair[0].0 && index <= pair[1].0 {
                from = pair[0];
                to = pair[1];
                break;
            }
        }
        let span = to.0 - from.0;
        let t = if span > f32::EPSILON {
            (index - from.0) / span
        } else {
            0.0
        };

        // Each painted mark's open readout width, so the underline follows
        // both the readout that is opening and one still folding away.
        let extras: Vec<f32> = fit
            .shown
            .iter()
            .map(|id| {
                if !can_expand {
                    return 0.0;
                }
                let need = visible
                    .iter()
                    .find(|agent| agent.id == *id)
                    .map_or(TASKBAR_EXPAND_RESERVE, |agent| readout_reserve_for(agent));
                need * state.expand_of(id)
            })
            .collect();
        let from_x = mark_ring_center(from.1, &extras);
        let to_x = mark_ring_center(to.1, &extras);
        let x = from_x + (to_x - from_x) * t;
        Some(
            div()
                .absolute()
                .left(px(x - theme::SELECTION_BAR_W * 0.5))
                .bottom(px(2.0))
                .w(px(theme::SELECTION_BAR_W))
                .h(px(theme::SELECTION_BAR_H))
                .rounded_full()
                .bg(rgb(theme::SELECTION))
                .into_any_element(),
        )
    }

    /// The side-bar stack: one row per agent, folding into `+N` or a dot. The
    /// column is exactly the shared vertical bound, so paint and published
    /// region match and never intercept the whole free slot.
    pub(crate) fn vertical_strip(
        &self,
        width: f32,
        height: f32,
        slot_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::model::taskbar::StackStage;
        let state = &self.state;
        let visible = state.visible();
        let stack = super::vertical_fit(visible.len(), slot_h);
        let mut column = div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w(px(width))
            .h(px(height))
            .py(px(PILL_PAD_X - 1.0))
            .rounded(px(theme::RADIUS_PILL))
            .bg(alpha(theme::SURFACE, 0.96))
            .border_1()
            .border_color(alpha(theme::TEXT_PRIMARY, 0.1));
        match stack.stage {
            StackStage::Dot => {
                let color = match worst_band(state) {
                    Some(QuotaBand::Green) => theme::ACCENT,
                    Some(QuotaBand::Amber) => theme::WARN,
                    Some(QuotaBand::Red) => theme::DANGER,
                    None => theme::CARD_DARK_MUTED,
                };
                column = column.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(8.0)).rounded_full().bg(rgb(color))),
                );
            }
            _ => {
                for agent in visible.iter().take(stack.shown) {
                    let selected = state.selected_id.as_deref() == Some(agent.id.as_str());
                    column = column.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(px(crate::model::taskbar::TASKBAR_ROW_HEIGHT))
                            .flex_shrink_0()
                            .child(self.segment(agent, cx, selected, false)),
                    );
                }
                if stack.hidden > 0 {
                    column = column.child(
                        self.more_chip(
                            div()
                                .id("pill-more")
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(px(crate::model::taskbar::TASKBAR_MORE_HEIGHT))
                                .flex_shrink_0()
                                .rounded(px(theme::RADIUS_BADGE))
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(theme::TEXT_MUTED)),
                            cx,
                        )
                        .child(format!("+{}", stack.hidden)),
                    );
                }
            }
        }
        column.into_any_element()
    }

    /// One mark: ring, mark, its inline hover readout (horizontal strip only),
    /// and (in the vertical stack) its own selection underline.
    fn segment(
        &self,
        agent: &QuotaAgent,
        cx: &mut Context<Self>,
        own_bar: bool,
        can_expand: bool,
    ) -> AnyElement {
        let state = &self.state;
        let selected = state.selected_id.as_deref() == Some(agent.id.as_str());
        // The readout stays mounted on the capsule id while the close plays,
        // so a 126 ms collapse slides shut instead of vanishing on frame one.
        // The entering mark follows the hover tween; a mark just left keeps
        // folding on its own, so the two trade width instead of swapping it.
        let expand = state.expand_of(&agent.id);
        let press_id = format!("pill-segment-{}", agent.id);
        let pressed = state.pressed_id.as_deref() == Some(press_id.as_str());
        let shift = pressed && !state.reduced_motion;
        let arcs = state.swept_arcs(agent);
        let waiting = matches!(agent.state, QuotaState::Waiting);
        let failed = matches!(agent.state, QuotaState::Failed);
        let palette = if failed {
            RingPalette::failed()
        } else {
            RingPalette::light()
        };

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
            .child(ring_overlay(arcs, palette, 1.0, 1.0))
            .child(agent_mark(&agent.id, MARK, INK))
            .when(failed, |element| {
                // The dot carries the error; the track stays quiet stone.
                element.child(
                    div()
                        .absolute()
                        .left(px((RING - FAILED_DOT) * 0.5))
                        .bottom(px(-1.0))
                        .size(px(FAILED_DOT))
                        .rounded_full()
                        .bg(rgb(theme::DANGER)),
                )
            })
            .when(selected && own_bar, |element| {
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
        if can_expand && expand > 0.01 {
            body = body.child(self.readout(agent, expand));
        }

        body.id(gpui::SharedString::from(format!("pill-hover-{}", agent.id)))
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
                            pill.agent_clicked(&id, cx);
                        }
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

    /// The readout revealed by the hover capsule: a hairline divider, then
    /// one column per limit, a large remaining percentage over its window name.
    /// The mark beside it already names the agent, so the readout carries
    /// only the numbers.
    fn readout(&self, agent: &QuotaAgent, expand: f32) -> AnyElement {
        let summary = crate::model::quota::taskbar_inline_limits(agent);

        // The capsule opens first; the divider, then each column in turn,
        // drift in from the ring inside it. On close the same mapping runs
        // backwards, so the last column leaves first and the width shuts
        // last: text is never clipped mid-word by a closing edge.
        let divider_t = readout_stage(expand, READOUT_DIVIDER_START);
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            .gap(px(READOUT_COLUMN_GAP))
            .child(
                div()
                    .w(px(1.0))
                    .h(px(READOUT_DIVIDER_H))
                    .flex_shrink_0()
                    .mr(px(READOUT_DIVIDER_GAP - READOUT_COLUMN_GAP))
                    .bg(alpha(theme::TEXT_PRIMARY, 0.12 * divider_t)),
            );

        if summary.items.is_empty() {
            let color = if summary.state == QuotaState::Failed {
                theme::STRIP_RED
            } else {
                theme::TEXT_MUTED
            };
            let t = readout_stage(expand, readout_column_start(0));
            row = row.child(
                div()
                    .relative()
                    .left(px(-READOUT_DRIFT_PX * (1.0 - t)))
                    .opacity(t)
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(color))
                    .whitespace_nowrap()
                    .child(summary.text.unwrap_or_default()),
            );
        } else {
            for (index, limit) in summary.items.iter().enumerate() {
                let t = readout_stage(expand, readout_column_start(index));
                row = row.child(
                    div()
                        .relative()
                        .left(px(-READOUT_DRIFT_PX * (1.0 - t)))
                        .opacity(t)
                        .flex()
                        .flex_col()
                        .items_center()
                        .flex_shrink_0()
                        .child(
                            div()
                                .text_size(px(18.0))
                                .line_height(px(19.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(band_text(limit.used as f64)))
                                .whitespace_nowrap()
                                .child(format!("{}%", limit.left())),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .line_height(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(theme::TEXT_MUTED))
                                .whitespace_nowrap()
                                .child(limit.label),
                        ),
                );
            }
        }

        div()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            // The segment's own readout width. The painted readout and the
            // published capsule therefore agree on the hovered segment's
            // width to the pixel.
            .w(px(readout_reserve_for(agent) * expand))
            .flex_shrink_0()
            .overflow_hidden()
            // Left padding only kicks in once the box has opened, so the
            // collapsing capsule closes straight onto its ring.
            .when(expand > 0.01, |element| element.pl(px(8.0 * expand)))
            .child(row)
            .into_any_element()
    }
}

/// The divider arrives first, just as the capsule starts to open.
const READOUT_DIVIDER_START: f32 = 0.12;
/// The first column's arrival; each later column follows a beat behind.
const READOUT_FIRST_COLUMN_START: f32 = 0.2;
/// The beat between one column and the next.
const READOUT_COLUMN_STAGGER: f32 = 0.18;
/// Each element's own share of the opening.
const READOUT_LINE_SPAN: f32 = 0.55;
/// How far an element drifts in from the ring side.
const READOUT_DRIFT_PX: f32 = 6.0;
/// The hairline between the mark and the numbers.
const READOUT_DIVIDER_H: f32 = 24.0;
/// Space after the divider, before the first column.
const READOUT_DIVIDER_GAP: f32 = 12.0;
/// Space between two limit columns.
const READOUT_COLUMN_GAP: f32 = 14.0;

/// When column `index` starts to arrive. The reader returns at most two
/// columns, so the last one still lands before the capsule settles.
fn readout_column_start(index: usize) -> f32 {
    READOUT_FIRST_COLUMN_START + READOUT_COLUMN_STAGGER * index as f32
}

/// One readout line's 0..1 arrival for the capsule's `expand`. Smoothstep, so
/// a line eases in and settles instead of switching on at a threshold.
pub(crate) fn readout_stage(expand: f32, start: f32) -> f32 {
    let t = ((expand - start) / READOUT_LINE_SPAN).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Keep the marks at the leading edge while the trailing readout unfolds.
fn strip_frame(width: f32, height: f32, capsule: AnyElement) -> AnyElement {
    div()
        .w(px(width))
        .h(px(height))
        .flex()
        .items_center()
        .justify_start()
        .child(capsule)
        .into_any_element()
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

/// Center X of `mark`'s ring inside the horizontal strip row. `extras[i]` is
/// the open readout width beside painted mark `i`; every readout strictly
/// before `mark` shifts it right.
fn mark_ring_center(mark: usize, extras: &[f32]) -> f32 {
    let shift: f32 = extras.iter().take(mark).sum();
    mark as f32 * SEGMENT_W + shift + 5.0 + RING * 0.5
}

/// The width the capsule wants for `state` inside `slot_w`, exposed for tests.
pub fn desired_width(state: &PillState, slot_w: f32) -> f32 {
    super::pill_width(state, slot_w).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_readout_columns_arrive_in_turn_and_settle_before_the_capsule() {
        let divider = |e| readout_stage(e, READOUT_DIVIDER_START);
        let first = |e| readout_stage(e, readout_column_start(0));
        let second = |e| readout_stage(e, readout_column_start(1));
        // Nothing shows while the capsule has barely opened.
        assert_eq!(divider(0.1), 0.0);
        assert_eq!(first(0.1), 0.0);
        assert_eq!(second(0.1), 0.0);
        // Divider, then the first column, then the second, through the
        // whole opening.
        for step in 1..20 {
            let e = step as f32 / 20.0;
            assert!(
                divider(e) >= first(e),
                "first column led the divider at {e}"
            );
            assert!(
                first(e) >= second(e),
                "second column overtook the first at {e}"
            );
        }
        assert!(first(0.5) > second(0.5));
        // Every element is fully in before the capsule finishes opening, so
        // a settled readout is never still fading.
        assert_eq!(divider(0.95), 1.0);
        assert_eq!(first(0.95), 1.0);
        assert_eq!(second(0.95), 1.0);
        // Monotonic: the reverse run on close cannot flicker.
        let mut last = 0.0;
        for step in 0..=100 {
            let value = second(step as f32 / 100.0);
            assert!(value >= last);
            last = value;
        }
    }

    #[test]
    fn inline_hover_shifts_only_following_marks_selection_bar() {
        let open = |at: usize| {
            let mut extras = vec![0.0; 6];
            extras[at] = TASKBAR_EXPAND_RESERVE;
            extras
        };
        let base_0 = mark_ring_center(0, &[0.0; 6]);
        let base_3 = mark_ring_center(3, &[0.0; 6]);
        // Hovering Claude (0) keeps Claude's ring center put and shifts Antigravity (3) right.
        assert_eq!(mark_ring_center(0, &open(0)), base_0);
        assert_eq!(
            mark_ring_center(3, &open(0)),
            base_3 + TASKBAR_EXPAND_RESERVE
        );
        // Hovering Antigravity (3) leaves Claude (0) and Antigravity's own ring center put.
        assert_eq!(mark_ring_center(0, &open(3)), base_0);
        assert_eq!(mark_ring_center(3, &open(3)), base_3);
        // Mid-handoff from Claude (0) to ChatGPT (1): a later mark shifts by
        // both shares, which together never exceed one reserve.
        let mut handoff = vec![0.0; 6];
        handoff[0] = TASKBAR_EXPAND_RESERVE * 0.4;
        handoff[1] = TASKBAR_EXPAND_RESERVE * 0.6;
        assert!((mark_ring_center(3, &handoff) - (base_3 + TASKBAR_EXPAND_RESERVE)).abs() < 1e-3);
        assert!(
            (mark_ring_center(1, &handoff)
                - (mark_ring_center(1, &[0.0; 6]) + TASKBAR_EXPAND_RESERVE * 0.4))
                .abs()
                < 1e-3
        );
    }
}
