//! The order lifecycle as an explicit transition table.
//!
//! The phases are [`ap_store::projection::OrderPhase`], the ledger's own
//! vocabulary (D-039): `ap-oms` never defines a second set of phase names. The
//! rules below are the same rules the projection enforces in
//! `crates/ap-store/src/projection/fold.rs`; the ledger-agreement test in
//! `tests/state_machine.rs` drives a real [`Projection`] through every cell of
//! the table and fails on any difference.
//!
//! [`Projection`]: ap_store::projection::Projection
//!
//! # Table
//!
//! | Input | Allowed from | Result |
//! | --- | --- | --- |
//! | `Accept` | `Submitted` | `Accepted` |
//! | `Reject` | `Submitted`, `Accepted` | `Rejected` (B-55 (a): a refusal after acceptance) |
//! | `RequestCancel` | `Submitted`, `Accepted`, `PartiallyFilled` | same phase, `cancel_requested = true` |
//! | `Cancel` | `Submitted`, `Accepted`, `PartiallyFilled` | `Canceled` |
//! | `Expire` | `Accepted`, `PartiallyFilled` | `Expired` |
//! | `Fill(q)` | `Accepted`, `PartiallyFilled` | `Filled` at equality, else `PartiallyFilled` |
//!
//! Everything else is refused with
//! [`TransitionError::InvalidOrderTransition`]. A terminal phase (`Filled`,
//! `Canceled`, `Rejected`, `Expired`) accepts nothing. A fill must be
//! positive and may never take the filled quantity above the order quantity.
//! `cancel_requested` is sticky: no transition clears it, so an order that
//! fills after a cancel request keeps the flag.

use ap_core::enums::OrderStatus;
use ap_core::money::Qty;
use ap_store::projection::OrderPhase;

use crate::error::TransitionError;

/// The state of one order as the OMS sees it.
///
/// `qty` is the submitted quantity and never changes; `filled_qty` only moves
/// through [`Fill`](OrderInput::Fill). The flags mirror the ledger's
/// [`OrderState`](ap_store::projection::OrderState) fields that this machine
/// owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrderLifecycle {
    /// Lifecycle phase.
    pub phase: OrderPhase,
    /// Whether a cancel was requested. The order may still fill until the
    /// venue confirms the cancel.
    pub cancel_requested: bool,
    /// Quantity submitted, positive.
    pub qty: Qty,
    /// Quantity filled so far; never above `qty`.
    pub filled_qty: Qty,
}

impl OrderLifecycle {
    /// A freshly submitted order with nothing filled.
    ///
    /// # Errors
    ///
    /// [`TransitionError::NonPositiveQty`] when `qty` is zero or negative.
    pub fn submitted(qty: Qty) -> Result<Self, TransitionError> {
        if qty.is_positive() {
            Ok(Self {
                phase: OrderPhase::Submitted,
                cancel_requested: false,
                qty,
                filled_qty: Qty::ZERO,
            })
        } else {
            Err(TransitionError::NonPositiveQty {
                what: "order qty",
                qty: qty.amount(),
            })
        }
    }
}

/// One input to the order machine.
///
/// A venue or the operator produces these; the machine turns them into a new
/// [`OrderLifecycle`]. Inputs are `Copy` so a caller can replay one after a
/// rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OrderInput {
    /// The venue acknowledged the order.
    Accept,
    /// The venue rejected the order.
    Reject,
    /// Ask the venue to cancel; repeatable.
    RequestCancel,
    /// The venue confirmed the cancel (or canceled without a prior request).
    Cancel,
    /// The order's time in force elapsed.
    Expire,
    /// A fill of the given positive quantity.
    Fill(Qty),
}

impl OrderInput {
    /// The input's name, for error context.
    #[must_use]
    pub const fn kind(&self) -> OrderInputKind {
        match self {
            Self::Accept => OrderInputKind::Accept,
            Self::Reject => OrderInputKind::Reject,
            Self::RequestCancel => OrderInputKind::RequestCancel,
            Self::Cancel => OrderInputKind::Cancel,
            Self::Expire => OrderInputKind::Expire,
            Self::Fill(_) => OrderInputKind::Fill,
        }
    }
}

/// Which [`OrderInput`] was refused, without its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OrderInputKind {
    /// [`OrderInput::Accept`].
    Accept,
    /// [`OrderInput::Reject`].
    Reject,
    /// [`OrderInput::RequestCancel`].
    RequestCancel,
    /// [`OrderInput::Cancel`].
    Cancel,
    /// [`OrderInput::Expire`].
    Expire,
    /// [`OrderInput::Fill`].
    Fill,
}

impl std::fmt::Display for OrderInputKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Accept => "ACCEPT",
            Self::Reject => "REJECT",
            Self::RequestCancel => "REQUEST_CANCEL",
            Self::Cancel => "CANCEL",
            Self::Expire => "EXPIRE",
            Self::Fill => "FILL",
        };
        f.write_str(name)
    }
}

/// Applies one input to one order.
///
/// This is a single `match (state.phase, input)` whose arms list every
/// allowed pair; the final arm refuses everything else. The input state is
/// borrowed and never changed.
///
/// # Errors
///
/// [`TransitionError::InvalidOrderTransition`] when the phase does not allow
/// the input, [`TransitionError::NonPositiveQty`] for a zero or negative
/// fill, [`TransitionError::Overfill`] when the fill would exceed the order
/// quantity, and [`TransitionError::QtyOverflow`] when the checked sum leaves
/// the decimal range.
pub fn order_transition(
    state: &OrderLifecycle,
    input: &OrderInput,
) -> Result<OrderLifecycle, TransitionError> {
    match (state.phase, input) {
        (OrderPhase::Submitted, OrderInput::Accept) => Ok(OrderLifecycle {
            phase: OrderPhase::Accepted,
            ..*state
        }),
        (OrderPhase::Submitted | OrderPhase::Accepted, OrderInput::Reject) => Ok(OrderLifecycle {
            phase: OrderPhase::Rejected,
            ..*state
        }),
        (
            OrderPhase::Submitted | OrderPhase::Accepted | OrderPhase::PartiallyFilled,
            OrderInput::RequestCancel,
        ) => Ok(OrderLifecycle {
            cancel_requested: true,
            ..*state
        }),
        (
            OrderPhase::Submitted | OrderPhase::Accepted | OrderPhase::PartiallyFilled,
            OrderInput::Cancel,
        ) => Ok(OrderLifecycle {
            phase: OrderPhase::Canceled,
            ..*state
        }),
        (OrderPhase::Accepted | OrderPhase::PartiallyFilled, OrderInput::Expire) => {
            Ok(OrderLifecycle {
                phase: OrderPhase::Expired,
                ..*state
            })
        }
        (OrderPhase::Accepted | OrderPhase::PartiallyFilled, OrderInput::Fill(qty)) => {
            fill(state, *qty)
        }
        _ => Err(TransitionError::InvalidOrderTransition {
            from: state.phase,
            input: input.kind(),
        }),
    }
}

/// Applies a fill to an order that accepts one.
fn fill(state: &OrderLifecycle, qty: Qty) -> Result<OrderLifecycle, TransitionError> {
    if !qty.is_positive() {
        return Err(TransitionError::NonPositiveQty {
            what: "fill qty",
            qty: qty.amount(),
        });
    }
    let filled_qty =
        state
            .filled_qty
            .checked_add(qty)
            .map_err(|_| TransitionError::QtyOverflow {
                what: "order filled qty",
            })?;
    if filled_qty > state.qty {
        return Err(TransitionError::Overfill {
            order_qty: state.qty.amount(),
            filled_qty: state.filled_qty.amount(),
            fill_qty: qty.amount(),
        });
    }
    Ok(OrderLifecycle {
        phase: if filled_qty == state.qty {
            OrderPhase::Filled
        } else {
            OrderPhase::PartiallyFilled
        },
        filled_qty,
        ..*state
    })
}

/// Maps an order phase to the wire and UI [`OrderStatus`].
///
/// `Accepted` becomes `Acknowledged`; a future phase this build does not know
/// maps to `Unknown` rather than guessing.
#[must_use]
pub const fn order_status(phase: OrderPhase) -> OrderStatus {
    match phase {
        OrderPhase::Submitted => OrderStatus::Submitted,
        OrderPhase::Accepted => OrderStatus::Acknowledged,
        OrderPhase::PartiallyFilled => OrderStatus::PartiallyFilled,
        OrderPhase::Filled => OrderStatus::Filled,
        OrderPhase::Canceled => OrderStatus::Canceled,
        OrderPhase::Rejected => OrderStatus::Rejected,
        OrderPhase::Expired => OrderStatus::Expired,
        _ => OrderStatus::Unknown,
    }
}
