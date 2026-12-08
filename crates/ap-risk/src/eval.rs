//! The pre-trade evaluator, compat mode.
//!
//! [`evaluate_pre_trade`] ports `evaluatePreTradeRisk` from
//! `lib/engine/risk.ts`: the same 16 rules, in the same order, present under
//! the same conditions, with detail text that matches every golden case byte
//! for byte. It reads no clock and no calendar; both arrive in
//! [`EvalContext`].
//!
//! # Arithmetic
//!
//! Notional, fee, slippage, required cash and quantities are exact
//! [`Decimal`]s. Fee and slippage are [`PAPER_FEE_BPS`] and
//! [`PAPER_SLIPPAGE_BPS`] basis points of the notional. The reference computes
//! these in binary doubles, so its returned estimates can carry noise
//! (`1.7999999999999998` for `1.8`); this port returns the exact value.
//!
//! Every operation saturates at the `Decimal` range instead of panicking, so
//! the evaluator is total. A saturated notional is about `7.9e28`, which fails
//! the notional and capital checks: overflow fails closed.
//!
//! Percentages and policy ratios stay `f64`, as they are in `ap-core`. The
//! projected concentration is computed exactly in `Decimal` and converted to
//! `f64` once, to compare it with the `f64` policy limit. The quote age is a
//! duration, computed like the reference from whole milliseconds.
//!
//! # Intentional divergences from the reference
//!
//! - **Risk-reducing test is exact.** The reference treats an order as
//!   risk-reducing when `|qty| <= |position| + 1e-9`, an epsilon that absorbs
//!   binary-float noise. Decimal quantities carry no such noise, so this port
//!   compares `|qty| <= |position|` exactly. A reduce-only order larger than
//!   the position by less than `1e-9` is therefore not risk-reducing here.
//! - **Short test is exact.** For the same reason, the reference's
//!   `resultingQty < -1e-9` is `resulting_qty < 0` here, so a residual short
//!   smaller than `1e-9` is still a short.
//!
//! - **Comparisons are exact where the reference compares doubles.** A value
//!   within one unit in the last place of a limit can therefore fall on the
//!   other side: `qty 0.416666666666666667 @ 60000` is exactly
//!   `25000.00000000000002` here (over a `25000` limit, so blocked), while the
//!   reference's `25000.0` passes. The excess is about `2e-11` USD, and no
//!   golden case is within 10 % of a limit, so all 200 still match.
//! - **Amounts are printed from exact decimals.** The reference prints a
//!   binary-double product, which can straddle a cent: `0.7 @ 60000.05` is
//!   exactly `42000.035` here (`$42000.04`), while the reference computes
//!   `42000.034999999996` (`$42000.03`). The check verdict is the same; only
//!   the printed cent differs.
//!
//! Neither changes any of the 200 golden cases.
//!
//! # Structure
//!
//! Facts derived from the order (position, resulting quantity, estimates) are
//! computed once in `OrderFacts`; each rule is one function that returns its
//! pass flag and detail. The corrected mode (P5-T05) and budgets and
//! kill-switch levels (P5-T06) are expected to swap or add rule functions
//! rather than rewrite this sequence.

use ap_core::enums::{FeedStatus, OrderSide};
use ap_core::types::{RiskCheckItem, RiskEvaluation};
use rust_decimal::Decimal;

use crate::blackout::compat_window_minutes;
use crate::compat_fmt::{
    decimal_to_f64, decimal_to_fixed, decimal_to_string, feed_status_name, instrument_type_name,
    number_to_string, provider_name, to_fixed,
};
use crate::input::{EvalContext, PreTradeRequest, RequestedMode};
use crate::rules::RiskRule;

/// Simulated taker fee, in basis points of notional (0.04 %).
pub const PAPER_FEE_BPS: u32 = 4;

/// Simulated market slippage, in basis points of notional (0.03 %).
pub const PAPER_SLIPPAGE_BPS: u32 = 3;

/// Decimal scale of one basis point (`1 bp = 10^-4`).
const BASIS_POINT_SCALE: u32 = 4;

/// Feed statuses the reference accepts as healthy.
const HEALTHY_FEEDS: [FeedStatus; 3] = [FeedStatus::Live, FeedStatus::Delayed, FeedStatus::Testnet];

/// Runs the 16 reference pre-trade checks against one order.
///
/// Rules run in this order; the conditions are the reference's:
///
/// 1. `LIVE_EXECUTION_LOCK`
/// 2. `GLOBAL_KILL_SWITCH`
/// 3. `REDUCE_ONLY_GUARD` when the policy freezes new positions or is in
///    reduce-only mode; otherwise `REDUCE_ONLY_FLAG` when the order is
///    flagged reduce-only; otherwise neither
/// 4. `ECONOMIC_BLACKOUT_WINDOW` only when the policy enables it
/// 5. `INSTRUMENT_ELIGIBILITY`
/// 6. `ORDER_PARAMETERS`
/// 7. `DATA_FRESHNESS`
/// 8. `SPREAD_THRESHOLD` only when a spread is known
/// 9. `MAX_ORDER_NOTIONAL`
/// 10. only when the order is not risk-reducing: `AVAILABLE_CAPITAL`,
///     `LEVERAGE_AND_SHORT_POLICY`, `POSITION_CONCENTRATION`,
///     `MAX_OPEN_POSITIONS`, `DAILY_LOSS_BREAKER`, `MAX_DRAWDOWN_BREAKER`
///
/// `approved` is `true` exactly when no check failed. Each failed check adds
/// `"RULE: detail"` to `blocked_reasons`, in order. `evaluated_at` is
/// `context.now`.
#[must_use]
pub fn evaluate_pre_trade(request: &PreTradeRequest<'_>, context: &EvalContext) -> RiskEvaluation {
    let facts = OrderFacts::new(request);
    let mut log = CheckLog::default();

    log.record(RiskRule::LiveExecutionLock, live_execution_lock(request));
    log.record(
        RiskRule::GlobalKillSwitch,
        global_kill_switch(request, &facts),
    );
    if request.policy.freeze_new_positions || request.policy.reduce_only_mode {
        log.record(RiskRule::ReduceOnlyGuard, reduce_only_guard(&facts));
    } else if request.reduce_only {
        log.record(RiskRule::ReduceOnlyFlag, reduce_only_flag(&facts));
    }
    if request.policy.blackout_window_enabled {
        log.record(
            RiskRule::EconomicBlackoutWindow,
            economic_blackout_window(request, context, &facts),
        );
    }
    log.record(
        RiskRule::InstrumentEligibility,
        instrument_eligibility(request),
    );
    log.record(RiskRule::OrderParameters, order_parameters(request));
    log.record(RiskRule::DataFreshness, data_freshness(request, context));
    if let Some(spread_bps) = request.spread_bps {
        log.record(
            RiskRule::SpreadThreshold,
            spread_threshold(request, spread_bps),
        );
    }
    log.record(
        RiskRule::MaxOrderNotional,
        max_order_notional(request, &facts),
    );
    if !facts.risk_reducing {
        log.record(
            RiskRule::AvailableCapital,
            available_capital(request, &facts),
        );
        log.record(
            RiskRule::LeverageAndShortPolicy,
            leverage_and_short_policy(request, &facts),
        );
        log.record(
            RiskRule::PositionConcentration,
            position_concentration(request, &facts),
        );
        log.record(
            RiskRule::MaxOpenPositions,
            max_open_positions(request, &facts),
        );
        log.record(RiskRule::DailyLossBreaker, daily_loss_breaker(request));
        log.record(RiskRule::MaxDrawdownBreaker, max_drawdown_breaker(request));
    }

    log.finish(&facts, context)
}

/// The pass flag and detail text of one rule.
///
/// Shared with [`crate::corrected`], which rebuilds two rules and appends four
/// more without changing the compat sequence.
pub(crate) struct Outcome {
    pub(crate) passed: bool,
    pub(crate) detail: String,
}

impl Outcome {
    pub(crate) fn new(passed: bool, detail: impl Into<String>) -> Self {
        Self {
            passed,
            detail: detail.into(),
        }
    }
}

/// Accumulates checks and blocked reasons in evaluation order.
#[derive(Default)]
struct CheckLog {
    checks: Vec<RiskCheckItem>,
    blocked_reasons: Vec<String>,
}

impl CheckLog {
    /// Ports the reference's `addCheck`.
    fn record(&mut self, rule: RiskRule, outcome: Outcome) {
        if !outcome.passed {
            self.blocked_reasons
                .push(format!("{rule}: {}", outcome.detail));
        }
        self.checks.push(RiskCheckItem {
            rule: rule.as_str().to_owned(),
            passed: outcome.passed,
            detail: outcome.detail,
        });
    }

    fn finish(self, facts: &OrderFacts, context: &EvalContext) -> RiskEvaluation {
        RiskEvaluation {
            approved: self.blocked_reasons.is_empty(),
            blocked_reasons: self.blocked_reasons,
            checks: self.checks,
            estimated_notional_usd: facts.notional.normalize(),
            estimated_fee_usd: facts.fee.normalize(),
            estimated_slippage_usd: facts.slippage.normalize(),
            evaluated_at: context.now,
        }
    }
}

/// Values derived once from the order and the current position.
///
/// Shared by [`crate::evaluate_pre_trade`], [`crate::evaluate_corrected`] and
/// [`crate::kill_switch`], so every caller agrees on what "risk reducing" and
/// "notional" mean. Build one with [`OrderFacts::new`]; the fields are read by
/// the crate's evaluators.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrderFacts {
    /// Signed quantity already held in the instrument, zero when flat.
    pub(crate) current_qty: Decimal,
    /// Signed quantity after the order fills.
    pub(crate) resulting_qty: Decimal,
    /// Whether the order strictly reduces an existing position.
    pub(crate) risk_reducing: bool,
    /// `|qty * order_price|`, in USD.
    pub(crate) notional: Decimal,
    /// Estimated fee, in USD.
    fee: Decimal,
    /// Estimated slippage, in USD.
    slippage: Decimal,
}

impl OrderFacts {
    /// Derives the facts of one order against the portfolio it would change.
    #[must_use]
    pub fn new(request: &PreTradeRequest<'_>) -> Self {
        let qty = request.qty.amount();
        // The projection emits one row per (book, symbol). The account's position
        // is the sum of those rows, so a symbol held in two books is one exposure.
        let current_qty = request
            .portfolio
            .positions
            .iter()
            .filter(|position| position.symbol == request.instrument.symbol)
            .fold(Decimal::ZERO, |total, position| {
                total.saturating_add(position.qty.amount())
            });
        let signed_delta = if request.side == OrderSide::Buy {
            qty
        } else {
            -qty
        };
        let resulting_qty = current_qty.saturating_add(signed_delta);
        // Exact: see the module docs on the reference's 1e-9 epsilon.
        let risk_reducing = !current_qty.is_zero()
            && sign(signed_delta) == -sign(current_qty)
            && qty.abs() <= current_qty.abs();

        let notional = qty.saturating_mul(request.order_price.amount()).abs();
        Self {
            current_qty,
            resulting_qty,
            risk_reducing,
            notional,
            fee: basis_points_of(notional, PAPER_FEE_BPS),
            slippage: basis_points_of(notional, PAPER_SLIPPAGE_BPS),
        }
    }
}

/// `Math.sign` for a decimal: `-1`, `0` or `1`.
pub(crate) fn sign(value: Decimal) -> i8 {
    if value.is_zero() {
        0
    } else if value.is_sign_negative() {
        -1
    } else {
        1
    }
}

/// `amount * bps / 10_000`, exactly.
fn basis_points_of(amount: Decimal, bps: u32) -> Decimal {
    amount.saturating_mul(Decimal::new(i64::from(bps), BASIS_POINT_SCALE))
}

/// 1. Real-money execution stays hard-locked.
fn live_execution_lock(request: &PreTradeRequest<'_>) -> Outcome {
    let paper = request.requested_mode == RequestedMode::Paper;
    let detail = if paper {
        "Paper execution mode active (real funds isolated)."
    } else {
        "Real-money live execution is hard-locked."
    };
    Outcome::new(paper || !request.policy.live_trading_locked, detail)
}

/// 2. The kill switch blocks everything except a reduce-only close.
fn global_kill_switch(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let permitted_close = request.reduce_only && facts.risk_reducing;
    if !request.policy.kill_switch_active {
        return Outcome::new(true, "Kill switch disarmed.");
    }
    if permitted_close {
        Outcome::new(true, "Kill switch active — risk-reducing close permitted.")
    } else {
        Outcome::new(
            false,
            "GLOBAL KILL SWITCH ACTIVE — all new risk-increasing orders blocked.",
        )
    }
}

/// 3. Freeze-new-positions or reduce-only mode admits only reducing orders.
fn reduce_only_guard(facts: &OrderFacts) -> Outcome {
    let detail = if facts.risk_reducing {
        "Order strictly reduces existing position."
    } else {
        "Portfolio is in Freeze-New-Positions / Reduce-Only mode."
    };
    Outcome::new(facts.risk_reducing, detail)
}

/// 3. A reduce-only order must reduce an open position.
fn reduce_only_flag(facts: &OrderFacts) -> Outcome {
    let detail = if facts.risk_reducing {
        "Reduce-only order reduces open position."
    } else {
        "Reduce-only specified, but no matching opposite position exists to reduce."
    };
    Outcome::new(facts.risk_reducing, detail)
}

/// 3b. New risk is blocked around a high-impact macro release.
///
/// The printed `±{window}m` is the policy's window
/// ([`compat_window_minutes`]), because the reference's
/// `evaluateBlackoutWindow` returns the unclamped window it was handed and
/// clamps only the match. Taking it from the policy also means a status built
/// for another policy cannot change the text.
fn economic_blackout_window(
    request: &PreTradeRequest<'_>,
    context: &EvalContext,
    facts: &OrderFacts,
) -> Outcome {
    let status = &context.blackout;
    let window = compat_window_minutes(request.policy);
    let blocked = status.active && !facts.risk_reducing;
    let detail = match status.active_event_title.as_deref() {
        Some(title) if blocked => format!(
            "Macro blackout active (±{window}m around {title}). Reduce-only exits still allowed."
        ),
        _ => format!("Macro blackout armed (±{window}m); no active high-impact release right now."),
    };
    Outcome::new(!blocked, detail)
}

/// 4. The instrument must be tradable in paper mode.
fn instrument_eligibility(request: &PreTradeRequest<'_>) -> Outcome {
    let instrument = request.instrument;
    let symbol = &instrument.symbol;
    let kind = instrument_type_name(instrument.instrument_type);
    if instrument.tradable_in_paper {
        Outcome::new(
            true,
            format!("{symbol} ({kind}) eligible for paper execution."),
        )
    } else {
        let note = instrument.tradable_note.as_deref().unwrap_or_default();
        Outcome::new(false, format!("{symbol} is a non-tradable {kind}. {note}"))
    }
}

/// 5. Quantity and reference price must be positive.
///
/// The reference also requires both to be finite; a `Decimal` always is.
fn order_parameters(request: &PreTradeRequest<'_>) -> Outcome {
    let valid = request.qty.is_positive() && request.order_price.is_positive();
    if valid {
        let qty = decimal_to_string(request.qty.amount());
        let price = decimal_to_string(request.order_price.amount());
        Outcome::new(true, format!("Qty {qty} @ {price}"))
    } else {
        Outcome::new(
            false,
            "Order quantity and reference price must be finite positive numbers.",
        )
    }
}

/// 6. The quote must come from a healthy feed, have a price, and be fresh.
fn data_freshness(request: &PreTradeRequest<'_>, context: &EvalContext) -> Outcome {
    let quote = request.quote;
    let policy = request.policy;
    let age_seconds = quote_age_seconds(context, quote.received_at.as_millisecond());
    let healthy = HEALTHY_FEEDS.contains(&quote.status)
        && quote.price.is_some()
        && age_seconds <= f64::from(policy.max_data_age_seconds);
    let status = feed_status_name(quote.status);
    if healthy {
        let provider = provider_name(quote.provider);
        let age = to_fixed(age_seconds, 1);
        let max_age = policy.max_data_age_seconds;
        Outcome::new(
            true,
            format!("{provider} {status} ({age}s old <= {max_age}s)"),
        )
    } else {
        let age = to_fixed(age_seconds, 0);
        Outcome::new(
            false,
            format!("Stale or disconnected market feed ({status}, age {age}s)."),
        )
    }
}

/// `max(0, (now - received_at) / 1000)` in seconds, from whole milliseconds
/// like the reference's `Date.now()`.
#[allow(clippy::cast_precision_loss)] // JavaScript holds the same integer as a double.
fn quote_age_seconds(context: &EvalContext, received_at_ms: i64) -> f64 {
    let age_ms = context.now.as_millisecond().saturating_sub(received_at_ms);
    if age_ms <= 0 {
        0.0
    } else {
        age_ms as f64 / 1000.0
    }
}

/// 7. The quoted spread must be within the policy limit.
fn spread_threshold(request: &PreTradeRequest<'_>, spread_bps: f64) -> Outcome {
    let max_spread = request.policy.max_spread_bps;
    let spread = to_fixed(spread_bps, 1);
    let max = number_to_string(max_spread);
    Outcome::new(
        spread_bps <= max_spread,
        format!("Spread {spread} bps (max {max} bps)"),
    )
}

/// 8. The notional must be within the policy limit unless the order reduces.
fn max_order_notional(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let limit = request.policy.max_order_notional_usd;
    let notional = decimal_to_fixed(facts.notional, 2);
    let max = decimal_to_fixed(limit, 2);
    Outcome::new(
        facts.risk_reducing || facts.notional <= limit,
        format!("Notional ${notional} (max ${max})"),
    )
}

/// 9. A buy must be covered by cash for the notional plus the fee.
fn available_capital(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let cash_balance = request.portfolio.cash_balance_usd;
    let required_cash = facts.notional.saturating_add(facts.fee);
    let cash_ok = request.side != OrderSide::Buy || cash_balance >= required_cash;
    let cash = decimal_to_fixed(cash_balance, 2);
    let required = decimal_to_fixed(required_cash, 2);
    let detail = if cash_ok {
        format!("Cash ${cash} >= required ${required}")
    } else {
        format!("Insufficient cash: available ${cash}, required ${required}")
    };
    Outcome::new(cash_ok, detail)
}

/// 9. Under the default 1x policy the order must not leave a short.
fn leverage_and_short_policy(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let short_allowed = request.policy.max_leverage > 1.0;
    // Exact: see the module docs on the reference's -1e-9 epsilon.
    if facts.resulting_qty < Decimal::ZERO {
        Outcome::new(
            short_allowed,
            "Short selling / leverage is disabled by default risk policy (maxLeverage = 1x).",
        )
    } else {
        let resulting = decimal_to_fixed(facts.resulting_qty, 4);
        Outcome::new(
            true,
            format!("Resulting qty {resulting} complies with 1x unlevered cash policy."),
        )
    }
}

/// 10. The resulting position must stay within the concentration limit.
fn position_concentration(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let equity = request.portfolio.equity_usd;
    let max_pct = request.policy.max_position_concentration_pct;
    let concentration = if equity > Decimal::ZERO {
        facts
            .resulting_qty
            .saturating_mul(request.order_price.amount())
            .abs()
            .saturating_mul(Decimal::ONE_HUNDRED)
            .checked_div(equity)
            .unwrap_or(Decimal::MAX)
    } else {
        Decimal::ONE_HUNDRED
    };
    let concentration_pct = decimal_to_f64(concentration);
    let shown = to_fixed(concentration_pct, 1);
    let max = number_to_string(max_pct);
    Outcome::new(
        concentration_pct <= max_pct,
        format!("Projected concentration {shown}% (max {max}%)"),
    )
}

/// 11. Opening a new position must not exceed the open-position limit.
fn max_open_positions(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let limit = request.policy.max_open_positions;
    let opens_new_position = facts.current_qty.is_zero() && !facts.resulting_qty.is_zero();
    // Count symbols, not rows: a symbol held in two books is one open position.
    let open_symbols = request
        .portfolio
        .positions
        .iter()
        .map(|position| position.symbol.as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let projected = open_symbols.saturating_add(usize::from(opens_new_position));
    let within = projected <= usize::try_from(limit).unwrap_or(usize::MAX);
    Outcome::new(within, format!("Open positions {projected}/{limit}"))
}

/// 12. The daily loss circuit breaker.
fn daily_loss_breaker(request: &PreTradeRequest<'_>) -> Outcome {
    let daily_pnl_pct = request.portfolio.daily_pnl_pct;
    let max_loss_pct = request.policy.max_daily_loss_pct;
    let pnl = to_fixed(daily_pnl_pct, 2);
    let limit = number_to_string(max_loss_pct);
    Outcome::new(
        -daily_pnl_pct < max_loss_pct,
        format!("Daily PnL {pnl}% (limit -{limit}%)"),
    )
}

/// 12. The account drawdown circuit breaker.
fn max_drawdown_breaker(request: &PreTradeRequest<'_>) -> Outcome {
    let drawdown_pct = request.portfolio.drawdown_pct;
    let max_drawdown_pct = request.policy.max_account_drawdown_pct;
    let drawdown = to_fixed(drawdown_pct, 2);
    let limit = number_to_string(max_drawdown_pct);
    Outcome::new(
        drawdown_pct < max_drawdown_pct,
        format!("Account drawdown {drawdown}% (limit {limit}%)"),
    )
}
