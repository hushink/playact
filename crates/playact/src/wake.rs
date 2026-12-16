//! Thread-safe wake signals for event-driven tree driving.
//!
//! [`WakeSignal`] can be installed on a [`Blackboard`]; event keys and
//! blackboard mutations then wake waiters, so a driver can sleep until either
//! the tree's [`crate::WakeHint::deadline`] or a wake notification arrives
//! instead of ticking every frame.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::blackboard::Blackboard;
use crate::context::WakeHint;

#[derive(Default)]
struct SignalState {
    generation: Mutex<u64>,
    wake: Condvar,
}

/// A cloneable wake signal backed by a condition variable.
#[derive(Clone, Default)]
pub struct WakeSignal {
    state: Arc<SignalState>,
}

impl WakeSignal {
    /// Creates a new signal with generation zero.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Increments the generation and wakes every waiter.
    pub fn notify(&self) {
        let mut generation = self
            .state
            .generation
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        *generation = generation.wrapping_add(1);
        drop(generation);
        self.state.wake.notify_all();
    }

    /// The current notification generation.
    #[must_use]
    pub fn generation(&self) -> u64 {
        *self
            .state
            .generation
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Installs this signal as the wake notifier of `board`.
    ///
    /// Publishing an event or mutating a blackboard slot then calls
    /// [`WakeSignal::notify`].
    pub fn install(&self, board: &mut Blackboard) {
        let signal = self.clone();
        board.set_wake_notifier(Some(Arc::new(move || signal.notify())));
    }

    /// Blocks until a new notification arrives or `timeout` elapses.
    ///
    /// Returns `true` if at least one notification occurred while waiting.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let deadline = Instant::now().checked_add(timeout);
        let mut guard = self
            .state
            .generation
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let start = *guard;
        loop {
            if *guard != start {
                return true;
            }
            if let Some(deadline) = deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return false;
                }
                let (next, _) = self
                    .state
                    .wake
                    .wait_timeout(guard, remaining)
                    .unwrap_or_else(|poison| poison.into_inner());
                guard = next;
            } else {
                guard = self
                    .state
                    .wake
                    .wait(guard)
                    .unwrap_or_else(|poison| poison.into_inner());
            }
        }
    }

    /// Blocks until a new notification arrives.
    pub fn wait(&self) {
        let mut guard = self
            .state
            .generation
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let start = *guard;
        while *guard == start {
            guard = self
                .state
                .wake
                .wait(guard)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// Waits until the generation differs from `since`, or `timeout` elapses.
    ///
    /// Returns `true` when a notification changed the generation. Capturing
    /// `since` before starting a tick avoids losing notifications that arrive
    /// between the tick and the call to wait.
    pub fn wait_for_change(&self, since: u64, timeout: Option<Duration>) -> bool {
        let mut guard = self
            .state
            .generation
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if *guard != since {
            return true;
        }
        match timeout {
            Some(timeout) => {
                let deadline = Instant::now().checked_add(timeout);
                while *guard == since {
                    if let Some(deadline) = deadline {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            return false;
                        }
                        let (next, _) = self
                            .state
                            .wake
                            .wait_timeout(guard, remaining)
                            .unwrap_or_else(|poison| poison.into_inner());
                        guard = next;
                    } else {
                        guard = self
                            .state
                            .wake
                            .wait(guard)
                            .unwrap_or_else(|poison| poison.into_inner());
                    }
                }
                true
            }
            None => {
                while *guard == since {
                    guard = self
                        .state
                        .wake
                        .wait(guard)
                        .unwrap_or_else(|poison| poison.into_inner());
                }
                true
            }
        }
    }
}

/// The result of waiting for the next tick opportunity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeOutcome {
    /// The hint required immediate polling; no wait was performed.
    Immediate,
    /// A wake notification arrived (or was already pending) before the
    /// deadline.
    Notified,
    /// No notification arrived before the deadline.
    DeadlineElapsed,
}

/// Waits according to a [`WakeHint`] using a [`WakeSignal`], so timer- and
/// event-driven trees do not need to poll every frame.
///
/// Capture [`WakeDriver::generation`] before ticking and pass it to
/// [`WakeDriver::wait`] after the tick to avoid lost wakeups from events
/// published between the tick and the wait.
#[derive(Clone, Debug, Default)]
pub struct WakeDriver {
    signal: WakeSignal,
}

impl WakeDriver {
    /// Creates a driver with a fresh wake signal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A clone of the underlying signal.
    #[must_use]
    pub fn signal(&self) -> WakeSignal {
        self.signal.clone()
    }

    /// Installs the driver's signal on a blackboard so event pushes wake it.
    pub fn install(&self, board: &mut Blackboard) {
        self.signal.install(board);
    }

    /// The current wake generation, to capture before a tick.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.signal.generation()
    }

    /// Waits until the tree (described by `hint`) should tick again.
    ///
    /// `now` is the same time value supplied to the last tick; `observed_generation`
    /// is the generation captured before that tick.
    pub fn wait(&self, hint: WakeHint, now: Duration, observed_generation: u64) -> WakeOutcome {
        if hint.poll {
            return WakeOutcome::Immediate;
        }
        if self.signal.generation() != observed_generation {
            return WakeOutcome::Notified;
        }
        match hint.deadline {
            Some(deadline) => {
                let wait = deadline.saturating_sub(now);
                if wait.is_zero() {
                    WakeOutcome::DeadlineElapsed
                } else if self.signal.wait_for_change(observed_generation, Some(wait)) {
                    WakeOutcome::Notified
                } else {
                    WakeOutcome::DeadlineElapsed
                }
            }
            None if hint.on_event => {
                self.signal.wait_for_change(observed_generation, None);
                WakeOutcome::Notified
            }
            None => WakeOutcome::Immediate,
        }
    }
}

impl core::fmt::Debug for WakeSignal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WakeSignal")
            .field("generation", &self.generation())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_timeout_ignores_spurious_wakeups() {
        let signal = WakeSignal::new();
        let waker = signal.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            waker.state.wake.notify_all();
        });
        let started = Instant::now();
        assert!(!signal.wait_timeout(Duration::from_millis(200)));
        assert!(
            started.elapsed() >= Duration::from_millis(150),
            "spurious wakeup ended the wait early: {:?}",
            started.elapsed()
        );
        handle.join().expect("waker");
        assert_eq!(signal.generation(), 0);
    }
}
