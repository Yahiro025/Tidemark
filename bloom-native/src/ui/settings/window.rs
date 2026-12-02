//! One `WindowKind::Normal` Settings window: three tabs over typed [`Settings`].
//!
//! The window is a pure view. It owns a `Settings` draft, mutates it through
//! [`tabs::apply_edit`], and hands the result to the caller's callbacks; it
//! never touches the registry, the settings file, or another process, because
//! `ui/` has no `platform/` access.
//!
//! The pill is the only quota surface, so this window carries no notch mode,
//! no overlay toggles, and no label probe: every row here maps to a
//! `bloom-` key the running app reads.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use gpui::{
    div, prelude::*, px, rgb, size, AnyElement, App, Context, FocusHandle, Focusable, IntoElement,
    MouseButton, MouseUpEvent, Render, SharedString, TitlebarOptions, Window, WindowBounds,
    WindowKind, WindowOptions,
};

use crate::model::settings::Settings;
use crate::model::theme;

use super::tabs::{self, about, Control, EditValue, Group, Row, SettingsTab, TabAction};

pub const WINDOW_W: f32 = 620.0;
pub const WINDOW_H: f32 = 560.0;

/// `--bench-settings` arms this immediately before opening the window; the
/// first `render` records the interval. GPUI 0.2.2 exposes no "first presented
/// frame" callback, so the root view's first render is the measurable proxy.
static PAINT_ARMED: AtomicBool = AtomicBool::new(false);
static PAINT_MICROS: AtomicU64 = AtomicU64::new(0);
static PAINT_ARM: Mutex<Option<Instant>> = Mutex::new(None);

/// `--bench-tabs` arms this before each programmatic tab switch; the very next
/// render records the interval. `take` makes it one-shot, so two switches that
/// coalesce into one frame can never report the second switch as painted.
static TAB_PAINT_ARM: Mutex<Option<Instant>> = Mutex::new(None);
static TAB_PAINT_MICROS: AtomicU64 = AtomicU64::new(0);

pub fn arm_tab_paint() {
    if let Ok(mut slot) = TAB_PAINT_ARM.lock() {
        *slot = Some(Instant::now());
    }
    TAB_PAINT_MICROS.store(0, Ordering::SeqCst);
}

/// Milliseconds from [`arm_tab_paint`] to the next render, or `None`.
pub fn take_tab_paint_ms() -> Option<f64> {
    let micros = TAB_PAINT_MICROS.load(Ordering::SeqCst);
    (micros > 0).then(|| micros as f64 / 1000.0)
}

fn record_tab_paint() {
    let start = TAB_PAINT_ARM.lock().ok().and_then(|mut slot| slot.take());
    if let Some(start) = start {
        TAB_PAINT_MICROS.store(start.elapsed().as_micros().max(1) as u64, Ordering::SeqCst);
    }
}

pub fn arm_first_paint() {
    if let Ok(mut slot) = PAINT_ARM.lock() {
        *slot = Some(Instant::now());
    }
    PAINT_MICROS.store(0, Ordering::SeqCst);
    PAINT_ARMED.store(true, Ordering::SeqCst);
}

/// Milliseconds from [`arm_first_paint`] to the first render, or `None` while
/// that render has not happened or the probe was already taken.
pub fn take_first_paint_ms() -> Option<f64> {
    let micros = PAINT_MICROS.load(Ordering::SeqCst);
    (micros > 0).then(|| micros as f64 / 1000.0)
}

fn record_first_paint() {
    if !PAINT_ARMED.swap(false, Ordering::SeqCst) {
        return;
    }
    let start = PAINT_ARM.lock().ok().and_then(|slot| *slot);
    if let Some(start) = start {
        // `max(1)` keeps a sub-microsecond render distinguishable from "not
        // measured", which is what `take_first_paint_ms` reports as `None`.
        PAINT_MICROS.store(start.elapsed().as_micros().max(1) as u64, Ordering::SeqCst);
    }
}

/// Window options for the Settings shell. `app.rs` owns window construction;
/// this keeps the `WindowKind::Normal` decision beside the view it opens.
pub fn window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(px(WINDOW_W), px(WINDOW_H)), cx)),
        titlebar: Some(TitlebarOptions {
            title: Some(SharedString::from("Bloom Settings")),
            ..Default::default()
        }),
        kind: WindowKind::Normal,
        focus: true,
        show: true,
        is_resizable: true,
        window_min_size: Some(size(px(520.0), px(400.0))),
        ..Default::default()
    }
}

pub type SettingsDraftCallback = Box<dyn Fn(&Settings, &mut Window, &mut App) + 'static>;

/// A draft edit or tab switch, reported with the tab it happened on. `app.rs`
/// uses it to refresh the AccessKit tree, so the UIA snapshot never lags the
/// painted controls.
pub type SettingsChangeCallback =
    Box<dyn Fn(&Settings, SettingsTab, &mut Window, &mut App) + 'static>;

/// One window-less action the app performs for the Settings window.
pub type ActionHook = Box<dyn Fn(&mut App) + 'static>;

/// Restart, reset, quit, and the settings file. The window cannot do any of
/// them itself: process control and file IO belong to `platform/` and
/// `services/`, which `ui/` may not call.
#[derive(Default)]
pub struct SettingsActionHooks {
    pub on_restart: Option<ActionHook>,
    pub on_reset: Option<ActionHook>,
    pub on_quit: Option<ActionHook>,
    pub on_export: Option<ActionHook>,
    pub on_import: Option<ActionHook>,
}

/// Everything [`SettingsWindow::with_settings`] needs beyond the draft.
#[derive(Default)]
pub struct SettingsWindowHooks {
    pub actions: SettingsActionHooks,
    /// Applied without writing the file.
    pub on_apply_settings: Option<SettingsDraftCallback>,
    /// Applied and written to the settings file.
    pub on_save_settings: Option<SettingsDraftCallback>,
    /// One draft edit, for the accessibility tree and any live preview.
    pub on_change: Option<SettingsChangeCallback>,
    /// A tab switch, for the accessibility tree's selected tab.
    pub on_tab_change: Option<SettingsChangeCallback>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PersistKind {
    Apply,
    Save,
}

pub struct SettingsWindow {
    focus_handle: FocusHandle,
    settings: Settings,
    active_tab: SettingsTab,
    hooks: SettingsWindowHooks,
    status: SharedString,
    dirty: bool,
}

impl SettingsWindow {
    /// Full surface: every tab reads and writes `settings`.
    pub fn with_settings(
        settings: Settings,
        hooks: SettingsWindowHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            settings,
            active_tab: SettingsTab::General,
            hooks,
            status: SharedString::from("Changes apply to the pill on Apply"),
            dirty: false,
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn active_tab(&self) -> SettingsTab {
        self.active_tab
    }

    /// Adopts a settings object after construction. `app.rs` calls this when
    /// the live settings change underneath the window.
    pub fn set_settings(&mut self, settings: Settings, cx: &mut Context<Self>) {
        if self.settings != settings {
            self.settings = settings;
            cx.notify();
        }
    }

    fn set_status(&mut self, status: &'static str, cx: &mut Context<Self>) {
        self.status = SharedString::from(status);
        cx.notify();
    }

    fn select_tab(
        &mut self,
        tab: SettingsTab,
        _: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_tab(tab, window, cx);
    }

    /// Programmatic tab selection for `--bench-tabs` and `--shot-all`. The
    /// accessibility hook fires here too, so a scripted switch updates UIA
    /// exactly like a click.
    pub fn switch_tab(&mut self, tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        let settings = self.settings.clone();
        if let Some(hook) = self.hooks.on_tab_change.as_ref() {
            hook(&settings, tab, window, cx);
        }
        cx.notify();
    }

    /// Writes one control edit into the draft. A rejected edit keeps the old
    /// value and says why, so the row never shows a value the model refused.
    fn edit(
        &mut self,
        key: &'static str,
        value: EditValue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tabs::apply_edit(&mut self.settings, key, value) {
            self.dirty = true;
            let settings = self.settings.clone();
            if let Some(hook) = self.hooks.on_change.as_ref() {
                hook(&settings, self.active_tab, window, cx);
            }
            self.set_status("Unsaved changes", cx);
        } else {
            self.set_status("That value is not valid", cx);
        }
    }

    fn run_action(&mut self, action: TabAction, cx: &mut Context<Self>) {
        let hooks = match action {
            TabAction::Restart => &self.hooks.actions.on_restart,
            TabAction::ResetDefaults => &self.hooks.actions.on_reset,
            TabAction::Quit => &self.hooks.actions.on_quit,
            TabAction::ExportSettings => &self.hooks.actions.on_export,
            TabAction::ImportSettings => &self.hooks.actions.on_import,
        };
        match hooks {
            Some(hook) => {
                hook(cx);
                self.set_status(
                    match action {
                        TabAction::Restart => "Restarting Bloom",
                        TabAction::ResetDefaults => "Resetting settings",
                        TabAction::Quit => "Quitting Bloom",
                        TabAction::ExportSettings => "Exporting settings",
                        TabAction::ImportSettings => "Importing settings",
                    },
                    cx,
                );
            }
            None => {
                let message = match action {
                    TabAction::Restart => "Restart hook not wired yet",
                    TabAction::ResetDefaults => "Reset hook not wired yet",
                    TabAction::Quit => "Quit hook not wired yet",
                    TabAction::ExportSettings => "Export hook not wired yet",
                    TabAction::ImportSettings => "Import hook not wired yet",
                };
                self.set_status(message, cx);
            }
        }
    }

    fn apply(&mut self, _: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.persist(PersistKind::Apply, window, cx);
    }

    fn save(&mut self, _: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.persist(PersistKind::Save, window, cx);
    }

    /// Runs whichever save hook is wired.
    fn persist(&mut self, kind: PersistKind, window: &mut Window, cx: &mut Context<Self>) {
        let hook = match kind {
            PersistKind::Apply => &self.hooks.on_apply_settings,
            PersistKind::Save => &self.hooks.on_save_settings,
        };

        if let Some(callback) = hook {
            callback(&self.settings, window, cx);
            self.dirty = false;
            self.set_status(
                match kind {
                    PersistKind::Apply => "Applied to the pill",
                    PersistKind::Save => "Saved",
                },
                cx,
            );
        } else {
            self.set_status(
                match kind {
                    PersistKind::Apply => "Apply hook not wired yet",
                    PersistKind::Save => "Save hook not wired yet",
                },
                cx,
            );
        }
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut column = div().flex().flex_col().gap(px(theme::SPACE_1)).w(px(140.0));
        for tab in SettingsTab::ALL {
            let selected = tab == self.active_tab;
            column = column.child(tab_button(
                tab,
                selected,
                cx.listener(move |this, event, window, cx| {
                    this.select_tab(tab, event, window, cx);
                }),
            ));
        }
        column.into_any_element()
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div()
            .id(("settings-tab-body", 0u64))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .gap(px(theme::SPACE_3))
            .overflow_y_scroll()
            .pr(px(theme::SPACE_2));

        for group in self.active_tab.groups(&self.settings) {
            body = body.child(self.group_view(group, cx));
        }

        body.into_any_element()
    }

    fn group_view(&self, group: Group, cx: &mut Context<Self>) -> AnyElement {
        let mut card = div()
            .flex()
            .flex_col()
            .rounded(px(theme::RADIUS_CARD))
            .border_1()
            .border_color(rgb(theme::SURFACE_EDGE))
            .bg(rgb(theme::SURFACE))
            .px(px(theme::SPACE_3))
            .py(px(theme::SPACE_1));

        for row in group.rows {
            card = card.child(self.row_view(row, cx));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_1))
            .child(section_label(group.title))
            .child(card)
            .into_any_element()
    }

    fn row_view(&self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let control = match row.control {
            Control::Toggle { key, value } => toggle_chip(
                key,
                value,
                cx.listener(move |this, _event, window, cx| {
                    this.edit(key, EditValue::Toggle(!value), window, cx);
                }),
            ),
            Control::Choice {
                key,
                options,
                value,
            } => choice_chips(key, options, value, cx),
            Control::Stepper {
                key,
                value,
                step,
                min,
                max,
                decimals,
            } => stepper(key, value, step, min, max, decimals, cx),
            Control::Action { action } => action_button_for(
                action,
                cx.listener(move |this, _event, _window, cx| {
                    this.run_action(action, cx);
                }),
            ),
            Control::Readout { value, .. } => plain_value(value),
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SPACE_3))
            .py(px(theme::SPACE_1 + 2.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(theme::TYPE_VALUE))
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child(row.label),
                    )
                    .child(
                        div()
                            .text_size(px(theme::TYPE_LABEL))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(row.desc),
                    ),
            )
            .child(control)
            .into_any_element()
    }

    fn header(&self) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_baseline()
            .gap(px(theme::SPACE_2))
            .child(
                div()
                    .text_size(px(18.0))
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child("Bloom Settings"),
            )
            .child(
                div()
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(format!("{} · {}", about::VERSION_BLURB, about::VERSION)),
            )
            .into_any_element()
    }

    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SPACE_2))
            .child(
                div()
                    .flex_1()
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(if self.dirty {
                        theme::STRIP_AMBER
                    } else {
                        theme::TEXT_MUTED
                    }))
                    .child(self.status.clone()),
            )
            .child(action_button(
                "settings-apply",
                "Apply",
                false,
                cx.listener(Self::apply),
            ))
            .child(action_button(
                "settings-save",
                "Save",
                true,
                cx.listener(Self::save),
            ))
            .into_any_element()
    }
}

impl Focusable for SettingsWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        record_first_paint();
        record_tab_paint();

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_3))
            .p(px(20.0))
            .bg(rgb(theme::SURFACE))
            .text_color(rgb(theme::TEXT_PRIMARY))
            .text_size(px(theme::TYPE_VALUE))
            .track_focus(&self.focus_handle)
            .child(self.header())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.0))
                    .gap(px(theme::SPACE_3))
                    .child(self.sidebar(cx))
                    .child(self.body(cx)),
            )
            .child(self.footer(cx))
    }
}

fn section_label(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(theme::TYPE_LABEL))
        .text_color(rgb(theme::TEXT_MUTED))
        .child(text)
}

fn plain_value(value: String) -> AnyElement {
    div()
        .text_size(px(theme::TYPE_VALUE))
        .text_color(rgb(theme::TEXT_MUTED))
        .child(value)
        .into_any_element()
}

fn tab_button(
    tab: SettingsTab,
    selected: bool,
    listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (background, text) = if selected {
        (theme::HOVER_WASH, theme::SELECTION)
    } else {
        (theme::SURFACE, theme::TEXT_MUTED)
    };

    div()
        .id(tab.id())
        .w_full()
        .px(px(theme::SPACE_2 + 2.0))
        .py(px(5.0))
        .rounded(px(theme::RADIUS_BADGE))
        .bg(rgb(background))
        .text_size(px(theme::TYPE_VALUE))
        .text_color(rgb(text))
        .cursor_pointer()
        .child(tab.label())
        .on_mouse_up(MouseButton::Left, listener)
        .into_any_element()
}

fn toggle_chip(
    key: &'static str,
    on: bool,
    listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (border, background, text) = if on {
        (theme::ACCENT, theme::SURFACE, theme::ACCENT)
    } else {
        (theme::SURFACE_EDGE, theme::HOVER_WASH, theme::TEXT_MUTED)
    };

    div()
        .id((key, 0u64))
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(theme::RADIUS_BADGE))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(background))
        .text_size(px(theme::TYPE_VALUE))
        .text_color(rgb(text))
        .cursor_pointer()
        .child(if on { "On" } else { "Off" })
        .on_mouse_up(MouseButton::Left, listener)
        .into_any_element()
}

fn choice_chips(
    key: &'static str,
    options: &'static [&'static str],
    value: &'static str,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let mut row = div().flex().flex_row().gap(px(theme::SPACE_1));
    for option in options {
        let chosen = *option == value;
        let (border, background, text) = if chosen {
            (theme::ACCENT, theme::SURFACE, theme::ACCENT)
        } else {
            (theme::SURFACE_EDGE, theme::HOVER_WASH, theme::TEXT_MUTED)
        };
        row = row.child(
            div()
                .id((*option, key_hash(key)))
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(theme::RADIUS_BADGE))
                .border_1()
                .border_color(rgb(border))
                .bg(rgb(background))
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(text))
                .cursor_pointer()
                .child(*option)
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _event, window, cx| {
                        this.edit(key, EditValue::Text(option), window, cx);
                    }),
                ),
        );
    }
    row.into_any_element()
}

fn key_hash(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    })
}

fn stepper(
    key: &'static str,
    value: f64,
    step: f64,
    min: f64,
    max: f64,
    decimals: u8,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let lower = (value - step).max(min);
    let upper = (value + step).min(max);
    let precision = decimals as usize;

    let button = |slot: u64,
                  label: &'static str,
                  next: f64,
                  enabled: bool,
                  cx: &mut Context<SettingsWindow>| {
        let (border, text) = if enabled {
            (theme::SURFACE_EDGE, theme::TEXT_PRIMARY)
        } else {
            (theme::HOVER_WASH, theme::TEXT_MUTED)
        };
        div()
            .id((key, slot))
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(theme::RADIUS_BADGE))
            .border_1()
            .border_color(rgb(border))
            .bg(rgb(theme::HOVER_WASH))
            .text_size(px(theme::TYPE_VALUE))
            .text_color(rgb(text))
            .cursor_pointer()
            .child(label)
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _event, window, cx| {
                    this.edit(key, EditValue::Number(next), window, cx);
                }),
            )
            .into_any_element()
    };

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SPACE_1))
        .child(button(1, "−", lower, value > min, cx))
        .child(
            div()
                .min_w(px(46.0))
                .text_size(px(theme::TYPE_VALUE))
                .text_color(rgb(theme::TEXT_PRIMARY))
                .child(format!("{value:.precision$}")),
        )
        .child(button(2, "+", upper, value < max, cx))
        .into_any_element()
}

fn action_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    primary: bool,
    listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (border, background, text) = if primary {
        (theme::SELECTION, theme::SELECTION, theme::SURFACE)
    } else {
        (theme::SURFACE_EDGE, theme::SURFACE, theme::TEXT_PRIMARY)
    };

    div()
        .id(id)
        .px(px(14.0))
        .py(px(6.0))
        .rounded(px(theme::RADIUS_BADGE))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(background))
        .text_size(px(theme::TYPE_VALUE))
        .text_color(rgb(text))
        .cursor_pointer()
        .child(label)
        .on_mouse_up(MouseButton::Left, listener)
        .into_any_element()
}

fn action_button_for(
    action: TabAction,
    listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    action_button((action.label(), 0u64), action.label(), false, listener)
}
