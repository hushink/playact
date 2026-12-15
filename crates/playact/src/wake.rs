//! Thread-safe wake signals for event-driven tree driving.
//!
//! [`WakeSignal`] can be installed on a [`Blackboard`]; event keys then wake
//! waiters when events are published, so a driver can sleep until either the
//! tree's [`crate::WakeHint::deadline`] or a wake notification arrives instead
//! of ticking every frame.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::blackboard::Blackboard;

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
    /// Publishing an event through an event or broadcast event key then calls
    /// [`WakeSignal::notify`].
    pub fn install(&self, board: &mut Blackboard) {
        let signal = self.clone();
        board.set_wake_notifier(Some(Arc::new(move || signal.notify())));
    }

    /// Blocks until a new notification arrives or `timeout` elapses.
    ///
    /// Returns `true` if at least one notification occurred while waiting.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let guard = self
            .state
            .generation
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let start = *guard;
        let (guard, _) = self
            .state
            .wake
            .wait_timeout(guard, timeout)
            .unwrap_or_else(|poison| poison.into_inner());
        *guard != start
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
}

impl core::fmt::Debug for WakeSignal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WakeSignal")
            .field("generation", &self.generation())
            .finish()
    }
}
