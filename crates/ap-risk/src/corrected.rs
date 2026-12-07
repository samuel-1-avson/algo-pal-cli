//! The corrected pre-trade evaluator (P5-T05).
//!
//! [`evaluate_corrected`] is the evaluator the paper OMS calls (P5-T13). It
//! runs the compat sequence of [`crate::evaluate_pre_trade`], replaces exactly
//! three behaviours and appends four rules. Every check it does not touch is
//! the compat check: same rule id, same detail text, same position in the list.
//!
//! # Mapping from compat mode
//!
//! | Rule | Compat (reference) | Corrected |
//! | --- | --- | --- |
//! | `LIVE_EXECUTION_LOCK` | passes a `Live` request when `live_trading_locked` is `false` | blocks `Live` unconditionally (D-033) |
//! | `LEVERAGE_AND_SHORT_POLICY` | `max_leverage > 1` toggles shorting and caps nothing (M6/M7) | `allow_shorting` decides; `max_leverage` is not read |
//! | `GROSS_LEVERAGE_CAP` | absent (M7) | `(Σ |qty × mark| + order notional) / equity` within `max_gross_leverage` |
//! | `NET_LEVERAGE_CAP` | absent (M7) | `|Σ signed notional + signed order notional| / equity` within `max_net_leverage` |
//! | `PERP_MARGIN` | absent | perpetual initial margin against free margin |
//! | `LIQUIDATION_DISTANCE` | absent | the mark must stay clear of the estimated liquidation price |
//!
//! The three replaced behaviours are: the live lock trusting a flag, the short
//! gate keyed on `maxLeverage`, and leverage never being capped. The last has
//! no compat rule to edit — the reference never checked it — so it arrives as
//! the two new caps. The fourth audit fix, H2 (the daily-loss baseline never
//! resets), is not a rule either: it lives in [`crate::day_roll`], and the
//! engine feeds the rolled `daily_start_equity_usd` into the compat
//! `DAILY_LOSS_BREAKER`.
//!
//! # Kill switch and budgets (P5-T06)
//!
//! When [`ap_core::types::RiskPolicy::kill_switch_level`] is `Some(level)`, the
//! `GLOBAL_KILL_SWITCH` row comes from [`crate::kill_switch`] instead of the
//! compat boolean; `None` keeps the compat row unchanged. The rule id stays
//! `GLOBAL_KILL_SWITCH`, so exactly one row remains. See [`crate::kill`] for
//! what each level permits (D-035).
//!
//! [`evaluate_corrected_with_budget`] additionally appends the four
//! [`crate::budget`] rows directly after the kill-switch row and before
//! `REDUCE_ONLY_GUARD`/`ECONOMIC_BLACKOUT_WINDOW`. [`evaluate_corrected`]
//! evaluates no budget, so existing callers and every compat path are
//! unchanged.
//!
//! # Presence
//!
//! The four new rules run only where the compat exposure block runs: on an
//! order that is not risk-reducing. A risk-reducing order is exempt from all
//! four, exactly as it is from `AVAILABLE_CAPITAL` and the other exposure
//! checks; blocking a de-risking order is worse than the exposure it removes.
//!
//! `PERP_MARGIN` and `LIQUIDATION_DISTANCE` are perpetual-only and are absent,
//! not passing, for spot and every other instrument type.
//! `LIQUIDATION_DISTANCE` is also absent when the order leaves the instrument
//! flat.
//!
//! # Arithmetic
//!
//! Notional, margin, equity and prices stay [`Decimal`]. Leverage and distance
//! ratios are computed exactly in `Decimal` and converted to `f64` once, only
//! to compare with the `f64` policy limits, as `POSITION_CONCENTRATION` does.
//! Detail text is printed with the compat formatters so both modes agree on how
//! a number reads.
//!
//! The gross formula is the specified one: every open position valued at its
//! mark, plus the order's whole notional when the order increases the
//! instrument's absolute quantity. Valuing the added quantity at the order
//! price rather than at the mark can move the ratio by the mark/price spread on
//! that quantity; flipping through zero also counts the leg being closed, so it
//! can only overstate exposure.

use ap_core::enums::{InstrumentType, OrderSide};
use ap_core::money::{Currency, Money};
use ap_core::types::{PortfolioState, RiskCheckItem, RiskEvaluation};
use rust_decimal::Decimal;
use rust_decimal::prelude::FromPrimitive;

use crate::budget::{BudgetContext, evaluate_budget};
use crate::compat_fmt::{decimal_to_f64, decimal_to_fixed, number_to_string, to_fixed};
use crate::eval::{OrderFacts, Outcome, evaluate_pre_trade, sign};
use crate::input::{EvalContext, PreTradeRequest, RequestedMode};
use crate::kill::kill_switch;
use crate::rules::RiskRule;

/// Maintenance margin ratio assumed by the isolated liquidation formula.
///
/// 50 bps is a calibration value, not a venue schedule: Hyperliquid publishes
/// per-asset maintenance margins that this crate does not carry yet. It is
/// recorded for D-034. A larger ratio puts the liquidation price closer to the
/// entry and blocks more orders, so raising it errs on the safe side.
pub const MAINTENANCE_MARGIN_RATIO: f64 = 0.005;

/// Distance from the estimated liquidation price within which an order blocks,
/// in percent of the mark.
///
/// Five percent is a calibration value (D-034): it must clear the venue's
/// liquidation engine and the paper matcher's worst slippage with room to
/// spare. At 50 bps maintenance, it binds at instrument leverage above about
/// 18x, which is where a 5 % adverse move would be fatal anyway.
pub const LIQUIDATION_BUFFER_PCT: f64 = 5.0;

/// Runs the compat pre-trade checks, then applies the Phase 5 corrections.
///
/// Rules run in this order (the compat order, with the corrections in place):
///
/// 1. `LIVE_EXECUTION_LOCK`, now unconditional
/// 2. `GLOBAL_KILL_SWITCH`, from the configured level when the policy has one,
///    otherwise the compat boolean
/// 3. `BUDGET_NOTIONAL` / `BUDGET_ORDERS_PER_DAY` / `BUDGET_LOSS_PER_DAY` /
///    `BUDGET_EXPIRED` only in [`evaluate_corrected_with_budget`]
/// 4. `REDUCE_ONLY_GUARD` / `REDUCE_ONLY_FLAG`
/// 5. `ECONOMIC_BLACKOUT_WINDOW` when enabled
/// 6. `INSTRUMENT_ELIGIBILITY`
/// 7. `ORDER_PARAMETERS`
/// 8. `DATA_FRESHNESS`
/// 9. `SPREAD_THRESHOLD` when a spread is known
/// 10. `MAX_ORDER_NOTIONAL`
/// 11. when the order is not risk-reducing: `AVAILABLE_CAPITAL`,
///     `LEVERAGE_AND_SHORT_POLICY`, `GROSS_LEVERAGE_CAP`, `NET_LEVERAGE_CAP`,
///     `PERP_MARGIN` and `LIQUIDATION_DISTANCE` for perpetuals,
///     `POSITION_CONCENTRATION`, `MAX_OPEN_POSITIONS`, `DAILY_LOSS_BREAKER`,
///     `MAX_DRAWDOWN_BREAKER`
///
/// `approved` and `blocked_reasons` are rebuilt from the resulting check list;
/// the three estimated amounts and `evaluated_at` are inherited from the compat
/// evaluation, which computed them from the same request.
#[must_use]
pub fn evaluate_corrected(request: &PreTradeRequest<'_>, context: &EvalContext) -> RiskEvaluation {
    evaluate(request, context, None)
}

/// [`evaluate_corrected`] plus one bot's or agent's budget.
///
/// The budget rows are inserted after the `GLOBAL_KILL_SWITCH` row, before the
/// reduce-only and blackout rules. The caller passes a [`BudgetContext`] whose
/// `today` comes from [`crate::day_roll::trading_day`] at `context.now`;
/// a usage snapshot from an older day fails closed inside
/// [`crate::evaluate_budget`]. A request that must satisfy both a bot budget
/// and an agent budget is evaluated once per context: each call enforces the
/// limits of the subject it names.
#[must_use]
pub fn evaluate_corrected_with_budget(
    request: &PreTradeRequest<'_>,
    context: &EvalContext,
    budget: &BudgetContext<'_>,
) -> RiskEvaluation {
    evaluate(request, context, Some(budget))
}

/// Shared implementation: `budget` is `None` for plain corrected mode.
fn evaluate(
    request: &PreTradeRequest<'_>,
    context: &EvalContext,
    budget: Option<&BudgetContext<'_>>,
) -> RiskEvaluation {
    let facts = OrderFacts::new(request);
    let mut evaluation = evaluate_pre_trade(request, context);
    let mut checks = Vec::with_capacity(evaluation.checks.len() + 8);

    for item in evaluation.checks {
        if item.rule == RiskRule::LiveExecutionLock.as_str() {
            checks.push(check_item(
                RiskRule::LiveExecutionLock,
                live_execution_lock(request),
            ));
        } else if item.rule == RiskRule::GlobalKillSwitch.as_str() {
            match request.policy.kill_switch_level {
                Some(level) => {
                    let decision = kill_switch(level, request, &facts);
                    checks.push(check_item(
                        RiskRule::GlobalKillSwitch,
                        Outcome::new(decision.passed, decision.detail),
                    ));
                }
                None => checks.push(item),
            }
            if let Some(budget) = budget {
                let order_notional = order_notional_in_usd(&facts);
                for outcome in evaluate_budget(
                    budget.subject,
                    budget.budget,
                    budget.usage,
                    budget.today,
                    context.now,
                    order_notional,
                    facts.risk_reducing,
                ) {
                    checks.push(check_item(
                        outcome.rule,
                        Outcome::new(outcome.passed, outcome.detail),
                    ));
                }
            }
        } else if item.rule == RiskRule::LeverageAndShortPolicy.as_str() {
            checks.push(check_item(
                RiskRule::LeverageAndShortPolicy,
                leverage_and_short_policy(request, &facts),
            ));
            checks.push(check_item(
                RiskRule::GrossLeverageCap,
                gross_leverage_cap(request, &facts),
            ));
            checks.push(check_item(
                RiskRule::NetLeverageCap,
                net_leverage_cap(request, &facts),
            ));
            if let Some(outcome) = perp_margin(request, &facts) {
                checks.push(check_item(RiskRule::PerpMargin, outcome));
            }
            if let Some(outcome) = liquidation_distance(request, &facts) {
                checks.push(check_item(RiskRule::LiquidationDistance, outcome));
            }
        } else {
            checks.push(item);
        }
    }

    evaluation.blocked_reasons = checks
        .iter()
        .filter(|item| !item.passed)
        .map(|item| format!("{}: {}", item.rule, item.detail))
        .collect();
    evaluation.approved = evaluation.blocked_reasons.is_empty();
    evaluation.checks = checks;
    evaluation
}

/// Builds one check row from a rule and its outcome.
fn check_item(rule: RiskRule, outcome: Outcome) -> RiskCheckItem {
    RiskCheckItem {
        rule: rule.as_str().to_owned(),
        passed: outcome.passed,
        detail: outcome.detail,
    }
}

/// The order's absolute notional as [`Money`] in USD, the currency every
/// portfolio and budget amount uses.
///
/// A notional with more fractional digits than [`Money`] accepts cannot be
/// represented; it is replaced by the largest decimal amount so a single-order
/// budget blocks (fail closed) instead of silently passing.
fn order_notional_in_usd(facts: &OrderFacts) -> Money {
    Money::new(facts.notional, Currency::Usd).unwrap_or_else(|_| {
        Money::new(Decimal::MAX, Currency::Usd).unwrap_or_else(|_| Money::zero(Currency::Usd))
    })
}

/// `LIVE_EXECUTION_LOCK`, corrected: a live request is blocked when the policy
/// flag is `false`, and when it is `true`. This build has no live venue, so the
/// flag can never unlock anything (D-033).
fn live_execution_lock(request: &PreTradeRequest<'_>) -> Outcome {
    let paper = request.requested_mode == RequestedMode::Paper;
    let detail = if paper {
        "Paper execution mode active; real-money execution is disabled in this build."
    } else {
        "Real-money live execution is disabled in this build; paper mode only."
    };
    Outcome::new(paper, detail)
}

/// `LEVERAGE_AND_SHORT_POLICY`, corrected: shorting is its own policy flag, and
/// `max_leverage` no longer implies permission to short (audit M6/M7).
fn leverage_and_short_policy(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let allow_shorting = request.policy.allow_shorting;
    let resulting = decimal_to_fixed(facts.resulting_qty, 4);
    if facts.resulting_qty < Decimal::ZERO {
        let detail = if allow_shorting {
            format!(
                "Resulting qty {resulting} is a short permitted by policy (allowShorting = true)."
            )
        } else {
            format!(
                "Resulting qty {resulting} opens a short, which the policy forbids \
                 (allowShorting = false)."
            )
        };
        Outcome::new(allow_shorting, detail)
    } else {
        Outcome::new(
            true,
            format!(
                "Resulting qty {resulting} does not open a short (allowShorting = {allow_shorting})."
            ),
        )
    }
}

/// `GROSS_LEVERAGE_CAP`: the absolute exposure of the post-trade book, as a
/// multiple of equity, must stay within the policy cap (audit M7).
fn gross_leverage_cap(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let equity = request.portfolio.equity_usd;
    let mut gross = gross_position_notional(request.portfolio);
    if facts.resulting_qty.abs() > facts.current_qty.abs() {
        gross = gross.saturating_add(facts.notional);
    }
    let limit = request.policy.max_gross_leverage;
    if equity <= Decimal::ZERO {
        return Outcome::new(
            false,
            format!(
                "Gross leverage undefined: equity ${} is not positive.",
                decimal_to_fixed(equity, 2)
            ),
        );
    }
    let ratio = gross.checked_div(equity).unwrap_or(Decimal::MAX);
    let ratio_f64 = decimal_to_f64(ratio);
    Outcome::new(
        ratio_f64 <= limit,
        format!(
            "Gross exposure ${} is {}x equity (max {}x)",
            decimal_to_fixed(gross, 2),
            to_fixed(ratio_f64, 2),
            number_to_string(limit)
        ),
    )
}

/// `NET_LEVERAGE_CAP`: the absolute signed exposure of the post-trade book, as
/// a multiple of equity, must stay within the policy cap (audit M7).
fn net_leverage_cap(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let equity = request.portfolio.equity_usd;
    let signed_order = if request.side == OrderSide::Buy {
        facts.notional
    } else {
        -facts.notional
    };
    let net = signed_position_notional(request.portfolio)
        .saturating_add(signed_order)
        .abs();
    let limit = request.policy.max_net_leverage;
    if equity <= Decimal::ZERO {
        return Outcome::new(
            false,
            format!(
                "Net leverage undefined: equity ${} is not positive.",
                decimal_to_fixed(equity, 2)
            ),
        );
    }
    let ratio = net.checked_div(equity).unwrap_or(Decimal::MAX);
    let ratio_f64 = decimal_to_f64(ratio);
    Outcome::new(
        ratio_f64 <= limit,
        format!(
            "Net exposure ${} is {}x equity (max {}x)",
            decimal_to_fixed(net, 2),
            to_fixed(ratio_f64, 2),
            number_to_string(limit)
        ),
    )
}

/// `PERP_MARGIN`: a perpetual order needs `notional / instrument.max_leverage`
/// of initial margin, covered by equity that is not already locked.
///
/// Only the margin this order adds is compared, because margin already held for
/// an open position is part of [`PortfolioState::locked_margin_usd`]. The rule
/// is absent for every non-perpetual instrument.
fn perp_margin(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Option<Outcome> {
    if request.instrument.instrument_type != InstrumentType::Perpetual {
        return None;
    }
    let Some(leverage) = positive_leverage(request.instrument.max_leverage) else {
        return Some(Outcome::new(
            false,
            format!(
                "Initial margin undefined: instrument leverage {} is not positive.",
                number_to_string(request.instrument.max_leverage)
            ),
        ));
    };
    let required = facts.notional.checked_div(leverage).unwrap_or(Decimal::MAX);
    let free = request
        .portfolio
        .equity_usd
        .saturating_sub(request.portfolio.locked_margin_usd);
    let required_text = decimal_to_fixed(required, 2);
    let free_text = decimal_to_fixed(free, 2);
    if required <= free {
        Some(Outcome::new(
            true,
            format!("Initial margin ${required_text} <= free margin ${free_text}"),
        ))
    } else {
        Some(Outcome::new(
            false,
            format!("Initial margin ${required_text} exceeds free margin ${free_text}"),
        ))
    }
}

/// `LIQUIDATION_DISTANCE`: blocks when the mark is within
/// [`LIQUIDATION_BUFFER_PCT`] of the estimated liquidation price.
///
/// The estimate is the isolated-margin formula at
/// [`MAINTENANCE_MARGIN_RATIO`] and the instrument's maximum leverage, applied
/// to the post-trade average entry. The mark is the request's reference price,
/// the same price every other check values the order at. The rule is absent for
/// a non-perpetual instrument and for an order that leaves the instrument flat.
fn liquidation_distance(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Option<Outcome> {
    if request.instrument.instrument_type != InstrumentType::Perpetual {
        return None;
    }
    if facts.resulting_qty.is_zero() {
        return None;
    }
    let Some(leverage) = positive_leverage(request.instrument.max_leverage) else {
        return Some(Outcome::new(
            false,
            format!(
                "Liquidation price undefined: instrument leverage {} is not positive.",
                number_to_string(request.instrument.max_leverage)
            ),
        ));
    };
    let mark = request.order_price.amount();
    if mark <= Decimal::ZERO {
        return Some(Outcome::new(
            false,
            format!(
                "Liquidation distance undefined: reference price ${} is not positive.",
                decimal_to_fixed(mark, 2)
            ),
        ));
    }

    let inverse_leverage = Decimal::ONE.checked_div(leverage).unwrap_or(Decimal::ZERO);
    let maintenance = ratio(MAINTENANCE_MARGIN_RATIO);
    let long = facts.resulting_qty > Decimal::ZERO;
    let factor = if long {
        // Long: liquidation sits below entry by (1/L - mmr).
        Decimal::ONE
            .saturating_sub(inverse_leverage)
            .saturating_add(maintenance)
    } else {
        // Short: liquidation sits above entry by (1/L - mmr).
        Decimal::ONE
            .saturating_add(inverse_leverage)
            .saturating_sub(maintenance)
    };
    let entry = post_trade_entry(request, facts);
    let liquidation = entry.saturating_mul(factor);
    // Signed clearance between the mark and the liquidation price, as a
    // percentage of the mark, and always in the direction that hurts: a long
    // must sit above its liquidation price, a short below it. Taking the
    // absolute value here would call a position that is *already* past
    // liquidation far from it, because the mark being far on the wrong side
    // yields a large positive magnitude.
    let clearance = if long {
        mark.saturating_sub(liquidation)
    } else {
        liquidation.saturating_sub(mark)
    };
    let clearance_pct = clearance
        .saturating_mul(Decimal::ONE_HUNDRED)
        // `mark` is positive: checked above.
        .checked_div(mark)
        .unwrap_or(Decimal::ZERO);
    let clearance_f64 = decimal_to_f64(clearance_pct);
    let (side, direction) = if long {
        ("Long", "above")
    } else {
        ("Short", "below")
    };
    let detail = if clearance_f64 > 0.0 {
        format!(
            "{side} mark ${} is {}% {direction} estimated liquidation ${} (buffer {}%)",
            decimal_to_fixed(mark, 2),
            to_fixed(clearance_f64, 2),
            decimal_to_fixed(liquidation, 2),
            number_to_string(LIQUIDATION_BUFFER_PCT)
        )
    } else {
        format!(
            "{side} mark ${} is past the estimated liquidation price ${} ({}%, buffer {}%)",
            decimal_to_fixed(mark, 2),
            decimal_to_fixed(liquidation, 2),
            to_fixed(clearance_f64, 2),
            number_to_string(LIQUIDATION_BUFFER_PCT)
        )
    };
    Some(Outcome::new(clearance_f64 > LIQUIDATION_BUFFER_PCT, detail))
}

/// `Σ |qty × mark|` over every open position, in USD.
fn gross_position_notional(portfolio: &PortfolioState) -> Decimal {
    portfolio
        .positions
        .iter()
        .fold(Decimal::ZERO, |total, position| {
            let value = position
                .qty
                .amount()
                .saturating_mul(position.mark_price.amount());
            total.saturating_add(value.abs())
        })
}

/// `Σ qty × mark` over every open position, in USD; negative when net short.
fn signed_position_notional(portfolio: &PortfolioState) -> Decimal {
    portfolio
        .positions
        .iter()
        .fold(Decimal::ZERO, |total, position| {
            let value = position
                .qty
                .amount()
                .saturating_mul(position.mark_price.amount());
            total.saturating_add(value)
        })
}

/// Average entry price after the order fills, used as the liquidation base.
///
/// Adding to a position blends the held cost with the order price; reducing
/// keeps the held average; opening or flipping through zero uses the order
/// price.
fn post_trade_entry(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Decimal {
    let order_price = request.order_price.amount();
    if facts.current_qty.is_zero() || facts.resulting_qty.is_zero() {
        return order_price;
    }
    let Some(position) = request
        .portfolio
        .positions
        .iter()
        .find(|position| position.symbol == request.instrument.symbol)
    else {
        return order_price;
    };
    if sign(facts.resulting_qty) != sign(facts.current_qty) {
        // Flipped through zero: the new leg starts at the order price.
        return order_price;
    }
    let delta = facts.resulting_qty.saturating_sub(facts.current_qty);
    if sign(delta) != sign(facts.current_qty) {
        // Reducing: the average entry does not move.
        return position.avg_entry_price.amount();
    }
    let held = facts
        .current_qty
        .abs()
        .saturating_mul(position.avg_entry_price.amount());
    let added = delta.abs().saturating_mul(order_price);
    held.saturating_add(added)
        .checked_div(facts.resulting_qty.abs())
        .unwrap_or(order_price)
}

/// Converts a positive leverage ratio to `Decimal`, or `None` when it cannot
/// size a margin.
fn positive_leverage(leverage: f64) -> Option<Decimal> {
    if !leverage.is_finite() || leverage <= 0.0 {
        return None;
    }
    let value = Decimal::from_f64(leverage)?;
    if value <= Decimal::ZERO {
        None
    } else {
        Some(value)
    }
}

/// Converts a non-negative ratio constant to `Decimal`.
///
/// The fallback is unreachable for the constants in this module, which a unit
/// test pins; it exists because [`Decimal::from_f64`] returns `Option`.
fn ratio(value: f64) -> Decimal {
    Decimal::from_f64(value).unwrap_or(Decimal::ZERO)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use rust_decimal::Decimal;

    use super::{LIQUIDATION_BUFFER_PCT, MAINTENANCE_MARGIN_RATIO, ratio};

    #[test]
    fn calibration_ratios_convert_exactly_to_decimals() {
        assert_eq!(ratio(MAINTENANCE_MARGIN_RATIO), Decimal::new(5, 3));
        assert_eq!(ratio(LIQUIDATION_BUFFER_PCT), Decimal::from(5));
    }
}
