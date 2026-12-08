//! Perpetual funding: a pure, exact model, never venue state.
//!
//! The paper venue owns no positions (D-041 (2)), so funding cannot live inside
//! it. [`funding`] takes a signed position quantity and a mark price and returns
//! the signed cash change for **one** funding interval. The caller (T13) owns
//! the clock and the ledger's positions and applies the result once per elapsed
//! [`FundingModel::interval`] on an interval boundary, emitting a
//! `FUNDING_ACCRUED` event.
//!
//! # Sign convention
//!
//! At a positive [`FundingModel::rate_bps`], a long pays (a negative amount) and
//! a short receives (a positive amount). A negative rate reverses both. A flat
//! position always yields exactly zero.
//!
//! # Exactness
//!
//! Every step is checked [`Decimal`] arithmetic and the result is rounded to
//! [`FUNDING_SCALE`] fractional digits with half-even rounding. There is no
//! floating point anywhere in the calculation.

use ap_core::money::{Money, Price, Qty};
use jiff::SignedDuration;
use rust_decimal::{Decimal, RoundingStrategy};

use crate::paper::SETTLEMENT_CURRENCY;
use crate::venue::VenueError;

pub use crate::borrow::{BorrowDraft, BorrowModel, borrow};

/// Basis points in one whole unit: `10_000` bps is 100 %.
const BPS_DENOMINATOR: u32 = 10_000;

/// Fractional digits a funding amount is rounded to.
pub const FUNDING_SCALE: u32 = 8;

/// The signed cash change one funding interval drafts.
///
/// A positive amount is received, a negative amount is paid, and the amount is
/// denominated in [`SETTLEMENT_CURRENCY`] (USD). It is a plain [`Money`] amount:
/// T13 assigns the book and symbol and appends the `FUNDING_ACCRUED` ledger
/// event.
pub type FundingDraft = Money;

/// A perpetual funding rate and the interval it applies to.
///
/// The interval is carried for the caller's schedule (T13 applies the model
/// once per elapsed interval); [`funding`] itself never reads a clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FundingModel {
    /// The interval one application of [`rate_bps`](Self::rate_bps) covers.
    pub interval: SignedDuration,
    /// The rate per interval, in basis points of notional. Positive charges
    /// longs; negative pays them.
    pub rate_bps: i32,
}

/// The funding cash change for one interval on a signed position.
///
/// The notional is `|position_qty| × mark`. At a positive rate a long position
/// pays and a short receives; a negative rate reverses the direction. A flat
/// position returns exactly zero. The result is rounded to [`FUNDING_SCALE`]
/// fractional digits with half-even rounding.
///
/// # Errors
///
/// [`VenueError::InvalidPrice`] when `mark` is not strictly positive, and
/// [`VenueError::Overflow`] when the notional, the rate multiplication or the
/// rounded amount leaves the exact decimal range.
pub fn funding(
    position_qty: Qty,
    mark: Price,
    model: &FundingModel,
) -> Result<FundingDraft, VenueError> {
    if position_qty.is_zero() {
        return Ok(Money::zero(SETTLEMENT_CURRENCY));
    }
    if !mark.is_positive() {
        return Err(VenueError::InvalidPrice {
            what: "funding mark",
            price: Some(mark),
        });
    }
    let abs_qty = position_qty
        .checked_abs()
        .map_err(|_| VenueError::Overflow {
            what: "funding quantity",
        })?;
    let notional =
        Money::notional(mark, abs_qty, SETTLEMENT_CURRENCY).map_err(|_| VenueError::Overflow {
            what: "funding notional",
        })?;
    let rate = Decimal::from(model.rate_bps);
    let raw = notional
        .amount()
        .checked_mul(rate)
        .ok_or(VenueError::Overflow {
            what: "funding rate multiplication",
        })?
        .checked_div(Decimal::from(BPS_DENOMINATOR))
        .ok_or(VenueError::Overflow {
            what: "funding rate division",
        })?;
    let rounded = raw.round_dp_with_strategy(FUNDING_SCALE, RoundingStrategy::MidpointNearestEven);
    // Positive rate: a long pays (negative), a short receives (positive).
    let signed = if position_qty.is_negative() {
        rounded
    } else {
        Decimal::ZERO
            .checked_sub(rounded)
            .ok_or(VenueError::Overflow {
                what: "funding sign",
            })?
    };
    Money::new(signed, SETTLEMENT_CURRENCY).map_err(|_| VenueError::Overflow {
        what: "funding amount",
    })
}
