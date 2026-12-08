//! Exact maker and taker fees for the paper venue.
//!
//! A venue charges per fill, on that fill's own notional, and reports the fee as
//! a separate draft so the ledger can append a `FEE_CHARGED` entry (D-041 (4)).
//! The rate is a whole number of basis points and the arithmetic is exact
//! [`Decimal`]: no `f64` ever touches a fee.

use ap_core::money::{Currency, Money};
use rust_decimal::{Decimal, RoundingStrategy};

use crate::venue::{Liquidity, VenueError};

/// Basis points in one whole unit: `10_000` bps is 100 %.
const BPS_DENOMINATOR: u32 = 10_000;

/// Fractional digits every fee is rounded to.
pub const FEE_SCALE: u32 = 8;

/// The currency T10's paper fees are denominated in.
///
/// An [`L2Book`](crate::venue::L2Book) carries no currency, so the paper venue
/// cannot read one from the market data it is given. T10 therefore settles
/// every fill and fee in USD, which is the currency of every instrument the
/// current fixtures trade. When multi-currency instruments reach the ledger,
/// the currency moves onto the instrument (or the venue) and this constant
/// disappears.
pub const SETTLEMENT_CURRENCY: Currency = Currency::Usd;

/// What a venue charges per side, in basis points of the fill notional.
///
/// The default is one basis point for a maker and four for a taker. The
/// reference charges a flat four basis points on every paper fill; v2 replaces
/// that with an explicit two-sided schedule (the reference is the taker rate).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_field_names)] // the contract fixes these names (D-041 (4))
pub struct FeeSchedule {
    /// The maker rate, in basis points of the fill notional.
    pub maker_bps: u32,
    /// The taker rate, in basis points of the fill notional.
    pub taker_bps: u32,
}

impl FeeSchedule {
    /// One basis point for a maker, four for a taker.
    pub const DEFAULT: Self = Self {
        maker_bps: 1,
        taker_bps: 4,
    };

    /// The rate this schedule applies to one side, in basis points.
    #[must_use]
    pub fn bps(&self, liquidity: Liquidity) -> u32 {
        match liquidity {
            Liquidity::Maker => self.maker_bps,
            Liquidity::Taker => self.taker_bps,
        }
    }

    /// The fee on `notional` for a fill of the given liquidity side.
    ///
    /// The fee is `|notional| × bps / 10_000`, computed exactly in [`Decimal`]
    /// and rounded to [`FEE_SCALE`] fractional digits with half-even rounding.
    /// The absolute notional is used because a fee is a non-negative cost: a
    /// signed notional (a short, a reversal) still pays a positive fee when the
    /// rate is positive, and a zero rate yields an exact zero.
    ///
    /// # Errors
    ///
    /// [`VenueError::Overflow`] when the rate or the product leaves the exact
    /// decimal range.
    pub fn fee(&self, notional: Money, liquidity: Liquidity) -> Result<Money, VenueError> {
        let bps = self.bps(liquidity);
        if bps == 0 {
            return Ok(Money::zero(notional.currency()));
        }
        let rate = Decimal::from(bps)
            .checked_div(Decimal::from(BPS_DENOMINATOR))
            .ok_or(VenueError::Overflow { what: "fee rate" })?;
        let magnitude = notional
            .checked_abs()
            .map_err(|_| VenueError::Overflow {
                what: "fee notional",
            })?
            .amount();
        let amount = magnitude
            .checked_mul(rate)
            .ok_or(VenueError::Overflow {
                what: "fee multiplication",
            })?
            .round_dp_with_strategy(FEE_SCALE, RoundingStrategy::MidpointNearestEven);
        Money::new(amount, notional.currency())
            .map_err(|_| VenueError::Overflow { what: "fee amount" })
    }
}

impl Default for FeeSchedule {
    fn default() -> Self {
        Self::DEFAULT
    }
}
