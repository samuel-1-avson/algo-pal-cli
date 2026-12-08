//! Time-in-force plans for the paper venue.
//!
//! A time in force is not a timer: it decides what acceptance does with the
//! order (D-042 (2)). [`plan`] maps an order type and a time in force to the
//! one action acceptance takes:
//!
//! - [`Plan::Walk`] walks the opposite side of the book now; an unfilled
//!   remainder either expires (a market order, `IOC`) or rests at its limit
//!   (`GTC`, `GTD`, and any other limit remainder);
//! - [`Plan::AllOrNone`] (`FOK`) fills the whole quantity at acceptance or is
//!   rejected with no fill at all;
//! - [`Plan::PostOnly`] is rejected when it would cross and otherwise rests as
//!   a maker;
//! - [`Plan::Rest`] arms a stop until a print triggers it.
//!
//! `GTD` expiry is the one deferred decision: [`gtd_due`] tells
//! [`advance`](super::PaperVenue::advance) when a resting order has reached
//! its `expires_at`.

use ap_core::enums::{OrderSide, OrderType, TimeInForce};
use ap_core::money::Price;
use jiff::Timestamp;

use crate::venue::{Level, VenueError};

/// What acceptance does with one order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Walk the book at acceptance.
    Walk {
        /// Whether an unfilled remainder expires instead of resting.
        expire_remainder: bool,
    },
    /// Fill every unit at acceptance or reject the whole order.
    AllOrNone,
    /// Reject when the order would cross, otherwise rest as a maker.
    PostOnly,
    /// Arm the order until a trade print triggers it.
    Rest,
}

/// The acceptance plan for `order_type` under `time_in_force`.
///
/// # Errors
///
/// [`VenueError::UnsupportedOrderType`] for a bracket or TWAP order,
/// [`VenueError::UnsupportedTimeInForce`] for a time in force this task does
/// not implement, and [`VenueError::InvalidOrder`] when the combination is
/// contradictory (a market `POST_ONLY` or `GTD`, or a stop `IOC`, `FOK` or
/// `POST_ONLY`, since a stop rests until it triggers).
pub(crate) fn plan(order_type: OrderType, time_in_force: TimeInForce) -> Result<Plan, VenueError> {
    match order_type {
        OrderType::Market => match time_in_force {
            TimeInForce::Gtc | TimeInForce::Ioc => Ok(Plan::Walk {
                expire_remainder: true,
            }),
            TimeInForce::Fok => Ok(Plan::AllOrNone),
            TimeInForce::PostOnly => Err(VenueError::InvalidOrder {
                reason: "a post-only order must be a limit order",
            }),
            TimeInForce::Gtd => Err(VenueError::InvalidOrder {
                reason: "a market order cannot rest until a GTD expiry",
            }),
            other => Err(VenueError::UnsupportedTimeInForce {
                time_in_force: other,
            }),
        },
        OrderType::Limit => match time_in_force {
            TimeInForce::Gtc | TimeInForce::Gtd => Ok(Plan::Walk {
                expire_remainder: false,
            }),
            TimeInForce::Ioc => Ok(Plan::Walk {
                expire_remainder: true,
            }),
            TimeInForce::Fok => Ok(Plan::AllOrNone),
            TimeInForce::PostOnly => Ok(Plan::PostOnly),
            other => Err(VenueError::UnsupportedTimeInForce {
                time_in_force: other,
            }),
        },
        OrderType::StopLoss | OrderType::StopLimit => match time_in_force {
            TimeInForce::Gtc | TimeInForce::Gtd => Ok(Plan::Rest),
            _ => Err(VenueError::InvalidOrder {
                reason: "a stop order rests until it triggers; it honours GTC or GTD only",
            }),
        },
        other => Err(VenueError::UnsupportedOrderType { order_type: other }),
    }
}

/// Whether a `side` order at `limit` would take liquidity from `best`.
///
/// A buy crosses when the best ask is at or below its limit; a sell crosses
/// when the best bid is at or above it.
#[must_use]
pub(crate) fn crosses(side: OrderSide, limit: Price, best: Level) -> bool {
    match side {
        OrderSide::Buy => best.price <= limit,
        // `OrderSide` is non-exhaustive; a future side behaves like a sell.
        _ => best.price >= limit,
    }
}

/// Whether a `GTD` order has reached its expiry instant.
///
/// The comparison is inclusive: `now == expires_at` expires the order, which
/// is exactly one millisecond after it was still live.
#[must_use]
pub(crate) fn gtd_due(expires_at: Option<Timestamp>, now: Timestamp) -> bool {
    expires_at.is_some_and(|expires_at| now >= expires_at)
}
