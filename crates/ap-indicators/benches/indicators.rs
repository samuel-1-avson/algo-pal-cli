//! Criterion smoke benchmarks for the indicator batch functions.

use ap_indicators::{momentum, trend};
use ap_testkit::DatasetFixtures;
use criterion::{Criterion, black_box, criterion_group, criterion_main};

fn benchmark_indicators(c: &mut Criterion) {
    let Ok(dataset) = DatasetFixtures::new().load("btc_1h") else {
        return;
    };
    let closes: Vec<f64> = dataset
        .candles
        .iter()
        .map(|candle| candle.close.to_string().parse().unwrap_or(f64::NAN))
        .collect();

    c.bench_function("sma_20_3000", |b| {
        b.iter(|| trend::sma(black_box(&closes), black_box(20)));
    });
    c.bench_function("ema_20_3000", |b| {
        b.iter(|| trend::ema(black_box(&closes), black_box(20)));
    });
    c.bench_function("rsi_14_3000", |b| {
        b.iter(|| momentum::rsi(black_box(&closes), black_box(14)));
    });
}

criterion_group!(benches, benchmark_indicators);
criterion_main!(benches);
