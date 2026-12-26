//! Token-bucket limits for MCP clients (Plan §9.4, `M-03`).
//!
//! The daemon keeps one bucket per MCP client and class of request. Time is passed in
//! as an [`Instant`], so the arithmetic is tested without sleeping.

use std::time::Instant;

/// Lightweight T0 reads: 60 requests a minute.
pub const LIGHT_PER_MINUTE: u32 = 60;
/// Lightweight T0 reads: at most 15 saved requests at once.
pub const LIGHT_BURST: u32 = 15;
/// Heavy T0 compute: 10 requests a minute.
pub const HEAVY_PER_MINUTE: u32 = 10;
/// Heavy T0 compute: at most 2 saved requests at once.
pub const HEAVY_BURST: u32 = 2;
/// Heavy T0 compute: at most 2 jobs run at once for one client.
pub const HEAVY_CONCURRENT: u32 = 2;

/// One request costs this many milli-tokens.
const COST_MILLI: u64 = 1_000;
/// A token is 1000 milli-tokens and a minute is 60 seconds, so the wait in
/// milliseconds for `missing` milli-tokens is `missing * 60 / per_minute`.
const WAIT_NUMERATOR: u64 = 60;
/// One day of idle time is more than enough to fill any bucket of the plan.
const IDLE_CAP_MS: u64 = 86_400_000;

/// A bucket that holds `burst` requests and refills `per_minute` requests every minute.
#[derive(Debug, Clone)]
pub struct TokenBucket {
    per_minute: u32,
    capacity_milli: u64,
    tokens_milli: u64,
    /// The fraction of a milli-token not yet added, as sixtieths of a milli-token.
    credit: u64,
    last: Instant,
}

impl TokenBucket {
    /// A full bucket with `burst` requests that refills `per_minute` each minute.
    ///
    /// # Panics
    ///
    /// Panics when `per_minute` is zero: a bucket that never refills is no limit.
    #[must_use]
    pub fn new(per_minute: u32, burst: u32, now: Instant) -> Self {
        assert!(per_minute > 0, "a bucket that never refills is no limit");
        let capacity_milli = u64::from(burst) * COST_MILLI;
        Self {
            per_minute,
            capacity_milli,
            tokens_milli: capacity_milli,
            credit: 0,
            last: now,
        }
    }

    /// Adds the tokens of the time that passed since the last look.
    fn refill(&mut self, now: Instant) {
        let elapsed_ms = u64::try_from(now.saturating_duration_since(self.last).as_millis())
            .unwrap_or(u64::MAX)
            .min(IDLE_CAP_MS);
        if elapsed_ms == 0 {
            return;
        }
        self.last = now;
        // per_minute tokens a minute is per_minute/60 milli-tokens a millisecond.
        let numerator = self
            .credit
            .saturating_add(u64::from(self.per_minute).saturating_mul(elapsed_ms));
        let added = numerator / 60;
        self.credit = numerator % 60;
        let filled = self.tokens_milli.saturating_add(added);
        if filled >= self.capacity_milli {
            self.tokens_milli = self.capacity_milli;
            self.credit = 0;
        } else {
            self.tokens_milli = filled;
        }
    }

    /// Takes one request, or says how many milliseconds until one is available.
    ///
    /// # Errors
    ///
    /// Returns how many milliseconds to wait when the bucket has no whole token.
    pub fn try_take(&mut self, now: Instant) -> Result<(), u64> {
        self.refill(now);
        if self.tokens_milli >= COST_MILLI {
            self.tokens_milli -= COST_MILLI;
            Ok(())
        } else {
            let missing = COST_MILLI - self.tokens_milli;
            let wait = missing
                .saturating_mul(WAIT_NUMERATOR)
                .div_ceil(u64::from(self.per_minute));
            Err(wait.max(1))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::{Duration, Instant};

    use super::{HEAVY_BURST, HEAVY_PER_MINUTE, LIGHT_BURST, LIGHT_PER_MINUTE, TokenBucket};

    #[test]
    fn rate_limit_light_bursts_then_refills_one_a_second() {
        let base = Instant::now();
        let mut bucket = TokenBucket::new(LIGHT_PER_MINUTE, LIGHT_BURST, base);
        for _ in 0..LIGHT_BURST {
            assert_eq!(bucket.try_take(base), Ok(()));
        }
        assert_eq!(bucket.try_take(base), Err(1_000));
        let almost = base + Duration::from_millis(999);
        assert_eq!(bucket.try_take(almost), Err(1));
        let after = base + Duration::from_secs(1);
        assert_eq!(bucket.try_take(after), Ok(()));
        assert_eq!(bucket.try_take(after), Err(1_000));
    }

    #[test]
    fn rate_limit_heavy_takes_six_seconds_a_token() {
        let base = Instant::now();
        let mut bucket = TokenBucket::new(HEAVY_PER_MINUTE, HEAVY_BURST, base);
        assert_eq!(bucket.try_take(base), Ok(()));
        assert_eq!(bucket.try_take(base), Ok(()));
        assert_eq!(bucket.try_take(base), Err(6_000));
        let after = base + Duration::from_millis(6_000);
        assert_eq!(bucket.try_take(after), Ok(()));
        assert_eq!(bucket.try_take(after), Err(6_000));
    }

    #[test]
    fn rate_limit_carries_fractions_between_short_calls() {
        let base = Instant::now();
        let mut bucket = TokenBucket::new(HEAVY_PER_MINUTE, 1, base);
        assert_eq!(bucket.try_take(base), Ok(()));
        for millis in 1..6_000 {
            let now = base + Duration::from_millis(millis);
            assert!(bucket.try_take(now).is_err(), "{millis} ms was enough");
        }
        let after = base + Duration::from_millis(6_000);
        assert_eq!(bucket.try_take(after), Ok(()));
    }

    #[test]
    fn rate_limit_idle_time_never_passes_the_burst() {
        let base = Instant::now();
        let mut bucket = TokenBucket::new(LIGHT_PER_MINUTE, LIGHT_BURST, base);
        let later = base + Duration::from_secs(3_600);
        for _ in 0..LIGHT_BURST {
            assert_eq!(bucket.try_take(later), Ok(()));
        }
        assert_eq!(bucket.try_take(later), Err(1_000));
    }
}
