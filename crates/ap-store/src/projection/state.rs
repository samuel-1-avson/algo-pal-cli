//! The state the projection folds: accounts, epochs, books, positions,
//! intents, orders, fills, marks and the trading day.
//!
//! Every type here is plain data: `BTreeMap`-based, serde-serializable and
//! comparable, so two folds of the same events are equal and serialize to the
//! same bytes (D-038 (6), the snapshots in P5-T08). Money amounts are exact
//! [`Decimal`]s in the account currency, which [`AccountState`] holds once.

use std::collections::BTreeMap;

use ap_core::enums::{Actor, OperationalMode, OrderSide, OrderType, TimeInForce};
use ap_core::ledger::{BookId, Budget, BudgetSubject, Epoch, KillSwitchLevel, OrderProgress};
use ap_core::money::{Currency, Price, Qty};
use ap_core::types::{Order, OrderIntent, RiskPolicy};
use ap_core::{FillId, IntentId, OrderId};
use jiff::Timestamp;
use jiff::civil::Date;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// One account as of its last applied event.
///
/// Marks, the risk policy, the kill-switch level and budgets live here and
/// survive a paper reset. Everything that a reset clears lives in
/// [`AccountState::ledger`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountState {
    /// Reporting currency; every amount in this account is in it.
    pub currency: Currency,
    /// IANA time zone from `ACCOUNT_OPENED`.
    pub timezone: String,
    /// Current epoch.
    pub epoch: Epoch,
    /// Latest mark per symbol. Kept across resets.
    pub marks: BTreeMap<String, MarkState>,
    /// Risk policy from the last `RISK_POLICY_SET`. Kept across resets.
    pub risk_policy: Option<RiskPolicy>,
    /// Kill-switch level from the last `KILL_SWITCH_SET`. Kept across resets:
    /// a reset never clears a kill switch.
    pub kill_switch: Option<KillSwitchLevel>,
    /// Budgets per bot or agent. Kept across resets.
    pub budgets: BTreeMap<BudgetSubject, Budget>,
    /// When the account was opened.
    pub opened_at: Timestamp,
    /// `at` of the last event applied to this account.
    pub last_at: Timestamp,
    /// `seq` of the last event applied to this account.
    pub last_seq: u64,
    /// State of the current epoch.
    pub ledger: EpochState,
}

impl AccountState {
    /// The book with this id, if anything has touched it in this epoch.
    #[must_use]
    pub fn book(&self, id: BookId) -> Option<&BookState> {
        self.ledger.books.get(&id)
    }
}

/// Everything a paper reset clears: books, positions, intents, orders, fills,
/// the trading day and the peaks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpochState {
    /// Cash credited to the manual book when the epoch started.
    pub starting_cash: Decimal,
    /// Sum of `CASH_DEPOSITED` amounts in this epoch.
    pub deposits: Decimal,
    /// Sum of `CASH_WITHDRAWN` amounts in this epoch.
    pub withdrawals: Decimal,
    /// Books by id. The manual book always exists.
    pub books: BTreeMap<BookId, BookState>,
    /// Intents by id.
    pub intents: BTreeMap<IntentId, IntentState>,
    /// Orders by id, terminal ones included.
    pub orders: BTreeMap<OrderId, OrderState>,
    /// Fills by id.
    pub fills: BTreeMap<FillId, FillState>,
    /// The last `DAY_ROLLED` of this epoch, if any.
    pub day: Option<DayState>,
    /// Highest account equity seen in this epoch while the account had a
    /// valuation.
    pub peak_equity: Option<Decimal>,
    /// When the epoch started.
    pub started_at: Timestamp,
}

impl EpochState {
    /// A fresh epoch whose manual book holds `starting_cash`.
    pub(crate) fn opening(starting_cash: Decimal, at: Timestamp) -> Self {
        let manual = BookState {
            cash: starting_cash,
            contributions: starting_cash,
            ..BookState::default()
        };
        Self {
            starting_cash,
            deposits: Decimal::ZERO,
            withdrawals: Decimal::ZERO,
            books: BTreeMap::from([(BookId::Manual, manual)]),
            intents: BTreeMap::new(),
            orders: BTreeMap::new(),
            fills: BTreeMap::new(),
            day: None,
            peak_equity: None,
            started_at: at,
        }
    }
}

/// One book's snapshot at the start of the current trading day.
///
/// The baseline is persisted with the book so exact daily `PnL` survives a
/// snapshot restore. `equity` includes unrealized `PnL`; the components let the
/// projection split the day's movement into realized and unrealized parts and
/// remove cash flows (`contributions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookDayStart {
    /// The trading day this baseline belongs to.
    pub trading_day: Date,
    /// Book equity at the day roll.
    pub equity: Decimal,
    /// Contributions (starting cash plus deposits minus withdrawals) then.
    pub contributions: Decimal,
    /// Realized `PnL` of the epoch at the day roll.
    pub realized_pnl: Decimal,
    /// Unrealized `PnL` at the day roll.
    pub unrealized_pnl: Decimal,
    /// Fees charged up to the day roll.
    pub fees: Decimal,
    /// Funding exchanged up to the day roll.
    pub funding: Decimal,
    /// Borrow charged up to the day roll.
    pub borrow: Decimal,
}

impl BookDayStart {
    /// The zero baseline for a book first touched after the day rolled.
    #[must_use]
    pub const fn zero(trading_day: Date) -> Self {
        Self {
            trading_day,
            equity: Decimal::ZERO,
            contributions: Decimal::ZERO,
            realized_pnl: Decimal::ZERO,
            unrealized_pnl: Decimal::ZERO,
            fees: Decimal::ZERO,
            funding: Decimal::ZERO,
            borrow: Decimal::ZERO,
        }
    }
}

/// One book's exact `PnL` since its current day's baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookDayPnl {
    /// The trading day of the baseline.
    pub trading_day: Date,
    /// Equity at the day roll.
    pub start_equity: Decimal,
    /// Realized `PnL` since the day roll, including fees, funding and borrow.
    pub realized_pnl: Decimal,
    /// Unrealized `PnL` movement since the day roll.
    pub unrealized_pnl: Decimal,
    /// The sum of realized and unrealized daily `PnL`.
    pub total_pnl: Decimal,
}

/// Cash, totals and open positions of one book (the manual book or one bot's
/// sub-account).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookState {
    /// Cash, or collateral for margined positions. May be negative: the
    /// ledger records facts and risk prevents overdrafts.
    pub cash: Decimal,
    /// Starting cash plus deposits minus withdrawals.
    pub contributions: Decimal,
    /// Realized `PnL` of this epoch, including positions now flat.
    pub realized_pnl: Decimal,
    /// Fees charged.
    pub fees: Decimal,
    /// Funding exchanged: positive received, negative paid.
    pub funding: Decimal,
    /// Borrow charged.
    pub borrow: Decimal,
    /// Open positions by symbol. A flat position is removed.
    pub positions: BTreeMap<String, PositionState>,
    /// Highest book equity seen in this epoch while the book had a valuation.
    pub peak_equity: Option<Decimal>,
    /// Baseline at the current day roll. `None` only on a legacy snapshot or
    /// before the first roll; budgets treat it as missing and fail closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_start: Option<BookDayStart>,
}

/// One open position under average cost (D-038).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionState {
    /// Signed quantity `Q`: positive long, negative short, never zero.
    pub qty: Qty,
    /// Signed cost basis `B`: the sum of signed quantity times price times
    /// multiplier of the open quantity.
    pub cost_basis: Decimal,
    /// Realized `PnL` booked since the position opened. A flip through zero
    /// starts a new position.
    pub realized_pnl: Decimal,
    /// Fees charged on fills of this position.
    pub fees_paid: Decimal,
    /// Time of the fill that opened the position.
    pub opened_at: Timestamp,
    /// Time of the last fill.
    pub updated_at: Timestamp,
}

/// Where an intent is in its confirmation lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum IntentPhase {
    /// Created and risk-evaluated; waiting for confirmation.
    Pending,
    /// Waiting for an approver.
    ApprovalRequested,
    /// Approved; may be confirmed.
    Approved,
    /// Confirmed for exactly one order. Terminal.
    Confirmed,
    /// Rejected. Terminal.
    Rejected,
    /// Its TTL elapsed. Terminal.
    Expired,
}

impl IntentPhase {
    /// Whether no further intent event is allowed.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Confirmed | Self::Rejected | Self::Expired)
    }
}

/// One intent, from creation to a terminal phase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntentState {
    /// Book the intent trades for.
    pub book: BookId,
    /// Instrument symbol.
    pub symbol: String,
    /// Direction.
    pub side: OrderSide,
    /// Requested quantity, positive.
    pub qty: Qty,
    /// Execution terms its order must copy.
    pub terms: OrderTerms,
    /// Lifecycle phase.
    pub phase: IntentPhase,
    /// The order it was confirmed for.
    pub order_id: Option<OrderId>,
    /// When the intent was created.
    pub created_at: Timestamp,
    /// When the confirmation TTL elapses (D-039). The projection rejects any
    /// `INTENT_CREATED` whose `expires_at - created_at` is not
    /// `INTENT_TTL_MS`.
    pub expires_at: Timestamp,
    /// When the intent last changed.
    pub updated_at: Timestamp,
    /// Actor that created the intent. Orders keep this origin so an agent's
    /// budget counts a proposal the operator confirms. `None` only on a legacy
    /// snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<Actor>,
}

/// The execution terms an order must copy from its intent.
///
/// There is one exception, and it only goes one way: an order may be
/// reduce-only when its intent did not ask for it. The OMS does that to an order
/// that was admitted because it closes, and the record has to say so, or a
/// restart would let the order open a position (AP-003).
///
/// Prices that the OMS may legitimately refine (`limit_price` and
/// `reference_price` against `requested_price`) are not part of it; T13
/// compares those.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderTerms {
    /// Order type.
    pub order_type: OrderType,
    /// Time in force.
    pub time_in_force: Option<TimeInForce>,
    /// Whether the order may only reduce a position.
    pub reduce_only: bool,
    /// Stop trigger price.
    pub stop_price: Option<Price>,
    /// Take-profit price.
    pub take_profit_price: Option<Price>,
    /// Stop-loss price.
    pub stop_loss_price: Option<Price>,
    /// TWAP slice count.
    pub twap_slices: Option<u32>,
    /// Operational mode; always paper in the ledger for now.
    pub mode: OperationalMode,
}

impl OrderTerms {
    /// The terms an intent asks for.
    pub(crate) fn of_intent(intent: &OrderIntent) -> Self {
        Self {
            order_type: intent.order_type,
            time_in_force: intent.time_in_force,
            reduce_only: intent.reduce_only,
            stop_price: intent.stop_price,
            take_profit_price: intent.take_profit_price,
            stop_loss_price: intent.stop_loss_price,
            twap_slices: intent.twap_slices,
            mode: intent.mode,
        }
    }

    /// The terms an order carries.
    pub(crate) fn of_order(order: &Order) -> Self {
        Self {
            order_type: order.order_type,
            time_in_force: order.time_in_force,
            reduce_only: order.reduce_only,
            stop_price: order.stop_price,
            take_profit_price: order.take_profit_price,
            stop_loss_price: order.stop_loss_price,
            twap_slices: order.twap_slices,
            mode: order.mode,
        }
    }

    /// The name of the first field in which the order's terms `other` do not
    /// honour these terms of its intent, if any.
    pub(crate) fn first_difference(&self, other: &Self) -> Option<&'static str> {
        [
            ("order_type", self.order_type == other.order_type),
            ("time_in_force", self.time_in_force == other.time_in_force),
            ("reduce_only", other.reduce_only || !self.reduce_only),
            ("stop_price", self.stop_price == other.stop_price),
            (
                "take_profit_price",
                self.take_profit_price == other.take_profit_price,
            ),
            (
                "stop_loss_price",
                self.stop_loss_price == other.stop_loss_price,
            ),
            ("twap_slices", self.twap_slices == other.twap_slices),
            ("mode", self.mode == other.mode),
        ]
        .into_iter()
        .find(|(_, same)| !same)
        .map(|(field, _)| field)
    }
}

/// Where an order is in its lifecycle (`TARGET_ARCHITECTURE.md` §6.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum OrderPhase {
    /// Sent to the venue, not yet acknowledged.
    Submitted,
    /// Acknowledged by the venue; may fill.
    Accepted,
    /// Some quantity filled; may fill further.
    PartiallyFilled,
    /// The whole quantity filled. Terminal.
    Filled,
    /// Canceled. Terminal.
    Canceled,
    /// Rejected by the venue. Terminal.
    Rejected,
    /// Its time in force elapsed. Terminal.
    Expired,
}

impl OrderPhase {
    /// Whether the order is still working: submitted, accepted or partially
    /// filled, whether or not a cancel was requested.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(
            self,
            Self::Submitted | Self::Accepted | Self::PartiallyFilled
        )
    }

    /// Whether a fill may arrive: accepted or partially filled (invariant 2).
    #[must_use]
    pub const fn accepts_fills(self) -> bool {
        matches!(self, Self::Accepted | Self::PartiallyFilled)
    }

    /// Whether no further order event is allowed.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        !self.is_open()
    }
}

/// One order, from submission to a terminal phase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderState {
    /// Book the order trades for.
    pub book: BookId,
    /// Intent the order came from.
    pub intent_id: IntentId,
    /// Instrument symbol.
    pub symbol: String,
    /// Direction.
    pub side: OrderSide,
    /// Order quantity, positive.
    pub qty: Qty,
    /// Quantity filled so far; never above `qty`.
    pub filled_qty: Qty,
    /// Sum of fill quantity times fill price, without the multiplier.
    pub filled_notional: Decimal,
    /// Volume-weighted average fill price, rounded to 18 decimal places.
    pub avg_fill_price: Option<Price>,
    /// Lifecycle phase.
    pub phase: OrderPhase,
    /// Whether a cancel was requested. The order may still fill until the
    /// venue confirms the cancel.
    pub cancel_requested: bool,
    /// The venue's identifier, from `ORDER_ACCEPTED`.
    pub venue_order_id: Option<String>,
    /// How far the order has come at the venue, from the last
    /// `ORDER_PROGRESSED`. `None` when no entry said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<OrderProgress>,
    /// When the order was submitted.
    pub submitted_at: Timestamp,
    /// When the order last changed.
    pub updated_at: Timestamp,
    /// Actor that originated the order (the intent's creator, or the submitter
    /// when the intent predates origin tracking). `None` only on a legacy
    /// snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Actor>,
}

/// One fill and the fees charged against it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FillState {
    /// Book the fill belongs to.
    pub book: BookId,
    /// Order the fill executed.
    pub order_id: OrderId,
    /// Instrument symbol.
    pub symbol: String,
    /// Direction.
    pub side: OrderSide,
    /// Quantity executed, positive.
    pub qty: Qty,
    /// Execution price, positive.
    pub price: Price,
    /// The fill's informational fee: the ceiling for its `FEE_CHARGED`
    /// entries.
    pub fee_usd: Decimal,
    /// Sum of the `FEE_CHARGED` amounts for this fill so far.
    pub fees_charged: Decimal,
    /// `PnL` this fill realized.
    pub realized_pnl: Decimal,
    /// Execution time.
    pub filled_at: Timestamp,
}

/// The latest mark for one symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkState {
    /// Mark price, positive.
    pub price: Price,
    /// When the mark was observed. Marks never go back in time.
    pub observed_at: Timestamp,
}

/// The trading day from the epoch's last `DAY_ROLLED`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DayState {
    /// The trading day that started.
    pub trading_day: Date,
    /// IANA time zone of the boundary.
    pub timezone: String,
    /// Account equity at the start of the day.
    pub start_of_day_equity: Decimal,
    /// When the day was rolled.
    pub rolled_at: Timestamp,
}
