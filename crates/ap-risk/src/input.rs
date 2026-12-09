//! Inputs to the pre-trade evaluator.

use ap_core::enums::OrderSide;
use ap_core::money::{Price, Qty};
use ap_core::types::{EconomicEvent, Instrument, MarketQuote, PortfolioState, RiskPolicy};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::blackout::BlackoutStatus;

/// Execution mode an order asks for.
///
/// Mirrors the reference's `requestedMode: 'PAPER' | 'LIVE'`. Asking for
/// [`RequestedMode::Live`] never executes anything here; it only feeds the
/// `LIVE_EXECUTION_LOCK` rule, which passes when
/// [`RiskPolicy::live_trading_locked`] is `false`. The reference behaves the
/// same way (`requestedMode === 'PAPER' || !policy.liveTradingLocked`), so an
/// unlocked policy would admit a live request. [`RiskPolicy::default`] locks it, and the corrected mode
/// (P5-T05) must reject `Live` unconditionally rather than trust the flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum RequestedMode {
    /// Simulated execution with virtual funds.
    Paper,
    /// Real-money execution, which stays hard-locked.
    Live,
}

/// One order to risk-check, borrowing the state it is checked against.
///
/// Mirrors the reference's `PreTradeRiskInput`. Quantities and prices are
/// exact decimals; only the spread, a ratio in basis points, is `f64`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreTradeRequest<'a> {
    /// Instrument metadata, normally from [`ap_core::instruments::InstrumentRegistry`].
    pub instrument: &'a Instrument,
    /// Latest quote for the instrument.
    pub quote: &'a MarketQuote,
    /// Portfolio the order would change.
    pub portfolio: &'a PortfolioState,
    /// The submitting book's own signed open position in `instrument.symbol`:
    /// positive long, negative short, zero flat (P0-2, D-REM-5).
    ///
    /// Required, with no default and no fallback. [`portfolio`] carries one row
    /// per `(book, symbol)` and the evaluator still sums those rows for the
    /// account-level exposure caps, but "is this order reducing?" must be
    /// answered by the book that would take the risk: a book holding nothing
    /// must not read another book's long as cover for its own short.
    ///
    /// The type is [`Qty`] rather than `Decimal` because `Qty` is this
    /// workspace's signed quantity newtype: negative values *are* short
    /// positions (`Qty::is_negative` documents it), so the sign convention is
    /// carried by the type instead of a comment, and a scale that `Qty` would
    /// refuse cannot enter the position arithmetic.
    pub book_position_qty: Qty,
    /// Limits to enforce.
    pub policy: &'a RiskPolicy,
    /// Order direction.
    pub side: OrderSide,
    /// Requested quantity; a valid order is strictly positive.
    pub qty: Qty,
    /// Reference price used to value the order.
    pub order_price: Price,
    /// Quoted spread in basis points, or `None` when no book is available.
    pub spread_bps: Option<f64>,
    /// Whether the order may only reduce an existing position.
    pub reduce_only: bool,
    /// Execution mode the order asks for.
    pub requested_mode: RequestedMode,
}

/// Everything the evaluator needs from outside the order: the time and the
/// macro blackout status. Keeping both explicit keeps the evaluator pure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalContext {
    /// Evaluation instant, used for the quote's age and as `evaluated_at`.
    pub now: Timestamp,
    /// Blackout status at `now`, consulted only when the policy enables it.
    pub blackout: BlackoutStatus,
}

impl EvalContext {
    /// Bundles an evaluation instant with its blackout status.
    ///
    /// The status must describe `now` under the policy the request carries.
    /// [`EvalContext::for_policy`] builds a consistent one; an at-confirm
    /// re-check (P5-T13) must rebuild the context for its own instant instead
    /// of reusing the pre-trade one.
    #[must_use]
    pub const fn new(now: Timestamp, blackout: BlackoutStatus) -> Self {
        Self { now, blackout }
    }

    /// Bundles `now` with the blackout status `policy` derives from `events`.
    ///
    /// `events` must be the calendar the engine holds at `now`. The reference
    /// calendar has already dropped events more than two hours in the past and
    /// kept at most 14; [`BlackoutStatus::from_events`] itself applies neither
    /// filter, so the caller owns them.
    #[must_use]
    pub fn for_policy<'e, I>(policy: &RiskPolicy, now: Timestamp, events: I) -> Self
    where
        I: IntoIterator<Item = &'e EconomicEvent>,
    {
        Self::new(now, BlackoutStatus::for_policy(policy, now, events))
    }
}
