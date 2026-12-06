//! Golden-fixture parity and edge-case tests for the trend indicators.
//!
//! Every fixture under `fixtures/golden/indicators` whose function is SMA, EMA,
//! WMA, HMA, Donchian, Supertrend, or Ichimoku is replayed against the frozen
//! dataset named in its input. Null positions must match exactly; numbers are
//! compared with the parity tolerance from `algopal-parity-testing`.

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::too_many_lines,
    clippy::unwrap_used
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ap_core::types::Candle;
use ap_core::{Price, Qty};
use ap_indicators::CandleView;
use ap_indicators::trend::{TrendDirection, donchian, ema, hma, ichimoku, sma, supertrend, wma};
use ap_testkit::{DatasetFixtures, GoldenFixtures};
use serde_json::Value;

/// Golden functions owned by `trend.rs`.
const TREND_FUNCTIONS: [&str; 7] = [
    "calcSMA",
    "calcEMA",
    "calcWMA",
    "calcHMA",
    "calcDonchian",
    "calcSupertrend",
    "calcIchimoku",
];

/// Relative tolerance from the parity contract.
const RELATIVE_TOLERANCE: f64 = 1e-9;

/// Absolute floor from the parity contract.
const ABSOLUTE_TOLERANCE: f64 = 1e-12;

/// One golden indicator fixture, already split into the pieces a test needs.
struct Fixture {
    /// Path relative to the golden root, used in every failure message.
    label: String,
    /// Frozen dataset id named by the input (`btc_1h`, ...).
    dataset: String,
    /// Input series selector: `close` or `candles`.
    series: String,
    /// Parameter object, empty for `calcIchimoku`.
    params: Value,
    /// Expected output: a JSON array or an object of arrays.
    output: Value,
}

impl Fixture {
    /// Field-qualified label for failure messages.
    fn field(&self, field: &str) -> String {
        format!("{} [{field}]", self.label)
    }
}

/// Lists the indicator fixtures for `functions`, in sorted tree order.
fn indicator_fixtures(functions: &[&str]) -> Vec<PathBuf> {
    GoldenFixtures::new()
        .json_files()
        .expect("golden JSON fixture tree is readable")
        .into_iter()
        .filter(|path| {
            path.parent()
                .and_then(|parent| parent.file_name())
                .and_then(|name| name.to_str())
                .is_some_and(|directory| directory == "indicators")
        })
        .filter(|path| fixture_function(path).is_some_and(|function| functions.contains(&function)))
        .collect()
}

/// Extracts the reference function name from `<dataset>__<function>__<params>`.
fn fixture_function(path: &Path) -> Option<&str> {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.split("__").nth(1))
}

/// Reads and validates one fixture.
fn read_fixture(relative: &Path, function: &str) -> Fixture {
    let fixtures = GoldenFixtures::new();
    let path = relative
        .strip_prefix(fixtures.root())
        .expect("fixture lives under the golden root")
        .to_path_buf();
    let document = fixtures.read_json(&path).expect("indicator fixture parses");
    let label = relative.display().to_string();
    assert_eq!(
        document["function"].as_str(),
        Some(function),
        "{label}: function"
    );
    Fixture {
        label,
        dataset: document["input"]["dataset"]
            .as_str()
            .expect("fixture declares a dataset")
            .to_owned(),
        series: document["input"]["series"]
            .as_str()
            .expect("fixture declares an input series")
            .to_owned(),
        params: document["input"]["params"].clone(),
        output: document["output"].clone(),
    }
}

/// Reads an unsigned integer parameter from a fixture.
fn usize_param(fixture: &Fixture, name: &str) -> usize {
    let value = fixture
        .params
        .get(name)
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("{}: missing integer param `{name}`", fixture.label));
    usize::try_from(value).expect("fixture param fits usize")
}

/// Reads a floating-point parameter from a fixture.
fn f64_param(fixture: &Fixture, name: &str) -> f64 {
    fixture
        .params
        .get(name)
        .and_then(Value::as_f64)
        .unwrap_or_else(|| panic!("{}: missing numeric param `{name}`", fixture.label))
}

/// Caches the five frozen datasets so one test loads each at most once.
#[derive(Debug, Default)]
struct Datasets {
    /// Datasets keyed by id.
    loaded: BTreeMap<String, Vec<Candle>>,
}

impl Datasets {
    /// Returns the candles of one frozen dataset, loading it on first use.
    fn candles(&mut self, id: &str) -> &[Candle] {
        if !self.loaded.contains_key(id) {
            let dataset = DatasetFixtures::new()
                .load(id)
                .expect("frozen dataset loads");
            assert_eq!(
                dataset.count,
                dataset.candles.len(),
                "{id}: declared candle count"
            );
            self.loaded.insert(id.to_owned(), dataset.candles);
        }
        self.loaded
            .get(id)
            .expect("dataset was just cached")
            .as_slice()
    }
}

/// Closing prices in dataset order, through the production conversion boundary.
fn closes(candles: &[Candle]) -> Vec<f64> {
    CandleView::series(candles)
        .into_iter()
        .map(|view| view.close)
        .collect()
}

/// Compares an `Option<f64>` series against a JSON array, null positions and
/// all, naming the fixture and first mismatching index on failure.
fn assert_series(label: &str, actual: &[Option<f64>], expected: &Value) {
    let expected = expected
        .as_array()
        .unwrap_or_else(|| panic!("{label}: output is not a JSON array"));
    assert_eq!(actual.len(), expected.len(), "{label}: output length");
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        match (actual, expected.as_f64()) {
            (None, None) => {}
            (Some(actual), Some(expected)) => {
                let tolerance =
                    (RELATIVE_TOLERANCE * actual.abs().max(expected.abs())).max(ABSOLUTE_TOLERANCE);
                assert!(
                    (actual - expected).abs() <= tolerance,
                    "{label}: mismatch at index {index}: actual {actual:?}, expected {expected:?}"
                );
            }
            _ => panic!(
                "{label}: null mismatch at index {index}: actual {actual:?}, expected {expected:?}"
            ),
        }
    }
}

/// Compares a Supertrend direction series against the reference's `UP`/`DOWN`
/// strings and nulls.
fn assert_directions(label: &str, actual: &[Option<TrendDirection>], expected: &Value) {
    let expected = expected
        .as_array()
        .unwrap_or_else(|| panic!("{label}: output is not a JSON array"));
    assert_eq!(actual.len(), expected.len(), "{label}: output length");
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        let actual = actual.map(TrendDirection::as_str);
        let expected = expected.as_str();
        assert_eq!(
            actual, expected,
            "{label}: direction mismatch at index {index}"
        );
    }
}

/// Asserts every present value equals `expected` and the last value is present.
fn assert_flat(label: &str, series: &[Option<f64>], expected: f64) {
    assert!(
        series.last().is_some_and(Option::is_some),
        "{label}: last value must be present"
    );
    for (index, value) in series.iter().enumerate() {
        if let Some(value) = value {
            let tolerance =
                (RELATIVE_TOLERANCE * value.abs().max(expected.abs())).max(ABSOLUTE_TOLERANCE);
            assert!(
                (value - expected).abs() <= tolerance,
                "{label}[{index}]: actual {value}, expected {expected}"
            );
        }
    }
}

/// Asserts that a prefix computed in isolation matches the full-series prefix.
fn assert_prefix(label: &str, full: &[Option<f64>], head: &[Option<f64>]) {
    assert!(
        head.len() <= full.len(),
        "{label}: prefix is longer than the full series"
    );
    for (index, (head, full)) in head.iter().zip(full).enumerate() {
        match (head, full) {
            (None, None) => {}
            (Some(head), Some(full)) => {
                let tolerance =
                    (RELATIVE_TOLERANCE * head.abs().max(full.abs())).max(ABSOLUTE_TOLERANCE);
                assert!(
                    (head - full).abs() <= tolerance,
                    "{label}[{index}]: prefix {head} differs from full {full}"
                );
            }
            _ => {
                panic!("{label}[{index}]: null mismatch between prefix {head:?} and full {full:?}")
            }
        }
    }
}

/// Flat OHLCV series reusing a frozen candle timestamp, so no clock dependency
/// is needed in the test.
fn flat_candles(count: usize, price: &str) -> Vec<Candle> {
    let template = DatasetFixtures::new()
        .load("paxg_1d")
        .expect("frozen dataset loads")
        .candles[0];
    let price = Price::try_from(price).expect("flat price is valid");
    (0..count)
        .map(|_| Candle {
            open: price,
            high: price,
            low: price,
            close: price,
            volume: Qty::ZERO,
            ..template
        })
        .collect()
}

#[test]
fn every_trend_fixture_is_covered() {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut datasets_seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for relative in indicator_fixtures(&TREND_FUNCTIONS) {
        let name = relative
            .file_name()
            .and_then(|name| name.to_str())
            .expect("fixture names encode the dataset and function");
        let mut parts = name.split("__");
        let dataset = parts.next().expect("fixture starts with a dataset id");
        let function = parts.next().expect("fixture names the function");
        datasets_seen
            .entry(function.to_owned())
            .or_default()
            .insert(dataset.to_owned());
        *counts.entry(function.to_owned()).or_insert(0) += 1;
    }

    let expected = [
        ("calcSMA", 15_usize),
        ("calcEMA", 15),
        ("calcWMA", 15),
        ("calcHMA", 15),
        ("calcDonchian", 15),
        ("calcSupertrend", 15),
        ("calcIchimoku", 5),
    ];
    assert_eq!(counts.len(), expected.len(), "trend function count");
    for (function, count) in expected {
        assert_eq!(
            counts.get(function).copied(),
            Some(count),
            "{function}: fixture count"
        );
        let datasets = datasets_seen.get(function).expect("function has fixtures");
        for dataset in ap_testkit::DATASET_IDS {
            assert!(
                datasets.contains(dataset),
                "{function}: missing a {dataset} fixture"
            );
        }
    }
    assert_eq!(
        counts.values().sum::<usize>(),
        95,
        "total trend fixture count"
    );
}

#[test]
fn sma_matches_every_golden_fixture() {
    let mut datasets = Datasets::default();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&["calcSMA"]) {
        let fixture = read_fixture(&relative, "calcSMA");
        assert_eq!(fixture.series, "close", "{}: input series", fixture.label);
        let candles = datasets.candles(&fixture.dataset);
        let actual = sma(&closes(candles), usize_param(&fixture, "period"));
        assert_series(&fixture.label, &actual, &fixture.output);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcSMA: fixture count");
}

#[test]
fn ema_matches_every_golden_fixture() {
    let mut datasets = Datasets::default();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&["calcEMA"]) {
        let fixture = read_fixture(&relative, "calcEMA");
        assert_eq!(fixture.series, "close", "{}: input series", fixture.label);
        let candles = datasets.candles(&fixture.dataset);
        let actual = ema(&closes(candles), usize_param(&fixture, "period"));
        assert_series(&fixture.label, &actual, &fixture.output);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcEMA: fixture count");
}

#[test]
fn wma_matches_every_golden_fixture() {
    let mut datasets = Datasets::default();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&["calcWMA"]) {
        let fixture = read_fixture(&relative, "calcWMA");
        assert_eq!(fixture.series, "close", "{}: input series", fixture.label);
        let candles = datasets.candles(&fixture.dataset);
        let actual = wma(&closes(candles), usize_param(&fixture, "period"));
        assert_series(&fixture.label, &actual, &fixture.output);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcWMA: fixture count");
}

#[test]
fn hma_matches_every_golden_fixture() {
    let mut datasets = Datasets::default();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&["calcHMA"]) {
        let fixture = read_fixture(&relative, "calcHMA");
        assert_eq!(fixture.series, "close", "{}: input series", fixture.label);
        let candles = datasets.candles(&fixture.dataset);
        let actual = hma(&closes(candles), usize_param(&fixture, "period"));
        assert_series(&fixture.label, &actual, &fixture.output);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcHMA: fixture count");
}

#[test]
fn donchian_matches_every_golden_fixture() {
    let mut datasets = Datasets::default();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&["calcDonchian"]) {
        let fixture = read_fixture(&relative, "calcDonchian");
        assert_eq!(fixture.series, "candles", "{}: input series", fixture.label);
        let candles = datasets.candles(&fixture.dataset);
        let actual = donchian(candles, usize_param(&fixture, "period"));
        assert_series(
            &fixture.field("upper"),
            &actual.upper,
            &fixture.output["upper"],
        );
        assert_series(
            &fixture.field("lower"),
            &actual.lower,
            &fixture.output["lower"],
        );
        checked += 1;
    }

    assert_eq!(checked, 15, "calcDonchian: fixture count");
}

#[test]
fn supertrend_matches_every_golden_fixture() {
    let mut datasets = Datasets::default();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&["calcSupertrend"]) {
        let fixture = read_fixture(&relative, "calcSupertrend");
        assert_eq!(fixture.series, "candles", "{}: input series", fixture.label);
        let candles = datasets.candles(&fixture.dataset);
        let actual = supertrend(
            candles,
            usize_param(&fixture, "period"),
            f64_param(&fixture, "mult"),
        );
        assert_series(
            &fixture.field("line"),
            &actual.line,
            &fixture.output["line"],
        );
        assert_directions(&fixture.field("dir"), &actual.dir, &fixture.output["dir"]);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcSupertrend: fixture count");
}

#[test]
fn ichimoku_matches_every_golden_fixture() {
    let mut datasets = Datasets::default();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&["calcIchimoku"]) {
        let fixture = read_fixture(&relative, "calcIchimoku");
        assert_eq!(fixture.series, "candles", "{}: input series", fixture.label);
        assert!(
            fixture.params.is_null()
                || fixture
                    .params
                    .as_object()
                    .is_some_and(serde_json::Map::is_empty),
            "{}: calcIchimoku takes no parameters",
            fixture.label
        );
        let candles = datasets.candles(&fixture.dataset);
        let actual = ichimoku(candles);
        assert_series(
            &fixture.field("tenkan"),
            &actual.tenkan,
            &fixture.output["tenkan"],
        );
        assert_series(
            &fixture.field("kijun"),
            &actual.kijun,
            &fixture.output["kijun"],
        );
        checked += 1;
    }

    assert_eq!(checked, 5, "calcIchimoku: fixture count");
}

#[test]
fn trend_outputs_are_causal_on_a_series_prefix() {
    let mut datasets = Datasets::default();
    let candles = datasets.candles("btc_1h");
    let full_closes = closes(candles);
    let split = 400;
    let head_candles = &candles[..split];
    let head_closes = &full_closes[..split];

    for period in [9_usize, 20, 50] {
        assert_prefix("sma", &sma(&full_closes, period), &sma(head_closes, period));
        assert_prefix("ema", &ema(&full_closes, period), &ema(head_closes, period));
        assert_prefix("wma", &wma(&full_closes, period), &wma(head_closes, period));
        assert_prefix("hma", &hma(&full_closes, period), &hma(head_closes, period));

        let full_channel = donchian(candles, period);
        let head_channel = donchian(head_candles, period);
        assert_prefix("donchian.upper", &full_channel.upper, &head_channel.upper);
        assert_prefix("donchian.lower", &full_channel.lower, &head_channel.lower);

        let full_trend = supertrend(candles, period, 2.5);
        let head_trend = supertrend(head_candles, period, 2.5);
        assert_prefix("supertrend.line", &full_trend.line, &head_trend.line);
        assert_eq!(
            &full_trend.dir[..head_trend.dir.len()],
            head_trend.dir.as_slice(),
            "supertrend.dir: direction prefix"
        );
    }

    let full_ichimoku = ichimoku(candles);
    let head_ichimoku = ichimoku(head_candles);
    assert_prefix(
        "ichimoku.tenkan",
        &full_ichimoku.tenkan,
        &head_ichimoku.tenkan,
    );
    assert_prefix("ichimoku.kijun", &full_ichimoku.kijun, &head_ichimoku.kijun);
}

#[test]
fn empty_input_yields_empty_output() {
    let candles: Vec<Candle> = Vec::new();
    let values: Vec<f64> = Vec::new();

    assert!(sma(&values, 5).is_empty());
    assert!(ema(&values, 5).is_empty());
    assert!(wma(&values, 5).is_empty());
    assert!(hma(&values, 20).is_empty());

    let channel = donchian(&candles, 20);
    assert!(channel.upper.is_empty());
    assert!(channel.lower.is_empty());

    let trend = supertrend(&candles, 10, 3.0);
    assert!(trend.line.is_empty());
    assert!(trend.dir.is_empty());

    let lines = ichimoku(&candles);
    assert!(lines.tenkan.is_empty());
    assert!(lines.kijun.is_empty());
}

#[test]
fn zero_and_oversized_periods_yield_no_values() {
    let candles = flat_candles(10, "100.0");
    let values = closes(&candles);

    for period in [0_usize, 100] {
        assert!(
            sma(&values, period).iter().all(Option::is_none),
            "sma period {period}"
        );
        assert!(
            ema(&values, period).iter().all(Option::is_none),
            "ema period {period}"
        );
        assert!(
            wma(&values, period).iter().all(Option::is_none),
            "wma period {period}"
        );
        assert!(
            hma(&values, period).iter().all(Option::is_none),
            "hma period {period}"
        );

        let channel = donchian(&candles, period);
        assert!(
            channel.upper.iter().all(Option::is_none),
            "donchian upper period {period}"
        );
        assert!(
            channel.lower.iter().all(Option::is_none),
            "donchian lower period {period}"
        );

        let trend = supertrend(&candles, period, 3.0);
        assert!(
            trend.line.iter().all(Option::is_none),
            "supertrend line period {period}"
        );
        assert!(
            trend.dir.iter().all(Option::is_none),
            "supertrend dir period {period}"
        );
    }
}

#[test]
fn flat_series_yields_the_flat_value() {
    let candles = flat_candles(60, "100.0");
    let values = closes(&candles);

    for period in [5_usize, 20] {
        assert_flat("sma", &sma(&values, period), 100.0);
        assert_flat("ema", &ema(&values, period), 100.0);
        assert_flat("wma", &wma(&values, period), 100.0);
        assert_flat("hma", &hma(&values, period), 100.0);

        let channel = donchian(&candles, period);
        assert!(
            channel.upper[..period - 1].iter().all(Option::is_none),
            "donchian upper warm-up"
        );
        assert_flat("donchian.upper", &channel.upper, 100.0);
        assert_flat("donchian.lower", &channel.lower, 100.0);
    }

    let trend = supertrend(&candles, 10, 3.0);
    assert!(
        trend.line[..10].iter().all(Option::is_none),
        "supertrend line warm-up"
    );
    assert_flat("supertrend.line", &trend.line, 100.0);
    assert!(
        trend.dir[10..]
            .iter()
            .all(|direction| *direction == Some(TrendDirection::Up)),
        "flat series must stay in the up trend"
    );

    let lines = ichimoku(&candles);
    assert!(
        lines.tenkan[..8].iter().all(Option::is_none),
        "tenkan warm-up"
    );
    assert!(
        lines.kijun[..25].iter().all(Option::is_none),
        "kijun warm-up"
    );
    assert_flat("ichimoku.tenkan", &lines.tenkan, 100.0);
    assert_flat("ichimoku.kijun", &lines.kijun, 100.0);
}
