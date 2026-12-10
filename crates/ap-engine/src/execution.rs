//! The OMS bridge: a bot decision becomes an intent and, when risk allows, an
//! order.
//!
//! The engine never writes the ledger (golden rule 6). This module is the one
//! door a bot's decision walks through, and everything behind it belongs to
//! [`OmsService`](ap_oms::OmsService): the preview evaluates the risk budgets
//! and the kill switch, the confirm re-checks them against a fresh quote, and
//! only the OMS appends events.
//!
//! # Identity is fixed
//!
//! A decision is traded as `Actor::Bot(id)` against `BookId::Bot(id)`, the OMS
//! refuses any other pairing, and the client order id is derived from the bot,
//! the side and the bar: replaying the same bar produces the same intent
//! instead of a second order, which makes a restarted runner safe.
//!
//! # What is not here yet
//!
//! Bots trade a fixed quantity (D-078). Stop-loss and take-profit legs, and
//! sizing by equity fraction, are backlog; when they land they change the
//! request this bridge builds, not the path.

use ap_core::enums::{Actor, OrderSide, OrderType};
use ap_core::ledger::BookId;
use ap_oms::{ConfirmOutcome, OmsError, OmsService, PreviewRequest};
use ap_strategy::StrategySignal;
use jiff::Timestamp;
use thiserror::Error;

use crate::bot::BotSpec;
use crate::event::BotDecision;
use crate::runner::BotRunner;

/// What the bridge did with a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Executed {
    /// Nothing to do: the strategy held.
    Hold,
    /// The bot is not running, so its decision is stale and was not traded.
    NotRunning,
    /// The kill switch refused the order before an intent existed.
    Blocked {
        /// The switch level and its detail.
        reason: String,
    },
    /// The intent was confirmed and the venue accepted the order.
    Submitted {
        /// The intent the OMS recorded.
        intent: ap_core::IntentId,
        /// The order the venue accepted.
        order: ap_core::OrderId,
    },
    /// This bar was already traded; the OMS returned the existing order.
    AlreadySubmitted {
        /// The intent the OMS recorded the first time.
        intent: ap_core::IntentId,
        /// The order the earlier confirmation created.
        order: ap_core::OrderId,
    },
    /// Risk, the kill switch or the confirm re-check blocked the order.
    RiskRejected {
        /// The intent that was rejected.
        intent: ap_core::IntentId,
        /// One entry per failed rule, in evaluation order.
        reasons: Vec<String>,
    },
}

/// Why a decision could not reach the OMS.
#[derive(Debug, Error)]
pub enum ExecutionError {
    /// The decision was produced by another bot, strategy or series.
    #[error("decision for {decision_bot} does not belong to {expected}")]
    MismatchedDecision {
        /// The bot the executor was given.
        expected: String,
        /// The bot that produced the decision.
        decision_bot: String,
    },
    /// The OMS refused the request.
    #[error(transparent)]
    Oms(#[from] OmsError),
    /// The intent was in a state a bot's own intent can never be in.
    #[error("intent {intent} is {status} after preview")]
    UnexpectedStatus {
        /// The intent.
        intent: ap_core::IntentId,
        /// Its status.
        status: &'static str,
    },
    /// A signal this bridge does not know how to trade.
    #[error("the decision carries a signal this bridge cannot trade")]
    UnsupportedSignal,
    /// The OMS answered with an outcome this bridge does not understand.
    #[error("the confirmation returned an unknown outcome")]
    UnexpectedOutcome,
}

/// Turns one bot decision into an OMS preview and confirm.
///
/// `now` is the instant the evaluation is stamped with; the caller passes the
/// bar's close time in a replay and the clock in live paper trading.
///
/// # Errors
///
/// [`ExecutionError::MismatchedDecision`] when `decision` was not produced by
/// `runner`'s bot over its own series, and [`ExecutionError::Oms`] when the
/// service refuses the request or the append.
pub fn execute(
    oms: &mut OmsService,
    runner: &BotRunner,
    decision: &BotDecision,
    now: Timestamp,
) -> Result<Executed, ExecutionError> {
    let spec = runner.spec();
    if decision.bot != spec.id
        || decision.strategy != spec.strategy
        || decision.symbol != spec.symbol
        || decision.timeframe != spec.timeframe
    {
        return Err(ExecutionError::MismatchedDecision {
            expected: format!("bot {} on {}", spec.id, spec.symbol),
            decision_bot: format!(
                "bot {} of strategy {} on {}",
                decision.bot,
                decision.strategy.as_str(),
                decision.symbol
            ),
        });
    }
    if !runner.state().can_evaluate() {
        return Ok(Executed::NotRunning);
    }
    let side = match decision.signal {
        StrategySignal::Hold => return Ok(Executed::Hold),
        StrategySignal::Buy => OrderSide::Buy,
        StrategySignal::Sell => OrderSide::Sell,
        _ => return Err(ExecutionError::UnsupportedSignal),
    };
    let request = PreviewRequest {
        book: BookId::Bot(spec.id),
        symbol: spec.symbol.clone(),
        side,
        order_type: OrderType::Market,
        qty: spec.qty,
        limit_price: None,
        stop_price: None,
        trailing: None,
        time_force: None,
        expires_at: None,
        reduce_only: false,
        client_order_id: client_order_id(spec, side, decision),
    };
    let actor = Actor::Bot(spec.id);
    let intent = match oms.preview(actor, request, now) {
        Ok(intent) => intent,
        Err(OmsError::KillSwitch { level, detail }) => {
            return Ok(Executed::Blocked {
                reason: format!("kill switch at {level:?} blocks new risk: {detail}"),
            });
        }
        Err(error) => return Err(error.into()),
    };
    match intent.status {
        ap_core::enums::IntentStatus::PendingConfirmation
        | ap_core::enums::IntentStatus::Confirmed => match oms.confirm(actor, intent.id, now)? {
            ConfirmOutcome::Order(order) => Ok(Executed::Submitted {
                intent: intent.id,
                order,
            }),
            ConfirmOutcome::AlreadyConfirmed(order) => Ok(Executed::AlreadySubmitted {
                intent: intent.id,
                order,
            }),
            ConfirmOutcome::Rejected { reasons } => Ok(Executed::RiskRejected {
                intent: intent.id,
                reasons,
            }),
            _ => Err(ExecutionError::UnexpectedOutcome),
        },
        ap_core::enums::IntentStatus::Rejected => Ok(Executed::RiskRejected {
            intent: intent.id,
            reasons: intent.risk_evaluation.blocked_reasons,
        }),
        ap_core::enums::IntentStatus::PendingApproval => Err(ExecutionError::UnexpectedStatus {
            intent: intent.id,
            status: "PENDING_APPROVAL",
        }),
        ap_core::enums::IntentStatus::Expired => Err(ExecutionError::UnexpectedStatus {
            intent: intent.id,
            status: "EXPIRED",
        }),
        _ => Err(ExecutionError::UnexpectedStatus {
            intent: intent.id,
            status: "UNKNOWN",
        }),
    }
}

/// The idempotency key of one bot's decision on one bar.
///
/// Stable across restarts: the same bot deciding the same side on the same
/// closed bar names the same intent, so a replayed bar never double-trades.
#[must_use]
pub fn client_order_id(spec: &BotSpec, side: OrderSide, decision: &BotDecision) -> String {
    let side = match side {
        OrderSide::Buy => "BUY",
        OrderSide::Sell => "SELL",
        _ => "UNKNOWN",
    };
    format!(
        "bot-{}-{side}-{}",
        spec.id,
        decision.bar_time.as_millisecond()
    )
}
