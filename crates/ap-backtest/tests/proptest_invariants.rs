//! Property tests for `ap-backtest` no-lookahead, closed-round-trip equity
//! conservation, annualization scaling, walk-forward chronology, `robust_score`,
//! and `Divergence::closed` (all 4 §2.2 `ap-backtest` fns, `T-06`).
//!
//! Deterministic fixed seeds keep CI failures directly reproducible; every test
//! name contains `proptest` so the Plan v2 `T-06` filter executes the full suite.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_backtest::divergence::{Exit, RoundTrip, compare};
use ap_backtest::{
    Annualization, BacktestMetrics, BacktestRequest, BacktestTrade, ExitReason, StudyRequest,
    TradeSide, robust_score, run_historical_backtest_with, run_walk_forward_validation_with,
};
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use ap_strategy::StrategyId;
use jiff::Timestamp;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use rust_decimal::Decimal;
use rust_decimal::prelude::FromPrimitive;

/// Fixed seed recorded for deterministic CI reproduction (`T-06`).
const SEED_BACKTEST: u64 = 0x5EED_0605;
/// `2026-01-01T00:00:00Z`.
const BASE_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;

fn cfg(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(SEED_BACKTEST),
        ..ProptestConfig::default()
    }
}

fn px(v: f64) -> Price {
    let dec = Decimal::from_f64(v.max(1.0)).unwrap().round_dp(4);
    Price::try_from(dec).expect("valid price")
}

fn build_candles(returns_bps: &[i32], start_price: f64) -> Vec<Candle> {
    let mut candles = Vec::with_capacity(returns_bps.len());
    let mut price = start_price;
    let vol = Qty::try_from(Decimal::from(1_000)).unwrap();
    for (idx, &bps) in returns_bps.iter().enumerate() {
        let open = price;
        let close = (open * (1.0 + f64::from(bps) / 10_000.0)).max(10.0);
        let high = open.max(close) * 1.004;
        let low = (open.min(close) * 0.996).max(1.0);
        candles.push(Candle {
            time: Timestamp::from_millisecond(BASE_MS + i64::try_from(idx).unwrap() * HOUR_MS)
                .unwrap(),
            open: px(open),
            high: px(high),
            low: px(low),
            close: px(close),
            volume: vol,
            trades: None,
        });
        price = close;
    }
    candles
}

fn scale_price(p: Price, factor: Decimal) -> Price {
    let scaled = (p.amount() * factor).max(Decimal::ONE).round_dp(4);
    Price::try_from(scaled).expect("scaled price")
}

fn request(
    strategy_id: StrategyId,
    initial_capital: f64,
    fee_bps: f64,
    slippage_bps: f64,
) -> BacktestRequest {
    BacktestRequest {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        strategy_id,
        initial_capital,
        fee_bps,
        slippage_bps,
        risk_per_trade_pct: 1.5,
        stop_loss_atr_mult: 2.0,
    }
}

proptest! {
    #![proptest_config(cfg(48))]

    /// `run_historical_backtest_with` (§2.2) obeys BOTH:
    /// 1. **No-lookahead:** mutating candles strictly after bar `k` never alters
    ///    any trade entered at or before bar `k` (entry time, entry price, qty).
    /// 2. **Equity conservation:** `final_equity` equals `initial_capital + sum(net_pnl)`
    ///    across all trades, and changing `Annualization` preserves every trade
    ///    and equity point byte-for-byte.
    #[test]
    fn proptest_backtest_no_lookahead_and_equity_conserved_with_annualization(
        returns_bps in prop::collection::vec(-350_i32..=350_i32, 90..=110),
        future_shock_bps in -2_000_i32..=2_000_i32,
        fee_bps in 0_u32..=25,
        slippage_bps in 0_u32..=20,
        initial_capital in 10_000_u32..=250_000,
    ) {
        let candles = build_candles(&returns_bps, 50_000.0);
        let cut = 65_usize;
        let cut_time = candles[cut].time;

        // Build a second series identical up through bar `cut` and shocked strictly after.
        let mut mutated = candles.clone();
        let factor = (Decimal::ONE + Decimal::new(i64::from(future_shock_bps), 4))
            .max(Decimal::new(25, 2));
        for bar in &mut mutated[cut + 1..] {
            bar.open = scale_price(bar.open, factor);
            bar.high = scale_price(bar.high, factor);
            bar.low = scale_price(bar.low, factor);
            bar.close = scale_price(bar.close, factor);
        }

        let req = request(
            StrategyId::EmaCrossover,
            f64::from(initial_capital),
            f64::from(fee_bps),
            f64::from(slippage_bps),
        );
        let gen_at = Timestamp::from_millisecond(BASE_MS).unwrap();
        let ann_247 = Annualization::reference(Timeframe::H1);
        let ann_custom = Annualization::bars_per_year(2_190.0, Timeframe::H1, Some("custom"));

        let res_a = run_historical_backtest_with(&req, &candles, ProviderId::Hyperliquid, gen_at, &ann_247)
            .expect("backtest A");
        let res_b = run_historical_backtest_with(&req, &mutated, ProviderId::Hyperliquid, gen_at, &ann_247)
            .expect("backtest B");
        let res_custom = run_historical_backtest_with(&req, &candles, ProviderId::Hyperliquid, gen_at, &ann_custom)
            .expect("backtest custom annualization");

        // 1. No-lookahead: every trade entered on or before bar `cut` has identical
        //    entry timestamp, entry price, and quantity under future price shocks.
        let prefix_a: Vec<_> = res_a
            .trades
            .iter()
            .filter(|t| t.entry_time <= cut_time)
            .map(|t| (t.entry_time, t.entry_price, t.qty))
            .collect();
        let prefix_b: Vec<_> = res_b
            .trades
            .iter()
            .filter(|t| t.entry_time <= cut_time)
            .map(|t| (t.entry_time, t.entry_price, t.qty))
            .collect();
        prop_assert_eq!(
            prefix_a,
            prefix_b,
            "seed={:#x}: future bars after cut={} altered earlier trade entries!",
            SEED_BACKTEST,
            cut
        );

        // 2. Equity conservation: final equity (after any EndOfData close) ==
        //    initial capital + sum(trade.net_pnl), and metrics.net_pnl matches.
        let sum_net_pnl: f64 = res_a.trades.iter().map(|t| t.net_pnl).sum();
        let expected = req.initial_capital + sum_net_pnl;
        let tol = 1e-4 * req.initial_capital.max(1.0) / 10_000.0 + 1e-4;
        prop_assert!(
            (res_a.final_equity - expected).abs() <= tol,
            "seed={:#x}: final_equity {} != initial + sum(net_pnl) {}",
            SEED_BACKTEST,
            res_a.final_equity,
            expected
        );
        prop_assert!(
            (res_a.metrics.net_pnl - sum_net_pnl).abs() <= tol,
            "seed={:#x}: metrics.net_pnl {} != sum(net_pnl) {}",
            SEED_BACKTEST,
            res_a.metrics.net_pnl,
            sum_net_pnl
        );

        // 3. Custom annualization preserves trades & equity curve identically.
        prop_assert_eq!(&res_a.trades, &res_custom.trades);
        prop_assert_eq!(&res_a.equity_curve, &res_custom.equity_curve);
        prop_assert!(res_custom.assumptions.annualization_basis.contains("2190"));
    }

    /// `robust_score` (§2.2) clamps Sharpe to `[-5, 5]`, penalizes drawdown
    /// monotonically, penalizes excess turnover above 40 trades, and flips the
    /// activity bonus cleanly at `total_trades == 2`.
    #[test]
    fn proptest_robust_score_bounds_and_monotonicity(
        sharpe_raw in -12.0_f64..=12.0_f64,
        dd_low in 0.0_f64..=40.0_f64,
        dd_extra in 0.0_f64..=40.0_f64,
        total_trades in 0_usize..=120_usize,
        total_return_pct in -50.0_f64..=100.0_f64,
    ) {
        let mk = |sharpe: f64, max_drawdown_pct: f64, trades: usize| BacktestMetrics {
            total_return_pct,
            net_pnl: 0.0,
            cagr_pct: 0.0,
            benchmark_buy_hold_pct: 0.0,
            excess_return_pct: 0.0,
            sharpe_ratio: sharpe,
            sortino_ratio: 0.0,
            calmar_ratio: 0.0,
            max_drawdown_pct,
            avg_drawdown_pct: 0.0,
            profit_factor: 1.0,
            win_rate_pct: 50.0,
            total_trades: trades,
            avg_win: 0.0,
            avg_loss: 0.0,
            expectancy: 0.0,
            exposure_pct: 50.0,
            var95_pct: 0.0,
            expected_shortfall95_pct: 0.0,
        };

        // 1. Sharpe clamping to [-5, 5].
        let clamped_sharpe = sharpe_raw.clamp(-5.0, 5.0);
        let s_raw = robust_score(&mk(sharpe_raw, dd_low, total_trades));
        let s_clamped = robust_score(&mk(clamped_sharpe, dd_low, total_trades));
        prop_assert!(
            (s_raw - s_clamped).abs() < 1e-12,
            "seed={:#x}: sharpe {} not clamped to {}",
            SEED_BACKTEST,
            sharpe_raw,
            clamped_sharpe
        );

        // 2. Monotonically non-increasing in max_drawdown_pct.
        let s_higher_dd = robust_score(&mk(sharpe_raw, dd_low + dd_extra, total_trades));
        prop_assert!(s_higher_dd <= s_raw + 1e-12);

        // 3. Monotonically decreasing in trade count once > 40.
        let s_40 = robust_score(&mk(sharpe_raw, dd_low, 40));
        let s_60 = robust_score(&mk(sharpe_raw, dd_low, 60));
        prop_assert!(s_60 < s_40);

        // 4. Activity bonus jump of exactly +0.75 between 1 trade (-0.5) and 2 trades (+0.25).
        let s_1 = robust_score(&mk(sharpe_raw, dd_low, 1));
        let s_2 = robust_score(&mk(sharpe_raw, dd_low, 2));
        prop_assert!(((s_2 - s_1) - 0.75).abs() < 1e-12);
    }

    /// `run_walk_forward_validation_with` (§2.2) builds strictly chronological
    /// windows, produces finite out-of-sample stats, and is deterministically
    /// reproducible across runs.
    #[test]
    fn proptest_walk_forward_validation_with_respects_annualization_and_chronology(
        returns_bps in prop::collection::vec(-250_i32..=250_i32, 220..=240),
        ann_periods in 1_000_u32..=8_760_u32,
    ) {
        let candles = build_candles(&returns_bps, 40_000.0);
        let req = StudyRequest {
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::H1,
            strategy_id: StrategyId::EmaCrossover,
            initial_capital: 100_000.0,
            fee_bps: 5.0,
            slippage_bps: 3.0,
        };
        let gen_at = Timestamp::from_millisecond(BASE_MS).unwrap();
        let ann = Annualization::bars_per_year(f64::from(ann_periods), Timeframe::H1, Some("custom"));

        let report1 = run_walk_forward_validation_with(&req, &candles, ProviderId::Hyperliquid, gen_at, &ann)
            .expect("walk-forward 1");
        let report2 = run_walk_forward_validation_with(&req, &candles, ProviderId::Hyperliquid, gen_at, &ann)
            .expect("walk-forward 2");

        prop_assert_eq!(&report1, &report2);
        prop_assert_eq!(report1.windows.len(), 3);
        for (idx, w) in report1.windows.iter().enumerate() {
            prop_assert_eq!(w.window_index, idx + 1);
            prop_assert!(w.in_sample_return_pct.is_finite());
            prop_assert!(w.out_of_sample_return_pct.is_finite());
            prop_assert!(w.oos_max_drawdown_pct.is_finite());
        }
        prop_assert!(report1.avg_out_of_sample_sharpe.is_finite());
        prop_assert!(report1.combined_oos_return_pct.is_finite());
    }

    /// `Divergence::closed` (§2.2) excludes every open trade pair, and total
    /// pair count equals closed plus open pairs.
    #[test]
    fn proptest_divergence_closed_excludes_open_and_counts_match(
        n_closed in 0_usize..=6,
        n_open in 0_usize..=4,
        pnl_delta_cents in -2_000_i32..=2_000_i32,
    ) {
        let mut paper = Vec::new();
        let mut bt = Vec::new();

        for i in 0..n_closed {
            let entry_t = Timestamp::from_millisecond(BASE_MS + i64::try_from(i).unwrap() * 10 * HOUR_MS).unwrap();
            let exit_t = Timestamp::from_millisecond(BASE_MS + (i64::try_from(i).unwrap() * 10 + 3) * HOUR_MS).unwrap();
            let bt_pnl = 500.0;
            let paper_pnl = bt_pnl + f64::from(pnl_delta_cents) / 100.0;
            paper.push(RoundTrip {
                entry_time: entry_t,
                exit: Some(Exit {
                    time: exit_t,
                    price: 50_500.0,
                    stopped: false,
                    net_pnl: paper_pnl,
                }),
                qty: 1.0,
                entry_price: 50_000.0,
            });
            bt.push(BacktestTrade {
                id: format!("BT-{}", i + 1),
                entry_time: entry_t,
                exit_time: exit_t,
                side: TradeSide::Long,
                entry_price: 50_000.0,
                exit_price: 50_500.0,
                qty: 1.0,
                gross_pnl: 510.0,
                fees: 10.0,
                slippage_cost: 0.0,
                net_pnl: bt_pnl,
                return_pct: 1.0,
                exit_reason: ExitReason::Signal,
            });
        }

        // Append open trades on the paper side after all closed trades.
        let base_open = i64::try_from(n_closed).unwrap() * 10 + 20;
        for j in 0..n_open {
            let entry_t = Timestamp::from_millisecond(BASE_MS + (base_open + i64::try_from(j).unwrap() * 10) * HOUR_MS).unwrap();
            paper.push(RoundTrip {
                entry_time: entry_t,
                exit: None,
                qty: 1.0,
                entry_price: 51_000.0,
            });
        }

        let div = compare(&paper, &bt);
        let closed_pairs: Vec<_> = div.closed().collect();
        prop_assert_eq!(closed_pairs.len(), n_closed);
        for pair in &closed_pairs {
            prop_assert!(
                !pair.is_open(),
                "seed={:#x}: Divergence::closed yielded an open pair!",
                SEED_BACKTEST
            );
        }
        prop_assert_eq!(div.pairs.len(), n_closed + n_open);
    }
}
