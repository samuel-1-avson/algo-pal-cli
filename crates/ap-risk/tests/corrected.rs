//! Behaviour tests for the corrected pre-trade evaluator (P5-T05).
//!
//! Each correction has a passing and a blocking case: the unconditional live
//! lock, the short policy flag, the gross and net leverage caps, perpetual
//! initial margin and liquidation distance. Two tests also pin the contract
//! that the corrected mode leaves every check it does not replace identical to
//! compat mode.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_core::enums::OrderSide;
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::KillSwitchLevel;
use ap_core::money::{Price, Qty};
use ap_core::types::{
    Instrument, MarketQuote, PortfolioState, Position, RiskCheckItem, RiskEvaluation, RiskPolicy,
};
use ap_risk::{
    BlackoutStatus, EvalContext, KillSwitchAction, KillSwitchOutcome, OrderFacts, PreTradeRequest,
    RequestedMode, RiskRule, evaluate_corrected, evaluate_pre_trade, kill_switch,
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::json;

/// 2026-01-01T00:00:00Z, the exporter's frozen clock.
const FROZEN_NOW_MS: i64 = 1_767_225_600_000;

/// Rules that only corrected mode emits, in evaluation order.
const CORRECTED_RULES: [RiskRule; 4] = [
    RiskRule::GrossLeverageCap,
    RiskRule::NetLeverageCap,
    RiskRule::PerpMargin,
    RiskRule::LiquidationDistance,
];

/// Rules only a budget context emits.
const BUDGET_RULES: [RiskRule; 4] = [
    RiskRule::BudgetNotional,
    RiskRule::BudgetOrdersPerDay,
    RiskRule::BudgetLossPerDay,
    RiskRule::BudgetExpired,
];

fn at(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).unwrap()
}

fn qty(text: &str) -> Qty {
    text.parse().unwrap()
}

fn price(text: &str) -> Price {
    text.parse().unwrap()
}

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

fn instrument(symbol: &str) -> Instrument {
    InstrumentRegistry::load()
        .unwrap()
        .get(symbol)
        .unwrap()
        .clone()
}

/// The instrument with a different maximum leverage, which the registry keeps
/// conservative at 1x for every market.
fn levered(symbol: &str, leverage: f64) -> Instrument {
    let mut instrument = instrument(symbol);
    instrument.max_leverage = leverage;
    instrument
}

/// A healthy quote for `symbol` at `price`.
fn quote(symbol: &str, price: i64, instrument_type: &str) -> MarketQuote {
    serde_json::from_value(json!({
        "ask": price + 1, "assetClass": "CRYPTO", "bid": price - 1, "change24h": 0,
        "changePct24h": 0.0, "dataQualityScore": 99, "exchange": "Hyperliquid",
        "fundingRate": 0.0001, "high24h": price, "instrumentType": instrument_type,
        "latencyMs": 10, "low24h": price, "name": symbol, "openInterest": 500_000,
        "prevClose": price, "price": price, "provider": "HYPERLIQUID",
        "receivedAt": FROZEN_NOW_MS, "sessionState": "OPEN_24_7", "status": "LIVE",
        "symbol": symbol, "timestamp": FROZEN_NOW_MS, "tradableInPaper": true,
        "volume24h": 1_000_000_000_u64
    }))
    .unwrap()
}

/// A flat $100k paper account.
fn flat_portfolio() -> PortfolioState {
    serde_json::from_value(json!({
        "attribution": [], "cashBalanceUsd": 100_000, "dailyPnlPct": 0,
        "dailyStartEquityUsd": 100_000, "drawdownPct": 0, "equityHistory": [],
        "equityUsd": 100_000, "filledOrdersCount": 0, "leverage": 0, "lockedMarginUsd": 0,
        "mode": "PAPER", "netDepositsUsd": 100_000, "openOrdersCount": 0,
        "peakEquityUsd": 100_000, "positions": [], "realizedPnlUsd": 0,
        "startingCapitalUsd": 100_000, "totalFeesUsd": 0, "unrealizedPnlUsd": 0,
        "updatedAt": FROZEN_NOW_MS
    }))
    .unwrap()
}

/// An open position with an explicit signed quantity, mark and average entry.
fn position(symbol: &str, qty: &str, mark: i64, avg_entry: i64) -> Position {
    serde_json::from_value(json!({
        "avgEntryPrice": avg_entry, "feesPaidUsd": 0, "markPrice": mark,
        "marketValueUsd": 0, "openedAt": FROZEN_NOW_MS - 86_400_000, "qty": qty,
        "realizedPnlUsd": 0, "symbol": symbol, "unrealizedPnlPct": 0,
        "unrealizedPnlUsd": 0, "updatedAt": FROZEN_NOW_MS
    }))
    .unwrap()
}

/// A $100k account holding `positions`.
fn holding(positions: Vec<Position>) -> PortfolioState {
    PortfolioState {
        positions,
        ..flat_portfolio()
    }
}

/// One order plus everything it is evaluated against; defaults to a 0.1 BTC
/// paper buy at 60 000 against a flat account and the default policy.
struct Scenario {
    instrument: Instrument,
    quote: MarketQuote,
    portfolio: PortfolioState,
    policy: RiskPolicy,
    side: OrderSide,
    qty: Qty,
    order_price: Price,
    spread_bps: Option<f64>,
    reduce_only: bool,
    requested_mode: RequestedMode,
    now: Timestamp,
}

impl Scenario {
    fn btc_buy() -> Self {
        Self {
            instrument: instrument("BTC/USD"),
            quote: quote("BTC/USD", 60_000, "PERPETUAL"),
            portfolio: flat_portfolio(),
            policy: RiskPolicy::default(),
            side: OrderSide::Buy,
            qty: qty("0.1"),
            order_price: price("60000"),
            spread_bps: Some(1.5),
            reduce_only: false,
            requested_mode: RequestedMode::Paper,
            now: at(FROZEN_NOW_MS),
        }
    }

    fn request(&self) -> PreTradeRequest<'_> {
        PreTradeRequest {
            instrument: &self.instrument,
            quote: &self.quote,
            portfolio: &self.portfolio,
            policy: &self.policy,
            side: self.side,
            qty: self.qty,
            order_price: self.order_price,
            spread_bps: self.spread_bps,
            reduce_only: self.reduce_only,
            requested_mode: self.requested_mode,
        }
    }

    fn context(&self) -> EvalContext {
        let blackout = BlackoutStatus::for_policy(&self.policy, self.now, &[]);
        EvalContext::new(self.now, blackout)
    }

    fn evaluate(&self) -> RiskEvaluation {
        let request = self.request();
        evaluate_corrected(&request, &self.context())
    }

    fn evaluate_compat(&self) -> RiskEvaluation {
        let request = self.request();
        evaluate_pre_trade(&request, &self.context())
    }
}

fn find(evaluation: &RiskEvaluation, rule: RiskRule) -> Option<&RiskCheckItem> {
    evaluation
        .checks
        .iter()
        .find(|item| item.rule == rule.as_str())
}

fn check(evaluation: &RiskEvaluation, rule: RiskRule) -> &RiskCheckItem {
    find(evaluation, rule).unwrap_or_else(|| panic!("{rule} missing from {evaluation:#?}"))
}

fn rules(evaluation: &RiskEvaluation) -> Vec<&str> {
    evaluation
        .checks
        .iter()
        .map(|item| item.rule.as_str())
        .collect()
}

/// Asserts that `rule` passes for `passing` and blocks for `blocking`, and
/// that the block is reflected in `approved` and `blocked_reasons`.
fn assert_boundary(rule: RiskRule, passing: &Scenario, blocking: &Scenario) {
    let pass = passing.evaluate();
    assert!(check(&pass, rule).passed, "{rule} should pass: {pass:#?}");

    let block = blocking.evaluate();
    let item = check(&block, rule);
    assert!(!item.passed, "{rule} should block: {block:#?}");
    assert!(!block.approved, "{rule} blocked but the order was approved");
    let reason = format!("{rule}: {}", item.detail);
    assert!(
        block.blocked_reasons.contains(&reason),
        "{reason:?} missing from {:?}",
        block.blocked_reasons
    );
}

/// The raw kill-switch decision for a scenario at `level`.
fn decide(scenario: &Scenario, level: KillSwitchLevel) -> KillSwitchOutcome {
    let request = scenario.request();
    let facts = OrderFacts::new(&request);
    kill_switch(level, &request, &facts)
}

/// A $100k account long 1 BTC, selling 0.4: a strictly reducing close.
fn reducing_close(policy: RiskPolicy, reduce_only: bool) -> Scenario {
    Scenario {
        policy,
        portfolio: holding(vec![position("BTC/USD", "1", 60_000, 60_000)]),
        side: OrderSide::Sell,
        qty: qty("0.4"),
        reduce_only,
        ..Scenario::btc_buy()
    }
}

/// A policy with one kill-switch level and the compat boolean disarmed.
fn level_policy(level: KillSwitchLevel) -> RiskPolicy {
    RiskPolicy {
        kill_switch_level: Some(level),
        ..RiskPolicy::default()
    }
}

#[test]
fn baseline_perpetual_buy_approved_with_the_corrected_rule_set() {
    let evaluation = Scenario::btc_buy().evaluate();
    assert!(evaluation.approved, "{evaluation:#?}");
    assert!(evaluation.blocked_reasons.is_empty());
    assert_eq!(
        rules(&evaluation),
        [
            "LIVE_EXECUTION_LOCK",
            "GLOBAL_KILL_SWITCH",
            "INSTRUMENT_ELIGIBILITY",
            "ORDER_PARAMETERS",
            "DATA_FRESHNESS",
            "SPREAD_THRESHOLD",
            "MAX_ORDER_NOTIONAL",
            "AVAILABLE_CAPITAL",
            "LEVERAGE_AND_SHORT_POLICY",
            "GROSS_LEVERAGE_CAP",
            "NET_LEVERAGE_CAP",
            "PERP_MARGIN",
            "LIQUIDATION_DISTANCE",
            "POSITION_CONCENTRATION",
            "MAX_OPEN_POSITIONS",
            "DAILY_LOSS_BREAKER",
            "MAX_DRAWDOWN_BREAKER",
        ]
    );
    assert_eq!(
        check(&evaluation, RiskRule::GrossLeverageCap).detail,
        "Gross exposure $6000.00 is 0.06x equity (max 1x)"
    );
    assert_eq!(
        check(&evaluation, RiskRule::NetLeverageCap).detail,
        "Net exposure $6000.00 is 0.06x equity (max 1x)"
    );
    assert_eq!(
        check(&evaluation, RiskRule::PerpMargin).detail,
        "Initial margin $6000.00 <= free margin $100000.00"
    );
    assert_eq!(
        check(&evaluation, RiskRule::LiquidationDistance).detail,
        "Long mark $60000.00 is 99.50% above estimated liquidation $300.00 (buffer 5%)"
    );
    // The estimates are unchanged: corrected mode only edits checks.
    assert_eq!(evaluation.estimated_notional_usd, dec("6000"));
    assert_eq!(evaluation.estimated_fee_usd, dec("2.4"));
}

#[test]
fn corrected_mode_leaves_every_untouched_compat_check_identical() {
    let scenario = Scenario::btc_buy();
    let compat = scenario.evaluate_compat();
    let corrected = scenario.evaluate();

    let replaced = |rule: &str| {
        rule == RiskRule::LiveExecutionLock.as_str()
            || rule == RiskRule::LeverageAndShortPolicy.as_str()
            || CORRECTED_RULES
                .iter()
                .any(|new_rule| rule == new_rule.as_str())
    };
    let untouched_compat: Vec<&RiskCheckItem> = compat
        .checks
        .iter()
        .filter(|item| !replaced(&item.rule))
        .collect();
    let untouched_corrected: Vec<&RiskCheckItem> = corrected
        .checks
        .iter()
        .filter(|item| !replaced(&item.rule))
        .collect();
    assert_eq!(untouched_compat, untouched_corrected);

    // And compat still emits only its reference subset, never the new rules.
    assert_eq!(compat.checks.len(), 13, "{compat:#?}");
    for rule in CORRECTED_RULES {
        assert!(find(&compat, rule).is_none(), "compat mode emitted {rule}");
    }
}

#[test]
fn a_live_request_is_blocked_even_when_the_policy_is_unlocked() {
    let unlocked = RiskPolicy {
        live_trading_locked: false,
        ..RiskPolicy::default()
    };
    let paper = Scenario {
        policy: unlocked.clone(),
        ..Scenario::btc_buy()
    };
    let live = Scenario {
        policy: unlocked,
        requested_mode: RequestedMode::Live,
        ..Scenario::btc_buy()
    };
    assert_boundary(RiskRule::LiveExecutionLock, &paper, &live);
    assert_eq!(
        check(&live.evaluate(), RiskRule::LiveExecutionLock).detail,
        "Real-money live execution is disabled in this build; paper mode only."
    );
    assert_eq!(
        check(&paper.evaluate(), RiskRule::LiveExecutionLock).detail,
        "Paper execution mode active; real-money execution is disabled in this build."
    );
    // Compat still trusts the flag; the corrected mode is the stricter one.
    assert!(
        live.evaluate_compat().approved,
        "compat mode should still admit an unlocked live request"
    );
}

#[test]
fn shorting_needs_the_policy_flag_not_leverage() {
    // A naked sell, with leverage above 1x: the reference's short toggle would
    // approve it, the corrected policy must not.
    let blocked = Scenario {
        policy: RiskPolicy {
            max_leverage: 5.0,
            allow_shorting: false,
            ..RiskPolicy::default()
        },
        side: OrderSide::Sell,
        ..Scenario::btc_buy()
    };
    let evaluation = blocked.evaluate();
    let item = check(&evaluation, RiskRule::LeverageAndShortPolicy);
    assert!(!item.passed, "{evaluation:#?}");
    assert_eq!(
        item.detail,
        "Resulting qty -0.1000 opens a short, which the policy forbids (allowShorting = false)."
    );
    assert!(!evaluation.approved);
    assert!(
        blocked.evaluate_compat().approved,
        "compat mode should still approve a short when maxLeverage > 1"
    );

    // The flag alone admits the short, even at 1x leverage: max_leverage is no
    // longer consulted.
    let allowed = Scenario {
        policy: RiskPolicy {
            max_leverage: 1.0,
            allow_shorting: true,
            ..RiskPolicy::default()
        },
        ..blocked
    };
    let evaluation = allowed.evaluate();
    assert!(evaluation.approved, "{evaluation:#?}");
    assert_eq!(
        check(&evaluation, RiskRule::LeverageAndShortPolicy).detail,
        "Resulting qty -0.1000 is a short permitted by policy (allowShorting = true)."
    );
}

#[test]
fn hedged_book_passes_the_net_cap_and_fails_the_gross_cap() {
    // Long 1 BTC and short 20 ETH at the same $60k notional: net is flat, gross
    // is 1.2x equity. The order adds 0.001 BTC ($60).
    let hedged = holding(vec![
        position("BTC/USD", "1", 60_000, 60_000),
        position("ETH/USD", "-20", 3_000, 3_000),
    ]);
    let scenario = Scenario {
        portfolio: hedged,
        policy: RiskPolicy {
            max_gross_leverage: 1.0,
            max_net_leverage: 1.0,
            max_position_concentration_pct: 1_000.0,
            ..RiskPolicy::default()
        },
        qty: qty("0.001"),
        ..Scenario::btc_buy()
    };
    let evaluation = scenario.evaluate();
    assert!(!evaluation.approved);
    assert_eq!(
        check(&evaluation, RiskRule::GrossLeverageCap).detail,
        "Gross exposure $120060.00 is 1.20x equity (max 1x)"
    );
    assert_eq!(
        check(&evaluation, RiskRule::NetLeverageCap).detail,
        "Net exposure $60.00 is 0.00x equity (max 1x)"
    );
    assert!(check(&evaluation, RiskRule::NetLeverageCap).passed);
    assert!(!check(&evaluation, RiskRule::GrossLeverageCap).passed);
    assert_eq!(
        evaluation.blocked_reasons,
        ["GROSS_LEVERAGE_CAP: Gross exposure $120060.00 is 1.20x equity (max 1x)"]
    );
}

#[test]
fn an_unhedged_book_fails_the_net_cap_even_when_gross_is_wide() {
    // 2 BTC long: net and gross are both $120k, but the gross limit is raised
    // so only the net cap can be the failing rule.
    let long = holding(vec![position("BTC/USD", "2", 60_000, 60_000)]);
    let scenario = Scenario {
        portfolio: long,
        policy: RiskPolicy {
            max_gross_leverage: 5.0,
            max_net_leverage: 1.0,
            max_position_concentration_pct: 1_000.0,
            ..RiskPolicy::default()
        },
        qty: qty("0.001"),
        ..Scenario::btc_buy()
    };
    let evaluation = scenario.evaluate();
    assert!(check(&evaluation, RiskRule::GrossLeverageCap).passed);
    assert!(!check(&evaluation, RiskRule::NetLeverageCap).passed);
    assert_eq!(
        check(&evaluation, RiskRule::NetLeverageCap).detail,
        "Net exposure $120060.00 is 1.20x equity (max 1x)"
    );
}

#[test]
fn leverage_caps_block_when_equity_is_not_positive() {
    let scenario = Scenario {
        portfolio: PortfolioState {
            equity_usd: Decimal::ZERO,
            ..flat_portfolio()
        },
        ..Scenario::btc_buy()
    };
    let evaluation = scenario.evaluate();
    assert_eq!(
        check(&evaluation, RiskRule::GrossLeverageCap).detail,
        "Gross leverage undefined: equity $0.00 is not positive."
    );
    assert_eq!(
        check(&evaluation, RiskRule::NetLeverageCap).detail,
        "Net leverage undefined: equity $0.00 is not positive."
    );
    assert!(!check(&evaluation, RiskRule::GrossLeverageCap).passed);
    assert!(!check(&evaluation, RiskRule::NetLeverageCap).passed);
}

#[test]
fn perp_margin_passes_exactly_at_the_free_margin_limit() {
    // 0.1 BTC at 60 000 is a $6 000 notional; at 1x that is $6 000 of margin.
    let with_locked = |locked: &str| Scenario {
        portfolio: PortfolioState {
            locked_margin_usd: dec(locked),
            ..flat_portfolio()
        },
        ..Scenario::btc_buy()
    };
    let exactly = with_locked("94000");
    let short_by_a_cent = with_locked("94000.01");
    assert_boundary(RiskRule::PerpMargin, &exactly, &short_by_a_cent);
    assert_eq!(
        check(&exactly.evaluate(), RiskRule::PerpMargin).detail,
        "Initial margin $6000.00 <= free margin $6000.00"
    );
    assert_eq!(
        check(&short_by_a_cent.evaluate(), RiskRule::PerpMargin).detail,
        "Initial margin $6000.00 exceeds free margin $5999.99"
    );
}

#[test]
fn perp_margin_scales_with_the_instrument_leverage() {
    let scenario = Scenario {
        instrument: levered("BTC/USD", 20.0),
        ..Scenario::btc_buy()
    };
    assert_eq!(
        check(&scenario.evaluate(), RiskRule::PerpMargin).detail,
        "Initial margin $300.00 <= free margin $100000.00"
    );
}

#[test]
fn liquidation_distance_blocks_inside_the_buffer_and_passes_outside() {
    // At 10x the long liquidates 9.5 % below the mark: outside the 5 % buffer.
    let safe = Scenario {
        instrument: levered("BTC/USD", 10.0),
        ..Scenario::btc_buy()
    };
    // At 20x it liquidates 4.5 % below: inside the buffer.
    let close_to_liquidation = Scenario {
        instrument: levered("BTC/USD", 20.0),
        ..Scenario::btc_buy()
    };
    assert_boundary(RiskRule::LiquidationDistance, &safe, &close_to_liquidation);
    assert_eq!(
        check(&safe.evaluate(), RiskRule::LiquidationDistance).detail,
        "Long mark $60000.00 is 9.50% above estimated liquidation $54300.00 (buffer 5%)"
    );
    assert_eq!(
        check(
            &close_to_liquidation.evaluate(),
            RiskRule::LiquidationDistance
        )
        .detail,
        "Long mark $60000.00 is 4.50% above estimated liquidation $57300.00 (buffer 5%)"
    );
}

#[test]
fn liquidation_distance_uses_the_blended_entry_of_the_post_trade_position() {
    // Long 1 BTC at 50 000, buying 0.1 more at 60 000: the blended entry is
    // (1*50000 + 0.1*60000)/1.1 = 50909.0909...; at 10x the liquidation price
    // is 50909.0909 * 0.905 = 46072.7272..., which is 23.2 % below the mark.
    let scenario = Scenario {
        instrument: levered("BTC/USD", 10.0),
        portfolio: holding(vec![position("BTC/USD", "1", 60_000, 50_000)]),
        policy: RiskPolicy {
            max_position_concentration_pct: 1_000.0,
            ..RiskPolicy::default()
        },
        ..Scenario::btc_buy()
    };
    let evaluation = scenario.evaluate();
    let item = check(&evaluation, RiskRule::LiquidationDistance);
    assert!(item.passed, "{item:#?}");
    assert_eq!(
        item.detail,
        "Long mark $60000.00 is 23.21% above estimated liquidation $46072.73 (buffer 5%)"
    );
}

#[test]
fn a_long_already_past_liquidation_is_blocked_not_measured_by_absolute_distance() {
    // Entry 60 000 at 10x liquidates at 54 300. A mark of 50 000 is below it:
    // the position is already past liquidation, even though |mark - liq| is a
    // large 7.9 % of the mark. An absolute distance would pass this.
    let scenario = Scenario {
        instrument: levered("BTC/USD", 10.0),
        portfolio: holding(vec![position("BTC/USD", "1", 60_000, 60_000)]),
        policy: RiskPolicy {
            max_position_concentration_pct: 1_000.0,
            max_gross_leverage: 100.0,
            max_net_leverage: 100.0,
            ..RiskPolicy::default()
        },
        order_price: price("50000"),
        qty: qty("0.1"),
        ..Scenario::btc_buy()
    };
    let evaluation = scenario.evaluate();
    let item = check(&evaluation, RiskRule::LiquidationDistance);
    assert!(!item.passed, "already past liquidation: {item:#?}");
    assert!(
        item.detail
            .contains("is past the estimated liquidation price"),
        "{}",
        item.detail
    );
}

#[test]
fn a_short_already_past_liquidation_is_blocked() {
    // Short 1 BTC at 60 000 at 10x liquidates at 65 700. A mark of 70 000 is
    // above it, so the position is past liquidation.
    let scenario = Scenario {
        instrument: levered("BTC/USD", 10.0),
        portfolio: holding(vec![position("BTC/USD", "-1", 60_000, 60_000)]),
        policy: RiskPolicy {
            max_position_concentration_pct: 1_000.0,
            max_gross_leverage: 100.0,
            max_net_leverage: 100.0,
            allow_shorting: true,
            ..RiskPolicy::default()
        },
        side: OrderSide::Sell,
        order_price: price("70000"),
        qty: qty("0.1"),
        ..Scenario::btc_buy()
    };
    let evaluation = scenario.evaluate();
    let item = check(&evaluation, RiskRule::LiquidationDistance);
    assert!(!item.passed, "already past liquidation: {item:#?}");
}

#[test]
fn perp_margin_and_liquidation_are_absent_for_a_spot_instrument() {
    let scenario = Scenario {
        instrument: instrument("PAXG/USD"),
        quote: quote("PAXG/USD", 2_400, "SPOT"),
        qty: qty("1"),
        order_price: price("2400"),
        ..Scenario::btc_buy()
    };
    let evaluation = scenario.evaluate();
    assert!(evaluation.approved, "{evaluation:#?}");
    assert!(
        find(&evaluation, RiskRule::PerpMargin).is_none(),
        "spot orders carry no perp margin rule"
    );
    assert!(
        find(&evaluation, RiskRule::LiquidationDistance).is_none(),
        "spot orders cannot be liquidated"
    );
    // The leverage caps still run: they are not instrument specific.
    assert!(check(&evaluation, RiskRule::GrossLeverageCap).passed);
    assert!(check(&evaluation, RiskRule::NetLeverageCap).passed);
}

#[test]
fn a_risk_reducing_order_is_exempt_from_the_corrected_rules() {
    let close = Scenario {
        portfolio: holding(vec![position("BTC/USD", "1", 60_000, 60_000)]),
        side: OrderSide::Sell,
        qty: qty("0.4"),
        ..Scenario::btc_buy()
    };
    let evaluation = close.evaluate();
    assert!(evaluation.approved, "{evaluation:#?}");
    assert_eq!(
        rules(&evaluation),
        [
            "LIVE_EXECUTION_LOCK",
            "GLOBAL_KILL_SWITCH",
            "INSTRUMENT_ELIGIBILITY",
            "ORDER_PARAMETERS",
            "DATA_FRESHNESS",
            "SPREAD_THRESHOLD",
            "MAX_ORDER_NOTIONAL",
        ]
    );
    for rule in CORRECTED_RULES {
        assert!(
            find(&evaluation, rule).is_none(),
            "{rule} ran on a risk-reducing order"
        );
    }
}

#[test]
fn a_close_to_flat_skips_liquidation_distance() {
    // A flat resulting position is only reachable through a risk-reducing
    // order, so this pins both the exemption and the flat guard.
    let close = Scenario {
        portfolio: holding(vec![position("BTC/USD", "0.1", 60_000, 60_000)]),
        side: OrderSide::Sell,
        qty: qty("0.1"),
        reduce_only: true,
        ..Scenario::btc_buy()
    };
    let evaluation = close.evaluate();
    assert!(
        find(&evaluation, RiskRule::LiquidationDistance).is_none(),
        "{evaluation:#?}"
    );
}

#[test]
fn a_non_positive_instrument_leverage_blocks_the_perp_rules() {
    let scenario = Scenario {
        instrument: levered("BTC/USD", 0.0),
        ..Scenario::btc_buy()
    };
    let evaluation = scenario.evaluate();
    assert_eq!(
        check(&evaluation, RiskRule::PerpMargin).detail,
        "Initial margin undefined: instrument leverage 0 is not positive."
    );
    assert_eq!(
        check(&evaluation, RiskRule::LiquidationDistance).detail,
        "Liquidation price undefined: instrument leverage 0 is not positive."
    );
    assert!(!evaluation.approved);
}

#[test]
fn halt_new_blocks_new_risk_and_allows_a_strictly_reducing_close() {
    let opening = Scenario {
        policy: level_policy(KillSwitchLevel::HaltNew),
        ..Scenario::btc_buy()
    };
    let evaluation = opening.evaluate();
    let item = check(&evaluation, RiskRule::GlobalKillSwitch);
    assert!(!item.passed, "{evaluation:#?}");
    assert!(item.detail.starts_with("HALT_NEW:"), "{}", item.detail);
    assert!(item.detail.contains("not risk-reducing"), "{}", item.detail);
    assert!(!evaluation.approved);
    // The rule id is unchanged, so there is exactly one kill-switch row.
    assert_eq!(
        evaluation
            .checks
            .iter()
            .filter(|check| check.rule == RiskRule::GlobalKillSwitch.as_str())
            .count(),
        1
    );

    let close = reducing_close(level_policy(KillSwitchLevel::HaltNew), true);
    let evaluation = close.evaluate();
    assert!(evaluation.approved, "{evaluation:#?}");
    let item = check(&evaluation, RiskRule::GlobalKillSwitch);
    assert!(item.passed);
    assert!(item.detail.starts_with("HALT_NEW:"), "{}", item.detail);
    assert!(item.detail.contains("strictly reduces"), "{}", item.detail);

    // The level keys on the risk direction, not the reduce-only flag. A sell
    // that strictly reduces the position de-risks the book even unflagged, so
    // HALT_NEW permits it; the compat boolean only ever admitted a flagged
    // reduce-only close.
    let unflagged = reducing_close(level_policy(KillSwitchLevel::HaltNew), false);
    let evaluation = unflagged.evaluate();
    assert!(evaluation.approved, "{evaluation:#?}");
    assert!(check(&evaluation, RiskRule::GlobalKillSwitch).passed);
}

#[test]
fn flatten_blocks_new_risk_and_requests_a_market_flatten() {
    let opening = Scenario {
        policy: level_policy(KillSwitchLevel::Flatten),
        ..Scenario::btc_buy()
    };
    let evaluation = opening.evaluate();
    let item = check(&evaluation, RiskRule::GlobalKillSwitch);
    assert!(!item.passed, "{evaluation:#?}");
    assert!(item.detail.starts_with("FLATTEN:"), "{}", item.detail);
    assert!(!evaluation.approved);

    let decision = decide(&opening, KillSwitchLevel::Flatten);
    assert!(!decision.passed);
    assert!(decision.flatten, "FLATTEN must ask for a market flatten");
    assert!(!decision.cancel_all);
    assert!(!decision.disconnect);
    assert_eq!(decision.action, KillSwitchAction::FlattenThenBlock);

    // A strictly reducing close is permitted, and the engine must still close
    // everything that remains.
    let close = reducing_close(level_policy(KillSwitchLevel::Flatten), true);
    let decision = decide(&close, KillSwitchLevel::Flatten);
    assert!(
        decision.passed,
        "a reducing close is permitted under FLATTEN"
    );
    assert!(decision.flatten, "the remaining book still gets flattened");
    assert_eq!(decision.action, KillSwitchAction::FlattenThenBlock);
    assert!(close.evaluate().approved);
}

#[test]
fn disconnect_blocks_even_a_reduce_only_close_and_stops_the_sessions() {
    let close = reducing_close(level_policy(KillSwitchLevel::Disconnect), true);
    let evaluation = close.evaluate();
    let item = check(&evaluation, RiskRule::GlobalKillSwitch);
    assert!(!item.passed, "{evaluation:#?}");
    assert!(item.detail.starts_with("DISCONNECT:"), "{}", item.detail);
    assert!(
        item.detail.contains("including a strictly reducing close"),
        "{}",
        item.detail
    );
    assert!(!evaluation.approved);

    let decision = decide(&close, KillSwitchLevel::Disconnect);
    assert!(!decision.passed, "a stopped venue cannot fill a close");
    assert!(decision.cancel_all);
    assert!(decision.disconnect);
    assert!(!decision.flatten);
    assert_eq!(decision.action, KillSwitchAction::DisconnectAll);
}

#[test]
fn a_configured_level_is_authoritative_over_the_compat_boolean() {
    // The boolean is armed but the level is HALT_NEW and the order is a
    // strictly reducing close without the reduce-only flag: compat blocks it,
    // the level permits it.
    let close = reducing_close(
        RiskPolicy {
            kill_switch_active: true,
            ..level_policy(KillSwitchLevel::HaltNew)
        },
        false,
    );
    assert!(check(&close.evaluate(), RiskRule::GlobalKillSwitch).passed);
    assert!(
        !check(&close.evaluate_compat(), RiskRule::GlobalKillSwitch).passed,
        "compat mode must keep reading the boolean"
    );

    // The boolean is disarmed but the level is FLATTEN: compat approves the
    // new order, the level blocks it.
    let opening = Scenario {
        policy: level_policy(KillSwitchLevel::Flatten),
        ..Scenario::btc_buy()
    };
    assert!(!opening.evaluate().approved);
    assert!(opening.evaluate_compat().approved);
}

#[test]
fn no_configured_level_falls_back_to_the_compat_boolean() {
    let armed = Scenario {
        policy: RiskPolicy {
            kill_switch_active: true,
            kill_switch_level: None,
            ..RiskPolicy::default()
        },
        ..Scenario::btc_buy()
    };
    let corrected = armed.evaluate();
    let item = check(&corrected, RiskRule::GlobalKillSwitch);
    assert!(!item.passed);
    assert_eq!(
        item.detail,
        "GLOBAL KILL SWITCH ACTIVE — all new risk-increasing orders blocked."
    );
    assert_eq!(
        check(&armed.evaluate_compat(), RiskRule::GlobalKillSwitch),
        item
    );
}

#[test]
fn compat_ignores_the_level_and_never_emits_budget_rules() {
    let scenario = Scenario {
        policy: RiskPolicy {
            kill_switch_active: false,
            ..level_policy(KillSwitchLevel::Disconnect)
        },
        ..Scenario::btc_buy()
    };
    let compat = scenario.evaluate_compat();
    assert!(compat.approved, "compat must ignore the level: {compat:#?}");
    assert!(check(&compat, RiskRule::GlobalKillSwitch).passed);
    for rule in BUDGET_RULES {
        assert!(find(&compat, rule).is_none(), "compat emitted {rule}");
    }
    // Plain corrected evaluation carries no budget rows either; they exist
    // only when a budget context is supplied.
    let corrected = scenario.evaluate();
    for rule in BUDGET_RULES {
        assert!(find(&corrected, rule).is_none(), "corrected emitted {rule}");
    }
    // But the configured DISCONNECT level still governs corrected mode.
    assert!(!corrected.approved);
}
