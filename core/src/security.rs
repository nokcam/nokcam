//! Brute-force protection for the web page password and PIN (spec, section 5.15a).
//! Progressive delay after consecutive failed attempts, without permanent lockout.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockoutDecision {
    Allowed,
    /// Too early to retry — show an honest countdown timer.
    Wait {
        remaining_ms: i64,
    },
}

pub struct RateLimiter {
    max_free_attempts: u32,
    base_pause_ms: i64,
    max_pause_ms: i64,
    consecutive_failures: u32,
    locked_until_ms: Option<i64>,
}

impl RateLimiter {
    pub fn new(max_free_attempts: u32, base_pause_ms: i64, max_pause_ms: i64) -> Self {
        Self {
            max_free_attempts,
            base_pause_ms,
            max_pause_ms,
            consecutive_failures: 0,
            locked_until_ms: None,
        }
    }

    pub fn check(&self, now_ms: i64) -> LockoutDecision {
        match self.locked_until_ms {
            Some(until) if until > now_ms => LockoutDecision::Wait {
                remaining_ms: until - now_ms,
            },
            _ => LockoutDecision::Allowed,
        }
    }

    /// Record a failed attempt. Returns the new delay duration (0 — no delay yet).
    pub fn record_failure(&mut self, now_ms: i64) -> i64 {
        self.consecutive_failures += 1;
        if self.consecutive_failures <= self.max_free_attempts {
            return 0;
        }
        let extra = self.consecutive_failures - self.max_free_attempts - 1;
        let pause = self
            .base_pause_ms
            .saturating_mul(1i64 << extra.min(10))
            .min(self.max_pause_ms);
        self.locked_until_ms = Some(now_ms + pause);
        pause
    }

    /// A successful login resets the failure counter.
    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.locked_until_ms = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_never_locks_forever() {
        let mut limiter = RateLimiter::new(3, 1_000, 60_000);
        for _ in 0..3 {
            assert_eq!(limiter.record_failure(0), 0);
        }
        assert_eq!(limiter.record_failure(0), 1_000);
        assert_eq!(
            limiter.check(500),
            LockoutDecision::Wait { remaining_ms: 500 }
        );
        assert_eq!(limiter.check(1_001), LockoutDecision::Allowed);
        assert_eq!(limiter.record_failure(1_001), 2_000);
        assert_eq!(limiter.record_failure(3_001), 4_000);
        limiter.record_success();
        assert_eq!(limiter.check(10_000), LockoutDecision::Allowed);
        assert_eq!(limiter.record_failure(10_000), 0);
    }
}
