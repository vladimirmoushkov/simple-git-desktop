//! A one-shot gate, the Rust form of the `Task settingsLoaded` that `SavedGitDiscovery` waits on.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// Starts closed; `set` opens it for good. Waiters on any thread wake up.
#[derive(Default)]
pub struct Signal {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Signal {
    pub fn new() -> Self {
        Self::default()
    }

    /// A signal that is already open (C#: `Task.CompletedTask`).
    pub fn completed() -> Self {
        let signal = Self::new();
        signal.set();
        signal
    }

    pub fn set(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }

    pub fn is_set(&self) -> bool {
        *self.open.lock().unwrap()
    }

    /// Waits until the signal is open or the time is up. Returns whether it is open.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut open = self.open.lock().unwrap();
        while !*open {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            open = self.changed.wait_timeout(open, deadline - now).unwrap().0;
        }
        true
    }
}
