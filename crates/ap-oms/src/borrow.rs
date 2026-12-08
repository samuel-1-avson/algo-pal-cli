//! Short-borrow cost: a pure, exact model, never venue state.
//!
//! The paper venue owns no positions (D-041 (2)), so the cost of borrowing an
//! instrument to hold a short cannot live inside it. [`borrow`] takes a signed
//! position quantity and a mark price and returns the non-negative cash cost
//! for **one** borrow interval. The caller (T13) owns the clock and the
//! ledger's positions and applies the result once per elapsed
//! [`BorrowModel::interval`] on an interval boundary, emitting a
//! `BORROW_CHARGED` event.
//!
//! # Sign convention
//!
//! A long or flat position owes nothing. A short position owes
//! `|qty| × mark × rate_bps / 10_000`, always a non-negative amount.
//!
//! # Exactness
//!
//! Every step is checked [`Decimal`] arithmetic and the result is rounded to
//! [`BORROW_SCALE`] fractional digits with half-even rounding. There is no
//! floating point anywhere in the calculation.

use ap_core::money::{Money, Price, Qty};
use jiff::SignedDuration;
use rust_decimal::{Decimal, RoundingStrategy};

use crate::paper::SETTLEMENT_CURRENCY;
use crate::venue::VenueError;

/// Basis points in one whole unit: `10_000` bps is 100 %.
const BPS_DENOMINATOR: u32 = 10_000;

/// Fractional digits a borrow cost is rounded to.
pub const BORROW_SCALE: u32 = 8;

/// The non-negative cash cost one borrow interval drafts.
///
/// The amount is denominated in [`SETTLEMENT_CURRENCY`] (USD). It is a plain
/// [`Money`] amount: T13 assigns the book and symbol and appends the
/// `BORROW_CHARGED` ledger event.
pub type BorrowDraft = Money;

/// A short-borrow rate and the interval it applies to.
///
/// The interval is carried for the caller's schedule (T13 applies the model
/// once per elapsed interval); [`borrow`] itself never reads a clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BorrowModel {
    /// The interval one application of [`rate_bps`](Self::rate_bps) covers.
    pub interval: SignedDuration,
    /// The cost per interval, in basis points of the absolute short notional.
    pub rate_bps: u32,
}

/// The borrow cash cost for one interval on a signed position.
///
/// A long or flat position returns exactly zero. A short position returns
/// `|position_qty| × mark × rate_bps / 10_000`, rounded to [`BORROW_SCALE`]
/// fractional digits with half-even rounding. The result is never negative.
///
/// # Errors
///
/// [`VenueError::InvalidPrice`] when `mark` is not strictly positive (a short
/// position cannot be marked at a non-positive price), and
/// [`VenueError::Overflow`] when the notional, the rate multiplication or the
/// rounded amount leaves the exact decimal range.
pub fn borrow(
    position_qty: Qty,
    mark: Price,
    model: &BorrowModel,
) -> Result<BorrowDraft, VenueError> {
    if !position_qty.is_negative() {
        return Ok(Money::zero(SETTLEMENT_CURRENCY));
    }
    if !mark.is_positive() {
        return Err(VenueError::InvalidPrice {
            what: "borrow mark",
            price: Some(mark),
        });
    }
    let abs_qty = position_qty
        .checked_abs()
        .map_err(|_| VenueError::Overflow {
            what: "borrow quantity",
        })?;
    let notional =
        Money::notional(mark, abs_qty, SETTLEMENT_CURRENCY).map_err(|_| VenueError::Overflow {
            what: "borrow notional",
        })?;
    let rate = Decimal::from(model.rate_bps);
    let raw = notional
        .amount()
        .checked_mul(rate)
        .ok_or(VenueError::Overflow {
            what: "borrow rate multiplication",
        })?
        .checked_div(Decimal::from(BPS_DENOMINATOR))
        .ok_or(VenueError::Overflow {
            what: "borrow rate division",
        })?;
    let rounded = raw.round_dp_with_strategy(BORROW_SCALE, RoundingStrategy::MidpointNearestEven);
    Money::new(rounded, SETTLEMENT_CURRENCY).map_err(|_| VenueError::Overflow {
        what: "borrow amount",
    })
}
