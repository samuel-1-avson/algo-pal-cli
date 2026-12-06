//! Measures the 1,000,000-bar single-strategy backtest requirement.
//!
//! Run with: `cargo run --release -p ap-backtest --example perf_1m`.

#![allow(clippy::print_stdout)]

use std::time::Instant;

use ap_backtest::{BacktestRequest, run_historical_backtest};
use ap_core::enums::{ProviderId, Timeframe};
use ap_strategy::StrategyId;
use ap_testkit::DatasetFixtures;
use jiff::Timestamp;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    const BARS: usize = 1_000_000;
    let dataset = DatasetFixtures::new().load("btc_1h")?;
    let base = dataset.candles;
    let start = Timestamp::from_millisecond(1_700_000_000_000)?;
    let mut candles = Vec::with_capacity(BARS);
    for index in 0..BARS {
        let mut candle = base[index % base.len()];
        candle.time = Timestamp::from_millisecond(
            start.as_millisecond() + i64::try_from(index).unwrap_or(0) * 3_600_000,
        )?;
        candles.push(candle);
    }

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

    let started = Instant::now();
    let result = run_historical_backtest(&request, &candles, ProviderId::Coinbase, start)?;
    let elapsed = started.elapsed();
    println!(
        "bars={} elapsed_ms={} trades={} final_equity={:.2}",
        candles.len(),
        elapsed.as_millis(),
        result.trades.len(),
        result.final_equity
    );
    Ok(())
}
