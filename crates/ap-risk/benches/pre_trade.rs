//! Speed of one pre-trade risk check (`V-06`).
//!
//! The order is judged as the engine judges a bot's order: with open positions,
//! the bot's budget, and an economic calendar for the news blackout. One sample
//! is one order.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;
use std::time::Duration;

use ap_core::enums::{EconomicCountry, EventImpact, OrderSide};
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{Budget, BudgetSubject};
use ap_core::money::{Currency, Money, Price, Qty};
use ap_core::types::{EconomicEvent, MarketQuote, PortfolioState, RiskPolicy};
use ap_risk::{
    BudgetContext, BudgetUsage, EvalContext, PreTradeRequest, RequestedMode,
    evaluate_corrected_with_budget,
};
use criterion::{Criterion, SamplingMode, Throughput, criterion_group, criterion_main};
use jiff::Timestamp;
use jiff::civil::Date;
use serde_json::json;

/// 2026-01-01T00:00:00Z.
const NOW_MS: i64 = 1_767_225_600_000;
const BOT_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
/// As many events as the calendar keeps.
const EVENTS: i64 = 14;

fn at(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).unwrap()
}

fn usd(text: &str) -> Money {
    Money::parse(text, Currency::Usd).unwrap()
}

fn quote() -> MarketQuote {
    serde_json::from_value(json!({
        "ask": 60_001, "assetClass": "CRYPTO", "bid": 59_999, "change24h": 0,
        "changePct24h": 0.0, "dataQualityScore": 99, "exchange": "Hyperliquid",
        "fundingRate": 0.0001, "high24h": 60_000, "instrumentType": "PERPETUAL",
        "latencyMs": 10, "low24h": 60_000, "name": "BTC/USD", "openInterest": 500_000,
        "prevClose": 60_000, "price": 60_000, "provider": "HYPERLIQUID",
        "receivedAt": NOW_MS, "sessionState": "OPEN_24_7", "status": "LIVE",
        "symbol": "BTC/USD", "timestamp": NOW_MS, "tradableInPaper": true,
        "volume24h": 1_000_000_000_u64
    }))
    .unwrap()
}

fn portfolio() -> PortfolioState {
    let positions = ["ETH/USD", "SOL/USD", "BNB/USD", "XRP/USD"].map(|symbol| {
        json!({
            "symbol": symbol, "qty": 1, "avgEntryPrice": 1_000, "markPrice": 1_010,
            "marketValueUsd": 1_010, "unrealizedPnlUsd": 10, "unrealizedPnlPct": 1.0,
            "realizedPnlUsd": 0, "feesPaidUsd": 1, "openedAt": NOW_MS, "updatedAt": NOW_MS
        })
    });
    serde_json::from_value(json!({
        "attribution": [], "cashBalanceUsd": 95_000, "dailyPnlPct": 0,
        "dailyStartEquityUsd": 100_000, "drawdownPct": 0, "equityHistory": [],
        "equityUsd": 100_000, "filledOrdersCount": 4, "leverage": 0.04,
        "lockedMarginUsd": 0, "mode": "PAPER", "netDepositsUsd": 100_000,
        "openOrdersCount": 0, "peakEquityUsd": 100_000, "positions": positions,
        "realizedPnlUsd": 0, "startingCapitalUsd": 100_000, "totalFeesUsd": 4,
        "unrealizedPnlUsd": 40, "updatedAt": NOW_MS
    }))
    .unwrap()
}

/// Events two days apart, the first one tomorrow, so none blocks the order.
fn calendar() -> Vec<EconomicEvent> {
    const DAY_MS: i64 = 86_400_000;
    (0..EVENTS)
        .map(|index| EconomicEvent {
            id: format!("US-NFP-{index}"),
            title: "US Non-Farm Payrolls & Unemployment Rate (BLS)".to_owned(),
            country: EconomicCountry::Us,
            institution: "U.S. Bureau of Labor Statistics".to_owned(),
            impact: EventImpact::High,
            scheduled_at: at(NOW_MS + DAY_MS * (1 + 2 * index)),
            affected_assets: Vec::new(),
            source_url: "https://www.bls.gov/schedule/news_release/empsit.htm".to_owned(),
        })
        .collect()
}

fn pre_trade(c: &mut Criterion) {
    let instruments = InstrumentRegistry::load().unwrap();
    let quote = quote();
    let portfolio = portfolio();
    let calendar = calendar();
    let policy = RiskPolicy {
        blackout_window_enabled: true,
        ..RiskPolicy::default()
    };
    let today = Date::constant(2026, 1, 1);
    let subject = BudgetSubject::Bot(BOT_ULID.parse().unwrap());
    let budget = Budget {
        max_order_notional: usd("10000"),
        max_orders_per_day: 50,
        max_loss_per_day: usd("500"),
        expires_at: Some(at(NOW_MS + 86_400_000)),
    };
    let usage = BudgetUsage {
        trading_day: today,
        orders_today: 3,
        loss_today: usd("12.50"),
    };
    let request = PreTradeRequest {
        instrument: instruments.get("BTC/USD").unwrap(),
        quote: &quote,
        portfolio: &portfolio,
        book_position_qty: Qty::ZERO,
        policy: &policy,
        side: OrderSide::Buy,
        qty: Qty::try_from("0.1").unwrap(),
        order_price: Price::try_from("60000").unwrap(),
        spread_bps: Some(1.5),
        reduce_only: false,
        requested_mode: RequestedMode::Paper,
    };
    let judge = || {
        let context = EvalContext::for_policy(&policy, at(NOW_MS), &calendar);
        evaluate_corrected_with_budget(
            black_box(&request),
            &context,
            &BudgetContext {
                subject: &subject,
                budget: &budget,
                usage: &usage,
                today,
            },
        )
    };
    let verdict = judge();
    // An order that is refused early would measure less work.
    assert!(verdict.approved, "{:?}", verdict.blocked_reasons);

    let mut group = c.benchmark_group("risk");
    group
        .sampling_mode(SamplingMode::Flat)
        .measurement_time(Duration::from_nanos(1))
        .sample_size(100_000)
        .nresamples(1_001)
        .throughput(Throughput::Elements(1))
        .bench_function("pre_trade_check", |b| b.iter(judge));
    group.finish();
}

criterion_group!(benches, pre_trade);
criterion_main!(benches);
