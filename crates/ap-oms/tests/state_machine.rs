//! Exhaustive tests of the `ap-oms` order and intent state machines (P5-T09).
//!
//! The file is organised as the brief's tests A–F:
//!
//! - A: every `OrderPhase` (7) × `cancel_requested` (2) × input (9) cell
//!   against a literal expected table;
//! - B: every `IntentPhase` (6) × input (6) × time (3) cell against a literal
//!   expected table;
//! - C: the TTL constructor and its exclusive boundaries;
//! - D: `ClientOrderIds` idempotency, conflicts and `clear`;
//! - E: the ledger-agreement test — a real `ap_store::projection::Projection`
//!   is driven through every A and B cell and must accept exactly when the OMS
//!   returns a change;
//! - F: a fixed-seed proptest of random input sequences against both machines.
//!
//! The expected tables are written out here, never computed from
//! `order_transition` or `intent_transition`, so a bug in either machine shows
//! up as a table mismatch.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::match_same_arms
)]

use ap_core::enums::{
    Actor, IntentStatus, OperationalMode, OrderSide, OrderStatus, OrderType, ProviderId,
    TimeInForce,
};
use ap_core::ledger::{BookId, Epoch, INTENT_TTL_MS, LedgerEntry, LedgerEvent};
use ap_core::money::{Currency, Money, Price, Qty};
use ap_core::types::{Fill, Order, OrderIntent, RiskEvaluation};
use ap_core::{AccountId, BotId, FillId, IntentId, OrderId};
use ap_oms::{
    ClientOrderIds, IntentFingerprint, IntentInput, IntentLifecycle, IntentOutcome, OrderInput,
    OrderLifecycle, Registration, TransitionError, intent_transition, order_status,
    order_transition,
};
use ap_store::projection::{
    InstrumentSpec, IntentPhase, OrderPhase, Projection, ProjectionError, ValuationKind,
};
use jiff::{SignedDuration, Timestamp};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use rust_decimal::Decimal;

/// `2026-01-01T00:00:00Z` in Unix milliseconds.
const OPEN_MS: i64 = 1_767_225_600_000;
/// The only instrument the ledger fixtures need.
const SYMBOL: &str = "BTC/USD";
/// A second bot for fingerprint conflicts.
const BOT: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
/// An order id that the confirmed-intent fixtures hold.
fn order_a() -> OrderId {
    OrderId::from_parts(2, 100).unwrap()
}
/// Another order id, for the conflicting re-confirmation.
fn order_b() -> OrderId {
    OrderId::from_parts(2, 101).unwrap()
}

fn ts(offset_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(OPEN_MS + offset_ms).unwrap()
}

fn qty(units: u64) -> Qty {
    Qty::new(Decimal::from(units)).unwrap()
}

fn price(amount: &str) -> Price {
    amount.parse().unwrap()
}

fn account() -> AccountId {
    AccountId::from_parts(9, 9).unwrap()
}

fn intent_id(n: u128) -> IntentId {
    IntentId::from_parts(1, n).unwrap()
}

fn order_id(n: u128) -> OrderId {
    OrderId::from_parts(2, n).unwrap()
}

fn fill_id(n: u128) -> FillId {
    FillId::from_parts(3, n).unwrap()
}

// --- A: the order matrix -------------------------------------------------------

/// Every known `OrderPhase`. `OrderPhase` is `#[non_exhaustive]`, so a future
/// phase is not in this list; the wildcard arms of both the machine and the
/// table refuse it.
const ORDER_PHASES: [OrderPhase; 7] = [
    OrderPhase::Submitted,
    OrderPhase::Accepted,
    OrderPhase::PartiallyFilled,
    OrderPhase::Filled,
    OrderPhase::Canceled,
    OrderPhase::Rejected,
    OrderPhase::Expired,
];

/// The nine inputs of the matrix: the five named inputs and the four fill
/// shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OrderCell {
    Accept,
    Reject,
    RequestCancel,
    Cancel,
    Expire,
    FillZero,
    FillPartial,
    FillExactRemaining,
    FillOver,
}

const ORDER_CELLS: [OrderCell; 9] = [
    OrderCell::Accept,
    OrderCell::Reject,
    OrderCell::RequestCancel,
    OrderCell::Cancel,
    OrderCell::Expire,
    OrderCell::FillZero,
    OrderCell::FillPartial,
    OrderCell::FillExactRemaining,
    OrderCell::FillOver,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OrderErrorKind {
    InvalidTransition,
    NonPositiveQty,
    Overfill,
}

/// The literal expected outcome of one order cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedOrder {
    Accepted {
        phase: OrderPhase,
        cancel: bool,
        filled: u64,
    },
    Refused(OrderErrorKind),
}

/// The order state of a cell: quantity 10 and the filled quantity the phase
/// implies.
fn order_state(phase: OrderPhase, cancel: bool) -> OrderLifecycle {
    let filled_qty = match phase {
        OrderPhase::PartiallyFilled => qty(4),
        OrderPhase::Filled => qty(10),
        _ => Qty::ZERO,
    };
    OrderLifecycle {
        phase,
        cancel_requested: cancel,
        qty: qty(10),
        filled_qty,
    }
}

/// The concrete input of a cell, computed from the state so that
/// "exact remaining" and "over" are relative to the filled quantity.
fn order_input(cell: OrderCell, state: &OrderLifecycle) -> OrderInput {
    let remaining = state.qty.checked_sub(state.filled_qty).unwrap();
    match cell {
        OrderCell::Accept => OrderInput::Accept,
        OrderCell::Reject => OrderInput::Reject,
        OrderCell::RequestCancel => OrderInput::RequestCancel,
        OrderCell::Cancel => OrderInput::Cancel,
        OrderCell::Expire => OrderInput::Expire,
        OrderCell::FillZero => OrderInput::Fill(Qty::ZERO),
        OrderCell::FillPartial => OrderInput::Fill(qty(3)),
        OrderCell::FillExactRemaining => OrderInput::Fill(remaining),
        OrderCell::FillOver => OrderInput::Fill(remaining.checked_add(qty(1)).unwrap()),
    }
}

/// The literal table of test A. Every allowed pair is listed with its exact
/// result; everything else is refused. This is deliberately a second,
/// independent transcription of D-039.
fn expected_order(phase: OrderPhase, cancel: bool, cell: OrderCell) -> ExpectedOrder {
    use ExpectedOrder::{Accepted, Refused};
    use OrderCell::{
        Accept, Cancel, Expire, FillExactRemaining, FillOver, FillPartial, FillZero, Reject,
        RequestCancel,
    };
    use OrderErrorKind::{InvalidTransition, NonPositiveQty, Overfill};
    use OrderPhase::{
        Accepted as A, Canceled, Expired, Filled, PartiallyFilled, Rejected, Submitted,
    };

    match (phase, cell) {
        (Submitted, Accept) => Accepted {
            phase: A,
            cancel,
            filled: 0,
        },
        (Submitted, Reject) => Accepted {
            phase: Rejected,
            cancel,
            filled: 0,
        },
        (Submitted, RequestCancel) => Accepted {
            phase: Submitted,
            cancel: true,
            filled: 0,
        },
        (Submitted, Cancel) => Accepted {
            phase: Canceled,
            cancel,
            filled: 0,
        },
        (Submitted, Expire | FillZero | FillPartial | FillExactRemaining | FillOver) => {
            Refused(InvalidTransition)
        }

        (A, Accept) => Refused(InvalidTransition),
        (A, Reject) => Accepted {
            phase: Rejected,
            cancel,
            filled: 0,
        },
        (A, RequestCancel) => Accepted {
            phase: A,
            cancel: true,
            filled: 0,
        },
        (A, Cancel) => Accepted {
            phase: Canceled,
            cancel,
            filled: 0,
        },
        (A, Expire) => Accepted {
            phase: Expired,
            cancel,
            filled: 0,
        },
        (A, FillZero) => Refused(NonPositiveQty),
        (A, FillPartial) => Accepted {
            phase: PartiallyFilled,
            cancel,
            filled: 3,
        },
        (A, FillExactRemaining) => Accepted {
            phase: Filled,
            cancel,
            filled: 10,
        },
        (A, FillOver) => Refused(Overfill),

        (PartiallyFilled, Accept | Reject) => Refused(InvalidTransition),
        (PartiallyFilled, RequestCancel) => Accepted {
            phase: PartiallyFilled,
            cancel: true,
            filled: 4,
        },
        (PartiallyFilled, Cancel) => Accepted {
            phase: Canceled,
            cancel,
            filled: 4,
        },
        (PartiallyFilled, Expire) => Accepted {
            phase: Expired,
            cancel,
            filled: 4,
        },
        (PartiallyFilled, FillZero) => Refused(NonPositiveQty),
        (PartiallyFilled, FillPartial) => Accepted {
            phase: PartiallyFilled,
            cancel,
            filled: 7,
        },
        (PartiallyFilled, FillExactRemaining) => Accepted {
            phase: Filled,
            cancel,
            filled: 10,
        },
        (PartiallyFilled, FillOver) => Refused(Overfill),

        // Terminal phases accept nothing. Note that `FillExactRemaining` from
        // `Filled` is a zero fill, but the phase is checked first, so the
        // refusal is InvalidTransition, not NonPositiveQty.
        (Filled | Canceled | Rejected | Expired, _) => Refused(InvalidTransition),

        // A phase added to the ledger later is not in this table yet and is
        // refused by both the machine and the ledger (`Unknown` status).
        _ => Refused(InvalidTransition),
    }
}

fn assert_order_outcome(
    expected: ExpectedOrder,
    result: &Result<OrderLifecycle, TransitionError>,
    state: &OrderLifecycle,
    input: &OrderInput,
    label: &str,
) {
    match (expected, result) {
        (
            ExpectedOrder::Accepted {
                phase,
                cancel,
                filled,
            },
            Ok(got),
        ) => {
            assert_eq!(got.phase, phase, "{label}: phase");
            assert_eq!(got.cancel_requested, cancel, "{label}: cancel_requested");
            assert_eq!(
                got.filled_qty.amount(),
                Decimal::from(filled),
                "{label}: filled_qty"
            );
            assert_eq!(got.qty, state.qty, "{label}: qty is immutable");
        }
        (ExpectedOrder::Refused(kind), Err(error)) => {
            assert_order_error(kind, error, state, input, label);
        }
        (want, got) => panic!("{label}: expected {want:?}, got {got:?}"),
    }
}

fn assert_order_error(
    kind: OrderErrorKind,
    error: &TransitionError,
    state: &OrderLifecycle,
    input: &OrderInput,
    label: &str,
) {
    match (kind, error) {
        (
            OrderErrorKind::InvalidTransition,
            TransitionError::InvalidOrderTransition { from, input: got },
        ) => {
            assert_eq!(*from, state.phase, "{label}: from phase");
            assert_eq!(*got, input.kind(), "{label}: input kind");
        }
        (OrderErrorKind::NonPositiveQty, TransitionError::NonPositiveQty { qty, .. }) => {
            assert_eq!(*qty, Decimal::ZERO, "{label}: qty");
        }
        (
            OrderErrorKind::Overfill,
            TransitionError::Overfill {
                order_qty,
                filled_qty,
                fill_qty,
            },
        ) => {
            let OrderInput::Fill(fill) = input else {
                panic!("{label}: an Overfill needs a fill input");
            };
            assert_eq!(*order_qty, state.qty.amount(), "{label}: order qty");
            assert_eq!(
                *filled_qty,
                state.filled_qty.amount(),
                "{label}: filled qty"
            );
            assert_eq!(*fill_qty, fill.amount(), "{label}: fill qty");
        }
        (kind, error) => panic!("{label}: expected {kind:?}, got {error:?}"),
    }
}

#[test]
fn a_every_order_phase_cancel_and_input_cell_matches_the_literal_table() {
    let mut cells = 0;
    for phase in ORDER_PHASES {
        for cancel in [false, true] {
            let state = order_state(phase, cancel);
            for cell in ORDER_CELLS {
                let input = order_input(cell, &state);
                let expected = expected_order(phase, cancel, cell);
                let result = order_transition(&state, &input);
                let label = format!("{phase:?} cancel={cancel} {cell:?}");
                assert_order_outcome(expected, &result, &state, &input, &label);
                cells += 1;
            }
        }
    }
    assert_eq!(cells, 7 * 2 * 9, "the matrix must cover every cell");
}

#[test]
fn a_order_status_maps_every_known_phase() {
    for (phase, status) in [
        (OrderPhase::Submitted, OrderStatus::Submitted),
        (OrderPhase::Accepted, OrderStatus::Acknowledged),
        (OrderPhase::PartiallyFilled, OrderStatus::PartiallyFilled),
        (OrderPhase::Filled, OrderStatus::Filled),
        (OrderPhase::Canceled, OrderStatus::Canceled),
        (OrderPhase::Rejected, OrderStatus::Rejected),
        (OrderPhase::Expired, OrderStatus::Expired),
    ] {
        assert_eq!(order_status(phase), status, "{phase:?}");
    }
}

#[test]
fn a_a_submitted_order_needs_a_positive_quantity() {
    assert!(
        OrderLifecycle::submitted(Qty::ZERO).is_err(),
        "zero order quantity must be refused"
    );
    assert_eq!(
        OrderLifecycle::submitted(qty(1)).unwrap().phase,
        OrderPhase::Submitted
    );
}

// --- B: the intent matrix ------------------------------------------------------

const INTENT_PHASES: [IntentPhase; 6] = [
    IntentPhase::Pending,
    IntentPhase::ApprovalRequested,
    IntentPhase::Approved,
    IntentPhase::Confirmed,
    IntentPhase::Rejected,
    IntentPhase::Expired,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntentCell {
    RequestApproval,
    Approve,
    ConfirmSame,
    ConfirmOther,
    Reject,
    Expire,
}

const INTENT_CELLS: [IntentCell; 6] = [
    IntentCell::RequestApproval,
    IntentCell::Approve,
    IntentCell::ConfirmSame,
    IntentCell::ConfirmOther,
    IntentCell::Reject,
    IntentCell::Expire,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimeCase {
    Before,
    At,
    After,
}

const TIME_CASES: [TimeCase; 3] = [TimeCase::Before, TimeCase::At, TimeCase::After];

impl TimeCase {
    fn offset(self) -> i64 {
        match self {
            Self::Before => -1,
            Self::At => 0,
            Self::After => 1,
        }
    }

    fn at(self, expiry: Timestamp) -> Timestamp {
        expiry
            .checked_add(SignedDuration::from_millis(self.offset()))
            .unwrap()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntentErrorKind {
    InvalidTransition,
    TtlElapsed,
    NotYetExpired,
    ConfirmedForOtherOrder,
}

/// The literal expected outcome of one intent cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedIntent {
    Changed {
        phase: IntentPhase,
        order_id: Option<OrderId>,
    },
    AlreadyConfirmed(OrderId),
    Refused(IntentErrorKind),
}

/// The intent state of a cell. Created at `ts(1_000)`, so it expires at
/// `ts(121_000)`.
fn intent_state(phase: IntentPhase) -> IntentLifecycle {
    IntentLifecycle {
        phase,
        order_id: if phase == IntentPhase::Confirmed {
            Some(order_a())
        } else {
            None
        },
        created_at: ts(1_000),
        expires_at: ts(121_000),
    }
}

fn intent_input(cell: IntentCell, time: TimeCase, state: &IntentLifecycle) -> IntentInput {
    let now = time.at(state.expires_at);
    match cell {
        IntentCell::RequestApproval => IntentInput::RequestApproval { now },
        IntentCell::Approve => IntentInput::Approve { now },
        IntentCell::ConfirmSame => IntentInput::Confirm {
            order_id: order_a(),
            now,
        },
        IntentCell::ConfirmOther => IntentInput::Confirm {
            order_id: order_b(),
            now,
        },
        IntentCell::Reject => IntentInput::Reject,
        IntentCell::Expire => IntentInput::Expire { now },
    }
}

/// The literal table of test B. It follows the D-039 rule that the TTL check
/// precedes the phase table, except that a re-confirm of a confirmed intent is
/// idempotent (same id) or a distinct error (other id) at any time.
fn expected_intent(phase: IntentPhase, cell: IntentCell, time: TimeCase) -> ExpectedIntent {
    use ExpectedIntent::{AlreadyConfirmed, Changed, Refused};
    use IntentCell::{Approve, ConfirmOther, ConfirmSame, Expire, Reject, RequestApproval};
    use IntentErrorKind::{ConfirmedForOtherOrder, InvalidTransition, NotYetExpired, TtlElapsed};
    use IntentPhase::{ApprovalRequested, Approved, Confirmed, Expired, Pending, Rejected};

    let expired = time != TimeCase::Before;
    match (phase, cell) {
        (Pending, RequestApproval) if !expired => Changed {
            phase: ApprovalRequested,
            order_id: None,
        },
        (_, RequestApproval) if expired => Refused(TtlElapsed),
        (_, RequestApproval) => Refused(InvalidTransition),

        (ApprovalRequested, Approve) if !expired => Changed {
            phase: Approved,
            order_id: None,
        },
        (_, Approve) if expired => Refused(TtlElapsed),
        (_, Approve) => Refused(InvalidTransition),

        (Pending | Approved, ConfirmSame) if !expired => Changed {
            phase: Confirmed,
            order_id: Some(order_a()),
        },
        (Confirmed, ConfirmSame) => AlreadyConfirmed(order_a()),
        (_, ConfirmSame) if expired => Refused(TtlElapsed),
        (_, ConfirmSame) => Refused(InvalidTransition),

        (Pending | Approved, ConfirmOther) if !expired => Changed {
            phase: Confirmed,
            order_id: Some(order_b()),
        },
        (Confirmed, ConfirmOther) => Refused(ConfirmedForOtherOrder),
        (_, ConfirmOther) if expired => Refused(TtlElapsed),
        (_, ConfirmOther) => Refused(InvalidTransition),

        (Pending | ApprovalRequested | Approved, Reject) => Changed {
            phase: Rejected,
            order_id: None,
        },
        (_, Reject) => Refused(InvalidTransition),

        (Pending | ApprovalRequested | Approved, Expire) if expired => Changed {
            phase: Expired,
            order_id: None,
        },
        (_, Expire) if !expired => Refused(NotYetExpired),
        (_, Expire) => Refused(InvalidTransition),
    }
}

fn intent_now(input: &IntentInput) -> Option<Timestamp> {
    match input {
        IntentInput::RequestApproval { now }
        | IntentInput::Approve { now }
        | IntentInput::Confirm { now, .. }
        | IntentInput::Expire { now } => Some(*now),
        IntentInput::Reject => None,
        // A future input kind carries no instant this build knows.
        _ => None,
    }
}

fn assert_intent_outcome(
    expected: ExpectedIntent,
    result: &Result<IntentOutcome, TransitionError>,
    state: &IntentLifecycle,
    input: &IntentInput,
    label: &str,
) {
    match (expected, result) {
        (ExpectedIntent::Changed { phase, order_id }, Ok(IntentOutcome::Changed(got))) => {
            assert_eq!(got.phase, phase, "{label}: phase");
            assert_eq!(got.order_id, order_id, "{label}: order_id");
            assert_eq!(got.created_at, state.created_at, "{label}: created_at");
            assert_eq!(got.expires_at, state.expires_at, "{label}: expires_at");
        }
        (ExpectedIntent::AlreadyConfirmed(want), Ok(IntentOutcome::AlreadyConfirmed(got))) => {
            assert_eq!(*got, want, "{label}: confirmed order");
        }
        (ExpectedIntent::Refused(kind), Err(error)) => {
            assert_intent_error(kind, error, state, input, label);
        }
        (want, got) => panic!("{label}: expected {want:?}, got {got:?}"),
    }
}

fn assert_intent_error(
    kind: IntentErrorKind,
    error: &TransitionError,
    state: &IntentLifecycle,
    input: &IntentInput,
    label: &str,
) {
    match (kind, error) {
        (
            IntentErrorKind::InvalidTransition,
            TransitionError::InvalidIntentTransition { from, input: got },
        ) => {
            assert_eq!(*from, state.phase, "{label}: from phase");
            assert_eq!(*got, input.kind(), "{label}: input kind");
        }
        (IntentErrorKind::TtlElapsed, TransitionError::TtlElapsed { expires_at, now }) => {
            assert_eq!(*expires_at, state.expires_at, "{label}: expires_at");
            assert_eq!(Some(*now), intent_now(input), "{label}: now");
        }
        (IntentErrorKind::NotYetExpired, TransitionError::NotYetExpired { expires_at, now }) => {
            assert_eq!(*expires_at, state.expires_at, "{label}: expires_at");
            assert_eq!(Some(*now), intent_now(input), "{label}: now");
        }
        (
            IntentErrorKind::ConfirmedForOtherOrder,
            TransitionError::ConfirmedForOtherOrder {
                confirmed,
                requested,
            },
        ) => {
            assert_eq!(*confirmed, state.order_id, "{label}: confirmed");
            assert_eq!(*requested, order_b(), "{label}: requested");
        }
        (kind, error) => panic!("{label}: expected {kind:?}, got {error:?}"),
    }
}

#[test]
fn b_every_intent_phase_input_and_time_cell_matches_the_literal_table() {
    let mut cells = 0;
    for phase in INTENT_PHASES {
        let state = intent_state(phase);
        for cell in INTENT_CELLS {
            for time in TIME_CASES {
                let input = intent_input(cell, time, &state);
                let expected = expected_intent(phase, cell, time);
                let result = intent_transition(&state, &input);
                let label = format!("{phase:?} {cell:?} {time:?}");
                assert_intent_outcome(expected, &result, &state, &input, &label);
                cells += 1;
            }
        }
    }
    assert_eq!(cells, 6 * 6 * 3, "the matrix must cover every cell");
}

// --- C: the TTL constructor and its boundaries ---------------------------------

#[test]
fn c_created_sets_exactly_the_120_second_ttl() {
    let state = IntentLifecycle::created(ts(1_000)).unwrap();
    assert_eq!(state.phase, IntentPhase::Pending);
    assert_eq!(state.order_id, None);
    assert_eq!(state.created_at, ts(1_000));
    assert_eq!(state.expires_at, ts(121_000));
    assert_eq!(
        state.expires_at.as_millisecond() - state.created_at.as_millisecond(),
        INTENT_TTL_MS
    );
    assert_eq!(
        IntentLifecycle::created(Timestamp::MAX).unwrap_err(),
        TransitionError::ExpiryOverflow {
            created_at: Timestamp::MAX
        }
    );
}

#[test]
fn c_the_expiry_instant_is_exclusive_for_steps_and_inclusive_for_expiry() {
    let state = IntentLifecycle::created(ts(1_000)).unwrap();
    let before = TimeCase::Before.at(state.expires_at);
    let at = state.expires_at;

    let approved =
        intent_transition(&state, &IntentInput::RequestApproval { now: before }).unwrap();
    let IntentOutcome::Changed(approved) = approved else {
        panic!("expected a change");
    };
    assert_eq!(approved.phase, IntentPhase::ApprovalRequested);

    let error = intent_transition(&state, &IntentInput::RequestApproval { now: at }).unwrap_err();
    assert_eq!(
        error,
        TransitionError::TtlElapsed {
            expires_at: state.expires_at,
            now: at
        }
    );
    let error = intent_transition(&state, &IntentInput::Expire { now: before }).unwrap_err();
    assert_eq!(
        error,
        TransitionError::NotYetExpired {
            expires_at: state.expires_at,
            now: before
        }
    );
    let expired = intent_transition(&state, &IntentInput::Expire { now: at }).unwrap();
    let IntentOutcome::Changed(expired) = expired else {
        panic!("expected a change");
    };
    assert_eq!(expired.phase, IntentPhase::Expired);
}

// --- D: client order ids -------------------------------------------------------

fn risk_evaluation() -> RiskEvaluation {
    RiskEvaluation {
        approved: true,
        blocked_reasons: Vec::new(),
        checks: Vec::new(),
        estimated_notional_usd: Decimal::ZERO,
        estimated_fee_usd: Decimal::ZERO,
        estimated_slippage_usd: Decimal::ZERO,
        evaluated_at: ts(0),
    }
}

/// A valid intent for fingerprinting.
fn base_intent(id: IntentId, created_at: Timestamp) -> OrderIntent {
    OrderIntent {
        id,
        client_order_id: "cli-1".to_owned(),
        symbol: SYMBOL.to_owned(),
        side: OrderSide::Buy,
        order_type: OrderType::Market,
        time_in_force: None,
        qty: qty(10),
        limit_price: None,
        stop_price: None,
        take_profit_price: None,
        stop_loss_price: None,
        twap_slices: None,
        trailing_distance_bps: None,
        gtd_expires_at: None,
        reference_price: price("100"),
        provider: ProviderId::Hyperliquid,
        price_timestamp: ts(0),
        reduce_only: false,
        mode: OperationalMode::Paper,
        bot_id: None,
        status: IntentStatus::PendingConfirmation,
        risk_evaluation: risk_evaluation(),
        created_at,
        expires_at: created_at
            .checked_add(SignedDuration::from_millis(INTENT_TTL_MS))
            .unwrap(),
    }
}

fn bot_id() -> BotId {
    BOT.parse().unwrap()
}

#[test]
fn d_client_order_ids_are_idempotent_and_every_field_difference_conflicts() {
    let intent = base_intent(intent_id(1), ts(1_000));
    let fingerprint = IntentFingerprint::of(BookId::Manual, &intent);
    let mut index = ClientOrderIds::default();

    assert_eq!(
        index
            .register("cli-1", fingerprint.clone(), intent_id(1))
            .unwrap(),
        Registration::New
    );
    let (stored, stored_id) = index.lookup("cli-1").unwrap();
    assert_eq!(stored, &fingerprint);
    assert_eq!(stored_id, intent_id(1));

    // A retry with an identical fingerprint returns the original intent id.
    assert_eq!(
        index
            .register("cli-1", fingerprint.clone(), intent_id(2))
            .unwrap(),
        Registration::Existing(intent_id(1))
    );
    assert_eq!(index.lookup("cli-1").unwrap().1, intent_id(1));

    let conflicts = [
        (
            "book",
            IntentFingerprint {
                book: BookId::Bot(bot_id()),
                ..fingerprint.clone()
            },
        ),
        (
            "symbol",
            IntentFingerprint {
                symbol: "ETH/USD".to_owned(),
                ..fingerprint.clone()
            },
        ),
        (
            "side",
            IntentFingerprint {
                side: OrderSide::Sell,
                ..fingerprint.clone()
            },
        ),
        (
            "order_type",
            IntentFingerprint {
                order_type: OrderType::Limit,
                ..fingerprint.clone()
            },
        ),
        (
            "time_in_force",
            IntentFingerprint {
                time_in_force: Some(ap_core::enums::TimeInForce::Gtc),
                ..fingerprint.clone()
            },
        ),
        (
            "qty",
            IntentFingerprint {
                qty: qty(11),
                ..fingerprint.clone()
            },
        ),
        (
            "limit_price",
            IntentFingerprint {
                limit_price: Some(price("99")),
                ..fingerprint.clone()
            },
        ),
        (
            "stop_price",
            IntentFingerprint {
                stop_price: Some(price("98")),
                ..fingerprint.clone()
            },
        ),
        (
            "take_profit_price",
            IntentFingerprint {
                take_profit_price: Some(price("110")),
                ..fingerprint.clone()
            },
        ),
        (
            "stop_loss_price",
            IntentFingerprint {
                stop_loss_price: Some(price("90")),
                ..fingerprint.clone()
            },
        ),
        (
            "twap_slices",
            IntentFingerprint {
                twap_slices: Some(4),
                ..fingerprint.clone()
            },
        ),
        (
            "reduce_only",
            IntentFingerprint {
                reduce_only: true,
                ..fingerprint.clone()
            },
        ),
        (
            "mode",
            IntentFingerprint {
                mode: OperationalMode::Testnet,
                ..fingerprint.clone()
            },
        ),
        (
            "bot_id",
            IntentFingerprint {
                bot_id: Some(bot_id()),
                ..fingerprint.clone()
            },
        ),
    ];
    for (field, changed) in conflicts {
        match index.register("cli-1", changed, intent_id(3)) {
            Err(TransitionError::ClientOrderIdConflict {
                client_order_id,
                existing,
            }) => {
                assert_eq!(client_order_id, "cli-1", "{field}");
                assert_eq!(existing, intent_id(1), "{field}");
            }
            other => panic!("{field}: expected a conflict, got {other:?}"),
        }
        assert_eq!(index.lookup("cli-1").unwrap().0, &fingerprint, "{field}");
    }
}

#[test]
fn d_blank_client_order_ids_are_refused_and_clear_starts_a_new_epoch() {
    let intent = base_intent(intent_id(1), ts(1_000));
    let fingerprint = IntentFingerprint::of(BookId::Manual, &intent);
    let mut index = ClientOrderIds::default();

    for blank in ["", " ", "\t\n"] {
        assert_eq!(
            index.register(blank, fingerprint.clone(), intent_id(1)),
            Err(TransitionError::EmptyClientOrderId)
        );
    }

    index
        .register("cli-1", fingerprint.clone(), intent_id(1))
        .unwrap();
    let json = serde_json::to_string(&index).unwrap();
    let round_trip: ClientOrderIds = serde_json::from_str(&json).unwrap();
    assert_eq!(round_trip, index);

    index.clear();
    assert!(index.lookup("cli-1").is_none());
    assert_eq!(
        index.register("cli-1", fingerprint, intent_id(9)).unwrap(),
        Registration::New
    );
    assert_eq!(index.lookup("cli-1").unwrap().1, intent_id(9));
}

/// One in-place edit of an intent, for the fingerprint mapping table.
type IntentMutation = fn(&mut OrderIntent);

/// An intent with every optional fingerprint field populated.
fn populated_intent() -> OrderIntent {
    let mut intent = base_intent(intent_id(1), ts(1_000));
    intent.side = OrderSide::Sell;
    intent.order_type = OrderType::StopLimit;
    intent.time_in_force = Some(TimeInForce::Gtc);
    intent.qty = qty(7);
    intent.limit_price = Some(price("99.5"));
    intent.stop_price = Some(price("98.25"));
    intent.take_profit_price = Some(price("110.75"));
    intent.stop_loss_price = Some(price("90.5"));
    intent.twap_slices = Some(4);
    intent.trailing_distance_bps = Some(500);
    intent.gtd_expires_at = Some(ts(60_000));
    intent.reduce_only = true;
    intent.bot_id = Some(bot_id());
    intent
}

#[test]
fn d_intent_fingerprint_captures_every_field_of_the_intent() {
    let intent = populated_intent();
    let book = BookId::Bot(bot_id());
    let expected = IntentFingerprint {
        book,
        symbol: SYMBOL.to_owned(),
        side: OrderSide::Sell,
        order_type: OrderType::StopLimit,
        time_in_force: Some(TimeInForce::Gtc),
        qty: qty(7),
        limit_price: Some(price("99.5")),
        stop_price: Some(price("98.25")),
        take_profit_price: Some(price("110.75")),
        stop_loss_price: Some(price("90.5")),
        twap_slices: Some(4),
        trailing_distance_bps: Some(500),
        gtd_expires_at: Some(ts(60_000)),
        reduce_only: true,
        mode: OperationalMode::Paper,
        bot_id: Some(bot_id()),
    };
    assert_eq!(IntentFingerprint::of(book, &intent), expected);
    // The book is an input to `of`, not a field of the intent.
    assert_ne!(IntentFingerprint::of(BookId::Manual, &intent), expected);

    // Every fingerprinted intent field changes the fingerprint, so an `of`
    // that omitted or swapped one of them fails here.
    let mutations: [(&str, IntentMutation); 15] = [
        ("symbol", |i| i.symbol = "ETH/USD".to_owned()),
        ("side", |i| i.side = OrderSide::Buy),
        ("order_type", |i| i.order_type = OrderType::Limit),
        ("time_in_force", |i| {
            i.time_in_force = Some(TimeInForce::Ioc);
        }),
        ("qty", |i| i.qty = qty(8)),
        ("limit_price", |i| i.limit_price = Some(price("99"))),
        ("stop_price", |i| i.stop_price = Some(price("98"))),
        ("take_profit_price", |i| {
            i.take_profit_price = Some(price("111"));
        }),
        ("stop_loss_price", |i| i.stop_loss_price = Some(price("90"))),
        ("twap_slices", |i| i.twap_slices = Some(5)),
        ("trailing_distance_bps", |i| {
            i.trailing_distance_bps = Some(700);
        }),
        ("gtd_expires_at", |i| i.gtd_expires_at = Some(ts(120_000))),
        ("reduce_only", |i| i.reduce_only = false),
        ("mode", |i| i.mode = OperationalMode::Testnet),
        ("bot_id", |i| i.bot_id = None),
    ];
    for (field, mutate) in mutations {
        let mut changed = intent.clone();
        mutate(&mut changed);
        assert_ne!(
            IntentFingerprint::of(book, &changed),
            expected,
            "{field} must be part of the fingerprint"
        );
    }

    // Ids, timestamps, the reference price, the provider, the status and the
    // risk evaluation are deliberately ignored.
    let mut ignored = intent.clone();
    ignored.id = intent_id(99);
    ignored.client_order_id = String::from("another-client-id");
    ignored.reference_price = price("123.5");
    ignored.provider = ProviderId::Kraken;
    ignored.price_timestamp = ts(9_000);
    ignored.status = IntentStatus::Confirmed;
    ignored.created_at = ts(2_000);
    ignored.expires_at = ts(122_000);
    ignored.risk_evaluation.estimated_notional_usd = Decimal::ONE;
    assert_eq!(IntentFingerprint::of(book, &ignored), expected);
}

// --- E: ledger agreement -------------------------------------------------------

fn spec() -> InstrumentSpec {
    InstrumentSpec::new(
        SYMBOL,
        ValuationKind::CashSettled,
        Decimal::ONE,
        Decimal::ONE,
    )
    .unwrap()
}

fn usd(amount: Decimal) -> Money {
    Money::new(amount, Currency::Usd).unwrap()
}

fn entry(at: Timestamp, actor: Actor, event: LedgerEvent) -> LedgerEntry {
    LedgerEntry {
        at,
        actor,
        caller_client: None,
        account: account(),
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event,
    }
}

/// A real projection plus the next `seq`.
#[derive(Debug, Clone)]
struct Ledger {
    projection: Projection,
    seq: u64,
}

impl Ledger {
    /// An open account with one mark at ts(500).
    fn opened() -> Self {
        let mut ledger = Self {
            projection: Projection::new([spec()]).unwrap(),
            seq: 0,
        };
        ledger
            .ok_at(
                ts(0),
                Actor::Operator,
                LedgerEvent::AccountOpened {
                    currency: Currency::Usd,
                    starting_cash: usd(Decimal::from(100_000)),
                    timezone: "UTC".to_owned(),
                },
            )
            .unwrap();
        ledger
            .ok_at(
                ts(500),
                Actor::System,
                LedgerEvent::MarkUpdated {
                    symbol: SYMBOL.to_owned(),
                    mark: price("100"),
                    observed_at: ts(500),
                },
            )
            .unwrap();
        ledger
    }

    fn apply_at(
        &mut self,
        at: Timestamp,
        actor: Actor,
        event: LedgerEvent,
    ) -> Result<(), ProjectionError> {
        let seq = self.seq + 1;
        self.projection.apply_entry(seq, &entry(at, actor, event))?;
        self.seq = seq;
        Ok(())
    }

    fn ok_at(
        &mut self,
        at: Timestamp,
        actor: Actor,
        event: LedgerEvent,
    ) -> Result<(), ProjectionError> {
        self.apply_at(at, actor, event)
    }
}

fn base_order(intent_id: IntentId, order_id: OrderId) -> Order {
    Order {
        id: order_id,
        intent_id,
        client_order_id: "cli-1".to_owned(),
        symbol: SYMBOL.to_owned(),
        side: OrderSide::Buy,
        order_type: OrderType::Market,
        time_in_force: None,
        qty: qty(10),
        filled_qty: Qty::ZERO,
        requested_price: price("100"),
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
        created_at: ts(3_000),
        updated_at: ts(3_000),
    }
}

fn fill_record(order: &Order, id: FillId, units: Qty, at: Timestamp) -> Fill {
    Fill {
        id,
        order_id: order.id,
        intent_id: Some(order.intent_id),
        client_order_id: order.client_order_id.clone(),
        symbol: order.symbol.clone(),
        side: order.side,
        qty: units,
        fill_price: price("100"),
        fee_usd: Decimal::ZERO,
        slippage_usd: Decimal::ZERO,
        realized_pnl_usd: None,
        provider: ProviderId::Hyperliquid,
        bot_id: None,
        filled_at: at,
    }
}

/// A projection with one order in `phase`, with or without a cancel request.
#[derive(Debug, Clone)]
struct OrderRig {
    ledger: Ledger,
    intent_id: IntentId,
    order_id: OrderId,
}

fn order_rig(phase: OrderPhase, cancel: bool) -> OrderRig {
    let mut ledger = Ledger::opened();
    let intent_id = intent_id(1);
    let order_id = order_id(1);
    ledger
        .ok_at(
            ts(1_000),
            Actor::Operator,
            LedgerEvent::IntentCreated {
                book: BookId::Manual,
                intent: Box::new(base_intent(intent_id, ts(1_000))),
            },
        )
        .unwrap();
    ledger
        .ok_at(
            ts(2_000),
            Actor::Operator,
            LedgerEvent::IntentConfirmed {
                intent_id,
                order_id,
            },
        )
        .unwrap();
    let order = base_order(intent_id, order_id);
    ledger
        .ok_at(
            ts(3_000),
            Actor::Operator,
            LedgerEvent::OrderSubmitted {
                book: BookId::Manual,
                order: Box::new(order.clone()),
            },
        )
        .unwrap();

    let accept = |ledger: &mut Ledger, at: i64| {
        ledger
            .ok_at(
                ts(at),
                Actor::System,
                LedgerEvent::OrderAccepted {
                    order_id,
                    venue_order_id: Some("V-1".to_owned()),
                },
            )
            .unwrap();
    };
    let request_cancel = |ledger: &mut Ledger, at: i64| {
        ledger
            .ok_at(
                ts(at),
                Actor::Operator,
                LedgerEvent::OrderCancelRequested {
                    order_id,
                    reason: "operator".to_owned(),
                },
            )
            .unwrap();
    };
    let fill = |ledger: &mut Ledger, at: i64, id: u128, units: u64| {
        ledger
            .ok_at(
                ts(at),
                Actor::System,
                LedgerEvent::OrderFilled {
                    book: BookId::Manual,
                    fill: Box::new(fill_record(&order, fill_id(id), qty(units), ts(at))),
                },
            )
            .unwrap();
    };

    match phase {
        OrderPhase::Submitted => {
            if cancel {
                request_cancel(&mut ledger, 4_000);
            }
        }
        OrderPhase::Accepted => {
            accept(&mut ledger, 4_000);
            if cancel {
                request_cancel(&mut ledger, 5_000);
            }
        }
        OrderPhase::PartiallyFilled => {
            accept(&mut ledger, 4_000);
            fill(&mut ledger, 5_000, 1, 4);
            if cancel {
                request_cancel(&mut ledger, 6_000);
            }
        }
        OrderPhase::Filled => {
            accept(&mut ledger, 4_000);
            if cancel {
                request_cancel(&mut ledger, 5_000);
            }
            fill(&mut ledger, 6_000, 2, 10);
        }
        OrderPhase::Canceled => {
            if cancel {
                request_cancel(&mut ledger, 4_000);
            }
            ledger
                .ok_at(
                    ts(5_000),
                    Actor::System,
                    LedgerEvent::OrderCanceled { order_id },
                )
                .unwrap();
        }
        OrderPhase::Rejected => {
            if cancel {
                request_cancel(&mut ledger, 4_000);
            }
            ledger
                .ok_at(
                    ts(5_000),
                    Actor::System,
                    LedgerEvent::OrderRejected {
                        order_id,
                        reason: "venue".to_owned(),
                    },
                )
                .unwrap();
        }
        OrderPhase::Expired => {
            accept(&mut ledger, 4_000);
            if cancel {
                request_cancel(&mut ledger, 5_000);
            }
            ledger
                .ok_at(
                    ts(6_000),
                    Actor::System,
                    LedgerEvent::OrderExpired { order_id },
                )
                .unwrap();
        }
        other => panic!("no fixture for the unknown order phase {other:?}"),
    }
    OrderRig {
        ledger,
        intent_id,
        order_id,
    }
}

/// The ledger event that corresponds to an order input.
fn order_event(cell: OrderCell, rig: &OrderRig, input: &OrderInput) -> LedgerEvent {
    let order_id = rig.order_id;
    match cell {
        OrderCell::Accept => LedgerEvent::OrderAccepted {
            order_id,
            venue_order_id: Some("V-2".to_owned()),
        },
        OrderCell::Reject => LedgerEvent::OrderRejected {
            order_id,
            reason: "venue".to_owned(),
        },
        OrderCell::RequestCancel => LedgerEvent::OrderCancelRequested {
            order_id,
            reason: "operator".to_owned(),
        },
        OrderCell::Cancel => LedgerEvent::OrderCanceled { order_id },
        OrderCell::Expire => LedgerEvent::OrderExpired { order_id },
        OrderCell::FillZero
        | OrderCell::FillPartial
        | OrderCell::FillExactRemaining
        | OrderCell::FillOver => {
            let OrderInput::Fill(units) = input else {
                panic!("a fill cell needs a fill input");
            };
            LedgerEvent::OrderFilled {
                book: BookId::Manual,
                fill: Box::new(fill_record(
                    &base_order(rig.intent_id, rig.order_id),
                    fill_id(99),
                    *units,
                    ts(10_000),
                )),
            }
        }
    }
}

#[test]
fn e_every_order_cell_agrees_with_the_projection() {
    let mut cells = 0;
    for phase in ORDER_PHASES {
        for cancel in [false, true] {
            let rig = order_rig(phase, cancel);
            let oms = order_state(phase, cancel);
            for cell in ORDER_CELLS {
                let input = order_input(cell, &oms);
                let expected = expected_order(phase, cancel, cell);
                let oms_result = order_transition(&oms, &input);
                let label = format!("{phase:?} cancel={cancel} {cell:?}");
                assert_order_outcome(expected, &oms_result, &oms, &input, &label);

                let mut ledger = rig.ledger.clone();
                let before = ledger.projection.clone();
                let ledger_result =
                    ledger.apply_at(ts(10_000), Actor::System, order_event(cell, &rig, &input));
                match &oms_result {
                    Ok(next) => {
                        assert!(
                            ledger_result.is_ok(),
                            "{label}: the OMS accepted but the ledger rejected: {ledger_result:?}"
                        );
                        let state = &ledger.projection.account(&account()).unwrap().ledger;
                        let order = &state.orders[&rig.order_id];
                        assert_eq!(order.phase, next.phase, "{label}: ledger phase");
                        assert_eq!(
                            order.cancel_requested, next.cancel_requested,
                            "{label}: ledger cancel_requested"
                        );
                        assert_eq!(
                            order.filled_qty.amount(),
                            next.filled_qty.amount(),
                            "{label}: ledger filled_qty"
                        );
                        assert_eq!(
                            state.intents[&rig.intent_id].phase,
                            IntentPhase::Confirmed,
                            "{label}: the intent is untouched"
                        );
                    }
                    Err(error) => {
                        assert!(
                            ledger_result.is_err(),
                            "{label}: the OMS refused ({error:?}) but the ledger accepted"
                        );
                        assert_eq!(
                            ledger.projection, before,
                            "{label}: a rejected event changed the projection"
                        );
                    }
                }
                cells += 1;
            }
        }
    }
    // Every cell is reachable: each of the 14 (phase, flag) states is built
    // from real events, including the cancel flag on terminal phases (request
    // then fill/reject/cancel/expire). No cell is skipped.
    assert_eq!(
        cells,
        7 * 2 * 9,
        "the agreement matrix must cover every cell"
    );
}

/// A projection with one intent in `phase`.
#[derive(Debug, Clone)]
struct IntentRig {
    ledger: Ledger,
    intent_id: IntentId,
    state: IntentLifecycle,
}

fn intent_rig(phase: IntentPhase) -> IntentRig {
    let mut ledger = Ledger::opened();
    let intent_id = intent_id(1);
    let created = ts(1_000);
    ledger
        .ok_at(
            created,
            Actor::Operator,
            LedgerEvent::IntentCreated {
                book: BookId::Manual,
                intent: Box::new(base_intent(intent_id, created)),
            },
        )
        .unwrap();
    match phase {
        IntentPhase::Pending => {}
        IntentPhase::ApprovalRequested => {
            ledger
                .ok_at(
                    ts(2_000),
                    Actor::Operator,
                    LedgerEvent::IntentApprovalRequested { intent_id },
                )
                .unwrap();
        }
        IntentPhase::Approved => {
            ledger
                .ok_at(
                    ts(2_000),
                    Actor::Operator,
                    LedgerEvent::IntentApprovalRequested { intent_id },
                )
                .unwrap();
            ledger
                .ok_at(
                    ts(3_000),
                    Actor::Operator,
                    LedgerEvent::IntentApproved { intent_id },
                )
                .unwrap();
        }
        IntentPhase::Confirmed => {
            ledger
                .ok_at(
                    ts(2_000),
                    Actor::Operator,
                    LedgerEvent::IntentConfirmed {
                        intent_id,
                        order_id: order_a(),
                    },
                )
                .unwrap();
        }
        IntentPhase::Rejected => {
            ledger
                .ok_at(
                    ts(2_000),
                    Actor::Operator,
                    LedgerEvent::IntentRejected {
                        intent_id,
                        reason: "risk".to_owned(),
                    },
                )
                .unwrap();
        }
        IntentPhase::Expired => {
            ledger
                .ok_at(
                    ts(121_000),
                    Actor::Operator,
                    LedgerEvent::IntentExpired { intent_id },
                )
                .unwrap();
        }
        other => panic!("no fixture for the unknown intent phase {other:?}"),
    }
    IntentRig {
        ledger,
        intent_id,
        state: intent_state(phase),
    }
}

/// The ledger event that corresponds to an intent input.
fn intent_event(cell: IntentCell, intent_id: IntentId) -> LedgerEvent {
    match cell {
        IntentCell::RequestApproval => LedgerEvent::IntentApprovalRequested { intent_id },
        IntentCell::Approve => LedgerEvent::IntentApproved { intent_id },
        IntentCell::ConfirmSame => LedgerEvent::IntentConfirmed {
            intent_id,
            order_id: order_a(),
        },
        IntentCell::ConfirmOther => LedgerEvent::IntentConfirmed {
            intent_id,
            order_id: order_b(),
        },
        IntentCell::Reject => LedgerEvent::IntentRejected {
            intent_id,
            reason: "risk".to_owned(),
        },
        IntentCell::Expire => LedgerEvent::IntentExpired { intent_id },
    }
}

#[test]
fn e_every_intent_cell_agrees_with_the_projection() {
    let mut cells = 0;
    for phase in INTENT_PHASES {
        let rig = intent_rig(phase);
        for cell in INTENT_CELLS {
            for time in TIME_CASES {
                let input = intent_input(cell, time, &rig.state);
                let expected = expected_intent(phase, cell, time);
                let oms_result = intent_transition(&rig.state, &input);
                let label = format!("{phase:?} {cell:?} {time:?}");
                assert_intent_outcome(expected, &oms_result, &rig.state, &input, &label);

                let mut ledger = rig.ledger.clone();
                let before = ledger.projection.clone();
                let at = time.at(rig.state.expires_at);
                let ledger_result =
                    ledger.apply_at(at, Actor::Operator, intent_event(cell, rig.intent_id));
                match &oms_result {
                    Ok(IntentOutcome::Changed(next)) => {
                        assert!(
                            ledger_result.is_ok(),
                            "{label}: the OMS changed but the ledger rejected: {ledger_result:?}"
                        );
                        let intent = &ledger
                            .projection
                            .account(&account())
                            .unwrap()
                            .ledger
                            .intents[&rig.intent_id];
                        assert_eq!(intent.phase, next.phase, "{label}: ledger phase");
                        assert_eq!(intent.order_id, next.order_id, "{label}: ledger order_id");
                        assert_eq!(
                            intent.expires_at, next.expires_at,
                            "{label}: ledger expires_at"
                        );
                    }
                    Ok(IntentOutcome::AlreadyConfirmed(id)) => {
                        // "Emit nothing": a duplicate INTENT_CONFIRMED must be
                        // refused by the ledger.
                        assert_eq!(*id, order_a(), "{label}: the idempotent id");
                        assert!(
                            ledger_result.is_err(),
                            "{label}: the ledger accepted a duplicate confirmation"
                        );
                        assert_eq!(
                            ledger.projection, before,
                            "{label}: a rejected duplicate changed the projection"
                        );
                    }
                    Err(error) => {
                        assert!(
                            ledger_result.is_err(),
                            "{label}: the OMS refused ({error:?}) but the ledger accepted"
                        );
                        assert_eq!(
                            ledger.projection, before,
                            "{label}: a rejected event changed the projection"
                        );
                    }
                    Ok(other) => panic!("{label}: unknown intent outcome {other:?}"),
                }
                cells += 1;
            }
        }
    }
    assert_eq!(
        cells,
        6 * 6 * 3,
        "the agreement matrix must cover every cell"
    );
}

// --- F: random sequences -------------------------------------------------------

/// One random order input.
#[derive(Debug, Clone, Copy)]
enum OrderStep {
    Accept,
    Reject,
    RequestCancel,
    Cancel,
    Expire,
    Fill(u32),
}

fn order_step() -> impl Strategy<Value = OrderStep> {
    prop_oneof![
        Just(OrderStep::Accept),
        Just(OrderStep::Reject),
        Just(OrderStep::RequestCancel),
        Just(OrderStep::Cancel),
        Just(OrderStep::Expire),
        (0u32..=12).prop_map(OrderStep::Fill),
    ]
}

fn order_step_input(step: OrderStep) -> OrderInput {
    match step {
        OrderStep::Accept => OrderInput::Accept,
        OrderStep::Reject => OrderInput::Reject,
        OrderStep::RequestCancel => OrderInput::RequestCancel,
        OrderStep::Cancel => OrderInput::Cancel,
        OrderStep::Expire => OrderInput::Expire,
        OrderStep::Fill(units) => OrderInput::Fill(qty(u64::from(units))),
    }
}

/// One random intent input and the milliseconds to advance before it.
fn intent_step() -> impl Strategy<Value = (u8, i64)> {
    (0u8..6, 0i64..=30_000)
}

fn intent_step_input(cell: u8, now: Timestamp) -> IntentInput {
    match cell {
        0 => IntentInput::RequestApproval { now },
        1 => IntentInput::Approve { now },
        2 => IntentInput::Confirm {
            order_id: order_a(),
            now,
        },
        3 => IntentInput::Confirm {
            order_id: order_b(),
            now,
        },
        4 => IntentInput::Reject,
        _ => IntentInput::Expire { now },
    }
}

/// The event for a random intent input.
fn intent_step_event(cell: u8, intent_id: IntentId) -> LedgerEvent {
    match cell {
        0 => LedgerEvent::IntentApprovalRequested { intent_id },
        1 => LedgerEvent::IntentApproved { intent_id },
        2 => LedgerEvent::IntentConfirmed {
            intent_id,
            order_id: order_a(),
        },
        3 => LedgerEvent::IntentConfirmed {
            intent_id,
            order_id: order_b(),
        },
        4 => LedgerEvent::IntentRejected {
            intent_id,
            reason: "risk".to_owned(),
        },
        _ => LedgerEvent::IntentExpired { intent_id },
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(0x5EED_0009),
        ..ProptestConfig::default()
    })]

    #[test]
    fn f_random_sequences_agree_with_the_projection(
        order_steps in prop::collection::vec(order_step(), 1..=40),
        intent_steps in prop::collection::vec(intent_step(), 1..=40),
    ) {
        // --- one order -------------------------------------------------------
        let rig = order_rig(OrderPhase::Submitted, false);
        let mut ledger = rig.ledger.clone();
        let mut oms = OrderLifecycle::submitted(qty(10)).unwrap();
        for (index, step) in order_steps.iter().enumerate() {
            let input = order_step_input(*step);
            let result = order_transition(&oms, &input);
            let at = ts(10_000 + i64::try_from(index).unwrap() * 1_000);
            let event = match &input {
                OrderInput::Accept => LedgerEvent::OrderAccepted {
                    order_id: rig.order_id,
                    venue_order_id: None,
                },
                OrderInput::Reject => LedgerEvent::OrderRejected {
                    order_id: rig.order_id,
                    reason: "venue".to_owned(),
                },
                OrderInput::RequestCancel => LedgerEvent::OrderCancelRequested {
                    order_id: rig.order_id,
                    reason: "operator".to_owned(),
                },
                OrderInput::Cancel => LedgerEvent::OrderCanceled {
                    order_id: rig.order_id,
                },
                OrderInput::Expire => LedgerEvent::OrderExpired {
                    order_id: rig.order_id,
                },
                OrderInput::Fill(units) => LedgerEvent::OrderFilled {
                    book: BookId::Manual,
                    fill: Box::new(fill_record(
                        &base_order(rig.intent_id, rig.order_id),
                        fill_id(1_000 + u128::try_from(index).unwrap()),
                        *units,
                        at,
                    )),
                },
                other => panic!("no ledger event for the unknown order input {other:?}"),
            };
            let before = ledger.projection.clone();
            let applied = ledger.apply_at(at, Actor::System, event);
            match (&result, &applied) {
                (Ok(next), Ok(())) => {
                    let state = &ledger.projection.account(&account()).unwrap().ledger
                        .orders[&rig.order_id];
                    prop_assert_eq!(state.phase, next.phase, "step {:?}: phase", step);
                    prop_assert_eq!(
                        state.cancel_requested,
                        next.cancel_requested,
                        "step {:?}: cancel_requested",
                        step
                    );
                    prop_assert_eq!(
                        state.filled_qty.amount(),
                        next.filled_qty.amount(),
                        "step {:?}: filled_qty",
                        step
                    );
                    oms = *next;
                }
                (Err(error), Err(_)) => {
                    prop_assert_eq!(
                        &ledger.projection,
                        &before,
                        "step {:?}: a refused event changed the projection ({})",
                        step,
                        error
                    );
                }
                (Ok(_), Err(error)) => {
                    return Err(TestCaseError::fail(format!(
                        "step {step:?}: the OMS accepted but the ledger rejected: {error}"
                    )));
                }
                (Err(error), Ok(())) => {
                    return Err(TestCaseError::fail(format!(
                        "step {step:?}: the OMS refused ({error}) but the ledger accepted"
                    )));
                }
            }
        }

        // --- one intent ------------------------------------------------------
        let rig = intent_rig(IntentPhase::Pending);
        let mut ledger = rig.ledger.clone();
        let mut oms = rig.state;
        let mut now = oms.created_at;
        for (cell, advance) in &intent_steps {
            now = now
                .checked_add(SignedDuration::from_millis(*advance))
                .unwrap();
            let input = intent_step_input(*cell, now);
            let result = intent_transition(&oms, &input);
            let event = intent_step_event(*cell, rig.intent_id);
            let before = ledger.projection.clone();
            let applied = ledger.apply_at(now, Actor::Operator, event);
            match (&result, &applied) {
                (Ok(IntentOutcome::Changed(next)), Ok(())) => {
                    let intent = &ledger.projection.account(&account()).unwrap().ledger
                        .intents[&rig.intent_id];
                    prop_assert_eq!(intent.phase, next.phase, "cell {}: phase", cell);
                    prop_assert_eq!(intent.order_id, next.order_id, "cell {}: order_id", cell);
                    oms = *next;
                }
                (Ok(IntentOutcome::AlreadyConfirmed(id)), Err(_)) => {
                    prop_assert_eq!(
                        oms.order_id,
                        Some(*id),
                        "cell {}: idempotent id is the confirmed one",
                        cell
                    );
                    prop_assert_eq!(
                        &ledger.projection,
                        &before,
                        "cell {}: the refused duplicate changed the projection",
                        cell
                    );
                }
                (Ok(IntentOutcome::AlreadyConfirmed(_)), Ok(())) => {
                    return Err(TestCaseError::fail(format!(
                        "cell {cell}: the ledger accepted a duplicate confirmation"
                    )));
                }
                (Err(error), Err(_)) => {
                    prop_assert_eq!(
                        &ledger.projection,
                        &before,
                        "cell {}: a refused event changed the projection ({})",
                        cell,
                        error
                    );
                }
                (Ok(_), Err(error)) => {
                    return Err(TestCaseError::fail(format!(
                        "cell {cell}: the OMS changed but the ledger rejected: {error}"
                    )));
                }
                (Err(error), Ok(())) => {
                    return Err(TestCaseError::fail(format!(
                        "cell {cell}: the OMS refused ({error}) but the ledger accepted"
                    )));
                }
                (Ok(_), _) => {
                    return Err(TestCaseError::fail(format!(
                        "cell {cell}: unknown intent outcome"
                    )));
                }
            }
        }
    }
}
