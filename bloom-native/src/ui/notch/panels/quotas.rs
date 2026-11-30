//! Quota panel: agent marks, usage bars, flat rows, and the hover card.
//!
//! The view is intentionally thin. `QuotaPanelState` (a pure model type) holds
//! the readings, the selected mark, the reset display mode, and the hovered
//! row; this file paints it and reports clicks through callbacks. It never
//! reaches `services` or `platform`, so the app layer decides when to refresh
//! the helper and where to persist the clock preference.
//!
//! The resting mark strip cycles the selected agent without opening the panel.
//! A row click flips countdown/clock for every reset, and the hover card keeps
//! both renderings so the exact time always sits under the countdown.

use gpui::{
    div, prelude::*, px, rgb, AnyElement, Context, FontWeight, MouseButton, MouseUpEvent, Render,
    SharedString, Window,
};

use crate::model::quota::{
    initials, QuotaBand, QuotaHoverCardView, QuotaInstant, QuotaPanelState, QuotaRowView,
    ResetClockMode, QUOTA_FOOTER,
};
use crate::model::theme;

/// Panel width in logical pixels. Rows stay flat: label, bar plus percent,
/// reset on the right.
pub const PANEL_W: f32 = 340.0;
pub const BAR_W: f32 = 88.0;
pub const BAR_H: f32 = 6.0;
const LABEL_W: f32 = 104.0;
const PERCENT_W: f32 = 38.0;
const TRACK: u32 = 0x1f1f25;
const SURFACE: u32 = 0x141418;

pub type QuotaClickHook = Box<dyn Fn(&str) + 'static>;
pub type QuotaRefreshHook = Box<dyn Fn() + 'static>;

/// Click hooks the app layer fills in. Every one is optional so the panel
/// renders and behaves before `app.rs` wires persistence.
#[derive(Default)]
pub struct QuotaPanelCallbacks {
    /// A mark was clicked. The panel already cycled its selection; the hook
    /// only tells the app to persist it. Opening the panel is not implied.
    pub on_mark_click: Option<QuotaClickHook>,
    /// A row was clicked and the countdown/clock toggle already flipped.
    pub on_row_click: Option<QuotaClickHook>,
    /// The refresh chip was clicked.
    pub on_refresh: Option<QuotaRefreshHook>,
}

impl QuotaPanelCallbacks {
    pub fn new(
        on_mark_click: impl Fn(&str) + 'static,
        on_row_click: impl Fn(&str) + 'static,
        on_refresh: impl Fn() + 'static,
    ) -> Self {
        Self {
            on_mark_click: Some(Box::new(on_mark_click)),
            on_row_click: Some(Box::new(on_row_click)),
            on_refresh: Some(Box::new(on_refresh)),
        }
    }
}

pub struct QuotasPanel {
    state: QuotaPanelState,
    now: QuotaInstant,
    callbacks: QuotaPanelCallbacks,
}

impl QuotasPanel {
    pub fn new(state: QuotaPanelState, now: QuotaInstant) -> Self {
        Self {
            state,
            now,
            callbacks: QuotaPanelCallbacks::default(),
        }
    }

    pub fn with_callbacks(mut self, callbacks: QuotaPanelCallbacks) -> Self {
        self.callbacks = callbacks;
        self
    }

    pub fn state(&self) -> &QuotaPanelState {
        &self.state
    }

    pub fn rows(&self) -> Vec<QuotaRowView> {
        self.state.rows(self.now)
    }

    /// Replaces the readings after a helper snapshot. Selection and hover
    /// survive when that agent still exists.
    pub fn set_state(&mut self, state: QuotaPanelState, cx: &mut Context<Self>) {
        if self.state != state {
            self.state = state;
            cx.notify();
        }
    }

    /// Advances the clock used for countdowns and reset clocks. Called once
    /// per repaint from the app's tick.
    pub fn set_now(&mut self, now: QuotaInstant, cx: &mut Context<Self>) {
        if self.now != now {
            self.now = now;
            cx.notify();
        }
    }

    fn set_hovered(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.state.hovered_id != id {
            self.state.hovered_id = id;
            cx.notify();
        }
    }

    fn mark_clicked(&mut self, id: &str, cx: &mut Context<Self>) {
        self.state.cycle_from(id);
        if let Some(hook) = self.callbacks.on_mark_click.as_ref() {
            hook(id);
        }
        cx.notify();
    }

    fn row_clicked(&mut self, id: &str, cx: &mut Context<Self>) {
        self.state.selected_id = Some(id.to_string());
        self.state.toggle_clock();
        if let Some(hook) = self.callbacks.on_row_click.as_ref() {
            hook(id);
        }
        cx.notify();
    }

    fn refresh_clicked(&mut self, cx: &mut Context<Self>) {
        if let Some(hook) = self.callbacks.on_refresh.as_ref() {
            hook();
        }
        cx.notify();
    }

    fn mark_pill(&self, id: &str, active: bool, cx: &mut Context<Self>) -> AnyElement {
        let (background, border, text) = if active {
            (0x123326, theme::ACCENT, theme::ACCENT)
        } else {
            (SURFACE, theme::PILL_BORDER, theme::TEXT_MUTED)
        };
        let agent_id = id.to_string();
        let click_id = id.to_string();
        div()
            .id(SharedString::from(format!("quota-mark-{id}")))
            .w(px(24.0))
            .h(px(24.0))
            .rounded(px(12.0))
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(rgb(border))
            .bg(rgb(background))
            .text_size(px(theme::TYPE_LABEL))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(text))
            .cursor_pointer()
            .child(initials(id))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |panel, _: &MouseUpEvent, _window, cx| {
                    panel.mark_clicked(&click_id, cx);
                }),
            )
            .on_hover(cx.listener(move |panel, hovered: &bool, _window, cx| {
                if *hovered {
                    panel.set_hovered(Some(agent_id.clone()), cx);
                } else if panel.state.hovered_id.as_deref() == Some(agent_id.as_str()) {
                    panel.set_hovered(None, cx);
                }
            }))
            .into_any_element()
    }

    fn ring(&self, agent_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.state.selected_id.as_deref() == Some(agent_id);
        self.mark_pill(agent_id, selected, cx)
    }

    fn hover_card(&self) -> AnyElement {
        let agent = self
            .state
            .hovered()
            .or_else(|| self.state.selected())
            .or_else(|| self.state.agents.first());
        let Some(agent) = agent else {
            return div().into_any_element();
        };
        let card = QuotaHoverCardView::from_agent(agent, self.now);
        let band = card.band.unwrap_or(QuotaBand::Green);
        let value = match card.percent {
            Some(percent) => format!("{}%", whole_percent(percent)),
            None => card.state.label().to_string(),
        };

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_1))
            .p(px(theme::SPACE_2))
            .rounded(px(theme::RADIUS_BADGE))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(theme::PILL_BORDER))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(theme::SPACE_2))
                    .child(
                        div()
                            .text_size(px(theme::TYPE_TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(card.name.clone()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(theme::TYPE_VALUE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(band.color()))
                            .child(value),
                    ),
            );

        if let Some(plan) = card.plan.as_deref() {
            body = body.child(
                div()
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(plan.to_string()),
            );
        }
        if let Some(countdown) = card.countdown.as_deref() {
            body = body.child(
                div()
                    .text_size(px(theme::TYPE_VALUE))
                    .text_color(rgb(band.color()))
                    .child(countdown.to_string()),
            );
            if let Some(clock) = card.clock.as_deref() {
                // The exact time sits under the countdown, never instead of it.
                body = body.child(
                    div()
                        .text_size(px(theme::TYPE_LABEL))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(clock.to_string()),
                );
            }
        }
        if let Some(reason) = card.reason.as_deref() {
            body = body.child(
                div()
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(theme::DANGER))
                    .child(reason.to_string()),
            );
        }
        if let Some(help) = card.help.as_deref() {
            body = body.child(
                div()
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(help.to_string()),
            );
        }
        if let Some(last_verified) = card.last_verified.as_deref() {
            body = body.child(
                div()
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(last_verified.to_string()),
            );
        }

        body.into_any_element()
    }

    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SPACE_2))
            .child(
                div()
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(QUOTA_FOOTER),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("quota-refresh")
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(theme::RADIUS_BADGE))
                    .border_1()
                    .border_color(rgb(theme::PILL_BORDER))
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .cursor_pointer()
                    .child("Refresh")
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|panel, _: &MouseUpEvent, _window, cx| {
                            panel.refresh_clicked(cx);
                        }),
                    ),
            )
            .into_any_element()
    }
}

/// One flat quota row: label, band-painted bar plus percent, reset on the
/// right. A degraded row swaps the bar caption for its own reason.
fn quota_row(row: QuotaRowView, mode: ResetClockMode, cx: &mut Context<QuotasPanel>) -> AnyElement {
    let agent_id = row.id.clone();
    let hover_id = row.id.clone();
    let band = row.band;
    let percent = row.percent;
    let bar_color = band.map(QuotaBand::color).unwrap_or(theme::TEXT_MUTED);
    let fill = percent
        .map(|value| BAR_W * (value / 100.0) as f32)
        .unwrap_or(0.0);

    let mut caption = div()
        .w(px(PERCENT_W))
        .flex()
        .justify_end()
        .text_size(px(theme::TYPE_VALUE))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(bar_color));
    caption = match percent {
        Some(value) => caption.child(format!("{}%", whole_percent(value))),
        None => caption.child(row.state_label.clone()),
    };

    let mut right = div()
        .text_size(px(theme::TYPE_LABEL))
        .text_color(rgb(theme::TEXT_MUTED));
    if let Some(reset) = row.reset_for(mode) {
        right = right.child(reset.to_string());
    } else if row.state.is_degraded() {
        if let Some(reason) = row.reason.as_deref() {
            right = right.child(reason.to_string());
        }
    } else if let Some(label) = row.reset_label.as_deref() {
        right = right.child(format!("resets {label}"));
    } else if row.busy {
        right = right.child("Checking\u{2026}");
    } else if let Some(summary) = row.summary.as_deref() {
        right = right.child(summary.to_string());
    }

    div()
        .id(SharedString::from(format!("quota-row-{}", row.id)))
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SPACE_2))
        .px(px(theme::SPACE_1))
        .py(px(2.0))
        .rounded(px(theme::RADIUS_BADGE))
        .cursor_pointer()
        .child(
            div()
                .w(px(LABEL_W))
                .text_size(px(theme::TYPE_VALUE))
                .text_color(rgb(theme::TEXT_PRIMARY))
                .child(row.name.clone()),
        )
        .child(
            div()
                .w(px(BAR_W))
                .h(px(BAR_H))
                .rounded(px(BAR_H * 0.5))
                .overflow_hidden()
                .bg(rgb(TRACK))
                .child(
                    div()
                        .w(px(fill))
                        .h(px(BAR_H))
                        .rounded(px(BAR_H * 0.5))
                        .bg(rgb(bar_color)),
                ),
        )
        .child(caption)
        .child(div().flex_1())
        .child(right)
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |panel, _: &MouseUpEvent, _window, cx| {
                panel.row_clicked(&agent_id, cx);
            }),
        )
        .on_hover(cx.listener(move |panel, hovered: &bool, _window, cx| {
            if *hovered {
                panel.set_hovered(Some(hover_id.clone()), cx);
            } else if panel.state.hovered_id.as_deref() == Some(hover_id.as_str()) {
                panel.set_hovered(None, cx);
            }
        }))
        .into_any_element()
}

/// `quota.Custom(v, 0)`: whole percent, half away from zero.
pub fn whole_percent(percent: f64) -> i64 {
    if percent.is_nan() {
        return 0;
    }
    percent.round() as i64
}

impl Render for QuotasPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.state.rows(self.now);

        let mut marks = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SPACE_2));
        for id in crate::model::quota::QUOTA_AGENT_IDS {
            marks = marks.child(self.ring(id, cx));
        }

        let mut list = div().flex().flex_col().gap(px(2.0));
        for row in rows {
            list = list.child(quota_row(row, self.state.clock_mode, cx));
        }

        let card = self.hover_card();
        let footer = self.footer(cx);

        div()
            .w(px(PANEL_W))
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .p(px(theme::SPACE_3))
            .rounded(px(theme::RADIUS_CARD))
            .bg(rgb(theme::PILL_BG))
            .border_1()
            .border_color(rgb(theme::PILL_BORDER))
            .text_color(rgb(theme::TEXT_PRIMARY))
            .child(marks)
            .child(list)
            .child(card)
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::quota::{agent_name, QuotaAgent, QuotaState, QUOTA_AGENT_IDS};

    #[test]
    fn panel_renders_every_roster_agent_flat() {
        let panel = QuotasPanel::new(
            QuotaPanelState::waiting_roster(),
            QuotaInstant::from_unix(0),
        );
        let rows = panel.rows();
        assert_eq!(rows.len(), QUOTA_AGENT_IDS.len());
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, QUOTA_AGENT_IDS);
        assert!(rows.iter().all(|row| row.percent.is_none()));
        assert_eq!(rows[0].name, agent_name("claude"));
    }

    #[test]
    fn footer_never_reports_a_global_failure_count() {
        assert_eq!(QUOTA_FOOTER, "Just checked");
        assert!(!QUOTA_FOOTER.contains("failed"));
        assert!(!QUOTA_FOOTER.contains("1 "));
    }

    #[test]
    fn whole_percent_rounds_half_away_from_zero() {
        assert_eq!(whole_percent(42.4), 42);
        assert_eq!(whole_percent(42.5), 43);
        assert_eq!(whole_percent(0.0), 0);
        assert_eq!(whole_percent(f64::NAN), 0);
    }

    #[test]
    fn row_click_mode_swaps_the_reset_sentence() {
        let mut agent = QuotaAgent::waiting("claude");
        agent.state = QuotaState::Ok;
        agent.used = Some(30.0);
        agent.reset_5h = Some("2026-12-01T15:45:00Z".to_string());
        let now = QuotaInstant::parse("2026-12-01T10:00:00Z").unwrap();
        let row = QuotaRowView::from_agent(&agent, now);
        assert_eq!(
            row.reset_for(ResetClockMode::Countdown),
            Some("resets in 5h 45m")
        );
        assert_eq!(row.reset_for(ResetClockMode::Clock), Some("resets 3:45 PM"));
    }
}
