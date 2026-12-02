//! The upward `Agent quota` popover.
//!
//! Ported from `20253ea:bloom/src/quota/QuotaPanel.tsx` in its `menu` mode plus
//! `QuotaSpace.css` (`.qs`, `.qs-header`, `.qs-menu-rows`, `.qs-display`) and
//! `myfinder.css` (`.qs-menu-*`). One flat row per visible agent, a dark hero
//! card for the selected agent, the `Quota-Ready Watch` section, and a
//! two-button footer.
//!
//! No tabs: the reference's `Quotas | Music | Timer` navigation is not part of
//! the taskbar dropdown. The reference never passed `compact` to its panel, and
//! its `Minimize2` button closed the panel; this port does the same.

use gpui::{
    div, prelude::*, px, rgb, AnyElement, Context, IntoElement, MouseButton, MouseDownEvent,
    MouseUpEvent, Window,
};

use crate::model::quota::{
    agent_name, detail_rows, last_verified_label, whole_percent, QuotaAgent, QuotaBand, QuotaState,
    QuotaWatchStatus, ResetClockMode, ResetCreditStatus,
};
use crate::model::theme;
use crate::ui::marks::{agent_mark, icon, INK, INK_DARK};

use super::meter::meter;
use super::ring::ring_overlay;
use super::{alpha, TaskbarPill, PILL_TITLE};

/// One main row's fixed label column. Wide enough for `Command Code` and every
/// other roster name at 13 px, with room for the mark and its gap.
const LABEL_COL: f32 = 114.0;
/// The main row's right-aligned percent. 38 px holds `100%` and keeps a 10 px
/// gap before the reset column, so `29%` and `4 Dec 4:00 AM` never touch.
const PCT_W: f32 = 38.0;
/// One hero meter row's label column: every grouped window (`5h`, `Week`) and
/// every short ungrouped label shares the meter's line.
const HERO_LABEL_W: f32 = 82.0;
/// A hero row's right-aligned percent.
const HERO_PCT_W: f32 = 36.0;
const ROW_PAD_X: f32 = 8.0;
const ROW_RADIUS: f32 = 8.0;
const MARK: f32 = 18.0;
const ICON_BTN: f32 = 24.0;
/// The hero odometer's clip box: one 34 px digit line and its leading.
const ODOMETER_H: f32 = 40.0;

/// One group of the hero's breakdown: a muted model header over its short
/// window rows. `head` is `None` for a flat row that does not group.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MetricRowGroup {
    pub head: Option<String>,
    pub rows: Vec<crate::model::quota::QuotaMetricRow>,
}

/// Splits `Gemini Models / Week` into its model and its window.
fn split_group_label(label: &str) -> Option<(&str, &str)> {
    let (group, window) = label.split_once(" / ")?;
    let group = group.trim();
    let window = window.trim();
    (!group.is_empty() && !window.is_empty()).then_some((group, window))
}

/// Groups the hero's rows by their `group / window` label when at least two
/// rows carry one. Groups keep first-appearance order, each child keeps the
/// short window label, and a row without a group stays its own flat entry.
pub(crate) fn group_metric_rows(
    rows: &[crate::model::quota::QuotaMetricRow],
) -> Option<Vec<MetricRowGroup>> {
    let grouped = rows
        .iter()
        .filter(|row| split_group_label(&row.label).is_some())
        .count();
    if grouped < 2 {
        return None;
    }
    let mut groups: Vec<MetricRowGroup> = Vec::new();
    for row in rows {
        match split_group_label(&row.label) {
            Some((group, window)) => {
                let child = crate::model::quota::QuotaMetricRow {
                    label: window.to_string(),
                    ..row.clone()
                };
                match groups
                    .iter_mut()
                    .find(|entry| entry.head.as_deref() == Some(group))
                {
                    Some(entry) => entry.rows.push(child),
                    None => groups.push(MetricRowGroup {
                        head: Some(group.to_string()),
                        rows: vec![child],
                    }),
                }
            }
            None => groups.push(MetricRowGroup {
                head: None,
                rows: vec![row.clone()],
            }),
        }
    }
    Some(groups)
}

/// A meter row whose label does not fit the shared column stacks it on its own
/// line above the meter. Key/value rows are one line, so they never stack.
pub(crate) fn metric_row_stacks(row: &crate::model::quota::QuotaMetricRow) -> bool {
    row.used.is_some() && row.label.chars().count() > super::INLINE_LABEL_CHARS
}

impl TaskbarPill {
    pub(crate) fn popover(&self, cx: &mut Context<Self>) -> AnyElement {
        // The card is exactly as tall as its three computed bands. `size_full`
        // made the body absorb any disagreement between the painter and the
        // layout model by clipping content, which is what hid the watch label
        // and the footer under the hero card.
        div()
            .flex()
            .flex_col()
            .w_full()
            .h(px(super::popover_height(&self.state)))
            .rounded(px(theme::RADIUS_CARD))
            .bg(alpha(theme::SURFACE, 0.94))
            .border_1()
            .border_color(alpha(theme::TEXT_PRIMARY, 0.1))
            .overflow_hidden()
            .child(self.header(cx))
            .child(self.popover_body(cx))
            .child(self.footer(cx))
            .into_any_element()
    }

    /// `Agent quota` plus the four icon buttons. `minimize-2` closes the card,
    /// exactly like the reference's `onCompact={closeTaskbarPanel}`.
    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.state;
        let mut actions = div().flex().flex_row().items_center().gap(px(4.0));
        let pressed = |id: &str| self.is_pressed(id);
        let shift = |id: &str| pressed(id) && !state.reduced_motion;
        actions = actions.child(icon_button(
            "quota-settings",
            "wrench",
            false,
            pressed("quota-settings"),
            shift("quota-settings"),
            cx,
            |pill, window, cx| pill.open_settings(window, cx),
        ));
        actions = actions.child(icon_button(
            "quota-minimize",
            "minimize-2",
            false,
            pressed("quota-minimize"),
            shift("quota-minimize"),
            cx,
            |pill, _window, cx| pill.set_expanded(false, cx),
        ));
        actions = actions.child(icon_button(
            "quota-pin",
            "pin",
            state.pinned,
            pressed("quota-pin"),
            shift("quota-pin"),
            cx,
            |pill, window, cx| {
                let next = !pill.state.pinned;
                pill.set_pinned(next, window, cx);
            },
        ));
        actions = actions.child(icon_button(
            "quota-close",
            "x",
            false,
            pressed("quota-close"),
            shift("quota-close"),
            cx,
            |pill, _window, cx| pill.set_expanded(false, cx),
        ));

        div()
            .flex()
            .flex_row()
            .items_center()
            // Painted at the exact band `popover_height` budgets. The old
            // `HEADER_H - 6.0` plus `pb(6.0)` painted 36 px of content inside a
            // 42 px box, which size-full body layouts read as 36 px of header.
            .h(px(super::HEADER_H))
            .flex_shrink_0()
            .pl(px(24.0))
            .pr(px(10.0))
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .text_size(px(14.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child(PILL_TITLE),
            )
            .child(actions)
            .into_any_element()
    }

    fn popover_body(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .px(px(8.0))
            .overflow_hidden()
            .child(self.rows(cx))
            .child(self.hero(cx))
            .into_any_element()
    }

    /// The expanded list: one flat row per visible agent, over one shared
    /// highlight pill that glides between rows (`layoutId="qs-row-hover"`).
    fn rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let visible = self.state.visible();
        let mut list = div()
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(super::ROW_GAP))
            .py(px(super::LIST_PAD));
        if visible.is_empty() {
            return div()
                .py(px(16.0))
                .px(px(8.0))
                .text_size(px(12.0))
                .text_color(rgb(theme::TEXT_MUTED))
                .child("No agents enabled")
                .into_any_element();
        }
        let (glide_y, glide_alpha) = self.state.row_hover();
        if glide_alpha > 0.01 {
            list = list.child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(glide_y))
                    .w_full()
                    .h(px(super::ROW_H))
                    .rounded(px(ROW_RADIUS))
                    .bg(alpha(theme::TEXT_PRIMARY, theme::ROW_SELECTED_ALPHA))
                    .opacity(glide_alpha),
            );
        }
        for (index, agent) in visible.into_iter().enumerate() {
            list = list.child(self.row(agent, index, cx));
        }
        list.into_any_element()
    }

    fn row(&self, agent: &QuotaAgent, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.state.selected_id.as_deref() == Some(agent.id.as_str());
        let known = matches!(agent.state, QuotaState::Ok | QuotaState::Stale);
        let percent = known.then(|| agent.used_percent()).flatten();
        let rows = detail_rows(agent, self.state.now, self.state.clock_mode);
        let primary = rows
            .iter()
            .find(|row| {
                row.used
                    .map(|used| Some(used) == agent.used)
                    .unwrap_or(false)
            })
            .or_else(|| rows.iter().find(|row| row.reset.is_some()));
        let reset = primary
            .and_then(|row| row.reset.as_deref())
            .map(strip_reset_prefix)
            .unwrap_or_default();

        let press_id = format!("quota-row-{}", agent.id);
        let pressed = self.is_pressed(&press_id);
        let shift = pressed && !self.state.reduced_motion;

        let mut reading = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .flex_shrink_0();
        if let Some(percent) = percent {
            reading = reading
                .child(div().flex_shrink_0().child(meter(percent, false)))
                .child(
                    div()
                        .w(px(PCT_W))
                        .flex_shrink_0()
                        .text_right()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .child(format!("{}%", whole_percent(percent))),
                );
        } else {
            reading = reading.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(match agent.state {
                        QuotaState::Waiting => "Checking\u{2026}".to_string(),
                        _ => "Unavailable".to_string(),
                    }),
            );
        }

        let mut row = div()
            .id(gpui::SharedString::from(press_id.clone()))
            .relative()
            .top(px(if shift { 1.0 } else { 0.0 }))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .h(px(super::ROW_H))
            .flex_shrink_0()
            .px(px(ROW_PAD_X))
            .py(px(0.0))
            .rounded(px(ROW_RADIUS))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener({
                    let id = press_id.clone();
                    move |pill, _: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        pill.set_pressed(Some(id.clone()), cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener({
                    let agent_id = agent.id.clone();
                    move |pill, _: &MouseUpEvent, _window, cx| {
                        cx.stop_propagation();
                        pill.set_pressed(None, cx);
                        pill.select(&agent_id, cx);
                    }
                }),
            )
            .on_hover(cx.listener({
                let agent_id = agent.id.clone();
                let id = press_id.clone();
                move |pill, hovered: &bool, _window, cx| {
                    if *hovered {
                        pill.set_row_hovered(Some(agent_id.clone()), Some(index), cx);
                    } else {
                        pill.clear_row_hovered(&agent_id, cx);
                        if pill.is_pressed(&id) {
                            pill.set_pressed(None, cx);
                        }
                    }
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w(px(LABEL_COL))
                    .flex_shrink_0()
                    .child(agent_mark(&agent.id, MARK, INK))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(if selected {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::MEDIUM
                            })
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .whitespace_nowrap()
                            .child(agent_name(&agent.id).to_string()),
                    ),
            )
            .child(reading)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .ml(px(2.0))
                    .text_right()
                    .text_size(px(11.5))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .whitespace_nowrap()
                    .truncate()
                    .child(reset),
            );
        if pressed {
            row = row.bg(alpha(theme::TEXT_PRIMARY, 0.12));
        } else if selected {
            row = row
                .bg(alpha(theme::TEXT_PRIMARY, theme::ROW_SELECTED_ALPHA))
                .border_1()
                .border_color(alpha(theme::TEXT_PRIMARY, theme::ROW_SELECTED_EDGE_ALPHA));
        }
        row.into_any_element()
    }

    /// The dark hero card: ring, odometer, reset column, breakdown, watch.
    fn hero(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(agent) = self.state.inspected() else {
            return div().into_any_element();
        };
        let known = matches!(agent.state, QuotaState::Ok | QuotaState::Stale);
        let percent = known.then(|| agent.used_percent()).flatten();
        let rows = detail_rows(agent, self.state.now, self.state.clock_mode);
        let primary = rows
            .iter()
            .find(|row| {
                row.used
                    .map(|used| Some(used) == agent.used)
                    .unwrap_or(false)
                    && row.reset.is_some()
            })
            .or_else(|| rows.iter().find(|row| row.reset.is_some()));

        // The ring sweeps between agents: `hero_arcs` interpolates from the
        // previous agent's arcs, and the snapshot sweep still applies on top.
        let arcs = self.state.hero_arcs();
        let sweep = self.state.fill_t.value(self.state.now_ms);
        let ring_block = div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size(px(38.0))
            .flex_shrink_0()
            .child(ring_overlay(arcs, super::RingPalette::dark(), sweep, 1.0))
            .child(agent_mark(&agent.id, 38.0 - 18.0, INK_DARK));

        let mut reading = div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .flex_1()
            .min_w(px(0.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(2.0))
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::CARD_DARK_INK_STRONG))
                    .whitespace_nowrap()
                    .child(agent_name(&agent.id).to_string())
                    .when_some(agent.plan.clone(), |element, plan| {
                        element.child(
                            div()
                                .font_weight(gpui::FontWeight::NORMAL)
                                .text_color(rgb(theme::CARD_DARK_MUTED))
                                .child(format!(" \u{00b7} {plan}")),
                        )
                    }),
            );

        reading = match percent {
            Some(percent) => {
                let color = band_dark(percent);
                let target = whole_percent(percent);
                let rolling = self.state.counter_t.active(self.state.now_ms);
                let progress = self.state.counter_t.progress(self.state.now_ms);
                let line = |value: u32, top: f32| {
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(top))
                        .h(px(ODOMETER_H))
                        .flex()
                        .items_center()
                        .text_size(px(34.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(rgb(color))
                        .child(value.to_string())
                };
                let mut wheel = div()
                    .relative()
                    .h(px(ODOMETER_H))
                    .w(px(62.0))
                    .flex_shrink_0()
                    .overflow_hidden();
                if rolling {
                    // The previous digit scrolls up and out while the new one
                    // rises into the clip box: one vertical odometer wheel.
                    wheel = wheel
                        .child(line(self.state.counter_from, -progress * ODOMETER_H))
                        .child(line(target, (1.0 - progress) * ODOMETER_H));
                } else {
                    wheel = wheel.child(line(target, 0.0));
                }
                reading.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .child(wheel)
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(theme::CARD_DARK_MUTED))
                                .child("% used"),
                        ),
                )
            }
            None => reading.child(
                div()
                    .text_size(px(20.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::CARD_DARK_MUTED))
                    .child(if agent.state == QuotaState::Waiting {
                        "Checking\u{2026}".to_string()
                    } else {
                        "Unavailable".to_string()
                    }),
            ),
        };

        let reset_block = primary.map(|row| {
            let (caption, value) = split_reset(row.reset.as_deref().unwrap_or_default());
            let mut column = div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(2.0))
                .flex_shrink_0()
                .text_right()
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(theme::CARD_DARK_CAPTION))
                        .child(caption),
                )
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::CARD_DARK_INK_STRONG))
                        .child(value),
                );
            if let Some(clock) = row.reset_clock.clone() {
                column = column.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme::CARD_DARK_CAPTION))
                        .child(clock),
                );
            }
            column
        });

        let mut head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .h(px(super::HERO_HEAD_H))
            .flex_shrink_0()
            .child(ring_block)
            .child(reading);
        if let Some(reset) = reset_block {
            head = head.child(reset);
        }

        let mut card = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .mt(px(super::HERO_MARGIN))
            .px(px(16.0))
            .py(px(super::HERO_PAD_Y))
            .rounded(px(theme::RADIUS_CARD))
            .bg(rgb(theme::CARD_DARK))
            .border_1()
            .border_color(alpha(0xffffff, theme::CARD_DARK_EDGE_ALPHA))
            // A wrapped reason is the one thing the card paints outside its own
            // budget. The clip is the guard, not the layout: the height model
            // counts the same wrapped lines, so nothing is cut in practice.
            .overflow_hidden()
            .child(head);

        if !rows.is_empty() {
            let groups = group_metric_rows(&rows);
            let mut breakdown = div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(if groups.is_some() {
                    super::GROUP_GAP
                } else {
                    super::METRIC_GAP
                }))
                .mt(px(super::HERO_ROWS_MT))
                .pt(px(super::HERO_ROWS_PT))
                .border_t_1()
                .border_color(alpha(0xffffff, theme::CARD_DARK_DIVIDER_ALPHA));
            let mut flat_index = 0;
            match groups {
                Some(groups) => {
                    for group in &groups {
                        let headed = group.head.is_some();
                        let mut block = div().flex().flex_col().flex_shrink_0();
                        if headed {
                            block = block.gap(px(super::METRIC_GAP));
                            if let Some(head) = group.head.as_deref() {
                                block = block.child(
                                    div()
                                        .h(px(super::GROUP_HEAD_H))
                                        .flex_shrink_0()
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme::CARD_DARK_CAPTION))
                                        .whitespace_nowrap()
                                        .child(head.to_string()),
                                );
                            }
                        }
                        for row in &group.rows {
                            block = block.child(self.metric_row(row, headed, flat_index));
                            flat_index += 1;
                        }
                        breakdown = breakdown.child(block);
                    }
                }
                None => {
                    for (index, row) in rows.iter().enumerate() {
                        breakdown = breakdown.child(self.metric_row(row, false, index));
                    }
                }
            }
            card = card.child(breakdown);
        }

        if agent.state.is_degraded() {
            if let Some(reason) = agent.err.clone() {
                card = card.child(
                    div()
                        .mt(px(10.0))
                        .pt(px(8.0))
                        .border_t_1()
                        .border_color(alpha(0xffffff, theme::CARD_DARK_DIVIDER_ALPHA))
                        .w_full()
                        .min_w(px(0.0))
                        .line_height(px(15.0))
                        .text_size(px(11.5))
                        .text_color(rgb(theme::DARK_ERROR))
                        .child(reason),
                );
            }
            if let Some(stale) = last_verified_label(agent.last_good_instant(), self.state.now) {
                card = card.child(
                    div()
                        .mt(px(4.0))
                        .text_size(px(11.0))
                        .text_color(rgb(theme::DARK_AMBER))
                        .child(stale),
                );
            }
        }

        if let Some(banked) = banked_resets_label(agent) {
            card = card.child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .mt(px(super::BANKED_MT))
                    .text_size(px(11.0))
                    .text_color(rgb(theme::CARD_DARK_CAPTION))
                    .child(div().flex_shrink_0().mt(px(2.0)).child(icon(
                        "layers",
                        11.0,
                        theme::CARD_DARK_CAPTION,
                    )))
                    // A long reason has to wrap inside the dark card instead of
                    // running past its right edge. `min_w(0)` is what lets a
                    // flex child shrink below its text's intrinsic width.
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .line_height(px(15.0))
                            .child(banked),
                    ),
            );
        }

        if self.state.watch_enabled {
            card = card.child(self.watch_section(agent, cx));
        }

        card.into_any_element()
    }

    /// One breakdown line. A meter row shares its line with the meter unless
    /// its label is too long; a key/value row is a full-width two-column line.
    fn metric_row(
        &self,
        row: &crate::model::quota::QuotaMetricRow,
        grouped: bool,
        index: usize,
    ) -> AnyElement {
        let indent = if grouped { 10.0 } else { 0.0 };
        let Some(target) = row.used else {
            // No meter: label left, value right, optional reset after it. This
            // is Open Design's `5h credits remaining` and Codex's `Banked
            // resets`, not a reading to grade.
            let mut value = div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_size(px(11.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(theme::CARD_DARK_INK_STRONG))
                .child(row.value.clone());
            if let Some(reset) = row.reset.clone() {
                value = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .flex_shrink_0()
                    .child(value)
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_size(px(11.0))
                            .text_color(rgb(theme::CARD_DARK_CAPTION))
                            .child(reset),
                    );
            }
            return div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .h(px(super::METRIC_H))
                .flex_shrink_0()
                .pl(px(indent))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .whitespace_nowrap()
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(theme::CARD_DARK_INK_BODY))
                        .child(row.label.clone()),
                )
                .child(value)
                .into_any_element();
        };

        // The LED meter and its percentage sweep from the previous agent's
        // reading, so a switch interpolates the painted rows.
        let used = self.state.hero_row_percent(index, target);
        let meter_line = {
            let mut line = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .h(px(super::METRIC_H))
                .flex_shrink_0()
                .child(div().flex_shrink_0().child(meter(used, true)))
                .child(
                    div()
                        .w(px(HERO_PCT_W))
                        .flex_shrink_0()
                        .text_right()
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::CARD_DARK_INK_STRONG))
                        .child(format!("{}%", whole_percent(used))),
                );
            if let Some(reset) = row.reset.clone() {
                line = line.child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_right()
                        // 10.5 pt keeps a full `resets 8 Dec 6:05 AM` inside
                        // the grouped row's reset column with no clipped glyph.
                        .text_size(px(10.5))
                        .text_color(rgb(theme::CARD_DARK_CAPTION))
                        .truncate()
                        .whitespace_nowrap()
                        .child(reset),
                );
            }
            line
        };

        if metric_row_stacks(row) {
            return div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .flex_shrink_0()
                .pl(px(indent))
                .child(
                    div()
                        .h(px(super::STACKED_LABEL_H))
                        .flex_shrink_0()
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(theme::CARD_DARK_INK_BODY))
                        .whitespace_nowrap()
                        .child(row.label.clone()),
                )
                .child(meter_line)
                .into_any_element();
        }

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .h(px(super::METRIC_H))
            .flex_shrink_0()
            .pl(px(indent))
            .child(
                div()
                    .w(px(HERO_LABEL_W))
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(theme::CARD_DARK_INK_BODY))
                    .whitespace_nowrap()
                    .child(row.label.clone()),
            )
            .child(meter_line)
            .into_any_element()
    }

    /// `Quota-Ready Watch`: collapsed row, or the focus stage with its arm
    /// button. Ported from `QuotaWatchSection.tsx`.
    fn watch_section(&self, agent: &QuotaAgent, cx: &mut Context<Self>) -> AnyElement {
        let status = self.state.watch_status(&agent.id);
        let (slide, fade) = self.state.watch_stage_paint();
        if !self.state.watch_stage_visible() {
            let row_alpha = if self.state.watch_stage_dir < 0.0 {
                self.state.watch_stage().0
            } else {
                1.0
            };
            let icon_name = if status == QuotaWatchStatus::Ready {
                "check"
            } else {
                "bell"
            };
            return div()
                .mt(px(super::WATCH_MARGIN))
                .flex_shrink_0()
                .opacity(row_alpha)
                .child(
                    div()
                        .id("quota-watch-row")
                        .relative()
                        .top(px(
                            if self.is_pressed("quota-watch-row") && !self.state.reduced_motion {
                                1.0
                            } else {
                                0.0
                            },
                        ))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .h(px(super::WATCH_ROW_H))
                        .flex_shrink_0()
                        .px(px(8.0))
                        .rounded(px(theme::RADIUS_BADGE))
                        .cursor_pointer()
                        .text_color(rgb(theme::CARD_DARK_INK_STRONG))
                        .when(self.is_pressed("quota-watch-row"), |element| {
                            element.bg(alpha(0xffffff, 0.14))
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|pill, _: &MouseDownEvent, _window, cx| {
                                cx.stop_propagation();
                                pill.set_pressed(Some("quota-watch-row".to_string()), cx);
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|pill, _: &MouseUpEvent, _window, cx| {
                                cx.stop_propagation();
                                pill.set_pressed(None, cx);
                                pill.toggle_watch_stage(cx);
                            }),
                        )
                        .on_hover(cx.listener(|pill, hovered: &bool, _window, cx| {
                            if !*hovered && pill.is_pressed("quota-watch-row") {
                                pill.set_pressed(None, cx);
                            }
                        }))
                        .child(div().flex_shrink_0().child(icon(
                            icon_name,
                            13.0,
                            theme::CARD_DARK_INK_STRONG,
                        )))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .h(px(15.0))
                                        .flex_shrink_0()
                                        .line_height(px(15.0))
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child("Quota-Ready Watch"),
                                )
                                .child(
                                    div()
                                        .h(px(12.0))
                                        .flex_shrink_0()
                                        .line_height(px(12.0))
                                        .text_size(px(10.5))
                                        .text_color(rgb(theme::CARD_DARK_MUTED))
                                        .child(status.label()),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(rgb(theme::CARD_DARK_MUTED))
                                .child(icon("chevron-right", 13.0, theme::CARD_DARK_MUTED)),
                        ),
                )
                .into_any_element();
        }

        let window_summary = if !agent.buckets.is_empty() {
            agent
                .buckets
                .iter()
                .map(|window| format!("{}: {}%", window.label, whole_percent(window.used)))
                .collect::<Vec<_>>()
                .join(" \u{00b7} ")
        } else {
            match agent.used_percent() {
                Some(used) => format!("Used: {}%", whole_percent(used)),
                None => "No active usage percentage yet".to_string(),
            }
        };
        let button_label = match status {
            QuotaWatchStatus::Ready => "Ready (Disarmed) \u{00b7} Re-arm",
            QuotaWatchStatus::Armed => "Disarm Watch",
            QuotaWatchStatus::Idle => "Arm Watch",
        };
        let back_pressed = self.is_pressed("quota-watch-back");
        let arm_pressed = self.is_pressed("quota-watch-arm");
        let shift = |pressed: bool| {
            if pressed && !self.state.reduced_motion {
                1.0
            } else {
                0.0
            }
        };

        div()
            .relative()
            .top(px(slide))
            .opacity(fade)
            .mt(px(super::WATCH_MARGIN))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(px(20.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("quota-watch-back")
                            .relative()
                            .top(px(shift(back_pressed)))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .px(px(6.0))
                            .py(px(3.0))
                            .rounded(px(theme::RADIUS_ICON_BTN))
                            .cursor_pointer()
                            .text_size(px(11.0))
                            .text_color(rgb(theme::CARD_DARK_INK_STRONG))
                            .when(back_pressed, |element| {
                                element.bg(alpha(0xffffff, 0.14))
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|pill, _: &MouseDownEvent, _window, cx| {
                                    cx.stop_propagation();
                                    pill.set_pressed(Some("quota-watch-back".to_string()), cx);
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|pill, _: &MouseUpEvent, _window, cx| {
                                    cx.stop_propagation();
                                    pill.set_pressed(None, cx);
                                    pill.toggle_watch_stage(cx);
                                }),
                            )
                            .on_hover(cx.listener(|pill, hovered: &bool, _window, cx| {
                                if !*hovered && pill.is_pressed("quota-watch-back") {
                                    pill.set_pressed(None, cx);
                                }
                            }))
                            .child(icon("arrow-left", 12.0, theme::CARD_DARK_INK_STRONG))
                            .child("Back"),
                    )
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(alpha(0xffffff, 0.08))
                            .text_size(px(10.5))
                            .text_color(rgb(theme::CARD_DARK_MUTED))
                            .child(status.label()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .py(px(7.0))
                    .rounded(px(theme::RADIUS_BADGE))
                    .bg(alpha(0xffffff, 0.06))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(9.0))
                            .h(px(26.0))
                            .flex_shrink_0()
                            .child(agent_mark(&agent.id, 20.0, INK_DARK))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .h(px(13.0))
                                            .flex_shrink_0()
                                            .line_height(px(13.0))
                                            .text_size(px(11.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::CARD_DARK_INK_STRONG))
                                            .whitespace_nowrap()
                                            .child(format!("{} Ready Watch", agent_name(&agent.id))),
                                    )
                                    .child(
                                        div()
                                            .h(px(12.0))
                                            .flex_shrink_0()
                                            .line_height(px(12.0))
                                            .text_size(px(10.0))
                                            .text_color(rgb(theme::CARD_DARK_MUTED))
                                            .whitespace_nowrap()
                                            .child(
                                                "Alerts once & disarms when all restricting windows < 100%",
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .h(px(12.0))
                            .flex_shrink_0()
                            .line_height(px(12.0))
                            .text_size(px(10.5))
                            .text_color(rgb(theme::CARD_DARK_MUTED))
                            .whitespace_nowrap()
                            .child(window_summary),
                    ),
            )
            .child(
                div()
                    .id("quota-watch-arm")
                    .relative()
                    .top(px(shift(arm_pressed)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .w_full()
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(alpha(0xffffff, 0.14))
                    .bg(alpha(0xffffff, 0.08))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(theme::CARD_DARK_INK_STRONG))
                    .when(arm_pressed, |element| {
                        element.bg(alpha(0xffffff, 0.2))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|pill, _: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            pill.set_pressed(Some("quota-watch-arm".to_string()), cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener({
                            let id = agent.id.clone();
                            move |pill, _: &MouseUpEvent, _window, cx| {
                                cx.stop_propagation();
                                pill.set_pressed(None, cx);
                                let status = pill.state.watch_status(&id);
                                if status == QuotaWatchStatus::Armed {
                                    pill.disarm_watch(&id, cx);
                                } else {
                                    pill.arm_watch(&id, cx);
                                }
                            }
                        }),
                    )
                    .on_hover(cx.listener(|pill, hovered: &bool, _window, cx| {
                        if !*hovered && pill.is_pressed("quota-watch-arm") {
                            pill.set_pressed(None, cx);
                        }
                    }))
                    .when(status == QuotaWatchStatus::Ready, |element| {
                        element.child(icon("check", 13.0, theme::CARD_DARK_INK_STRONG))
                    })
                    .child(button_label),
            )
            .into_any_element()
    }

    /// Countdown on the left, `Just checked` plus the spinning refresh on the
    /// right. There is no global failure count.
    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let clock_label = match self.state.clock_mode {
            ResetClockMode::Countdown => "Countdown",
            ResetClockMode::Clock => "Actual time",
        };
        let busy = self.state.any_busy();
        let refreshing = self.state.refreshing();
        let checked = if busy || refreshing {
            "Checking\u{2026}".to_string()
        } else {
            crate::model::quota::QUOTA_FOOTER.to_string()
        };
        // The spin runs for the whole check, not only the 1.2 s mark, so the
        // footer keeps turning while any reader is still in flight.
        let spin = if refreshing || busy {
            (self.state.now_ms as f32 % 900.0) / 900.0
        } else {
            0.0
        };
        let refresh_pressed = self.is_pressed("quota-footer-refresh");
        let clock_pressed = self.is_pressed("quota-footer-clock");
        let shift = |pressed: bool| {
            if pressed && !self.state.reduced_motion {
                1.0
            } else {
                0.0
            }
        };

        let mut refresh = div()
            .id("quota-footer-refresh")
            .relative()
            .top(px(shift(refresh_pressed)))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .h(px(24.0))
            .px(px(6.0))
            .rounded(px(theme::RADIUS_ICON_BTN))
            .cursor_pointer()
            .text_size(px(10.5))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(theme::TEXT_MUTED))
            .when(refresh_pressed, |element| {
                element.bg(alpha(theme::TEXT_PRIMARY, 0.1))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|pill, _: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    pill.set_pressed(Some("quota-footer-refresh".to_string()), cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|pill, _: &MouseUpEvent, window, cx| {
                    cx.stop_propagation();
                    pill.set_pressed(None, cx);
                    pill.state.refresh_started_ms = Some(pill.state.now_ms);
                    if let Some(hook) = pill.hooks.on_refresh.clone() {
                        hook(window, cx);
                    }
                    cx.notify();
                }),
            )
            .on_hover(cx.listener(|pill, hovered: &bool, _window, cx| {
                if !*hovered && pill.is_pressed("quota-footer-refresh") {
                    pill.set_pressed(None, cx);
                }
            }));
        refresh = refresh.child(
            gpui::svg()
                .path(gpui::SharedString::from("icons/refresh-cw.svg"))
                .size(px(11.0))
                .flex_shrink_0()
                .text_color(rgb(theme::TEXT_MUTED))
                .with_transformation(gpui::Transformation::rotate(gpui::radians(
                    spin * std::f32::consts::TAU,
                ))),
        );
        refresh = refresh.child(checked);

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .flex_shrink_0()
            .mx(px(16.0))
            .px(px(8.0))
            .mt(px(super::FOOTER_MARGIN))
            .pt(px(super::FOOTER_PAD_TOP))
            .pb(px(super::FOOTER_PAD_BOTTOM))
            .h(px(super::FOOTER_DIVIDER
                + super::FOOTER_PAD_TOP
                + super::FOOTER_H
                + super::FOOTER_PAD_BOTTOM))
            .border_t_1()
            .border_color(alpha(theme::TEXT_PRIMARY, 0.1))
            .child(
                div()
                    .id("quota-footer-clock")
                    .relative()
                    .top(px(shift(clock_pressed)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(24.0))
                    .px(px(6.0))
                    .rounded(px(theme::RADIUS_ICON_BTN))
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(theme::TEXT_MUTED))
                    .when(clock_pressed, |element| {
                        element.bg(alpha(theme::TEXT_PRIMARY, 0.1))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|pill, _: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            pill.set_pressed(Some("quota-footer-clock".to_string()), cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|pill, _: &MouseUpEvent, _window, cx| {
                            cx.stop_propagation();
                            pill.set_pressed(None, cx);
                            pill.toggle_clock(cx);
                        }),
                    )
                    .on_hover(cx.listener(|pill, hovered: &bool, _window, cx| {
                        if !*hovered && pill.is_pressed("quota-footer-clock") {
                            pill.set_pressed(None, cx);
                        }
                    }))
                    .child(icon("clock", 11.0, theme::TEXT_MUTED))
                    .child(clock_label),
            )
            .child(div().flex_1())
            .child(refresh)
            .into_any_element()
    }
}

/// One 24x24 icon button with the reference's 5 px radius.
fn icon_button(
    id: &'static str,
    icon_name: &'static str,
    active: bool,
    pressed: bool,
    shift: bool,
    cx: &mut Context<TaskbarPill>,
    action: impl Fn(&mut TaskbarPill, &mut Window, &mut Context<TaskbarPill>) + 'static,
) -> AnyElement {
    let mut button = div()
        .id(id)
        .relative()
        .top(px(if shift { 1.0 } else { 0.0 }))
        .flex()
        .items_center()
        .justify_center()
        .size(px(ICON_BTN))
        .rounded(px(theme::RADIUS_ICON_BTN))
        .cursor_pointer()
        .text_color(rgb(if active {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_MUTED
        }));
    if active {
        button = button.bg(alpha(theme::TEXT_PRIMARY, 0.1));
    }
    button
        .when(pressed, |element| {
            element.bg(alpha(theme::TEXT_PRIMARY, 0.14))
        })
        .hover(|style| style.bg(alpha(theme::TEXT_PRIMARY, 0.1)))
        .child(icon(
            icon_name,
            12.0,
            if active {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_MUTED
            },
        ))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |pill, _: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                pill.set_pressed(Some(id.to_string()), cx);
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |pill, _: &MouseUpEvent, window, cx| {
                cx.stop_propagation();
                pill.set_pressed(None, cx);
                action(pill, window, cx);
            }),
        )
        .on_hover(cx.listener(move |pill, hovered: &bool, _window, cx| {
            if !*hovered && pill.is_pressed(id) {
                pill.set_pressed(None, cx);
            }
        }))
        .into_any_element()
}

/// `Banked resets: 2 session`, or the reason they cannot be shown. Ported from
/// the reference's `qh-grants` group, whose count is the only thing it shows
/// when the grants are verified.
///
/// Public inside the crate because `hero_height` has to measure the same string
/// the card paints: a wrapped reason changes the hero's height, and the popover
/// height is the sum of the blocks the card actually draws.
pub(crate) fn banked_resets_label(agent: &QuotaAgent) -> Option<String> {
    let credits = agent.reset_credits.as_ref()?;
    match credits.status {
        ResetCreditStatus::Available => {
            // A reader that already published its own `Banked resets` detail
            // row (Codex) paints the count once, not twice.
            if agent
                .details
                .iter()
                .any(|detail| detail.label.eq_ignore_ascii_case("Banked resets"))
            {
                return None;
            }
            let total: u32 = credits.grants.iter().map(|grant| grant.count).sum();
            if total == 0 {
                return None;
            }
            let kinds = credits
                .grants
                .iter()
                .filter(|grant| grant.count > 0)
                .map(|grant| format!("{} {}", grant.count, reset_kind_label(grant.kind)))
                .collect::<Vec<_>>()
                .join(", ");
            Some(format!("Banked resets: {kinds}"))
        }
        ResetCreditStatus::Stale => Some(
            credits
                .reason
                .clone()
                .map(|reason| format!("Banked resets unverified \u{2014} {reason}"))
                .unwrap_or_else(|| "Banked resets unverified".to_string()),
        ),
        ResetCreditStatus::Unsupported => Some("Banked resets not reported".to_string()),
        ResetCreditStatus::Unavailable => Some(
            credits
                .reason
                .clone()
                .map(|reason| format!("Banked resets unavailable \u{2014} {reason}"))
                .unwrap_or_else(|| "Banked resets unavailable".to_string()),
        ),
    }
}

fn reset_kind_label(kind: crate::model::quota::ResetCreditKind) -> &'static str {
    use crate::model::quota::ResetCreditKind;
    match kind {
        ResetCreditKind::Session => "session",
        ResetCreditKind::Weekly => "weekly",
        ResetCreditKind::Fable => "Fable",
        ResetCreditKind::Full => "full",
        ResetCreditKind::Unknown => "unknown",
    }
}

/// `resets in 1h 39m` -> `1h 39m`; `resets 5:44 AM` -> `5:44 AM`.
fn strip_reset_prefix(text: &str) -> String {
    text.strip_prefix("resets in ")
        .or_else(|| text.strip_prefix("resets "))
        .unwrap_or(text)
        .to_string()
}

/// `splitReset`: the caption over the value in the hero card.
fn split_reset(reset: &str) -> (String, String) {
    if let Some(value) = reset.strip_prefix("resets in ") {
        return ("Resets in".to_string(), value.to_string());
    }
    (
        "Resets".to_string(),
        reset.strip_prefix("resets ").unwrap_or(reset).to_string(),
    )
}

fn band_dark(used: f64) -> u32 {
    match crate::model::quota::band_for(used) {
        QuotaBand::Green => theme::DARK_GREEN,
        QuotaBand::Amber => theme::DARK_AMBER,
        QuotaBand::Red => theme::DARK_RED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::quota::{QuotaDetail, QuotaMetricRow, ResetCreditGrant, ResetCreditKind};

    fn row(label: &str, used: Option<f64>) -> QuotaMetricRow {
        QuotaMetricRow {
            label: label.to_string(),
            used,
            value: used
                .map(|used| format!("{}%", whole_percent(used)))
                .unwrap_or_else(|| "40447".to_string()),
            reset: None,
            reset_clock: None,
        }
    }

    #[test]
    fn the_reset_prefix_is_stripped_for_the_row_column() {
        assert_eq!(strip_reset_prefix("resets in 1h 39m"), "1h 39m");
        assert_eq!(strip_reset_prefix("resets 5:44 am"), "5:44 am");
        assert_eq!(strip_reset_prefix("2d 7h"), "2d 7h");
    }

    #[test]
    fn the_hero_caption_splits_each_reset_sentence() {
        assert_eq!(
            split_reset("resets in 2d 7h"),
            ("Resets in".to_string(), "2d 7h".to_string())
        );
        assert_eq!(
            split_reset("resets 2 Dec 5:44 AM"),
            ("Resets".to_string(), "2 Dec 5:44 AM".to_string())
        );
        assert_eq!(
            split_reset("resets now"),
            ("Resets".to_string(), "now".to_string())
        );
    }

    #[test]
    fn the_dark_bands_are_the_reference_led_colours() {
        assert_eq!(band_dark(10.0), 0x32d74b);
        assert_eq!(band_dark(75.0), 0xffd60a);
        assert_eq!(band_dark(95.0), 0xff453a);
    }

    #[test]
    fn grouped_labels_split_into_model_headers_and_short_windows() {
        let rows = vec![
            row("Gemini Models / Week", Some(57.0)),
            row("Gemini Models / 5h", Some(44.0)),
            row("Claude and GPT models / Week", Some(50.0)),
            row("Claude and GPT models / 5h", Some(0.0)),
        ];
        let groups = group_metric_rows(&rows).expect("antigravity groups");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].head.as_deref(), Some("Gemini Models"));
        assert_eq!(
            groups[0]
                .rows
                .iter()
                .map(|row| row.label.as_str())
                .collect::<Vec<_>>(),
            vec!["Week", "5h"]
        );
        assert_eq!(groups[1].head.as_deref(), Some("Claude and GPT models"));
        // A single split row is not a group: it keeps its full label and the
        // painter's stacked-label path.
        let single = vec![row("Gemini Models / Week", Some(57.0))];
        assert!(group_metric_rows(&single).is_none());
        // A flat set never groups.
        assert!(group_metric_rows(&[row("Week", Some(2.0))]).is_none());
    }

    #[test]
    fn a_flat_row_inside_a_grouped_set_stays_its_own_entry() {
        let rows = vec![
            row("Gemini Models / Week", Some(57.0)),
            row("Banked resets", None),
            row("Gemini Models / 5h", Some(44.0)),
        ];
        let groups = group_metric_rows(&rows).expect("two split rows group");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].head.as_deref(), Some("Gemini Models"));
        assert_eq!(groups[0].rows.len(), 2);
        assert!(groups[1].head.is_none());
        assert_eq!(groups[1].rows[0].label, "Banked resets");
    }

    #[test]
    fn only_long_ungrouped_meter_labels_stack() {
        assert!(metric_row_stacks(&row("5h credits remaining", Some(19.0))));
        assert!(!metric_row_stacks(&row("Week", Some(2.0))));
        assert!(!metric_row_stacks(&row("5h", Some(19.0))));
        // A key/value row is one line even with a long label.
        assert!(!metric_row_stacks(&row("Premium credits remaining", None)));
    }

    fn codex_with_banked_detail() -> QuotaAgent {
        let mut agent = QuotaAgent::waiting("codex");
        agent.state = QuotaState::Ok;
        agent.details = vec![QuotaDetail {
            label: "Banked resets".to_string(),
            value: "2 available".to_string(),
            ..Default::default()
        }];
        agent.reset_credits = Some(crate::model::quota::ResetCredits {
            status: ResetCreditStatus::Available,
            grants: vec![ResetCreditGrant {
                kind: ResetCreditKind::Unknown,
                count: 2,
                expires_at: None,
            }],
            ..Default::default()
        });
        agent
    }

    #[test]
    fn codex_banked_resets_paint_once_and_claude_keeps_its_reason() {
        // Codex already publishes its own detail row: no second line.
        assert_eq!(banked_resets_label(&codex_with_banked_detail()), None);
        // A verified count without a detail row still paints.
        let mut plain = codex_with_banked_detail();
        plain.details.clear();
        assert_eq!(
            banked_resets_label(&plain).as_deref(),
            Some("Banked resets: 2 unknown")
        );
        // Claude's unavailable reason survives: the rule only dedupes the
        // Available count a reader already printed.
        let mut claude = QuotaAgent::waiting("claude");
        claude.details = vec![QuotaDetail {
            label: "Banked resets".to_string(),
            value: "unavailable".to_string(),
            ..Default::default()
        }];
        claude.reset_credits = Some(crate::model::quota::ResetCredits {
            status: ResetCreditStatus::Unavailable,
            reason: Some("Banked resets have not been verified for this sign-in.".to_string()),
            ..Default::default()
        });
        let label = banked_resets_label(&claude).expect("claude reason");
        assert!(label.contains("unavailable"), "{label}");
        assert!(label.contains("have not been verified"), "{label}");
    }

    #[test]
    fn the_card_is_wide_enough_for_the_main_row_columns() {
        // Card 412 minus its 2 px border and the body's 8 px padding each side;
        // the row's own 10 px padding each side. A main row's fixed columns and
        // gaps leave a positive reset column, so nothing touches.
        let inner = crate::ui::taskbar::POPOVER_W - 2.0 - 16.0 - ROW_PAD_X * 2.0;
        let fixed = LABEL_COL + 8.0 + 108.0 + 8.0 + PCT_W + 10.0;
        assert!(
            inner - fixed >= 80.0,
            "reset column gets {} px",
            inner - fixed
        );
        // The hero's shared line still leaves room for a full reset sentence.
        let hero_inner = crate::ui::taskbar::POPOVER_W - 2.0 - 32.0;
        let hero_fixed = HERO_LABEL_W + 8.0 + 108.0 + 8.0 + HERO_PCT_W + 8.0;
        assert!(hero_inner - hero_fixed >= 110.0);
    }
}
