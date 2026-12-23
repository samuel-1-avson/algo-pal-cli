//! Armed stop orders: trigger state and trailing-trigger arithmetic.
//!
//! A stop is an order that rests *armed* rather than at a price. It carries a
//! trigger and waits for a [`TradePrint`](crate::venue::TradePrint); nothing
//! here reads the book, a clock or a poll (audit H1, D-042 (1)). The paper
//! venue owns the order queue and calls [`observe`] once per print, after it
//! has allocated that print to the T10 resting limits.
//!
//! # Trailing state
//!
//! A trailing stop stores the extreme print seen since it was armed: the
//! highest print for a sell stop, the lowest for a buy stop. Its trigger is
//! recomputed from that extreme whenever a new extreme appears, so a sell
//! trigger only falls and a buy trigger only rises. The extreme lives in the
//! venue's resting order ([`StopState`]), never in a shared side table, so
//! replaying the same prints produces the same triggers and the same fills.
//!
//! # Rounding
//!
//! The venue has no instrument tick size, so a trailing trigger is rounded to
//! [`TRAILING_PRICE_SCALE`] fractional digits with half-even rounding. Fixed
//! stops use the submitted price exactly, without rounding.

use ap_core::enums::{OrderSide, OrderType};
use ap_core::money::Price;
use rust_decimal::{Decimal, RoundingStrategy};

use crate::venue::{SubmitRequest, VenueError};

/// Fractional digits a trailing trigger is rounded to.
///
/// This is the same fixed scale the paper venue uses for fees
/// ([`FEE_SCALE`](super::FEE_SCALE)). It is not an instrument tick size: L2
/// books do not carry one yet.
pub(crate) const TRAILING_PRICE_SCALE: u32 = 8;

/// Basis points in one whole unit: `10_000` bps is 100 %.
const BPS_DENOMINATOR: u32 = 10_000;

/// The live trigger state of one armed stop.
///
/// A fixed stop has `trigger = Some(price)` and no extreme. A trailing stop
/// starts with both fields empty: the first print it sees establishes the
/// extreme and therefore the first trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StopState {
    /// The current trigger, `None` only for a trailing stop before its first
    /// print.
    pub(crate) trigger: Option<Price>,
    /// The highest (sell) or lowest (buy) print since arming, `None` for a
    /// fixed stop and before a trailing stop's first print.
    pub(crate) extreme: Option<Price>,
}

/// Whether an order type is a stop that rests armed until a print triggers it.
#[must_use]
pub(crate) fn is_stop(order_type: OrderType) -> bool {
    matches!(order_type, OrderType::StopLoss | OrderType::StopLimit)
}

/// Builds the initial state of an armed stop.
///
/// A fixed stop takes its trigger from [`SubmitRequest::stop_price`]; a
/// trailing stop (a `StopLoss` with [`SubmitRequest::trailing`] set) starts
/// with no trigger and no extreme.
///
/// # Errors
///
/// [`VenueError::InvalidOrder`] when a fixed stop has no positive trigger.
/// Request validation refuses such a request before this is reached.
pub(crate) fn arm(request: &SubmitRequest) -> Result<StopState, VenueError> {
    if request.trailing.is_some() {
        return Ok(StopState {
            trigger: None,
            extreme: None,
        });
    }
    let Some(trigger) = request.stop_price.filter(Price::is_positive) else {
        return Err(VenueError::InvalidOrder {
            reason: "a stop order needs a positive stop price or a trailing distance",
        });
    };
    Ok(StopState {
        trigger: Some(trigger),
        extreme: None,
    })
}

/// [`arm`], for a stop whose venue restarted: a trailing stop goes on from the
/// `extreme` it had seen.
///
/// # Errors
///
/// The errors of [`arm`] and of [`trigger_for`].
pub(crate) fn resume(
    request: &SubmitRequest,
    extreme: Option<Price>,
) -> Result<StopState, VenueError> {
    let mut state = arm(request)?;
    if let (Some(trailing), Some(extreme)) = (request.trailing, extreme) {
        state.trigger = Some(trigger_for(request.side, extreme, trailing.distance_bps)?);
        state.extreme = Some(extreme);
    }
    Ok(state)
}

/// Applies one print to one armed stop and reports whether it triggers.
///
/// The extreme is updated before the trigger is tested, but a print that is a
/// new favourable extreme can never satisfy the trigger it just produced (a
/// sell trigger stays below its extreme, a buy trigger above it), so the order
/// of the two steps does not change the outcome.
///
/// # Errors
///
/// [`VenueError::Overflow`] when the trailing arithmetic leaves the exact
/// decimal range, or [`VenueError::InvalidOrder`] when the state and the
/// request disagree about whether the stop trails.
pub(crate) fn observe(
    state: &mut StopState,
    request: &SubmitRequest,
    print: Price,
) -> Result<bool, VenueError> {
    let Some(trailing) = request.trailing else {
        let Some(trigger) = state.trigger else {
            return Err(VenueError::InvalidOrder {
                reason: "a fixed stop lost its trigger",
            });
        };
        return Ok(fires(request.side, trigger, print));
    };

    let favourable = match request.side {
        OrderSide::Buy => state.extreme.is_none_or(|extreme| print < extreme),
        _ => state.extreme.is_none_or(|extreme| print > extreme),
    };
    if favourable {
        state.extreme = Some(print);
    }
    let Some(extreme) = state.extreme else {
        return Err(VenueError::InvalidOrder {
            reason: "a trailing stop observed a print without an extreme",
        });
    };
    let trigger = trigger_for(request.side, extreme, trailing.distance_bps)?;
    state.trigger = Some(trigger);
    Ok(fires(request.side, trigger, print))
}

/// Whether `print` satisfies `trigger` for an order on `side`.
///
/// A sell stop triggers at or below its trigger, a buy stop at or above it.
#[must_use]
pub(crate) fn fires(side: OrderSide, trigger: Price, print: Price) -> bool {
    match side {
        OrderSide::Buy => print >= trigger,
        // `OrderSide` is non-exhaustive; a future side behaves like a sell,
        // matching the bid-side fallback in the book store.
        _ => print <= trigger,
    }
}

/// The trigger a trailing stop derives from its extreme print.
///
/// A sell stop trails `distance_bps` below the highest print; a buy stop
/// trails the same distance above the lowest print. The result is rounded to
/// [`TRAILING_PRICE_SCALE`] fractional digits with half-even rounding. A sell
/// trigger that rounds all the way to zero cannot fire, because a trade print
/// must be strictly positive.
///
/// # Errors
///
/// [`VenueError::InvalidOrder`] when the distance is not between one and
/// `9_999` basis points, and [`VenueError::Overflow`] when the arithmetic
/// leaves the exact decimal range.
pub(crate) fn trigger_for(
    side: OrderSide,
    extreme: Price,
    distance_bps: u32,
) -> Result<Price, VenueError> {
    let distance = Decimal::from(distance_bps);
    let denominator = Decimal::from(BPS_DENOMINATOR);
    let factor = match side {
        OrderSide::Buy => denominator
            .checked_add(distance)
            .ok_or(VenueError::Overflow {
                what: "trailing distance",
            })?,
        _ => denominator
            .checked_sub(distance)
            .ok_or(VenueError::InvalidOrder {
                reason: "a trailing distance must be below 10,000 bps",
            })?,
    };
    let numerator = extreme
        .amount()
        .checked_mul(factor)
        .ok_or(VenueError::Overflow {
            what: "trailing trigger",
        })?;
    let raw = numerator
        .checked_div(denominator)
        .ok_or(VenueError::Overflow {
            what: "trailing trigger",
        })?;
    let rounded =
        raw.round_dp_with_strategy(TRAILING_PRICE_SCALE, RoundingStrategy::MidpointNearestEven);
    Price::new(rounded).map_err(|_| VenueError::Overflow {
        what: "trailing trigger",
    })
}
