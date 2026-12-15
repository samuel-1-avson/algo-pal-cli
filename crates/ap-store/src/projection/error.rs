//! Typed rejections of the projection, and invalid instrument specs.
//!
//! Every [`ProjectionError`] carries the `seq` of the offending event. For a
//! query such as [`Projection::valuation`](super::Projection::valuation),
//! `seq` is the last applied `seq`: the state the query was asked about.

use ap_core::enums::{Actor, InstrumentType, OperationalMode};
use ap_core::{AccountId, BookId, BotId, Currency, Epoch, FillId, IntentId, OrderId};
use jiff::Timestamp;
use jiff::civil::Date;
use rust_decimal::Decimal;

use super::state::{IntentPhase, OrderPhase};
use crate::error::StoreError;

/// Why an instrument spec is invalid.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum SpecError {
    /// The symbol is empty.
    #[error("an instrument spec has an empty symbol")]
    EmptySymbol,

    /// A registry value is `NaN` or infinite.
    #[error("{symbol}: {field} {value} is not finite")]
    NonFinite {
        /// Instrument symbol.
        symbol: String,
        /// Registry field, for example `max_leverage`.
        field: &'static str,
        /// The rejected value.
        value: f64,
    },

    /// A registry value has no exact decimal spelling within 28 digits.
    #[error("{symbol}: {field} {value} is not representable as an exact decimal")]
    NotRepresentable {
        /// Instrument symbol.
        symbol: String,
        /// Registry field, for example `contract_multiplier`.
        field: &'static str,
        /// The rejected value.
        value: f64,
    },

    /// A multiplier or maximum leverage is zero or negative.
    #[error("{symbol}: {field} must be positive, got {value}")]
    NotPositive {
        /// Instrument symbol.
        symbol: String,
        /// Field, `multiplier` or `max_leverage`.
        field: &'static str,
        /// The rejected value.
        value: Decimal,
    },

    /// An instrument type this build does not know how to value. It is never
    /// assumed to be cash-settled.
    #[error("{symbol}: instrument type {instrument_type:?} is not supported")]
    UnsupportedInstrumentType {
        /// Instrument symbol.
        symbol: String,
        /// The registry's instrument type.
        instrument_type: InstrumentType,
    },

    /// Two specs name the same symbol.
    #[error("{symbol} has more than one instrument spec")]
    Duplicate {
        /// The repeated symbol.
        symbol: String,
    },
}

/// Why the projection rejected an event or could not answer a query.
///
/// A rejected event leaves the projection unchanged.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProjectionError {
    /// The event's `seq` is not exactly the last applied `seq` plus one.
    #[error("seq {seq} is out of order: the next event must be seq {expected}")]
    OutOfOrder {
        /// The rejected `seq`.
        seq: u64,
        /// The `seq` the projection expects next.
        expected: u64,
    },

    /// The event store could not be read during a replay.
    #[error("reading the event store from seq {seq} failed: {source}")]
    Store {
        /// The first `seq` of the page being read.
        seq: u64,
        /// The store's error, boxed to keep this error type small.
        #[source]
        source: Box<StoreError>,
    },

    /// An instrument spec passed to a replay is invalid.
    #[error("invalid instrument spec before seq {seq}: {source}")]
    InvalidSpec {
        /// Always 0: specs are checked before any event.
        seq: u64,
        /// What is wrong with the spec.
        #[source]
        source: SpecError,
    },

    /// A bot actor touched a book other than its own, or emitted an
    /// account-level event (audit M3).
    #[error("seq {seq}: {actor} may not emit {kind} on book {book:?}")]
    ActorNotAllowed {
        /// The rejected `seq`.
        seq: u64,
        /// The entry's actor.
        actor: Actor,
        /// The event kind.
        kind: &'static str,
        /// The book the event touches, or `None` for an account-level event.
        book: Option<BookId>,
    },

    /// The account has no `ACCOUNT_OPENED` yet.
    #[error("seq {seq}: account {account} is not open")]
    UnknownAccount {
        /// The rejected `seq`.
        seq: u64,
        /// The account.
        account: AccountId,
    },

    /// A second `ACCOUNT_OPENED` for the same account.
    #[error("seq {seq}: account {account} is already open")]
    AccountAlreadyOpen {
        /// The rejected `seq`.
        seq: u64,
        /// The account.
        account: AccountId,
    },

    /// The entry (or a reset's event) carries the wrong epoch.
    #[error("seq {seq}: account {account} expects epoch {expected}, got {found}")]
    WrongEpoch {
        /// The rejected `seq`.
        seq: u64,
        /// The account.
        account: AccountId,
        /// The epoch the event must carry.
        expected: Epoch,
        /// The epoch it carries.
        found: Epoch,
    },

    /// An amount is not in the account currency.
    #[error("seq {seq}: {what} is in {found}, but the account currency is {expected}")]
    CurrencyMismatch {
        /// The rejected `seq`.
        seq: u64,
        /// Which amount, for example `amount`.
        what: &'static str,
        /// The account currency.
        expected: Currency,
        /// The amount's currency.
        found: Currency,
    },

    /// No instrument spec exists for the symbol.
    #[error("seq {seq}: no instrument spec for {symbol}")]
    UnknownInstrument {
        /// The rejected or queried `seq`.
        seq: u64,
        /// The symbol.
        symbol: String,
    },

    /// Funding for an instrument that is not margined.
    #[error("seq {seq}: {symbol} is not margined, so it accrues no funding")]
    NotMargined {
        /// The rejected `seq`.
        seq: u64,
        /// The symbol.
        symbol: String,
    },

    /// A `bot_id` disagrees with its book: `BOT:x` needs `Some(x)` and
    /// `MANUAL` needs `None`.
    #[error("seq {seq}: {what} {bot_id:?} does not match book {book}")]
    BotIdMismatch {
        /// The rejected `seq`.
        seq: u64,
        /// Which record, for example `fill.bot_id`.
        what: &'static str,
        /// The book.
        book: BookId,
        /// The record's bot id.
        bot_id: Option<BotId>,
    },

    /// A quantity is zero or negative.
    #[error("seq {seq}: {what} must be positive, got {qty}")]
    NonPositiveQty {
        /// The rejected `seq`.
        seq: u64,
        /// Which quantity.
        what: &'static str,
        /// The value.
        qty: Decimal,
    },

    /// A price is zero or negative.
    #[error("seq {seq}: {what} must be positive, got {price}")]
    NonPositivePrice {
        /// The rejected `seq`.
        seq: u64,
        /// Which price.
        what: &'static str,
        /// The value.
        price: Decimal,
    },

    /// An amount that must be positive is zero or negative.
    #[error("seq {seq}: {what} must be positive, got {amount}")]
    NonPositiveAmount {
        /// The rejected `seq`.
        seq: u64,
        /// Which amount.
        what: &'static str,
        /// The value.
        amount: Decimal,
    },

    /// An amount that must not be negative is negative.
    #[error("seq {seq}: {what} must not be negative, got {amount}")]
    NegativeAmount {
        /// The rejected `seq`.
        seq: u64,
        /// Which amount.
        what: &'static str,
        /// The value.
        amount: Decimal,
    },

    /// An intent id that already exists in this epoch.
    #[error("seq {seq}: intent {intent_id} already exists")]
    DuplicateIntent {
        /// The rejected `seq`.
        seq: u64,
        /// The intent.
        intent_id: IntentId,
    },

    /// An intent that does not exist in this epoch.
    #[error("seq {seq}: intent {intent_id} does not exist")]
    UnknownIntent {
        /// The rejected `seq`.
        seq: u64,
        /// The intent.
        intent_id: IntentId,
    },

    /// An intent event the intent's phase does not allow.
    #[error("seq {seq}: intent {intent_id} is {from:?}, so {kind} is not allowed")]
    InvalidIntentTransition {
        /// The rejected `seq`.
        seq: u64,
        /// The intent.
        intent_id: IntentId,
        /// The intent's phase.
        from: IntentPhase,
        /// The event kind.
        kind: &'static str,
    },

    /// An `INTENT_CREATED` whose lifetime is not exactly
    /// `INTENT_TTL_MS` (D-039).
    #[error(
        "seq {seq}: the intent lifetime from {created_at} to {expires_at} is not exactly \
         INTENT_TTL_MS"
    )]
    InvalidIntentTtl {
        /// The rejected `seq`.
        seq: u64,
        /// The intent's creation time.
        created_at: Timestamp,
        /// The intent's expiry time.
        expires_at: Timestamp,
    },

    /// An approval request, approval or confirmation at or after the
    /// intent's expiry (D-039, exclusive).
    #[error("seq {seq}: intent {intent_id} expired at {expires_at}, so it cannot change at {at}")]
    IntentTtlElapsed {
        /// The rejected `seq`.
        seq: u64,
        /// The intent.
        intent_id: IntentId,
        /// When the intent's TTL elapsed.
        expires_at: Timestamp,
        /// When the rejected event arrived.
        at: Timestamp,
    },

    /// An `INTENT_EXPIRED` before the intent's expiry (D-039, exclusive).
    #[error("seq {seq}: intent {intent_id} expires at {expires_at}, so it cannot expire at {at}")]
    IntentNotExpired {
        /// The rejected `seq`.
        seq: u64,
        /// The intent.
        intent_id: IntentId,
        /// When the intent's TTL elapses.
        expires_at: Timestamp,
        /// When the rejected event arrived.
        at: Timestamp,
    },

    /// An order whose intent is not `Confirmed` for that order id.
    #[error(
        "seq {seq}: order {order_id} needs intent {intent_id} confirmed for it, \
         but the intent is {phase:?} for order {confirmed_order:?}"
    )]
    IntentNotConfirmed {
        /// The rejected `seq`.
        seq: u64,
        /// The intent named by the order.
        intent_id: IntentId,
        /// The order.
        order_id: OrderId,
        /// The intent's phase.
        phase: IntentPhase,
        /// The order id the intent was confirmed for, if any.
        confirmed_order: Option<OrderId>,
    },

    /// An intent confirmed for an order id that another intent already holds.
    #[error("seq {seq}: order {order_id} is already claimed by intent {intent_id}")]
    OrderIdInUse {
        /// The rejected `seq`.
        seq: u64,
        /// The order id.
        order_id: OrderId,
        /// The intent that already holds it.
        intent_id: IntentId,
    },

    /// An intent or order in a mode the ledger does not accept. Only paper is
    /// accepted until P8 amends D-038.
    #[error("seq {seq}: {what} is {mode:?}; only paper is accepted")]
    ModeNotAllowed {
        /// The rejected `seq`.
        seq: u64,
        /// Which record, for example `intent.mode`.
        what: &'static str,
        /// The rejected mode.
        mode: OperationalMode,
    },

    /// An order that differs from its intent in book, symbol, side, qty or
    /// one of its execution terms.
    #[error("seq {seq}: order {order_id} differs from intent {intent_id} in {field}")]
    OrderIntentMismatch {
        /// The rejected `seq`.
        seq: u64,
        /// The order.
        order_id: OrderId,
        /// The intent.
        intent_id: IntentId,
        /// The field that differs.
        field: &'static str,
    },

    /// An order id that already exists in this epoch.
    #[error("seq {seq}: order {order_id} already exists")]
    DuplicateOrder {
        /// The rejected `seq`.
        seq: u64,
        /// The order.
        order_id: OrderId,
    },

    /// An order that does not exist in this epoch.
    #[error("seq {seq}: order {order_id} does not exist")]
    UnknownOrder {
        /// The rejected `seq`.
        seq: u64,
        /// The order.
        order_id: OrderId,
    },

    /// An order event the order's phase does not allow, including any event
    /// on a terminal order.
    #[error("seq {seq}: order {order_id} is {from:?}, so {kind} is not allowed")]
    InvalidOrderTransition {
        /// The rejected `seq`.
        seq: u64,
        /// The order.
        order_id: OrderId,
        /// The order's phase.
        from: OrderPhase,
        /// The event kind.
        kind: &'static str,
    },

    /// A fill for an order that is not `Accepted` or `PartiallyFilled`
    /// (invariant 2).
    #[error("seq {seq}: fill {fill_id} arrived while order {order_id} is {phase:?}")]
    FillNotAccepted {
        /// The rejected `seq`.
        seq: u64,
        /// The fill.
        fill_id: FillId,
        /// The order.
        order_id: OrderId,
        /// The order's phase.
        phase: OrderPhase,
    },

    /// A fill id that already exists in this epoch.
    #[error("seq {seq}: fill {fill_id} already exists")]
    DuplicateFill {
        /// The rejected `seq`.
        seq: u64,
        /// The fill.
        fill_id: FillId,
    },

    /// A fill that does not exist in this epoch.
    #[error("seq {seq}: fill {fill_id} does not exist")]
    UnknownFill {
        /// The rejected `seq`.
        seq: u64,
        /// The fill.
        fill_id: FillId,
    },

    /// An event names a different book from the record it refers to.
    #[error("seq {seq}: {what} is book {found}, expected {expected}")]
    BookMismatch {
        /// The rejected `seq`.
        seq: u64,
        /// Which reference, for example `fill book`.
        what: &'static str,
        /// The referenced record's book.
        expected: BookId,
        /// The event's book.
        found: BookId,
    },

    /// A fill that differs from its order in symbol, side or intent.
    #[error("seq {seq}: fill {fill_id} differs from order {order_id} in {field}")]
    FillOrderMismatch {
        /// The rejected `seq`.
        seq: u64,
        /// The fill.
        fill_id: FillId,
        /// The order.
        order_id: OrderId,
        /// The field that differs.
        field: &'static str,
    },

    /// Cumulative fills would exceed the order quantity (invariant 2).
    #[error(
        "seq {seq}: a fill of {fill_qty} would take order {order_id} \
         from {filled_qty} to more than its {order_qty}"
    )]
    Overfill {
        /// The rejected `seq`.
        seq: u64,
        /// The order.
        order_id: OrderId,
        /// The order quantity.
        order_qty: Decimal,
        /// Quantity filled before this fill.
        filled_qty: Decimal,
        /// This fill's quantity.
        fill_qty: Decimal,
    },

    /// A fee that differs from its fill in order or book.
    #[error("seq {seq}: the fee differs from fill {fill_id} in {field}")]
    FeeFillMismatch {
        /// The rejected `seq`.
        seq: u64,
        /// The fill.
        fill_id: FillId,
        /// The field that differs, `order_id` or `book`.
        field: &'static str,
    },

    /// Cumulative fees for a fill would exceed the fill's `fee_usd`.
    #[error(
        "seq {seq}: a fee of {amount} on fill {fill_id} would exceed its fee of \
         {fee_usd} ({charged} already charged)"
    )]
    FeeExceedsFill {
        /// The rejected `seq`.
        seq: u64,
        /// The fill.
        fill_id: FillId,
        /// The fill's `fee_usd`.
        fee_usd: Decimal,
        /// Fees already charged for the fill.
        charged: Decimal,
        /// This fee.
        amount: Decimal,
    },

    /// A mark observed before the stored mark for the same symbol.
    #[error(
        "seq {seq}: the {symbol} mark at {observed_at} is older than the stored one at {stored}"
    )]
    StaleMark {
        /// The rejected `seq`.
        seq: u64,
        /// The symbol.
        symbol: String,
        /// When the stored mark was observed.
        stored: Timestamp,
        /// When this mark was observed.
        observed_at: Timestamp,
    },

    /// A mark observed more than [`MARK_MAX_FUTURE_MS`](super::MARK_MAX_FUTURE_MS)
    /// after the entry that records it.
    #[error(
        "seq {seq}: the {symbol} mark at {observed_at} is from the future of the entry at {entry_at}"
    )]
    MarkFromFuture {
        /// The rejected `seq`.
        seq: u64,
        /// The symbol.
        symbol: String,
        /// When the mark claims to have been observed.
        observed_at: Timestamp,
        /// When the entry was recorded.
        entry_at: Timestamp,
    },

    /// A non-flat position has no mark, so there is no valuation.
    #[error("seq {seq}: {symbol} has an open position but no mark")]
    MissingMark {
        /// The rejected or queried `seq`.
        seq: u64,
        /// The symbol.
        symbol: String,
    },

    /// A `DAY_ROLLED` that is not strictly after the epoch's last one.
    #[error("seq {seq}: trading day {found} does not follow {last}")]
    DayNotAdvancing {
        /// The rejected `seq`.
        seq: u64,
        /// The last trading day rolled in this epoch.
        last: Date,
        /// The rejected trading day.
        found: Date,
    },

    /// A `DAY_ROLLED` for a day that no time zone has reached yet: later than
    /// the UTC date of the entry plus one day.
    #[error("seq {seq}: trading day {trading_day} is later than {latest}")]
    DayFromFuture {
        /// The rejected `seq`.
        seq: u64,
        /// The rejected trading day.
        trading_day: Date,
        /// The latest trading day the entry's time allows.
        latest: Date,
    },

    /// A `DAY_ROLLED` in a time zone other than the account's.
    #[error(
        "seq {seq}: the day was rolled in {found:?}, but the account time zone is {expected:?}"
    )]
    TimezoneMismatch {
        /// The rejected `seq`.
        seq: u64,
        /// The account time zone from `ACCOUNT_OPENED`.
        expected: String,
        /// The event's time zone.
        found: String,
    },

    /// A `DAY_ROLLED` whose start-of-day equity is not the account equity.
    #[error("seq {seq}: start-of-day equity {found} is not the account equity {equity}")]
    DayStartEquityMismatch {
        /// The rejected `seq`.
        seq: u64,
        /// The account equity.
        equity: Decimal,
        /// The event's start-of-day equity.
        found: Decimal,
    },

    /// A reset while orders are still open.
    #[error("seq {seq}: account {account} has {open} open orders, for example {order_id}")]
    OpenOrdersAtReset {
        /// The rejected `seq`.
        seq: u64,
        /// The account.
        account: AccountId,
        /// The first open order.
        order_id: OrderId,
        /// How many orders are open.
        open: usize,
    },

    /// The epoch has no `DAY_ROLLED` yet, so daily figures are undefined.
    #[error("seq {seq}: account {account} has not rolled a trading day in this epoch")]
    NoTradingDay {
        /// The queried `seq`.
        seq: u64,
        /// The account.
        account: AccountId,
    },

    /// A per-book query has no day-start baseline for the current trading day.
    #[error("seq {seq}: account {account} book {book} has no day-start baseline for {trading_day}")]
    MissingDayBaseline {
        /// The queried `seq`.
        seq: u64,
        /// The account.
        account: AccountId,
        /// The book that has no baseline.
        book: BookId,
        /// The current trading day.
        trading_day: Date,
    },

    /// A ratio whose denominator is zero or negative.
    #[error("seq {seq}: {what} is undefined for a denominator of {denominator}")]
    UndefinedRatio {
        /// The queried `seq`.
        seq: u64,
        /// Which ratio, for example `leverage`.
        what: &'static str,
        /// The denominator.
        denominator: Decimal,
    },

    /// Exact arithmetic would need more than 28 significant digits, so the
    /// result would be rounded. The ledger refuses rather than round.
    #[error("seq {seq}: {what} needs more precision than an exact decimal holds")]
    PrecisionLoss {
        /// The rejected or queried `seq`.
        seq: u64,
        /// Which value.
        what: &'static str,
    },

    /// Arithmetic left the decimal range, or a value no longer fits its type.
    #[error("seq {seq}: {what} overflowed")]
    Overflow {
        /// The rejected or queried `seq`.
        seq: u64,
        /// Which value.
        what: &'static str,
    },

    /// An event, side or book variant this build does not know.
    #[error("seq {seq}: {what} is not supported by this build")]
    Unsupported {
        /// The rejected `seq`.
        seq: u64,
        /// What is unsupported.
        what: &'static str,
    },

    /// A `RISK_POLICY_SET` carries a limit the evaluator cannot enforce (B-58 (a)).
    #[error("seq {seq}: the risk policy is not valid: {reason}")]
    InvalidPolicy {
        /// The rejected `seq`.
        seq: u64,
        /// What `RiskPolicy::validate` reports.
        reason: String,
    },
}

impl ProjectionError {
    /// The `seq` of the rejected event, or the last applied `seq` for a query.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        match self {
            Self::OutOfOrder { seq, .. }
            | Self::Store { seq, .. }
            | Self::InvalidSpec { seq, .. }
            | Self::ActorNotAllowed { seq, .. }
            | Self::UnknownAccount { seq, .. }
            | Self::AccountAlreadyOpen { seq, .. }
            | Self::WrongEpoch { seq, .. }
            | Self::CurrencyMismatch { seq, .. }
            | Self::UnknownInstrument { seq, .. }
            | Self::NotMargined { seq, .. }
            | Self::BotIdMismatch { seq, .. }
            | Self::NonPositiveQty { seq, .. }
            | Self::NonPositivePrice { seq, .. }
            | Self::NonPositiveAmount { seq, .. }
            | Self::NegativeAmount { seq, .. }
            | Self::DuplicateIntent { seq, .. }
            | Self::UnknownIntent { seq, .. }
            | Self::InvalidIntentTransition { seq, .. }
            | Self::InvalidIntentTtl { seq, .. }
            | Self::IntentTtlElapsed { seq, .. }
            | Self::IntentNotExpired { seq, .. }
            | Self::IntentNotConfirmed { seq, .. }
            | Self::OrderIdInUse { seq, .. }
            | Self::ModeNotAllowed { seq, .. }
            | Self::OrderIntentMismatch { seq, .. }
            | Self::DuplicateOrder { seq, .. }
            | Self::UnknownOrder { seq, .. }
            | Self::InvalidOrderTransition { seq, .. }
            | Self::FillNotAccepted { seq, .. }
            | Self::DuplicateFill { seq, .. }
            | Self::UnknownFill { seq, .. }
            | Self::BookMismatch { seq, .. }
            | Self::FillOrderMismatch { seq, .. }
            | Self::Overfill { seq, .. }
            | Self::FeeFillMismatch { seq, .. }
            | Self::FeeExceedsFill { seq, .. }
            | Self::StaleMark { seq, .. }
            | Self::MarkFromFuture { seq, .. }
            | Self::InvalidPolicy { seq, .. }
            | Self::MissingMark { seq, .. }
            | Self::DayNotAdvancing { seq, .. }
            | Self::DayFromFuture { seq, .. }
            | Self::TimezoneMismatch { seq, .. }
            | Self::DayStartEquityMismatch { seq, .. }
            | Self::OpenOrdersAtReset { seq, .. }
            | Self::NoTradingDay { seq, .. }
            | Self::MissingDayBaseline { seq, .. }
            | Self::UndefinedRatio { seq, .. }
            | Self::PrecisionLoss { seq, .. }
            | Self::Overflow { seq, .. }
            | Self::Unsupported { seq, .. } => *seq,
        }
    }
}
