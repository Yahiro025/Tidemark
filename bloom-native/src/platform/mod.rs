//! The only layer that speaks to the OS. Each concern has exactly one owner:
//!
//! - `window.rs` owns HWND styles, z-order, subclassing, and DPI.
//! - `single_instance.rs` owns the named mutex and reveal event.
//! - `tray.rs` owns the notification icon and menu.
//! - `hooks.rs` owns shell broadcasts and display changes.
//! - `legacy_recovery.rs` owns the opt-in taskbar repair.
//! - `shot.rs` owns `PrintWindow` capture for `--shot`.
//! - `settings_file.rs` owns the settings path, atomic write, and watcher.
//! - `audio.rs` owns WASAPI loopback and the visualizer FFT.
//! - `brightness.rs` owns DDC/CI brightness.
//! - `ole.rs` owns the `IDropTarget` drag-and-drop surface.
//! - `power.rs` owns power notifications and battery readings.
//! - `sysinfo.rs` owns memory, network, registry, and display readings.
//! - `accessibility.rs` owns the AccessKit UIA tree for the Settings HWND.
//! - `wake.rs` owns the cross-thread wake that parks the idle action loop.

pub mod accessibility;
pub mod audio;
pub mod brightness;
pub mod hooks;
pub mod legacy_recovery;
pub mod ole;
pub mod power;
pub mod settings_file;
pub mod shot;
pub mod single_instance;
pub mod sysinfo;
pub mod tray;
pub mod wake;
pub mod window;
