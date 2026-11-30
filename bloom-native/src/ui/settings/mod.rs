//! P6 Settings window: five tabs bound to the typed `Settings`.
//!
//! `window.rs` owns layout, listeners, and the `Entity<TextField>` probe;
//! `tabs/` owns which rows each tab shows and which `bloom-` key each row
//! writes. The window keeps a `Settings` draft and hands it to the caller's
//! callbacks, so `app.rs` remains the only layer that persists or acts.

pub mod tabs;
pub mod window;

pub use tabs::{
    all_control_bindings, apply_edit, Control, ControlBinding, EditValue, Group, Row, SettingsTab,
    TabAction,
};
pub use window::{
    notch_mode_choice, theme_opacity_choice, window_options, NotchModeChoice, SettingsActionHooks,
    SettingsDraftCallback, SettingsFormState, SettingsWindow, SettingsWindowCallbacks,
    SettingsWindowHooks, ThemeOpacityChoice, WINDOW_H, WINDOW_W,
};
