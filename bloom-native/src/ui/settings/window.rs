//! One `WindowKind::Normal` Settings window: five tabs over typed [`Settings`].
//!
//! The window is a pure view. It owns a `Settings` draft, mutates it through
//! [`tabs::apply_edit`], and hands the result to the caller's callbacks; it
//! never touches the registry, the settings file, or another process, because
//! `ui/` has no `platform/` access.
//!
//! Two constructors exist so `app.rs` keeps compiling while P6-Integrate wires
//! the full `Entity<Settings>`:
//!
//! - [`SettingsWindow::new`] keeps the P2 contract: the three form fields the
//!   shell always had, with every other tab showing defaults.
//! - [`SettingsWindow::with_settings`] takes the whole typed `Settings`, plus
//!   the action hooks and typed save callbacks the finished surface needs.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use gpui::{
    div, prelude::*, px, rgb, size, AnyElement, App, Context, Entity, FocusHandle, Focusable,
    IntoElement, MouseButton, MouseUpEvent, Render, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowKind, WindowOptions,
};

use crate::model::notch::NotchMode;
use crate::model::settings::Settings;
use crate::model::theme;
use crate::ui::text_field::TextField;

use super::tabs::{self, about, Control, EditValue, Group, Row, SettingsTab, TabAction};

pub const WINDOW_W: f32 = 620.0;
pub const WINDOW_H: f32 = 480.0;

/// `--bench-settings` arms this immediately before opening the window; the
/// first `render` records the interval. GPUI 0.2.2 exposes no "first presented
/// frame" callback, so the root view's first render is the measurable proxy —
/// it is the frame whose content the capture sees.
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotchModeChoice {
    #[default]
    Fixed,
    Smart,
    Peek,
}

impl NotchModeChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fixed => "Fixed",
            Self::Smart => "Smart",
            Self::Peek => "Peek",
        }
    }

    pub fn all() -> [Self; 3] {
        [Self::Fixed, Self::Smart, Self::Peek]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeOpacityChoice {
    P80,
    #[default]
    P90,
    P96,
    P100,
}

impl ThemeOpacityChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::P80 => "0.80",
            Self::P90 => "0.90",
            Self::P96 => "0.96",
            Self::P100 => "1.00",
        }
    }

    pub fn value(self) -> f32 {
        match self {
            Self::P80 => 0.80,
            Self::P90 => 0.90,
            Self::P96 => 0.96,
            Self::P100 => 1.00,
        }
    }

    pub fn all() -> [Self; 4] {
        [Self::P80, Self::P90, Self::P96, Self::P100]
    }
}

/// The typed settings' notch mode as the P2 chip set.
pub fn notch_mode_choice(mode: NotchMode) -> NotchModeChoice {
    match mode {
        NotchMode::Fixed => NotchModeChoice::Fixed,
        NotchMode::Smart => NotchModeChoice::Smart,
        NotchMode::Peek => NotchModeChoice::Peek,
    }
}

/// The typed opacity as the nearest P2 chip. The stack slider above it is the
/// source of truth once the window edits `Settings`; this only seeds the form.
pub fn theme_opacity_choice(opacity: f64) -> ThemeOpacityChoice {
    let mut best = ThemeOpacityChoice::P90;
    let mut distance = f32::MAX;
    for choice in ThemeOpacityChoice::all() {
        let gap = (choice.value() - opacity as f32).abs();
        if gap < distance {
            distance = gap;
            best = choice;
        }
    }
    best
}

/// Plain form data exchanged with the integration layer. Field names match the
/// settings keys P6 will persist; nothing here reads the filesystem.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsFormState {
    pub notch_label: String,
    pub notch_mode: NotchModeChoice,
    pub theme_opacity: ThemeOpacityChoice,
}

pub type SettingsCallback = Box<dyn Fn(&SettingsFormState, &mut Window, &mut App) + 'static>;

/// Save and Apply hooks. Both are optional so the shell renders and edits
/// before `app.rs` wires persistence.
#[derive(Default)]
pub struct SettingsWindowCallbacks {
    pub on_save: Option<SettingsCallback>,
    pub on_apply: Option<SettingsCallback>,
}

impl SettingsWindowCallbacks {
    pub fn new(
        on_save: impl Fn(&SettingsFormState, &mut Window, &mut App) + 'static,
        on_apply: impl Fn(&SettingsFormState, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            on_save: Some(Box::new(on_save)),
            on_apply: Some(Box::new(on_apply)),
        }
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

/// Everything [`SettingsWindow::with_settings`] needs beyond the P2 callbacks.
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
    label_field: Entity<TextField>,
    form: SettingsFormState,
    settings: Settings,
    active_tab: SettingsTab,
    callbacks: SettingsWindowCallbacks,
    hooks: SettingsWindowHooks,
    status: SharedString,
    dirty: bool,
}

impl SettingsWindow {
    /// P2 shell: three form fields, every other tab at its default.
    pub fn new(
        form: SettingsFormState,
        callbacks: SettingsWindowCallbacks,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = Settings {
            notch_mode: match form.notch_mode {
                NotchModeChoice::Fixed => NotchMode::Fixed,
                NotchModeChoice::Smart => NotchMode::Smart,
                NotchModeChoice::Peek => NotchMode::Peek,
            },
            theme_opacity: f64::from(form.theme_opacity.value()),
            ..Settings::default()
        };
        Self::build(
            form,
            settings,
            callbacks,
            SettingsWindowHooks::default(),
            cx,
        )
    }

    /// Full surface: every tab reads and writes `settings`.
    pub fn with_settings(
        settings: Settings,
        callbacks: SettingsWindowCallbacks,
        hooks: SettingsWindowHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        let form = SettingsFormState {
            notch_label: String::new(),
            notch_mode: notch_mode_choice(settings.notch_mode),
            theme_opacity: theme_opacity_choice(settings.theme_opacity),
        };
        Self::build(form, settings, callbacks, hooks, cx)
    }

    fn build(
        form: SettingsFormState,
        settings: Settings,
        callbacks: SettingsWindowCallbacks,
        hooks: SettingsWindowHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        let label_field = cx.new(|cx| TextField::new("Type a notch label, or use a CJK IME…", cx));
        if !form.notch_label.is_empty() {
            label_field.update(cx, |field, cx| {
                field.set_text(form.notch_label.clone(), cx);
            });
        }

        // TextField notifies on every edit; mirroring it here keeps Save's
        // snapshot consistent with what the user sees.
        cx.observe(&label_field, |this, field, cx| {
            let text = field.read(cx).text().to_string();
            if this.form.notch_label != text {
                this.form.notch_label = text;
                this.status = SharedString::from("Unsaved changes");
                this.dirty = true;
                cx.notify();
            }
        })
        .detach();

        Self {
            focus_handle: cx.focus_handle(),
            label_field,
            form,
            settings,
            active_tab: SettingsTab::General,
            callbacks,
            hooks,
            status: SharedString::from("Changes apply to the notch on Apply"),
            dirty: false,
        }
    }

    pub fn form(&self) -> &SettingsFormState {
        &self.form
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn active_tab(&self) -> SettingsTab {
        self.active_tab
    }

    pub fn label_field(&self) -> Entity<TextField> {
        self.label_field.clone()
    }

    /// Adopts a settings object after construction. P6-Integrate calls this
    /// when the live `Entity<Settings>` changes underneath the window.
    pub fn set_settings(&mut self, settings: Settings, cx: &mut Context<Self>) {
        self.settings = settings;
        self.sync_form();
        cx.notify();
    }

    fn sync_form(&mut self) {
        self.form.notch_mode = notch_mode_choice(self.settings.notch_mode);
        self.form.theme_opacity = theme_opacity_choice(self.settings.theme_opacity);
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
            self.sync_form();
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

    /// Runs whichever save hooks are wired. The legacy three-field hook runs
    /// first so the P2 callers keep their exact behaviour, then the typed hook
    /// writes the whole `Settings`.
    fn persist(&mut self, kind: PersistKind, window: &mut Window, cx: &mut Context<Self>) {
        let (legacy, typed) = match kind {
            PersistKind::Apply => (&self.callbacks.on_apply, &self.hooks.on_apply_settings),
            PersistKind::Save => (&self.callbacks.on_save, &self.hooks.on_save_settings),
        };

        let mut hooked = false;
        if let Some(callback) = legacy {
            callback(&self.form, window, cx);
            hooked = true;
        }
        if let Some(callback) = typed {
            callback(&self.settings, window, cx);
            hooked = true;
        }

        if hooked {
            self.dirty = false;
            self.set_status(
                match kind {
                    PersistKind::Apply => "Applied to the notch",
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
        let mut column = div().flex().flex_col().gap(px(theme::SPACE_1)).w(px(132.0));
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

        // The IME and clipboard probe belongs to About: it is a test surface,
        // not a setting.
        if self.active_tab == SettingsTab::About {
            body = body.child(self.label_section());
        }

        body.into_any_element()
    }

    fn group_view(&self, group: Group, cx: &mut Context<Self>) -> AnyElement {
        let mut card = div()
            .flex()
            .flex_col()
            .rounded(px(theme::RADIUS_CARD))
            .border_1()
            .border_color(rgb(theme::PILL_BORDER))
            .bg(rgb(0x141418))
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
            Control::Deferred { note } => div()
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(theme::TEXT_MUTED))
                .child(note)
                .into_any_element(),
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

    fn label_section(&self) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_1))
            .pt(px(theme::SPACE_3))
            .child(section_label("Notch Label / Test Input (CJK IME)"))
            .child(self.label_field.clone())
            .child(
                div()
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("Try Chinese, Japanese, or Korean input, then paste and undo."),
            )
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
                        theme::WARN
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
            .bg(rgb(theme::PILL_BG))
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
        (0x14231d, theme::ACCENT)
    } else {
        (0x141418, theme::TEXT_MUTED)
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
        (theme::ACCENT, 0x14231d, theme::ACCENT)
    } else {
        (theme::PILL_BORDER, 0x141418, theme::TEXT_MUTED)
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
            (theme::ACCENT, 0x14231d, theme::ACCENT)
        } else {
            (theme::PILL_BORDER, 0x141418, theme::TEXT_MUTED)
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
            (theme::PILL_BORDER, theme::TEXT_PRIMARY)
        } else {
            (0x141418, theme::TEXT_MUTED)
        };
        div()
            .id((key, slot))
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(theme::RADIUS_BADGE))
            .border_1()
            .border_color(rgb(border))
            .bg(rgb(0x141418))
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
        (theme::ACCENT, 0x123326, 0xeafff7)
    } else {
        (theme::PILL_BORDER, 0x141418, theme::TEXT_PRIMARY)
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

/// Stable numeric half of an element id. Choice chips share their option text
/// across controls, so the owning key has to supply the discriminator.
fn key_hash(key: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opacity_choices_cover_the_documented_values() {
        let values: Vec<f32> = ThemeOpacityChoice::all()
            .into_iter()
            .map(ThemeOpacityChoice::value)
            .collect();
        assert_eq!(values, vec![0.80, 0.90, 0.96, 1.00]);

        let labels: Vec<&str> = ThemeOpacityChoice::all()
            .into_iter()
            .map(ThemeOpacityChoice::label)
            .collect();
        assert_eq!(labels, vec!["0.80", "0.90", "0.96", "1.00"]);
    }

    #[test]
    fn notch_mode_labels_are_stable() {
        let labels: Vec<&str> = NotchModeChoice::all()
            .into_iter()
            .map(NotchModeChoice::label)
            .collect();
        assert_eq!(labels, vec!["Fixed", "Smart", "Peek"]);
    }

    #[test]
    fn form_defaults_are_fixed_and_point_nine_opacity() {
        let form = SettingsFormState::default();
        assert_eq!(form.notch_mode, NotchModeChoice::Fixed);
        assert_eq!(form.theme_opacity, ThemeOpacityChoice::P90);
        assert!(form.notch_label.is_empty());
    }

    #[test]
    fn typed_settings_seed_the_legacy_form() {
        assert_eq!(notch_mode_choice(NotchMode::Smart), NotchModeChoice::Smart);
        assert_eq!(notch_mode_choice(NotchMode::Peek), NotchModeChoice::Peek);
        assert_eq!(theme_opacity_choice(0.80), ThemeOpacityChoice::P80);
        assert_eq!(theme_opacity_choice(0.95), ThemeOpacityChoice::P96);
        // A stored value between chips snaps to the nearest, never past 1.00.
        assert_eq!(theme_opacity_choice(1.0), ThemeOpacityChoice::P100);
    }
}
