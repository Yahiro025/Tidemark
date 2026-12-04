//! Second-launch guard: a named mutex plus an auto-reset reveal event.
//!
//! 4.0 owns the shipped `TidemarkSingleInstance` name, so a second launch of the
//! native app reveals the running notch and a duplicate never starts. Probes
//! and test scripts set `TIDEMARK_SINGLE_INSTANCE_NAME` to a private name, so a
//! scripted run never reveals or blocks the operator's live `tidemark.exe`.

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

pub const DEFAULT_MUTEX: &str = "TidemarkSingleInstance";
pub const DEFAULT_EVENT: &str = "TidemarkSingleInstanceReveal";

/// Overrides the mutex (and `<name>Reveal` event) for one process tree.
///
/// The probe and soak scripts set it, so they neither collide with a live
/// desktop Tidemark nor signal it.
pub const OVERRIDE_ENV: &str = "TIDEMARK_SINGLE_INSTANCE_NAME";

/// The mutex and reveal-event names this process should use.
pub fn default_names() -> (String, String) {
    let override_name = std::env::var(OVERRIDE_ENV)
        .ok()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    match override_name {
        Some(name) => {
            let event = format!("{name}Reveal");
            (name, event)
        }
        None => (DEFAULT_MUTEX.to_string(), DEFAULT_EVENT.to_string()),
    }
}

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

/// Claims the names this process should own.
pub fn claim_default() -> anyhow::Result<Claim> {
    let (mutex_name, event_name) = default_names();
    claim_named(&mutex_name, &event_name)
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

/// Reveals the instance this process would claim.
pub fn reveal_default() -> bool {
    let (_, event_name) = default_names();
    reveal_running(&event_name)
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
        .name("tidemark-reveal".to_string())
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
        let mutex_name = format!("TidemarkNativeTestMutex-{tag}");
        let event_name = format!("TidemarkNativeTestReveal-{tag}");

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
            "TidemarkNativeTestReveal-absent-{tag}"
        )));
    }

    #[test]
    fn default_mutex_is_the_shipping_4_0_name() {
        assert_eq!(DEFAULT_MUTEX, "TidemarkSingleInstance");
        assert_eq!(DEFAULT_EVENT, "TidemarkSingleInstanceReveal");
    }

    #[test]
    fn override_env_gives_a_probe_its_own_mutex() {
        // The env var is process-wide, so this test serializes against itself
        // and restores the previous value on every exit path.
        use std::sync::Mutex;
        static ENV_LOCK: Mutex<()> = Mutex::new(());
        let _serial = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let previous = std::env::var_os(OVERRIDE_ENV);

        let tag = std::process::id();
        let probe = format!("TidemarkProbe-{tag}");
        std::env::set_var(OVERRIDE_ENV, &probe);
        assert_eq!(
            default_names(),
            (probe.clone(), format!("{probe}Reveal")),
            "the override carries the reveal event"
        );

        let first = claim_default().expect("probe claim");
        assert!(
            matches!(first, Claim::Primary(_)),
            "the probe owns its private mutex"
        );
        let second = claim_default().expect("probe second claim");
        assert!(
            matches!(second, Claim::AlreadyRunning),
            "a second probe with the same name is the duplicate"
        );
        drop(second);

        // A different private name is free while the first one is held, which
        // is the isolation that keeps automated runs off the desktop instance.
        let other = format!("TidemarkProbe-{tag}-other");
        std::env::set_var(OVERRIDE_ENV, &other);
        let isolated = claim_default().expect("isolated claim");
        assert!(matches!(isolated, Claim::Primary(_)));
        drop(isolated);
        drop(first);

        match previous {
            Some(value) => std::env::set_var(OVERRIDE_ENV, value),
            None => std::env::remove_var(OVERRIDE_ENV),
        }
    }
}
