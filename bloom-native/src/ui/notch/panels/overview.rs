//! Overview panel: the default expanded surface.
//!
//! Timer, shelf, and a one-line host status. The panel owns the pure models and
//! takes the monotonic millisecond value from the app on every tick, so it never
//! reads a clock itself. Drag-out is a callback the app installs: the drop
//! target lives in `platform`, and this file must not reach it.

use gpui::{
    div, prelude::*, px, rgb, AnyElement, App, Context, MouseButton, MouseUpEvent, Render, Window,
};

use crate::model::host::HostSurface;
use crate::model::shelf::{ShelfModel, ShelfSnapshot, MAX_SHELF_ITEMS};
use crate::model::theme;
use crate::model::timer::{TimerModel, TimerStatus, DEFAULT_COUNTDOWN_MS};

/// `(shelf item id)` -> start the OS drag. Installed by the app facade.
pub type ShelfDragOut = Box<dyn Fn(u64, &mut Window, &mut App) + 'static>;

pub struct OverviewPanel {
    timer: TimerModel,
    shelf: ShelfModel,
    host: HostSurface,
    /// Last monotonic tick the app delivered. Button presses reuse it, so a
    /// click between ticks never invents time.
    now_ms: u64,
    on_shelf_drag_out: Option<ShelfDragOut>,
}

impl OverviewPanel {
    pub fn new() -> Self {
        Self {
            timer: TimerModel::countdown(DEFAULT_COUNTDOWN_MS),
            shelf: ShelfModel::new(true),
            host: HostSurface::Standalone,
            now_ms: 0,
            on_shelf_drag_out: None,
        }
    }

    pub fn timer(&self) -> &TimerModel {
        &self.timer
    }

    pub fn shelf(&self) -> &ShelfModel {
        &self.shelf
    }

    pub fn host(&self) -> HostSurface {
        self.host
    }

    /// Advances the countdown/stopwatch to the app's monotonic clock.
    pub fn tick(&mut self, monotonic_ms: u64, cx: &mut Context<Self>) {
        self.now_ms = monotonic_ms;
        let before = self.timer.clone();
        self.timer.tick(monotonic_ms);
        if self.timer != before {
            cx.notify();
        }
    }

    pub fn toggle_timer(&mut self, cx: &mut Context<Self>) {
        self.timer.toggle(self.now_ms);
        cx.notify();
    }

    pub fn reset_timer(&mut self, cx: &mut Context<Self>) {
        self.timer.reset();
        cx.notify();
    }

    pub fn set_countdown(&mut self, duration_ms: u64, cx: &mut Context<Self>) {
        self.timer.set_countdown(duration_ms);
        cx.notify();
    }

    /// Forwards a file drop. `None` when the shelf is full.
    pub fn add_shelf_path(&mut self, path: &str, cx: &mut Context<Self>) -> Option<u64> {
        let added = self.shelf.add_path(path);
        if added.is_some() {
            cx.notify();
        }
        added
    }

    pub fn add_shelf_text(&mut self, text: &str, cx: &mut Context<Self>) -> Option<u64> {
        let added = self.shelf.add_text(text);
        if added.is_some() {
            cx.notify();
        }
        added
    }

    pub fn remove_shelf_item(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let removed = self.shelf.remove(id);
        if removed {
            cx.notify();
        }
        removed
    }

    pub fn set_shelf_persist(&mut self, persist: bool, cx: &mut Context<Self>) {
        if self.shelf.persist() != persist {
            self.shelf.set_persist(persist);
            cx.notify();
        }
    }

    pub fn shelf_snapshot(&self) -> ShelfSnapshot {
        self.shelf.snapshot()
    }

    pub fn restore_shelf(&mut self, snapshot: ShelfSnapshot, cx: &mut Context<Self>) {
        self.shelf = ShelfModel::restore(snapshot);
        cx.notify();
    }

    pub fn set_host(&mut self, host: HostSurface, cx: &mut Context<Self>) {
        if self.host != host {
            self.host = host;
            cx.notify();
        }
    }

    pub fn set_shelf_drag_out(&mut self, handler: ShelfDragOut) {
        self.on_shelf_drag_out = Some(handler);
    }
}

impl Default for OverviewPanel {
    fn default() -> Self {
        Self::new()
    }
}

fn host_label(host: HostSurface) -> &'static str {
    match host {
        HostSurface::MyFinder => "MyFinder",
        HostSurface::Taskbar => "Taskbar",
        HostSurface::Standalone => "Standalone",
    }
}

fn timer_label(status: TimerStatus) -> &'static str {
    match status {
        TimerStatus::Running => "Pause",
        TimerStatus::Idle | TimerStatus::Paused => "Start",
        TimerStatus::Finished => "Restart",
    }
}

fn action_chip(
    id: &'static str,
    label: &'static str,
    primary: bool,
    listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (border, background, text) = if primary {
        (theme::ACCENT, 0x123326, 0xeafff7)
    } else {
        (theme::PILL_BORDER, 0x141418, theme::TEXT_PRIMARY)
    };
    div()
        .id(id)
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(theme::RADIUS_BADGE))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(background))
        .text_size(px(theme::TYPE_LABEL))
        .text_color(rgb(text))
        .cursor_pointer()
        .child(label)
        .on_mouse_up(MouseButton::Left, listener)
        .into_any_element()
}

impl Render for OverviewPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let timer_text = self.timer.display();
        let timer_status = self.timer.status();
        let progress = self.timer.progress();
        let timer_button = timer_label(timer_status);

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(theme::TYPE_TITLE))
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child("Overview"),
            )
            .child(
                div()
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(host_label(self.host)),
            );

        // A finished countdown reads in the accent colour, so the state is not
        // carried by the number alone.
        let timer_color = if timer_status == TimerStatus::Finished {
            theme::ACCENT
        } else {
            theme::TEXT_PRIMARY
        };

        let timer_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SPACE_2))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_1))
                    .child(
                        div()
                            .text_size(px(24.0))
                            .text_color(rgb(timer_color))
                            .child(timer_text),
                    )
                    .child(
                        div()
                            .h(px(3.0))
                            .w(px(160.0))
                            .rounded(px(2.0))
                            .bg(rgb(theme::PILL_BORDER))
                            .child(
                                div()
                                    .h(px(3.0))
                                    .w(px(160.0 * progress))
                                    .rounded(px(2.0))
                                    .bg(rgb(theme::ACCENT)),
                            ),
                    ),
            )
            .child(action_chip(
                "overview-timer-toggle",
                timer_button,
                true,
                cx.listener(|panel, _: &MouseUpEvent, _window, cx| panel.toggle_timer(cx)),
            ))
            .child(action_chip(
                "overview-timer-reset",
                "Reset",
                false,
                cx.listener(|panel, _: &MouseUpEvent, _window, cx| panel.reset_timer(cx)),
            ));

        let mut shelf_section = div().flex().flex_col().gap(px(theme::SPACE_1)).child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(theme::TYPE_LABEL))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(format!("Shelf {}/{}", self.shelf.len(), MAX_SHELF_ITEMS)),
                )
                .child(
                    div()
                        .text_size(px(theme::TYPE_LABEL))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(if self.shelf.persist() {
                            "kept on exit"
                        } else {
                            "cleared on exit"
                        }),
                ),
        );

        if self.shelf.is_empty() {
            shelf_section = shelf_section.child(
                div()
                    .py(px(theme::SPACE_3))
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("Drop files or selected text here."),
            );
        }

        for item in self.shelf.items() {
            let id = item.id;
            shelf_section = shelf_section.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(theme::SPACE_2))
                    .py(px(theme::SPACE_1))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(theme::TYPE_VALUE))
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child(item.name.clone()),
                    )
                    .child(action_chip(
                        // GPUI ids are static, so the row number is appended to
                        // keep each element's id unique.
                        shelf_action_id(id, "drag"),
                        "Drag",
                        false,
                        cx.listener(move |panel, _: &MouseUpEvent, window, cx| {
                            if let Some(handler) = panel.on_shelf_drag_out.as_ref() {
                                handler(id, window, cx);
                            }
                        }),
                    ))
                    .child(action_chip(
                        shelf_action_id(id, "remove"),
                        "Remove",
                        false,
                        cx.listener(move |panel, _: &MouseUpEvent, _window, cx| {
                            panel.remove_shelf_item(id, cx);
                        }),
                    )),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .p(px(theme::SPACE_3))
            .rounded(px(theme::RADIUS_CARD))
            .bg(rgb(theme::PILL_BG))
            .text_color(rgb(theme::TEXT_PRIMARY))
            .child(header)
            .child(timer_row)
            .child(shelf_section)
    }
}

/// Element ids must be `'static`; this keeps each shelf row's buttons distinct
/// without leaking a string per paint.
fn shelf_action_id(id: u64, action: &'static str) -> &'static str {
    const ACTIONS: [&str; 2] = ["drag", "remove"];
    const IDS: [[&str; 10]; 2] = [
        [
            "shelf-drag-1",
            "shelf-drag-2",
            "shelf-drag-3",
            "shelf-drag-4",
            "shelf-drag-5",
            "shelf-drag-6",
            "shelf-drag-7",
            "shelf-drag-8",
            "shelf-drag-9",
            "shelf-drag-10",
        ],
        [
            "shelf-remove-1",
            "shelf-remove-2",
            "shelf-remove-3",
            "shelf-remove-4",
            "shelf-remove-5",
            "shelf-remove-6",
            "shelf-remove-7",
            "shelf-remove-8",
            "shelf-remove-9",
            "shelf-remove-10",
        ],
    ];
    let action_index = ACTIONS
        .iter()
        .position(|name| *name == action)
        .unwrap_or_default();
    // Ids restart at 1 per shelf session; the modulo keeps a restored snapshot
    // with higher ids on a valid static slot instead of panicking.
    let slot = (id.saturating_sub(1) as usize) % IDS[action_index].len();
    IDS[action_index][slot]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_button_label_follows_status() {
        assert_eq!(timer_label(TimerStatus::Idle), "Start");
        assert_eq!(timer_label(TimerStatus::Paused), "Start");
        assert_eq!(timer_label(TimerStatus::Running), "Pause");
        assert_eq!(timer_label(TimerStatus::Finished), "Restart");
    }

    #[test]
    fn guest_host_names_are_the_fixture_spelling() {
        assert_eq!(host_label(HostSurface::MyFinder), "MyFinder");
        assert_eq!(host_label(HostSurface::Taskbar), "Taskbar");
        assert_eq!(host_label(HostSurface::Standalone), "Standalone");
    }

    #[test]
    fn shelf_action_ids_stay_static_and_unique_per_row() {
        assert_eq!(shelf_action_id(1, "drag"), "shelf-drag-1");
        assert_eq!(shelf_action_id(10, "remove"), "shelf-remove-10");
        assert_ne!(shelf_action_id(2, "drag"), shelf_action_id(2, "remove"));
        // A restored id outside the row range still resolves.
        assert!(shelf_action_id(99, "drag").starts_with("shelf-drag-"));
    }
}
