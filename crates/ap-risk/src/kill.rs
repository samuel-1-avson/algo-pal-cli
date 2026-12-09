//! Kill-switch levels (`TARGET_ARCHITECTURE.md` §6.6, D-035).
//!
//! [`kill_switch`] turns one [`KillSwitchLevel`] plus an order's risk direction
//! into a [`KillSwitchOutcome`]: whether the order may proceed, and what the
//! engine must do to the rest of the book. The decision is pure and does not
//! read the compat boolean: corrected mode calls it when
//! [`ap_core::types::RiskPolicy::kill_switch_level`] is `Some`, and keeps the
//! rule id `GLOBAL_KILL_SWITCH` so downstream consumers see one row.
//!
//! | Level | New risk | Strictly reducing close | Engine action |
//! | --- | --- | --- | --- |
//! | `HALT_NEW` | blocked | allowed | none |
//! | `FLATTEN` | blocked | allowed | close every position at market |
//! | `DISCONNECT` | blocked | blocked | cancel every order, stop venue sessions |
//!
//! `DISCONNECT` is deliberately stricter than the other two: a stopped venue
//! session cannot fill a reduce-only exit, so admitting a close would queue an
//! order that can never execute (D-035). The older "reducing orders pass at
//! every level" claim is wrong for exactly this case.
//!
//! Whether an order reduces risk is [`OrderFacts`]' verdict, the same one the
//! evaluators use: an order strictly reduces when it moves against an existing
//! position and is no larger than it. That position is the submitting book's
//! own ([`crate::PreTradeRequest::book_position_qty`], P0-2): a stop at
//! `HALT_NEW` must let a book that is closing out through, and must not let a
//! book with nothing on borrow another book's position to pass as a close. The
//! `reduceOnly` flag refines the wording of the detail, not the decision; a
//! strictly reducing close that did not set the flag still de-risks the book.

use ap_core::ledger::KillSwitchLevel;

use crate::eval::OrderFacts;
use crate::input::PreTradeRequest;

/// What a kill-switch level asks the engine to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KillSwitchAction {
    /// Nothing is halted, or the order is a permitted de-risking order.
    Allow,
    /// New risk is blocked; existing positions stay open.
    BlockNewRisk,
    /// New risk is blocked and every position must be closed at market.
    FlattenThenBlock,
    /// Every order is blocked, all open orders are cancelled and the venue
    /// sessions stop.
    DisconnectAll,
}

/// The decision for one order under one kill-switch level.
///
/// The four independent flags are deliberate: `passed` is this order's
/// verdict, while `flatten`, `cancel_all` and `disconnect` are separate engine
/// obligations that one level can combine (and future levels may mix).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct KillSwitchOutcome {
    /// The level's posture, independent of whether this particular order
    /// passed (a `FLATTEN` level asks for a flatten even on the order it
    /// permits).
    pub action: KillSwitchAction,
    /// Whether this order passes the `GLOBAL_KILL_SWITCH` rule.
    pub passed: bool,
    /// Why, naming the level and the reason.
    pub detail: String,
    /// Whether the engine must close every position at market.
    pub flatten: bool,
    /// Whether the engine must cancel every open order.
    pub cancel_all: bool,
    /// Whether the engine must stop the venue sessions.
    pub disconnect: bool,
}

/// Decides one order under `level`.
///
/// `request` supplies the `reduceOnly` wording; `facts` supplies the
/// risk-reducing verdict. Every known level returns a detail that names the
/// level and the reason and never reuses the compat kill-switch text. An
/// unknown level added to the `#[non_exhaustive]` enum later is treated like
/// `DISCONNECT` (block everything, stop the sessions): a level this build does
/// not understand must fail closed.
#[must_use]
pub fn kill_switch(
    level: KillSwitchLevel,
    request: &PreTradeRequest<'_>,
    facts: &OrderFacts,
) -> KillSwitchOutcome {
    match level {
        KillSwitchLevel::HaltNew => halt_new(request, facts),
        KillSwitchLevel::Flatten => flatten(request, facts),
        KillSwitchLevel::Disconnect => disconnected(),
        other => unrecognised(other),
    }
}

/// `HALT_NEW`: block new risk, let a strictly reducing close through.
fn halt_new(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> KillSwitchOutcome {
    if facts.risk_reducing {
        KillSwitchOutcome {
            action: KillSwitchAction::Allow,
            passed: true,
            detail: format!(
                "HALT_NEW: {} strictly reduces existing exposure and is permitted; new risk \
                 stays blocked.",
                order_kind(request)
            ),
            flatten: false,
            cancel_all: false,
            disconnect: false,
        }
    } else {
        KillSwitchOutcome {
            action: KillSwitchAction::BlockNewRisk,
            passed: false,
            detail: "HALT_NEW: order is not risk-reducing, so new risk is blocked.".to_owned(),
            flatten: false,
            cancel_all: false,
            disconnect: false,
        }
    }
}

/// `FLATTEN`: block new risk, permit a strictly reducing close, and ask the
/// engine to close every remaining position at market.
fn flatten(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> KillSwitchOutcome {
    if facts.risk_reducing {
        KillSwitchOutcome {
            action: KillSwitchAction::FlattenThenBlock,
            passed: true,
            detail: format!(
                "FLATTEN: {} strictly reduces existing exposure and is permitted; the engine \
                 must close every remaining position at market.",
                order_kind(request)
            ),
            flatten: true,
            cancel_all: false,
            disconnect: false,
        }
    } else {
        KillSwitchOutcome {
            action: KillSwitchAction::FlattenThenBlock,
            passed: false,
            detail: "FLATTEN: order is not risk-reducing, so it is blocked; the engine must \
                     close every position at market."
                .to_owned(),
            flatten: true,
            cancel_all: false,
            disconnect: false,
        }
    }
}

/// `DISCONNECT`: block every order, cancel every order and stop the sessions.
///
/// A close is blocked too, because no venue session is left to fill it on the
/// next open (D-035).
fn disconnected() -> KillSwitchOutcome {
    KillSwitchOutcome {
        action: KillSwitchAction::DisconnectAll,
        passed: false,
        detail: "DISCONNECT: every order is blocked, including a strictly reducing close, \
                 because the venue sessions are stopped; all open orders are cancelled."
            .to_owned(),
        flatten: false,
        cancel_all: true,
        disconnect: true,
    }
}

/// Fail-closed decision for a level this build does not know.
fn unrecognised(level: KillSwitchLevel) -> KillSwitchOutcome {
    KillSwitchOutcome {
        action: KillSwitchAction::DisconnectAll,
        passed: false,
        detail: format!(
            "Unrecognised kill-switch level {level:?}: every order is blocked, all open \
             orders are cancelled and the venue sessions are stopped (fail closed)."
        ),
        flatten: false,
        cancel_all: true,
        disconnect: true,
    }
}

/// "reduce-only order" or "order", for the permitted-close detail.
fn order_kind(request: &PreTradeRequest<'_>) -> &'static str {
    if request.reduce_only {
        "reduce-only order"
    } else {
        "order"
    }
}
