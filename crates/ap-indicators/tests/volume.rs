//! Golden-fixture parity and edge-case tests for the volume indicators.
//!
//! Every fixture under `fixtures/golden/indicators` whose function is VWAP,
//! OBV, MFI, or CMF is replayed against the frozen dataset named in its input.
//! Null positions must match exactly and numbers use the parity tolerance.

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
use ap_indicators::volume::{cmf, mfi, obv, vwap};
use ap_testkit::{DatasetFixtures, GoldenFixtures};
use serde_json::Value;

/// Golden fixtures for one volume function, in sorted tree order.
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

/// One frozen candle whose OHLC all equal `close`, used as a timestamp source
/// by the synthetic edge-case series.
fn template_candle() -> Candle {
    DatasetFixtures::new()
        .load("btc_1h")
        .expect("frozen dataset loads")
        .candles[0]
}

/// Builds a flat candle at `close` with `volume`.
fn candle(template: &Candle, close: &str, volume: &str) -> Candle {
    let price = Price::try_from(close).expect("valid price");
    let volume = Qty::try_from(volume).expect("valid quantity");
    Candle {
        time: template.time,
        open: price,
        high: price,
        low: price,
        close: price,
        volume,
        trades: None,
    }
}

/// A flat series at `100.0` with volume `10.0`.
fn flat_candles(count: usize) -> Vec<Candle> {
    let template = template_candle();
    (0..count)
        .map(|_| candle(&template, "100.0", "10.0"))
        .collect()
}

#[test]
fn vwap_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcVWAP") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcVWAP"),
            "{label}: function"
        );
        let dataset = datasets
            .load(
                document["input"]["dataset"]
                    .as_str()
                    .expect("fixture dataset id"),
            )
            .expect("frozen dataset loads");
        let actual = vwap(&dataset.candles);
        assert_series(&actual, &document["output"], &label);
        checked += 1;
    }

    assert_eq!(checked, 5, "calcVWAP: fixture count");
}

#[test]
fn obv_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcOBV") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcOBV"),
            "{label}: function"
        );
        let dataset = datasets
            .load(
                document["input"]["dataset"]
                    .as_str()
                    .expect("fixture dataset id"),
            )
            .expect("frozen dataset loads");
        let actual = obv(&dataset.candles);
        assert_series(&actual, &document["output"], &label);
        checked += 1;
    }

    assert_eq!(checked, 5, "calcOBV: fixture count");
}

#[test]
fn mfi_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcMFI") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcMFI"),
            "{label}: function"
        );
        let input = &document["input"];
        let dataset = datasets
            .load(input["dataset"].as_str().expect("fixture dataset id"))
            .expect("frozen dataset loads");
        let actual = mfi(&dataset.candles, usize_param(input, "period"));
        assert_series(&actual, &document["output"], &label);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcMFI: fixture count");
}

#[test]
fn cmf_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcCMF") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcCMF"),
            "{label}: function"
        );
        let input = &document["input"];
        let dataset = datasets
            .load(input["dataset"].as_str().expect("fixture dataset id"))
            .expect("frozen dataset loads");
        let actual = cmf(&dataset.candles, usize_param(input, "period"));
        assert_series(&actual, &document["output"], &label);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcCMF: fixture count");
}

#[test]
fn empty_input_yields_empty_output() {
    assert!(vwap(&[]).is_empty());
    assert!(obv(&[]).is_empty());
    assert!(mfi(&[], 14).is_empty());
    assert!(cmf(&[], 20).is_empty());
}

#[test]
fn zero_and_oversized_periods_yield_no_values() {
    let candles = flat_candles(20);
    for period in [0_usize, 100] {
        assert!(
            mfi(&candles, period).iter().all(Option::is_none),
            "mfi period {period}"
        );
        assert!(
            cmf(&candles, period).iter().all(Option::is_none),
            "cmf period {period}"
        );
    }
}

#[test]
fn flat_series_matches_reference_sentinels() {
    let candles = flat_candles(40);

    let vwap_values = vwap(&candles);
    assert!(vwap_values.iter().all(|value| *value == Some(100.0)));

    let obv_values = obv(&candles);
    assert!(obv_values.iter().all(|value| *value == Some(0.0)));

    let mfi_values = mfi(&candles, 14);
    assert!(mfi_values[..14].iter().all(Option::is_none));
    assert!(mfi_values[14..].iter().all(|value| *value == Some(100.0)));

    let cmf_values = cmf(&candles, 20);
    assert!(cmf_values[..19].iter().all(Option::is_none));
    assert!(cmf_values[19..].iter().all(|value| *value == Some(0.0)));
}

#[test]
fn vwap_treats_non_positive_volume_as_one_share() {
    let template = template_candle();
    let zero_volume = [candle(&template, "100.0", "0")];
    assert_eq!(vwap(&zero_volume), vec![Some(100.0)]);

    let mixed = [
        candle(&template, "100.0", "0"),
        candle(&template, "200.0", "3.0"),
    ];
    assert_eq!(vwap(&mixed), vec![Some(100.0), Some(175.0)]);
}

#[test]
fn obv_adds_and_subtracts_volume_by_close_direction() {
    let template = template_candle();
    let candles = [
        candle(&template, "100.0", "10.0"),
        candle(&template, "110.0", "5.0"),
        candle(&template, "105.0", "2.0"),
        candle(&template, "105.0", "7.0"),
    ];
    assert_eq!(
        obv(&candles),
        vec![Some(0.0), Some(5.0), Some(3.0), Some(3.0)]
    );
}

#[test]
fn mfi_needs_a_full_window_before_producing_a_value() {
    let candles = flat_candles(15);
    let values = mfi(&candles, 14);
    assert_eq!(values.len(), 15);
    assert!(values[..14].iter().all(Option::is_none));
    assert_eq!(values[14], Some(100.0));
}
