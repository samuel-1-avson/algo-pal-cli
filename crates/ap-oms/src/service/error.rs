//! Every way the OMS service can refuse an operation.
//!
//! The variants separate the four failure domains of the single writer
//! (D-049 (1)):
//!
//! - **storage**: [`OmsError::Store`] and [`OmsError::Ledger`], where a dry run
//!   of the projection refused an event and nothing was written;
//! - **market data**: [`OmsError::Quote`], [`OmsError::NoQuote`] and
//!   [`OmsError::Blackout`];
//! - **authority**: [`OmsError::ActorNotAllowed`], [`OmsError::KillSwitch`] and
//!   [`OmsError::BookMismatch`];
//! - **order shape and lifecycle**: [`OmsError::InvalidOrder`],
//!   [`OmsError::Transition`], [`OmsError::Expired`], [`OmsError::UnknownIntent`],
//!   [`OmsError::UnknownOrder`] and [`OmsError::OrderNotOpen`].
//!
//! No variant carries a secret, and none of them mutates state.

use ap_core::enums::Actor;
use ap_core::ledger::{BookId, KillSwitchLevel};
use ap_core::{IntentId, OrderId};
use ap_store::error::StoreError;
use ap_store::projection::{OrderPhase, ProjectionError, SpecError};
use jiff::Timestamp;

use std::fmt;

use crate::error::TransitionError;
use crate::service::quote::{BlackoutError, QuoteError};

/// One step of a flatten or a disconnect that did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedStep {
    /// The book the step was for.
    pub book: BookId,
    /// The order or the symbol the step was for.
    pub target: String,
    /// Why it failed.
    pub reason: String,
}

impl fmt::Display for FailedStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.book, self.target, self.reason)
    }
}

/// One disagreement between the venue and the ledger at startup (T-03).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drift {
    /// The order whose state disagrees.
    pub order_id: OrderId,
    /// What the two sides say differently.
    pub detail: String,
}

impl fmt::Display for Drift {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "order {}: {}", self.order_id, self.detail)
    }
}

/// The text of [`OmsError::Unreconciled`].
fn describe_drift(drift: &[Drift]) -> String {
    let details: Vec<String> = drift.iter().map(ToString::to_string).collect();
    format!("{} drifted order(s): {}", drift.len(), details.join("; "))
}

/// The text of [`OmsError::Incomplete`].
fn describe_incomplete(submitted: &[OrderId], failures: &[FailedStep]) -> String {
    let failed: Vec<String> = failures.iter().map(ToString::to_string).collect();
    let orders: Vec<String> = submitted.iter().map(ToString::to_string).collect();
    let closing = if orders.is_empty() {
        "no closing order was submitted".to_owned()
    } else {
        format!("closing orders submitted: {}", orders.join(", "))
    };
    format!(
        "INCOMPLETE, {} step(s) failed: {}; {closing}. Everything else was done; run it again to retry the rest",
        failures.len(),
        failed.join("; ")
    )
}

/// Why an OMS service operation failed.
///
/// A returned error always means the service wrote nothing for that event: the
/// writer dry-runs the projection before appending (D-049 (1)), and venue
/// operations are validated before an `ORDER_SUBMITTED` entry is built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OmsError {
    /// The event store failed to read, append or snapshot.
    #[error("event store: {source}")]
    Store {
        /// The underlying store error.
        #[from]
        source: StoreError,
    },

    /// The projection would reject the event. Nothing was written.
    #[error("the ledger would reject the event: {source}")]
    Ledger {
        /// The rejection from the dry run.
        #[from]
        source: ProjectionError,
    },

    /// An instrument spec is invalid.
    #[error("invalid instrument spec: {source}")]
    Spec {
        /// The rejected spec.
        #[from]
        source: SpecError,
    },

    /// The quote feed failed.
    #[error("no quote for {symbol}: {source}")]
    Quote {
        /// The instrument whose quote was requested.
        symbol: String,
        /// The feed's failure.
        source: QuoteError,
    },

    /// The symbol has no quote, or its price is not strictly positive.
    #[error("{symbol} has no quote with a positive price")]
    NoQuote {
        /// The instrument whose quote is unusable.
        symbol: String,
    },

    /// The economic-calendar source failed.
    #[error("blackout calendar: {source}")]
    Blackout {
        /// The calendar's failure.
        source: BlackoutError,
    },

    /// A policy would switch the blackout window on while no calendar can say
    /// when the events are. The policy in force stays as it was (F03).
    #[error("the blackout window was not switched on and the policy is unchanged: {source}")]
    BlackoutNotEnabled {
        /// The calendar's failure.
        source: BlackoutError,
    },

    /// The actor may not act on this book or on an account-level event.
    #[error("{actor} may not {operation} {book}: {reason}")]
    ActorNotAllowed {
        /// The refused actor.
        actor: Actor,
        /// The book named by the operation.
        book: BookId,
        /// The refused operation, for example `preview`.
        operation: &'static str,
        /// Which rule refused it.
        reason: &'static str,
    },

    /// The event's own book disagrees with the book the caller named.
    #[error("the event belongs to {event_book}, not the {book} the caller named")]
    BookMismatch {
        /// The book the caller named.
        book: BookId,
        /// The book the event names.
        event_book: BookId,
    },

    /// The effective kill switch refuses the order.
    #[error("kill switch {level:?} refuses this order: {detail}")]
    KillSwitch {
        /// The effective level.
        level: KillSwitchLevel,
        /// Why this order is refused.
        detail: String,
    },

    /// The order shape is not one the venue or the ledger could execute.
    #[error("invalid order: {reason}")]
    InvalidOrder {
        /// Which rule the request broke.
        reason: String,
    },

    /// A risk policy would disable or break a limit the evaluator needs.
    #[error("invalid risk policy: {reason}")]
    InvalidPolicy {
        /// The offending [`ap_core::types::RiskPolicy`] field.
        field: &'static str,
        /// Why the value is refused.
        reason: &'static str,
    },

    /// A cash movement or reset amount is not one the ledger accepts.
    #[error("invalid amount: {reason}")]
    InvalidAmount {
        /// Why the amount is refused.
        reason: String,
    },

    /// An order or intent transition was refused.
    #[error("state machine: {source}")]
    Transition {
        /// The refused transition.
        #[from]
        source: TransitionError,
    },

    /// The intent's confirmation TTL elapsed.
    #[error("intent {intent} expired at {expires_at}")]
    Expired {
        /// The expired intent.
        intent: IntentId,
        /// The expiry instant.
        expires_at: Timestamp,
    },

    /// No instrument with that symbol is in the registry.
    #[error("unknown instrument {symbol}")]
    UnknownInstrument {
        /// The symbol the caller named.
        symbol: String,
    },

    /// No intent with that identifier is in the current epoch.
    #[error("unknown intent {intent}")]
    UnknownIntent {
        /// The intent the caller named.
        intent: IntentId,
    },

    /// No order with that identifier is in the current epoch.
    #[error("unknown order {order}")]
    UnknownOrder {
        /// The order the caller named.
        order: OrderId,
    },

    /// The order is already terminal, so it cannot be canceled.
    #[error("order {order} is {phase:?} and can no longer be canceled")]
    OrderNotOpen {
        /// The terminal order.
        order: OrderId,
        /// Its phase.
        phase: OrderPhase,
    },

    /// A flatten order was blocked by the fresh risk re-check.
    #[error("a flatten order on {book} was rejected: {reason}")]
    FlattenRejected {
        /// The book being flattened.
        book: BookId,
        /// Every failed rule, joined for display.
        reason: String,
    },

    /// A flatten or a disconnect did everything it could, and part of it
    /// failed (AP-001). The steps that succeeded stand.
    #[error("{}", describe_incomplete(.submitted, .failures))]
    Incomplete {
        /// The closing orders that were submitted.
        submitted: Vec<OrderId>,
        /// What could not be done.
        failures: Vec<FailedStep>,
    },

    /// The account named by the configuration has no `ACCOUNT_OPENED` entry.
    #[error("account {account} is not open in this log")]
    AccountNotOpen {
        /// The configured account.
        account: ap_core::AccountId,
    },

    /// A position has no mark, so no valuation or flatten price exists.
    #[error("{symbol} has an open position but no mark")]
    MissingMark {
        /// The instrument without a mark.
        symbol: String,
    },

    /// A trailing-stop intent cannot be resumed because its distance was not
    /// recorded in the ledger.
    #[error("intent {intent} is a trailing stop, whose distance is not recoverable from the log")]
    MissingTrailing {
        /// The intent whose distance is unknown.
        intent: IntentId,
    },

    /// A `GTD` intent cannot be resumed because its expiry was not recorded in
    /// the ledger.
    #[error("intent {intent} is a GTD order, whose expiry is not recoverable from the log")]
    MissingExpiry {
        /// The intent whose expiry is unknown.
        intent: IntentId,
    },

    /// The venue and the ledger disagree at startup, so the service refuses to
    /// open (T-03).
    #[error("venue and ledger are unreconciled: {}", describe_drift(.drift))]
    Unreconciled {
        /// Every mismatch found.
        drift: Vec<Drift>,
    },

    /// The venue refused an operation.
    #[error("venue: {source}")]
    Venue {
        /// The venue's failure.
        #[from]
        source: crate::venue::VenueError,
    },

    /// Checked arithmetic left its exact range.
    #[error("{what} left the exact arithmetic range")]
    Overflow {
        /// Which computation overflowed.
        what: &'static str,
    },

    /// The ledger refuses something the venue did. The event is not recorded and
    /// not retried, because it would be refused every time; the events after it
    /// are recorded as usual.
    #[error("the venue reported an event for order {order} that the ledger refuses: {source}")]
    VenueEventRefused {
        /// The order the event was about.
        order: OrderId,
        /// Why the ledger refused it.
        source: Box<OmsError>,
    },

    /// The ledger refused a confirm and the venue would not take the order
    /// back, so a live venue order has no ledger record (B-58 (f)). An operator
    /// has to cancel it at the venue.
    #[error(
        "the ledger refused the confirm ({source}) and the venue would not cancel order {order_id:?} ({cancel})"
    )]
    RollbackFailed {
        /// The order the venue still holds live.
        order_id: OrderId,
        /// Why the ledger refused the batch.
        source: Box<OmsError>,
        /// Why the venue refused the cancel.
        cancel: crate::venue::VenueError,
    },
}

impl OmsError {
    /// Builds an [`OmsError::ActorNotAllowed`] for `operation`.
    pub(crate) const fn actor_not_allowed(
        actor: Actor,
        book: BookId,
        operation: &'static str,
        reason: &'static str,
    ) -> Self {
        Self::ActorNotAllowed {
            actor,
            book,
            operation,
            reason,
        }
    }
}
