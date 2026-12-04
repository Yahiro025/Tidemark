//! The Settings window: three tabs bound to the typed `Settings`.
//!
//! `window.rs` owns layout, listeners, and the action hooks; `tabs/` owns which
//! rows each tab shows and which `tidemark-` key each row writes. The window keeps
//! a `Settings` draft and hands it to the caller's callbacks, so `app.rs`
//! remains the only layer that persists or acts.

pub mod tabs;
pub mod window;

pub use tabs::{
    all_control_bindings, apply_edit, Control, ControlBinding, EditValue, Group, Row, SettingsTab,
    TabAction,
};
pub use window::{
    window_options, SettingsActionHooks, SettingsDraftCallback, SettingsWindow,
    SettingsWindowHooks, WINDOW_H, WINDOW_W,
};
