//! One `WindowKind::Normal` Settings window with the P2 representative form.
//!
//! No `platform` or `model::settings` coupling yet: the window owns plain
//! `SettingsFormState` data and hands it to save/apply callbacks, so
//! P2-Integrate can persist it from `app.rs` without changing this file.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use gpui::{
    div, prelude::*, px, rgb, size, AnyElement, App, Context, Entity, FocusHandle, Focusable,
    IntoElement, MouseButton, MouseUpEvent, Render, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowKind, WindowOptions,
};

use crate::model::theme;
use crate::ui::text_field::TextField;

pub const WINDOW_W: f32 = 620.0;
pub const WINDOW_H: f32 = 480.0;

/// `--bench-settings` arms this immediately before opening the window; the
/// first `render` records the interval. GPUI 0.2.2 exposes no "first presented
/// frame" callback, so the root view's first render is the measurable proxy —
/// it is the frame whose content the capture sees.
static PAINT_ARMED: AtomicBool = AtomicBool::new(false);
static PAINT_MICROS: AtomicU64 = AtomicU64::new(0);
static PAINT_ARM: Mutex<Option<Instant>> = Mutex::new(None);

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

    fn all() -> [Self; 3] {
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

    fn all() -> [Self; 4] {
        [Self::P80, Self::P90, Self::P96, Self::P100]
    }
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

pub struct SettingsWindow {
    focus_handle: FocusHandle,
    label_field: Entity<TextField>,
    form: SettingsFormState,
    callbacks: SettingsWindowCallbacks,
    status: SharedString,
}

impl SettingsWindow {
    pub fn new(
        form: SettingsFormState,
        callbacks: SettingsWindowCallbacks,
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
                cx.notify();
            }
        })
        .detach();

        Self {
            focus_handle: cx.focus_handle(),
            label_field,
            form,
            callbacks,
            status: SharedString::from("Changes apply to the notch on Apply"),
        }
    }

    pub fn form(&self) -> &SettingsFormState {
        &self.form
    }

    pub fn label_field(&self) -> Entity<TextField> {
        self.label_field.clone()
    }

    fn set_status(&mut self, status: &'static str, cx: &mut Context<Self>) {
        self.status = SharedString::from(status);
        cx.notify();
    }

    fn choose_mode(
        &mut self,
        mode: NotchModeChoice,
        _: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.form.notch_mode != mode {
            self.form.notch_mode = mode;
            self.set_status("Unsaved changes", cx);
        }
    }

    fn choose_opacity(
        &mut self,
        opacity: ThemeOpacityChoice,
        _: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.form.theme_opacity != opacity {
            self.form.theme_opacity = opacity;
            self.set_status("Unsaved changes", cx);
        }
    }

    fn apply(&mut self, _: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        match self.callbacks.on_apply.as_ref() {
            Some(callback) => {
                callback(&self.form, window, cx);
                self.set_status("Applied to the notch", cx);
            }
            None => self.set_status("Apply hook not wired yet", cx),
        }
    }

    fn save(&mut self, _: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        match self.callbacks.on_save.as_ref() {
            Some(callback) => {
                callback(&self.form, window, cx);
                self.set_status("Saved", cx);
            }
            None => self.set_status("Save hook not wired yet", cx),
        }
    }

    fn label_section(&self) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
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

    fn mode_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.form.notch_mode;
        let mut row = div().flex().flex_row().gap(px(theme::SPACE_2));
        for mode in NotchModeChoice::all() {
            row = row.child(option_chip(
                match mode {
                    NotchModeChoice::Fixed => "mode-fixed",
                    NotchModeChoice::Smart => "mode-smart",
                    NotchModeChoice::Peek => "mode-peek",
                },
                mode.label(),
                mode == current,
                cx.listener(move |this, event, window, cx| {
                    this.choose_mode(mode, event, window, cx);
                }),
            ));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(section_label("Notch Mode"))
            .child(row)
            .into_any_element()
    }

    fn opacity_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.form.theme_opacity;
        let mut row = div().flex().flex_row().gap(px(theme::SPACE_2));
        for opacity in ThemeOpacityChoice::all() {
            row = row.child(option_chip(
                match opacity {
                    ThemeOpacityChoice::P80 => "opacity-80",
                    ThemeOpacityChoice::P90 => "opacity-90",
                    ThemeOpacityChoice::P96 => "opacity-96",
                    ThemeOpacityChoice::P100 => "opacity-100",
                },
                opacity.label(),
                opacity == current,
                cx.listener(move |this, event, window, cx| {
                    this.choose_opacity(opacity, event, window, cx);
                }),
            ));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(section_label("Theme Opacity"))
            .child(row)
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
                    .text_color(rgb(theme::TEXT_MUTED))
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

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_3 + theme::SPACE_1))
            .p(px(24.0))
            .bg(rgb(theme::PILL_BG))
            .text_color(rgb(theme::TEXT_PRIMARY))
            .text_size(px(theme::TYPE_VALUE))
            .track_focus(&self.focus_handle)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_1))
                    .child(
                        div()
                            .text_size(px(18.0))
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child("Bloom Settings — Preview"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::TYPE_LABEL))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child("P2 interaction shell: focus, IME, clipboard, and undo."),
                    ),
            )
            .child(self.label_section())
            .child(self.mode_section(cx))
            .child(self.opacity_section(cx))
            .child(div().flex_1())
            .child(self.footer(cx))
    }
}

fn section_label(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(theme::TYPE_LABEL))
        .text_color(rgb(theme::TEXT_MUTED))
        .child(text)
}

fn option_chip(
    id: &'static str,
    label: &'static str,
    selected: bool,
    listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (border, background, text) = if selected {
        (theme::ACCENT, 0x14231d, theme::ACCENT)
    } else {
        (theme::PILL_BORDER, 0x141418, theme::TEXT_MUTED)
    };

    div()
        .id(id)
        .px(px(10.0))
        .py(px(5.0))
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

fn action_button(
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
}
