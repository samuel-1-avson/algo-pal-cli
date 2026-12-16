//! Property tests for `ap-risk` pre-trade risk caps, kill-switch idempotency,
//! UTC / DST day-roll monotonicity, and budget enforcement (`T-06`).
//!
//! Deterministic fixed seeds keep CI failures directly reproducible; every test
//! name contains `proptest` so the Plan v2 `T-06` filter executes the full suite.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_core::enums::OrderSide;
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{Budget, BudgetSubject, KillSwitchLevel};
use ap_core::money::{Currency, Money, Price, Qty};
use ap_core::types::{Instrument, MarketQuote, PortfolioState, RiskPolicy};
use ap_risk::day_roll::{roll, trading_day};
use ap_risk::{
    BlackoutStatus, BudgetContext, BudgetUsage, EvalContext, OrderFacts, PreTradeRequest,
    RequestedMode, evaluate_corrected, evaluate_corrected_with_budget, kill_switch,
};
use jiff::Timestamp;
use jiff::civil::Date;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::json;

/// Fixed seed recorded for deterministic CI reproduction (`T-06`).
const SEED_RISK: u64 = 0x5EED_0602;
/// `2026-01-01T00:00:00Z`.
const BASE_MS: i64 = 1_767_225_600_000;
/// Valid ULID for budget subject tests.
const BOT_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

fn cfg(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(SEED_RISK),
        ..ProptestConfig::default()
    }
}

fn btc() -> Instrument {
    InstrumentRegistry::load()
        .expect("registry")
        .get("BTC/USD")
        .expect("BTC/USD")
        .clone()
}

fn quote(price: i64, at_ms: i64) -> MarketQuote {
    serde_json::from_value(json!({
        "ask": price + 1, "assetClass": "CRYPTO", "bid": (price - 1).max(1), "change24h": 0,
        "changePct24h": 0.0, "dataQualityScore": 99, "exchange": "Hyperliquid",
        "fundingRate": 0.0001, "high24h": price, "instrumentType": "SPOT",
        "latencyMs": 10, "low24h": price, "name": "BTC/USD", "openInterest": 500_000,
        "prevClose": price, "price": price, "provider": "HYPERLIQUID",
        "receivedAt": at_ms, "sessionState": "OPEN_24_7", "status": "LIVE",
        "symbol": "BTC/USD", "timestamp": at_ms, "tradableInPaper": true,
        "volume24h": 1_000_000_000_u64
    }))
    .expect("quote")
}

fn portfolio(equity: i64, cash: i64, daily_pnl_pct: f64) -> PortfolioState {
    serde_json::from_value(json!({
        "attribution": [], "cashBalanceUsd": cash, "dailyPnlPct": daily_pnl_pct,
        "dailyStartEquityUsd": equity, "drawdownPct": 0, "equityHistory": [],
        "equityUsd": equity, "filledOrdersCount": 0, "leverage": 0, "lockedMarginUsd": 0,
        "mode": "PAPER", "netDepositsUsd": equity, "openOrdersCount": 0,
        "peakEquityUsd": equity, "positions": [], "realizedPnlUsd": 0,
        "startingCapitalUsd": equity, "totalFeesUsd": 0, "unrealizedPnlUsd": 0,
        "updatedAt": BASE_MS
    }))
    .expect("portfolio")
}

fn clear_context(policy: &RiskPolicy) -> EvalContext {
    let now = Timestamp::from_millisecond(BASE_MS).unwrap();
    EvalContext::new(now, BlackoutStatus::for_policy(policy, now, &[]))
}

proptest! {
    #![proptest_config(cfg(256))]

    /// Invariant: no risk-increasing order approved by `evaluate_corrected` ever
    /// breaches the Live lock, kill switch, max order notional, position
    /// concentration, gross/net leverage, daily loss breaker, or available cash.
    #[test]
    fn proptest_no_accepted_order_breaches_risk_limits(
        equity in 10_000_i64..=500_000,
        cash_pct in 0_i64..=100,
        price_usd in 100_i64..=100_000,
        qty_milli in 1_i64..=50_000,
        max_order_usd in 500_i64..=200_000,
        max_conc_pct in 5_u32..=100,
        max_gross_x10 in 5_u32..=30,
        max_daily_loss_pct in 1_u32..=25,
        daily_pnl_bps in -3_000_i32..=1_000,
        kill_on in any::<bool>(),
        live_requested in any::<bool>(),
    ) {
        let inst = btc();
        let q = quote(price_usd, BASE_MS);
        let cash = (equity * cash_pct) / 100;
        let daily_pnl_pct = f64::from(daily_pnl_bps) / 100.0;
        let port = portfolio(equity, cash, daily_pnl_pct);

        let policy = RiskPolicy {
            max_order_notional_usd: Decimal::from(max_order_usd),
            max_position_concentration_pct: f64::from(max_conc_pct),
            max_gross_leverage: f64::from(max_gross_x10) / 10.0,
            max_net_leverage: f64::from(max_gross_x10) / 10.0,
            max_daily_loss_pct: f64::from(max_daily_loss_pct),
            kill_switch_active: kill_on,
            kill_switch_level: kill_on.then_some(KillSwitchLevel::HaltNew),
            ..RiskPolicy::default()
        };

        let order_qty = Qty::try_from(Decimal::new(qty_milli, 3)).expect("qty");
        let order_px = Price::try_from(Decimal::from(price_usd)).expect("px");
        let req = PreTradeRequest {
            instrument: &inst,
            quote: &q,
            portfolio: &port,
            book_position_qty: Qty::ZERO,
            policy: &policy,
            side: OrderSide::Buy,
            qty: order_qty,
            order_price: order_px,
            spread_bps: Some(1.0),
            reduce_only: false,
            requested_mode: if live_requested { RequestedMode::Live } else { RequestedMode::Paper },
        };
        let ctx = clear_context(&policy);

        let eval = evaluate_corrected(&req, &ctx);
        if eval.approved {
            prop_assert!(!live_requested, "seed={SEED_RISK:#x}: live order approved");
            prop_assert!(!kill_on, "seed={SEED_RISK:#x}: order approved under kill switch");
            prop_assert!(
                daily_pnl_pct > -policy.max_daily_loss_pct,
                "seed={SEED_RISK:#x}: order approved past daily loss cap ({daily_pnl_pct}% <= -{}%)",
                policy.max_daily_loss_pct
            );
            let notional_dec = order_qty.amount() * Decimal::from(price_usd);
            let notional = notional_dec.to_f64().unwrap();
            let eq = Decimal::from(equity).to_f64().unwrap();
            let pos_pct = (notional / eq) * 100.0;
            let gross_lev = notional / eq;
            prop_assert!(
                notional_dec <= Decimal::from(max_order_usd),
                "seed={SEED_RISK:#x}: notional {notional_dec} > max_order_notional_usd {max_order_usd}"
            );
            prop_assert!(
                pos_pct <= policy.max_position_concentration_pct + 1e-6,
                "seed={SEED_RISK:#x}: concentration {pos_pct}% > max_position_concentration_pct {}",
                policy.max_position_concentration_pct
            );
            prop_assert!(
                gross_lev <= policy.max_gross_leverage + 1e-6,
                "seed={SEED_RISK:#x}: gross_lev {gross_lev} > max_gross_leverage {}",
                policy.max_gross_leverage
            );
            prop_assert!(
                notional_dec <= Decimal::from(cash),
                "seed={SEED_RISK:#x}: notional {notional_dec} > cash {cash}"
            );
        }
    }

    /// Invariant: kill switch evaluation is idempotent across repeated checks and
    /// all levels (`HaltNew`, `Flatten`, `Disconnect`) always block risk-increasing
    /// orders; `Disconnect` blocks even risk-reducing orders.
    #[test]
    fn proptest_kill_switch_levels_are_idempotent_and_block_risk_increasing_orders(
        level_idx in 0_u8..3,
        price_usd in 500_i64..=80_000,
        qty_milli in 10_i64..=5_000,
    ) {
        let level = match level_idx {
            0 => KillSwitchLevel::HaltNew,
            1 => KillSwitchLevel::Flatten,
            _ => KillSwitchLevel::Disconnect,
        };
        let policy = RiskPolicy {
            kill_switch_active: true,
            kill_switch_level: Some(level),
            ..RiskPolicy::default()
        };

        let inst = btc();
        let q = quote(price_usd, BASE_MS);
        let port = portfolio(100_000, 100_000, 0.0);
        let req = PreTradeRequest {
            instrument: &inst,
            quote: &q,
            portfolio: &port,
            book_position_qty: Qty::ZERO,
            policy: &policy,
            side: OrderSide::Buy,
            qty: Qty::try_from(Decimal::new(qty_milli, 3)).unwrap(),
            order_price: Price::try_from(Decimal::from(price_usd)).unwrap(),
            spread_bps: Some(1.0),
            reduce_only: false,
            requested_mode: RequestedMode::Paper,
        };
        let facts = OrderFacts::new(&req);

        // Pure kill-switch function is strictly idempotent and blocks new risk.
        let first = kill_switch(level, &req, &facts);
        let second = kill_switch(level, &req, &facts);
        prop_assert_eq!(&first, &second);
        prop_assert!(
            !first.passed,
            "seed={SEED_RISK:#x}: level {level:?} must block risk-increasing order"
        );

        // Disconnect blocks even a strictly reducing order.
        if matches!(level, KillSwitchLevel::Disconnect) {
            let reduce_req = PreTradeRequest {
                book_position_qty: Qty::try_from(Decimal::from(10)).unwrap(),
                side: OrderSide::Sell,
                reduce_only: true,
                ..req
            };
            let reduce_facts = OrderFacts::new(&reduce_req);
            let disc = kill_switch(level, &reduce_req, &reduce_facts);
            prop_assert!(!disc.passed, "Disconnect must block even reduce-only orders");
        }

        // End-to-end evaluator repeats produce byte-identical denials.
        let ctx = clear_context(&policy);
        let e1 = evaluate_corrected(&req, &ctx);
        let e2 = evaluate_corrected(&req, &ctx);
        prop_assert!(!e1.approved);
        prop_assert_eq!(e1.approved, e2.approved);
        prop_assert_eq!(e1.blocked_reasons, e2.blocked_reasons);
    }

    /// Invariant: UTC day roll never double-counts a trading day, never rolls on a
    /// repeated or backwards timestamp, and re-anchors baseline equity at most once
    /// per advancing UTC calendar date.
    #[test]
    fn proptest_utc_day_roll_never_double_counts_or_rolls_backwards(
        steps in prop::collection::vec((-172_800_i64..=259_200_i64, 50_000_i64..=250_000_i64), 1..40),
    ) {
        let mut last_rolled: Option<Date> = None;
        let mut baseline = Decimal::from(100_000);
        let mut rolled_dates = std::collections::BTreeSet::new();
        let mut now_ms = BASE_MS;

        for (delta_secs, equity_usd) in steps {
            now_ms = (now_ms + delta_secs * 1_000).max(BASE_MS - 30 * 86_400_000);
            let now = Timestamp::from_millisecond(now_ms).unwrap();
            let equity = Decimal::from(equity_usd);
            let date = trading_day(now, "UTC").expect("UTC date");
            let prev_last = last_rolled;
            let prev_baseline = baseline;

            let decision = roll(now, "UTC", last_rolled, baseline, equity).expect("roll");
            prop_assert_eq!(decision.trading_day, date);
            prop_assert_eq!(decision.time_zone, "UTC");

            match prev_last {
                None => {
                    prop_assert!(decision.rolled);
                    prop_assert!(!decision.went_backwards);
                    prop_assert_eq!(decision.new_start_equity, equity);
                }
                Some(prev) if date > prev => {
                    prop_assert!(decision.rolled);
                    prop_assert!(!decision.went_backwards);
                    prop_assert_eq!(decision.new_start_equity, equity);
                }
                Some(prev) if date == prev => {
                    prop_assert!(!decision.rolled, "same UTC day must never roll twice");
                    prop_assert!(!decision.went_backwards);
                    prop_assert_eq!(decision.new_start_equity, prev_baseline);
                }
                Some(_) => {
                    prop_assert!(!decision.rolled, "backwards clock must never roll");
                    prop_assert!(decision.went_backwards);
                    prop_assert_eq!(decision.new_start_equity, prev_baseline);
                }
            }

            if decision.rolled {
                prop_assert!(
                    rolled_dates.insert(decision.trading_day),
                    "seed={SEED_RISK:#x}: UTC date {} rolled twice!",
                    decision.trading_day
                );
                last_rolled = Some(decision.trading_day);
                baseline = decision.new_start_equity;
            }
        }
    }

    /// Invariant: IANA DST zones (23h spring-forward and 25h fall-back days) never
    /// double-roll a date or move the baseline intra-day.
    #[test]
    fn proptest_dst_zone_day_roll_never_double_counts_across_spring_and_fall(
        zone_idx in 0_u8..2,
        spring in any::<bool>(),
        hour_offsets in prop::collection::vec(0_i64..=96, 2..30),
    ) {
        let tz = if zone_idx == 0 { "America/New_York" } else { "Europe/London" };
        // 2026-03-07T00:00:00Z (spring DST window) or 2026-10-31T00:00:00Z (fall DST window).
        let anchor_ms: i64 = if spring { 1_772_841_600_000 } else { 1_793_404_800_000 };
        let mut sorted = hour_offsets;
        sorted.sort_unstable();

        let mut last_rolled: Option<Date> = None;
        let mut baseline = Decimal::from(100_000);
        let mut seen = std::collections::BTreeSet::new();

        for (i, hours) in sorted.into_iter().enumerate() {
            let now = Timestamp::from_millisecond(anchor_ms + hours * 3_600_000).unwrap();
            let eq = Decimal::from(100_000 + i64::try_from(i).unwrap() * 500);
            let res = roll(now, tz, last_rolled, baseline, eq).expect("dst roll");
            prop_assert!(!res.went_backwards);
            if res.rolled {
                prop_assert!(seen.insert(res.trading_day), "DST double-rolled {}", res.trading_day);
                last_rolled = Some(res.trading_day);
                baseline = res.new_start_equity;
            } else {
                prop_assert_eq!(res.new_start_equity, baseline);
            }
        }
    }

    /// Invariant: `evaluate_corrected_with_budget` rejects every risk-increasing
    /// order that breaches single-order notional, daily order count, daily loss,
    /// or budget expiry.
    #[test]
    fn proptest_budget_caps_block_over_budget_orders_without_exception(
        price_usd in 1_000_i64..=50_000,
        qty_hundredths in 1_i64..=500,
        max_order_usd in 500_i64..=20_000,
        max_orders_per_day in 1_u32..=10,
        orders_today in 0_u32..=15,
        max_daily_loss_usd in 100_i64..=5_000,
        loss_today_usd in 0_i64..=7_000,
        expired in any::<bool>(),
    ) {
        let inst = btc();
        let q = quote(price_usd, BASE_MS);
        let port = portfolio(1_000_000, 1_000_000, 0.0);
        let policy = RiskPolicy {
            max_order_notional_usd: Decimal::from(1_000_000),
            max_position_concentration_pct: 100.0,
            max_gross_leverage: 10.0,
            max_net_leverage: 10.0,
            ..RiskPolicy::default()
        };

        let order_qty = Qty::try_from(Decimal::new(qty_hundredths, 2)).unwrap();
        let notional = order_qty.amount() * Decimal::from(price_usd);
        let today = Date::constant(2026, 1, 1);

        let budget = Budget {
            max_order_notional: Money::new(Decimal::from(max_order_usd), Currency::Usd).unwrap(),
            max_orders_per_day,
            max_loss_per_day: Money::new(Decimal::from(max_daily_loss_usd), Currency::Usd).unwrap(),
            expires_at: if expired {
                Some(Timestamp::from_millisecond(BASE_MS - 1_000).unwrap())
            } else {
                Some(Timestamp::from_millisecond(BASE_MS + 86_400_000).unwrap())
            },
        };
        let usage = BudgetUsage {
            trading_day: today,
            orders_today,
            loss_today: Money::new(Decimal::from(loss_today_usd), Currency::Usd).unwrap(),
        };
        let subject = BudgetSubject::Bot(BOT_ULID.parse().unwrap());
        let budget_ctx = BudgetContext {
            subject: &subject,
            budget: &budget,
            usage: &usage,
            today,
        };

        let req = PreTradeRequest {
            instrument: &inst,
            quote: &q,
            portfolio: &port,
            book_position_qty: Qty::ZERO,
            policy: &policy,
            side: OrderSide::Buy,
            qty: order_qty,
            order_price: Price::try_from(Decimal::from(price_usd)).unwrap(),
            spread_bps: Some(1.0),
            reduce_only: false,
            requested_mode: RequestedMode::Paper,
        };
        let ctx = clear_context(&policy);

        let eval = evaluate_corrected_with_budget(&req, &ctx, &budget_ctx);
        let breached = expired
            || notional > Decimal::from(max_order_usd)
            || orders_today >= max_orders_per_day
            || loss_today_usd >= max_daily_loss_usd;
        if breached {
            prop_assert!(
                !eval.approved,
                "seed={SEED_RISK:#x}: budget-breaching order approved (expired={expired}, notional={notional} vs {max_order_usd}, orders={orders_today}/{max_orders_per_day}, loss={loss_today_usd}/{max_daily_loss_usd})"
            );
        }
    }
}
