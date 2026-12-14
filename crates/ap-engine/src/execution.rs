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
//! # A bot trades on what it holds
//!
//! A buy signal opens a position only when the bot has none, and a sell signal
//! closes the whole position; either signal is ignored when there is nothing for
//! it to do, and leaves no trace in the ledger. An exit is reduce-only, so it can
//! never open a short. Every open position has a stop resting at the venue, which
//! [`protect`] places after the entry fills and replaces if it goes missing
//! (AP-014). The size and the stop follow the backtester's rules, in
//! `crate::position`.

use ap_core::enums::{Actor, OrderSide, OrderType};
use ap_core::ledger::{BookId, KillSwitchLevel};
use ap_core::money::Qty;
use ap_oms::{ConfirmOutcome, OmsError, OmsService, PreviewRequest};
use ap_strategy::StrategySignal;
use jiff::Timestamp;
use rust_decimal::Decimal;
use thiserror::Error;

use crate::bot::BotSpec;
use crate::event::BotDecision;
use crate::position;
use crate::runner::BotRunner;

/// What the bridge did with a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Executed {
    /// Nothing to do: the strategy held.
    Hold,
    /// The bot is not running, so its decision is stale and was not traded.
    NotRunning,
    /// The signal asks for nothing in the bot's present position.
    NoAction {
        /// Why not.
        why: &'static str,
    },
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
    /// Risk or the kill switch refused the stop of an open position.
    #[error("the stop of the open position was refused: {reason}")]
    StopRefused {
        /// The failed rules.
        reason: String,
    },
    /// The OMS answered with an outcome this bridge does not understand.
    #[error("the confirmation returned an unknown outcome")]
    UnexpectedOutcome,
    /// The position is too large to be named as an order quantity.
    #[error("the position cannot be expressed as an order quantity")]
    UnsupportedQuantity,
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
    let client_order_id = client_order_id(spec, side, decision);
    let (qty, reduce_only) = match position::held(oms, spec) {
        Some(held) if held.exit_side() == side => (held.qty.abs(), true),
        Some(_) => {
            return Ok(Executed::NoAction {
                why: "the bot already holds its position",
            });
        }
        None if side == OrderSide::Sell => {
            return Ok(Executed::NoAction {
                why: "there is no position to sell",
            });
        }
        None if position::is_entering(oms, spec, &client_order_id) => {
            return Ok(Executed::NoAction {
                why: "an earlier entry is still working",
            });
        }
        None => match sized(oms, spec, decision) {
            Some(qty) => (qty.amount(), false),
            None => {
                return Ok(Executed::NoAction {
                    why: "the size the bot's capital allows is below one lot",
                });
            }
        },
    };
    let request = request(
        spec,
        side,
        OrderType::Market,
        qty,
        reduce_only,
        client_order_id,
    )?;
    submit(oms, Actor::Bot(spec.id), request, now)
}

/// The quantity of a new position, or `None` when there is none to buy.
fn sized(oms: &OmsService, spec: &BotSpec, decision: &BotDecision) -> Option<Qty> {
    position::entry_qty(
        oms.instrument(&spec.symbol)?,
        spec,
        position::earned(oms, spec),
        decision.close,
        decision.atr,
    )
}

/// Gives the bot's open position the stop it lacks, and returns the order.
///
/// What is missing is read from the ledger every time, so this also restores a
/// stop that a restart, a partial fill or an operator's cancel took away. It does
/// nothing for a bot that holds nothing or whose working stops already cover the
/// position, and nothing while the kill switch is closing every position: that
/// cancels stops on purpose. It acts whatever the state of the bot, because a
/// paused or halted bot still has its position at risk.
///
/// # Errors
///
/// [`ExecutionError::StopRefused`] when risk refuses the stop, and
/// [`ExecutionError::Oms`] when the service fails. Either is tried again when the
/// next bar closes, not on the next call.
pub fn protect(
    oms: &mut OmsService,
    runner: &mut BotRunner,
    now: Timestamp,
) -> Result<Option<ap_core::OrderId>, ExecutionError> {
    let Some(held) = position::held(oms, runner.spec()) else {
        return Ok(None);
    };
    let side = held.exit_side();
    let missing = held
        .qty
        .abs()
        .checked_sub(position::stopped(oms, runner.spec(), side))
        .unwrap_or(Decimal::ZERO);
    let closing_everything = oms
        .projection()
        .account(oms.account())
        .and_then(|account| account.kill_switch)
        .is_some_and(|level| {
            matches!(
                level,
                KillSwitchLevel::Flatten | KillSwitchLevel::Disconnect
            )
        });
    if missing <= Decimal::ZERO || closing_everything || !runner.attempt_stop(held.changed_at) {
        return Ok(None);
    }
    let spec = runner.spec();
    let trigger = oms
        .instrument(&spec.symbol)
        .and_then(|instrument| {
            position::stop_trigger(instrument, &held, runner.stop_atr(), spec.stop_atr_mult)
        })
        .ok_or_else(|| ExecutionError::StopRefused {
            reason: "its distance leaves no valid price".to_owned(),
        })?;
    let client_order_id = format!("bot-{}-STOP-{}", spec.id, now.as_millisecond());
    let mut request = request(
        spec,
        side,
        OrderType::StopLoss,
        missing,
        true,
        client_order_id,
    )?;
    request.stop_price = Some(trigger);
    match submit(oms, Actor::Bot(spec.id), request, now)? {
        Executed::Submitted { order, .. } | Executed::AlreadySubmitted { order, .. } => {
            Ok(Some(order))
        }
        Executed::RiskRejected { reasons, .. } => Err(ExecutionError::StopRefused {
            reason: reasons.join("; "),
        }),
        Executed::Blocked { reason } => Err(ExecutionError::StopRefused { reason }),
        _ => Err(ExecutionError::UnexpectedOutcome),
    }
}

/// An order of `spec`'s bot for its own book.
fn request(
    spec: &BotSpec,
    side: OrderSide,
    order_type: OrderType,
    qty: Decimal,
    reduce_only: bool,
    client_order_id: String,
) -> Result<PreviewRequest, ExecutionError> {
    Ok(PreviewRequest {
        book: BookId::Bot(spec.id),
        symbol: spec.symbol.clone(),
        side,
        order_type,
        qty: Qty::new(qty).map_err(|_| ExecutionError::UnsupportedQuantity)?,
        limit_price: None,
        stop_price: None,
        trailing: None,
        time_force: None,
        expires_at: None,
        reduce_only,
        client_order_id,
    })
}

/// Walks one request through preview and confirm.
fn submit(
    oms: &mut OmsService,
    actor: Actor,
    request: PreviewRequest,
    now: Timestamp,
) -> Result<Executed, ExecutionError> {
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
