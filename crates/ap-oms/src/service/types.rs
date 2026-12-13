//! The service's plain data: configuration, one preview request and the
//! confirmation outcome.
//!
//! They stay at `ap_oms::service::*` through the re-exports in [`super`].

use ap_core::enums::{OrderSide, OrderType, TimeInForce};
use ap_core::ledger::BookId;
use ap_core::money::{Price, Qty};
use ap_core::{AccountId, OrderId};

use jiff::Timestamp;
use rust_decimal::Decimal;

use crate::venue::TrailingStop;

/// The paper account's starting cash, in USD.
///
/// The reference creates its paper account with `$100,000` (`lib/engine/store.ts`,
/// `INITIAL_CAPITAL_USD`). The OMS configuration carries no amount, so a new
/// account opens with this constant; a different balance is a deposit, not an
/// opening.
pub const DEFAULT_STARTING_CASH_USD: Decimal = Decimal::from_parts(100_000, 0, 0, false, 0);

/// How the service is wired to one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmsConfig {
    /// The account whose ledger this service writes.
    pub account: AccountId,
    /// IANA time zone of the trading-day boundary, for example `UTC`.
    ///
    /// Used when the account is opened. A reopened log keeps the zone recorded
    /// in its `ACCOUNT_OPENED` entry.
    pub timezone: String,
    /// Write a snapshot whenever the projection's `last_seq` is a multiple of
    /// this cadence, or `None` to never snapshot.
    pub snapshot_every: Option<u64>,
    /// The instant the service opens. `ACCOUNT_OPENED` is stamped with it, or
    /// with the wall clock for `None`, and an account that already exists
    /// resumes its open orders at it, or at its last entry for `None` (AP-009).
    /// A fixed instant makes an opening replayable (B-55 (b)).
    pub opened_at: Option<Timestamp>,
}

impl OmsConfig {
    /// Builds a configuration for `account`.
    #[must_use]
    pub fn new(
        account: AccountId,
        timezone: impl Into<String>,
        snapshot_every: Option<u64>,
    ) -> Self {
        Self {
            account,
            timezone: timezone.into(),
            snapshot_every,
            opened_at: None,
        }
    }

    /// Opens the service at `at` instead of at the wall clock.
    #[must_use]
    pub fn opened_at(mut self, at: Timestamp) -> Self {
        self.opened_at = Some(at);
        self
    }
}

/// One request to preview an order.
///
/// Prices and quantities are exact. `time_force` is optional because an
/// [`OrderIntent`](ap_core::types::OrderIntent) stores an optional time in force; `None` means `GTC` for the
/// venue. `expires_at` belongs to a `GTD` order only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewRequest {
    /// Book the order trades for.
    pub book: BookId,
    /// Instrument symbol.
    pub symbol: String,
    /// Direction.
    pub side: OrderSide,
    /// Execution instruction.
    pub order_type: OrderType,
    /// Requested quantity, strictly positive.
    pub qty: Qty,
    /// Limit price for a limit or stop-limit order.
    pub limit_price: Option<Price>,
    /// Trigger price of a stop or stop-limit order.
    pub stop_price: Option<Price>,
    /// Trailing distance of a trailing stop (a `StopLoss` with no
    /// `stop_price`).
    pub trailing: Option<TrailingStop>,
    /// Time in force; `None` means `GTC` at the venue.
    pub time_force: Option<TimeInForce>,
    /// Expiry of a `GTD` order; forbidden for every other time in force.
    pub expires_at: Option<Timestamp>,
    /// Whether the order may only reduce existing exposure.
    pub reduce_only: bool,
    /// Client-supplied idempotency key, unique within the epoch.
    pub client_order_id: String,
}

/// What [`OmsService::confirm`](super::OmsService::confirm) did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfirmOutcome {
    /// The order was submitted to the venue for the first time.
    Order(OrderId),
    /// The intent was already confirmed for this order; nothing was appended.
    AlreadyConfirmed(OrderId),
    /// The fresh risk re-check blocked the order; `INTENT_REJECTED` was
    /// appended and no order exists.
    Rejected {
        /// One entry per failed rule, in evaluation order.
        reasons: Vec<String>,
    },
}
