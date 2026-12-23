//! Speed of the indicator batch functions over 3,000 bars (`V-06`).
//!
//! One sample is one call. That the numbers are right is checked elsewhere, by
//! the golden files of `ap-indicators/tests`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;
use std::time::Duration;

use ap_indicators::{momentum, trend};
use ap_testkit::DatasetFixtures;
use criterion::{Criterion, SamplingMode, Throughput, criterion_group, criterion_main};

fn indicators(c: &mut Criterion) {
    let closes: Vec<f64> = DatasetFixtures::new()
        .load("btc_1h")
        .expect("the frozen BTC bars are there")
        .candles
        .iter()
        .map(|candle| candle.close.to_string().parse().unwrap())
        .collect();
    assert_eq!(closes.len(), 3_000);

    let mut group = c.benchmark_group("indicators");
    group
        .sampling_mode(SamplingMode::Flat)
        .measurement_time(Duration::from_nanos(1))
        .sample_size(100_000)
        .nresamples(1_001)
        .throughput(Throughput::Elements(3_000));
    group.bench_function("sma_20_3000", |b| {
        b.iter(|| trend::sma(black_box(&closes), black_box(20)));
    });
    group.bench_function("ema_20_3000", |b| {
        b.iter(|| trend::ema(black_box(&closes), black_box(20)));
    });
    group.bench_function("rsi_14_3000", |b| {
        b.iter(|| momentum::rsi(black_box(&closes), black_box(14)));
    });
    group.finish();
}

criterion_group!(benches, indicators);
criterion_main!(benches);
