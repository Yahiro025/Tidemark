//! One `WindowKind::Normal` Settings window: three tabs over typed [`Settings`].
//!
//! The window is a pure view. It owns a `Settings` draft, mutates it through
//! [`tabs::apply_edit`], and hands the result to the caller's callbacks; it
//! never touches the registry, the settings file, or another process, because
//! `ui/` has no `platform/` access.
//!
//! The pill is the only quota surface, so this window carries no notch mode,
//! no overlay toggles, and no label probe: every row here maps to a
//! `tidemark-` key the running app reads.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use gpui::{
    actions, div, prelude::*, px, rgb, rgba, size, transparent_black, AnyElement, App, Context,
    FocusHandle, Focusable, Image, ImageFormat, IntoElement, KeyBinding, MouseButton, MouseUpEvent,
    Render, ScrollHandle, SharedString, TitlebarOptions, Window, WindowBounds, WindowControlArea,
    WindowKind, WindowOptions,
};

use crate::model::settings::Settings;
use crate::model::theme;
use crate::ui::assets::INTER_FAMILY;
use crate::ui::marks::{agent_mark, icon};

use super::tabs::{self, about, Control, EditValue, Row, SettingsTab, TabAction};

actions!(
    settings_window,
    [FocusNext, FocusPrev, ActivateFocused, NextTab, PrevTab]
);

/// Keyboard stops in render order: the three tabs, the current tab's
/// actionable rows, then Apply/Save. Every action is wired, so keyboard focus
/// never lands on a non-functional affordance.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FocusStop {
    Tab(SettingsTab),
    Toggle {
        key: &'static str,
        next: bool,
    },
    Agent {
        agent: &'static str,
        next_visible: bool,
    },
    Action(TabAction),
    Apply,
    Save,
}

/// Native control area per macOS traffic light, in left-to-right order.
/// The `u8` repr feeds the element id.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum TrafficLight {
    Close,
    Minimize,
    Zoom,
}

impl TrafficLight {
    /// The GPUI control area that makes the OS own the click: close posts
    /// `WM_CLOSE`, minimize iconifies, maximize toggles restore. No element
    /// mouse handler may sit on a light, or GPUI would swallow the
    /// non-client event before `DefWindowProc` runs it (double toggle).
    fn control_area(self) -> WindowControlArea {
        match self {
            TrafficLight::Close => WindowControlArea::Close,
            TrafficLight::Minimize => WindowControlArea::Min,
            TrafficLight::Zoom => WindowControlArea::Max,
        }
    }
}

pub const WINDOW_W: f32 = 680.0;
pub const WINDOW_H: f32 = 560.0;

/// Sidebar width behind the traffic lights and tabs: roomier than the old
/// 116 px strip, the way the macOS sidebar breathes beside its content.
const SIDEBAR_W: f32 = 172.0;
/// Height of the drawn titlebar band: traffic lights on the left, the tab
/// title on the right, both riding the same baseline rhythm.
const TITLEBAR_H: f32 = 52.0;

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
            // The OS keeps the title for the taskbar and Alt-Tab; the bar
            // itself is hidden so the window can draw traffic lights.
            title: Some(SharedString::from("Tidemark Settings")),
            appears_transparent: true,
            ..Default::default()
        }),
        kind: WindowKind::Normal,
        focus: true,
        show: true,
        is_resizable: true,
        window_min_size: Some(size(px(560.0), px(400.0))),
        ..Default::default()
    }
}

pub type SettingsDraftCallback =
    Box<dyn Fn(&Settings, &mut Window, &mut App) -> anyhow::Result<()> + 'static>;

/// Publishes the draft, active tab, and focused control to UI Automation.
pub type SettingsChangeCallback = Box<dyn Fn(&Settings, SettingsTab, usize, &mut App) + 'static>;

/// One window-less action the app performs for the Settings window.
pub type ActionHook = Box<dyn Fn(&mut App) + 'static>;

/// Restart, reset, quit, and the settings file. The window cannot do any of
/// them itself: process control and file IO belong to `platform/` and
/// `services/`, which `ui/` may not call.
#[derive(Default)]
pub struct SettingsActionHooks {
    pub on_restart: Option<ActionHook>,
    pub on_quit: Option<ActionHook>,
}

/// Everything [`SettingsWindow::with_settings`] needs beyond the draft.
#[derive(Default)]
pub struct SettingsWindowHooks {
    pub actions: SettingsActionHooks,
    /// Applied without writing the file.
    pub on_apply_settings: Option<SettingsDraftCallback>,
    /// Applied and written to the settings file.
    pub on_save_settings: Option<SettingsDraftCallback>,
    /// Draft, tab, and focus changes for the accessibility tree.
    pub on_change: Option<SettingsChangeCallback>,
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
    /// Index into [`Self::focus_stops`]. Mouse and keyboard write the same
    /// slot, so the visible ring and the next keyboard stop never disagree.
    focused: usize,
    body_scroll: ScrollHandle,
    /// The pointer is over a traffic light: all three show their glyphs,
    /// the way hovering one macOS light arms the whole set.
    traffic_hovered: bool,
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
            status: SharedString::from(""),
            dirty: false,
            focused: 0,
            body_scroll: ScrollHandle::new(),
            traffic_hovered: false,
        }
    }

    /// App-global bindings used only inside the Settings key context.
    pub fn bind_keys(cx: &mut App) {
        cx.bind_keys([
            KeyBinding::new("tab", FocusNext, Some("Settings")),
            KeyBinding::new("shift-tab", FocusPrev, Some("Settings")),
            KeyBinding::new("enter", ActivateFocused, Some("Settings")),
            KeyBinding::new("space", ActivateFocused, Some("Settings")),
            KeyBinding::new("ctrl-tab", NextTab, Some("Settings")),
            KeyBinding::new("ctrl-shift-tab", PrevTab, Some("Settings")),
        ]);
    }

    fn tab_position(tab: SettingsTab) -> usize {
        match tab {
            SettingsTab::General => 0,
            SettingsTab::Agents => 1,
            SettingsTab::About => 2,
        }
    }

    fn is_actionable(&self, control: &Control) -> bool {
        match control {
            Control::Toggle { .. } | Control::AgentToggle { .. } => true,
            Control::Action { action } => self.action_hook(*action).is_some(),
            _ => false,
        }
    }

    /// Keyboard stops in render order.
    fn focus_stops(&self) -> Vec<FocusStop> {
        let mut stops = Vec::new();
        for tab in SettingsTab::ALL {
            stops.push(FocusStop::Tab(tab));
        }
        for group in self.active_tab.groups(&self.settings) {
            for row in &group.rows {
                match &row.control {
                    Control::Toggle { key, value } => {
                        stops.push(FocusStop::Toggle { key, next: !*value })
                    }
                    Control::AgentToggle { agent, visible } => stops.push(FocusStop::Agent {
                        agent,
                        next_visible: !*visible,
                    }),
                    Control::Action { action } if self.action_hook(*action).is_some() => {
                        stops.push(FocusStop::Action(*action));
                    }
                    _ => {}
                }
            }
        }
        stops.push(FocusStop::Apply);
        stops.push(FocusStop::Save);
        stops
    }

    pub fn focused_index(&self) -> usize {
        self.focused
    }

    fn report_state(&self, cx: &mut Context<Self>) {
        if let Some(hook) = &self.hooks.on_change {
            hook(&self.settings, self.active_tab, self.focused, cx);
        }
    }

    fn focus_control(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.focused == index {
            return;
        }
        self.focused = index;
        let mut focus_index = SettingsTab::ALL.len();
        let mut item_index = 0;
        for group in self.active_tab.groups(&self.settings) {
            item_index += 1;
            for row in group.rows {
                if self.is_actionable(&row.control) {
                    if focus_index == index {
                        self.body_scroll.scroll_to_item(item_index);
                    }
                    focus_index += 1;
                }
                item_index += 1;
            }
        }
        self.report_state(cx);
        cx.notify();
    }

    pub fn focus_window(&self, window: &mut Window) {
        window.focus(&self.focus_handle);
    }

    /// UI Automation shares keyboard focus and activation with the visual controls.
    pub fn accessibility_action(
        &mut self,
        index: usize,
        activate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index < self.focus_stops().len() {
            self.focus_control(index, cx);
            if activate {
                self.activate_focused(&ActivateFocused, window, cx);
            }
        }
    }

    fn move_focus(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.focus_stops().len().max(1) as isize;
        let next = (self.focused as isize + delta).rem_euclid(len) as usize;
        self.focus_control(next, cx);
    }

    fn focus_next(&mut self, _: &FocusNext, _window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(1, cx);
    }

    fn focus_prev(&mut self, _: &FocusPrev, _window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(-1, cx);
    }

    fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        let position = Self::tab_position(self.active_tab);
        let next = SettingsTab::ALL[(position + 1) % SettingsTab::ALL.len()];
        self.switch_tab(next, window, cx);
    }

    fn prev_tab(&mut self, _: &PrevTab, window: &mut Window, cx: &mut Context<Self>) {
        let position = Self::tab_position(self.active_tab);
        let prev =
            SettingsTab::ALL[(position + SettingsTab::ALL.len() - 1) % SettingsTab::ALL.len()];
        self.switch_tab(prev, window, cx);
    }

    /// Runs the focused stop through the same `edit`/`persist`/`switch_tab`
    /// paths the mouse listeners use.
    fn activate_focused(
        &mut self,
        _: &ActivateFocused,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stop = match self.focus_stops().get(self.focused).copied() {
            Some(stop) => stop,
            None => return,
        };
        match stop {
            FocusStop::Tab(tab) => self.switch_tab(tab, window, cx),
            FocusStop::Toggle { key, next } => self.edit(key, EditValue::Toggle(next), window, cx),
            FocusStop::Agent {
                agent,
                next_visible,
            } => self.edit(
                "tidemark-quota-hidden-agents",
                EditValue::Agent {
                    agent,
                    visible: next_visible,
                },
                window,
                cx,
            ),
            FocusStop::Action(action) => {
                if let Some(hook) = self.action_hook(action) {
                    hook(cx);
                }
            }
            FocusStop::Apply => self.persist(PersistKind::Apply, window, cx),
            FocusStop::Save => self.persist(PersistKind::Save, window, cx),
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
            self.report_state(cx);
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
    /// exactly like a click. Keyboard focus follows the tab.
    pub fn switch_tab(&mut self, tab: SettingsTab, _window: &mut Window, cx: &mut Context<Self>) {
        let position = Self::tab_position(tab);
        if self.active_tab == tab {
            self.focus_control(position, cx);
            return;
        }
        self.active_tab = tab;
        self.focused = position;
        self.body_scroll = ScrollHandle::new();
        self.report_state(cx);
        cx.notify();
    }

    /// Writes one control edit into the draft. A rejected edit keeps the old
    /// value and says why, so the row never shows a value the model refused.
    fn edit(
        &mut self,
        key: &'static str,
        value: EditValue,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tabs::apply_edit(&mut self.settings, key, value) {
            self.dirty = true;
            self.report_state(cx);
            self.set_status("Unsaved changes", cx);
        } else {
            self.set_status("That value is not valid", cx);
        }
    }

    fn action_hook(&self, action: TabAction) -> Option<&ActionHook> {
        match action {
            TabAction::Restart => self.hooks.actions.on_restart.as_ref(),
            TabAction::Quit => self.hooks.actions.on_quit.as_ref(),
        }
    }

    /// Runs whichever save hook is wired.
    fn persist(&mut self, kind: PersistKind, window: &mut Window, cx: &mut Context<Self>) {
        let hook = match kind {
            PersistKind::Apply => &self.hooks.on_apply_settings,
            PersistKind::Save => &self.hooks.on_save_settings,
        };

        if let Some(callback) = hook {
            if let Err(error) = callback(&self.settings, window, cx) {
                self.status = format!("Could not save settings: {error}").into();
                cx.notify();
                return;
            }
            if kind == PersistKind::Save {
                self.dirty = false;
            }
            self.set_status(
                match kind {
                    PersistKind::Apply => "Applied for this session",
                    PersistKind::Save => "Saved",
                },
                cx,
            );
        } else {
            self.set_status(
                match kind {
                    PersistKind::Apply => "Apply is unavailable",
                    PersistKind::Save => "Save is unavailable",
                },
                cx,
            );
        }
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_1))
            .px(px(theme::SPACE_2))
            // Click-to-focus for the sidebar, kept off the traffic bar
            // above so light clicks stay native (see root comment).
            .track_focus(&self.focus_handle);
        for tab in SettingsTab::ALL {
            let selected = tab == self.active_tab;
            let position = Self::tab_position(tab);
            let focused = self.focused == position;
            tabs = tabs.child(tab_button(
                tab,
                selected,
                focused,
                cx.listener(move |this, event, window, cx| {
                    this.select_tab(tab, event, window, cx);
                }),
            ));
        }
        div()
            .flex()
            .flex_col()
            .w(px(SIDEBAR_W))
            .h_full()
            .flex_shrink_0()
            .bg(rgb(theme::SETTINGS_SIDEBAR))
            .child(self.traffic_bar(cx))
            .child(tabs)
            .into_any_element()
    }

    /// The drawn titlebar over the sidebar: traffic lights on a strip that
    /// drags the window everywhere except on the lights themselves.
    fn traffic_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(TITLEBAR_H))
            .pl(px(20.0))
            .child(self.traffic_lights(cx))
            .child(
                div()
                    .h_full()
                    .flex_1()
                    // The OS owns the drag, Aero snap, and double-click
                    // maximize/restore; a mouse handler here would swallow the
                    // non-client event before `DefWindowProc` runs it.
                    .window_control_area(WindowControlArea::Drag),
            )
            .into_any_element()
    }

    /// macOS traffic lights: close, minimize, zoom. Hovering one arms all
    /// three glyphs; a dirty draft dots the close light instead of the ×.
    /// Each light is a native control area, so the OS owns the click and no
    /// mouse handler may sit on one (handling it would swallow the
    /// non-client event before `DefWindowProc` runs it).
    fn traffic_lights(&self, cx: &mut Context<Self>) -> AnyElement {
        let show_glyphs = self.traffic_hovered;
        let dirty = self.dirty;
        let mut row = div().flex().flex_row().items_center().gap(px(8.0));
        for (color, glyph, light) in [
            (
                theme::TRAFFIC_CLOSE,
                if dirty { "•" } else { "×" },
                TrafficLight::Close,
            ),
            (theme::TRAFFIC_MINIMIZE, "−", TrafficLight::Minimize),
            (theme::TRAFFIC_ZOOM, "+", TrafficLight::Zoom),
        ] {
            row = row.child(
                div()
                    .id(("traffic", light as u64))
                    .size(px(12.0))
                    .rounded_full()
                    .bg(rgb(color))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.0))
                    .line_height(px(10.0))
                    .text_color(rgba(theme::TRAFFIC_GLYPH_RGBA))
                    .cursor_pointer()
                    .when(show_glyphs, |dot| dot.child(glyph))
                    .window_control_area(light.control_area())
                    .on_hover(cx.listener(move |this, hovered, _window, cx| {
                        if this.traffic_hovered != *hovered {
                            this.traffic_hovered = *hovered;
                            cx.notify();
                        }
                    })),
            );
        }
        row.into_any_element()
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div()
            .id((self.active_tab.id(), 0usize))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .gap(px(theme::SPACE_3))
            .overflow_y_scroll()
            .track_scroll(&self.body_scroll)
            .pr(px(theme::SPACE_2));

        if self.active_tab == SettingsTab::About {
            body = body.child(about_header(&self.settings));
        }

        // Make rows immediate children so a focused row can scroll into view.
        let mut next_focus = SettingsTab::ALL.len();
        for group in self.active_tab.groups(&self.settings) {
            let mut card = div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .bg(rgb(theme::SETTINGS_CARD))
                .border_1()
                .border_color(rgb(theme::SETTINGS_CARD_EDGE))
                .rounded(px(theme::RADIUS_CARD));
            for (index, row) in group.rows.into_iter().enumerate() {
                let focus_index = self.is_actionable(&row.control).then(|| {
                    let assigned = next_focus;
                    next_focus += 1;
                    assigned
                });
                if index > 0 {
                    card = card.child(
                        div()
                            .h(px(1.0))
                            .ml(px(theme::SPACE_3))
                            .bg(rgb(theme::SETTINGS_DIVIDER)),
                    );
                }
                card = card.child(
                    div()
                        .flex_shrink_0()
                        .px(px(theme::SPACE_3))
                        .child(self.row_view(row, focus_index, cx)),
                );
            }
            let mut section = div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(6.0))
                .child(section_label(group.title));
            // Above the card, not below: under an eleven-row card a footer
            // caption would sit below the fold, unseen.
            if !group.caption.is_empty() {
                section = section.child(group_caption(group.caption));
            }
            section = section.child(card);
            body = body.child(section);
        }
        body.into_any_element()
    }

    fn row_view(&self, row: Row, focus_index: Option<usize>, cx: &mut Context<Self>) -> AnyElement {
        let focused = focus_index == Some(self.focused);
        // Copied before the match below moves the control: agent rows lead
        // with the mark the popover uses.
        let mark = match &row.control {
            Control::AgentToggle { agent, .. } => Some(*agent),
            _ => None,
        };
        let control = match row.control {
            Control::Toggle { key, value } => {
                let focus = focus_index;
                focus_ring(
                    focused,
                    toggle_chip(
                        key,
                        value,
                        cx.listener(move |this, _event, window, cx| {
                            if let Some(index) = focus {
                                this.focus_control(index, cx);
                            }
                            this.edit(key, EditValue::Toggle(!value), window, cx);
                        }),
                    ),
                )
            }
            Control::AgentToggle { agent, visible } => {
                let focus = focus_index;
                focus_ring(
                    focused,
                    agent_toggle_chip(
                        agent,
                        visible,
                        cx.listener(move |this, _event, window, cx| {
                            if let Some(index) = focus {
                                this.focus_control(index, cx);
                            }
                            this.edit(
                                "tidemark-quota-hidden-agents",
                                EditValue::Agent {
                                    agent,
                                    visible: !visible,
                                },
                                window,
                                cx,
                            );
                        }),
                    ),
                )
            }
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
            // Every remaining action is wired: `focus_stops` and the tree agree.
            Control::Action { action } => {
                let focus = focus_index;
                focus_ring(
                    focused,
                    action_button_for(
                        action,
                        cx.listener(move |this, _event, _window, cx| {
                            if let Some(index) = focus {
                                this.focus_control(index, cx);
                            }
                            if let Some(hook) = this.action_hook(action) {
                                hook(cx);
                            }
                        }),
                    ),
                )
            }
        };

        // Agent rows lead with the mark the popover uses. Empty subtitles
        // render nothing, so the agent list stays a dense single-line strip
        // beside two-line rows.
        let mut label_side = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_1()
            .min_w(px(0.0))
            .gap(px(theme::SPACE_2));
        if let Some(agent) = mark {
            label_side = label_side.child(agent_mark(agent, 20.0, theme::TEXT_PRIMARY));
        }
        // Fixed line heights keep row height independent of font metrics.
        // At fractional scales (125%) GPUI does not pixel-snap quads, so a
        // 1 px divider is crisp only where the row pitch lands on a whole
        // device pixel; integer logical heights cannot fix that alone.
        let label_height = if mark.is_some() { 20.0 } else { 18.0 };
        let mut text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(theme::TYPE_TITLE))
                    .line_height(px(label_height))
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child(row.label),
            );
        if !row.desc.is_empty() {
            text = text.child(
                div()
                    .text_size(px(theme::TYPE_LABEL))
                    .line_height(px(14.0))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(row.desc),
            );
        }
        label_side = label_side.child(text);

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SPACE_3))
            .py(px(8.0))
            .child(label_side)
            .child(control)
            .into_any_element()
    }

    /// The tab title riding the titlebar band: a native drag area, so the OS
    /// owns the drag, Aero snap, and double-click maximize/restore the way a
    /// macOS toolbar does. No mouse handler here, or the non-client event
    /// would never reach `DefWindowProc`.
    fn header(&self, _cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(TITLEBAR_H))
            .flex_shrink_0()
            .text_size(px(21.0))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(theme::TEXT_PRIMARY))
            .child(self.active_tab.label())
            .window_control_area(WindowControlArea::Drag)
            .into_any_element()
    }

    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        // Apply/Save are the last two stops, so their indices follow from the
        // same ordered list the keyboard uses.
        let stop_count = self.focus_stops().len().max(2);
        let apply_index = stop_count - 2;
        let save_index = stop_count - 1;
        let apply_focused = self.focused == apply_index;
        let save_focused = self.focused == save_index;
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
            .child(focus_ring(
                apply_focused,
                action_button(
                    "settings-apply",
                    "Apply",
                    false,
                    cx.listener(move |this, _event, window, cx| {
                        this.focus_control(apply_index, cx);
                        this.persist(PersistKind::Apply, window, cx);
                    }),
                ),
            ))
            .child(focus_ring(
                save_focused,
                action_button(
                    "settings-save",
                    "Save",
                    true,
                    cx.listener(move |this, _event, window, cx| {
                        this.focus_control(save_index, cx);
                        this.persist(PersistKind::Save, window, cx);
                    }),
                ),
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
            .flex_row()
            .bg(rgb(theme::SETTINGS_WINDOW_BG))
            .text_color(rgb(theme::TEXT_PRIMARY))
            .text_size(px(theme::TYPE_VALUE))
            .font_family(INTER_FAMILY)
            .key_context("Settings")
            // No `track_focus` here: its click-to-focus listener calls
            // `prevent_default` on every MouseDown inside the root hitbox,
            // and GPUI swallows a handled non-client MouseDown instead of
            // running `DefWindowProc` — killing native drag, snap,
            // double-click zoom, and the Min/Max/Close lights. Tracking
            // lives on the tab strip and the body below, off the chrome.
            .on_action(cx.listener(Self::focus_next))
            .on_action(cx.listener(Self::focus_prev))
            .on_action(cx.listener(Self::activate_focused))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::prev_tab))
            .child(self.sidebar(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .px(px(20.0))
                    .pb(px(20.0))
                    .child(self.header(cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h(px(0.0))
                            .gap(px(14.0))
                            // Click-to-focus for the content, kept off the
                            // titlebar header above so drags stay native.
                            .track_focus(&self.focus_handle)
                            .child(self.body(cx))
                            .child(self.footer(cx)),
                    ),
            )
    }
}

fn section_label(text: &'static str) -> impl IntoElement {
    div()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_size(px(12.0))
        .line_height(px(16.0))
        .text_color(rgb(theme::TEXT_MUTED))
        .child(text)
}

/// The one line above a card that replaces the repeated row subtitles: the
/// same 11 px muted voice as every row description, with a fixed 14 px line
/// so section stacks stay on integer pixels like the rows.
fn group_caption(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(theme::TYPE_LABEL))
        .line_height(px(14.0))
        .text_color(rgb(theme::TEXT_MUTED))
        .child(text)
}

/// The app icon for the About block, decoded once: the paint path only hands
/// GPUI the cached image.
fn about_icon() -> std::sync::Arc<Image> {
    static ICON: LazyLock<std::sync::Arc<Image>> = LazyLock::new(|| {
        std::sync::Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../../../assets/brand/tidemark-icon-256.png").to_vec(),
        ))
    });
    ICON.clone()
}

/// The macOS-style About block: icon, name, version, one-line description,
/// centered above whatever rows the tab keeps (currently none).
fn about_header(settings: &Settings) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .flex_shrink_0()
        .gap(px(4.0))
        .pt(px(theme::SPACE_3))
        .child(
            gpui::img(about_icon())
                .size(px(68.0))
                .flex_shrink_0()
                .rounded(px(16.0)),
        )
        .child(
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_size(px(17.0))
                .text_color(rgb(theme::TEXT_PRIMARY))
                .child("Tidemark"),
        )
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(theme::TEXT_MUTED))
                .child(format!("Version {}", about::display_version(settings))),
        )
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(theme::TEXT_MUTED))
                .child(about::VERSION_BLURB),
        )
        .into_any_element()
}

fn focus_ring(_focused: bool, control: AnyElement) -> AnyElement {
    // No colored ring: mouse and keyboard share one focus slot, so the old
    // terracotta border stuck around the last-clicked control and read as an
    // error. Keyboard focus still moves and is exposed to UI Automation.
    // The border is transparent rather than surface-colored: the ring wraps
    // controls on white cards, gray window, and sidebar alike.
    div()
        .border_1()
        .border_color(transparent_black())
        .rounded(px(theme::RADIUS_BADGE))
        .child(control)
        .into_any_element()
}

fn tab_button(
    tab: SettingsTab,
    selected: bool,
    _focused: bool,
    listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (background, text, glyph) = if selected {
        (
            theme::SETTINGS_SELECTED,
            theme::TEXT_PRIMARY,
            theme::TEXT_PRIMARY,
        )
    } else {
        (
            theme::SETTINGS_SIDEBAR,
            theme::TEXT_MUTED,
            theme::TEXT_MUTED,
        )
    };
    // No focus ring here either: same stuck-outline problem as `focus_ring`.
    let edge = background;

    div()
        .id(tab.id())
        .w_full()
        .px(px(theme::SPACE_2 + 2.0))
        .py(px(5.0))
        .rounded(px(theme::RADIUS_BADGE))
        .border_1()
        .border_color(rgb(edge))
        .bg(rgb(background))
        .text_size(px(theme::TYPE_TITLE))
        .text_color(rgb(text))
        .when(selected, |row| row.font_weight(gpui::FontWeight::SEMIBOLD))
        .cursor_pointer()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(icon(tab.icon(), 14.0, glyph))
                .child(tab.label()),
        )
        .on_mouse_up(MouseButton::Left, listener)
        .into_any_element()
}

fn toggle_chip(
    key: &'static str,
    on: bool,
    listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    toggle_chip_inner((key, 0u64), on, listener)
}

/// Per-agent visibility checkbox. Same visuals and keyboard path as
/// [`toggle_chip`], with a stable id per agent so eleven rows can share one
/// settings key without colliding in GPUI state.
fn agent_toggle_chip(
    agent: &'static str,
    on: bool,
    listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    toggle_chip_inner(
        ("tidemark-quota-hidden-agents", key_hash(agent)),
        on,
        listener,
    )
}

fn toggle_chip_inner(
    id: (&'static str, u64),
    on: bool,
    listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    // A macOS switch: green when on, light gray when off, no text label.
    // VoiceOver and the automation tree read the state from `display_value`.
    div()
        .id(id)
        .h(px(28.0))
        .flex()
        .items_center()
        .justify_end()
        .cursor_pointer()
        .child(
            div()
                .flex()
                .items_center()
                .w(px(40.0))
                .h(px(24.0))
                .px(px(3.0))
                .rounded_full()
                .bg(rgb(if on {
                    theme::SETTINGS_SWITCH_ON
                } else {
                    theme::SETTINGS_CARD_EDGE
                }))
                .when(on, |track| track.justify_end())
                .child(
                    div()
                        .size(px(18.0))
                        .rounded_full()
                        .bg(rgb(theme::SETTINGS_CARD))
                        .border_1()
                        .border_color(rgb(theme::SETTINGS_DIVIDER)),
                ),
        )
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
            (
                theme::SETTINGS_ACCENT,
                theme::SETTINGS_CARD,
                theme::SETTINGS_ACCENT,
            )
        } else {
            (
                theme::SETTINGS_CARD_EDGE,
                theme::SETTINGS_SELECTED,
                theme::TEXT_MUTED,
            )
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
            (theme::SETTINGS_CARD_EDGE, theme::TEXT_PRIMARY)
        } else {
            (theme::SETTINGS_SELECTED, theme::TEXT_MUTED)
        };
        div()
            .id((key, slot))
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(theme::RADIUS_BADGE))
            .border_1()
            .border_color(rgb(border))
            .bg(rgb(theme::SETTINGS_SELECTED))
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
        (
            theme::SETTINGS_ACCENT,
            theme::SETTINGS_ACCENT,
            theme::SETTINGS_CARD,
        )
    } else {
        (
            theme::SETTINGS_CARD_EDGE,
            theme::SETTINGS_CARD,
            theme::TEXT_PRIMARY,
        )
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
    let label = match action {
        TabAction::Restart => "Restart",
        TabAction::Quit => "Quit",
    };
    action_button((action.label(), 0u64), label, false, listener)
}
