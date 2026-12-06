//! Criterion smoke benchmark for the research historical backtester.

use ap_backtest::{BacktestRequest, run_historical_backtest};
use ap_core::enums::{ProviderId, Timeframe};
use ap_strategy::StrategyId;
use ap_testkit::DatasetFixtures;
use criterion::{Criterion, black_box, criterion_group, criterion_main};
use jiff::Timestamp;

fn benchmark_backtest(c: &mut Criterion) {
    let Ok(dataset) = DatasetFixtures::new().load("btc_1h") else {
        return;
    };
    let Ok(generated_at) = Timestamp::from_millisecond(1_767_225_600_000) else {
        return;
    };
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

    c.bench_function("backtest_ema_3000", |b| {
        b.iter(|| {
            run_historical_backtest(
                black_box(&request),
                black_box(&dataset.candles),
                ProviderId::Coinbase,
                generated_at,
            )
        });
    });
}

criterion_group!(benches, benchmark_backtest);
criterion_main!(benches);
