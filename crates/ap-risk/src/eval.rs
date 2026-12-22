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
//! - **The risk-reducing test is book-scoped (P0-2, D-REM-5).** The reference
//!   has one portfolio and agrees with this port. A lab request names the book
//!   it comes from ([`PreTradeRequest::book_position_qty`]), and the reducing
//!   verdict, the short verdict, the freeze/blackout exits and the reduce-only
//!   check all read that book's own position. Account-wide netting survives
//!   only in the account-level exposure caps. In the 200 golden cases the
//!   replay passes the account net as the book position (the frozen reference
//!   models a single book), so every verdict is unchanged; the one visible
//!   difference is that a reduce-only order from a flat book now fails
//!   `REDUCE_ONLY_NO_POSITION` instead of the reference's `REDUCE_ONLY_FLAG`.
//!
//! - **Notional includes the contract multiplier (P1-6).** The reference
//!   ignores `Instrument::contract_multiplier`; every order notional, exposure
//!   and initial-margin figure here is `qty × price × contract_multiplier`.
//!   All registry instruments carry a multiplier of one today, so no golden
//!   case moves.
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
//!
//! # Book scope: who is taking the risk (P0-2)
//!
//! Every rule that decides *whether an order adds risk* reads the submitting
//! book's own signed position, [`PreTradeRequest::book_position_qty`]:
//! `REDUCE_ONLY_FLAG`, `REDUCE_ONLY_NO_POSITION`,
//! `REDUCE_ONLY_EXCEEDS_POSITION`, `REDUCE_ONLY_GUARD` (freeze / reduce-only
//! mode), `ECONOMIC_BLACKOUT_WINDOW`, `GLOBAL_KILL_SWITCH` and the corrected
//! kill-switch levels, `LEVERAGE_AND_SHORT_POLICY`, and the decision to skip
//! the exposure and budget blocks. Risk exemptions follow the book that would
//! take the risk: a flat BOT selling into MANUAL's long is opening a short in
//! its own book, and it is checked as one.
//!
//! Account-wide netting is still correct — and still used — for the caps that
//! belong to the account rather than a book: `POSITION_CONCENTRATION`,
//! `MAX_OPEN_POSITIONS`, `GROSS_LEVERAGE_CAP` and `NET_LEVERAGE_CAP` value the
//! post-trade account, and `AVAILABLE_CAPITAL` and `PERP_MARGIN` draw on
//! account cash and equity. Those read `current_qty` / `resulting_qty`, which
//! are the sum over every `(book, symbol)` row.
//!
//! A flip is split, not exempted: the first `min(qty, |book position|)` of an
//! order that closes a position is the reducing part, and the remainder — the
//! part that would carry the book through zero — is the opening part.
//! `MAX_ORDER_NOTIONAL`, `AVAILABLE_CAPITAL` and `PERP_MARGIN` are applied to
//! the opening part only, so a flip is charged for exactly the risk it adds
//! (D-REM-7).
//!
//! # Contract multiplier (P1-6)
//!
//! `qty × price × contract_multiplier` is computed in exactly one place,
//! [`contract_value`], and every notional, exposure and margin figure in both
//! evaluators goes through it. `Instrument::contract_multiplier` is an `f64`
//! in `ap-core`; it is converted once, checkedly, to an exact `Decimal`, and an
//! instrument whose multiplier is not finite and strictly positive fails
//! `ORDER_PARAMETERS` rather than producing a verdict valued at a made-up
//! amount.

use ap_core::enums::{FeedStatus, OrderSide};
use ap_core::types::{RiskCheckItem, RiskEvaluation};
use rust_decimal::Decimal;
use rust_decimal::prelude::FromPrimitive;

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
        record_reduce_only(&mut log, &facts);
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
    log.record(RiskRule::OrderParameters, order_parameters(request, &facts));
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
/// [`crate::kill_switch`], so every caller agrees on what "risk reducing",
/// "opening" and "notional" mean. Build one with [`OrderFacts::new`]; the
/// fields are read by the crate's evaluators.
///
/// Two positions are kept on purpose. `current_qty` and `resulting_qty` are the
/// account's, summed over every `(book, symbol)` row; `book_position_qty` and
/// `book_resulting_qty` are the submitting book's alone. The reducing verdict
/// is book-scoped (P0-2): risk exemptions belong to the book that takes the
/// risk. See the module docs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrderFacts {
    /// Account-wide signed quantity held in the instrument, zero when flat.
    pub(crate) current_qty: Decimal,
    /// The submitting book's signed quantity in the instrument, zero when it
    /// holds none (P0-2).
    pub(crate) book_position_qty: Decimal,
    /// Account-wide signed quantity after the order fills.
    pub(crate) resulting_qty: Decimal,
    /// The submitting book's signed quantity after the order fills.
    pub(crate) book_resulting_qty: Decimal,
    /// The part of the order that reduces the book's own position.
    pub(crate) reducing_qty: Decimal,
    /// The part of the order that adds risk to the book: everything beyond the
    /// reducing part, including the whole order when it does not reduce.
    pub(crate) opening_qty: Decimal,
    /// Whether the order strictly reduces the book's own position.
    pub(crate) risk_reducing: bool,
    /// `|qty × order_price × contract_multiplier|`, in USD.
    pub(crate) notional: Decimal,
    /// `|opening_qty × order_price × contract_multiplier|`, in USD: the
    /// notional this order adds, which is what the notional, capital and
    /// margin checks reserve (D-REM-7).
    pub(crate) opening_notional: Decimal,
    /// The instrument's contract multiplier as an exact decimal; `None` when
    /// it is not finite and strictly positive (P1-6).
    contract_multiplier: Option<Decimal>,
    /// Estimated fee, in USD.
    fee: Decimal,
    /// Estimated slippage, in USD.
    slippage: Decimal,
}

impl OrderFacts {
    /// Derives the facts of one order against the portfolio it would change.
    #[must_use]
    pub fn new(request: &PreTradeRequest<'_>) -> Self {
        // A `Qty` is signed, so a short order can arrive negative; the order's
        // size is its magnitude, and `ORDER_PARAMETERS` blocks a non-positive
        // order before any verdict rests on it.
        let qty = request.qty.amount().abs();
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
        // The book that submitted the order owns only its own row (P0-2).
        let book_position_qty = request.book_position_qty.amount();
        let signed_delta = if request.side == OrderSide::Buy {
            qty
        } else {
            -qty
        };
        let resulting_qty = current_qty.saturating_add(signed_delta);
        let book_resulting_qty = book_position_qty.saturating_add(signed_delta);
        // Exact: see the module docs on the reference's 1e-9 epsilon. The
        // reducing part is the overlap with the book's own position, in the
        // direction that shrinks it; everything else opens risk.
        let reducing_qty = reducing_part(book_position_qty, signed_delta, qty);
        let opening_qty = qty.saturating_sub(reducing_qty);
        let risk_reducing = !reducing_qty.is_zero() && opening_qty.is_zero();

        let contract_multiplier = exact_contract_multiplier(request.instrument.contract_multiplier);
        let notional = contract_value(qty, request.order_price.amount(), contract_multiplier).abs();
        let opening_notional = contract_value(
            opening_qty,
            request.order_price.amount(),
            contract_multiplier,
        )
        .abs();
        Self {
            current_qty,
            book_position_qty,
            resulting_qty,
            book_resulting_qty,
            reducing_qty,
            opening_qty,
            risk_reducing,
            notional,
            opening_notional,
            contract_multiplier,
            fee: basis_points_of(notional, PAPER_FEE_BPS),
            slippage: basis_points_of(notional, PAPER_SLIPPAGE_BPS),
        }
    }

    /// `qty × price × contract_multiplier`, signed, exactly (P1-6).
    ///
    /// The one multiplication every exposure and margin figure uses. It is
    /// signed so the net cap can add it to the other legs before taking the
    /// absolute value; callers that need a magnitude take `.abs()`.
    #[must_use]
    pub(crate) fn contract_value_at(&self, qty: Decimal, price: Decimal) -> Decimal {
        contract_value(qty, price, self.contract_multiplier)
    }
}

/// The part of `magnitude` that reduces `position`, in the opposite direction
/// and no larger than the position itself.
///
/// This is the book's own position, never the account net: a book that holds
/// nothing reduces nothing, whatever another book holds (P0-2).
fn reducing_part(position: Decimal, signed_delta: Decimal, magnitude: Decimal) -> Decimal {
    if position > Decimal::ZERO && signed_delta.is_sign_negative() {
        magnitude.min(position)
    } else if position < Decimal::ZERO && signed_delta.is_sign_positive() {
        magnitude.min(position.abs())
    } else {
        Decimal::ZERO
    }
}

/// `qty × price × contract_multiplier`, signed and saturating, exactly (P1-6).
///
/// `None` is an unusable multiplier: the order's value is then undefined, and
/// [`Decimal::MAX`] is returned so every cap, budget and capital check blocks
/// instead of passing a made-up amount. An overflow of the product saturates to
/// the same value for the same reason; see the module docs on arithmetic.
fn contract_value(qty: Decimal, price: Decimal, multiplier: Option<Decimal>) -> Decimal {
    let Some(multiplier) = multiplier else {
        return Decimal::MAX;
    };
    qty.saturating_mul(price).saturating_mul(multiplier)
}

/// The instrument's contract multiplier as an exact [`Decimal`], or `None` when
/// it cannot value an order (P1-6).
///
/// `Instrument::contract_multiplier` is an `f64` in `ap-core`, which this crate
/// must not change. The conversion is exact for every value the registry can
/// hold: `Decimal::from_f64` takes the shortest round-trip form, so `1.0`
/// becomes `1` and `0.1` becomes `0.1`. No money is computed in `f64` — the
/// conversion happens here, once, and every product above is decimal. A
/// multiplier that is not finite and strictly positive has no meaning, so it is
/// refused rather than coerced.
fn exact_contract_multiplier(multiplier: f64) -> Option<Decimal> {
    if !multiplier.is_finite() || multiplier <= 0.0 {
        return None;
    }
    let exact = Decimal::from_f64(multiplier)?;
    (exact > Decimal::ZERO).then_some(exact)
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

/// 3. A reduce-only order must reduce the book's own open position.
///
/// The verdict is book-scoped (P0-2): another book's position cannot cover it,
/// because the exemption a reducing order receives would then be granted to an
/// order that opens risk in this book. The three refusals are distinct because
/// they call for different fixes: the book holds nothing at all, the book holds
/// a position on the same side (there is nothing opposite to close), or the
/// order is larger than the position and its excess would flip the book.
fn record_reduce_only(log: &mut CheckLog, facts: &OrderFacts) {
    if facts.risk_reducing {
        log.record(
            RiskRule::ReduceOnlyFlag,
            Outcome::new(true, "Reduce-only order reduces open position."),
        );
    } else if facts.book_position_qty.is_zero() {
        log.record(
            RiskRule::ReduceOnlyNoPosition,
            Outcome::new(
                false,
                "Reduce-only specified, but the submitting book holds no position in the \
                 instrument to reduce.",
            ),
        );
    } else if sign(facts.book_resulting_qty) == sign(facts.book_position_qty) {
        log.record(
            RiskRule::ReduceOnlyFlag,
            Outcome::new(
                false,
                "Reduce-only specified, but no matching opposite position exists to reduce.",
            ),
        );
    } else {
        log.record(
            RiskRule::ReduceOnlyExceedsPosition,
            Outcome::new(
                false,
                format!(
                    "Reduce-only order exceeds the submitting book's {} position by {}; the \
                     excess is new risk, not a reduction.",
                    decimal_to_string(facts.book_position_qty.abs()),
                    decimal_to_string(facts.opening_qty)
                ),
            ),
        );
    }
}

/// 3b. New risk is blocked around a high-impact macro release.
///
/// The printed `±{window}m` is the policy's window
/// ([`compat_window_minutes`]), because the reference's
/// `evaluateBlackoutWindow` returns the unclamped window it was handed and
/// clamps only the match. Taking it from the policy also means a status built
/// for another policy cannot change the text.
///
/// The reference always has a calendar. Without one nobody knows whether a
/// release is near, so new risk is refused as if one were (F03).
fn economic_blackout_window(
    request: &PreTradeRequest<'_>,
    context: &EvalContext,
    facts: &OrderFacts,
) -> Outcome {
    let status = &context.blackout;
    let window = compat_window_minutes(request.policy);
    if let Some(why) = &status.unknown {
        let effect = if facts.risk_reducing {
            "This order only closes a position."
        } else {
            "Only orders that close a position pass."
        };
        return Outcome::new(
            facts.risk_reducing,
            format!("Macro blackout unknown (±{window}m): {why}. {effect}"),
        );
    }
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

/// 5. Quantity, reference price and contract multiplier must be usable.
///
/// The reference also requires the quantity and price to be finite; a `Decimal`
/// always is. The contract multiplier arrives as an `f64` and is the one input
/// that can be non-finite or non-positive, so it is checked here (P1-6): an
/// order whose unit has no contract size has no notional, and every later
/// figure would be invented. Failing this rule fails the evaluation.
fn order_parameters(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    if facts.contract_multiplier.is_none() {
        let multiplier = number_to_string(request.instrument.contract_multiplier);
        return Outcome::new(
            false,
            format!(
                "Contract multiplier {multiplier} of {} is not a positive finite number: the \
                 order's notional is undefined.",
                request.instrument.symbol
            ),
        );
    }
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

/// 8. The notional the order *adds* must be within the policy limit.
///
/// A pure close adds nothing and stays exempt, exactly as before. A flip is
/// charged for its opening part only, so the excess over the book's position is
/// what is capped (P0-2, D-REM-7). The detail prints the whole order's notional,
/// as the reference does, so a close still shows a notional above the limit.
fn max_order_notional(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let limit = request.policy.max_order_notional_usd;
    let notional = decimal_to_fixed(facts.notional, 2);
    let max = decimal_to_fixed(limit, 2);
    Outcome::new(
        facts.opening_notional <= limit,
        format!("Notional ${notional} (max ${max})"),
    )
}

/// 9. Cash must cover the initial margin this order reserves.
///
/// The figure is the same on both sides — the opening notional plus its fee,
/// valued with the contract multiplier — and it is reserved for whatever part
/// of the order opens risk: a long buy from flat, a short-opening sell, and the
/// leg of a flip that carries the book through zero (P1-6). A pure close
/// reserves nothing because it adds nothing.
fn available_capital(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let cash_balance = request.portfolio.cash_balance_usd;
    let fee = basis_points_of(facts.opening_notional, PAPER_FEE_BPS);
    let required_cash = facts.opening_notional.saturating_add(fee);
    let cash_ok = cash_balance >= required_cash;
    let cash = decimal_to_fixed(cash_balance, 2);
    let required = decimal_to_fixed(required_cash, 2);
    let detail = if cash_ok {
        format!("Cash ${cash} >= required ${required}")
    } else {
        format!("Insufficient cash: available ${cash}, required ${required}")
    };
    Outcome::new(cash_ok, detail)
}

/// 9. Under the default 1x policy the order must not leave the book short.
///
/// The short that matters is the submitting book's (P0-2): another book's long
/// must not hide this book opening one.
fn leverage_and_short_policy(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let short_allowed = request.policy.max_leverage > 1.0;
    // Exact: see the module docs on the reference's -1e-9 epsilon.
    if facts.book_resulting_qty < Decimal::ZERO {
        Outcome::new(
            short_allowed,
            "Short selling / leverage is disabled by default risk policy (maxLeverage = 1x).",
        )
    } else {
        let resulting = decimal_to_fixed(facts.book_resulting_qty, 4);
        Outcome::new(
            true,
            format!("Resulting qty {resulting} complies with 1x unlevered cash policy."),
        )
    }
}

/// 10. The resulting position must stay within the concentration limit.
///
/// Account-level, so the account's net position is the right measure, and
/// valued with the contract multiplier (P1-6).
fn position_concentration(request: &PreTradeRequest<'_>, facts: &OrderFacts) -> Outcome {
    let equity = request.portfolio.equity_usd;
    let max_pct = request.policy.max_position_concentration_pct;
    let concentration = if equity > Decimal::ZERO {
        facts
            .contract_value_at(facts.resulting_qty, request.order_price.amount())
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
