//! P2 Settings window shell.
//!
//! The window is a representative form, not the finished Settings surface: it
//! proves that a `WindowKind::Normal` window can be opened, focused, typed into
//! with a CJK IME, and closed. The form state is plain data so P6 can swap the
//! shell for tabs without touching this contract.

pub mod window;

pub use window::{
    window_options, NotchModeChoice, SettingsFormState, SettingsWindow, SettingsWindowCallbacks,
    ThemeOpacityChoice, WINDOW_H, WINDOW_W,
};
