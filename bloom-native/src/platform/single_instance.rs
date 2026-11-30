//! Second-launch guard: a named mutex plus an auto-reset reveal event.
//!
//! The names are Bloom-specific and deliberately do NOT reuse the shipping
//! `BloomSingleInstance` mutex, so running the native spike never reveals or
//! blocks the installed `bloom.exe`.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE,
    WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
    INFINITE,
};

pub const DEFAULT_MUTEX: &str = "BloomNativeSingleInstance";
pub const DEFAULT_EVENT: &str = "BloomNativeReveal";

/// Holds the mutex and reveal event for the life of the process.
#[derive(Debug)]
pub struct InstanceGuard {
    mutex: HANDLE,
    event: HANDLE,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.mutex);
            let _ = CloseHandle(self.event);
        }
    }
}

pub enum Claim {
    Primary(InstanceGuard),
    AlreadyRunning,
}

fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Claims the default Bloom native names.
pub fn claim_default() -> anyhow::Result<Claim> {
    claim_named(DEFAULT_MUTEX, DEFAULT_EVENT)
}

/// Claims a named pair. Parameterized so tests never touch the live names.
pub fn claim_named(mutex_name: &str, event_name: &str) -> anyhow::Result<Claim> {
    let mutex_wide = wide(mutex_name);
    let event_wide = wide(event_name);

    unsafe {
        // CreateMutexW returns a handle even when the object already exists; the
        // existence signal is only in GetLastError.
        SetLastError(ERROR_SUCCESS);
        let mutex = CreateMutexW(None, false, PCWSTR(mutex_wide.as_ptr()))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(mutex);
            return Ok(Claim::AlreadyRunning);
        }

        SetLastError(ERROR_SUCCESS);
        match CreateEventW(None, false, false, PCWSTR(event_wide.as_ptr())) {
            Ok(event) => Ok(Claim::Primary(InstanceGuard { mutex, event })),
            Err(err) => {
                let _ = CloseHandle(mutex);
                Err(err.into())
            }
        }
    }
}

/// Signals the primary instance to reveal. Returns false when nothing listens.
pub fn reveal_running(event_name: &str) -> bool {
    let event_wide = wide(event_name);
    unsafe {
        let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_wide.as_ptr())) else {
            return false;
        };
        let signalled = SetEvent(event).is_ok();
        let _ = CloseHandle(event);
        signalled
    }
}

/// Reveals the default instance.
pub fn reveal_default() -> bool {
    reveal_running(DEFAULT_EVENT)
}

impl InstanceGuard {
    /// Raw reveal event, kept alive by the guard for the life of the process.
    pub fn reveal_event(&self) -> HANDLE {
        self.event
    }
}

static REVEAL_PENDING: AtomicBool = AtomicBool::new(false);

/// Blocks on the reveal event off the UI thread and sets a flag the app polls.
///
/// Only the raw value crosses the thread boundary; the guard that owns the
/// handle lives for the whole process, so the event cannot close underneath the
/// waiter.
pub fn watch_reveal(guard: &InstanceGuard) {
    let raw = guard.reveal_event().0 as isize;
    let spawned = std::thread::Builder::new()
        .name("bloom-native-reveal".to_string())
        .spawn(move || {
            let event = HANDLE(raw as *mut _);
            loop {
                let waited = unsafe { WaitForSingleObject(event, INFINITE) };
                if waited != WAIT_OBJECT_0 {
                    break;
                }
                REVEAL_PENDING.store(true, Ordering::SeqCst);
                // The action loop parks instead of polling; the reveal has to
                // wake it or a second launch would look like a no-op.
                super::wake::wake();
            }
        });
    if let Err(err) = spawned {
        eprintln!("reveal watcher unavailable: {err}");
    }
}

/// True once after a second launch asked the primary to reveal.
pub fn take_reveal() -> bool {
    REVEAL_PENDING.swap(false, Ordering::SeqCst)
}

/// The exit code `main` should return for this claim, or `None` to keep running.
///
/// A second launch reveals the first and exits 0, which is what
/// `single_instance_second_launch_exits_zero` asserts.
pub fn exit_code(claim: &Claim) -> Option<i32> {
    match claim {
        Claim::Primary(_) => None,
        Claim::AlreadyRunning => Some(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_second_launch_exits_zero() {
        let tag = std::process::id();
        let mutex_name = format!("BloomNativeTestMutex-{tag}");
        let event_name = format!("BloomNativeTestReveal-{tag}");

        let first = claim_named(&mutex_name, &event_name).expect("first claim");
        assert!(
            matches!(first, Claim::Primary(_)),
            "first launch must own the mutex"
        );
        assert_eq!(exit_code(&first), None);

        assert!(
            reveal_running(&event_name),
            "reveal event must be signalable"
        );

        let second = claim_named(&mutex_name, &event_name).expect("second claim");
        assert!(
            matches!(second, Claim::AlreadyRunning),
            "second launch must detect the running instance"
        );
        assert_eq!(exit_code(&second), Some(0), "second launch exits 0");

        drop(second);
        drop(first);

        let third = claim_named(&mutex_name, &event_name).expect("third claim");
        assert!(
            matches!(third, Claim::Primary(_)),
            "the mutex must free when the owner exits"
        );
    }

    #[test]
    fn reveal_without_a_primary_instance_reports_false() {
        let tag = std::process::id();
        assert!(!reveal_running(&format!(
            "BloomNativeTestReveal-absent-{tag}"
        )));
    }
}
