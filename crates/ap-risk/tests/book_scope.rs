//! Book-scoped risk decisions and contract-multiplier valuation (REM-T06).
//!
//! P0-2: every "is this order reducing?" decision reads the *submitting book's*
//! position ([`PreTradeRequest::book_position_qty`]), never the account net.
//! A reduce-only order from a flat book is rejected even when another book in
//! the same account holds a position, and a flip is split into the part that
//! closes the book and the part that opens risk.
//!
//! P1-6: every notional, exposure and initial-margin figure is
//! `qty × price × contract_multiplier`, with the multiplier converted checkedly
//! to an exact decimal.
//!
//! Each case is checked through both public evaluators. Compat mode is the
//! reference's rule set and corrected mode is the Phase 5 rule set; the two
//! must agree on everything except the rules corrected mode deliberately
//! replaces or adds.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_core::enums::OrderSide;
use ap_core::instruments::InstrumentRegistry;
use ap_core::money::{Price, Qty};
use ap_core::types::{
    Instrument, MarketQuote, PortfolioState, Position, RiskCheckItem, RiskEvaluation, RiskPolicy,
};
use ap_risk::{
    BlackoutStatus, EvalContext, PreTradeRequest, RequestedMode, RiskRule, evaluate_corrected,
    evaluate_pre_trade,
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::json;

/// 2026-01-01T00:00:00Z, the exporter's frozen clock.
const FROZEN_NOW_MS: i64 = 1_767_225_600_000;

/// Rules only corrected mode emits. Their presence is the one structural
/// difference between the two evaluators, so parity is asserted on everything
/// else.
const CORRECTED_ONLY: [RiskRule; 4] = [
    RiskRule::GrossLeverageCap,
    RiskRule::NetLeverageCap,
    RiskRule::PerpMargin,
    RiskRule::LiquidationDistance,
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

/// The registry's BTC/USD, with the leverage a test needs to be interesting.
///
/// The registry keeps every market at 1x, where the isolated-margin estimate
/// puts the liquidation price 0.5% from entry and `LIQUIDATION_DISTANCE` blocks
/// every position. That rule is not what these tests are about, so the
/// instrument is levered up to 10x, where the estimated clearance is 9.5% and
/// the rule passes for a correctly sized order.
fn instrument(contract_multiplier: f64) -> Instrument {
    let mut instrument = InstrumentRegistry::load()
        .unwrap()
        .get("BTC/USD")
        .unwrap()
        .clone();
    instrument.max_leverage = 10.0;
    instrument.contract_multiplier = contract_multiplier;
    instrument
}

/// A healthy perpetual quote for BTC at `mark`.
fn quote(mark: i64) -> MarketQuote {
    serde_json::from_value(json!({
        "ask": mark + 1, "assetClass": "CRYPTO", "bid": mark - 1, "change24h": 0,
        "changePct24h": 0.0, "dataQualityScore": 99, "exchange": "Hyperliquid",
        "fundingRate": 0.0001, "high24h": mark, "instrumentType": "PERPETUAL",
        "latencyMs": 10, "low24h": mark, "name": "BTC/USD", "openInterest": 500_000,
        "prevClose": mark, "price": mark, "provider": "HYPERLIQUID",
        "receivedAt": FROZEN_NOW_MS, "sessionState": "OPEN_24_7", "status": "LIVE",
        "symbol": "BTC/USD", "timestamp": FROZEN_NOW_MS, "tradableInPaper": true,
        "volume24h": 1_000_000_000_u64
    }))
    .unwrap()
}

/// A paper account holding `positions`, with `equity` in cash and equity.
fn account(equity: i64, positions: &[Position]) -> PortfolioState {
    serde_json::from_value(json!({
        "attribution": [], "cashBalanceUsd": equity, "dailyPnlPct": 0,
        "dailyStartEquityUsd": equity, "drawdownPct": 0, "equityHistory": [],
        "equityUsd": equity, "filledOrdersCount": 0, "leverage": 0, "lockedMarginUsd": 0,
        "mode": "PAPER", "netDepositsUsd": equity, "openOrdersCount": 0,
        "peakEquityUsd": equity, "positions": positions, "realizedPnlUsd": 0,
        "startingCapitalUsd": equity, "totalFeesUsd": 0, "unrealizedPnlUsd": 0,
        "updatedAt": FROZEN_NOW_MS
    }))
    .unwrap()
}

/// One row of another book's position, with an explicit signed quantity.
fn position(symbol: &str, qty_text: &str, mark: i64) -> Position {
    serde_json::from_value(json!({
        "avgEntryPrice": mark, "feesPaidUsd": 0, "markPrice": mark,
        "marketValueUsd": 0, "openedAt": FROZEN_NOW_MS - 86_400_000, "qty": qty_text,
        "realizedPnlUsd": 0, "symbol": symbol, "unrealizedPnlPct": 0,
        "unrealizedPnlUsd": 0, "updatedAt": FROZEN_NOW_MS
    }))
    .unwrap()
}

/// One order, the book that submits it, and the account it lands in.
struct Order {
    instrument: Instrument,
    quote: MarketQuote,
    portfolio: PortfolioState,
    policy: RiskPolicy,
    /// The submitting book's own signed position in BTC (P0-2).
    book_position_qty: Qty,
    side: OrderSide,
    qty: Qty,
    price: Price,
    reduce_only: bool,
}

impl Order {
    /// A paper BTC order against a flat $100k account and the default policy,
    /// with the two policy gates that would otherwise mask a book-scope bug
    /// opened: shorting is allowed and `max_leverage` is above 1x in compat
    /// mode.
    fn btc(side: OrderSide, qty_text: &str) -> Self {
        let policy = RiskPolicy {
            allow_shorting: true,
            max_leverage: 3.0,
            max_order_notional_usd: Decimal::from(100_000_u32),
            max_position_concentration_pct: 1_000.0,
            ..RiskPolicy::default()
        };
        Self {
            instrument: instrument(1.0),
            quote: quote(60_000),
            portfolio: account(100_000, &[]),
            policy,
            book_position_qty: Qty::ZERO,
            side,
            qty: qty(qty_text),
            price: price("60000"),
            reduce_only: false,
        }
    }

    fn book(mut self, position_text: &str) -> Self {
        self.book_position_qty = qty(position_text);
        self
    }

    /// Adds another book's row to the account without touching this book.
    fn other_book_holds(mut self, position_text: &str) -> Self {
        self.portfolio = account(100_000, &[position("BTC/USD", position_text, 60_000)]);
        self
    }

    fn with_account(mut self, portfolio: PortfolioState) -> Self {
        self.portfolio = portfolio;
        self
    }

    fn reduce_only(mut self) -> Self {
        self.reduce_only = true;
        self
    }

    fn with_multiplier(mut self, multiplier: f64) -> Self {
        self.instrument.contract_multiplier = multiplier;
        self
    }

    fn with_max_order_notional(mut self, limit: u32) -> Self {
        self.policy.max_order_notional_usd = Decimal::from(limit);
        self
    }

    /// Sets the gross and net caps, in multiples of equity.
    fn with_leverage_caps(mut self, cap: f64) -> Self {
        self.policy.max_gross_leverage = cap;
        self.policy.max_net_leverage = cap;
        self
    }

    fn request(&self) -> PreTradeRequest<'_> {
        PreTradeRequest {
            instrument: &self.instrument,
            quote: &self.quote,
            portfolio: &self.portfolio,
            book_position_qty: self.book_position_qty,
            policy: &self.policy,
            side: self.side,
            qty: self.qty,
            order_price: self.price,
            spread_bps: Some(1.5),
            reduce_only: self.reduce_only,
            requested_mode: RequestedMode::Paper,
        }
    }

    fn context(&self) -> EvalContext {
        EvalContext::new(
            at(FROZEN_NOW_MS),
            BlackoutStatus::for_policy(&self.policy, at(FROZEN_NOW_MS), &[]),
        )
    }

    fn compat(&self) -> RiskEvaluation {
        evaluate_pre_trade(&self.request(), &self.context())
    }

    fn corrected(&self) -> RiskEvaluation {
        evaluate_corrected(&self.request(), &self.context())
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

/// The rule ids that failed, in evaluation order.
fn failed(evaluation: &RiskEvaluation) -> Vec<&str> {
    evaluation
        .checks
        .iter()
        .filter(|item| !item.passed)
        .map(|item| item.rule.as_str())
        .collect()
}

/// Runs both evaluators on `order` and asserts they agree on the verdict and on
/// every rule id outside [`CORRECTED_ONLY`], returning both for further checks.
///
/// Corrected mode replaces `LEVERAGE_AND_SHORT_POLICY` with its own gate
/// (`allow_shorting` instead of `max_leverage > 1`) and appends the four Phase 5
/// rules; the scenarios here keep both short gates on the same side, so the
/// shared rows must match exactly.
fn both(order: &Order) -> (RiskEvaluation, RiskEvaluation) {
    let compat = order.compat();
    let corrected = order.corrected();
    let shared = |evaluation: &RiskEvaluation| -> Vec<String> {
        evaluation
            .checks
            .iter()
            .filter(|item| !item.passed)
            .filter(|item| !CORRECTED_ONLY.iter().any(|rule| rule.as_str() == item.rule))
            .map(|item| item.rule.clone())
            .collect()
    };
    assert_eq!(
        compat.approved, corrected.approved,
        "evaluators disagree on approved: compat {compat:#?} corrected {corrected:#?}"
    );
    assert_eq!(
        shared(&compat),
        shared(&corrected),
        "evaluators disagree on the shared violation codes"
    );
    (compat, corrected)
}

/// Asserts `rule` is present and failed in `evaluation`.
fn assert_blocked(evaluation: &RiskEvaluation, rule: RiskRule) {
    let item = check(evaluation, rule);
    assert!(!item.passed, "{rule} should block: {item:#?}");
    assert!(!evaluation.approved, "a blocked order must not be approved");
}

/// Asserts `rule` is absent from `evaluation`: the check did not run at all.
fn assert_absent(evaluation: &RiskEvaluation, rule: RiskRule) {
    assert!(
        find(evaluation, rule).is_none(),
        "{rule} should not run: {evaluation:#?}"
    );
}

#[test]
fn reduce_only_from_a_flat_book_is_rejected_when_another_book_is_long() {
    // MANUAL holds +1.0 BTC. BOT, which holds nothing, sends a reduce_only sell.
    // Before P0-2 the account-wide fold saw the long and called this a close.
    let order = Order::btc(OrderSide::Sell, "0.25")
        .other_book_holds("1.0")
        .book("0")
        .reduce_only();
    let (compat, corrected) = both(&order);

    assert_blocked(&compat, RiskRule::ReduceOnlyNoPosition);
    assert_blocked(&corrected, RiskRule::ReduceOnlyNoPosition);
    // The other book's long is not this book's cover, and it is not an exemption
    // from anything else either: the short is checked against the short gate.
    assert!(check(&compat, RiskRule::LeverageAndShortPolicy).passed);
    assert_absent(&compat, RiskRule::ReduceOnlyExceedsPosition);
    let detail = &check(&compat, RiskRule::ReduceOnlyNoPosition).detail;
    assert!(
        detail.contains("submitting book holds no position"),
        "detail should name the book, not the account: {detail}"
    );
}

#[test]
fn reduce_only_larger_than_the_books_position_is_rejected() {
    // The book holds +0.5 BTC and tries to sell 0.8: the 0.3 excess would open
    // a short, so the order is not a pure reduction.
    let order = Order::btc(OrderSide::Sell, "0.8")
        .other_book_holds("0.5")
        .book("0.5")
        .reduce_only();
    let (compat, corrected) = both(&order);

    assert_blocked(&compat, RiskRule::ReduceOnlyExceedsPosition);
    assert_blocked(&corrected, RiskRule::ReduceOnlyExceedsPosition);
    assert_absent(&compat, RiskRule::ReduceOnlyNoPosition);
    let detail = &check(&compat, RiskRule::ReduceOnlyExceedsPosition).detail;
    assert!(
        detail.contains("exceeds the submitting book's 0.5 position by 0.3"),
        "detail should name the excess: {detail}"
    );
}

#[test]
fn reduce_only_equal_to_the_books_position_is_accepted() {
    // Selling exactly the book's 0.5 closes it and nothing else.
    let order = Order::btc(OrderSide::Sell, "0.5")
        .other_book_holds("0.5")
        .book("0.5")
        .reduce_only();
    let (compat, corrected) = both(&order);

    assert!(
        compat.approved,
        "a pure close must pass: {:#?}",
        failed(&compat)
    );
    assert!(corrected.approved);
    assert!(check(&compat, RiskRule::ReduceOnlyFlag).passed);
    assert!(check(&corrected, RiskRule::ReduceOnlyFlag).passed);
    // A reducing order is exempt from the guarded exposure block (capital,
    // short policy, concentration) but keeps the always-on notional row, which
    // sees only the opening part: closing 0.5 at 60 000 is 30 000 and passes.
    assert_absent(&compat, RiskRule::AvailableCapital);
    assert!(check(&compat, RiskRule::MaxOrderNotional).passed);
    assert!(check(&corrected, RiskRule::MaxOrderNotional).passed);
    assert_absent(&compat, RiskRule::LeverageAndShortPolicy);
}

#[test]
fn contract_multiplier_trips_notional_and_gross_caps_at_a_tenth_of_the_size() {
    // Contract multiplier 10 values 0.2 BTC at 120 000 USD; the same 120 000 USD
    // position with multiplier 1 needs 2.0 BTC, ten times the size.
    let is_tripped = |order: &Order| {
        let compat = order.compat();
        let corrected = order.corrected();
        assert_blocked(&compat, RiskRule::MaxOrderNotional);
        assert_blocked(&corrected, RiskRule::MaxOrderNotional);
        assert_blocked(&corrected, RiskRule::GrossLeverageCap);
    };
    let base = || {
        Order::btc(OrderSide::Buy, "0.2")
            .with_account(account(1_000_000, &[]))
            .with_max_order_notional(60_000)
            .with_leverage_caps(0.1)
    };
    is_tripped(&base().with_multiplier(10.0));
    is_tripped(
        &Order::btc(OrderSide::Buy, "2.0")
            .with_max_order_notional(60_000)
            .with_leverage_caps(0.1),
    );

    // Control: the same 0.2 BTC with multiplier 1 values at 12 000 USD and
    // passes both caps, so the trip above is the multiplier and not the size.
    let control = base();
    let (compat, corrected) = both(&control);
    assert!(compat.approved, "{:#?}", failed(&compat));
    assert!(corrected.approved, "{:#?}", failed(&corrected));
    assert!(check(&compat, RiskRule::MaxOrderNotional).passed);
    assert!(check(&corrected, RiskRule::GrossLeverageCap).passed);
    let gross = &check(&corrected, RiskRule::GrossLeverageCap).detail;
    assert!(
        gross.contains("$12000.00"),
        "gross exposure should be 0.2 × 60000 × 1: {gross}"
    );
}

#[test]
fn short_opening_order_reserves_initial_margin() {
    // A sell from flat opens a short; it must reserve the same initial margin a
    // buy would: the opening notional plus its fee.
    let too_big = Order::btc(OrderSide::Sell, "2.0").with_max_order_notional(200_000);
    let (compat, corrected) = both(&too_big);
    assert_blocked(&compat, RiskRule::AvailableCapital);
    assert_blocked(&corrected, RiskRule::AvailableCapital);
    let detail = &check(&compat, RiskRule::AvailableCapital).detail;
    assert!(
        detail.contains("required $120048.00"),
        "a 120 000 short reserves its notional and fee: {detail}"
    );

    let within = Order::btc(OrderSide::Sell, "1.0").with_max_order_notional(200_000);
    let (compat, corrected) = both(&within);
    assert!(compat.approved, "{:#?}", failed(&compat));
    assert!(corrected.approved, "{:#?}", failed(&corrected));
    assert!(check(&compat, RiskRule::AvailableCapital).passed);
    assert!(check(&corrected, RiskRule::AvailableCapital).passed);
}

#[test]
fn flip_order_exempts_only_the_reducing_part() {
    // The book holds +0.5 and sells 1.5: 0.5 closes and 1.0 opens a short. At a
    // 50 000 USD order limit, the whole 90 000 USD order would be rejected; the
    // 60 000 USD opening part is what the cap sees.
    let flip = |size: &str| {
        Order::btc(OrderSide::Sell, size)
            .other_book_holds("0.5")
            .book("0.5")
            .with_max_order_notional(50_000)
    };
    let oversized = flip("1.5");
    let (compat, corrected) = both(&oversized);
    assert_blocked(&compat, RiskRule::MaxOrderNotional);
    assert_blocked(&corrected, RiskRule::MaxOrderNotional);

    // 1.2 sells 0.7 of new short: under the limit, even though the whole order
    // is 72 000 USD. The reducing 0.5 is exempt, the 0.7 is not.
    let partially_reducing = flip("1.2");
    let (compat, corrected) = both(&partially_reducing);
    assert!(compat.approved, "{:#?}", failed(&compat));
    assert!(corrected.approved, "{:#?}", failed(&corrected));
    let detail = &check(&compat, RiskRule::MaxOrderNotional).detail;
    assert!(
        detail.contains("$72000.00"),
        "the row reports the order's notional: {detail}"
    );

    // Closing the 0.5 exactly is a pure reduction: the guarded exposure block
    // does not run at all, so no capital or short-policy row exists.
    let pure_close = flip("0.5");
    let (compat, corrected) = both(&pure_close);
    assert!(compat.approved, "{:#?}", failed(&compat));
    assert!(corrected.approved);
    assert_absent(&compat, RiskRule::AvailableCapital);
    assert_absent(&compat, RiskRule::LeverageAndShortPolicy);
}

#[test]
fn invalid_contract_multiplier_fails_closed() {
    for multiplier in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let order = Order::btc(OrderSide::Buy, "0.1").with_multiplier(multiplier);
        let (compat, corrected) = both(&order);
        assert_blocked(&compat, RiskRule::OrderParameters);
        assert_blocked(&corrected, RiskRule::OrderParameters);
        let detail = &check(&compat, RiskRule::OrderParameters).detail;
        assert!(
            detail.contains("not a positive finite number"),
            "multiplier {multiplier} should be refused, not valued: {detail}"
        );
        // Fail closed: no plausible notional, no approval.
        assert!(!compat.approved);
        assert!(
            compat.estimated_notional_usd == Decimal::MAX,
            "an unvalued order reports the largest amount, not a made-up one"
        );
    }
}

#[test]
fn both_evaluators_agree_on_every_book_scoped_case() {
    // The same scenarios as the named tests above, asserted together: same
    // verdict, same shared violation codes. `both` panics on any difference.
    let cases: Vec<(&str, Order)> = vec![
        (
            "flat book, another book long",
            Order::btc(OrderSide::Sell, "0.25")
                .other_book_holds("1.0")
                .book("0")
                .reduce_only(),
        ),
        (
            "book position too small",
            Order::btc(OrderSide::Sell, "0.8")
                .other_book_holds("0.5")
                .book("0.5")
                .reduce_only(),
        ),
        (
            "book position exactly closed",
            Order::btc(OrderSide::Sell, "0.5")
                .other_book_holds("0.5")
                .book("0.5")
                .reduce_only(),
        ),
        (
            "multiplier 10",
            Order::btc(OrderSide::Buy, "0.2")
                .with_max_order_notional(60_000)
                .with_leverage_caps(0.1)
                .with_multiplier(10.0),
        ),
        (
            "multiplier 10 at a tenth of the size",
            Order::btc(OrderSide::Buy, "2.0")
                .with_max_order_notional(60_000)
                .with_leverage_caps(0.1),
        ),
        (
            "short opening exceeds margin",
            Order::btc(OrderSide::Sell, "2.0").with_max_order_notional(200_000),
        ),
        ("short opening within margin", {
            Order::btc(OrderSide::Sell, "1.0").with_max_order_notional(200_000)
        }),
        ("flip over the limit", {
            Order::btc(OrderSide::Sell, "1.5")
                .other_book_holds("0.5")
                .book("0.5")
                .with_max_order_notional(50_000)
        }),
        ("flip within the limit", {
            Order::btc(OrderSide::Sell, "1.2")
                .other_book_holds("0.5")
                .book("0.5")
                .with_max_order_notional(50_000)
        }),
        ("zero multiplier", {
            Order::btc(OrderSide::Buy, "0.1").with_multiplier(0.0)
        }),
        ("NaN multiplier", {
            Order::btc(OrderSide::Buy, "0.1").with_multiplier(f64::NAN)
        }),
    ];
    for (name, order) in cases {
        let (compat, corrected) = both(&order);
        assert_eq!(
            compat.blocked_reasons.len(),
            failed(&compat).len(),
            "{name}: every blocked check must be named once"
        );
        assert_eq!(
            corrected.blocked_reasons.len(),
            failed(&corrected).len(),
            "{name}: every blocked check must be named once"
        );
    }
}
