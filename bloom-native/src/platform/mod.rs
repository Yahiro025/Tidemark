//! The only layer that speaks to the OS. Each concern has exactly one owner:
//!
//! - `window.rs` owns HWND styles, z-order, subclassing, and DPI.
//! - `single_instance.rs` owns the named mutex and reveal event.
//! - `tray.rs` owns the notification icon and menu.
//! - `hooks.rs` owns shell broadcasts and display changes.
//! - `legacy_recovery.rs` owns the opt-in taskbar repair.
//! - `shot.rs` owns `PrintWindow` capture for `--shot`.
//! - `settings_file.rs` owns the settings path, atomic write, and watcher.

pub mod hooks;
pub mod legacy_recovery;
pub mod settings_file;
pub mod shot;
pub mod single_instance;
pub mod tray;
pub mod window;
