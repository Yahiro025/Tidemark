//! The only layer that speaks to the OS. Each concern has exactly one owner:
//!
//! - `window.rs` owns HWND styles, z-order, subclassing, and DPI.
//! - `taskbar.rs` owns the read-only taskbar observation (edge, slot, tone).
//! - `single_instance.rs` owns the named mutex and reveal event.
//! - `tray.rs` owns the notification icon and menu.
//! - `hooks.rs` owns shell broadcasts and display changes.
//! - `autostart.rs` owns the HKCU Run value and its one-time rename.
//! - `legacy_recovery.rs` owns the opt-in taskbar repair.
//! - `procinfo.rs` owns the child-process probe the quota shape gate reads.
//! - `shot.rs` owns `PrintWindow` capture for `--shot`.
//! - `settings_file.rs` owns the settings path, atomic write, and watcher.
//! - `accessibility.rs` owns the AccessKit UIA tree for the Settings HWND.
//! - `wake.rs` owns the cross-thread wake that parks the idle action loop.
//! - `clock.rs` owns the local UTC offset the quota reset clock reads.
//! - `glass.rs` owns the acrylic backdrop window under the popover cards.

pub mod accessibility;
pub mod autostart;
pub mod clock;
pub mod glass;
pub mod hooks;
pub mod legacy_recovery;
pub mod procinfo;
pub mod settings_file;
pub mod shot;
pub mod single_instance;
pub mod taskbar;
pub mod tray;
pub mod wake;
pub mod window;
