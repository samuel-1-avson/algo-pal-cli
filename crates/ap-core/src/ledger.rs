//! Ledger events: the facts the single OMS/ledger writer appends to the event
//! store.
//!
//! Every change to trading state is one [`LedgerEvent`], written by exactly one
//! writer and wrapped in a [`LedgerEntry`] that names the [`Actor`] that caused
//! it (`AGENTS.md` rule 6). `ap-store` assigns sequence numbers and the hash
//! chain. This module only defines the vocabulary, so `ap-store`, `ap-risk` and
//! `ap-oms` can share it without depending on one another (D-031).
//!
//! # Wire format
//!
//! A [`LedgerEvent`] is an internally tagged JSON object. `kind` is the
//! `SCREAMING_SNAKE_CASE` variant name, and every other field is `camelCase`.
//! Money is an exact decimal string with its currency. Instants are Unix
//! milliseconds, and a trading day is an ISO date (`2026-12-07`).
//!
//! # Accounting conventions the projections rely on
//!
//! - Fees are separate [`LedgerEvent::FeeCharged`] entries and are never netted
//!   into a fill price. A [`Fill`]'s `fee_usd` is informational. It must equal
//!   the sum of the fee entries that reference that fill.
//! - Fee and borrow amounts are non-negative costs. Funding is a signed cash
//!   change to the book: positive is received, negative is paid.
//! - A reset never deletes history. [`LedgerEvent::PaperAccountReset`] starts a
//!   new [`Epoch`] (audit M5).
//! - Positions belong to a [`BookId`]: the operator's manual book or one bot's
//!   book. A bot can only change its own book (audit M3).

use std::{fmt, str::FromStr};

use jiff::{Timestamp, civil::Date};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    enums::Actor,
    error::CoreError,
    ids::{AccountId, AgentId, BotId, CorrelationId, FillId, IntentId, OrderId},
    money::{Currency, Money, Price, Qty},
    types::{Fill, Order, OrderIntent, RiskPolicy},
};

/// The book that owns cash, orders, and positions inside an account.
///
/// | Variant | Wire form |
/// | --- | --- |
/// | [`BookId::Manual`] | `MANUAL` |
/// | [`BookId::Bot`] | `BOT:<ulid>` |
///
/// Parsing is strict, using the same rules as [`Actor`]: an uppercase prefix
/// and a valid ULID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum BookId {
    /// The operator's manual book.
    Manual,
    /// A bot's sub-account.
    Bot(BotId),
}

impl fmt::Display for BookId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Manual => f.write_str("MANUAL"),
            Self::Bot(id) => write!(f, "BOT:{id}"),
        }
    }
}

impl FromStr for BookId {
    type Err = CoreError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if raw == "MANUAL" {
            return Ok(Self::Manual);
        }
        raw.strip_prefix("BOT:")
            .and_then(|id| id.parse().ok())
            .map(Self::Bot)
            .ok_or_else(|| invalid("book", raw, "expected MANUAL or BOT:<ulid>"))
    }
}

/// Whose spending a [`Budget`] limits.
///
/// | Variant | Wire form |
/// | --- | --- |
/// | [`BudgetSubject::Bot`] | `BOT:<ulid>` |
/// | [`BudgetSubject::Agent`] | `AGENT:<ulid>` |
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum BudgetSubject {
    /// A trading bot.
    Bot(BotId),
    /// An AI agent.
    Agent(AgentId),
}

impl fmt::Display for BudgetSubject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bot(id) => write!(f, "BOT:{id}"),
            Self::Agent(id) => write!(f, "AGENT:{id}"),
        }
    }
}

impl FromStr for BudgetSubject {
    type Err = CoreError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let parsed = if let Some(id) = raw.strip_prefix("BOT:") {
            id.parse().ok().map(Self::Bot)
        } else if let Some(id) = raw.strip_prefix("AGENT:") {
            id.parse().ok().map(Self::Agent)
        } else {
            None
        };
        parsed.ok_or_else(|| invalid("budget subject", raw, "expected BOT:<ulid> or AGENT:<ulid>"))
    }
}

/// Builds the error returned for a string that is not a valid ledger key.
fn invalid(kind: &'static str, raw: &str, reason: &'static str) -> CoreError {
    CoreError::InvalidId {
        kind,
        value: raw.to_owned(),
        reason,
    }
}

/// Serializes a key through its `Display` form and parses it back strictly.
macro_rules! string_serde {
    ($name:ident) => {
        impl Serialize for $name {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let raw = String::deserialize(deserializer)?;
                raw.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

string_serde!(BookId);
string_serde!(BudgetSubject);

/// An account epoch. It starts at 1, and each paper-account reset increments it.
///
/// Events from every epoch stay in the log. Projections only fold the current
/// epoch, so a reset changes what is shown without deleting history (audit M5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct Epoch(u32);

impl Epoch {
    /// The epoch every account starts in.
    pub const FIRST: Self = Self(1);

    /// Creates an epoch from its number.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidId`] for 0, because epochs start at 1.
    pub fn new(number: u32) -> Result<Self, CoreError> {
        if number == 0 {
            return Err(invalid("epoch", "0", "epochs start at 1"));
        }
        Ok(Self(number))
    }

    /// The epoch number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The epoch that a reset starts.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidId`] if the counter would overflow.
    pub fn next(self) -> Result<Self, CoreError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or_else(|| invalid("epoch", &self.0.to_string(), "epoch counter overflow"))
    }
}

impl TryFrom<u32> for Epoch {
    type Error = CoreError;

    fn try_from(number: u32) -> Result<Self, Self::Error> {
        Self::new(number)
    }
}

impl From<Epoch> for u32 {
    fn from(epoch: Epoch) -> Self {
        epoch.0
    }
}

impl fmt::Display for Epoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// How long an [`OrderIntent`] may be confirmed after it was created, in
/// milliseconds (D-039).
///
/// The window is exclusive: approval requests, approvals and confirmations are
/// only allowed while `now < expires_at`, and the intent expires at
/// `now >= expires_at`. `expires_at` must be exactly `created_at + 120_000 ms`;
/// the projection rejects any other TTL, so the constant is the single source
/// of truth for the ledger gate and the OMS.
pub const INTENT_TTL_MS: i64 = 120_000;

/// Kill-switch level (`TARGET_ARCHITECTURE.md` §6.6).
///
/// [`HaltNew`](Self::HaltNew) and [`Flatten`](Self::Flatten) let an order that
/// only reduces exposure through; [`Disconnect`](Self::Disconnect) blocks every
/// order including a close, because a stopped venue session cannot fill one
/// (D-035). Each level change is recorded as an audited
/// [`LedgerEvent::KillSwitchSet`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum KillSwitchLevel {
    /// Block every order that increases risk.
    HaltNew,
    /// Also close all positions at market (paper and testnet).
    Flatten,
    /// Also cancel all orders and stop venue sessions.
    Disconnect,
}

/// Spending limits for one bot or agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    /// Largest notional of a single order.
    pub max_order_notional: Money,
    /// Most orders per trading day.
    pub max_orders_per_day: u32,
    /// Largest loss per trading day, as a positive amount.
    pub max_loss_per_day: Money,
    /// When the budget stops authorizing orders, in Unix milliseconds.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "jiff::fmt::serde::timestamp::millisecond::optional"
    )]
    pub expires_at: Option<Timestamp>,
}

/// How far a resting order has come at its venue, beyond what its fills say.
///
/// The paper venue is in memory. Without this record a restart would forget it,
/// and the order would then trade elsewhere, or later, than it would have (F13).
/// An absent field is one that the venue has not established.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderProgress {
    /// Whether the stop has triggered. What is left of a stop-limit order then
    /// works at its limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_triggered: bool,
    /// The highest (sell) or lowest (buy) price since a trailing stop was placed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trailing_extreme: Option<Price>,
    /// The estimated quantity ahead of the order at its limit price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_ahead: Option<Qty>,
}

/// One fact about an account's trading state.
///
/// The enum is `#[non_exhaustive]`: P5b adds bot-lifecycle and alert events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "SCREAMING_SNAKE_CASE",
    rename_all_fields = "camelCase"
)]
#[non_exhaustive]
pub enum LedgerEvent {
    /// The account exists. This is the first event of its first epoch.
    AccountOpened {
        /// Reporting currency of the account.
        currency: Currency,
        /// Cash credited to the manual book at opening.
        starting_cash: Money,
        /// IANA time zone of the trading-day boundary, for example `UTC`.
        timezone: String,
    },
    /// Cash moved into a book.
    CashDeposited {
        /// Book credited.
        book: BookId,
        /// Amount deposited, positive.
        amount: Money,
    },
    /// Cash moved out of a book.
    CashWithdrawn {
        /// Book debited.
        book: BookId,
        /// Amount withdrawn, positive.
        amount: Money,
    },
    /// The paper account restarted in a new epoch. Earlier events are kept.
    PaperAccountReset {
        /// The epoch that starts with this event.
        epoch: Epoch,
        /// Cash credited to the manual book in the new epoch.
        starting_cash: Money,
    },
    /// A trading day began in the account's time zone (audit H2).
    DayRolled {
        /// The trading day that starts.
        trading_day: Date,
        /// IANA time zone used for the boundary.
        timezone: String,
        /// Equity snapshotted once at the start of the day.
        start_of_day_equity: Money,
    },
    /// The account risk policy was replaced.
    RiskPolicySet {
        /// The policy now in force.
        policy: Box<RiskPolicy>,
    },
    /// The kill switch changed level. `None` turns it off.
    KillSwitchSet {
        /// The new level, or `None` when the switch is off.
        level: Option<KillSwitchLevel>,
        /// Why it changed.
        reason: String,
    },
    /// A bot or agent budget was set. `None` removes it.
    BudgetSet {
        /// Whose budget this is.
        subject: BudgetSubject,
        /// The budget now in force, or `None` to remove it.
        budget: Option<Budget>,
    },
    /// An intent was created and risk-evaluated, and waits for confirmation.
    IntentCreated {
        /// Book the intent trades for.
        book: BookId,
        /// The intent, including its pre-trade risk evaluation.
        intent: Box<OrderIntent>,
    },
    /// The intent needs approval before it can be confirmed (agent or MCP actor).
    IntentApprovalRequested {
        /// Intent waiting for approval.
        intent_id: IntentId,
    },
    /// The intent was approved and may be confirmed.
    IntentApproved {
        /// Approved intent.
        intent_id: IntentId,
    },
    /// The intent was confirmed, the risk re-check passed, and an order was
    /// created.
    IntentConfirmed {
        /// Confirmed intent.
        intent_id: IntentId,
        /// Order created from it.
        order_id: OrderId,
    },
    /// The intent was rejected by risk, the operator, or an approver.
    IntentRejected {
        /// Rejected intent.
        intent_id: IntentId,
        /// Why it was rejected.
        reason: String,
    },
    /// The intent's confirmation TTL elapsed.
    IntentExpired {
        /// Expired intent.
        intent_id: IntentId,
    },
    /// An order was sent to its venue.
    OrderSubmitted {
        /// Book the order trades for.
        book: BookId,
        /// The order as submitted.
        order: Box<Order>,
    },
    /// The venue acknowledged the order.
    OrderAccepted {
        /// Accepted order.
        order_id: OrderId,
        /// The venue's own identifier, when it has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        venue_order_id: Option<String>,
    },
    /// A resting order came further without a fill: its stop triggered, its
    /// trailing price moved, or its place in the queue did.
    OrderProgressed {
        /// The resting order.
        order_id: OrderId,
        /// How far it has come. This replaces what an earlier entry said.
        progress: OrderProgress,
    },
    /// The venue rejected the order.
    OrderRejected {
        /// Rejected order.
        order_id: OrderId,
        /// Why the venue rejected it.
        reason: String,
    },
    /// A cancel was requested.
    OrderCancelRequested {
        /// Order to cancel.
        order_id: OrderId,
        /// Why the cancel was requested.
        reason: String,
    },
    /// The venue confirmed the cancel.
    OrderCanceled {
        /// Canceled order.
        order_id: OrderId,
    },
    /// The order's time in force elapsed.
    OrderExpired {
        /// Expired order.
        order_id: OrderId,
    },
    /// Part or all of an order executed.
    OrderFilled {
        /// Book the fill belongs to.
        book: BookId,
        /// The execution.
        fill: Box<Fill>,
    },
    /// A trading fee was charged for a fill.
    FeeCharged {
        /// Book charged.
        book: BookId,
        /// Order the fee belongs to.
        order_id: OrderId,
        /// Fill the fee belongs to.
        fill_id: FillId,
        /// Fee amount, a non-negative cost.
        amount: Money,
    },
    /// Perpetual funding was exchanged for a position.
    FundingAccrued {
        /// Book that holds the position.
        book: BookId,
        /// Instrument symbol.
        symbol: String,
        /// Signed cash change: positive received, negative paid.
        cash_delta: Money,
    },
    /// A short-borrow cost was charged.
    BorrowCharged {
        /// Book that holds the short.
        book: BookId,
        /// Instrument symbol.
        symbol: String,
        /// Borrow cost, a non-negative amount.
        amount: Money,
    },
    /// A mark price was recorded for valuation.
    MarkUpdated {
        /// Instrument symbol.
        symbol: String,
        /// Mark price.
        mark: Price,
        /// When the mark was observed, in Unix milliseconds.
        #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
        observed_at: Timestamp,
    },
}

impl LedgerEvent {
    /// Every tag that [`Self::kind`] gives, in the order of the variants.
    pub const KINDS: [&'static str; 26] = [
        "ACCOUNT_OPENED",
        "CASH_DEPOSITED",
        "CASH_WITHDRAWN",
        "PAPER_ACCOUNT_RESET",
        "DAY_ROLLED",
        "RISK_POLICY_SET",
        "KILL_SWITCH_SET",
        "BUDGET_SET",
        "INTENT_CREATED",
        "INTENT_APPROVAL_REQUESTED",
        "INTENT_APPROVED",
        "INTENT_CONFIRMED",
        "INTENT_REJECTED",
        "INTENT_EXPIRED",
        "ORDER_SUBMITTED",
        "ORDER_ACCEPTED",
        "ORDER_PROGRESSED",
        "ORDER_REJECTED",
        "ORDER_CANCEL_REQUESTED",
        "ORDER_CANCELED",
        "ORDER_EXPIRED",
        "ORDER_FILLED",
        "FEE_CHARGED",
        "FUNDING_ACCRUED",
        "BORROW_CHARGED",
        "MARK_UPDATED",
    ];

    /// The wire `kind` tag, for example `ORDER_FILLED`.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::AccountOpened { .. } => "ACCOUNT_OPENED",
            Self::CashDeposited { .. } => "CASH_DEPOSITED",
            Self::CashWithdrawn { .. } => "CASH_WITHDRAWN",
            Self::PaperAccountReset { .. } => "PAPER_ACCOUNT_RESET",
            Self::DayRolled { .. } => "DAY_ROLLED",
            Self::RiskPolicySet { .. } => "RISK_POLICY_SET",
            Self::KillSwitchSet { .. } => "KILL_SWITCH_SET",
            Self::BudgetSet { .. } => "BUDGET_SET",
            Self::IntentCreated { .. } => "INTENT_CREATED",
            Self::IntentApprovalRequested { .. } => "INTENT_APPROVAL_REQUESTED",
            Self::IntentApproved { .. } => "INTENT_APPROVED",
            Self::IntentConfirmed { .. } => "INTENT_CONFIRMED",
            Self::IntentRejected { .. } => "INTENT_REJECTED",
            Self::IntentExpired { .. } => "INTENT_EXPIRED",
            Self::OrderSubmitted { .. } => "ORDER_SUBMITTED",
            Self::OrderAccepted { .. } => "ORDER_ACCEPTED",
            Self::OrderProgressed { .. } => "ORDER_PROGRESSED",
            Self::OrderRejected { .. } => "ORDER_REJECTED",
            Self::OrderCancelRequested { .. } => "ORDER_CANCEL_REQUESTED",
            Self::OrderCanceled { .. } => "ORDER_CANCELED",
            Self::OrderExpired { .. } => "ORDER_EXPIRED",
            Self::OrderFilled { .. } => "ORDER_FILLED",
            Self::FeeCharged { .. } => "FEE_CHARGED",
            Self::FundingAccrued { .. } => "FUNDING_ACCRUED",
            Self::BorrowCharged { .. } => "BORROW_CHARGED",
            Self::MarkUpdated { .. } => "MARK_UPDATED",
        }
    }

    /// The book this event changes directly, when it names one.
    ///
    /// Events that refer to an order or intent by id return `None`. Their book
    /// is the one recorded when that order or intent was created.
    #[must_use]
    pub const fn book(&self) -> Option<BookId> {
        match self {
            Self::CashDeposited { book, .. }
            | Self::CashWithdrawn { book, .. }
            | Self::IntentCreated { book, .. }
            | Self::OrderSubmitted { book, .. }
            | Self::OrderFilled { book, .. }
            | Self::FeeCharged { book, .. }
            | Self::FundingAccrued { book, .. }
            | Self::BorrowCharged { book, .. } => Some(*book),
            Self::AccountOpened { .. } | Self::PaperAccountReset { .. } => Some(BookId::Manual),
            _ => None,
        }
    }
}

/// A [`LedgerEvent`] with its provenance, before the store assigns `seq` and
/// hashes.
///
/// Every mutation carries the [`Actor`] that caused it. `correlation` groups the
/// events of one request, and `causation_seq` points at the stored event that
/// triggered this one (for example the fill that a fee belongs to).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerEntry {
    /// When the writer recorded the event, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub at: Timestamp,
    /// Who caused the event.
    pub actor: Actor,
    /// Which kind of client wrote the event (`cli`, `app`, `engine`,
    /// `mcp:<id>`). Signed into the hash payload; older entries have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_client: Option<String>,
    /// Account the event belongs to.
    pub account: AccountId,
    /// Account epoch the event belongs to.
    pub epoch: Epoch,
    /// Request that this event is part of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation: Option<CorrelationId>,
    /// Sequence number of the stored event that caused this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causation_seq: Option<u64>,
    /// The fact itself.
    pub event: LedgerEvent,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use rust_decimal::Decimal;

    use super::*;
    use crate::{
        enums::{
            IntentStatus, OperationalMode, OrderSide, OrderStatus, OrderType, ProviderId,
            TimeInForce,
        },
        money::Qty,
        types::{RiskCheckItem, RiskEvaluation},
    };

    const BOT: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    const OPEN_MS: i64 = 1_767_225_600_000;

    fn ts(offset_ms: i64) -> Timestamp {
        Timestamp::from_millisecond(OPEN_MS + offset_ms).unwrap()
    }

    fn usd(amount: &str) -> Money {
        Money::parse(amount, Currency::Usd).unwrap()
    }

    fn bot_book() -> BookId {
        BookId::Bot(BOT.parse().unwrap())
    }

    fn evaluation() -> RiskEvaluation {
        RiskEvaluation {
            approved: true,
            blocked_reasons: Vec::new(),
            checks: Vec::new(),
            estimated_notional_usd: Decimal::new(50_000, 0),
            estimated_fee_usd: Decimal::new(20, 0),
            estimated_slippage_usd: Decimal::new(15, 0),
            evaluated_at: ts(0),
        }
    }

    fn intent() -> OrderIntent {
        OrderIntent {
            id: IntentId::from_parts(1, 1).unwrap(),
            client_order_id: "cli-1".to_owned(),
            symbol: "BTC/USD".to_owned(),
            side: OrderSide::Buy,
            order_type: OrderType::Market,
            time_in_force: None,
            qty: "0.5".parse().unwrap(),
            limit_price: None,
            stop_price: None,
            take_profit_price: None,
            stop_loss_price: None,
            twap_slices: None,
            trailing_distance_bps: None,
            gtd_expires_at: None,
            reference_price: "100000".parse().unwrap(),
            provider: ProviderId::Hyperliquid,
            price_timestamp: ts(0),
            reduce_only: false,
            mode: OperationalMode::Paper,
            bot_id: None,
            status: IntentStatus::PendingConfirmation,
            risk_evaluation: evaluation(),
            created_at: ts(0),
            expires_at: ts(120_000),
        }
    }

    fn order() -> Order {
        Order {
            id: OrderId::from_parts(2, 2).unwrap(),
            intent_id: IntentId::from_parts(1, 1).unwrap(),
            client_order_id: "cli-1".to_owned(),
            symbol: "BTC/USD".to_owned(),
            side: OrderSide::Buy,
            order_type: OrderType::Market,
            time_in_force: None,
            qty: "0.5".parse().unwrap(),
            filled_qty: Qty::new(Decimal::ZERO).unwrap(),
            requested_price: "100000".parse().unwrap(),
            stop_price: None,
            take_profit_price: None,
            stop_loss_price: None,
            twap_slices: None,
            twap_slices_done: None,
            trailing_distance_bps: None,
            gtd_expires_at: None,
            fill_price: None,
            fee_usd: Decimal::ZERO,
            slippage_usd: Decimal::ZERO,
            status: OrderStatus::Submitted,
            mode: OperationalMode::Paper,
            provider: ProviderId::Hyperliquid,
            bot_id: None,
            reduce_only: false,
            realized_pnl_usd: None,
            exit_reason: None,
            rejection_reason: None,
            created_at: ts(1_000),
            updated_at: ts(1_000),
        }
    }

    fn fill() -> Fill {
        Fill {
            id: FillId::from_parts(3, 3).unwrap(),
            order_id: OrderId::from_parts(2, 2).unwrap(),
            intent_id: Some(IntentId::from_parts(1, 1).unwrap()),
            client_order_id: "cli-1".to_owned(),
            symbol: "BTC/USD".to_owned(),
            side: OrderSide::Buy,
            qty: "0.5".parse().unwrap(),
            fill_price: "100015".parse().unwrap(),
            fee_usd: Decimal::new(20_006, 3),
            slippage_usd: Decimal::new(75, 1),
            realized_pnl_usd: None,
            provider: ProviderId::Hyperliquid,
            bot_id: None,
            filled_at: ts(2_000),
        }
    }

    /// An intent, its order and its fill with every field that can be left out.
    fn full() -> (OrderIntent, Order, Fill) {
        let price = |text: &str| Some(text.parse::<Price>().unwrap());
        let intent = OrderIntent {
            order_type: OrderType::StopLimit,
            time_in_force: Some(TimeInForce::Gtd),
            limit_price: price("100500"),
            stop_price: price("100400"),
            take_profit_price: price("110000"),
            stop_loss_price: price("95000"),
            twap_slices: Some(4),
            trailing_distance_bps: Some(150),
            bot_id: Some(BOT.parse().unwrap()),
            gtd_expires_at: Some(ts(3_600_000)),
            risk_evaluation: RiskEvaluation {
                approved: false,
                blocked_reasons: vec!["the order is too large".to_owned()],
                checks: vec![RiskCheckItem {
                    rule: "MAX_ORDER_NOTIONAL".to_owned(),
                    passed: false,
                    detail: "the order is too large".to_owned(),
                }],
                ..evaluation()
            },
            ..intent()
        };
        let order = Order {
            order_type: intent.order_type,
            time_in_force: intent.time_in_force,
            stop_price: intent.stop_price,
            take_profit_price: intent.take_profit_price,
            stop_loss_price: intent.stop_loss_price,
            twap_slices: intent.twap_slices,
            twap_slices_done: Some(1),
            trailing_distance_bps: intent.trailing_distance_bps,
            gtd_expires_at: intent.gtd_expires_at,
            fill_price: price("100500"),
            bot_id: intent.bot_id,
            realized_pnl_usd: Some(Decimal::new(-125, 2)),
            exit_reason: Some("STOP_LOSS".to_owned()),
            rejection_reason: Some("post-only would cross".to_owned()),
            ..order()
        };
        let fill = Fill {
            realized_pnl_usd: order.realized_pnl_usd,
            bot_id: order.bot_id,
            ..fill()
        };
        (intent, order, fill)
    }

    /// At least one sample of every variant. `kind()` is an exhaustive match, so a new
    /// variant fails to compile there until it gets a tag. This list must grow
    /// with it.
    #[allow(clippy::too_many_lines)]
    fn every_variant() -> Vec<LedgerEvent> {
        let order_id = OrderId::from_parts(2, 2).unwrap();
        let intent_id = IntentId::from_parts(1, 1).unwrap();
        let (full_intent, full_order, full_fill) = full();
        vec![
            LedgerEvent::AccountOpened {
                currency: Currency::Usd,
                starting_cash: usd("100000.00"),
                timezone: "UTC".to_owned(),
            },
            LedgerEvent::CashDeposited {
                book: bot_book(),
                amount: usd("2500.5"),
            },
            LedgerEvent::CashWithdrawn {
                book: BookId::Manual,
                amount: usd("10"),
            },
            LedgerEvent::PaperAccountReset {
                epoch: Epoch::FIRST.next().unwrap(),
                starting_cash: usd("50000"),
            },
            LedgerEvent::DayRolled {
                trading_day: Date::constant(2026, 12, 7),
                timezone: "America/New_York".to_owned(),
                start_of_day_equity: usd("100123.45"),
            },
            LedgerEvent::RiskPolicySet {
                policy: Box::default(),
            },
            LedgerEvent::RiskPolicySet {
                policy: Box::new(RiskPolicy {
                    kill_switch_level: Some(KillSwitchLevel::HaltNew),
                    ..RiskPolicy::default()
                }),
            },
            LedgerEvent::KillSwitchSet {
                level: Some(KillSwitchLevel::HaltNew),
                reason: "operator".to_owned(),
            },
            LedgerEvent::KillSwitchSet {
                level: None,
                reason: "cleared".to_owned(),
            },
            LedgerEvent::BudgetSet {
                subject: BudgetSubject::Bot(BOT.parse().unwrap()),
                budget: Some(Budget {
                    max_order_notional: usd("5000"),
                    max_orders_per_day: 20,
                    max_loss_per_day: usd("250"),
                    expires_at: Some(ts(86_400_000)),
                }),
            },
            LedgerEvent::BudgetSet {
                subject: BudgetSubject::Agent(BOT.parse().unwrap()),
                budget: None,
            },
            LedgerEvent::IntentCreated {
                book: BookId::Manual,
                intent: Box::new(intent()),
            },
            LedgerEvent::IntentCreated {
                book: bot_book(),
                intent: Box::new(full_intent),
            },
            LedgerEvent::IntentApprovalRequested { intent_id },
            LedgerEvent::IntentApproved { intent_id },
            LedgerEvent::IntentConfirmed {
                intent_id,
                order_id,
            },
            LedgerEvent::IntentRejected {
                intent_id,
                reason: "MAX_ORDER_NOTIONAL".to_owned(),
            },
            LedgerEvent::IntentExpired { intent_id },
            LedgerEvent::OrderSubmitted {
                book: BookId::Manual,
                order: Box::new(order()),
            },
            LedgerEvent::OrderSubmitted {
                book: bot_book(),
                order: Box::new(full_order),
            },
            LedgerEvent::OrderAccepted {
                order_id,
                venue_order_id: Some("paper-1".to_owned()),
            },
            LedgerEvent::OrderAccepted {
                order_id,
                venue_order_id: None,
            },
            LedgerEvent::OrderProgressed {
                order_id,
                progress: OrderProgress {
                    stop_triggered: true,
                    trailing_extreme: Some("101000.5".parse().unwrap()),
                    queue_ahead: Some("0.25".parse().unwrap()),
                },
            },
            LedgerEvent::OrderProgressed {
                order_id,
                progress: OrderProgress::default(),
            },
            LedgerEvent::OrderRejected {
                order_id,
                reason: "post-only would cross".to_owned(),
            },
            LedgerEvent::OrderCancelRequested {
                order_id,
                reason: "operator".to_owned(),
            },
            LedgerEvent::OrderCanceled { order_id },
            LedgerEvent::OrderExpired { order_id },
            LedgerEvent::OrderFilled {
                book: BookId::Manual,
                fill: Box::new(fill()),
            },
            LedgerEvent::OrderFilled {
                book: bot_book(),
                fill: Box::new(full_fill),
            },
            LedgerEvent::FeeCharged {
                book: BookId::Manual,
                order_id,
                fill_id: FillId::from_parts(3, 3).unwrap(),
                amount: usd("20.006"),
            },
            LedgerEvent::FundingAccrued {
                book: bot_book(),
                symbol: "BTC/USD".to_owned(),
                cash_delta: usd("-1.25"),
            },
            LedgerEvent::BorrowCharged {
                book: bot_book(),
                symbol: "ETH/USD".to_owned(),
                amount: usd("0.40"),
            },
            LedgerEvent::MarkUpdated {
                symbol: "BTC/USD".to_owned(),
                mark: "100250.5".parse().unwrap(),
                observed_at: ts(3_000),
            },
        ]
    }

    #[test]
    fn every_variant_round_trips_with_its_kind_tag() {
        let samples = every_variant();
        let mut kinds: Vec<&str> = samples.iter().map(LedgerEvent::kind).collect();
        kinds.dedup();
        assert_eq!(
            kinds,
            LedgerEvent::KINDS,
            "samples of every variant, in order"
        );

        for event in samples {
            let json = serde_json::to_value(&event).unwrap();
            assert_eq!(json["kind"], event.kind(), "{json}");
            let back: LedgerEvent = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(back, event, "{json}");
        }
    }

    /// How the ledger stores each kind, with everything that can be in it. `ap-mcp`
    /// decides about every field of this file whether an MCP host may see it, so a
    /// new field shows there too.
    #[test]
    fn every_kind_is_stored_as_recorded() {
        let recorded = include_str!("../tests/golden/ledger_events.json");
        let recorded: serde_json::Value = serde_json::from_str(recorded).unwrap();
        let stored = serde_json::to_value(every_variant()).unwrap();
        assert_eq!(stored, recorded, "stored now:\n{stored:#}\nend");
    }

    #[test]
    fn the_wire_shape_is_tagged_camel_case_with_exact_money() {
        let event = LedgerEvent::FundingAccrued {
            book: bot_book(),
            symbol: "BTC/USD".to_owned(),
            cash_delta: usd("-1.25"),
        };
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(
            json,
            format!(
                r#"{{"kind":"FUNDING_ACCRUED","book":"BOT:{BOT}","symbol":"BTC/USD","cashDelta":{{"amount":"-1.25","currency":"USD"}}}}"#
            )
        );

        let rolled = serde_json::to_value(LedgerEvent::DayRolled {
            trading_day: Date::constant(2026, 3, 8),
            timezone: "America/New_York".to_owned(),
            start_of_day_equity: usd("1"),
        })
        .unwrap();
        assert_eq!(rolled["tradingDay"], "2026-03-08");
        assert_eq!(rolled["startOfDayEquity"]["amount"], "1");
    }

    #[test]
    fn order_progress_only_carries_what_is_known() {
        let event = |progress| LedgerEvent::OrderProgressed {
            order_id: OrderId::from_parts(2, 2).unwrap(),
            progress,
        };
        let known = serde_json::to_value(event(OrderProgress {
            trailing_extreme: Some("66000".parse().unwrap()),
            ..OrderProgress::default()
        }))
        .unwrap();
        assert_eq!(
            known["progress"],
            serde_json::json!({"trailingExtreme": "66000"})
        );
        let unknown = serde_json::to_value(event(OrderProgress::default())).unwrap();
        assert_eq!(unknown["progress"], serde_json::json!({}));
    }

    #[test]
    fn an_unknown_kind_is_rejected() {
        let error = serde_json::from_str::<LedgerEvent>(r#"{"kind":"ORDER_TELEPORTED"}"#);
        assert!(error.is_err());
    }

    #[test]
    fn book_ids_parse_strictly() {
        assert_eq!("MANUAL".parse::<BookId>().unwrap(), BookId::Manual);
        assert_eq!(bot_book().to_string(), format!("BOT:{BOT}"));
        assert_eq!(format!("BOT:{BOT}").parse::<BookId>().unwrap(), bot_book());
        for bad in [
            "",
            "manual",
            "BOT",
            "BOT:",
            "bot:01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "BOT-AB12",
        ] {
            assert!(bad.parse::<BookId>().is_err(), "{bad:?} must be rejected");
        }
        let json = serde_json::to_string(&BookId::Manual).unwrap();
        assert_eq!(json, r#""MANUAL""#);
        assert!(serde_json::from_str::<BookId>(r#""USER""#).is_err());
    }

    #[test]
    fn budget_subjects_parse_strictly() {
        let agent: BudgetSubject = format!("AGENT:{BOT}").parse().unwrap();
        assert_eq!(agent.to_string(), format!("AGENT:{BOT}"));
        for bad in [
            "",
            "MANUAL",
            "AGENT:",
            "USER",
            "MCP:01ARZ3NDEKTSV4RRFFQ69G5FAV",
        ] {
            assert!(
                bad.parse::<BudgetSubject>().is_err(),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn epochs_start_at_one_and_never_wrap() {
        assert_eq!(Epoch::FIRST.get(), 1);
        assert!(Epoch::new(0).is_err());
        assert!(serde_json::from_str::<Epoch>("0").is_err());
        assert_eq!(serde_json::from_str::<Epoch>("3").unwrap().get(), 3);
        assert_eq!(Epoch::FIRST.next().unwrap().get(), 2);
        assert!(Epoch::new(u32::MAX).unwrap().next().is_err());
    }

    #[test]
    fn the_book_is_reported_for_book_scoped_events_only() {
        let order_id = OrderId::from_parts(2, 2).unwrap();
        assert_eq!(
            LedgerEvent::OrderFilled {
                book: bot_book(),
                fill: Box::new(fill()),
            }
            .book(),
            Some(bot_book())
        );
        assert_eq!(LedgerEvent::OrderCanceled { order_id }.book(), None);
        assert_eq!(
            LedgerEvent::AccountOpened {
                currency: Currency::Usd,
                starting_cash: usd("1"),
                timezone: "UTC".to_owned(),
            }
            .book(),
            Some(BookId::Manual)
        );
    }

    #[test]
    fn an_entry_carries_its_actor_and_round_trips() {
        let entry = LedgerEntry {
            at: ts(5_000),
            actor: format!("BOT:{BOT}").parse().unwrap(),
            caller_client: None,
            account: AccountId::from_parts(9, 9).unwrap(),
            epoch: Epoch::FIRST,
            correlation: Some(CorrelationId::from_parts(4, 4).unwrap()),
            causation_seq: Some(41),
            event: LedgerEvent::OrderCanceled {
                order_id: OrderId::from_parts(2, 2).unwrap(),
            },
        };
        let json = serde_json::to_value(&entry).unwrap();
        assert_eq!(json["actor"], format!("BOT:{BOT}"));
        assert_eq!(json["at"], OPEN_MS + 5_000);
        assert_eq!(json["epoch"], 1);
        assert_eq!(json["event"]["kind"], "ORDER_CANCELED");
        let back: LedgerEntry = serde_json::from_value(json).unwrap();
        assert_eq!(back, entry);

        let bare = LedgerEntry {
            correlation: None,
            causation_seq: None,
            ..entry
        };
        let json = serde_json::to_value(&bare).unwrap();
        assert!(json.get("correlation").is_none());
        assert!(json.get("causationSeq").is_none());
    }

    #[test]
    fn entry_caller_client_round_trips_schema_v3() {
        let mut entry = LedgerEntry {
            at: ts(5_000),
            actor: Actor::Operator,
            caller_client: Some("app".to_owned()),
            account: AccountId::from_parts(9, 9).unwrap(),
            epoch: Epoch::FIRST,
            correlation: None,
            causation_seq: None,
            event: LedgerEvent::OrderCanceled {
                order_id: OrderId::from_parts(2, 2).unwrap(),
            },
        };
        let json = serde_json::to_value(&entry).unwrap();
        assert_eq!(json["callerClient"], "app");
        let back: LedgerEntry = serde_json::from_value(json).unwrap();
        assert_eq!(back, entry);
        // A pre-v3 payload without the field still decodes.
        entry.caller_client = None;
        let legacy = serde_json::to_value(&entry).unwrap();
        assert!(legacy.get("callerClient").is_none());
        let old: LedgerEntry = serde_json::from_value(legacy).unwrap();
        assert_eq!(old.caller_client, None);
    }
}
