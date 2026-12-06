//! Golden-fixture parity and edge-case tests for the momentum indicators.
//!
//! Every fixture under `fixtures/golden/indicators` whose function is RSI,
//! MACD, Stochastic, CCI, Williams %R, or ROC is replayed against the frozen
//! dataset named in its input. Null positions must match exactly and numbers
//! are compared with the parity tolerance from `algopal-parity-testing`.

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::too_many_lines,
    clippy::unwrap_used
)]

use std::path::PathBuf;

use ap_core::types::Candle;
use ap_core::{Price, Qty};
use ap_indicators::CandleView;
use ap_indicators::momentum::{cci, macd, roc, rsi, stochastic, williams_r};
use ap_testkit::{DatasetFixtures, GoldenFixtures};
use serde_json::Value;

/// Golden fixtures for one momentum function, in sorted tree order.
fn indicator_fixtures(fixtures: &GoldenFixtures, function: &str) -> Vec<PathBuf> {
    fixtures
        .json_files()
        .expect("golden JSON fixture tree is readable")
        .into_iter()
        .filter(|path| {
            path.parent()
                .and_then(|parent| parent.file_name())
                .and_then(|name| name.to_str())
                .is_some_and(|directory| directory == "indicators")
        })
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.split("__").nth(1))
                .is_some_and(|name| name == function)
        })
        .map(|path| {
            path.strip_prefix(fixtures.root())
                .expect("fixture path is under the golden root")
                .to_path_buf()
        })
        .collect()
}

/// Reads an integer parameter from a fixture's `input.params`.
fn usize_param(input: &Value, name: &str) -> usize {
    let value = input["params"][name]
        .as_u64()
        .unwrap_or_else(|| panic!("missing integer param `{name}` in fixture input"));
    usize::try_from(value).expect("fixture param fits usize")
}

/// Closing prices in dataset order, through the same conversion boundary the
/// production code uses.
fn closes(candles: &[Candle]) -> Vec<f64> {
    CandleView::series(candles)
        .into_iter()
        .map(|view| view.close)
        .collect()
}

/// Compares one numeric value with the parity tolerance.
fn assert_close(actual: f64, expected: f64, context: &str, index: usize) {
    let tolerance = (1e-9 * actual.abs().max(expected.abs())).max(1e-12);
    assert!(
        (actual - expected).abs() <= tolerance,
        "{context}: mismatch at index {index}: actual {actual:?}, expected {expected:?}"
    );
}

/// Compares an `Option<f64>` series against a JSON array, null positions and
/// all, and names the fixture plus first mismatching index on failure.
fn assert_series(actual: &[Option<f64>], expected: &Value, context: &str) {
    let expected = expected
        .as_array()
        .unwrap_or_else(|| panic!("{context}: output is not a JSON array"));
    assert_eq!(actual.len(), expected.len(), "{context}: output length");
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        match (actual, expected.as_f64()) {
            (None, None) => {}
            (Some(actual), Some(expected)) => assert_close(*actual, expected, context, index),
            _ => panic!(
                "{context}: null mismatch at index {index}: actual {actual:?}, expected {expected:?}"
            ),
        }
    }
}

/// A flat OHLCV series at `100.0` with volume `10.0`, reusing a real frozen
/// candle's timestamp so the test plugin needs no clock dependency.
fn flat_candles(count: usize) -> Vec<Candle> {
    let template = DatasetFixtures::new()
        .load("btc_1h")
        .expect("frozen dataset loads")
        .candles[0];
    let price = Price::try_from("100.0").expect("100.0 is a valid price");
    let volume = Qty::try_from("10.0").expect("10.0 is a valid quantity");
    (0..count)
        .map(|_| Candle {
            time: template.time,
            open: price,
            high: price,
            low: price,
            close: price,
            volume,
            trades: None,
        })
        .collect()
}

#[test]
fn rsi_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcRSI") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcRSI"),
            "{label}: function"
        );
        let input = &document["input"];
        let dataset = datasets
            .load(input["dataset"].as_str().expect("fixture dataset id"))
            .expect("frozen dataset loads");
        let actual = rsi(&closes(&dataset.candles), usize_param(input, "period"));
        assert_series(&actual, &document["output"], &label);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcRSI: fixture count");
}

#[test]
fn macd_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcMACD") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcMACD"),
            "{label}: function"
        );
        let input = &document["input"];
        let dataset = datasets
            .load(input["dataset"].as_str().expect("fixture dataset id"))
            .expect("frozen dataset loads");
        let actual = macd(
            &closes(&dataset.candles),
            usize_param(input, "fast"),
            usize_param(input, "slow"),
            usize_param(input, "signalPeriod"),
        );
        let output = &document["output"];
        assert_series(&actual.line, &output["line"], &format!("{label} line"));
        assert_series(
            &actual.signal,
            &output["signal"],
            &format!("{label} signal"),
        );
        assert_series(&actual.hist, &output["hist"], &format!("{label} hist"));
        checked += 1;
    }

    assert_eq!(checked, 15, "calcMACD: fixture count");
}

#[test]
fn stochastic_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcStochastic") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcStochastic"),
            "{label}: function"
        );
        let input = &document["input"];
        let dataset = datasets
            .load(input["dataset"].as_str().expect("fixture dataset id"))
            .expect("frozen dataset loads");
        let actual = stochastic(
            &dataset.candles,
            usize_param(input, "kPeriod"),
            usize_param(input, "dPeriod"),
        );
        let output = &document["output"];
        assert_series(&actual.k, &output["k"], &format!("{label} k"));
        assert_series(&actual.d, &output["d"], &format!("{label} d"));
        checked += 1;
    }

    assert_eq!(checked, 15, "calcStochastic: fixture count");
}

#[test]
fn cci_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcCCI") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcCCI"),
            "{label}: function"
        );
        let input = &document["input"];
        let dataset = datasets
            .load(input["dataset"].as_str().expect("fixture dataset id"))
            .expect("frozen dataset loads");
        let actual = cci(&dataset.candles, usize_param(input, "period"));
        assert_series(&actual, &document["output"], &label);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcCCI: fixture count");
}

#[test]
fn williams_r_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcWilliamsR") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcWilliamsR"),
            "{label}: function"
        );
        let input = &document["input"];
        let dataset = datasets
            .load(input["dataset"].as_str().expect("fixture dataset id"))
            .expect("frozen dataset loads");
        let actual = williams_r(&dataset.candles, usize_param(input, "period"));
        assert_series(&actual, &document["output"], &label);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcWilliamsR: fixture count");
}

#[test]
fn roc_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcROC") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcROC"),
            "{label}: function"
        );
        let input = &document["input"];
        let dataset = datasets
            .load(input["dataset"].as_str().expect("fixture dataset id"))
            .expect("frozen dataset loads");
        let actual = roc(&closes(&dataset.candles), usize_param(input, "period"));
        assert_series(&actual, &document["output"], &label);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcROC: fixture count");
}

#[test]
fn empty_input_yields_empty_output() {
    assert!(rsi(&[], 14).is_empty());
    assert!(roc(&[], 12).is_empty());
    assert!(cci(&[], 20).is_empty());
    assert!(williams_r(&[], 14).is_empty());

    let macd_values = macd(&[], 12, 26, 9);
    assert!(macd_values.line.is_empty());
    assert!(macd_values.signal.is_empty());
    assert!(macd_values.hist.is_empty());

    let stochastic_values = stochastic(&[], 14, 3);
    assert!(stochastic_values.k.is_empty());
    assert!(stochastic_values.d.is_empty());
}

#[test]
fn zero_and_oversized_periods_yield_no_values() {
    let closes = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];
    let candles = flat_candles(closes.len());

    for period in [0_usize, 100] {
        assert!(
            rsi(&closes, period).iter().all(Option::is_none),
            "rsi period {period}"
        );
        assert!(
            roc(&closes, period).iter().all(Option::is_none),
            "roc period {period}"
        );
        assert!(
            cci(&candles, period).iter().all(Option::is_none),
            "cci period {period}"
        );
        assert!(
            williams_r(&candles, period).iter().all(Option::is_none),
            "williams_r period {period}"
        );
        let stochastic_values = stochastic(&candles, period, 3);
        assert!(
            stochastic_values.k.iter().all(Option::is_none),
            "stochastic k period {period}"
        );
        assert!(
            stochastic_values.d.iter().all(Option::is_none),
            "stochastic d period {period}"
        );
    }

    for values in [macd(&closes, 0, 0, 0), macd(&closes, 100, 200, 9)] {
        assert!(values.line.iter().all(Option::is_none));
        assert!(values.signal.iter().all(Option::is_none));
        assert!(values.hist.iter().all(Option::is_none));
    }

    let signal_too_long = macd(&closes, 2, 3, 100);
    assert!(signal_too_long.line.iter().any(Option::is_some));
    assert!(signal_too_long.signal.iter().all(Option::is_none));
    assert!(signal_too_long.hist.iter().all(Option::is_none));

    let zero_d = stochastic(&candles, 14, 0);
    assert!(zero_d.k.iter().all(Option::is_none));
    assert!(zero_d.d.iter().all(Option::is_none));
}

#[test]
fn flat_series_matches_reference_sentinels() {
    let candles = flat_candles(60);
    let closes = closes(&candles);

    let rsi_values = rsi(&closes, 14);
    assert!(rsi_values[..14].iter().all(Option::is_none));
    assert_eq!(rsi_values[14], Some(100.0));
    assert!(rsi_values[14..].iter().all(|value| *value == Some(100.0)));

    let macd_values = macd(&closes, 12, 26, 9);
    assert!(macd_values.line[..25].iter().all(Option::is_none));
    assert_eq!(macd_values.line[25], Some(0.0));
    assert_eq!(macd_values.signal[33], Some(0.0));
    assert_eq!(macd_values.hist[33], Some(0.0));

    let stochastic_values = stochastic(&candles, 14, 3);
    assert_eq!(stochastic_values.k[13], Some(50.0));
    assert_eq!(stochastic_values.d[15], Some(50.0));

    let cci_values = cci(&candles, 20);
    assert_eq!(cci_values[19], Some(0.0));
    assert!(cci_values[19..].iter().all(|value| *value == Some(0.0)));

    let williams_values = williams_r(&candles, 14);
    assert_eq!(williams_values[13], Some(-50.0));

    let roc_values = roc(&closes, 12);
    assert!(roc_values[..12].iter().all(Option::is_none));
    assert_eq!(roc_values[12], Some(0.0));
}

#[test]
fn rsi_returns_100_when_average_loss_is_zero() {
    let closes = [10.0, 11.0, 12.0, 13.0, 14.0, 15.0];
    let values = rsi(&closes, 5);
    assert_eq!(values[5], Some(100.0));
}

#[test]
fn williams_r_stays_in_negative_range() {
    let candles = DatasetFixtures::new()
        .load("btc_1h")
        .expect("frozen dataset loads")
        .candles;
    for value in williams_r(&candles, 14).into_iter().flatten() {
        assert!((-100.0..=0.0).contains(&value), "williams %R out of range");
    }
}
