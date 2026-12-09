//! Golden-fixture parity and edge-case tests for the statistical indicators.
//!
//! Every fixture under `fixtures/golden/indicators` whose function is
//! `calcPearsonCorrelation` or `calcLogReturns` is replayed against the frozen
//! dataset named in its input, plus focused edge cases for short, flat, and
//! non-positive series.

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::too_many_lines,
    clippy::unwrap_used
)]

use std::path::PathBuf;

use ap_core::types::Candle;
use ap_indicators::CandleView;
use ap_indicators::stats::{log_returns, pearson_correlation};
use ap_testkit::{DatasetFixtures, GoldenFixtures};
use serde_json::Value;

/// Golden fixtures for one statistics function, in sorted tree order.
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

/// Closing prices in dataset order.
fn closes(candles: &[Candle]) -> Vec<f64> {
    CandleView::series(candles)
        .into_iter()
        .map(|view| view.close)
        .collect()
}

/// Volumes in dataset order.
fn volumes(candles: &[Candle]) -> Vec<f64> {
    CandleView::series(candles)
        .into_iter()
        .map(|view| view.volume)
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

/// Compares an optional scalar against a JSON number or `null`.
fn assert_scalar(actual: Option<f64>, expected: &Value, context: &str) {
    match (actual, expected.as_f64()) {
        (None, None) => {}
        (Some(actual), Some(expected)) => assert_close(actual, expected, context, 0),
        _ => panic!("{context}: scalar mismatch: actual {actual:?}, expected {expected:?}"),
    }
}

/// Compares a dense `f64` series against a JSON array.
fn assert_values(actual: &[f64], expected: &Value, context: &str) {
    let expected = expected
        .as_array()
        .unwrap_or_else(|| panic!("{context}: output is not a JSON array"));
    assert_eq!(actual.len(), expected.len(), "{context}: output length");
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        let expected = expected
            .as_f64()
            .unwrap_or_else(|| panic!("{context}: non-numeric value at index {index}"));
        assert_close(*actual, expected, context, index);
    }
}

#[test]
fn pearson_correlation_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcPearsonCorrelation") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcPearsonCorrelation"),
            "{label}: function"
        );
        let dataset = datasets
            .load(
                document["input"]["dataset"]
                    .as_str()
                    .expect("fixture dataset id"),
            )
            .expect("frozen dataset loads");
        let actual = pearson_correlation(&closes(&dataset.candles), &volumes(&dataset.candles));
        assert_scalar(actual, &document["output"], &label);
        checked += 1;
    }

    assert_eq!(checked, 5, "calcPearsonCorrelation: fixture count");
}

#[test]
fn log_returns_matches_every_golden_fixture() {
    let fixtures = GoldenFixtures::new();
    let datasets = DatasetFixtures::new();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&fixtures, "calcLogReturns") {
        let document = fixtures.read_json(&relative).expect("fixture loads");
        let label = relative.display().to_string();
        assert_eq!(
            document["function"].as_str(),
            Some("calcLogReturns"),
            "{label}: function"
        );
        let dataset = datasets
            .load(
                document["input"]["dataset"]
                    .as_str()
                    .expect("fixture dataset id"),
            )
            .expect("frozen dataset loads");
        let actual = log_returns(&closes(&dataset.candles));
        assert_values(&actual, &document["output"], &label);
        checked += 1;
    }

    assert_eq!(checked, 5, "calcLogReturns: fixture count");
}

#[test]
fn pearson_correlation_requires_five_observations() {
    assert!(pearson_correlation(&[], &[]).is_none());
    assert!(pearson_correlation(&[1.0, 2.0, 3.0, 4.0], &[1.0, 2.0, 3.0, 4.0]).is_none());
    assert!(pearson_correlation(&[1.0, 2.0, 3.0, 4.0, 5.0], &[1.0, 2.0, 3.0, 4.0]).is_none());
    assert!(
        pearson_correlation(&[1.0; 5], &[1.0; 4]).is_none(),
        "the shorter series sets the aligned length"
    );
}

#[test]
fn pearson_correlation_uses_the_common_tail() {
    let first = [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0];
    let second = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0];
    let correlation = pearson_correlation(&first, &second).expect("seven aligned points");
    assert_close(correlation, 1.0, "tail correlation", 0);
}

#[test]
fn pearson_correlation_is_zero_for_flat_series() {
    assert_eq!(
        pearson_correlation(&[5.0; 6], &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]),
        Some(0.0)
    );
    assert_eq!(
        pearson_correlation(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], &[5.0; 6]),
        Some(0.0)
    );
}

#[test]
fn pearson_correlation_handles_anticorrelation() {
    let first = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
    let second = [6.0, 5.0, 4.0, 3.0, 2.0, 1.0];
    let correlation = pearson_correlation(&first, &second).expect("six points");
    assert_close(correlation, -1.0, "anticorrelation", 0);
}

#[test]
fn pearson_correlation_clamps_collinear_rounding_to_the_unit_interval() {
    // Thirty points on an exact line. The raw ratio rounds to
    // 1.0000000000000009 (and -1.0000000000000004 for the negation), which a
    // caller treating the coefficient as a bounded score must never see.
    let first: Vec<f64> = (0..30).map(|index| 3.3 + f64::from(index)).collect();
    let second: Vec<f64> = first.iter().map(|value| 0.3 + 0.001 * value).collect();
    let positive = pearson_correlation(&first, &second).expect("thirty points");
    assert_eq!(
        positive, 1.0,
        "collinear input must clamp to exactly 1.0, got {positive:?}"
    );

    let negated: Vec<f64> = second.iter().map(|value| -value).collect();
    let negative = pearson_correlation(&first, &negated).expect("thirty points");
    assert_eq!(
        negative, -1.0,
        "anticollinear input must clamp to exactly -1.0, got {negative:?}"
    );
}

#[test]
fn pearson_correlation_preserves_non_finite_results() {
    // Squaring ±1e308 overflows to infinity, so the ratio is inf / inf = NaN.
    // The clamp must leave that NaN alone rather than folding it into a number.
    let huge: Vec<f64> = (0..6)
        .map(|index| if index % 2 == 0 { 1e308 } else { -1e308 })
        .collect();
    let correlation = pearson_correlation(&huge, &huge).expect("six points");
    assert!(
        correlation.is_nan(),
        "an overflowed correlation must stay NaN, got {correlation:?}"
    );
}

#[test]
fn log_returns_is_empty_for_short_series() {
    assert!(log_returns(&[]).is_empty());
    assert!(log_returns(&[100.0]).is_empty());
}

#[test]
fn log_returns_skips_non_positive_prices() {
    assert!(log_returns(&[100.0, 0.0, 50.0]).is_empty());
    assert!(log_returns(&[-100.0, 50.0]).is_empty());
    assert!(log_returns(&[0.0, 0.0]).is_empty());
}

#[test]
fn log_returns_produces_one_value_per_positive_pair() {
    let values = log_returns(&[100.0, 110.0]);
    assert_eq!(values.len(), 1);
    assert_close(values[0], (1.1_f64).ln(), "single return", 0);

    let values = log_returns(&[100.0, 0.0, 200.0, 220.0]);
    assert_eq!(values.len(), 1);
    assert_close(values[0], (1.1_f64).ln(), "skipped zero", 0);

    let dense = log_returns(&[10.0, 11.0, 12.1, 13.31]);
    assert_eq!(dense.len(), 3);
}
