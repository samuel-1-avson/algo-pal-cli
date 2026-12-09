//! Batch-equivalence and causality tests for the streaming indicators.
//!
//! Every stream is fed all five frozen datasets bar by bar and compared with
//! the batch function at the same index: `None` positions must match exactly
//! and numbers within `abs(a - b) <= max(1e-9 * max(|a|, |b|), 1e-12)`.
//! Multi-value streams are checked field by field. A prefix run of 1,500 bars
//! must also reproduce the first 1,500 updates of the full run, which proves
//! that no stream peeks at future bars.

#![allow(
    clippy::cast_precision_loss,
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::too_many_lines,
    clippy::unwrap_used
)]

use std::fmt::Debug;

use ap_core::types::Candle;
use ap_core::{Price, Qty};
use ap_indicators::streaming::{
    AdxStream, AtrStream, BollingerStream, CciStream, CmfStream, DonchianStream, EmaStream,
    HmaStream, IchimokuStream, KeltnerStream, LogReturnsStream, MacdStream, MfiStream, ObvStream,
    PearsonStream, RocStream, RsiStream, SmaStream, StochasticStream, StreamingIndicator,
    SupertrendStream, VwapStream, WilliamsRStream, WmaStream,
};
use ap_indicators::{CandleView, momentum, stats, trend, volatility, volume};
use ap_testkit::{CandleDataset, DATASET_IDS, DatasetFixtures};
use proptest::prelude::*;
use rust_decimal::Decimal;

/// Prefix length used by the causality test.
const PREFIX_BARS: usize = 1_500;

/// Loads every frozen dataset in manifest order.
fn datasets() -> Vec<CandleDataset> {
    let fixtures = DatasetFixtures::new();
    DATASET_IDS
        .iter()
        .map(|id| fixtures.load(id).expect("frozen dataset loads"))
        .collect()
}

/// Closing prices in dataset order.
fn closes_of(candles: &[Candle]) -> Vec<f64> {
    CandleView::series(candles)
        .into_iter()
        .map(|view| view.close)
        .collect()
}

/// Volumes in dataset order.
fn volumes_of(candles: &[Candle]) -> Vec<f64> {
    CandleView::series(candles)
        .into_iter()
        .map(|view| view.volume)
        .collect()
}

/// Runs one candle-driven stream over a whole series.
fn series<S>(mut stream: S, candles: &[Candle]) -> Vec<S::Output>
where
    S: StreamingIndicator,
{
    candles.iter().map(|candle| stream.update(candle)).collect()
}

/// Extracts one field from a multi-value stream series.
fn field<T>(values: &[T], extract: impl Fn(&T) -> Option<f64>) -> Vec<Option<f64>> {
    values.iter().map(extract).collect()
}

/// Compares one number with the parity tolerance.
fn assert_close(actual: f64, expected: f64, indicator: &str, dataset: &str, index: usize) {
    if actual.is_nan() && expected.is_nan() {
        return;
    }
    let tolerance = (1e-9 * actual.abs().max(expected.abs())).max(1e-12);
    let difference = (actual - expected).abs();
    assert!(
        difference <= tolerance,
        "{indicator} on {dataset}: mismatch at index {index}: actual {actual:?}, \
         expected {expected:?}, difference {difference:e}"
    );
}

/// Compares one nullable series with the batch series.
fn assert_series(actual: &[Option<f64>], expected: &[Option<f64>], indicator: &str, dataset: &str) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "{indicator} on {dataset}: length mismatch"
    );
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        match (actual, expected) {
            (None, None) => {}
            (Some(actual), Some(expected)) => {
                assert_close(*actual, *expected, indicator, dataset, index);
            }
            _ => panic!(
                "{indicator} on {dataset}: null mismatch at index {index}: \
                 actual {actual:?}, expected {expected:?}"
            ),
        }
    }
}

/// Compares one nullable scalar with the batch scalar.
fn assert_scalar(
    actual: Option<f64>,
    expected: Option<f64>,
    indicator: &str,
    dataset: &str,
    index: usize,
) {
    match (actual, expected) {
        (None, None) => {}
        (Some(actual), Some(expected)) => {
            assert_close(actual, expected, indicator, dataset, index);
        }
        _ => panic!(
            "{indicator} on {dataset}: null mismatch at index {index}: \
             actual {actual:?}, expected {expected:?}"
        ),
    }
}

/// Proves that a stream fed a prefix stops exactly where the full run does.
fn assert_prefix_causal<S, F>(
    indicator: &str,
    dataset: &str,
    candles: &[Candle],
    prefix: usize,
    make: F,
) where
    S: StreamingIndicator,
    S::Output: PartialEq + Debug,
    F: Fn() -> S,
{
    let mut prefix_stream = make();
    let prefix_values: Vec<S::Output> = candles[..prefix]
        .iter()
        .map(|candle| prefix_stream.update(candle))
        .collect();
    let mut full_stream = make();
    let full_values: Vec<S::Output> = candles
        .iter()
        .map(|candle| full_stream.update(candle))
        .collect();
    assert_eq!(
        prefix_values.as_slice(),
        &full_values[..prefix],
        "{indicator} on {dataset}: the first {prefix} updates differ between a prefix run and the full run"
    );
}

#[test]
fn sma_stream_matches_batch() {
    for dataset in datasets() {
        let closes = closes_of(&dataset.candles);
        let actual = series(SmaStream::new(20), &dataset.candles);
        assert_series(&actual, &trend::sma(&closes, 20), "sma(20)", &dataset.id);
    }
}

#[test]
fn ema_stream_matches_batch() {
    for dataset in datasets() {
        let closes = closes_of(&dataset.candles);
        let actual = series(EmaStream::new(20), &dataset.candles);
        assert_series(&actual, &trend::ema(&closes, 20), "ema(20)", &dataset.id);
    }
}

#[test]
fn wma_stream_matches_batch() {
    for dataset in datasets() {
        let closes = closes_of(&dataset.candles);
        let actual = series(WmaStream::new(20), &dataset.candles);
        assert_series(&actual, &trend::wma(&closes, 20), "wma(20)", &dataset.id);
    }
}

#[test]
fn hma_stream_matches_batch() {
    for dataset in datasets() {
        let closes = closes_of(&dataset.candles);
        let actual = series(HmaStream::new(20), &dataset.candles);
        assert_series(&actual, &trend::hma(&closes, 20), "hma(20)", &dataset.id);
    }
}

#[test]
fn donchian_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(DonchianStream::new(20), &dataset.candles);
        let expected = trend::donchian(&dataset.candles, 20);
        assert_series(
            &field(&actual, |value| value.upper),
            &expected.upper,
            "donchian.upper",
            &dataset.id,
        );
        assert_series(
            &field(&actual, |value| value.lower),
            &expected.lower,
            "donchian.lower",
            &dataset.id,
        );
    }
}

#[test]
fn supertrend_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(SupertrendStream::new(10, 3.0), &dataset.candles);
        let expected = trend::supertrend(&dataset.candles, 10, 3.0);
        assert_series(
            &field(&actual, |value| value.line),
            &expected.line,
            "supertrend.line",
            &dataset.id,
        );
        let dirs: Vec<_> = actual.iter().map(|value| value.dir).collect();
        assert_eq!(
            dirs, expected.dir,
            "supertrend.dir on {}: direction mismatch",
            dataset.id
        );
    }
}

#[test]
fn ichimoku_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(IchimokuStream::new(), &dataset.candles);
        let expected = trend::ichimoku(&dataset.candles);
        assert_series(
            &field(&actual, |value| value.tenkan),
            &expected.tenkan,
            "ichimoku.tenkan",
            &dataset.id,
        );
        assert_series(
            &field(&actual, |value| value.kijun),
            &expected.kijun,
            "ichimoku.kijun",
            &dataset.id,
        );
    }
}

#[test]
fn bollinger_stream_matches_batch() {
    for dataset in datasets() {
        let closes = closes_of(&dataset.candles);
        let actual = series(BollingerStream::new(20, 2.0), &dataset.candles);
        let expected = volatility::bollinger(&closes, 20, 2.0);
        assert_series(
            &field(&actual, |value| value.upper),
            &expected.upper,
            "bollinger.upper",
            &dataset.id,
        );
        assert_series(
            &field(&actual, |value| value.middle),
            &expected.middle,
            "bollinger.middle",
            &dataset.id,
        );
        assert_series(
            &field(&actual, |value| value.lower),
            &expected.lower,
            "bollinger.lower",
            &dataset.id,
        );
    }
}

#[test]
fn atr_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(AtrStream::new(14), &dataset.candles);
        assert_series(
            &actual,
            &volatility::atr(&dataset.candles, 14),
            "atr(14)",
            &dataset.id,
        );
    }
}

#[test]
fn keltner_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(KeltnerStream::new(20, 2.0), &dataset.candles);
        let expected = volatility::keltner(&dataset.candles, 20, 2.0);
        assert_series(
            &field(&actual, |value| value.upper),
            &expected.upper,
            "keltner.upper",
            &dataset.id,
        );
        assert_series(
            &field(&actual, |value| value.lower),
            &expected.lower,
            "keltner.lower",
            &dataset.id,
        );
    }
}

#[test]
fn adx_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(AdxStream::new(14), &dataset.candles);
        assert_series(
            &actual,
            &volatility::adx(&dataset.candles, 14),
            "adx(14)",
            &dataset.id,
        );
    }
}

#[test]
fn rsi_stream_matches_batch() {
    for dataset in datasets() {
        let closes = closes_of(&dataset.candles);
        let actual = series(RsiStream::new(14), &dataset.candles);
        assert_series(&actual, &momentum::rsi(&closes, 14), "rsi(14)", &dataset.id);
    }
}

#[test]
fn macd_stream_matches_batch() {
    for dataset in datasets() {
        let closes = closes_of(&dataset.candles);
        let actual = series(MacdStream::new(12, 26, 9), &dataset.candles);
        let expected = momentum::macd(&closes, 12, 26, 9);
        assert_series(
            &field(&actual, |value| value.line),
            &expected.line,
            "macd.line",
            &dataset.id,
        );
        assert_series(
            &field(&actual, |value| value.signal),
            &expected.signal,
            "macd.signal",
            &dataset.id,
        );
        assert_series(
            &field(&actual, |value| value.hist),
            &expected.hist,
            "macd.hist",
            &dataset.id,
        );
    }
}

#[test]
fn stochastic_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(StochasticStream::new(14, 3), &dataset.candles);
        let expected = momentum::stochastic(&dataset.candles, 14, 3);
        assert_series(
            &field(&actual, |value| value.k),
            &expected.k,
            "stochastic.k",
            &dataset.id,
        );
        assert_series(
            &field(&actual, |value| value.d),
            &expected.d,
            "stochastic.d",
            &dataset.id,
        );
    }
}

#[test]
fn cci_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(CciStream::new(20), &dataset.candles);
        assert_series(
            &actual,
            &momentum::cci(&dataset.candles, 20),
            "cci(20)",
            &dataset.id,
        );
    }
}

#[test]
fn williams_r_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(WilliamsRStream::new(14), &dataset.candles);
        assert_series(
            &actual,
            &momentum::williams_r(&dataset.candles, 14),
            "williams_r(14)",
            &dataset.id,
        );
    }
}

#[test]
fn roc_stream_matches_batch() {
    for dataset in datasets() {
        let closes = closes_of(&dataset.candles);
        let actual = series(RocStream::new(12), &dataset.candles);
        assert_series(&actual, &momentum::roc(&closes, 12), "roc(12)", &dataset.id);
    }
}

#[test]
fn vwap_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(VwapStream::new(), &dataset.candles);
        assert_series(
            &actual,
            &volume::vwap(&dataset.candles),
            "vwap",
            &dataset.id,
        );
    }
}

#[test]
fn obv_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(ObvStream::new(), &dataset.candles);
        assert_series(&actual, &volume::obv(&dataset.candles), "obv", &dataset.id);
    }
}

#[test]
fn mfi_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(MfiStream::new(14), &dataset.candles);
        assert_series(
            &actual,
            &volume::mfi(&dataset.candles, 14),
            "mfi(14)",
            &dataset.id,
        );
    }
}

#[test]
fn cmf_stream_matches_batch() {
    for dataset in datasets() {
        let actual = series(CmfStream::new(20), &dataset.candles);
        assert_series(
            &actual,
            &volume::cmf(&dataset.candles, 20),
            "cmf(20)",
            &dataset.id,
        );
    }
}

#[test]
fn pearson_stream_matches_prefix_batch() {
    for dataset in datasets() {
        let closes = closes_of(&dataset.candles);
        let volumes = volumes_of(&dataset.candles);
        let mut stream = PearsonStream::new();
        for index in 0..closes.len() {
            let actual = stream.update(closes[index], volumes[index]);
            let expected = stats::pearson_correlation(&closes[..=index], &volumes[..=index]);
            assert_scalar(
                actual,
                expected,
                "pearson(close, volume)",
                &dataset.id,
                index,
            );
        }
    }
}

#[test]
fn log_returns_stream_matches_batch() {
    for dataset in datasets() {
        let closes = closes_of(&dataset.candles);
        let expected = stats::log_returns(&closes);
        let mut stream = LogReturnsStream::new();
        let actual: Vec<f64> = closes
            .iter()
            .filter_map(|&close| stream.update(close))
            .collect();
        assert_eq!(
            actual.len(),
            expected.len(),
            "log_returns on {}: return count mismatch",
            dataset.id
        );
        for (index, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            assert_close(*actual, *expected, "log_returns", &dataset.id, index);
        }
    }
}

#[test]
fn alternate_periods_match_batch() {
    for dataset in datasets() {
        let candles = &dataset.candles;
        let closes = closes_of(candles);
        let name = dataset.id.as_str();

        assert_series(
            &series(SmaStream::new(1), candles),
            &trend::sma(&closes, 1),
            "sma(1)",
            name,
        );
        assert_series(
            &series(SmaStream::new(3), candles),
            &trend::sma(&closes, 3),
            "sma(3)",
            name,
        );
        assert_series(
            &series(EmaStream::new(2), candles),
            &trend::ema(&closes, 2),
            "ema(2)",
            name,
        );
        assert_series(
            &series(WmaStream::new(4), candles),
            &trend::wma(&closes, 4),
            "wma(4)",
            name,
        );
        assert_series(
            &series(HmaStream::new(1), candles),
            &trend::hma(&closes, 1),
            "hma(1)",
            name,
        );
        assert_series(
            &series(HmaStream::new(5), candles),
            &trend::hma(&closes, 5),
            "hma(5)",
            name,
        );
        assert_series(
            &series(HmaStream::new(9), candles),
            &trend::hma(&closes, 9),
            "hma(9)",
            name,
        );

        let donchian = series(DonchianStream::new(3), candles);
        let expected = trend::donchian(candles, 3);
        assert_series(
            &field(&donchian, |value| value.upper),
            &expected.upper,
            "donchian(3).upper",
            name,
        );
        assert_series(
            &field(&donchian, |value| value.lower),
            &expected.lower,
            "donchian(3).lower",
            name,
        );

        let supertrend = series(SupertrendStream::new(3, 2.0), candles);
        let expected = trend::supertrend(candles, 3, 2.0);
        assert_series(
            &field(&supertrend, |value| value.line),
            &expected.line,
            "supertrend(3,2).line",
            name,
        );
        let dirs: Vec<_> = supertrend.iter().map(|value| value.dir).collect();
        assert_eq!(
            dirs, expected.dir,
            "supertrend(3,2).dir on {name}: direction mismatch"
        );

        let bollinger = series(BollingerStream::new(7, 2.5), candles);
        let expected = volatility::bollinger(&closes, 7, 2.5);
        assert_series(
            &field(&bollinger, |value| value.upper),
            &expected.upper,
            "bollinger(7,2.5).upper",
            name,
        );
        assert_series(
            &field(&bollinger, |value| value.middle),
            &expected.middle,
            "bollinger(7,2.5).middle",
            name,
        );
        assert_series(
            &field(&bollinger, |value| value.lower),
            &expected.lower,
            "bollinger(7,2.5).lower",
            name,
        );

        assert_series(
            &series(AtrStream::new(3), candles),
            &volatility::atr(candles, 3),
            "atr(3)",
            name,
        );

        let keltner = series(KeltnerStream::new(5, 1.5), candles);
        let expected = volatility::keltner(candles, 5, 1.5);
        assert_series(
            &field(&keltner, |value| value.upper),
            &expected.upper,
            "keltner(5,1.5).upper",
            name,
        );
        assert_series(
            &field(&keltner, |value| value.lower),
            &expected.lower,
            "keltner(5,1.5).lower",
            name,
        );

        assert_series(
            &series(AdxStream::new(2), candles),
            &volatility::adx(candles, 2),
            "adx(2)",
            name,
        );
        assert_series(
            &series(RsiStream::new(3), candles),
            &momentum::rsi(&closes, 3),
            "rsi(3)",
            name,
        );

        let macd = series(MacdStream::new(3, 6, 2), candles);
        let expected = momentum::macd(&closes, 3, 6, 2);
        assert_series(
            &field(&macd, |value| value.line),
            &expected.line,
            "macd(3,6,2).line",
            name,
        );
        assert_series(
            &field(&macd, |value| value.signal),
            &expected.signal,
            "macd(3,6,2).signal",
            name,
        );
        assert_series(
            &field(&macd, |value| value.hist),
            &expected.hist,
            "macd(3,6,2).hist",
            name,
        );

        let stochastic = series(StochasticStream::new(5, 2), candles);
        let expected = momentum::stochastic(candles, 5, 2);
        assert_series(
            &field(&stochastic, |value| value.k),
            &expected.k,
            "stochastic(5,2).k",
            name,
        );
        assert_series(
            &field(&stochastic, |value| value.d),
            &expected.d,
            "stochastic(5,2).d",
            name,
        );

        assert_series(
            &series(CciStream::new(4), candles),
            &momentum::cci(candles, 4),
            "cci(4)",
            name,
        );
        assert_series(
            &series(WilliamsRStream::new(6), candles),
            &momentum::williams_r(candles, 6),
            "williams_r(6)",
            name,
        );
        assert_series(
            &series(RocStream::new(3), candles),
            &momentum::roc(&closes, 3),
            "roc(3)",
            name,
        );
        assert_series(
            &series(MfiStream::new(5), candles),
            &volume::mfi(candles, 5),
            "mfi(5)",
            name,
        );
        assert_series(
            &series(CmfStream::new(6), candles),
            &volume::cmf(candles, 6),
            "cmf(6)",
            name,
        );
    }
}

#[test]
fn zero_period_streams_emit_nothing() {
    let fixtures = DatasetFixtures::new();
    let dataset = fixtures.load(DATASET_IDS[0]).expect("frozen dataset loads");
    let candles = &dataset.candles[..100];
    let closes = closes_of(candles);

    let checks: [(&str, Vec<Option<f64>>); 14] = [
        ("sma(0)", series(SmaStream::new(0), candles)),
        ("ema(0)", series(EmaStream::new(0), candles)),
        ("wma(0)", series(WmaStream::new(0), candles)),
        ("hma(0)", series(HmaStream::new(0), candles)),
        (
            "bollinger(0)",
            field(&series(BollingerStream::new(0, 2.0), candles), |value| {
                value.middle
            }),
        ),
        ("atr(0)", series(AtrStream::new(0), candles)),
        (
            "keltner(0)",
            field(&series(KeltnerStream::new(0, 2.0), candles), |value| {
                value.upper
            }),
        ),
        ("adx(0)", series(AdxStream::new(0), candles)),
        ("rsi(0)", series(RsiStream::new(0), candles)),
        (
            "macd(0,26,9)",
            field(&series(MacdStream::new(0, 26, 9), candles), |value| {
                value.line
            }),
        ),
        (
            "stochastic(0,3)",
            field(&series(StochasticStream::new(0, 3), candles), |value| {
                value.k
            }),
        ),
        ("cci(0)", series(CciStream::new(0), candles)),
        ("williams_r(0)", series(WilliamsRStream::new(0), candles)),
        ("roc(0)", series(RocStream::new(0), candles)),
    ];
    for (indicator, values) in &checks {
        assert!(
            values.iter().all(Option::is_none),
            "{indicator} on {}: a zero period must emit only None values",
            dataset.id
        );
    }

    let donchian = series(DonchianStream::new(0), candles);
    assert!(
        donchian
            .iter()
            .all(|value| value.upper.is_none() && value.lower.is_none())
    );
    let supertrend = series(SupertrendStream::new(0, 3.0), candles);
    assert!(
        supertrend
            .iter()
            .all(|value| value.line.is_none() && value.dir.is_none())
    );
    assert!(
        series(MfiStream::new(0), candles)
            .iter()
            .all(Option::is_none)
    );
    assert!(
        series(CmfStream::new(0), candles)
            .iter()
            .all(Option::is_none)
    );

    // The batch functions agree that a zero period produces only nulls.
    assert!(trend::sma(&closes, 0).iter().all(Option::is_none));
    assert!(trend::hma(&closes, 0).iter().all(Option::is_none));
    assert!(momentum::rsi(&closes, 0).iter().all(Option::is_none));
    assert!(volume::mfi(candles, 0).iter().all(Option::is_none));
}

#[test]
fn streams_are_prefix_causal() {
    for dataset in datasets() {
        let candles = &dataset.candles;
        let prefix = PREFIX_BARS.min(candles.len() / 2);
        assert!(prefix > 0, "dataset {} is too short", dataset.id);
        let name = dataset.id.as_str();

        assert_prefix_causal("sma(20)", name, candles, prefix, || SmaStream::new(20));
        assert_prefix_causal("ema(20)", name, candles, prefix, || EmaStream::new(20));
        assert_prefix_causal("wma(20)", name, candles, prefix, || WmaStream::new(20));
        assert_prefix_causal("hma(20)", name, candles, prefix, || HmaStream::new(20));
        assert_prefix_causal("donchian(20)", name, candles, prefix, || {
            DonchianStream::new(20)
        });
        assert_prefix_causal("supertrend(10,3)", name, candles, prefix, || {
            SupertrendStream::new(10, 3.0)
        });
        assert_prefix_causal("ichimoku", name, candles, prefix, IchimokuStream::new);
        assert_prefix_causal("bollinger(20,2)", name, candles, prefix, || {
            BollingerStream::new(20, 2.0)
        });
        assert_prefix_causal("atr(14)", name, candles, prefix, || AtrStream::new(14));
        assert_prefix_causal("keltner(20,2)", name, candles, prefix, || {
            KeltnerStream::new(20, 2.0)
        });
        assert_prefix_causal("adx(14)", name, candles, prefix, || AdxStream::new(14));
        assert_prefix_causal("rsi(14)", name, candles, prefix, || RsiStream::new(14));
        assert_prefix_causal("macd(12,26,9)", name, candles, prefix, || {
            MacdStream::new(12, 26, 9)
        });
        assert_prefix_causal("stochastic(14,3)", name, candles, prefix, || {
            StochasticStream::new(14, 3)
        });
        assert_prefix_causal("cci(20)", name, candles, prefix, || CciStream::new(20));
        assert_prefix_causal("williams_r(14)", name, candles, prefix, || {
            WilliamsRStream::new(14)
        });
        assert_prefix_causal("roc(12)", name, candles, prefix, || RocStream::new(12));
        assert_prefix_causal("vwap", name, candles, prefix, VwapStream::new);
        assert_prefix_causal("obv", name, candles, prefix, ObvStream::new);
        assert_prefix_causal("mfi(14)", name, candles, prefix, || MfiStream::new(14));
        assert_prefix_causal("cmf(20)", name, candles, prefix, || CmfStream::new(20));
    }
}

#[test]
fn statistical_streams_are_prefix_causal() {
    for dataset in datasets() {
        let closes = closes_of(&dataset.candles);
        let volumes = volumes_of(&dataset.candles);
        let prefix = PREFIX_BARS.min(closes.len() / 2);
        assert!(prefix > 0, "dataset {} is too short", dataset.id);

        let mut prefix_pearson = PearsonStream::new();
        let prefix_values: Vec<Option<f64>> = (0..prefix)
            .map(|index| prefix_pearson.update(closes[index], volumes[index]))
            .collect();
        let mut full_pearson = PearsonStream::new();
        let full_values: Vec<Option<f64>> = (0..closes.len())
            .map(|index| full_pearson.update(closes[index], volumes[index]))
            .collect();
        assert_eq!(
            prefix_values.as_slice(),
            &full_values[..prefix],
            "pearson(close, volume) on {}: prefix run differs from the full run",
            dataset.id
        );

        let mut prefix_returns = LogReturnsStream::new();
        let prefix_values: Vec<Option<f64>> = closes[..prefix]
            .iter()
            .map(|&close| prefix_returns.update(close))
            .collect();
        let mut full_returns = LogReturnsStream::new();
        let full_values: Vec<Option<f64>> = closes
            .iter()
            .map(|&close| full_returns.update(close))
            .collect();
        assert_eq!(
            prefix_values.as_slice(),
            &full_values[..prefix],
            "log_returns on {}: prefix run differs from the full run",
            dataset.id
        );
    }
}

// ---------------------------------------------------------------------------
// ADX warm-up parity
// ---------------------------------------------------------------------------

/// Narrows a test-local index or residue, panicking if it would not fit.
fn narrow<T: TryFrom<usize>>(value: usize) -> T {
    T::try_from(value)
        .ok()
        .expect("test value fits the target type")
}

/// One frozen candle reused as a timestamp source by the synthetic series.
fn template_candle() -> Candle {
    static TEMPLATE: std::sync::OnceLock<Candle> = std::sync::OnceLock::new();
    *TEMPLATE.get_or_init(|| {
        DatasetFixtures::new()
            .load("btc_1h")
            .expect("frozen dataset loads")
            .candles[0]
    })
}

/// Builds a candle whose OHLC are integer two-decimal ticks.
fn synthetic_candle(open: i64, high: i64, low: i64, close: i64) -> Candle {
    let price = |ticks: i64| Price::new(Decimal::new(ticks, 2)).expect("two-decimal price");
    let mut candle = template_candle();
    candle.open = price(open);
    candle.high = price(high);
    candle.low = price(low);
    candle.close = price(close);
    candle.volume = Qty::new(Decimal::new(1_000, 2)).expect("two-decimal volume");
    candle.trades = None;
    candle
}

/// A random OHLC bar: `(base, upper wick, lower wick, close drift)`.
fn bar_spec() -> impl Strategy<Value = (i64, u32, u32, i32)> {
    (
        1_000_i64..=1_000_000,
        0_u32..=500,
        0_u32..=500,
        -300_i32..=300,
    )
}

/// Turns one bar spec into a candle with a valid `low <= open, close <= high`.
fn candle_from_spec((base, upper, lower, drift): (i64, u32, u32, i32)) -> Candle {
    let close = base + i64::from(drift);
    synthetic_candle(
        base,
        base.max(close) + i64::from(upper),
        base.min(close) - i64::from(lower),
        close,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Streaming ADX must equal batch ADX at *every* index, including every
    /// warm-up slot (`None` in both) and the first value at `2 * period - 1`.
    #[test]
    fn adx_stream_matches_batch_at_every_index_including_warmup(
        period in 1_usize..=12,
        specs in prop::collection::vec(bar_spec(), 1..=200),
    ) {
        prop_assume!(specs.len() > period * 2);
        let candles: Vec<Candle> = specs.into_iter().map(candle_from_spec).collect();
        let expected = volatility::adx(&candles, period);
        let actual = series(AdxStream::new(period), &candles);
        prop_assert_eq!(actual.len(), expected.len());
        for (index, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            match (actual, expected) {
                (None, None) => {}
                (Some(actual), Some(expected)) => prop_assert!(
                    (actual - expected).abs() <= 1e-12,
                    "adx({}) at index {}: stream {:?} batch {:?}",
                    period,
                    index,
                    actual,
                    expected
                ),
                _ => prop_assert!(
                    false,
                    "adx({}) null mismatch at index {}: stream {:?} batch {:?}",
                    period,
                    index,
                    actual,
                    expected
                ),
            }
        }
    }
}

/// The batch `adx` drops a whole series shorter than `2 * period + 1`, while
/// the causal stream emits its first value at `2 * period - 1` regardless. That
/// length guard is the only streaming/batch difference; this test pins both
/// halves of it: the guard's all-`None` answer, and that the stream's earlier
/// value is exactly the value the batch reports for the same index once the
/// series is one bar longer.
#[test]
fn adx_stream_warmup_diverges_from_batch_only_at_the_length_guard() {
    let period = 14;
    let first_value = period * 2 - 1;
    let candles: Vec<Candle> = (0..=period * 2)
        .map(|index| {
            let base = 10_000 + (narrow::<i64>(index) * 37) % 500;
            candle_from_spec((
                base,
                narrow::<u32>(index % 9) * 10,
                narrow::<u32>(index % 7) * 10,
                narrow::<i32>(index * 11) % 200 - 100,
            ))
        })
        .collect();

    let long_batch = volatility::adx(&candles, period);
    assert!(
        long_batch[..first_value].iter().all(Option::is_none),
        "adx({period}) must stay `None` through the warm-up"
    );
    let expected_first = long_batch[first_value].expect("a long series emits its first value");

    // Two bars short of the guard, the batch drops the whole series.
    let mut short = candles.clone();
    short.truncate(period * 2);
    assert!(
        volatility::adx(&short, period).iter().all(Option::is_none),
        "adx({period}) drops any series shorter than 2 * period + 1"
    );

    let streamed = series(AdxStream::new(period), &short);
    assert!(
        streamed[..first_value].iter().all(Option::is_none),
        "adx({period}) stream must stay `None` through the warm-up"
    );
    let emitted = streamed[first_value].expect("the stream emits the causal first value");
    assert!(
        (emitted - expected_first).abs() <= 1e-12,
        "the stream's warm-up-end value {emitted:?} must equal the batch value {expected_first:?}"
    );
}

// ---------------------------------------------------------------------------
// Rolling-sum drift
// ---------------------------------------------------------------------------

/// 100k bars whose close decays from 1e6 to 1e-6 (twelve orders of magnitude).
///
/// The wide range is what exposes the incremental sum: an absolute error sized
/// by the early ~1e6 values survives while the true window sum falls towards
/// 1e-6, so an unbounded running sum drifts far past any reasonable tolerance.
fn wide_dynamic_range_candles(bars: usize) -> Vec<Candle> {
    let mut candles = Vec::with_capacity(bars);
    for index in 0..bars {
        let progress = index as f64 / (bars - 1) as f64;
        let close = 1e6 * (-progress * 1e12_f64.ln()).exp();
        let price = Price::try_from(format!("{close:.12}").as_str()).expect("valid price");
        let mut candle = template_candle();
        candle.open = price;
        candle.high = price;
        candle.low = price;
        candle.close = price;
        candle.volume = Qty::new(Decimal::new(1_000, 2)).expect("two-decimal volume");
        candle.trades = None;
        candles.push(candle);
    }
    candles
}

/// Exact left-to-right sum of `closes[start..=end]`.
fn exact_window_sum(closes: &[f64], start: usize, end: usize) -> f64 {
    closes[start..=end].iter().sum()
}

/// Relative difference between a streamed SMA and the exact same-window mean.
fn relative_sma_error(value: f64, exact: f64) -> f64 {
    (value - exact).abs() / value.abs().max(exact.abs())
}

#[test]
fn sma_stream_sum_stays_exact_over_100k_bars() {
    const PERIOD: usize = 20;
    const BARS: usize = 100_000;

    let candles = wide_dynamic_range_candles(BARS);
    let closes = closes_of(&candles);
    let divisor = PERIOD as f64;
    let streamed = series(SmaStream::new(PERIOD), &candles);

    let mut worst = 0.0_f64;
    let mut worst_index = 0;
    for (index, value) in streamed.iter().enumerate().skip(PERIOD - 1) {
        let value = value.expect("SMA is available once the window is full");
        let exact = exact_window_sum(&closes, index + 1 - PERIOD, index) / divisor;
        let relative = relative_sma_error(value, exact);
        if relative > worst {
            worst = relative;
            worst_index = index;
        }
    }
    assert_eq!(
        streamed.len(),
        BARS,
        "sma({PERIOD}) must emit one value per bar"
    );
    assert!(
        worst <= 1e-12,
        "sma({PERIOD}) drifted {worst:e} from the exact window sum at index {worst_index}"
    );

    // The fixture must be sensitive: a plain subtract-then-add sum drifts well
    // past the tolerance, which is exactly what the periodic rebuild bounds.
    let mut naive = 0.0_f64;
    let mut naive_worst = 0.0_f64;
    for (index, close) in closes.iter().enumerate() {
        naive += *close;
        if index >= PERIOD {
            naive -= closes[index - PERIOD];
        }
        if index >= PERIOD - 1 {
            let exact = exact_window_sum(&closes, index + 1 - PERIOD, index) / divisor;
            naive_worst = naive_worst.max(relative_sma_error(naive / divisor, exact));
        }
    }
    assert!(
        naive_worst > 1e-12,
        "the 100k-bar fixture does not expose rolling-sum drift (worst {naive_worst:e})"
    );
}
