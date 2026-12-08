//! The pure matching rules: walking the book and consuming a trade print.
//!
//! Both rules are exact and side-effect free. [`walk`] turns a marketable order
//! into one fill per price level; [`fill_from_trade`] applies one print to one
//! resting order, consuming the queue ahead of it first when the print lands
//! exactly on its limit (D-041 (3)). The venue turns the results into events and
//! fees; nothing here reads a clock or mutates venue state.

use ap_core::enums::OrderSide;
use ap_core::money::{Price, Qty};

use crate::venue::{Level, VenueError};

/// One taker fill produced by walking the opposite side of the book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TakerFill {
    /// The quantity taken from the level, strictly positive.
    pub(crate) qty: Qty,
    /// The level's price.
    pub(crate) price: Price,
}

/// What one trade print did to one resting order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TradeMatch {
    /// How much of the print the order and the queue ahead of it absorbed.
    pub(crate) consumed: Qty,
    /// How much of the order filled; zero when only the queue moved.
    pub(crate) filled: Qty,
}

/// Walks `levels` (best first) and returns one [`TakerFill`] per level touched.
///
/// A buy takes ask levels priced at or below `limit`; a sell takes bid levels
/// priced at or above `limit`. `None` means no limit (a market order) and takes
/// every level. The walk stops when `remaining` is exhausted or the levels that
/// qualify are used up.
pub(crate) fn walk(
    levels: &[Level],
    side: OrderSide,
    limit: Option<Price>,
    remaining: Qty,
) -> Result<Vec<TakerFill>, VenueError> {
    let mut fills = Vec::new();
    let mut left = remaining;
    for level in levels {
        if left.is_zero() {
            break;
        }
        let allowed = match side {
            OrderSide::Buy => limit.is_none_or(|price| level.price <= price),
            // `OrderSide` is non-exhaustive; a future side takes the bid side,
            // mirroring the ask-side fallback in the book store.
            _ => limit.is_none_or(|price| level.price >= price),
        };
        if !allowed {
            break;
        }
        let qty = min_qty(left, level.qty);
        if qty.is_zero() {
            continue;
        }
        fills.push(TakerFill {
            qty,
            price: level.price,
        });
        left = qty_sub(left, qty, "taker quantity")?;
    }
    Ok(fills)
}

/// Applies one print to one resting order and returns what it absorbed.
///
/// The rules, exactly:
///
/// - a print worse than the limit never fills a resting order (a buy rests
///   below the trade price, a sell above it);
/// - a print through the limit fills `min(remaining, available)` at the limit
///   as a maker;
/// - a print exactly at the limit first consumes `queue_ahead` with the print's
///   quantity and then fills from the excess.
///
/// `queue_ahead`, `remaining` and `filled` are advanced in place. `available` is
/// the print quantity still unallocated across the venue's other resting orders.
pub(crate) fn fill_from_trade(
    side: OrderSide,
    limit: Price,
    print_price: Price,
    available: Qty,
    queue_ahead: &mut Qty,
    remaining: &mut Qty,
    filled: &mut Qty,
) -> Result<TradeMatch, VenueError> {
    let nothing = TradeMatch {
        consumed: Qty::ZERO,
        filled: Qty::ZERO,
    };
    let mut budget = available;
    let at_limit = if side == OrderSide::Buy {
        if print_price > limit {
            return Ok(nothing);
        }
        print_price == limit
    } else {
        if print_price < limit {
            return Ok(nothing);
        }
        print_price == limit
    };
    let mut consumed = Qty::ZERO;
    if at_limit {
        let queue_used = min_qty(*queue_ahead, budget);
        *queue_ahead = qty_sub(*queue_ahead, queue_used, "queue ahead")?;
        budget = qty_sub(budget, queue_used, "trade quantity")?;
        consumed = queue_used;
    }
    let filled_now = min_qty(*remaining, budget);
    if filled_now.is_positive() {
        *remaining = qty_sub(*remaining, filled_now, "order remaining")?;
        *filled = qty_add(*filled, filled_now, "order filled")?;
        consumed = qty_add(consumed, filled_now, "trade consumption")?;
    }
    Ok(TradeMatch {
        consumed,
        filled: filled_now,
    })
}

/// The smaller of two quantities.
pub(crate) fn min_qty(left: Qty, right: Qty) -> Qty {
    if left <= right { left } else { right }
}

/// Checked quantity addition, with venue context.
pub(crate) fn qty_add(left: Qty, right: Qty, what: &'static str) -> Result<Qty, VenueError> {
    left.checked_add(right)
        .map_err(|_| VenueError::Overflow { what })
}

/// Checked quantity subtraction, with venue context.
pub(crate) fn qty_sub(left: Qty, right: Qty, what: &'static str) -> Result<Qty, VenueError> {
    left.checked_sub(right)
        .map_err(|_| VenueError::Overflow { what })
}
