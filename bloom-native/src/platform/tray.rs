//! Tray icon and menu. tray-icon owns a hidden window on the calling thread, so
//! its messages ride GPUI's existing `GetMessageW(None)` loop; there is no
//! second message pump anywhere in the app.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Mutex;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::model::theme;

const MENU_OPEN_SETTINGS: &str = "open-settings";
const MENU_RESTART: &str = "restart";
const MENU_QUIT: &str = "quit";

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

/// Builds the tray icon and menu. Must run on the main thread.
pub fn install() -> anyhow::Result<()> {
    let menu = Menu::new();
    let open_settings = MenuItem::with_id(MENU_OPEN_SETTINGS, "Open Settings", true, None);
    let restart = MenuItem::with_id(MENU_RESTART, "Restart Bloom", true, None);
    let quit = MenuItem::with_id(MENU_QUIT, "Quit Bloom", true, None);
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
        .with_tooltip("Bloom")
        .with_icon(build_icon()?)
        .build()
        .map_err(|err| anyhow::anyhow!("tray icon build failed: {err}"))?;

    TRAY.with(|slot| {
        *slot.borrow_mut() = Some(tray);
    });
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
    install()
}

/// Pops one queued command. The app polls this on its own timer.
pub fn take_command() -> Option<TrayCommand> {
    PENDING.lock().ok()?.pop_front()
}

/// 32x32 matte housing with the accent dot, drawn in code: no icon asset.
fn build_icon() -> anyhow::Result<Icon> {
    let size = 32u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let center = (size as f32 - 1.0) * 0.5;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let distance = (dx * dx + dy * dy).sqrt();
            let index = ((y * size + x) * 4) as usize;
            let color = if distance <= 5.0 {
                theme::SELECTION
            } else if distance <= 15.0 {
                theme::TEXT_PRIMARY
            } else {
                continue;
            };
            rgba[index] = ((color >> 16) & 0xff) as u8;
            rgba[index + 1] = ((color >> 8) & 0xff) as u8;
            rgba[index + 2] = (color & 0xff) as u8;
            rgba[index + 3] = 0xff;
        }
    }
    Icon::from_rgba(rgba, size, size)
        .map_err(|_| anyhow::anyhow!("tray icon rejected the RGBA buffer"))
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
    fn icon_buffer_builds_at_the_requested_size() {
        assert!(build_icon().is_ok(), "tray icon RGBA must be accepted");
    }
}
