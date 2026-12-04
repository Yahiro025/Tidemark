//! Shell hooks: the `TaskbarCreated` broadcast (Explorer restart) and display
//! changes. Deliberately no fullscreen WinEvent hook yet; P2 adds it with the
//! panel, and the notch only needs to know when to re-place itself.

use std::sync::atomic::{AtomicU32, Ordering};

use windows::core::w;
use windows::Win32::UI::WindowsAndMessaging::{RegisterWindowMessageW, WM_DISPLAYCHANGE};

const FLAG_TASKBAR_CREATED: u32 = 1 << 0;
const FLAG_DISPLAY_CHANGED: u32 = 1 << 1;

static TASKBAR_CREATED_MESSAGE: AtomicU32 = AtomicU32::new(0);
static PENDING: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostEvent {
    /// Explorer restarted; the tray icon and any shell anchor must be redone.
    TaskbarCreated,
    /// A monitor was added, removed, or rescaled; the notch must re-solve.
    DisplayChanged,
}

/// Registers the broadcast id once. Safe to call more than once.
pub fn install() {
    let _ = taskbar_created_message();
}

/// The registered `TaskbarCreated` message id, or 0 if registration failed.
pub fn taskbar_created_message() -> u32 {
    let cached = TASKBAR_CREATED_MESSAGE.load(Ordering::SeqCst);
    if cached != 0 {
        return cached;
    }
    let registered = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    TASKBAR_CREATED_MESSAGE.store(registered, Ordering::SeqCst);
    registered
}

/// Called from the notch subclass proc for every message.
pub fn observe(msg: u32) {
    if msg == WM_DISPLAYCHANGE {
        PENDING.fetch_or(FLAG_DISPLAY_CHANGED, Ordering::SeqCst);
        super::wake::wake();
        return;
    }
    let taskbar = taskbar_created_message();
    if taskbar != 0 && msg == taskbar {
        PENDING.fetch_or(FLAG_TASKBAR_CREATED, Ordering::SeqCst);
        super::wake::wake();
    }
}

/// Drains pending host events, in a stable order.
pub fn take_events() -> Vec<HostEvent> {
    let flags = PENDING.swap(0, Ordering::SeqCst);
    let mut events = Vec::new();
    if flags & FLAG_TASKBAR_CREATED != 0 {
        events.push(HostEvent::TaskbarCreated);
    }
    if flags & FLAG_DISPLAY_CHANGED != 0 {
        events.push(HostEvent::DisplayChanged);
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_message_registers_once_and_is_stable() {
        let first = taskbar_created_message();
        assert_ne!(first, 0, "TaskbarCreated must register");
        assert_eq!(first, taskbar_created_message());
    }

    #[test]
    fn observe_maps_messages_to_events_and_drains() {
        let _ = take_events();
        observe(WM_DISPLAYCHANGE);
        assert_eq!(take_events(), vec![HostEvent::DisplayChanged]);
        assert!(take_events().is_empty());
    }
}
