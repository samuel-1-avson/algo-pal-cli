//! Clock abstraction with wall-clock and simulated implementations.
//!
//! Pure crates take a [`Clock`] instead of reading the system time, so tests and
//! backtests can drive time explicitly. Only [`WallClock`] touches the system
//! clock; [`SimClock`] is fully deterministic.

use std::sync::{Mutex, MutexGuard, PoisonError};

use jiff::{SignedDuration, Timestamp};

use crate::error::CoreError;

/// Source of the current instant.
///
/// Implementations must be safe to share across threads; the trait is used by
/// engine actors and by tests.
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// Returns the current instant.
    fn now(&self) -> Timestamp;
}

/// A clock backed by the operating system's wall clock.
///
/// Production binaries construct this once and inject it as `Arc<dyn Clock>`.
#[derive(Debug, Clone, Copy, Default)]
pub struct WallClock;

impl WallClock {
    /// Creates a wall clock. It is stateless, so this is equivalent to the default.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Clock for WallClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// A manually driven clock for tests, backtests, and simulations.
///
/// The current instant lives behind a [`Mutex`], so the clock is `Send + Sync` and
/// can be shared with the code under test while the test advances time. The mutex
/// is only held for a field read or write, never across user code.
#[derive(Debug)]
pub struct SimClock {
    now: Mutex<Timestamp>,
}

impl SimClock {
    /// Creates a simulated clock frozen at `start`.
    #[must_use]
    pub fn new(start: Timestamp) -> Self {
        Self {
            now: Mutex::new(start),
        }
    }

    /// Creates a simulated clock frozen at `start`.
    ///
    /// Alias of [`SimClock::new`], named for the common "fixed clock" setup.
    #[must_use]
    pub fn fixed(start: Timestamp) -> Self {
        Self::new(start)
    }

    /// Sets the current instant and returns the previous one.
    #[must_use]
    pub fn set(&self, instant: Timestamp) -> Timestamp {
        let mut guard = self.lock();
        std::mem::replace(&mut guard, instant)
    }

    /// Advances the clock by `delta` and returns the new instant.
    ///
    /// A negative `delta` moves time backwards (useful for replay tests).
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidClock`] when the result is outside the range
    /// representable by [`Timestamp`].
    pub fn advance(&self, delta: SignedDuration) -> Result<Timestamp, CoreError> {
        let mut guard = self.lock();
        let next = guard
            .checked_add(delta)
            .map_err(|_| CoreError::InvalidClock {
                reason: "advance moves past the representable timestamp range",
            })?;
        *guard = next;
        Ok(next)
    }

    fn lock(&self) -> MutexGuard<'_, Timestamp> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Clock for SimClock {
    fn now(&self) -> Timestamp {
        *self.lock()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn instant(millis: i64) -> Timestamp {
        Timestamp::from_millisecond(millis).expect("test instant is representable")
    }

    #[test]
    fn sim_clock_reports_the_start_instant() {
        let start = instant(1_700_000_000_000);
        let clock = SimClock::new(start);

        assert_eq!(clock.now(), start);
    }

    #[test]
    fn sim_clock_set_replaces_the_instant_and_returns_the_previous_one() {
        let start = instant(1_700_000_000_000);
        let updated = instant(1_700_000_060_000);
        let clock = SimClock::new(start);

        let previous = clock.set(updated);

        assert_eq!(previous, start);
        assert_eq!(clock.now(), updated);
    }

    #[test]
    fn sim_clock_advance_moves_forward_and_backward() {
        let start = instant(1_700_000_000_000);
        let clock = SimClock::fixed(start);

        let forward = clock
            .advance(SignedDuration::from_millis(1_500))
            .expect("in range");
        assert_eq!(forward, instant(1_700_000_001_500));

        let backward = clock
            .advance(SignedDuration::from_secs(-2))
            .expect("in range");
        assert_eq!(backward, instant(1_699_999_999_500));
        assert_eq!(clock.now(), backward);
    }

    #[test]
    fn sim_clock_advance_past_the_maximum_reports_an_invalid_clock() {
        let clock = SimClock::new(Timestamp::MAX);

        match clock.advance(SignedDuration::from_secs(1)) {
            Err(CoreError::InvalidClock { .. }) => {}
            other => panic!("expected InvalidClock, got {other:?}"),
        }
        assert_eq!(clock.now(), Timestamp::MAX);
    }

    #[test]
    fn wall_clock_returns_a_plausible_timestamp() {
        let now = WallClock::new().now();

        assert!(now.as_second() > 0);
    }

    #[test]
    fn simulated_clocks_are_independent() {
        let first = SimClock::new(instant(1_700_000_000_000));
        let second = SimClock::new(instant(1_700_000_000_000));

        let _ = first.set(instant(1_800_000_000_000));

        assert_ne!(first.now(), second.now());
    }

    #[test]
    fn clock_types_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<WallClock>();
        assert_send_sync::<SimClock>();
    }
}
