//! Volume and brightness key presses for the on-demand HUD.
//!
//! Windows has no brightness-change notification, and intercepting the shell's
//! own volume handling would break the OSD, so the only zero-polling source that
//! covers both keys is a low-level keyboard hook. The hook does one thing:
//! recognise an overlay key, queue it, and hand the event straight back with
//! `CallNextHookEx`. The volume percent is read later on the UI thread, so the
//! hook never blocks input behind a COM call.
//!
//! A low-level hook only fires on the thread that installed it, which is why
//! [`install`] must be called from the thread that runs the GPUI message loop.

use std::sync::OnceLock;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};

/// What the user asked the overlay layer for. The value is read on the UI
/// thread, never in the hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudTrigger {
    Volume,
    Brightness,
}

/// OEM keys many keyboards emit for display brightness. They are not in the
/// `VK_` enum because Windows never assigned them a name.
const VK_BRIGHTNESS_DOWN: u32 = 0x6f;
const VK_BRIGHTNESS_UP: u32 = 0x70;
const VK_VOLUME_MUTE: u32 = 0xad;
const VK_VOLUME_DOWN: u32 = 0xae;
const VK_VOLUME_UP: u32 = 0xaf;

/// `LLKHF_INJECTED`: a synthetic key (an automation tool or a media app) still
/// changes the system volume, but it must not look like a hardware press.
const LLKHF_INJECTED: u32 = 0x10;

static SINK: OnceLock<flume::Sender<HudTrigger>> = OnceLock::new();

/// Removes the hook when the process runtime is dropped.
pub struct HudTriggerGuard {
    handle: HHOOK,
}

impl Drop for HudTriggerGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWindowsHookEx(self.handle);
        }
    }
}

/// Installs the keyboard hook. `None` when Windows refuses the hook, which
/// leaves the notch running without a live HUD trigger.
pub fn install(sender: flume::Sender<HudTrigger>) -> Option<HudTriggerGuard> {
    let _ = SINK.set(sender);
    let handle = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0) }.ok()?;
    Some(HudTriggerGuard { handle })
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let message = wparam.0 as u32;
        if message == WM_KEYDOWN || message == WM_SYSKEYDOWN {
            let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            if event.flags.0 & LLKHF_INJECTED == 0 {
                if let Some(trigger) = trigger_for(event.vkCode) {
                    if let Some(sink) = SINK.get() {
                        // Unbounded and allocation-only: the hook must return
                        // before Windows' input queue waits on it.
                        let _ = sink.send(trigger);
                    }
                    super::wake::wake();
                }
            }
        }
    }
    // Never swallow the key: the shell's own OSD and volume change still run.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The overlay key a virtual-key code maps to, or `None` for every other key.
pub fn trigger_for(vk: u32) -> Option<HudTrigger> {
    match vk {
        VK_VOLUME_MUTE | VK_VOLUME_DOWN | VK_VOLUME_UP => Some(HudTrigger::Volume),
        VK_BRIGHTNESS_DOWN | VK_BRIGHTNESS_UP => Some(HudTrigger::Brightness),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_overlay_keys_map_to_a_trigger() {
        assert_eq!(trigger_for(VK_VOLUME_UP), Some(HudTrigger::Volume));
        assert_eq!(trigger_for(VK_VOLUME_DOWN), Some(HudTrigger::Volume));
        assert_eq!(trigger_for(VK_VOLUME_MUTE), Some(HudTrigger::Volume));
        assert_eq!(trigger_for(VK_BRIGHTNESS_UP), Some(HudTrigger::Brightness));
        assert_eq!(
            trigger_for(VK_BRIGHTNESS_DOWN),
            Some(HudTrigger::Brightness)
        );

        // Ordinary typing must pass through with no work at all.
        for vk in [0x41, 0x0d, 0x20, 0x5b, 0x7b] {
            assert_eq!(trigger_for(vk), None, "vk {vk:#x} is not an overlay key");
        }
    }
}
