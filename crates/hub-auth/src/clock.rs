//! Injectable clocks for deterministic auth tests.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

/// Source of the current time used by [`crate::AuthService`].
pub trait Clock: Send + Sync {
    /// Returns the current wall-clock time.
    fn now(&self) -> SystemTime;
}

/// Production clock backed by `SystemTime::now()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// Manually controlled clock for tests.
#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<SystemTime>,
}

impl ManualClock {
    /// Creates a clock pinned to `now`.
    pub fn new(now: SystemTime) -> Self {
        Self {
            now: Mutex::new(now),
        }
    }

    /// Sets the current time.
    pub fn set(&self, now: SystemTime) {
        *self.guard() = now;
    }

    /// Advances the current time by `duration` (checked, never panics).
    pub fn advance(&self, duration: Duration) {
        let mut guard = self.guard();
        *guard = guard.checked_add(duration).unwrap_or(*guard);
    }

    fn guard(&self) -> MutexGuard<'_, SystemTime> {
        self.now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Clock for ManualClock {
    fn now(&self) -> SystemTime {
        *self.guard()
    }
}
