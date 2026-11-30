//! Cross-thread wake for the app's action loop.
//!
//! The loop used to poll every 100 ms, which cost ten wakeups a second on an
//! idle desktop and a fullscreen probe on each one. Producers now mark work
//! pending and wake the parked task, so an idle process does nothing at all
//! until a tray command, shell event, DPI change, reveal, or HUD change arrives.
//!
//! The signal is a mutex-guarded flag plus the parked task's waker, so a wake
//! can never be lost between the flag check and the waker install.

use std::sync::Mutex;
use std::task::{Poll, Waker};

#[derive(Default)]
struct State {
    pending: bool,
    waker: Option<Waker>,
}

/// One wake signal. The process uses [`SIGNAL`]; tests make their own so they
/// never race a signal another test happened to set.
pub struct WakeSignal {
    state: Mutex<State>,
}

impl WakeSignal {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                pending: false,
                waker: None,
            }),
        }
    }

    /// Marks work pending and wakes the parked task. Cheap from any thread; the
    /// lock is released before the waker runs.
    pub fn wake(&self) {
        let waker = match self.state.lock() {
            Ok(mut state) => {
                state.pending = true;
                state.waker.take()
            }
            // A poisoned lock can only mean a producer panicked mid-wake. The
            // loop's next park still sees the flag if it can take the lock.
            Err(_) => return,
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Clears the flag and reports whether anything was pending.
    pub fn take(&self) -> bool {
        match self.state.lock() {
            Ok(mut state) => std::mem::take(&mut state.pending),
            Err(_) => true,
        }
    }

    /// Parks until [`wake`](Self::wake) is called, returning at once when work
    /// is already pending.
    pub async fn wait(&self) {
        std::future::poll_fn(|context| {
            let Ok(mut state) = self.state.lock() else {
                // Never park on a signal whose producers all panicked.
                return Poll::Ready(());
            };
            if std::mem::take(&mut state.pending) {
                return Poll::Ready(());
            }
            state.waker = Some(context.waker().clone());
            Poll::Pending
        })
        .await
    }
}

impl Default for WakeSignal {
    fn default() -> Self {
        Self::new()
    }
}

static SIGNAL: WakeSignal = WakeSignal::new();

/// Marks work pending and wakes the action loop.
pub fn wake() {
    SIGNAL.wake();
}

/// Clears the pending flag and reports whether anything was pending.
pub fn take() -> bool {
    SIGNAL.take()
}

/// Parks until [`wake`] is called.
pub async fn wait() {
    SIGNAL.wait().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::task::{Context, Wake};

    struct Counter(AtomicUsize);

    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn idle_wait_parks_without_polling_until_signalled() {
        let signal = WakeSignal::new();
        assert!(!signal.take(), "a fresh signal has nothing pending");

        let counter = Arc::new(Counter(AtomicUsize::new(0)));
        let waker = Waker::from(counter.clone());
        let mut context = Context::from_waker(&waker);

        // First poll parks: the task asks for a wake and returns Pending, which
        // is what keeps the idle loop from waking at all.
        let mut parked = std::pin::pin!(signal.wait());
        assert!(parked.as_mut().poll(&mut context).is_pending());
        assert_eq!(counter.0.load(Ordering::SeqCst), 0, "parking must not spin");
        assert!(
            !signal.take(),
            "nothing is pending before a producer signals"
        );

        signal.wake();
        assert_eq!(
            counter.0.load(Ordering::SeqCst),
            1,
            "wake must wake the parked task"
        );
        assert!(
            parked.as_mut().poll(&mut context).is_ready(),
            "a signalled task must run"
        );
        assert!(!signal.take(), "the flag is consumed by the run");
    }

    #[test]
    fn a_wake_that_arrives_before_the_park_is_not_lost() {
        let signal = WakeSignal::new();
        signal.wake();
        // No waker was ever installed, so the flag itself has to carry the
        // wake: the next park must return immediately instead of hanging.
        let counter = Arc::new(Counter(AtomicUsize::new(0)));
        let waker = Waker::from(counter.clone());
        let mut context = Context::from_waker(&waker);
        let mut parked = std::pin::pin!(signal.wait());
        assert!(parked.as_mut().poll(&mut context).is_ready());
        assert_eq!(counter.0.load(Ordering::SeqCst), 0);
    }
}
