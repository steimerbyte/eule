//! Bounded in-memory failed-attempt limiter with checked time math.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

const MAX_TRACKED_KEYS: usize = 1024;
const FAILURES_BEFORE_BACKOFF: u32 = 5;
const BASE_BACKOFF_SECONDS: u64 = 30;
const MAX_BACKOFF_SECONDS: u64 = 900;
const MAX_BACKOFF_EXPONENT: u32 = 5;
const FAILURE_WINDOW_SECONDS: u64 = 3600;

#[derive(Debug, Clone, Copy)]
struct AttemptState {
    failures: u32,
    last_failure: SystemTime,
    blocked_until: Option<SystemTime>,
}

/// Tracks failure counts per key and blocks after repeated failures.
#[derive(Debug, Default)]
pub(crate) struct AttemptLimiter {
    entries: Mutex<HashMap<String, AttemptState>>,
}

impl AttemptLimiter {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Returns `Err(retry_after_seconds)` while `key` is blocked.
    pub(crate) fn check(&self, key: &str, now: SystemTime) -> Result<(), u64> {
        let mut entries = self.lock();
        let Some(state) = entries.get_mut(key) else {
            return Ok(());
        };
        match state.blocked_until {
            Some(until) if now < until => Err(until
                .duration_since(now)
                .map(|remaining| remaining.as_secs().max(1))
                .unwrap_or(1)),
            Some(_) => {
                state.blocked_until = None;
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Records a failed attempt and arms the backoff at the threshold.
    pub(crate) fn record_failure(&self, key: &str, now: SystemTime) {
        let mut entries = self.lock();
        if !entries.contains_key(key) {
            prune_for_new_key(&mut entries, now);
        }
        let state = entries.entry(key.to_owned()).or_insert(AttemptState {
            failures: 0,
            last_failure: now,
            blocked_until: None,
        });
        if failure_window_elapsed(state.last_failure, now) {
            state.failures = 0;
            state.blocked_until = None;
        }
        state.failures = state.failures.saturating_add(1);
        state.last_failure = now;
        if state.failures >= FAILURES_BEFORE_BACKOFF {
            let seconds = backoff_seconds(state.failures);
            state.blocked_until = Some(add_seconds(now, seconds));
        }
    }

    /// Clears the state for `key` after a successful attempt.
    pub(crate) fn clear(&self, key: &str) {
        self.lock().remove(key);
    }

    /// Clears every tracked key.
    pub(crate) fn reset(&self) {
        self.lock().clear();
    }

    #[cfg(test)]
    fn tracked_keys_for_test(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, AttemptState>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn add_seconds(now: SystemTime, seconds: u64) -> SystemTime {
    let capped = seconds.min(MAX_BACKOFF_SECONDS);
    now.checked_add(Duration::from_secs(capped))
        .or_else(|| now.checked_add(Duration::from_secs(MAX_BACKOFF_SECONDS)))
        .unwrap_or(now)
}

fn backoff_seconds(failures: u32) -> u64 {
    let exponent = failures
        .saturating_sub(FAILURES_BEFORE_BACKOFF)
        .min(MAX_BACKOFF_EXPONENT);
    BASE_BACKOFF_SECONDS
        .saturating_mul(1_u64 << exponent)
        .min(MAX_BACKOFF_SECONDS)
}

fn failure_window_elapsed(last_failure: SystemTime, now: SystemTime) -> bool {
    match now.duration_since(last_failure) {
        Ok(elapsed) => elapsed.as_secs() >= FAILURE_WINDOW_SECONDS,
        Err(_) => false,
    }
}

fn prune_for_new_key(entries: &mut HashMap<String, AttemptState>, now: SystemTime) {
    entries.retain(|_, state| !is_expired(state, now));
    while entries.len() >= MAX_TRACKED_KEYS {
        let oldest = entries
            .iter()
            .min_by_key(|(_, state)| state.last_failure)
            .map(|(key, _)| key.clone());
        let Some(oldest) = oldest else {
            break;
        };
        entries.remove(&oldest);
    }
}

fn is_expired(state: &AttemptState, now: SystemTime) -> bool {
    let unblocked = state.blocked_until.is_none_or(|until| now >= until);
    unblocked && failure_window_elapsed(state.last_failure, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_798_632_000 + seconds)
    }

    #[test]
    fn blocks_after_threshold_and_backs_off_with_checked_math() {
        let limiter = AttemptLimiter::new();
        let now = at(0);
        for _ in 0..4 {
            limiter.record_failure("key", now);
            assert!(limiter.check("key", now).is_ok());
        }
        limiter.record_failure("key", now);
        assert_eq!(limiter.check("key", now), Err(30));
        assert_eq!(limiter.check("key", at(29)), Err(1));
        assert!(limiter.check("key", at(30)).is_ok());
        limiter.record_failure("key", at(30));
        assert_eq!(limiter.check("key", at(30)), Err(60));
        assert!(limiter.check("key", at(90)).is_ok());
        limiter.record_failure("key", at(90));
        assert_eq!(limiter.check("key", at(90)), Err(120));
        for _ in 0..10 {
            limiter.record_failure("key", at(900));
        }
        assert_eq!(limiter.check("key", at(900)), Err(900));
        assert!(limiter.check("key", at(1_800)).is_ok());
        limiter.clear("key");
        assert!(limiter.check("key", at(1_800)).is_ok());
    }

    #[test]
    fn bounds_tracked_keys_and_handles_backwards_clock() {
        let limiter = AttemptLimiter::new();
        let now = at(0);
        for index in 0..(MAX_TRACKED_KEYS + 100) {
            limiter.record_failure(&format!("key-{index}"), now);
        }
        assert_eq!(limiter.tracked_keys_for_test(), MAX_TRACKED_KEYS);
        let before = at(0) - Duration::from_secs(10);
        limiter.record_failure("backwards", before);
        assert!(limiter.check("backwards", before).is_ok());
        let huge = SystemTime::UNIX_EPOCH + Duration::from_secs(u64::MAX / 2);
        for _ in 0..5 {
            limiter.record_failure("huge", huge);
        }
        // Overflowing clock addition falls back to the bounded cap without panicking.
        assert_eq!(add_seconds(huge, 30), huge);
        assert!(limiter.check("huge", huge).is_ok());
    }
}
