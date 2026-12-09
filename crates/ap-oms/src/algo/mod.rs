//! Execution-algorithm planners: brackets, OCO groups and clock-driven TWAP.
//!
//! The planners are pure: every decision is a function of the plan's fixed
//! fields, the event handed in and (for TWAP) the caller's clock reading. None
//! of them reads a wall clock, touches the store or calls a venue (D-043 (4)).
//!
//! - [`BracketPlan`] arms a stop-loss and a take-profit leg from the entry's
//!   **first** fill and amends both to the new cumulative quantity on every
//!   later fill. An entry that terminates without a fill is abandoned.
//! - [`OcoGroup`] cancels every sibling when one leg reaches a terminal state.
//! - [`TwapPlan`] fixes a slice schedule at construction: slice `i` is due at
//!   `start + i * (end - start) / slices`, each slice carries its share rounded
//!   down and the last slice carries the exact remainder, so the slices sum to
//!   the total to the last unit.
//!
//! # The service executes, the planner decides
//!
//! The planners return [`AlgoAction`] requests; they never submit, cancel or
//! amend anything themselves. T13's OMS service turns each action into an
//! intent, an order or a ledger event, so a bracket or a TWAP can be replayed
//! from the event stream and the injected clock alone (D-043 (4)).
//!
//! # Determinism
//!
//! All collections are [`BTreeMap`](std::collections::BTreeMap)s, every
//! arithmetic step is checked and exact, and no planner reads `Date`/`now()`.
//! Equal plans and equal inputs produce equal actions in the same order.

mod bracket;
mod oco;
mod twap;

pub use bracket::{BracketPlan, ExitLeg, ExitSpec};
pub use oco::{LegKind, OcoGroup};
pub use twap::{Slice, TwapPlan};

use ap_core::OrderId;
use ap_core::money::Qty;

use crate::venue::SubmitRequest;

/// One decision a planner returns for its service to execute.
///
/// The variants are requests, not effects: nothing changes at the venue until
/// the OMS service applies them (D-043 (4)).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AlgoAction {
    /// Submit an order as specified. Used by a service that executes a plan
    /// step that is not a bracket arm.
    Submit {
        /// The ledger order identifier the service assigned.
        order_id: OrderId,
        /// The full order request.
        spec: SubmitRequest,
    },
    /// Cancel a live order.
    Cancel {
        /// The order to cancel.
        order_id: OrderId,
        /// Why the planner asked for the cancel.
        reason: CancelReason,
    },
    /// Amend a live order to a new total quantity.
    Amend {
        /// The order to amend.
        order_id: OrderId,
        /// The new **total** quantity, not the remaining one.
        qty: Qty,
    },
    /// Create both bracket exit legs at the given total quantity.
    Arm {
        /// The stop-loss exit leg.
        stop: ExitSpec,
        /// The take-profit exit leg.
        take_profit: ExitSpec,
        /// Quantity of each leg: the entry's cumulative filled quantity.
        qty: Qty,
    },
    /// Submit nothing for a plan whose entry never filled.
    Abandon,
}

/// Why a planner asked to cancel an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum CancelReason {
    /// Another leg of the same OCO group reached a terminal state.
    SiblingDone,
    /// The whole plan was abandoned before the order should exist.
    PlanAbandoned,
}

/// A planner refused a plan or an input.
///
/// Plans are validated at construction, so a plan that exists is executable;
/// errors on later calls concern the event stream (a fill that went backwards,
/// a cursor past the end of a schedule), never a half-built plan.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AlgoError {
    /// The plan's fixed fields cannot describe a valid schedule.
    #[error("invalid algorithm plan: {reason}")]
    InvalidPlan {
        /// Which rule the plan broke.
        reason: &'static str,
    },

    /// The entry has no fill to arm or amend from, or a cumulative fill moved
    /// backwards.
    #[error("the entry has no valid fill to act on")]
    NotFilled,

    /// An OCO group needs at least two legs.
    #[error("an OCO group needs at least two legs, got {legs}")]
    TooFewLegs {
        /// How many distinct legs the group had.
        legs: usize,
    },

    /// The same order id appeared twice in one OCO group.
    #[error("duplicate OCO leg {order_id}")]
    DuplicateLeg {
        /// The repeated order id.
        order_id: OrderId,
    },

    /// An exit leg is not a stop-loss or stop-limit shape the venue accepts.
    #[error("invalid {leg} exit: {reason}")]
    InvalidExit {
        /// Which leg, `stop` or `take_profit`.
        leg: &'static str,
        /// Which rule the exit spec broke.
        reason: &'static str,
    },

    /// Checked arithmetic left its exact range.
    #[error("{what} left the exact arithmetic range")]
    Overflow {
        /// Which computation overflowed.
        what: &'static str,
    },
}
