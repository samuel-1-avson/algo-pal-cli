//! Speed of the research backtester and of a CPCV study (`V-06`).
//!
//! One sample is one whole run, so that p95 is the time of a slow run and not of
//! a slow average. The backtester computes with `f64`, as the reference does
//! (`D-020`); exact decimal accounting is measured in
//! `ap-oms/benches/append_scaling.rs`.
//!
//! The frozen dataset has 3,000 bars. Longer series are mirrored copies of it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;
use std::time::Duration;

use ap_backtest::{
    BacktestRequest, CpcvConfig, StudyRequest, run_cpcv_validation, run_historical_backtest,
};
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_strategy::StrategyId;
use ap_testkit::{DatasetFixtures, mirrored};
use criterion::{Criterion, SamplingMode, Throughput, criterion_group, criterion_main};
use jiff::Timestamp;

const FROZEN_NOW_MS: i64 = 1_767_225_600_000;

fn bars(count: usize) -> Vec<Candle> {
    let dataset = DatasetFixtures::new()
        .load("btc_1h")
        .expect("the frozen BTC bars are there");
    mirrored(&dataset.candles, count)
}

fn backtests(c: &mut Criterion) {
    let generated_at = Timestamp::from_millisecond(FROZEN_NOW_MS).unwrap();
    let request = BacktestRequest {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: 4.0,
        slippage_bps: 3.0,
        risk_per_trade_pct: 1.0,
        stop_loss_atr_mult: 2.0,
    };
    let mut group = c.benchmark_group("backtest");
    group
        .sampling_mode(SamplingMode::Flat)
        .measurement_time(Duration::from_nanos(1));

    for (count, samples) in [(3_000, 300), (10_000, 200)] {
        let candles = bars(count);
        let run = || {
            run_historical_backtest(
                black_box(&request),
                black_box(&candles),
                ProviderId::Coinbase,
                generated_at,
            )
            .expect("the backtest runs")
        };
        let result = run();
        assert_eq!(result.candle_count, count);
        assert!(!result.trades.is_empty(), "a backtest that never trades");

        group
            .sample_size(samples)
            .throughput(Throughput::Elements(count as u64))
            .bench_function(format!("ema_{count}"), |b| b.iter(run));
    }
    group.finish();
}

fn cpcv_study(c: &mut Criterion) {
    const BARS: usize = 5_000;
    let generated_at = Timestamp::from_millisecond(FROZEN_NOW_MS).unwrap();
    let request = StudyRequest {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: 4.0,
        slippage_bps: 3.0,
    };
    let config = CpcvConfig {
        groups: 6,
        test_groups: 2,
        ..CpcvConfig::default()
    };
    let candles = bars(BARS);
    let run = || {
        run_cpcv_validation(
            black_box(&request),
            black_box(&candles),
            ProviderId::Coinbase,
            generated_at,
            &config,
        )
        .expect("the study runs")
    };
    assert_eq!(run().folds.len(), 15);

    let mut group = c.benchmark_group("cpcv");
    group
        .sampling_mode(SamplingMode::Flat)
        .measurement_time(Duration::from_nanos(1))
        .sample_size(30)
        .throughput(Throughput::Elements(BARS as u64))
        .bench_function("6_groups_2_test_5000", |b| b.iter(run));
    group.finish();
}

criterion_group!(benches, backtests, cpcv_study);
criterion_main!(benches);
