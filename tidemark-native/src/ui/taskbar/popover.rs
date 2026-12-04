//! The upward `Agent quota` popover.
//!
//! Ported from `20253ea:tidemark/src/quota/QuotaPanel.tsx` in its `menu` mode plus
//! `QuotaSpace.css` (`.qs`, `.qs-header`, `.qs-menu-rows`, `.qs-display`) and
//! `myfinder.css` (`.qs-menu-*`). One flat row per visible agent, a dark hero
//! card for the selected agent, the `Quota-Ready Watch` section, and a
//! two-button footer.
//!

use gpui::{
    div, prelude::*, px, rgb, AnyElement, AnyView, App, Context, IntoElement, MouseButton,
    MouseDownEvent, MouseUpEvent, Window,
};

use crate::model::quota::{
    agent_name, detail_rows, last_verified_label, left_percent, pace_line, popover_footer_label,
    primary_row_for, reading_age_label, row_subline, PaceTone, QuotaAgent, QuotaInstant,
    QuotaState, QuotaWatchStatus, ResetClockMode, ResetCreditStatus,
};
use crate::model::theme;
use crate::ui::marks::{agent_mark, icon, INK, INK_DARK};

use super::meter::meter;
use super::ring::ring_overlay;
use super::{alpha, TaskbarPill, PILL_TITLE};

/// One main row's fixed label column. Wide enough for `Command Code` and every
/// other roster name at 13 px, with room for the 24 px mark and its gap.
const LABEL_COL: f32 = 136.0;
/// The main row's right-aligned percent. 38 px holds `100%` and keeps a 10 px
/// gap before the reset column, so `29%` and `4 Dec 4:00 AM` never touch.
const PCT_W: f32 = 38.0;
/// A main row's reading column: the light meter, its gap, and the percent.
/// Text readings (`Checking…`, `Unavailable`) sit left-aligned in the same
/// minimum box, so the reset column starts at the same x on every row.
const READING_W: f32 = super::meter::LIGHT_METER_W + 8.0 + PCT_W;
/// One hero meter row's label column: every grouped window (`5h`, `Week`) and
/// every short ungrouped label shares the meter's line.
const HERO_LABEL_W: f32 = 82.0;
/// A hero row's right-aligned percent cell: the value plus muted `left`.
/// Measured with PIL over tidemark-native/assets/fonts at the exact sizes
/// and weights: `100%` at 11.5 px Inter SemiBold is 31.59 px, `left` at
/// 10.5 px Inter Regular is 15.62 px, plus the 3 px gap is 50.21 px, so 52 px
/// leaves under 2 px of slack. The reset column keeps the rest: hero content
/// is 376 px (428 card minus 2 outer border, 16 body padding, 2 hero border,
/// 32 hero padding) minus 82 label, 8, 118 meter, 8, 52 pct and 8 gaps, which
/// leaves 100 px flat and 90 px grouped (10 px indent) against the widest
/// stripped reset `30 May 10:46 AM` at 10.5 px Inter Regular (87.04 px).
const HERO_PCT_W: f32 = 52.0;
/// The odometer's digit cell. Inter's tabular figure at 25 px advances 15 px,
/// and the half pixel of slack keeps `100%` from clipping or touching.
const DIGIT_W: f32 = 15.5;
/// The cell height: the hero number's own 30 px line box, so one digit fills
/// it exactly and the roll clips at the glyph's own edges.
const DIGIT_H: f32 = 30.0;
const ROW_PAD_X: f32 = 8.0;
const ROW_RADIUS: f32 = 8.0;
const MARK: f32 = 24.0;
/// A header control's hit target: a comfortable desktop pointer target inside
/// the 46 px header band.
const ICON_BTN: f32 = 28.0;
/// Below this logical card width the main rows drop their light meter bar so
/// a full reset date still fits. The hero keeps its segmented meters at every
/// width, and the percent and reset stay everywhere.
pub(crate) const COMPACT_W: f32 = 422.0;
/// A stale row's second line: the state word plus its last-verified time. The
/// popover height counts exactly this per stale row, so the subline never
/// squeezes the footer or the watch section out of the card. A failed row's
/// reason fills the status area on the main line instead.
pub(crate) const ROW_SUB_H: f32 = 14.0;
pub(crate) const ROW_SUB_GAP: f32 = 2.0;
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

/// A narrow card: the percent and the reset stay, the light bar goes, so full
/// reset dates never clip on a compact popover.
pub(crate) fn is_compact_width(width: f32) -> bool {
    width < COMPACT_W
}

/// The extra height a list row paints for its state subline. The popover
/// height sums this per visible row, so a stale row never squeezes
/// the footer or the watch section out of the card. A failed row's reason
/// fills the status area on the main line, so it adds nothing.
pub(crate) fn row_extra_height(agent: &QuotaAgent, now: QuotaInstant, offset_seconds: i32) -> f32 {
    if agent.state == QuotaState::Failed {
        return 0.0;
    }
    if row_subline(agent, now, offset_seconds).is_some() {
        ROW_SUB_GAP + ROW_SUB_H
    } else {
        0.0
    }
}

/// One decimal column of the directional hero odometer.
///
/// When usage rises (`going_up == true`), digits scroll upward: the leaving
/// digit exits out the top while the arriving digit rises in from the bottom.
/// When usage falls (`going_up == false`), digits scroll downward: the leaving
/// digit exits out the bottom while the arriving digit drops in from the top.
/// Leading places animate their cell width smoothly so `%` never pops.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TickerSlot {
    pub place: u32,
    pub leaving: Option<u32>,
    pub arriving: Option<u32>,
    pub frac: f32,
    pub going_up: bool,
    pub width: f32,
}

/// Decomposes a transition from `from` to `target` at current eased `value`
/// into per-place directional reels, most significant place first. Each column
/// rolls independently through at most 9 steps in the direction of change, so
/// large jumps (e.g. 4% -> 98%) stay crisp and legible instead of spinning the
/// ones place 94 times.
pub(crate) fn ticker_slots(from: f32, value: f32, target: u32) -> Vec<TickerSlot> {
    let from_clamped = from.clamp(0.0, 100.0);
    let from_int = from_clamped.round() as u32;
    let to_int = target.min(100);
    let span = to_int as f32 - from_clamped;
    let progress = if span.abs() > 1e-4 {
        ((value - from_clamped) / span).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let going_up = to_int as f32 >= from_clamped;
    // A fresh entrance from 0 keeps all target columns at full width from
    // frame one and rolls every column upward cleanly (including trailing
    // zeros like 80% or 100%), so `% left` never shifts horizontally on open.
    let fresh_entrance = from_int == 0 && to_int > 0;

    let mut slots = Vec::new();
    for place in [100_u32, 10, 1] {
        let has = match place {
            1 => true,
            10 => to_int >= 10,
            _ => to_int >= 100,
        };
        let had = if fresh_entrance {
            has
        } else {
            match place {
                1 => true,
                10 => from_int >= 10,
                _ => from_int >= 100,
            }
        };
        if !had && !has {
            continue;
        }
        // Subtle left-to-right stagger so higher places lock in slightly before
        // the ones column finishes its last tick.
        let (start, end) = match place {
            100 => (0.0_f32, 0.86_f32),
            10 => (0.04, 0.93),
            _ => (0.08, 1.0),
        };
        let col_p = ((progress - start) / (end - start)).clamp(0.0, 1.0);
        let d_from = (from_int / place) % 10;
        let d_to = (to_int / place) % 10;

        if !had && has {
            slots.push(TickerSlot {
                place,
                leaving: None,
                arriving: Some(d_to),
                frac: col_p,
                going_up,
                width: DIGIT_W * col_p,
            });
            continue;
        }
        if had && !has {
            slots.push(TickerSlot {
                place,
                leaving: Some(d_from),
                arriving: None,
                frac: col_p,
                going_up,
                width: DIGIT_W * (1.0 - col_p),
            });
            continue;
        }
        let trailing_zero_roll = fresh_entrance && d_to == 0;
        if (!trailing_zero_roll && d_from == d_to) || col_p >= 1.0 - 1e-5 {
            slots.push(TickerSlot {
                place,
                leaving: Some(d_to),
                arriving: None,
                frac: 0.0,
                going_up,
                width: DIGIT_W,
            });
            continue;
        }
        let (roll_start, steps) = if trailing_zero_roll {
            // Trailing zero on a fresh entrance (e.g. 80%, 100%): sweep the
            // upper half of the wheel cleanly upward onto 0.
            let steps = if place == 1 { 6 } else { 5 };
            ((10 - steps) % 10, steps)
        } else if going_up {
            (d_from, (d_to + 10 - d_from) % 10)
        } else {
            (d_from, (d_from + 10 - d_to) % 10)
        };
        let pos = steps as f32 * col_p;
        let step_idx = (pos.floor() as u32).min(steps - 1);
        let frac = (pos - step_idx as f32).clamp(0.0, 1.0);
        let cur = if going_up {
            (roll_start + step_idx) % 10
        } else {
            (roll_start + 10 - (step_idx % 10)) % 10
        };
        let next = if going_up {
            (cur + 1) % 10
        } else {
            (cur + 9) % 10
        };
        slots.push(TickerSlot {
            place,
            leaving: Some(cur),
            arriving: Some(next),
            frac,
            going_up,
            width: DIGIT_W,
        });
    }
    slots
}

/// An invisible in-flow glyph. It pins the reel's baseline to the visible
/// digits' own, so the `%` and `left` labels still sit on a text baseline
/// while the painted digits ride on absolute offsets.
fn reel_baseline() -> impl IntoElement {
    div()
        .text_size(px(25.0))
        .line_height(px(DIGIT_H))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .opacity(0.0)
        .child("0")
}

/// One digit in a reel, offset from the cell's top and faded as it travels.
/// Right-aligned, so a narrow `1` leaves its slack on the left and the `%`
/// sibling always abuts ink; wide digits fill their cells either way.
fn reel_digit(digit: u32, top: f32, opacity: f32) -> impl IntoElement {
    div()
        .absolute()
        .left(px(0.0))
        .top(px(top))
        .w(px(DIGIT_W))
        .h(px(DIGIT_H))
        .text_size(px(25.0))
        .line_height(px(DIGIT_H))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(theme::CARD_DARK_INK_STRONG))
        .text_right()
        .opacity(opacity)
        .child(digit.to_string())
}

/// One column of the directional odometer.
fn number_reel(slot: TickerSlot) -> impl IntoElement {
    let mut reel = div()
        .relative()
        .w(px(slot.width))
        .h(px(DIGIT_H))
        .overflow_hidden()
        .child(reel_baseline());
    match (slot.leaving, slot.arriving) {
        (Some(leaving), Some(arriving)) => {
            let leaving_top = if slot.going_up {
                -slot.frac * DIGIT_H
            } else {
                slot.frac * DIGIT_H
            };
            let arriving_top = if slot.going_up {
                (1.0 - slot.frac) * DIGIT_H
            } else {
                -(1.0 - slot.frac) * DIGIT_H
            };
            reel = reel.child(reel_digit(
                leaving,
                leaving_top,
                (1.0 - slot.frac * 0.72).clamp(0.0, 1.0),
            ));
            if slot.frac > 0.001 {
                reel = reel.child(reel_digit(
                    arriving,
                    arriving_top,
                    (0.28 + slot.frac * 0.72).clamp(0.0, 1.0),
                ));
            }
        }
        (None, Some(arriving)) => {
            let arriving_top = if slot.going_up {
                (1.0 - slot.frac) * DIGIT_H
            } else {
                -(1.0 - slot.frac) * DIGIT_H
            };
            reel = reel.child(reel_digit(
                arriving,
                arriving_top,
                slot.frac.clamp(0.0, 1.0),
            ));
        }
        (Some(leaving), None) => {
            let leaving_top = if slot.going_up {
                -slot.frac * DIGIT_H
            } else {
                slot.frac * DIGIT_H
            };
            reel = reel.child(reel_digit(
                leaving,
                leaving_top,
                (1.0 - slot.frac).clamp(0.0, 1.0),
            ));
        }
        (None, None) => {}
    }
    reel
}

/// The hero's remaining percentage. Settled, it is one text run so the digits
/// keep their natural kerning; rolling, each place is a directional vertical
/// reel scrolling upward as the number rises and downward as it falls.
pub(crate) fn number_ticker(from: f32, value: f32, target: u32, rolling: bool) -> AnyElement {
    if !rolling {
        return div()
            .text_size(px(25.0))
            .line_height(px(DIGIT_H))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(theme::CARD_DARK_INK_STRONG))
            .child(format!("{target}%"))
            .into_any_element();
    }
    let mut row = div().flex().flex_row().items_start();
    for slot in ticker_slots(from, value, target) {
        row = row.child(number_reel(slot));
    }
    row.child(
        div()
            .text_size(px(25.0))
            .line_height(px(DIGIT_H))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(theme::CARD_DARK_INK_STRONG))
            .child("%"),
    )
    .into_any_element()
}

/// One dark caption bubble for a control's hover tooltip.
struct TextTooltip {
    text: gpui::SharedString,
}

impl Render for TextTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(rgb(theme::CARD_DARK))
            .text_color(rgb(theme::CARD_DARK_INK_STRONG))
            .text_size(px(12.0))
            .child(self.text.clone())
    }
}

/// A hover tooltip builder for a control. The text names what the control
/// does right now, so pin, clock, refresh, and watch controls stay
/// discoverable without adding new glyphs.
fn tip(text: gpui::SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| cx.new(|_| TextTooltip { text: text.clone() }).into()
}

impl TaskbarPill {
    pub(crate) fn popover(&self, width: f32, height: f32, cx: &mut Context<Self>) -> AnyElement {
        // The card is exactly as tall as its three computed bands. `size_full`
        // made the body absorb any disagreement between the painter and the
        // layout model by clipping content, which is what hid the watch label
        // and the footer under the hero card.
        //
        // `height` is the animated height while a switch glides. The bands keep
        // their own heights, so a growing card reveals the same content from
        // the bottom up instead of rescaling text and meters.
        div()
            .id("quota-popover-card")
            .flex()
            .flex_col()
            .w_full()
            .h(px(height))
            .flex_shrink_0()
            .rounded(px(theme::RADIUS_CARD))
            .bg(rgb(theme::SURFACE))
            .border_1()
            .border_color(alpha(theme::TEXT_PRIMARY, 0.1))
            .overflow_hidden()
            .on_hover(cx.listener(|pill, hovered: &bool, _window, cx| {
                // Leaving the whole panel folds the list. Entering any band
                // does nothing: only the list's own hover unfolds it, so the
                // header and the footer never trigger an expand on their own.
                if !*hovered {
                    pill.set_list_expanded(false, cx);
                }
            }))
            .child(self.header(cx))
            .child(self.popover_body(width, cx))
            .child(self.footer(cx))
            .into_any_element()
    }

    /// Settings, pin, and dismiss each have one target.
    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.state;
        let mut actions = div().flex().flex_row().items_center().gap(px(4.0));
        actions = actions.child(icon_button(
            "quota-settings",
            "wrench",
            false,
            state,
            cx,
            "Open Tidemark settings".into(),
            |pill, window, cx| pill.open_settings(window, cx),
        ));
        let pin_tip: gpui::SharedString = if state.pinned {
            "Unpin the panel".into()
        } else {
            "Pin the panel open".into()
        };
        actions = actions.child(icon_button(
            "quota-pin",
            "pin",
            state.pinned,
            state,
            cx,
            pin_tip,
            |pill, window, cx| {
                let next = !pill.state.pinned;
                pill.set_pinned(next, window, cx);
            },
        ));
        actions = actions.child(icon_button(
            "quota-close",
            "x",
            false,
            state,
            cx,
            "Close the panel".into(),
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
            .pl(px(16.0))
            .pr(px(10.0))
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .text_size(px(16.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child(PILL_TITLE),
            )
            .child(actions)
            .into_any_element()
    }

    fn popover_body(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        // One scroll region for the hero and the rows together: the footer
        // stays pinned below it, so a tall hero or a long roster scrolls
        // without hiding the footer or splitting focus across two panes.
        if self.state.visible().is_empty() {
            return div()
                .flex_1()
                .px(px(8.0))
                .child(self.rows(width, cx))
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .px(px(8.0))
            .child(
                div()
                    .id("quota-popover-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .child(self.hero(cx))
                    .child(
                        div()
                            .id("quota-agent-list")
                            .child(self.rows(width, cx))
                            .on_hover(cx.listener(|pill, hovered: &bool, _window, cx| {
                                // Entering the list unfolds it. Leaving it does
                                // nothing: only leaving the whole card folds it
                                // back, so sliding to the hero or the footer never
                                // flickers the disclosure.
                                if *hovered {
                                    pill.set_list_expanded(true, cx);
                                }
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Rows stay in snapshot order across hover and selection.
    fn rows(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let visible = self.state.visible();
        let compact = is_compact_width(width);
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
                .child(if self.state.agents.is_empty() {
                    "Waiting for quota readings…"
                } else {
                    "All agents are hidden"
                })
                .into_any_element();
        }
        if !self.state.list_expanded && visible.len() > 1 {
            // Collapsed: the selected row only, plus the `+N more` strip that
            // teaches the hover. The hidden rows leave the layout at once —
            // the card glide carries the motion, never a stagger.
            let mut collapsed = div()
                .relative()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(super::ROW_GAP))
                .py(px(super::LIST_PAD));
            if let Some(selected) = self.state.selected() {
                collapsed = collapsed.child(self.row(selected, compact, width, cx));
            }
            collapsed = collapsed.child(self.list_more(super::hidden_list_count(&self.state), cx));
            return collapsed.into_any_element();
        }
        for agent in visible {
            list = list.child(self.row(agent, compact, width, cx));
        }
        list.into_any_element()
    }

    /// The collapsed list's `+N more` strip: one muted line under the selected
    /// row. Hovering anywhere on the list already expands it; clicking the
    /// strip does the same for a press that never moved.
    fn list_more(&self, hidden: usize, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("quota-list-more")
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .h(px(super::MORE_H))
            .flex_shrink_0()
            .rounded(px(ROW_RADIUS))
            .cursor_pointer()
            .text_size(px(11.5))
            .text_color(rgb(theme::TEXT_MUTED))
            .hover(|style| style.bg(rgb(theme::HOVER_WASH)))
            .child(format!("+{hidden} more"))
            .child(icon("chevron-right", 11.0, theme::TEXT_MUTED))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|pill, _: &MouseUpEvent, _window, cx| {
                    cx.stop_propagation();
                    pill.set_list_expanded(true, cx);
                }),
            )
            .into_any_element()
    }

    fn row(
        &self,
        agent: &QuotaAgent,
        compact: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.state.selected_id.as_deref() == Some(agent.id.as_str());
        let known = matches!(agent.state, QuotaState::Ok | QuotaState::Stale);
        let percent = known.then(|| agent.used_percent()).flatten();
        let rows = detail_rows(
            agent,
            self.state.now,
            self.state.clock_mode,
            self.state.utc_offset_secs,
        );
        // The reset beside the percent comes from the row carrying that same
        // percentage, so one window's number never sits next to another's
        // clock. See `primary_row_for`.
        let primary = primary_row_for(agent, &rows);
        let reset = primary
            .and_then(|row| row.reset.as_deref())
            .map(strip_reset_prefix)
            .unwrap_or_default();

        let press_id = format!("quota-row-{}", agent.id);
        let pressed = self.is_pressed(&press_id);
        let shift = pressed && !self.state.reduced_motion;
        // A failed row stays one flat row: mark and name like every row, and
        // the reason fills the status area where the meter and percent would
        // sit, running to the row's right edge. The row has no reset to keep,
        // so nothing is squeezed. The hero card keeps the full reason.
        let failed_reason = (agent.state == QuotaState::Failed)
            .then(|| row_subline(agent, self.state.now, self.state.utc_offset_secs))
            .flatten();
        // A definite width, so the reason ellipsizes instead of hard-clipping:
        // GPUI only truncates text laid out at a definite width, which a bare
        // flex share does not guarantee. Card border, body padding, row
        // padding, label column, and the main-line gap, all accounted.
        let reason_w = (width - 2.0 - 16.0 - ROW_PAD_X * 2.0 - LABEL_COL - 8.0).max(0.0);
        let mut reading = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .flex_shrink_0()
            .min_w(px(if compact { PCT_W } else { READING_W }));
        if let Some(percent) = percent {
            // A compact card drops the light bar and keeps the percent and
            // the reset, so full dates still fit.
            if !compact {
                reading = reading.child(div().flex_shrink_0().child(meter(percent, false)));
            }
            reading = reading.child(
                div()
                    .w(px(PCT_W))
                    .flex_shrink_0()
                    .text_right()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child(format!("{}%", left_percent(percent))),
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

        // The main line keeps the fixed one-row height the list sums. A
        // degraded row's state subline stacks under it on the outer column,
        // which is the same height the popover height counts per row.
        let mut row = div()
            .id(gpui::SharedString::from(press_id.clone()))
            .hover(|style| style.bg(rgb(theme::HOVER_WASH)))
            .relative()
            .top(px(if shift { 1.0 } else { 0.0 }))
            .flex()
            .flex_col()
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
                    let id = press_id.clone();
                    move |pill, _: &MouseUpEvent, _window, cx| {
                        cx.stop_propagation();
                        if pill.is_pressed(&id) {
                            pill.set_pressed(None, cx);
                            pill.select(&agent_id, cx);
                        }
                    }
                }),
            )
            .on_hover(cx.listener({
                let id = press_id.clone();
                move |pill, hovered: &bool, _window, cx| {
                    if !*hovered && pill.is_pressed(&id) {
                        pill.set_pressed(None, cx);
                    }
                }
            }))
            .child({
                let mut main = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .h(px(super::ROW_H))
                    .flex_shrink_0()
                    .w_full()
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
                                    .truncate()
                                    .child(agent_name(&agent.id).to_string()),
                            ),
                    );
                if let Some(reason) = failed_reason.clone() {
                    // The text node never sees a definite width at measure time
                    // in this tree, so the framework's own truncation never
                    // engages and the row edge hard-clips. Ellipsize here with
                    // Inter's real metrics instead; the div's truncate stays
                    // as a backstop.
                    let reason = cx
                        .text_system()
                        .line_wrapper(gpui::font(crate::ui::assets::INTER_FAMILY), px(12.0))
                        .truncate_line(reason.into(), px(reason_w), "…", &mut Vec::new())
                        .to_string();
                    main = main.child(
                        div()
                            .w(px(reason_w))
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .whitespace_nowrap()
                            .truncate()
                            .child(reason),
                    );
                } else {
                    main = main.child(reading).child(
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
                }
                main
            });
        // A stale reading names its state under the main line, so
        // the label never squeezes the reset date. The popover height counts
        // this same subline per stale row. A failed row's reason fills the
        // status area instead, so it paints no second line.
        if failed_reason.is_none() {
            if let Some(sub) = row_subline(agent, self.state.now, self.state.utc_offset_secs) {
                row = row.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .w_full()
                        .h(px(ROW_SUB_H))
                        .flex_shrink_0()
                        .mt(px(ROW_SUB_GAP))
                        .pl(px(MARK + 8.0))
                        .text_size(px(11.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .whitespace_nowrap()
                        .truncate()
                        .child(sub),
                );
            }
        }
        if pressed {
            row = row.bg(alpha(theme::TEXT_PRIMARY, 0.12));
        } else if selected {
            row = row.bg(alpha(theme::SELECTION, theme::ROW_SELECTED_ALPHA));
        }
        row.into_any_element()
    }

    /// One reading, its reset, and the windows that explain it.
    fn hero(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(agent) = self.state.inspected() else {
            return div().into_any_element();
        };
        let known = matches!(agent.state, QuotaState::Ok | QuotaState::Stale);
        let percent = known.then(|| agent.used_percent()).flatten();
        // The offset is taken at paint time, so a reset across a DST change can be an hour off.
        let rows = detail_rows(
            agent,
            self.state.now,
            self.state.clock_mode,
            self.state.utc_offset_secs,
        );
        // Pair the countdown with the exact time even when the list uses wall clocks.
        let countdown;
        let reset_rows = if self.state.clock_mode == ResetClockMode::Clock {
            countdown = detail_rows(
                agent,
                self.state.now,
                ResetClockMode::Countdown,
                self.state.utc_offset_secs,
            );
            &countdown
        } else {
            &rows
        };
        let primary = primary_row_for(agent, reset_rows);

        let ring_block = div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size(px(38.0))
            .flex_shrink_0()
            .child(ring_overlay(
                self.state.swept_arcs(agent),
                super::RingPalette::dark(),
                1.0,
                1.0,
            ))
            .child(agent_mark(&agent.id, 21.0, INK_DARK))
            .when(agent.state == QuotaState::Failed, |element| {
                // Same quiet treatment as the pill: stone track, red dot.
                element.child(
                    div()
                        .absolute()
                        .left(px((38.0 - 6.0) * 0.5))
                        .bottom(px(1.0))
                        .size(px(6.0))
                        .rounded_full()
                        .bg(rgb(theme::DARK_RED)),
                )
            });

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
                    // The reading's own age, muted on the same line: inline, so
                    // `hero_height` counts exactly what it did before. The
                    // amber `last verified` line for Stale stays untouched.
                    .when_some(reading_age_label(agent, self.state.now), |element, age| {
                        element.child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .font_weight(gpui::FontWeight::NORMAL)
                                .text_color(rgb(theme::CARD_DARK_MUTED))
                                .child(format!(" \u{00b7} {age}")),
                        )
                    })
                    .when_some(agent.plan.clone(), |element, plan| {
                        element.child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .whitespace_nowrap()
                                .font_weight(gpui::FontWeight::NORMAL)
                                .text_color(rgb(theme::CARD_DARK_MUTED))
                                .child(format!(" \u{00b7} {plan}")),
                        )
                    }),
            );

        reading = match percent {
            Some(percent) => {
                let now_ms = self.state.now_ms;
                reading.child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(5.0))
                        .child(number_ticker(
                            self.state.ticker_t.from,
                            self.state.ticker_t.value(now_ms),
                            left_percent(percent),
                            self.state.ticker_t.active(now_ms),
                        ))
                        .child(
                            // One phrase with the number: 13 px body ink, so
                            // `85% left` reads whole. Still inside the 52 px
                            // head: name line 13 + 3 gap + 30 number line.
                            div()
                                .text_size(px(13.0))
                                .text_color(rgb(theme::CARD_DARK_INK_BODY))
                                .child("left"),
                        )
                        .when(agent.state == QuotaState::Stale, |element| {
                            // The list subline and the last-verified line name
                            // the state too; this keeps it beside the number.
                            element.child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::DARK_AMBER))
                                    .child("\u{00b7} Stale"),
                            )
                        }),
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
            .mb(px(super::HERO_MARGIN))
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
        // One pace verdict under the head: the same call and inputs the height
        // model counts, so the card never clips it or leaves a gap. GPUI only
        // ellipsizes text laid out at a definite width, hence w_full.
        if let Some(line) = pace_line(agent, &rows, self.state.now) {
            let tone = match line.tone {
                PaceTone::Ok => theme::DARK_OK,
                PaceTone::Warn => theme::DARK_AMBER,
                PaceTone::Danger => theme::DARK_RED,
            };
            card = card.child(
                div()
                    .mt(px(super::PACE_MT))
                    .h(px(super::PACE_H))
                    .w_full()
                    .min_w(px(0.0))
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .text_color(rgb(tone))
                    .truncate()
                    .whitespace_nowrap()
                    .child(line.text),
            );
        }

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
                            block = block.child(self.metric_row(row, headed));
                        }
                        breakdown = breakdown.child(block);
                    }
                }
                None => {
                    for row in &rows {
                        breakdown = breakdown.child(self.metric_row(row, false));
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
            if let Some(help) = agent.help.clone() {
                // The fix-it line the list row has no room for. Painted only
                // when it says something the reason does not, and counted in
                // `hero_height` the same way.
                if Some(help.as_str()) != agent.err.as_deref() {
                    card = card.child(
                        div()
                            .mt(px(4.0))
                            .w_full()
                            .min_w(px(0.0))
                            .line_height(px(15.0))
                            .text_size(px(11.5))
                            .text_color(rgb(theme::CARD_DARK_INK_BODY))
                            .child(help),
                    );
                }
            }
            if let Some(stale) = last_verified_label(
                agent.last_good_instant(),
                self.state.now,
                self.state.utc_offset_secs,
            ) {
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
    fn metric_row(&self, row: &crate::model::quota::QuotaMetricRow, grouped: bool) -> AnyElement {
        let indent = if grouped { 10.0 } else { 0.0 };
        let Some(used) = row.used else {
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

        let stacked = metric_row_stacks(row);
        let mut meter_line = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .h(px(super::METRIC_H));
        // Inline, the line takes the row's leftover width so its reset lands
        // flush right with the key/value rows above and below it. Stacked, it
        // owns the full line under the label.
        meter_line = if stacked {
            meter_line.w_full().flex_shrink_0()
        } else {
            meter_line.flex_1().min_w(px(0.0))
        };
        meter_line = meter_line
            .child(div().flex_shrink_0().child(meter(used, true)))
            .child(
                div()
                    .w(px(HERO_PCT_W))
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .justify_end()
                    .gap(px(3.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::CARD_DARK_INK_STRONG))
                            .child(row.value.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_size(px(10.5))
                            .text_color(rgb(theme::CARD_DARK_CAPTION))
                            .child("left"),
                    ),
            );
        if let Some(reset) = row.reset.clone() {
            meter_line = meter_line.child(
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
                    .child(strip_reset_prefix(&reset)),
            );
        }

        if stacked {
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
        if !self.state.watch_stage_open {
            let icon_name = if status == QuotaWatchStatus::Ready {
                "check"
            } else {
                "bell"
            };
            return div()
                .mt(px(super::WATCH_MARGIN))
                .flex_shrink_0()
                .relative()
                .left(px(slide))
                .opacity(fade)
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
                        .tooltip(tip("Open watch controls".into()))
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
                                .flex_1()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child("Quota-Ready Watch"),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme::CARD_DARK_MUTED))
                                .child(status.label()),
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
                .map(|window| format!("{}: {}%", window.label, left_percent(window.used)))
                .collect::<Vec<_>>()
                .join(" \u{00b7} ")
        } else {
            match agent.used_percent() {
                Some(used) => format!("Left: {}%", left_percent(used)),
                None => "No active usage percentage yet".to_string(),
            }
        };
        let button_label = match status {
            QuotaWatchStatus::Ready => "Ready (Disarmed) \u{00b7} Re-arm",
            QuotaWatchStatus::Armed => "Disarm Watch",
            QuotaWatchStatus::Idle => "Arm Watch",
        };
        let arm_tip: gpui::SharedString = match status {
            QuotaWatchStatus::Ready => "Re-arm this watch".into(),
            QuotaWatchStatus::Armed => "Disarm this watch".into(),
            QuotaWatchStatus::Idle => "Arm a one-time alert when quota is available".into(),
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
            .left(px(slide))
            .overflow_hidden()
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
                            .tooltip(tip("Back to watch status".into()))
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
                                                "One alert when every limited window still has quota left.",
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
                    .tooltip(tip(arm_tip))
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

    /// Countdown on the left, the status line plus the spinning refresh on the
    /// right. There is no global failure count.
    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let (clock_label, clock_tip): (&str, gpui::SharedString) = match self.state.clock_mode {
            ResetClockMode::Countdown => ("Countdown", "Show actual reset times".into()),
            ResetClockMode::Clock => ("Actual time", "Show reset countdowns".into()),
        };
        let busy = self.state.any_busy();
        let refreshing = self.state.refreshing();
        // Empty-state guidance is already in the popover body.
        let visible = self.state.visible();
        let checked = popover_footer_label(&visible, busy, refreshing, self.state.now);
        // The spin runs for the whole check, not only the 1.2 s mark, so the
        // footer keeps turning while any reader is still in flight. Reduced
        // motion holds the mark still instead.
        let spin = if (refreshing || busy) && !self.state.reduced_motion {
            self.state.now_ms.rem_euclid(900) as f32 / 900.0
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
            .h(px(28.0))
            .px(px(6.0))
            .rounded(px(theme::RADIUS_ICON_BTN))
            .cursor_pointer()
            .text_size(px(10.5))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(theme::TEXT_MUTED))
            .when(refresh_pressed, |element| {
                element.bg(alpha(theme::TEXT_PRIMARY, 0.1))
            })
            .tooltip(tip("Refresh all quota readings".into()))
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
            .mx(px(12.0))
            .px(px(0.0))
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
                    .h(px(28.0))
                    .px(px(6.0))
                    .rounded(px(theme::RADIUS_ICON_BTN))
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(theme::TEXT_MUTED))
                    .when(clock_pressed, |element| {
                        element.bg(alpha(theme::TEXT_PRIMARY, 0.1))
                    })
                    .tooltip(tip(clock_tip))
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

/// One 28x28 icon button with the reference's 5 px radius.
fn icon_button(
    id: &'static str,
    icon_name: &'static str,
    active: bool,
    state: &super::PillState,
    cx: &mut Context<TaskbarPill>,
    tooltip: gpui::SharedString,
    action: impl Fn(&mut TaskbarPill, &mut Window, &mut Context<TaskbarPill>) + 'static,
) -> AnyElement {
    let pressed = state.pressed_id.as_deref() == Some(id);
    let shift = pressed && !state.reduced_motion;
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
        .tooltip(tip(tooltip))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::quota::{QuotaDetail, QuotaMetricRow, ResetCreditGrant, ResetCreditKind};

    fn row(label: &str, used: Option<f64>) -> QuotaMetricRow {
        QuotaMetricRow {
            label: label.to_string(),
            used,
            value: used
                .map(|used| format!("{}%", left_percent(used)))
                .unwrap_or_else(|| "40447".to_string()),
            reset: None,
            reset_clock: None,
            reset_at: None,
        }
    }

    #[test]
    fn the_odometer_scrolls_up_when_rising_and_down_when_falling() {
        // Rising 91 -> 98: tens stays rock-still on 9, ones rolls upward.
        let up = ticker_slots(91.0, 94.5, 98);
        assert_eq!(up.len(), 2);
        assert!(up.iter().all(|slot| slot.going_up));
        assert_eq!(
            (up[0].place, up[0].leaving, up[0].arriving),
            (10, Some(9), None)
        );
        assert_eq!(up[0].frac, 0.0, "unchanged tens stays still");
        assert_eq!(up[1].place, 1);
        assert!(up[1].arriving.is_some(), "ones is rolling upward");
        assert_eq!(
            up[1].arriving.unwrap(),
            (up[1].leaving.unwrap() + 1) % 10,
            "upward roll steps forward (+1 mod 10)"
        );

        // Falling 100 -> 98: hundreds collapses width, tens and ones roll downward.
        let down = ticker_slots(100.0, 99.0, 98);
        assert_eq!(down.len(), 3);
        assert!(down.iter().all(|slot| !slot.going_up));
        assert_eq!(
            (down[0].place, down[0].leaving, down[0].arriving),
            (100, Some(1), None)
        );
        assert!(
            down[0].width > 0.0 && down[0].width < DIGIT_W,
            "leaving hundreds collapses width smoothly: {}",
            down[0].width
        );
        assert_eq!(
            (down[1].place, down[1].leaving, down[1].arriving),
            (10, Some(0), Some(9))
        );
        assert_eq!(
            down[2].arriving.unwrap(),
            (down[2].leaving.unwrap() + 9) % 10,
            "downward roll steps backward (-1 mod 10)"
        );

        // Rising across a digit boundary 4 -> 98: tens opens width smoothly while
        // entering 9 upward, and ones rolls only 4 steps (4 -> 8) instead of 94.
        let cross = ticker_slots(4.0, 51.0, 98);
        assert_eq!(cross.len(), 2);
        assert!(cross[0].going_up);
        assert_eq!(
            (cross[0].place, cross[0].leaving, cross[0].arriving),
            (10, None, Some(9))
        );
        assert!(cross[0].width > 0.0 && cross[0].width < DIGIT_W);
        assert_eq!(cross[1].place, 1);
        assert!(cross[1].leaving.unwrap() >= 4 && cross[1].leaving.unwrap() < 8);

        // Fresh entrance 0 -> 47 and 0 -> 100: every column starts at full width
        // and rolls upward smoothly (including trailing zeros on 100%).
        let open_47 = ticker_slots(0.0, 23.5, 47);
        assert_eq!(open_47.len(), 2);
        assert!(open_47
            .iter()
            .all(|slot| slot.going_up && slot.width == DIGIT_W));
        assert!(open_47[0].arriving.is_some(), "tens rolls 0..4");
        assert!(open_47[1].arriving.is_some(), "ones rolls 0..7");

        let open_100 = ticker_slots(0.0, 50.0, 100);
        assert_eq!(open_100.len(), 3);
        assert!(open_100
            .iter()
            .all(|slot| slot.going_up && slot.width == DIGIT_W));
        assert!(
            open_100.iter().all(|slot| slot.arriving.is_some()),
            "all 3 digits roll on 0 -> 100"
        );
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
        // Card 428 minus its 2 px border and the body's 8 px padding each side;
        // the row's own 10 px padding each side. A main row's fixed columns and
        // gaps leave a positive reset column, so nothing touches.
        let inner = crate::ui::taskbar::POPOVER_W - 2.0 - 16.0 - ROW_PAD_X * 2.0;
        use crate::ui::taskbar::meter::{
            SEGMENTS as METER_SEGMENTS, SEGMENT_GAP as METER_GAP, SEGMENT_W as METER_W,
        };
        let meter_w = METER_SEGMENTS as f32 * METER_W + (METER_SEGMENTS - 1) as f32 * METER_GAP;
        let fixed = LABEL_COL + 8.0 + super::super::meter::LIGHT_METER_W + 8.0 + PCT_W + 10.0;
        // The widest reset a reader prints is `5 Dec 10:46 AM`, about 87 px at
        // 11.5 pt in Inter. A narrower column right-aligns that string past its
        // own left edge and the leading digit is cut.
        assert!(
            inner - fixed >= 88.0,
            "reset column gets {} px",
            inner - fixed
        );
        // The hero's shared line still leaves room for a full reset sentence.
        // Hero content is the card minus its own border and padding on top of
        // the outer border and body padding: 428 - 2 - 16 - 2 - 32 = 376.
        let hero_inner = crate::ui::taskbar::POPOVER_W - 2.0 - 16.0 - 2.0 - 32.0;
        let hero_fixed = HERO_LABEL_W + 8.0 + meter_w + 8.0 + HERO_PCT_W + 8.0;
        // Grouped rows indent 10 px, so the grouped reset column is tightest.
        assert!(hero_inner - hero_fixed - 10.0 >= 87.1);
        // A failed row's reason gets the same inner width minus its label
        // column and gap: definite, so overlong reasons ellipsize. Still
        // positive on a compact card.
        let reason_w = inner - LABEL_COL - 8.0;
        assert!(reason_w >= 200.0, "reason column gets {reason_w} px");
        let compact_inner = COMPACT_W - 2.0 - 16.0 - ROW_PAD_X * 2.0;
        assert!(compact_inner - LABEL_COL - 8.0 > 0.0);
    }

    #[test]
    fn compact_widths_drop_the_light_bar_but_keep_the_reading() {
        assert!(is_compact_width(0.0));
        assert!(is_compact_width(COMPACT_W - 1.0));
        assert!(!is_compact_width(COMPACT_W));
        assert!(!is_compact_width(crate::ui::taskbar::POPOVER_W));
    }

    #[test]
    fn degraded_rows_reserve_exactly_their_subline() {
        use crate::model::quota::{QuotaInstant, QuotaState};
        let now = QuotaInstant::from_unix(1_700_000_000);
        let mut stale = QuotaAgent::waiting("claude");
        stale.state = QuotaState::Stale;
        stale.used = Some(42.0);
        assert!(crate::model::quota::row_subline(&stale, now, 0).is_some());
        assert!((row_extra_height(&stale, now, 0) - (ROW_SUB_GAP + ROW_SUB_H)).abs() < 1e-3);
        // A failed row's reason fills the status area on the main line, so
        // it reserves nothing extra. Healthy and waiting rows
        // paint one line and reserve nothing extra.
        let mut failed = QuotaAgent::waiting("kiro");
        failed.state = QuotaState::Failed;
        failed.err = Some("kiro-cli isn't installed or isn't on PATH.".to_string());
        assert!(crate::model::quota::row_subline(&failed, now, 0).is_some());
        assert_eq!(row_extra_height(&failed, now, 0), 0.0);
        assert_eq!(row_extra_height(&QuotaAgent::waiting("codex"), now, 0), 0.0);
    }

    #[test]
    fn the_hero_pct_cell_fits_100_percent_left_and_keeps_the_reset_column() {
        // Widths measured with PIL (`ImageFont.truetype(path).getlength`)
        // over tidemark-native/assets/fonts at the painted sizes and weights:
        // `100%` at 11.5 px SemiBold is 31.59, `left` at 10.5 px Regular is
        // 15.62, plus the 3 px gap is 50.21. The widest stripped reset is
        // `30 May 10:46 AM` at 10.5 px Regular at 87.04 px; countdowns top out
        // near `23h 59m` at 43.99 px, so the wall date rules.
        use crate::ui::taskbar::meter::{
            SEGMENTS as METER_SEGMENTS, SEGMENT_GAP as METER_GAP, SEGMENT_W as METER_W,
        };
        let meter_w = METER_SEGMENTS as f32 * METER_W + (METER_SEGMENTS - 1) as f32 * METER_GAP;
        assert_eq!(meter_w, 118.0);
        let pct_cell = HERO_PCT_W;
        assert!(
            pct_cell >= 50.3,
            "pct cell {pct_cell} px must hold `100% left` at 50.21 px"
        );
        // Hero content: 428 card minus 2 outer border, 16 body padding,
        // 2 hero border and 32 hero padding. A row is indent (0 flat, 10
        // grouped) + 82 label + 8 + 118 meter + 8 + pct + 8 + reset.
        let hero_inner = crate::ui::taskbar::POPOVER_W - 2.0 - 16.0 - 2.0 - 32.0;
        assert_eq!(hero_inner, 376.0);
        let reset_flat = hero_inner - (HERO_LABEL_W + 8.0 + meter_w + 8.0 + HERO_PCT_W + 8.0);
        let reset_grouped = reset_flat - 10.0;
        assert!(
            reset_grouped >= 87.1,
            "grouped reset column {reset_grouped} px must hold 87.04 px"
        );
    }
}
