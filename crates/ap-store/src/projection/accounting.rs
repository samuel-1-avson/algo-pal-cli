//! Exact average-cost accounting for one fill (D-038 (2)).
//!
//! A position keeps signed quantity `Q` and signed cost basis `B`. A fill of
//! signed quantity `d` (BUY positive, SELL negative) at price `p` on an
//! instrument with multiplier `m` is applied in two parts:
//!
//! 1. **Close.** When `d` opposes a non-zero `Q`, the closing part is
//!    `c = sign(d) · min(|d|, |Q|)`. The basis it removes is `B` on a full
//!    close (`|c| = |Q|`, exact), and otherwise `B · (−c) / Q` rounded
//!    half-even to 18 decimal places. `realized = (−c) · p · m − removed`,
//!    `B −= removed`, `Q += c`.
//! 2. **Open.** The rest `d' = d − c` opens at `p`: `B += d' · p · m`,
//!    `Q += d'`. A flip through zero therefore closes fully and then opens.
//!
//! A cash-settled fill moves cash by `−c · p · m − d' · p · m = −d · p · m`,
//! so a SELL credits cash and makes `Q` more negative (invariant 5). A
//! margined fill moves collateral by `realized` only.
//!
//! Because `realized` is the residual of the basis actually removed, the
//! rounding of `B · (−c) / Q` cancels between realized and unrealized `PnL`,
//! and `equity = contributions + realized + unrealized − fees + funding −
//! borrow` holds exactly.
//!
//! # Exactness
//!
//! `rust_decimal` keeps at most 28 significant digits and its `checked_*`
//! operations round silently past that; they fail only when the integer part
//! overflows. [`Calc`] therefore checks every sum, difference and product:
//! an event whose exact arithmetic needs more than 28 significant digits is
//! rejected with [`ProjectionError::PrecisionLoss`] instead of being rounded.
//! Two operations are inexact on purpose and always followed by an explicit
//! rounding: division ([`Calc::div`]) and the product `B · (−c)` that feeds
//! the removed basis ([`Calc::mul_inexact`]). Both only shape `removed`,
//! whose rounding cancels in the identity above.

use ap_core::money::{MAX_MONEY_SCALE, Qty};
use jiff::Timestamp;
use rust_decimal::{Decimal, RoundingStrategy};

use super::error::ProjectionError;
use super::spec::{InstrumentSpec, ValuationKind};
use super::state::PositionState;

/// Exact decimal arithmetic for one `seq`: overflow is
/// [`ProjectionError::Overflow`], and a result that `rust_decimal` would round
/// is [`ProjectionError::PrecisionLoss`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Calc {
    seq: u64,
}

impl Calc {
    /// Arithmetic for the event or query at `seq`.
    pub(crate) const fn at(seq: u64) -> Self {
        Self { seq }
    }

    /// The `seq` errors are reported for.
    pub(crate) const fn seq(self) -> u64 {
        self.seq
    }

    /// The overflow error for `what`.
    pub(crate) const fn overflow(self, what: &'static str) -> ProjectionError {
        ProjectionError::Overflow {
            seq: self.seq,
            what,
        }
    }

    /// The precision-loss error for `what`.
    pub(crate) const fn precision_loss(self, what: &'static str) -> ProjectionError {
        ProjectionError::PrecisionLoss {
            seq: self.seq,
            what,
        }
    }

    /// `value` if it kept the exact scale `scale`, else precision loss.
    ///
    /// An exact sum of operands without trailing zeros has the larger of
    /// their scales, and an exact product has the sum of their scales;
    /// `rust_decimal` lowers the scale only when it had to round, which never
    /// yields zero.
    fn kept(
        self,
        value: Decimal,
        scale: u32,
        what: &'static str,
    ) -> Result<Decimal, ProjectionError> {
        if value.is_zero() || value.scale() == scale {
            Ok(value)
        } else {
            Err(self.precision_loss(what))
        }
    }

    /// `left + right`, exactly.
    pub(crate) fn add(
        self,
        left: Decimal,
        right: Decimal,
        what: &'static str,
    ) -> Result<Decimal, ProjectionError> {
        let (left, right) = (left.normalize(), right.normalize());
        let sum = left.checked_add(right).ok_or_else(|| self.overflow(what))?;
        self.kept(sum, left.scale().max(right.scale()), what)
    }

    /// `left − right`, exactly.
    pub(crate) fn sub(
        self,
        left: Decimal,
        right: Decimal,
        what: &'static str,
    ) -> Result<Decimal, ProjectionError> {
        let (left, right) = (left.normalize(), right.normalize());
        let difference = left.checked_sub(right).ok_or_else(|| self.overflow(what))?;
        self.kept(difference, left.scale().max(right.scale()), what)
    }

    /// `left × right`, exactly.
    pub(crate) fn mul(
        self,
        left: Decimal,
        right: Decimal,
        what: &'static str,
    ) -> Result<Decimal, ProjectionError> {
        let (left, right) = (left.normalize(), right.normalize());
        if left.is_zero() || right.is_zero() {
            return Ok(Decimal::ZERO);
        }
        let scale = left.scale() + right.scale();
        if scale > Decimal::MAX_SCALE {
            return Err(self.precision_loss(what));
        }
        let product = left.checked_mul(right).ok_or_else(|| self.overflow(what))?;
        self.kept(product, scale, what)
    }

    /// `left × right`, rounded by `rust_decimal` past 28 significant digits.
    ///
    /// Only for `B · (−c)`, whose quotient by `Q` is rounded to 18 decimal
    /// places anyway and whose rounding cancels in the equity identity.
    pub(crate) fn mul_inexact(
        self,
        left: Decimal,
        right: Decimal,
        what: &'static str,
    ) -> Result<Decimal, ProjectionError> {
        left.checked_mul(right).ok_or_else(|| self.overflow(what))
    }

    /// `left ÷ right`, rounded by `rust_decimal` past 28 significant digits;
    /// callers round the quotient explicitly. A zero divisor is reported as
    /// overflow.
    pub(crate) fn div(
        self,
        left: Decimal,
        right: Decimal,
        what: &'static str,
    ) -> Result<Decimal, ProjectionError> {
        left.checked_div(right).ok_or_else(|| self.overflow(what))
    }
}

/// What one fill does to its book.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FillEffect {
    /// The position after the fill, or `None` when it is flat.
    pub(crate) position: Option<PositionState>,
    /// `PnL` realized by the closing part.
    pub(crate) realized: Decimal,
    /// Change to the book's cash.
    pub(crate) cash_delta: Decimal,
}

/// The closing and opening parts of a fill, before any money is computed.
#[derive(Debug, Clone, Copy)]
struct Split {
    /// Signed closing quantity `c`.
    closing: Decimal,
    /// Signed opening quantity `d' = d − c`.
    opening: Decimal,
}

/// Splits a signed fill `d` against a held quantity `Q`.
fn split(calc: Calc, signed_qty: Decimal, held: Decimal) -> Result<Split, ProjectionError> {
    let opposes = (signed_qty > Decimal::ZERO && held < Decimal::ZERO)
        || (signed_qty < Decimal::ZERO && held > Decimal::ZERO);
    let closing = if opposes {
        let size = signed_qty.abs().min(held.abs());
        if signed_qty < Decimal::ZERO {
            -size
        } else {
            size
        }
    } else {
        Decimal::ZERO
    };
    let opening = calc.sub(signed_qty, closing, "opening qty")?;
    Ok(Split { closing, opening })
}

/// Applies a fill of `signed_qty` at `price` to `before` (D-038 (2)).
///
/// `price` must be positive and `signed_qty` non-zero; the caller checks both.
pub(crate) fn apply_fill(
    calc: Calc,
    spec: &InstrumentSpec,
    before: Option<&PositionState>,
    signed_qty: Decimal,
    price: Decimal,
    at: Timestamp,
) -> Result<FillEffect, ProjectionError> {
    let held = before.map_or(Decimal::ZERO, |position| position.qty.amount());
    let basis = before.map_or(Decimal::ZERO, |position| position.cost_basis);
    let unit = calc.mul(price, spec.multiplier, "fill price times multiplier")?;
    let Split { closing, opening } = split(calc, signed_qty, held)?;

    let (realized, close_notional, held_after_close, basis_after_close) = if closing.is_zero() {
        (Decimal::ZERO, Decimal::ZERO, held, basis)
    } else {
        let removed = if closing.abs() == held.abs() {
            basis
        } else {
            let scaled = calc.mul_inexact(basis, -closing, "removed cost basis")?;
            calc.div(scaled, held, "removed cost basis")?
                .round_dp_with_strategy(MAX_MONEY_SCALE, RoundingStrategy::MidpointNearestEven)
        };
        let close_notional = calc.mul(closing, unit, "closing notional")?;
        let proceeds = calc.sub(Decimal::ZERO, close_notional, "closing proceeds")?;
        (
            calc.sub(proceeds, removed, "realized pnl")?,
            close_notional,
            calc.add(held, closing, "position qty")?,
            calc.sub(basis, removed, "cost basis")?,
        )
    };

    let open_notional = calc.mul(opening, unit, "opening notional")?;
    let held_after = calc.add(held_after_close, opening, "position qty")?;
    let basis_after = calc.add(basis_after_close, open_notional, "cost basis")?;

    let cash_delta = match spec.kind {
        ValuationKind::CashSettled => {
            let traded = calc.add(close_notional, open_notional, "fill notional")?;
            calc.sub(Decimal::ZERO, traded, "fill cash")?
        }
        ValuationKind::Margined => realized,
    };

    let position = if held_after.is_zero() {
        None
    } else {
        let qty = Qty::new(held_after).map_err(|_| calc.overflow("position qty scale"))?;
        // The position carries on unless the closing part took it to zero;
        // after a full close (and a flip) a new position starts.
        let carried = before.filter(|_| !held_after_close.is_zero());
        Some(match carried {
            Some(open) => PositionState {
                qty,
                cost_basis: basis_after,
                realized_pnl: calc.add(open.realized_pnl, realized, "position realized pnl")?,
                fees_paid: open.fees_paid,
                opened_at: open.opened_at,
                updated_at: at,
            },
            None => PositionState {
                qty,
                cost_basis: basis_after,
                realized_pnl: Decimal::ZERO,
                fees_paid: Decimal::ZERO,
                opened_at: at,
                updated_at: at,
            },
        })
    };

    Ok(FillEffect {
        position,
        realized,
        cash_delta,
    })
}
