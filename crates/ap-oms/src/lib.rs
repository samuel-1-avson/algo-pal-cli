//! Order and intent state machines, and the execution venue boundary, for
//! Algo Pal (D-039, D-041).
//!
//! There is one door to an order: intent → (approval if required) → confirm →
//! submit → venue. This crate owns the two pure machines in front of that door,
//! the venue side of it, and the [`OmsService`] that is the single writer of
//! the trading ledger (D-049):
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
//! - [`ExecutionVenue`]: the synchronous venue trait and its vocabulary
//!   ([`SubmitRequest`], [`Ack`], [`VenueEvent`], [`FillDraft`], [`VenueError`]),
//!   and [`PaperVenue`]: the v2 paper matcher over a level-2 book and a trade
//!   tape, with queue-position approximation, partial fills, exact maker/taker
//!   fees and deterministic latency. Stops (`STOP`, `STOP_LIMIT` and trailing
//!   stops) react to the **trade path** — never to a poll or a book update
//!   (audit H1, D-042 (1)) — and `IOC`, `FOK`, `POST_ONLY` and `GTD` are
//!   enforced at acceptance (D-042 (2)).
//! - [`mod@funding`] and [`mod@borrow`]: pure, exact models for one perpetual funding
//!   interval and one short-borrow interval. They take a signed position and a
//!   mark and return a signed [`Money`](ap_core::Money) draft; T13 owns the
//!   clock and the ledger's positions and applies them on interval boundaries
//!   (D-042 (3)).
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
//! # The venue is not the ledger
//!
//! The venue executes; the ledger records (D-041 (2), `AGENTS.md` rule 6). A
//! [`PaperVenue`] owns open orders, acknowledgements, cancels and fills, and
//! never a position or a balance. It emits [`FillDraft`]s rather than ledger
//! [`Fill`](ap_core::types::Fill)s, because the ledger owns
//! [`FillId`](ap_core::FillId)s: T13 takes each draft, assigns identifiers, and
//! appends the `FILLED` and `FEE_CHARGED` events that the projection folds.
//! Funding and borrow are pure functions for the same reason: positions stay in
//! the ledger, so the venue cannot accrue them.
//!
//! [`OmsService`] is the one writer. It owns the writing
//! [`EventStore`](ap_store::EventStore), the live
//! [`Projection`](ap_store::Projection), the [`PaperVenue`], the instrument
//! registry, the effective policy and the client-order-id index. Every mutation
//! goes through one private append: the entry is dry-run against a clone of the
//! projection first, and only an event the ledger accepts is written (D-049
//! (1)). Preview → confirm is the only trade path, the trading day rolls lazily
//! before any risk read, and a reduce-only order that strictly reduces exposure
//! still passes when the portfolio's ratios are undefined (D-049 (3)-(4)).
//!
//! # Determinism
//!
//! The machines are pure: they take a state and one input, never read the
//! clock, and return a new state or a typed [`TransitionError`]. Callers pass
//! `now` explicitly from their [`Clock`](ap_core::Clock), and money and
//! quantities stay exact [`Qty`](ap_core::Qty) values. The paper venue is
//! event-driven and equally deterministic: it takes every timestamp from its
//! caller, keeps all state in [`BTreeMap`](std::collections::BTreeMap)s, and
//! emits the same events for the same call sequence.

pub mod algo;
pub mod borrow;
pub mod error;
pub mod funding;
pub mod intent;
pub mod paper;
pub mod service;
pub mod state;
pub mod venue;

pub use algo::{
    AlgoAction, AlgoError, BracketPlan, CancelReason, ExitLeg, ExitSpec, LegKind, OcoGroup, Slice,
    TwapPlan,
};
pub use borrow::{BorrowDraft, BorrowModel, borrow};
pub use error::TransitionError;
pub use funding::{FundingDraft, FundingModel, funding};
pub use intent::{
    ClientOrderIds, IntentFingerprint, IntentInput, IntentInputKind, IntentLifecycle,
    IntentOutcome, Registration, intent_transition,
};
pub use paper::{
    ASSUMED_DEPTH, ASSUMED_SLIPPAGE_BPS, BookStore, FEE_SCALE, FeeSchedule, LatencyModel,
    PaperVenue, SETTLEMENT_CURRENCY, assumed_book,
};
pub use service::{
    ConfirmOutcome, DEFAULT_STARTING_CASH_USD, OmsConfig, OmsService, PreviewRequest, Rehydrated,
    SkippedOrder,
    error::OmsError,
    quote::{BlackoutError, BlackoutSource, NoBlackout, NoCalendar, QuoteError, QuoteSource},
};
pub use state::{OrderInput, OrderInputKind, OrderLifecycle, order_status, order_transition};
pub use venue::{
    Ack, ExecutionVenue, ExpiryReason, FeeDraft, FillDraft, L2Book, Level, Liquidity, OpenOrder,
    REASON_FOK_UNFILLABLE, REASON_NO_BOOK, REASON_WOULD_TAKE_LIQUIDITY, SubmitRequest, TradePrint,
    TrailingStop, VenueError, VenueEvent,
};
