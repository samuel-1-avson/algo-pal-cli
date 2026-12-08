//! Typed rejections of the order and intent state machines.
//!
//! Every variant carries the context needed to explain the refusal: the phase
//! it came from, which input was refused, the quantities involved, or the ids
//! that collided. The state machines never mutate the state they are given, so
//! a rejection leaves the caller's copy untouched.

use ap_core::{IntentId, OrderId};
use ap_store::projection::{IntentPhase, OrderPhase};
use jiff::Timestamp;
use rust_decimal::Decimal;

use crate::intent::IntentInputKind;
use crate::state::OrderInputKind;

/// Why an order or intent transition was refused.
///
/// `ap-oms` returns this instead of mutating anything; the caller decides
/// whether to surface it, retry, or emit a compensating event.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TransitionError {
    /// A quantity that must be positive is zero or negative.
    #[error("{what} must be positive, got {qty}")]
    NonPositiveQty {
        /// Which quantity, for example `order qty` or `fill qty`.
        what: &'static str,
        /// The rejected value.
        qty: Decimal,
    },

    /// Checked quantity arithmetic left the decimal range.
    #[error("{what} overflowed the decimal range")]
    QtyOverflow {
        /// Which quantity, for example `order filled qty`.
        what: &'static str,
    },

    /// A fill would take the order above its quantity.
    #[error("a fill of {fill_qty} would take the order from {filled_qty} past its {order_qty}")]
    Overfill {
        /// The order quantity.
        order_qty: Decimal,
        /// Quantity filled before this fill.
        filled_qty: Decimal,
        /// This fill's quantity.
        fill_qty: Decimal,
    },

    /// The order's phase does not allow the input.
    #[error("order is {from:?}, so {input} is not allowed")]
    InvalidOrderTransition {
        /// The order's phase.
        from: OrderPhase,
        /// The refused input.
        input: OrderInputKind,
    },

    /// `created_at + INTENT_TTL_MS` is outside the timestamp range.
    #[error("an intent created at {created_at} has no representable expiry 120 s later")]
    ExpiryOverflow {
        /// The intent's creation time.
        created_at: Timestamp,
    },

    /// An approval request, approval or confirmation at or after the expiry
    /// (D-039, exclusive).
    #[error("the intent expired at {expires_at}, so it cannot change at {now}")]
    TtlElapsed {
        /// When the intent's TTL elapsed.
        expires_at: Timestamp,
        /// The instant the caller asked to act at.
        now: Timestamp,
    },

    /// An expiry before the TTL elapsed (D-039, exclusive).
    #[error("the intent expires at {expires_at}, so it cannot expire at {now}")]
    NotYetExpired {
        /// When the intent's TTL elapses.
        expires_at: Timestamp,
        /// The instant the caller asked to expire at.
        now: Timestamp,
    },

    /// The intent's phase does not allow the input.
    #[error("intent is {from:?}, so {input} is not allowed")]
    InvalidIntentTransition {
        /// The intent's phase.
        from: IntentPhase,
        /// The refused input.
        input: IntentInputKind,
    },

    /// A confirmation for a different order id than the one already recorded.
    #[error("the intent is already confirmed for order {confirmed:?}, not {requested}")]
    ConfirmedForOtherOrder {
        /// The order id the intent was confirmed for.
        confirmed: Option<OrderId>,
        /// The order id this confirmation asked for.
        requested: OrderId,
    },

    /// A client order id that is empty or whitespace only.
    #[error("a client order id must not be blank")]
    EmptyClientOrderId,

    /// A client order id already registered with a different intent.
    #[error("client order id {client_order_id:?} is already registered by intent {existing}")]
    ClientOrderIdConflict {
        /// The client order id that was reused.
        client_order_id: String,
        /// The intent that registered it first.
        existing: IntentId,
    },
}
