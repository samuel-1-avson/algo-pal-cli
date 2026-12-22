//! Behaviour tests for the compat pre-trade evaluator, beyond golden parity.
//!
//! Each of the 16 rules is driven to its boundary: the last passing value and
//! the first blocking one. The kill switch and the risk-reducing path have
//! their own tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_core::enums::{EconomicCountry, EventImpact, FeedStatus, OrderSide};
use ap_core::instruments::InstrumentRegistry;
use ap_core::money::{Price, Qty};
use ap_core::types::{
    EconomicEvent, Instrument, MarketQuote, PortfolioState, RiskCheckItem, RiskEvaluation,
    RiskPolicy,
};
use ap_risk::{
    BlackoutStatus, EvalContext, PAPER_FEE_BPS, PAPER_SLIPPAGE_BPS, PreTradeRequest, RequestedMode,
    RiskRule, evaluate_pre_trade,
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::json;

/// 2026-01-01T00:00:00Z, the exporter's frozen clock.
const FROZEN_NOW_MS: i64 = 1_767_225_600_000;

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

/// The exporter's BTC quote, received at the frozen clock.
fn btc_quote() -> MarketQuote {
    serde_json::from_value(json!({
        "ask": 60001, "assetClass": "CRYPTO", "bid": 59999, "change24h": 500,
        "changePct24h": 0.84, "dataQualityScore": 99, "exchange": "Hyperliquid",
        "fundingRate": 0.0001, "high24h": 61000, "instrumentType": "PERPETUAL",
        "latencyMs": 10, "low24h": 58000, "name": "Bitcoin Perpetual",
        "openInterest": 500_000, "prevClose": 59500, "price": 60000,
        "provider": "HYPERLIQUID", "receivedAt": FROZEN_NOW_MS, "sessionState": "OPEN_24_7",
        "status": "LIVE", "symbol": "BTC/USD", "timestamp": FROZEN_NOW_MS,
        "tradableInPaper": true, "volume24h": 1_000_000_000_u64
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

/// Adds an open position of `qty` in `symbol` marked at 60 000.
fn with_position(mut portfolio: PortfolioState, symbol: &str, qty: &str) -> PortfolioState {
    let position = serde_json::from_value(json!({
        "avgEntryPrice": 55000, "feesPaidUsd": 1.2, "markPrice": 60000,
        "marketValueUsd": 6000, "openedAt": FROZEN_NOW_MS - 86_400_000, "qty": qty,
        "realizedPnlUsd": 0, "symbol": symbol, "unrealizedPnlPct": 3.33,
        "unrealizedPnlUsd": 100, "updatedAt": FROZEN_NOW_MS
    }))
    .unwrap();
    portfolio.positions.push(position);
    portfolio
}

/// One order plus everything it is evaluated against; defaults to a
/// 0.1 BTC paper buy at 60 000 against a flat account and the default policy.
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
    blackout: Option<BlackoutStatus>,
    /// Override for the submitting book's own position. `None` means "these
    /// fixtures model one book", so the book holds the account's net position.
    book_position_qty: Option<Qty>,
}

impl Scenario {
    fn btc_buy() -> Self {
        Self {
            instrument: instrument("BTC/USD"),
            quote: btc_quote(),
            portfolio: flat_portfolio(),
            policy: RiskPolicy::default(),
            side: OrderSide::Buy,
            qty: qty("0.1"),
            order_price: price("60000"),
            spread_bps: Some(1.5),
            reduce_only: false,
            requested_mode: RequestedMode::Paper,
            now: at(FROZEN_NOW_MS),
            blackout: None,
            book_position_qty: None,
        }
    }

    /// A reduce-only sell of `close` BTC against a `held` BTC long.
    fn btc_close(held: &str, close: &str) -> Self {
        Self {
            portfolio: with_position(flat_portfolio(), "BTC/USD", held),
            side: OrderSide::Sell,
            qty: qty(close),
            reduce_only: true,
            ..Self::btc_buy()
        }
    }

    /// The submitting book's own signed position in the instrument.
    ///
    /// These fixtures model a single book, so unless a test overrides it the
    /// book holds the account's net position for the symbol. P0-2 is what makes
    /// the two different; a multi-book test passes `book_position_qty` instead.
    fn book_position_qty(&self) -> Qty {
        self.book_position_qty.unwrap_or_else(|| {
            self.portfolio
                .positions
                .iter()
                .filter(|position| position.symbol == self.instrument.symbol)
                .fold(Qty::ZERO, |total, position| {
                    total.checked_add(position.qty).unwrap_or(total)
                })
        })
    }

    fn evaluate(&self) -> RiskEvaluation {
        let request = PreTradeRequest {
            instrument: &self.instrument,
            quote: &self.quote,
            portfolio: &self.portfolio,
            book_position_qty: self.book_position_qty(),
            policy: &self.policy,
            side: self.side,
            qty: self.qty,
            order_price: self.order_price,
            spread_bps: self.spread_bps,
            reduce_only: self.reduce_only,
            requested_mode: self.requested_mode,
        };
        let blackout = self
            .blackout
            .clone()
            .unwrap_or_else(|| BlackoutStatus::for_policy(&self.policy, self.now, &[]));
        evaluate_pre_trade(&request, &EvalContext::new(self.now, blackout))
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

#[test]
fn baseline_buy_is_approved_with_all_thirteen_default_checks_in_order() {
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
            "POSITION_CONCENTRATION",
            "MAX_OPEN_POSITIONS",
            "DAILY_LOSS_BREAKER",
            "MAX_DRAWDOWN_BREAKER",
        ]
    );
    assert_eq!(evaluation.evaluated_at, at(FROZEN_NOW_MS));
}

#[test]
fn estimates_are_exact_basis_points_of_the_notional() {
    assert_eq!((PAPER_FEE_BPS, PAPER_SLIPPAGE_BPS), (4, 3));
    let evaluation = Scenario::btc_buy().evaluate();
    assert_eq!(evaluation.estimated_notional_usd, dec("6000"));
    assert_eq!(evaluation.estimated_fee_usd, dec("2.4"));
    // The reference returns 1.7999999999999998 here.
    assert_eq!(evaluation.estimated_slippage_usd, dec("1.8"));
}

#[test]
fn live_execution_lock_blocks_a_live_request_while_locked() {
    let paper = Scenario::btc_buy();
    let live = Scenario {
        requested_mode: RequestedMode::Live,
        ..Scenario::btc_buy()
    };
    assert_boundary(RiskRule::LiveExecutionLock, &paper, &live);
    assert_eq!(
        check(&live.evaluate(), RiskRule::LiveExecutionLock).detail,
        "Real-money live execution is hard-locked."
    );
}

#[test]
fn kill_switch_blocks_a_new_position() {
    let disarmed = Scenario::btc_buy();
    let armed = Scenario {
        policy: RiskPolicy {
            kill_switch_active: true,
            ..RiskPolicy::default()
        },
        ..Scenario::btc_buy()
    };
    assert_boundary(RiskRule::GlobalKillSwitch, &disarmed, &armed);
    assert_eq!(
        check(&armed.evaluate(), RiskRule::GlobalKillSwitch).detail,
        "GLOBAL KILL SWITCH ACTIVE — all new risk-increasing orders blocked."
    );
}

#[test]
fn kill_switch_allows_a_reduce_only_close_of_an_existing_position() {
    let close = Scenario {
        policy: RiskPolicy {
            kill_switch_active: true,
            ..RiskPolicy::default()
        },
        ..Scenario::btc_close("0.1", "0.1")
    };
    let evaluation = close.evaluate();
    assert!(evaluation.approved, "{evaluation:#?}");
    assert_eq!(
        check(&evaluation, RiskRule::GlobalKillSwitch).detail,
        "Kill switch active — risk-reducing close permitted."
    );

    // The same close without the reduce-only flag is not permitted.
    let unflagged = Scenario {
        reduce_only: false,
        ..close
    };
    assert!(!check(&unflagged.evaluate(), RiskRule::GlobalKillSwitch).passed);
}

#[test]
fn reduce_only_guard_admits_a_close_up_to_the_position_size_and_no_more() {
    let frozen = RiskPolicy {
        freeze_new_positions: true,
        ..RiskPolicy::default()
    };
    let exact_close = Scenario {
        policy: frozen.clone(),
        ..Scenario::btc_close("0.1", "0.1")
    };
    let oversized = Scenario {
        policy: frozen,
        ..Scenario::btc_close("0.1", "0.1001")
    };
    assert_boundary(RiskRule::ReduceOnlyGuard, &exact_close, &oversized);

    let reduce_only_mode = Scenario {
        policy: RiskPolicy {
            reduce_only_mode: true,
            ..RiskPolicy::default()
        },
        ..Scenario::btc_buy()
    };
    let evaluation = reduce_only_mode.evaluate();
    assert_eq!(
        check(&evaluation, RiskRule::ReduceOnlyGuard).detail,
        "Portfolio is in Freeze-New-Positions / Reduce-Only mode."
    );
    assert!(
        find(&evaluation, RiskRule::ReduceOnlyFlag).is_none(),
        "the guard replaces the flag check"
    );
}

#[test]
fn reduce_only_flag_requires_the_books_own_position_to_reduce() {
    // P0-2: the verdict reads the submitting book, so the cases are three-way:
    // the exact close passes and the two ways of missing it have their own codes.
    let exact_close = Scenario::btc_close("0.1", "0.1");
    let evaluation = exact_close.evaluate();
    assert!(
        check(&evaluation, RiskRule::ReduceOnlyFlag).passed,
        "{evaluation:#?}"
    );

    // Selling more than the book holds is not a reduction: the excess opens new
    // risk, so the order is refused rather than silently trimmed.
    let oversized = Scenario::btc_close("0.1", "0.1001");
    let evaluation = oversized.evaluate();
    let item = check(&evaluation, RiskRule::ReduceOnlyExceedsPosition);
    assert!(!item.passed, "{evaluation:#?}");
    assert_eq!(
        item.detail,
        "Reduce-only order exceeds the submitting book's 0.1 position by 0.0001; \
         the excess is new risk, not a reduction."
    );
    assert!(find(&evaluation, RiskRule::ReduceOnlyFlag).is_none());

    // A flat book has nothing to reduce, even when the account holds the symbol
    // through another book.
    let no_position = Scenario {
        portfolio: flat_portfolio(),
        ..Scenario::btc_close("0.1", "0.1")
    };
    let evaluation = no_position.evaluate();
    assert_eq!(
        check(&evaluation, RiskRule::ReduceOnlyNoPosition).detail,
        "Reduce-only specified, but the submitting book holds no position in the \
         instrument to reduce."
    );

    let not_reduce_only = Scenario::btc_buy().evaluate();
    assert!(find(&not_reduce_only, RiskRule::ReduceOnlyFlag).is_none());
    assert!(find(&not_reduce_only, RiskRule::ReduceOnlyNoPosition).is_none());
    assert!(find(&not_reduce_only, RiskRule::ReduceOnlyExceedsPosition).is_none());
}

#[test]
fn economic_blackout_blocks_inclusively_at_the_window_edge() {
    let event_ms = FROZEN_NOW_MS + 30 * 60_000;
    let calendar = [EconomicEvent {
        id: "US-NFP-TEST".to_owned(),
        title: "US Non-Farm Payrolls & Unemployment Rate (BLS)".to_owned(),
        country: EconomicCountry::Us,
        institution: "U.S. Bureau of Labor Statistics".to_owned(),
        impact: EventImpact::High,
        scheduled_at: at(event_ms),
        affected_assets: Vec::new(),
        source_url: "https://www.bls.gov/schedule/news_release/empsit.htm".to_owned(),
    }];
    let policy = RiskPolicy {
        blackout_window_enabled: true,
        blackout_minutes_before_after: 30,
        ..RiskPolicy::default()
    };
    let scenario_at = |now_ms: i64| {
        let now = at(now_ms);
        Scenario {
            policy: policy.clone(),
            now,
            quote: MarketQuote {
                received_at: now,
                ..btc_quote()
            },
            blackout: Some(BlackoutStatus::for_policy(&policy, now, &calendar)),
            ..Scenario::btc_buy()
        }
    };
    let outside = scenario_at(FROZEN_NOW_MS - 1);
    let on_edge = scenario_at(FROZEN_NOW_MS);
    assert_boundary(RiskRule::EconomicBlackoutWindow, &outside, &on_edge);
    assert_eq!(
        check(&on_edge.evaluate(), RiskRule::EconomicBlackoutWindow).detail,
        "Macro blackout active (±30m around US Non-Farm Payrolls & Unemployment Rate (BLS)). \
         Reduce-only exits still allowed."
    );
    assert_eq!(
        check(&outside.evaluate(), RiskRule::EconomicBlackoutWindow).detail,
        "Macro blackout armed (±30m); no active high-impact release right now."
    );

    // A reducing order may still exit during the blackout.
    let exit = Scenario {
        portfolio: with_position(flat_portfolio(), "BTC/USD", "0.1"),
        side: OrderSide::Sell,
        reduce_only: true,
        ..scenario_at(FROZEN_NOW_MS)
    };
    assert!(check(&exit.evaluate(), RiskRule::EconomicBlackoutWindow).passed);

    // Disabled: the rule is absent even inside the window.
    let disabled = Scenario {
        policy: RiskPolicy::default(),
        ..scenario_at(FROZEN_NOW_MS)
    };
    assert!(find(&disabled.evaluate(), RiskRule::EconomicBlackoutWindow).is_none());
}

#[test]
fn instrument_eligibility_blocks_a_monitoring_only_index() {
    let spy = Scenario {
        instrument: instrument("SPY"),
        ..Scenario::btc_buy()
    };
    let spx = Scenario {
        instrument: instrument("SPX"),
        ..Scenario::btc_buy()
    };
    assert_boundary(RiskRule::InstrumentEligibility, &spy, &spx);
    assert_eq!(
        check(&spx.evaluate(), RiskRule::InstrumentEligibility).detail,
        "SPX is a non-tradable INDEX. Underlying index (monitoring only) — trade SPY ETF for exposure"
    );
}

#[test]
fn order_parameters_require_a_strictly_positive_quantity_and_price() {
    let smallest = Scenario {
        qty: qty("0.000000000000000001"),
        ..Scenario::btc_buy()
    };
    let zero_qty = Scenario {
        qty: Qty::ZERO,
        ..Scenario::btc_buy()
    };
    assert_boundary(RiskRule::OrderParameters, &smallest, &zero_qty);
    assert_eq!(
        check(&smallest.evaluate(), RiskRule::OrderParameters).detail,
        "Qty 1e-18 @ 60000"
    );

    let zero_price = Scenario {
        order_price: Price::ZERO,
        ..Scenario::btc_buy()
    };
    assert!(!check(&zero_price.evaluate(), RiskRule::OrderParameters).passed);
    let negative_qty = Scenario {
        qty: qty("-0.1"),
        ..Scenario::btc_buy()
    };
    assert_eq!(
        check(&negative_qty.evaluate(), RiskRule::OrderParameters).detail,
        "Order quantity and reference price must be finite positive numbers."
    );
}

#[test]
fn data_freshness_blocks_one_millisecond_past_the_age_limit() {
    let received = |age_ms: i64| Scenario {
        quote: MarketQuote {
            received_at: at(FROZEN_NOW_MS - age_ms),
            ..btc_quote()
        },
        ..Scenario::btc_buy()
    };
    let at_limit = received(180_000);
    let past_limit = received(180_001);
    assert_boundary(RiskRule::DataFreshness, &at_limit, &past_limit);
    assert_eq!(
        check(&at_limit.evaluate(), RiskRule::DataFreshness).detail,
        "HYPERLIQUID LIVE (180.0s old <= 180s)"
    );
    assert_eq!(
        check(&past_limit.evaluate(), RiskRule::DataFreshness).detail,
        "Stale or disconnected market feed (LIVE, age 180s)."
    );

    // A quote stamped in the future counts as zero seconds old.
    let future = received(-5_000);
    assert_eq!(
        check(&future.evaluate(), RiskRule::DataFreshness).detail,
        "HYPERLIQUID LIVE (0.0s old <= 180s)"
    );
}

#[test]
fn data_freshness_blocks_unhealthy_feeds_and_missing_prices() {
    let stale = Scenario {
        quote: MarketQuote {
            status: FeedStatus::Stale,
            ..btc_quote()
        },
        ..Scenario::btc_buy()
    };
    assert_boundary(RiskRule::DataFreshness, &Scenario::btc_buy(), &stale);
    assert_eq!(
        check(&stale.evaluate(), RiskRule::DataFreshness).detail,
        "Stale or disconnected market feed (STALE, age 0s)."
    );
    let no_price = Scenario {
        quote: MarketQuote {
            price: None,
            ..btc_quote()
        },
        ..Scenario::btc_buy()
    };
    assert!(!check(&no_price.evaluate(), RiskRule::DataFreshness).passed);
}

#[test]
fn spread_threshold_blocks_above_the_policy_maximum() {
    let at_max = Scenario {
        spread_bps: Some(120.0),
        ..Scenario::btc_buy()
    };
    let above = Scenario {
        spread_bps: Some(120.01),
        ..Scenario::btc_buy()
    };
    assert_boundary(RiskRule::SpreadThreshold, &at_max, &above);
    assert_eq!(
        check(&above.evaluate(), RiskRule::SpreadThreshold).detail,
        "Spread 120.0 bps (max 120 bps)"
    );

    let unknown = Scenario {
        spread_bps: None,
        ..Scenario::btc_buy()
    };
    assert!(find(&unknown.evaluate(), RiskRule::SpreadThreshold).is_none());
}

#[test]
fn max_order_notional_blocks_one_cent_above_the_limit() {
    // 0.5 x 50 000 = 25 000 exactly; 0.5 x 50 000.02 = 25 000.01.
    let at_limit = Scenario {
        qty: qty("0.5"),
        order_price: price("50000"),
        ..Scenario::btc_buy()
    };
    let above = Scenario {
        qty: qty("0.5"),
        order_price: price("50000.02"),
        ..Scenario::btc_buy()
    };
    assert_boundary(RiskRule::MaxOrderNotional, &at_limit, &above);
    assert_eq!(
        check(&above.evaluate(), RiskRule::MaxOrderNotional).detail,
        "Notional $25000.01 (max $25000.00)"
    );
}

#[test]
fn available_capital_requires_notional_plus_fee_in_cash() {
    // 0.1 x 60 000 = 6 000 notional + 2.40 fee = 6 002.40 required.
    let with_cash = |cash: &str| Scenario {
        portfolio: PortfolioState {
            cash_balance_usd: dec(cash),
            ..flat_portfolio()
        },
        ..Scenario::btc_buy()
    };
    let exact = with_cash("6002.40");
    let short_by_a_cent = with_cash("6002.39");
    assert_boundary(RiskRule::AvailableCapital, &exact, &short_by_a_cent);
    assert_eq!(
        check(&short_by_a_cent.evaluate(), RiskRule::AvailableCapital).detail,
        "Insufficient cash: available $6002.39, required $6002.40"
    );

    // A sell from a flat book opens a short and reserves the same initial margin
    // a buy would (P1-6); it is no longer free because it is not a buy.
    let sell = Scenario {
        side: OrderSide::Sell,
        policy: RiskPolicy {
            max_leverage: 2.0,
            ..RiskPolicy::default()
        },
        ..with_cash("0")
    };
    let evaluation = sell.evaluate();
    assert_eq!(
        check(&evaluation, RiskRule::AvailableCapital).detail,
        "Insufficient cash: available $0.00, required $6002.40"
    );
}

#[test]
fn leverage_and_short_policy_blocks_any_residual_short_at_one_x() {
    // Selling up to the 0.1 long is risk-reducing and skips this rule, so the
    // smallest non-reducing sell (one lot more) already leaves a short. The
    // passing side is a buy that stays long.
    let held = with_position(flat_portfolio(), "BTC/USD", "0.1");
    let sell = |size: &str| Scenario {
        portfolio: held.clone(),
        side: OrderSide::Sell,
        qty: qty(size),
        ..Scenario::btc_buy()
    };
    let stays_long = Scenario {
        portfolio: held.clone(),
        qty: qty("0.0001"),
        ..Scenario::btc_buy()
    };
    let flips_short = sell("0.1001");
    assert_boundary(RiskRule::LeverageAndShortPolicy, &stays_long, &flips_short);
    assert_eq!(
        check(&flips_short.evaluate(), RiskRule::LeverageAndShortPolicy).detail,
        "Short selling / leverage is disabled by default risk policy (maxLeverage = 1x)."
    );
    assert_eq!(
        check(&stays_long.evaluate(), RiskRule::LeverageAndShortPolicy).detail,
        "Resulting qty 0.1001 complies with 1x unlevered cash policy."
    );

    // Any leverage above 1x allows the short.
    let levered = Scenario {
        policy: RiskPolicy {
            max_leverage: 1.000_001,
            ..RiskPolicy::default()
        },
        ..sell("0.1001")
    };
    assert!(check(&levered.evaluate(), RiskRule::LeverageAndShortPolicy).passed);
}

#[test]
fn position_concentration_blocks_above_the_limit() {
    // 0.5 x 70 000 = 35 000 = 35 % of 100 000 equity. The notional limit is
    // raised so only the concentration rule is at its edge.
    let concentrated = |order_price: &str| Scenario {
        qty: qty("0.5"),
        order_price: price(order_price),
        policy: RiskPolicy {
            max_order_notional_usd: dec("100000"),
            ..RiskPolicy::default()
        },
        ..Scenario::btc_buy()
    };
    let at_limit = concentrated("70000");
    let above = concentrated("70001");
    assert_boundary(RiskRule::PositionConcentration, &at_limit, &above);
    assert!(at_limit.evaluate().approved);
    assert_eq!(
        check(&above.evaluate(), RiskRule::PositionConcentration).detail,
        "Projected concentration 35.0% (max 35%)"
    );

    // Without positive equity the concentration is taken as 100 %.
    let no_equity = Scenario {
        portfolio: PortfolioState {
            equity_usd: Decimal::ZERO,
            ..flat_portfolio()
        },
        ..Scenario::btc_buy()
    };
    assert_eq!(
        check(&no_equity.evaluate(), RiskRule::PositionConcentration).detail,
        "Projected concentration 100.0% (max 35%)"
    );
}

#[test]
fn max_open_positions_blocks_a_new_position_beyond_the_limit() {
    let holding = |count: usize| {
        let symbols = [
            "ETH/USD", "SOL/USD", "SPY", "EUR/USD", "XAU/USD", "PAXG/USD",
        ];
        let portfolio = symbols[..count]
            .iter()
            .fold(flat_portfolio(), |portfolio, symbol| {
                with_position(portfolio, symbol, "1")
            });
        Scenario {
            portfolio,
            ..Scenario::btc_buy()
        }
    };
    let reaches_limit = holding(5);
    let exceeds_limit = holding(6);
    assert_boundary(RiskRule::MaxOpenPositions, &reaches_limit, &exceeds_limit);
    assert_eq!(
        check(&reaches_limit.evaluate(), RiskRule::MaxOpenPositions).detail,
        "Open positions 6/6"
    );
    assert_eq!(
        check(&exceeds_limit.evaluate(), RiskRule::MaxOpenPositions).detail,
        "Open positions 7/6"
    );

    // Adding to an existing position does not open a new one.
    let adding = Scenario {
        portfolio: with_position(holding(5).portfolio, "BTC/USD", "0.1"),
        ..Scenario::btc_buy()
    };
    assert_eq!(
        check(&adding.evaluate(), RiskRule::MaxOpenPositions).detail,
        "Open positions 6/6"
    );
}

#[test]
fn daily_loss_breaker_trips_at_the_limit() {
    let with_pnl = |pct: f64| Scenario {
        portfolio: PortfolioState {
            daily_pnl_pct: pct,
            ..flat_portfolio()
        },
        ..Scenario::btc_buy()
    };
    let just_inside = with_pnl(-4.99);
    let at_limit = with_pnl(-5.0);
    assert_boundary(RiskRule::DailyLossBreaker, &just_inside, &at_limit);
    assert_eq!(
        check(&at_limit.evaluate(), RiskRule::DailyLossBreaker).detail,
        "Daily PnL -5.00% (limit -5%)"
    );
}

#[test]
fn max_drawdown_breaker_trips_at_the_limit() {
    let with_drawdown = |pct: f64| Scenario {
        portfolio: PortfolioState {
            drawdown_pct: pct,
            ..flat_portfolio()
        },
        ..Scenario::btc_buy()
    };
    let just_inside = with_drawdown(11.99);
    let at_limit = with_drawdown(12.0);
    assert_boundary(RiskRule::MaxDrawdownBreaker, &just_inside, &at_limit);
    assert_eq!(
        check(&at_limit.evaluate(), RiskRule::MaxDrawdownBreaker).detail,
        "Account drawdown 12.00% (limit 12%)"
    );
}

#[test]
fn risk_reducing_order_skips_the_capital_exposure_and_breaker_checks() {
    // A plain (not reduce-only) sell that halves a long, in an account that
    // would fail every one of checks 9-12 for a new position.
    let close = Scenario {
        portfolio: PortfolioState {
            cash_balance_usd: Decimal::ZERO,
            equity_usd: Decimal::ZERO,
            daily_pnl_pct: -50.0,
            drawdown_pct: 50.0,
            ..with_position(flat_portfolio(), "BTC/USD", "0.2")
        },
        policy: RiskPolicy {
            max_open_positions: 0,
            ..RiskPolicy::default()
        },
        side: OrderSide::Sell,
        qty: qty("0.1"),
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
    for absent in [
        RiskRule::AvailableCapital,
        RiskRule::LeverageAndShortPolicy,
        RiskRule::PositionConcentration,
        RiskRule::MaxOpenPositions,
        RiskRule::DailyLossBreaker,
        RiskRule::MaxDrawdownBreaker,
    ] {
        assert!(find(&evaluation, absent).is_none(), "{absent} ran");
    }

    // One lot past the position is no longer risk-reducing: all six return.
    let oversized = Scenario {
        qty: qty("0.2001"),
        ..close
    };
    let evaluation = oversized.evaluate();
    assert_eq!(evaluation.checks.len(), 13, "{evaluation:#?}");
}

#[test]
fn risk_reducing_order_is_exempt_from_the_notional_limit() {
    let close = Scenario::btc_close("1", "1");
    let item = check(&close.evaluate(), RiskRule::MaxOrderNotional).clone();
    assert!(item.passed);
    assert_eq!(item.detail, "Notional $60000.00 (max $25000.00)");
}

#[test]
fn blocked_reasons_list_every_failure_in_check_order() {
    let scenario = Scenario {
        requested_mode: RequestedMode::Live,
        spread_bps: Some(500.0),
        portfolio: PortfolioState {
            drawdown_pct: 15.0,
            ..flat_portfolio()
        },
        ..Scenario::btc_buy()
    };
    let evaluation = scenario.evaluate();
    assert!(!evaluation.approved);
    assert_eq!(
        evaluation.blocked_reasons,
        [
            "LIVE_EXECUTION_LOCK: Real-money live execution is hard-locked.",
            "SPREAD_THRESHOLD: Spread 500.0 bps (max 120 bps)",
            "MAX_DRAWDOWN_BREAKER: Account drawdown 15.00% (limit 12%)",
        ]
    );
}

#[test]
fn blackout_detail_prints_the_policy_window_not_the_status_window() {
    // The reference prints the window it passed to evaluateBlackoutWindow,
    // which is the policy value; a status built for another policy must not
    // change the text.
    let scenario = Scenario {
        policy: RiskPolicy {
            blackout_window_enabled: true,
            blackout_minutes_before_after: 240,
            ..RiskPolicy::default()
        },
        blackout: Some(BlackoutStatus::inactive(30)),
        ..Scenario::btc_buy()
    };
    assert_eq!(
        check(&scenario.evaluate(), RiskRule::EconomicBlackoutWindow).detail,
        "Macro blackout armed (±240m); no active high-impact release right now."
    );
}

/// F03: nobody can say whether a release is near. That refuses new risk, as a
/// release would, and says so; it does not keep a position open.
#[test]
fn an_unreadable_calendar_refuses_new_risk_and_lets_a_position_close() {
    let policy = RiskPolicy {
        blackout_window_enabled: true,
        ..RiskPolicy::default()
    };
    let without_calendar = |scenario: Scenario| Scenario {
        policy: policy.clone(),
        blackout: Some(BlackoutStatus::unknown(30, "the file is gone".to_owned())),
        ..scenario
    };
    let clear = Scenario {
        policy: policy.clone(),
        ..Scenario::btc_buy()
    };
    let buy = without_calendar(Scenario::btc_buy());
    assert_boundary(RiskRule::EconomicBlackoutWindow, &clear, &buy);
    assert_eq!(
        check(&buy.evaluate(), RiskRule::EconomicBlackoutWindow).detail,
        "Macro blackout unknown (±30m): the file is gone. Only orders that close a position pass."
    );

    let exit = without_calendar(Scenario::btc_close("0.1", "0.1")).evaluate();
    let row = check(&exit, RiskRule::EconomicBlackoutWindow);
    assert!(row.passed && exit.approved, "{exit:#?}");
    assert_eq!(
        row.detail,
        "Macro blackout unknown (±30m): the file is gone. This order only closes a position."
    );

    // The part beyond the position is new risk, whatever the order calls itself.
    let flips = without_calendar(Scenario::btc_close("0.1", "0.2")).evaluate();
    assert!(!check(&flips, RiskRule::EconomicBlackoutWindow).passed);
}

#[test]
fn context_for_policy_derives_an_active_status_for_its_own_instant() {
    let event_ms = FROZEN_NOW_MS + 60 * 60_000;
    let calendar = [EconomicEvent {
        id: "US-NFP-TEST".to_owned(),
        title: "US Non-Farm Payrolls & Unemployment Rate (BLS)".to_owned(),
        country: EconomicCountry::Us,
        institution: "U.S. Bureau of Labor Statistics".to_owned(),
        impact: EventImpact::High,
        scheduled_at: at(event_ms),
        affected_assets: Vec::new(),
        source_url: "https://www.bls.gov/schedule/news_release/empsit.htm".to_owned(),
    }];
    let policy = RiskPolicy {
        blackout_window_enabled: true,
        blackout_minutes_before_after: 240,
        ..RiskPolicy::default()
    };
    let inside = EvalContext::for_policy(&policy, at(FROZEN_NOW_MS), &calendar);
    assert!(inside.blackout.active);
    assert_eq!(inside.blackout.window_minutes, 240);
    assert_eq!(
        inside.blackout.active_event_title.as_deref(),
        Some("US Non-Farm Payrolls & Unemployment Rate (BLS)")
    );

    let outside = EvalContext::for_policy(&policy, at(event_ms + 241 * 60_000), &calendar);
    assert!(!outside.blackout.active);
    assert_eq!(outside.blackout.window_minutes, 240);
}
