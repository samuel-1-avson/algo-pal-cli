//! The intent lifecycle, its 120 s TTL, and client-order-id idempotency.
//!
//! Phases are [`ap_store::projection::IntentPhase`] (D-039), never a second
//! vocabulary. The TTL is exclusive at the expiry instant: `RequestApproval`,
//! `Approve` and `Confirm` need `now < expires_at`; `Expire` needs
//! `now >= expires_at`. A confirmation of an already-confirmed intent with the
//! same order id is a no-op that returns
//! [`IntentOutcome::AlreadyConfirmed`] — the caller emits nothing — even after
//! the TTL; with another order id it is
//! [`TransitionError::ConfirmedForOtherOrder`].
//!
//! [`ClientOrderIds`] is the per-epoch idempotency index: a `client_order_id`
//! maps to the fingerprint of the intent that first used it. Registering the
//! same id with an identical fingerprint returns the original intent id; any
//! different field is a conflict.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use ap_core::enums::{OperationalMode, OrderSide, OrderType, TimeInForce};
use ap_core::ledger::{BookId, INTENT_TTL_MS};
use ap_core::money::{Price, Qty};
use ap_core::types::OrderIntent;
use ap_core::{BotId, IntentId, OrderId};
use ap_store::projection::IntentPhase;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::error::TransitionError;

/// The state of one intent as the OMS sees it.
///
/// `created_at` and `expires_at` are fixed at creation; only the phase and the
/// confirmed order id move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntentLifecycle {
    /// Lifecycle phase.
    pub phase: IntentPhase,
    /// The order the intent was confirmed for, if any.
    pub order_id: Option<OrderId>,
    /// When the intent was created.
    pub created_at: Timestamp,
    /// When the confirmation TTL elapses; exactly `created_at + 120 s`.
    pub expires_at: Timestamp,
}

impl IntentLifecycle {
    /// A new pending intent whose TTL runs for exactly
    /// [`INTENT_TTL_MS`].
    ///
    /// # Errors
    ///
    /// [`TransitionError::ExpiryOverflow`] when `created_at + 120 s` is not a
    /// representable timestamp.
    pub fn created(created_at: Timestamp) -> Result<Self, TransitionError> {
        let expires_at = created_at
            .checked_add(SignedDuration::from_millis(INTENT_TTL_MS))
            .map_err(|_| TransitionError::ExpiryOverflow { created_at })?;
        Ok(Self {
            phase: IntentPhase::Pending,
            order_id: None,
            created_at,
            expires_at,
        })
    }
}

/// One input to the intent machine.
///
/// The `now` carried by the timed inputs is the instant the caller wants the
/// step recorded at; the machine never reads the wall clock. `Reject` has no
/// TTL: a rejection is always allowed from a live phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IntentInput {
    /// The intent needs an approver.
    RequestApproval {
        /// The instant of the request.
        now: Timestamp,
    },
    /// An approver approved it.
    Approve {
        /// The instant of the approval.
        now: Timestamp,
    },
    /// The operator or bot confirmed it for an order.
    Confirm {
        /// The order it becomes.
        order_id: OrderId,
        /// The instant of the confirmation.
        now: Timestamp,
    },
    /// The risk re-check or an approver rejected it.
    Reject,
    /// Its TTL elapsed.
    Expire {
        /// The instant of the expiry.
        now: Timestamp,
    },
}

impl IntentInput {
    /// The input's name, for error context.
    #[must_use]
    pub const fn kind(&self) -> IntentInputKind {
        match self {
            Self::RequestApproval { .. } => IntentInputKind::RequestApproval,
            Self::Approve { .. } => IntentInputKind::Approve,
            Self::Confirm { .. } => IntentInputKind::Confirm,
            Self::Reject => IntentInputKind::Reject,
            Self::Expire { .. } => IntentInputKind::Expire,
        }
    }
}

/// Which [`IntentInput`] was refused, without its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IntentInputKind {
    /// [`IntentInput::RequestApproval`].
    RequestApproval,
    /// [`IntentInput::Approve`].
    Approve,
    /// [`IntentInput::Confirm`].
    Confirm,
    /// [`IntentInput::Reject`].
    Reject,
    /// [`IntentInput::Expire`].
    Expire,
}

impl std::fmt::Display for IntentInputKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::RequestApproval => "REQUEST_APPROVAL",
            Self::Approve => "APPROVE",
            Self::Confirm => "CONFIRM",
            Self::Reject => "REJECT",
            Self::Expire => "EXPIRE",
        };
        f.write_str(name)
    }
}

/// What an intent transition did.
///
/// [`Changed`](Self::Changed) is a new state and an event to emit;
/// [`AlreadyConfirmed`](Self::AlreadyConfirmed) is the idempotent re-confirm
/// and emits nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IntentOutcome {
    /// The intent moved to a new state.
    Changed(IntentLifecycle),
    /// The intent was already confirmed for this order id; nothing to emit.
    AlreadyConfirmed(OrderId),
}

/// Applies one input to one intent.
///
/// The TTL check runs first for every timed input, so a request, approval or
/// confirmation at `now >= expires_at` is [`TransitionError::TtlElapsed`] even
/// on a phase that would otherwise refuse it, and an expiry at
/// `now < expires_at` is [`TransitionError::NotYetExpired`]. The one exception
/// is a re-confirmation of an already-confirmed intent: the idempotency check
/// precedes the TTL, so the same order id is
/// [`IntentOutcome::AlreadyConfirmed`] at any time and a different order id is
/// [`TransitionError::ConfirmedForOtherOrder`].
///
/// # Errors
///
/// [`TransitionError::InvalidIntentTransition`] when the phase does not allow
/// the input, [`TransitionError::TtlElapsed`] and
/// [`TransitionError::NotYetExpired`] as above, and
/// [`TransitionError::ConfirmedForOtherOrder`] for a re-confirm with a
/// different order id.
pub fn intent_transition(
    state: &IntentLifecycle,
    input: &IntentInput,
) -> Result<IntentOutcome, TransitionError> {
    if let IntentInput::Confirm { order_id, .. } = input
        && state.phase == IntentPhase::Confirmed
    {
        return if state.order_id == Some(*order_id) {
            Ok(IntentOutcome::AlreadyConfirmed(*order_id))
        } else {
            Err(TransitionError::ConfirmedForOtherOrder {
                confirmed: state.order_id,
                requested: *order_id,
            })
        };
    }
    check_ttl(state, input)?;
    let next = match (state.phase, input) {
        (IntentPhase::Pending, IntentInput::RequestApproval { .. }) => {
            advance(state, IntentPhase::ApprovalRequested, state.order_id)
        }
        (IntentPhase::ApprovalRequested, IntentInput::Approve { .. }) => {
            advance(state, IntentPhase::Approved, state.order_id)
        }
        (IntentPhase::Pending | IntentPhase::Approved, IntentInput::Confirm { order_id, .. }) => {
            advance(state, IntentPhase::Confirmed, Some(*order_id))
        }
        (
            IntentPhase::Pending | IntentPhase::ApprovalRequested | IntentPhase::Approved,
            IntentInput::Reject,
        ) => advance(state, IntentPhase::Rejected, state.order_id),
        (
            IntentPhase::Pending | IntentPhase::ApprovalRequested | IntentPhase::Approved,
            IntentInput::Expire { .. },
        ) => advance(state, IntentPhase::Expired, state.order_id),
        _ => {
            return Err(TransitionError::InvalidIntentTransition {
                from: state.phase,
                input: input.kind(),
            });
        }
    };
    Ok(IntentOutcome::Changed(next))
}

/// Requires `now < expires_at` for an approval request, approval or
/// confirmation.
fn check_ttl(state: &IntentLifecycle, input: &IntentInput) -> Result<(), TransitionError> {
    match input {
        IntentInput::RequestApproval { now }
        | IntentInput::Approve { now }
        | IntentInput::Confirm { now, .. } => {
            if *now < state.expires_at {
                Ok(())
            } else {
                Err(TransitionError::TtlElapsed {
                    expires_at: state.expires_at,
                    now: *now,
                })
            }
        }
        IntentInput::Expire { now } => {
            if *now >= state.expires_at {
                Ok(())
            } else {
                Err(TransitionError::NotYetExpired {
                    expires_at: state.expires_at,
                    now: *now,
                })
            }
        }
        IntentInput::Reject => Ok(()),
    }
}

/// The intent after a phase change.
fn advance(
    state: &IntentLifecycle,
    phase: IntentPhase,
    order_id: Option<OrderId>,
) -> IntentLifecycle {
    IntentLifecycle {
        phase,
        order_id,
        ..*state
    }
}

/// Everything about an intent that makes its `client_order_id` unique.
///
/// Ids, timestamps, the reference price, the provider and the risk evaluation
/// are deliberately excluded: two previews of the same order at different
/// prices are the same request for idempotency purposes, while any change to
/// the instrument, direction, quantity, type, terms or owner is a conflict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntentFingerprint {
    /// Book the intent trades for.
    pub book: BookId,
    /// Instrument symbol.
    pub symbol: String,
    /// Direction.
    pub side: OrderSide,
    /// Execution instruction.
    pub order_type: OrderType,
    /// Time in force, when the order type uses one.
    pub time_in_force: Option<TimeInForce>,
    /// Requested quantity.
    pub qty: Qty,
    /// Limit price, when attached.
    pub limit_price: Option<Price>,
    /// Stop trigger price, when attached.
    pub stop_price: Option<Price>,
    /// Take-profit leg price, when attached.
    pub take_profit_price: Option<Price>,
    /// Stop-loss leg price, when attached.
    pub stop_loss_price: Option<Price>,
    /// TWAP slice count, when attached.
    pub twap_slices: Option<u32>,
    /// Trailing distance of a trailing stop, when attached (B-51).
    pub trailing_distance_bps: Option<u32>,
    /// Good-till-date expiry of a `GTD` order, when attached (B-51).
    pub gtd_expires_at: Option<Timestamp>,
    /// Whether the order may only reduce exposure.
    pub reduce_only: bool,
    /// Execution mode; paper only for now.
    pub mode: OperationalMode,
    /// Bot that requested the intent, when it was not the operator.
    pub bot_id: Option<BotId>,
}

impl IntentFingerprint {
    /// The fingerprint of `intent` on `book`.
    #[must_use]
    pub fn of(book: BookId, intent: &OrderIntent) -> Self {
        Self {
            book,
            symbol: intent.symbol.clone(),
            side: intent.side,
            order_type: intent.order_type,
            time_in_force: intent.time_in_force,
            qty: intent.qty,
            limit_price: intent.limit_price,
            stop_price: intent.stop_price,
            take_profit_price: intent.take_profit_price,
            stop_loss_price: intent.stop_loss_price,
            twap_slices: intent.twap_slices,
            trailing_distance_bps: intent.trailing_distance_bps,
            gtd_expires_at: intent.gtd_expires_at,
            reduce_only: intent.reduce_only,
            mode: intent.mode,
            bot_id: intent.bot_id,
        }
    }
}

/// What [`ClientOrderIds::register`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Registration {
    /// The id was free; the intent is new.
    New,
    /// The id was registered before with an identical fingerprint; this is
    /// the original intent.
    Existing(IntentId),
}

/// The per-epoch `client_order_id` index (D-039).
///
/// A paper-account reset starts a new epoch and clears the index with
/// [`ClientOrderIds::clear`]; history is never rewritten.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClientOrderIds {
    index: BTreeMap<String, (IntentFingerprint, IntentId)>,
}

impl ClientOrderIds {
    /// Registers `client_order_id` for `intent_id`.
    ///
    /// An identical fingerprint returns the intent id that registered the id
    /// first and ignores `intent_id`. Any difference is a conflict, and a
    /// blank id is refused.
    ///
    /// # Errors
    ///
    /// [`TransitionError::EmptyClientOrderId`] for an empty or whitespace-only
    /// id, and [`TransitionError::ClientOrderIdConflict`] when the id is
    /// already registered with a different fingerprint.
    pub fn register(
        &mut self,
        client_order_id: &str,
        fingerprint: IntentFingerprint,
        intent_id: IntentId,
    ) -> Result<Registration, TransitionError> {
        if client_order_id.trim().is_empty() {
            return Err(TransitionError::EmptyClientOrderId);
        }
        match self.index.entry(client_order_id.to_owned()) {
            Entry::Occupied(slot) => {
                let (existing, registered) = slot.get();
                if *existing == fingerprint {
                    Ok(Registration::Existing(*registered))
                } else {
                    Err(TransitionError::ClientOrderIdConflict {
                        client_order_id: client_order_id.to_owned(),
                        existing: *registered,
                    })
                }
            }
            Entry::Vacant(slot) => {
                slot.insert((fingerprint, intent_id));
                Ok(Registration::New)
            }
        }
    }

    /// The fingerprint and intent id registered for `client_order_id`.
    #[must_use]
    pub fn lookup(&self, client_order_id: &str) -> Option<(&IntentFingerprint, IntentId)> {
        self.index
            .get(client_order_id)
            .map(|(fingerprint, intent_id)| (fingerprint, *intent_id))
    }

    /// Forgets every id, for a paper-account reset.
    pub fn clear(&mut self) {
        self.index.clear();
    }
}
