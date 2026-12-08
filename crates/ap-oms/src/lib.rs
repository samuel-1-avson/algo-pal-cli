//! Order and intent state machines for Algo Pal (D-039).
//!
//! There is one door to an order: intent → (approval if required) → confirm →
//! submit → venue. This crate owns the two pure machines in front of that door:
//!
//! - [`OrderLifecycle`] / [`order_transition`]: submitted, accepted, partially
//!   filled, then a terminal phase. Cancel requests are a sticky flag, so a
//!   venue-initiated cancel needs no prior request.
//! - [`IntentLifecycle`] / [`intent_transition`]: pending, optional approval,
//!   confirmed, rejected or expired. The confirmation TTL is 120 s
//!   ([`ap_core::ledger::INTENT_TTL_MS`]) and exclusive at the expiry instant.
//!   Re-confirming a confirmed intent with the same order id is an idempotent
//!   no-op; a different order id is an error.
//! - [`ClientOrderIds`]: the per-epoch `client_order_id` index, so retrying a
//!   preview with an identical [`IntentFingerprint`] returns the original
//!   intent while any changed field is a conflict.
//!
//! # One vocabulary, one set of rules
//!
//! The phases are the ledger's own: [`ap_store::projection::OrderPhase`] and
//! [`ap_store::projection::IntentPhase`]. Each transition is one explicit
//! `match` table whose arms list every allowed pair and whose final arm
//! refuses the rest. The tables are the same rules the projection enforces in
//! `ap-store`, and `tests/state_machine.rs` drives a real
//! [`Projection`](ap_store::projection::Projection) through every cell of both
//! matrices, at the TTL boundaries, asserting that the ledger accepts exactly
//! when this crate returns a change and that the resulting phase, flags and
//! quantities agree. A fix on one side that is not mirrored on the other fails
//! that test, so the OMS can never emit an event the ledger would reject (or
//! the ledger accept one the OMS considers impossible).
//!
//! # Determinism
//!
//! The machines are pure: they take a state and one input, never read the
//! clock, and return a new state or a typed [`TransitionError`]. Callers pass
//! `now` explicitly from their [`Clock`](ap_core::Clock), and money and
//! quantities stay exact [`Qty`](ap_core::Qty) values.

pub mod error;
pub mod intent;
pub mod state;

pub use error::TransitionError;
pub use intent::{
    ClientOrderIds, IntentFingerprint, IntentInput, IntentInputKind, IntentLifecycle,
    IntentOutcome, Registration, intent_transition,
};
pub use state::{OrderInput, OrderInputKind, OrderLifecycle, order_status, order_transition};
