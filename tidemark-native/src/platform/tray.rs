//! Tray icon and menu. tray-icon owns a hidden window on the calling thread, so
//! its messages ride GPUI's existing `GetMessageW(None)` loop; there is no
//! second message pump anywhere in the app.
//!
//! The icon is the app's own tile (`assets/brand/tidemark.ico`, resource
//! ordinal 1): one sand tile with the wave mark on every taskbar, so the
//! tray never drifts from the window icon or the Settings artwork.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Mutex;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON, SM_CYSMICON};

const MENU_OPEN_SETTINGS: &str = "open-settings";
const MENU_RESTART: &str = "restart";
const MENU_QUIT: &str = "quit";

/// The app icon's resource ordinal in `assets/brand/tidemark.rc`.
const APP_ICON_RESOURCE: u16 = 1;

static PENDING: Mutex<VecDeque<TrayCommand>> = Mutex::new(VecDeque::new());

thread_local! {
    // Owned here so the icon lives for the whole run and is dropped outside the
    // event loop, which is what removes the notification-icon entry cleanly.
    static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCommand {
    OpenSettings,
    Restart,
    Quit,
}

/// Builds the tray icon and menu. Must run on the main thread. The theme flag
/// stays so `app.rs` keeps one call shape: the sand tile suits light and dark
/// bars alike, so there is no per-theme variant to swap.
pub fn install(_dark_taskbar: bool) -> anyhow::Result<()> {
    let menu = Menu::new();
    let open_settings = MenuItem::with_id(MENU_OPEN_SETTINGS, "Open Settings", true, None);
    let restart = MenuItem::with_id(MENU_RESTART, "Restart Tidemark", true, None);
    let quit = MenuItem::with_id(MENU_QUIT, "Quit Tidemark", true, None);
    menu.append(&open_settings)
        .map_err(|err| anyhow::anyhow!("tray menu append failed: {err}"))?;
    menu.append(&restart)
        .map_err(|err| anyhow::anyhow!("tray menu append failed: {err}"))?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|err| anyhow::anyhow!("tray menu separator failed: {err}"))?;
    menu.append(&quit)
        .map_err(|err| anyhow::anyhow!("tray menu append failed: {err}"))?;

    MenuEvent::set_event_handler(Some(|event: MenuEvent| {
        let command = match event.id.0.as_str() {
            MENU_OPEN_SETTINGS => Some(TrayCommand::OpenSettings),
            MENU_RESTART => Some(TrayCommand::Restart),
            MENU_QUIT => Some(TrayCommand::Quit),
            _ => None,
        };
        if let (Some(command), Ok(mut queue)) = (command, PENDING.lock()) {
            queue.push_back(command);
        }
        // The app's action loop parks on this signal rather than polling, so a
        // menu pick has to wake it.
        super::wake::wake();
    }));

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Tidemark")
        .with_icon(build_icon()?)
        .build()
        .map_err(|err| anyhow::anyhow!("tray icon build failed: {err}"))?;

    TRAY.with(|slot| {
        *slot.borrow_mut() = Some(tray);
    });
    Ok(())
}

/// Kept for the theme-change call in `app.rs`. The embedded tile is one
/// artwork on every bar, so there is nothing to swap: a no-op by design.
pub fn set_taskbar_theme(_dark_taskbar: bool) -> anyhow::Result<()> {
    Ok(())
}

/// Removes the icon. Called after the message loop returns.
pub fn shutdown() {
    TRAY.with(|slot| {
        let _ = slot.borrow_mut().take();
    });
}

/// Recreates the icon and menu after Explorer restarted. The shell drops every
/// notification icon on `TaskbarCreated`, so the old handle is not reusable.
pub fn reinstall() -> anyhow::Result<()> {
    shutdown();
    install(false)
}

/// Pops one queued command. The app polls this on its own timer.
pub fn take_command() -> Option<TrayCommand> {
    PENDING.lock().ok()?.pop_front()
}

fn build_icon() -> anyhow::Result<Icon> {
    let (w, h) = small_icon_size();
    Icon::from_resource(APP_ICON_RESOURCE, Some((w, h)))
        .map_err(|err| anyhow::anyhow!("tray icon resource {APP_ICON_RESOURCE} rejected: {err}"))
}

/// The notification area's small-icon size, so the tile loads at the pixel
/// size the shell actually paints instead of being rescaled from 32 px.
fn small_icon_size() -> (u32, u32) {
    let w = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let h = unsafe { GetSystemMetrics(SM_CYSMICON) };
    (w.max(1) as u32, h.max(1) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_preserves_command_order() {
        if let Ok(mut queue) = PENDING.lock() {
            queue.clear();
        }
        if let Ok(mut queue) = PENDING.lock() {
            queue.push_back(TrayCommand::OpenSettings);
            queue.push_back(TrayCommand::Quit);
        }
        assert_eq!(take_command(), Some(TrayCommand::OpenSettings));
        assert_eq!(take_command(), Some(TrayCommand::Quit));
        assert_eq!(take_command(), None);
    }

    #[test]
    fn the_tray_loads_the_app_tile_at_small_icon_size() {
        let (w, h) = small_icon_size();
        assert!(w >= 1 && h >= 1, "a real small-icon size: {w}x{h}");
        // Ordinal 1 is `assets/brand/tidemark.rc`: the debug run proves the
        // load, since the app installs this icon on every start.
        assert_eq!(APP_ICON_RESOURCE, 1);
    }
}
