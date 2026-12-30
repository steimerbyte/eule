//! Rolling-window rate limiter for motion-triggered still captures.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(60);

/// Enforces `min_interval_seconds` spacing and a rolling `max_per_minute` cap.
#[derive(Debug, Clone)]
pub(crate) struct MotionRateLimiter {
    min_interval: Duration,
    max_per_minute: usize,
    last_acquired: Option<Instant>,
    recent: VecDeque<Instant>,
}

impl MotionRateLimiter {
    pub(crate) fn new(min_interval_seconds: u32, max_per_minute: u32) -> Self {
        let max_per_minute = usize::try_from(max_per_minute).unwrap_or(usize::MAX).max(1);
        Self {
            min_interval: Duration::from_secs(u64::from(min_interval_seconds)),
            max_per_minute,
            last_acquired: None,
            recent: VecDeque::with_capacity(max_per_minute.min(1024)),
        }
    }

    /// Attempts to acquire a capture slot at the injected monotonic clock time.
    pub(crate) fn try_acquire(&mut self, now: Instant) -> bool {
        self.prune(now);
        if let Some(last) = self.last_acquired
            && now.saturating_duration_since(last) < self.min_interval
        {
            return false;
        }
        if self.recent.len() >= self.max_per_minute {
            return false;
        }
        self.recent.push_back(now);
        self.last_acquired = Some(now);
        true
    }

    fn prune(&mut self, now: Instant) {
        while let Some(&oldest) = self.recent.front() {
            if now.saturating_duration_since(oldest) >= WINDOW {
                self.recent.pop_front();
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_min_interval_spacing() {
        let base = Instant::now();
        let mut limiter = MotionRateLimiter::new(5, 30);
        assert!(limiter.try_acquire(base));
        assert!(!limiter.try_acquire(base + Duration::from_millis(4_999)));
        assert!(limiter.try_acquire(base + Duration::from_secs(5)));
        assert!(!limiter.try_acquire(base + Duration::from_millis(9_999)));
        assert!(limiter.try_acquire(base + Duration::from_secs(10)));
    }

    #[test]
    fn enforces_rolling_thirty_per_minute_cap() {
        let base = Instant::now();
        let mut limiter = MotionRateLimiter::new(0, 30);
        for index in 0..30 {
            assert!(limiter.try_acquire(base + Duration::from_secs(index)));
        }
        assert!(!limiter.try_acquire(base + Duration::from_secs(30)));
        // First slot (t=0) expires at t=60s.
        assert!(!limiter.try_acquire(base + Duration::from_secs(59)));
        assert!(limiter.try_acquire(base + Duration::from_secs(60)));
        assert!(!limiter.try_acquire(base + Duration::from_secs(60)));
    }

    #[test]
    fn same_instant_respects_cap_and_zero_interval() {
        let base = Instant::now();
        let mut limiter = MotionRateLimiter::new(0, 2);
        assert!(limiter.try_acquire(base));
        assert!(limiter.try_acquire(base));
        assert!(!limiter.try_acquire(base));
        assert!(limiter.try_acquire(base + Duration::from_secs(60)));
    }

    #[test]
    fn backwards_clock_never_panics_or_allows() {
        let base = Instant::now() + Duration::from_secs(10);
        let mut limiter = MotionRateLimiter::new(5, 30);
        assert!(limiter.try_acquire(base));
        assert!(!limiter.try_acquire(base - Duration::from_secs(1)));
    }
}
