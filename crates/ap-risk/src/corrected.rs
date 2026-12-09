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
//! | `GROSS_LEVERAGE_CAP` | absent (M7) | `(Σ |qty × mark| over the other positions + |resulting qty| × quote mark) / equity` within `max_gross_leverage` |
//! | `NET_LEVERAGE_CAP` | absent (M7) | `|Σ signed mark notional over the other positions + resulting qty × quote mark| / equity` within `max_net_leverage` |
//! | `PERP_MARGIN` | absent | margined (perpetual or future) initial margin against free margin |
//! | `LIQUIDATION_DISTANCE` | absent | a margined mark must stay clear of the estimated liquidation price |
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
//! `PERP_MARGIN` and `LIQUIDATION_DISTANCE` apply to every margined contract
//! (`PERPETUAL` and dated `FUTURES`, D-049 (9), B-32) and are absent, not
//! passing, for spot and every other instrument type.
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
//! That one conversion is a documented divergence from an exact comparison:
//! a book at `1.0000000000000000001x` converts to the double `1.0` and passes
//! a `1.0` cap, although the exact ratio is above it. This is deliberate, not
//! an accident — it keeps the caps on the same footing as the reference's
//! `POSITION_CONCENTRATION`, whose policy limit is also `f64` — and the gap is
//! about `1e-16`, far below any amount the engine can print or book.
//!
//! The gross formula values the post-trade exposure at marks (B-34): every other
//! open position at its mark, plus the order's instrument at the resulting
//! quantity times the quote's price. A buy filled below the mark therefore
//! counts at the mark, and a sell above it no longer overstates exposure. The
//! denominator stays the pre-trade equity, which is conservative for a buy below
//! the mark, because the unrealized gain it creates is not yet in equity. A
//! quote without a positive price blocks, so exposure is never valued at zero.
//!
//! # Book scope and the contract multiplier (P0-2, P1-6)
//!
//! "Is this order reducing?" is answered by
//! [`PreTradeRequest::book_position_qty`] — the submitting book's own signed
//! position — not by the account net. Every exemption that follows from it
//! (the skipped exposure block, the kill-switch and budget exits, the short
//! gate, the reduce-only admission) therefore belongs to the book that would
//! take the risk, and a flat book cannot borrow another book's position to
//! unlock them. The caps themselves stay account-level: `GROSS_LEVERAGE_CAP`,
//! `NET_LEVERAGE_CAP`, `POSITION_CONCENTRATION`, `MAX_OPEN_POSITIONS`,
//! `AVAILABLE_CAPITAL` and `PERP_MARGIN` value the whole account.
//!
//! Every order notional here carries the instrument's contract multiplier,
//! applied by [`OrderFacts::contract_value_at`]: the two caps, `PERP_MARGIN`
//! and the compat `MAX_ORDER_NOTIONAL`, `POSITION_CONCENTRATION` and
//! `AVAILABLE_CAPITAL` rows all read figures computed there. `PERP_MARGIN` and
//! `AVAILABLE_CAPITAL` reserve the *opening* part of the order, so a flip is
//! charged for its excess over the position and a pure close for nothing.
//!
//! # Undefined exposure
//!
//! A position whose mark is zero or negative makes its exposure undefined, so
//! both caps block and name the offending symbol. Skipping the position, or
//! valuing it at zero, would silently understate gross and could admit an
//! over-levered order. For the same reason a cap that is not a positive finite
//! number blocks: `ratio <= +inf` would pass any exposure, and a negative or
//! zero cap has no meaning.

use ap_core::enums::InstrumentType;
use ap_core::money::{Currency, Money};
use ap_core::types::{PortfolioState, Position, RiskCheckItem, RiskEvaluation};
use rust_decimal::Decimal;
use rust_decimal::prelude::FromPrimitive;

use crate::budget::{BudgetContext, evaluate_budget};
use crate::compat_fmt::{decimal_to_f64, decimal_to_fixed, number_to_string, to_fixed};
use crate::eval::{OrderFacts, Outcome, evaluate_pre_trade, sign};
use crate::input::{EvalContext, PreTradeRequest, RequestedMode};
use crate::kill::kill_switch;
use crate::rules::RiskRule;

/// The compat rule row after which the corrected exposure block is inserted.
///
/// This is a typed anchor, not a literal string: if the compat sequence stops
/// emitting this row, `evaluate` fails its postcondition assertion instead of
/// silently dropping `GROSS_LEVERAGE_CAP`, `NET_LEVERAGE_CAP`, `PERP_MARGIN`
/// and `LIQUIDATION_DISTANCE` (B-33).
const CORRECTED_ANCHOR: RiskRule = RiskRule::LeverageAndShortPolicy;

/// Maintenance margin ratio assumed by the isolated liquidation formula.
///
/// 50 bps is a calibration value, not a venue schedule: Hyperliquid publishes
/// per-asset maintenance margins that this crate does not carry yet. It is
/// recorded for D-034. A larger ratio puts the liquidation price closer to the
/// entry and blocks more orders, so raising it errs on the safe side.
pub const MAINTENANCE_MARGIN_RATIO: f64 = 0.005;

/// [`MAINTENANCE_MARGIN_RATIO`] as an exact [`Decimal`]: 5 bps is `0.005`.
///
/// The liquidation formula uses this constant directly rather than converting
/// the `f64`, so there is no fallback value that could move the liquidation
/// price the wrong way. `from_parts(5, 0, 0, false, 3)` is `5 × 10^-3`; a unit
/// test pins it against `Decimal::new(5, 3)` and against the `f64` constant.
const MAINTENANCE_MARGIN: Decimal = Decimal::from_parts(5, 0, 0, false, 3);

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
/// 9. `SPREAD_THRESHOLD` when a spread is known; with no spread, a new position
///    fails (D-057)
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
    let anchor = CORRECTED_ANCHOR.as_str();
    let mut anchored = false;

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
        } else if item.rule == anchor {
            anchored = true;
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
        } else if item.rule == RiskRule::MaxOrderNotional.as_str() {
            // The compat sequence emits no spread row when no spread is known. A
            // new position needs one, so an unknown or crossed book fails closed
            // (B-58 (d), D-057). A risk-reducing order is not trapped by it.
            if request.spread_bps.is_none() && !facts.risk_reducing {
                checks.push(check_item(
                    RiskRule::SpreadThreshold,
                    Outcome::new(false, UNKNOWN_SPREAD),
                ));
            }
            checks.push(item);
        } else if item.rule == RiskRule::DataFreshness.as_str() {
            // The compat clock clamps a stamp ahead of the clock to age zero, so
            // a clock stepped backwards keeps an old quote fresh (B-58 (c)).
            match future_stamp(request, context) {
                Some(detail) => {
                    checks.push(check_item(
                        RiskRule::DataFreshness,
                        Outcome::new(false, detail),
                    ));
                }
                None => checks.push(item),
            }
        } else {
            checks.push(item);
        }
    }

    // B-33's postcondition: the typed anchor must be present exactly when the
    // compat exposure block runs. A compat sequence that stopped emitting the
    // row would otherwise drop the four corrected rules silently.
    assert_eq!(
        anchored, !facts.risk_reducing,
        "the compat sequence must emit the {anchor} anchor exactly when the exposure block runs",
    );

    evaluation.blocked_reasons = checks
        .iter()
        .filter(|item| !item.passed)
        .map(|item| format!("{}: {}", item.rule, item.detail))
        .collect();
    evaluation.approved = evaluation.blocked_reasons.is_empty();
    evaluation.checks = checks;
    evaluation
}

/// How far a quote's receipt stamp may run ahead of the clock, in milliseconds.
/// A small skew is normal between the feed's clock and ours; more means our
/// clock moved backwards since the quote arrived (B-58 (c)).
const MAX_FUTURE_STAMP_MS: i64 = 5_000;

/// The detail of a `DATA_FRESHNESS` failure for a quote stamped ahead of the
/// clock by more than [`MAX_FUTURE_STAMP_MS`], or `None` when the stamp is
/// acceptable. A stamp whose distance from the clock is not representable is
/// refused as well.
fn future_stamp(request: &PreTradeRequest<'_>, context: &EvalContext) -> Option<String> {
    let received = request.quote.received_at.as_millisecond();
    let now = context.now.as_millisecond();
    match received.checked_sub(now) {
        Some(ahead) if ahead <= MAX_FUTURE_STAMP_MS => None,
        Some(ahead) => Some(format!(
            "the quote is stamped {}s after the clock, more than the {}s skew allowed: a clock stepped backwards would keep it fresh",
            ahead / 1000,
            MAX_FUTURE_STAMP_MS / 1000
        )),
        None => Some("the quote stamp is outside the representable range".to_owned()),
    }
}

/// The detail of a `LIQUIDATION_DISTANCE` failure when the estimate leaves the
/// exact decimal range. The order fails closed rather than use a clamped value
/// (B-58 (g)).
const LIQUIDATION_OUT_OF_RANGE: &str = "Liquidation distance undefined: the estimate is outside the exact decimal range; a new position fails closed.";

/// The detail of a `SPREAD_THRESHOLD` row for an order that adds risk when no
/// spread is known (B-58 (d)).
const UNKNOWN_SPREAD: &str = "the spread is unknown: the bid or ask is missing, or the book is crossed; a new position fails closed";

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
///
/// The short is the submitting book's (P0-2): another book's long cannot mask
/// this book opening one.
fn leverage_and_short_policy(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let allow_shorting = request.policy.allow_shorting;
    let resulting = decimal_to_fixed(facts.book_resulting_qty, 4);
    if facts.book_resulting_qty < Decimal::ZERO {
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
///
/// Blocks when the cap is not a positive finite number (`ratio <= +inf` would
/// admit any exposure), and when any open position's mark is not positive,
/// because its exposure is then undefined; see [`gross_position_notional`].
fn gross_leverage_cap(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let limit = request.policy.max_gross_leverage;
    if let Some(detail) = invalid_cap("gross", limit) {
        return Outcome::new(false, detail);
    }
    let equity = request.portfolio.equity_usd;
    if equity <= Decimal::ZERO {
        return Outcome::new(
            false,
            format!(
                "Gross leverage undefined: equity ${} is not positive.",
                decimal_to_fixed(equity, 2)
            ),
        );
    }
    // B-34: the order's own instrument counts at its resulting quantity valued
    // at the quote's price, not at the order price, so a limit order cannot
    // understate exposure and a shrinking flip is not overstated. P1-6: the
    // instrument's contract multiplier is part of that valuation.
    let mark = match order_mark(request) {
        Ok(mark) => mark,
        Err(detail) => return Outcome::new(false, detail),
    };
    let mut gross =
        match gross_position_notional(request.portfolio, Some(&request.instrument.symbol)) {
            Ok(gross) => gross,
            Err(detail) => return Outcome::new(false, detail),
        };
    gross = gross.saturating_add(facts.contract_value_at(facts.resulting_qty, mark).abs());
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
///
/// Has the same cap and mark guards as [`gross_leverage_cap`].
fn net_leverage_cap(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let limit = request.policy.max_net_leverage;
    if let Some(detail) = invalid_cap("net", limit) {
        return Outcome::new(false, detail);
    }
    let equity = request.portfolio.equity_usd;
    if equity <= Decimal::ZERO {
        return Outcome::new(
            false,
            format!(
                "Net leverage undefined: equity ${} is not positive.",
                decimal_to_fixed(equity, 2)
            ),
        );
    }
    // B-56: the order's instrument counts at its resulting signed quantity
    // valued at the quote's price, the same valuation as the gross cap (D-052),
    // so a limit order cannot understate the net exposure either.
    let mark = match order_mark(request) {
        Ok(mark) => mark,
        Err(detail) => return Outcome::new(false, detail),
    };
    let others = match signed_position_notional(request.portfolio, Some(&request.instrument.symbol))
    {
        Ok(net) => net,
        Err(detail) => return Outcome::new(false, detail),
    };
    let net = others
        .saturating_add(facts.contract_value_at(facts.resulting_qty, mark))
        .abs();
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

/// Why a policy leverage cap cannot be trusted, or `None` when it is a
/// positive finite number.
///
/// `ratio <= limit` passes for any exposure when `limit` is `+inf` (a silent
/// bypass) and is meaningless for `NaN`, zero or a negative cap, so those
/// block instead.
fn invalid_cap(name: &str, limit: f64) -> Option<String> {
    if limit.is_finite() && limit > 0.0 {
        None
    } else {
        Some(format!(
            "{name} leverage cap {} is not a positive finite number",
            number_to_string(limit)
        ))
    }
}

/// `PERP_MARGIN`: a perpetual order needs `opening notional /
/// instrument.max_leverage` of initial margin, covered by equity that is not
/// already locked.
///
/// Only the margin this order adds is compared, because margin already held for
/// an open position is part of [`PortfolioState::locked_margin_usd`]. The
/// opening notional is the part that adds risk: a flip is charged for its
/// excess over the book's position and a pure close is charged nothing (P0-2,
/// D-REM-7), and the figure carries the contract multiplier (P1-6). The rule
/// applies to perpetuals and dated futures (B-32) and is absent for every
/// non-margined instrument.
fn perp_margin(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Option<Outcome> {
    if !is_margined_contract(request.instrument.instrument_type) {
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
    let required = facts
        .opening_notional
        .checked_div(leverage)
        .unwrap_or(Decimal::MAX);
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
/// The buffer includes its own boundary: a clearance of exactly
/// [`LIQUIDATION_BUFFER_PCT`] blocks, and only a strictly larger one passes.
/// passes, and a clearance below it blocks.
///
/// The estimate is the isolated-margin formula at
/// [`MAINTENANCE_MARGIN_RATIO`] and the instrument's maximum leverage, applied
/// to the post-trade average entry. The mark is the request's reference price,
/// the same price every other check values the order at. The rule is absent for
/// a non-margined instrument and for an order that leaves the instrument flat.
fn liquidation_distance(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Option<Outcome> {
    if !is_margined_contract(request.instrument.instrument_type) {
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
    let maintenance = MAINTENANCE_MARGIN;
    let long = facts.resulting_qty > Decimal::ZERO;
    // Each step is checked: a saturated value would pass or fail on a number
    // that is not the liquidation estimate (B-58 (g)).
    let factor = if long {
        // Long: liquidation sits below entry by (1/L - mmr).
        Decimal::ONE
            .checked_sub(inverse_leverage)
            .and_then(|value| value.checked_add(maintenance))
    } else {
        // Short: liquidation sits above entry by (1/L - mmr).
        Decimal::ONE
            .checked_add(inverse_leverage)
            .and_then(|value| value.checked_sub(maintenance))
    };
    let entry = post_trade_entry(request, facts);
    let Some(liquidation) = factor.and_then(|factor| entry.checked_mul(factor)) else {
        return Some(Outcome::new(false, LIQUIDATION_OUT_OF_RANGE));
    };
    // Signed clearance between the mark and the liquidation price, as a
    // percentage of the mark, and always in the direction that hurts: a long
    // must sit above its liquidation price, a short below it. Taking the
    // absolute value here would call a position that is *already* past
    // liquidation far from it, because the mark being far on the wrong side
    // yields a large positive magnitude.
    let clearance = if long {
        mark.checked_sub(liquidation)
    } else {
        liquidation.checked_sub(mark)
    };
    // `mark` is positive: checked above.
    let Some(clearance_pct) = clearance
        .and_then(|value| value.checked_mul(Decimal::ONE_HUNDRED))
        .and_then(|value| value.checked_div(mark))
    else {
        return Some(Outcome::new(false, LIQUIDATION_OUT_OF_RANGE));
    };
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
    Some(Outcome::new(
        // Strictly greater: a clearance equal to the buffer is *within* it,
        // so the order blocks. Err strict at a risk boundary.
        clearance_f64 > LIQUIDATION_BUFFER_PCT,
        detail,
    ))
}

/// `qty × mark` for one position, or the reason its exposure is undefined.
///
/// A non-positive mark is refused: valuing the position at zero (or inverting
/// the sign of a short) would silently understate gross and net exposure and
/// could admit an over-levered order.
fn position_notional(position: &Position) -> Result<Decimal, String> {
    let mark = position.mark_price.amount();
    if mark <= Decimal::ZERO {
        return Err(format!(
            "exposure undefined: {} mark ${}",
            position.symbol,
            decimal_to_fixed(mark, 2)
        ));
    }
    Ok(position.qty.amount().saturating_mul(mark))
}

/// `Σ |qty × mark|` over the open positions, in USD, skipping `exclude` when it
/// is given (the order's own instrument, which the caller values separately).
///
/// The request carries no instrument metadata for these rows, so they are
/// valued at their own mark without a contract multiplier; the order's own
/// instrument — the only one whose multiplier the request knows — is added by
/// the caller through [`OrderFacts::contract_value_at`], which does apply it
/// (P1-6). Every registry instrument carries a multiplier of one today.
///
/// # Errors
///
/// The detail of the first counted position whose mark is not positive; see
/// [`position_notional`].
fn gross_position_notional(
    portfolio: &PortfolioState,
    exclude: Option<&str>,
) -> Result<Decimal, String> {
    let mut total = Decimal::ZERO;
    for position in &portfolio.positions {
        if exclude == Some(position.symbol.as_str()) {
            continue;
        }
        total = total.saturating_add(position_notional(position)?.abs());
    }
    Ok(total)
}

/// The quote's price for the order's instrument, which values the instrument's
/// exposure after the fill (B-34).
///
/// # Errors
///
/// The detail when the quote carries no positive price: the post-trade exposure
/// is then undefined, and valuing it at zero would admit any size.
fn order_mark(request: &PreTradeRequest<'_>) -> Result<Decimal, String> {
    match request.quote.price {
        Some(price) if price.is_positive() => Ok(price.amount()),
        _ => Err(format!(
            "exposure undefined: {} has no positive quote price",
            request.instrument.symbol
        )),
    }
}

/// `Σ qty × mark` over every open position, in USD; negative when net short.
///
/// # Errors
///
/// The detail of the first position whose mark is not positive; see
/// [`position_notional`].
fn signed_position_notional(
    portfolio: &PortfolioState,
    exclude: Option<&str>,
) -> Result<Decimal, String> {
    let mut total = Decimal::ZERO;
    for position in &portfolio.positions {
        if exclude == Some(position.symbol.as_str()) {
            continue;
        }
        total = total.saturating_add(position_notional(position)?);
    }
    Ok(total)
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
    let Some(average) = account_average_entry(request, facts) else {
        return order_price;
    };
    if sign(facts.resulting_qty) != sign(facts.current_qty) {
        // Flipped through zero: the new leg starts at the order price.
        return order_price;
    }
    let delta = facts.resulting_qty.saturating_sub(facts.current_qty);
    if sign(delta) != sign(facts.current_qty) {
        // Reducing: the average entry does not move.
        return average;
    }
    let held = facts.current_qty.abs().saturating_mul(average);
    let added = delta.abs().saturating_mul(order_price);
    held.saturating_add(added)
        .checked_div(facts.resulting_qty.abs())
        .unwrap_or(order_price)
}

/// The account's average entry in the instrument: the signed cost basis of every
/// book's row over the aggregate signed quantity. For one row this is that
/// row's average exactly. `None` when the account holds no row for the
/// instrument, or when the aggregate quantity is zero.
fn account_average_entry(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Option<Decimal> {
    let mut found = false;
    let mut cost = Decimal::ZERO;
    for position in request
        .portfolio
        .positions
        .iter()
        .filter(|position| position.symbol == request.instrument.symbol)
    {
        found = true;
        cost = cost.saturating_add(
            position
                .qty
                .amount()
                .saturating_mul(position.avg_entry_price.amount()),
        );
    }
    if !found {
        return None;
    }
    cost.checked_div(facts.current_qty)
}

/// Whether an instrument is a margined contract: a perpetual or a dated
/// future. Both are margined and liquidatable the same way (B-32).
fn is_margined_contract(instrument_type: InstrumentType) -> bool {
    matches!(
        instrument_type,
        InstrumentType::Perpetual | InstrumentType::Futures
    )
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use ap_core::enums::OperationalMode;
    use ap_core::money::{Price, Qty};
    use ap_core::types::{PortfolioState, Position};
    use jiff::Timestamp;
    use rust_decimal::Decimal;
    use rust_decimal::prelude::FromPrimitive;

    use super::{
        LIQUIDATION_BUFFER_PCT, MAINTENANCE_MARGIN, MAINTENANCE_MARGIN_RATIO,
        gross_position_notional, number_to_string, signed_position_notional,
    };

    fn position(symbol: &str, qty: i64, mark: i64) -> Position {
        Position {
            symbol: symbol.to_owned(),
            qty: Qty::new(Decimal::from(qty)).expect("qty"),
            avg_entry_price: Price::new(Decimal::from(mark)).expect("price"),
            mark_price: Price::new(Decimal::from(mark)).expect("price"),
            market_value_usd: Decimal::ZERO,
            unrealized_pnl_usd: Decimal::ZERO,
            unrealized_pnl_pct: 0.0,
            realized_pnl_usd: Decimal::ZERO,
            fees_paid_usd: Decimal::ZERO,
            stop_loss_price: None,
            take_profit_price: None,
            bot_id: None,
            opened_at: Timestamp::from_millisecond(0).expect("timestamp"),
            updated_at: Timestamp::from_millisecond(0).expect("timestamp"),
        }
    }

    fn portfolio(positions: Vec<Position>) -> PortfolioState {
        PortfolioState {
            mode: OperationalMode::Paper,
            starting_capital_usd: Decimal::from(100_000_u32),
            net_deposits_usd: Decimal::from(100_000_u32),
            cash_balance_usd: Decimal::from(100_000_u32),
            locked_margin_usd: Decimal::ZERO,
            equity_usd: Decimal::from(100_000_u32),
            realized_pnl_usd: Decimal::ZERO,
            unrealized_pnl_usd: Decimal::ZERO,
            total_fees_usd: Decimal::ZERO,
            peak_equity_usd: Decimal::from(100_000_u32),
            drawdown_pct: 0.0,
            daily_start_equity_usd: Decimal::from(100_000_u32),
            daily_pnl_pct: 0.0,
            leverage: 0.0,
            positions,
            equity_history: Vec::new(),
            attribution: Vec::new(),
            open_orders_count: 0,
            filled_orders_count: 0,
            updated_at: Timestamp::from_millisecond(0).expect("timestamp"),
        }
    }

    #[test]
    fn calibration_ratios_are_exact_decimals() {
        assert_eq!(MAINTENANCE_MARGIN, Decimal::new(5, 3));
        assert_eq!(
            Decimal::from_f64(MAINTENANCE_MARGIN_RATIO),
            Some(MAINTENANCE_MARGIN),
            "the f64 constant must convert to the exact decimal constant"
        );
        assert_eq!(number_to_string(LIQUIDATION_BUFFER_PCT), "5");
    }

    #[test]
    fn gross_notional_always_covers_net_notional() {
        // A deterministic sweep over signed quantities and positive marks:
        // 200 books of three legs. `gross >= |net|` and `gross >= 0` must hold
        // for every book, including books whose legs cancel.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut step = |modulus: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % modulus
        };
        for _ in 0..200 {
            let mut legs = Vec::with_capacity(3);
            for _ in 0..3 {
                let magnitude = i64::try_from(step(50)).expect("bound") + 1;
                let qty = if step(2) == 1 { -magnitude } else { magnitude };
                let mark = i64::try_from(step(100_000)).expect("bound") + 1;
                legs.push(position("X/USD", qty, mark));
            }
            let book = portfolio(legs);
            let gross = gross_position_notional(&book, None).expect("positive marks");
            let net = signed_position_notional(&book, None).expect("positive marks");
            assert!(gross >= Decimal::ZERO, "gross {gross} is negative");
            assert!(gross >= net.abs(), "gross {gross} < |net {net}|");
        }
    }
}
