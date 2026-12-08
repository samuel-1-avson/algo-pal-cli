//! The paper venue's deterministic latency model.
//!
//! A venue cannot act instantaneously. Submitting, replacing and canceling each
//! become visible only after a configured [`SignedDuration`], measured from the
//! instant the caller stamped the call (D-041 (5)). Nothing here reads a clock,
//! so a replay with a [`SimClock`](ap_core::SimClock) is exactly reproducible.

use jiff::{SignedDuration, Timestamp};

use crate::venue::VenueError;

/// The delays between a request and its effect at the venue.
///
/// The default is 50 ms to accept an order (or a replacement) and 25 ms to
/// cancel one. Both durations are additive on the caller's instant; a negative
/// duration schedules the effect earlier than the call, which replay and tests
/// may use deliberately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LatencyModel {
    /// Delay between a submission or replacement and its acceptance.
    pub accept: SignedDuration,
    /// Delay between a cancel request and its effect.
    pub cancel: SignedDuration,
}

impl LatencyModel {
    /// 50 ms to accept, 25 ms to cancel.
    pub const DEFAULT: Self = Self {
        accept: SignedDuration::from_millis(50),
        cancel: SignedDuration::from_millis(25),
    };

    /// A model with explicit delays.
    #[must_use]
    pub const fn new(accept: SignedDuration, cancel: SignedDuration) -> Self {
        Self { accept, cancel }
    }

    /// When an order submitted at `at` becomes visible.
    ///
    /// # Errors
    ///
    /// [`VenueError::Overflow`] when `at + accept` is outside the representable
    /// timestamp range.
    pub fn accepts_at(&self, at: Timestamp) -> Result<Timestamp, VenueError> {
        at.checked_add(self.accept)
            .map_err(|_| VenueError::Overflow {
                what: "accept latency",
            })
    }

    /// When a cancel requested at `at` becomes effective.
    ///
    /// # Errors
    ///
    /// [`VenueError::Overflow`] when `at + cancel` is outside the representable
    /// timestamp range.
    pub fn cancels_at(&self, at: Timestamp) -> Result<Timestamp, VenueError> {
        at.checked_add(self.cancel)
            .map_err(|_| VenueError::Overflow {
                what: "cancel latency",
            })
    }
}

impl Default for LatencyModel {
    fn default() -> Self {
        Self::DEFAULT
    }
}
