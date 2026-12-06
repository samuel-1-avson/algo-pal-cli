//! Golden-fixture parity and edge-case tests for the volatility indicators.
//!
//! Every fixture under `fixtures/golden/indicators` whose function is
//! Bollinger Bands, ATR, Keltner Channels, or ADX is replayed against the
//! frozen dataset named in its input. Null positions must match exactly;
//! numbers are compared with the parity tolerance from
//! `algopal-parity-testing`.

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
use ap_indicators::volatility::{adx, atr, bollinger, keltner};
use ap_testkit::{DatasetFixtures, GoldenFixtures};
use serde_json::Value;

/// Golden functions owned by `volatility.rs`.
const VOLATILITY_FUNCTIONS: [&str; 4] = [
    "calcBollingerBands",
    "calcATR",
    "calcKeltnerChannels",
    "calcADX",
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
    /// Parameter object.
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
fn every_volatility_fixture_is_covered() {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut datasets_seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for relative in indicator_fixtures(&VOLATILITY_FUNCTIONS) {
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
        ("calcBollingerBands", 15_usize),
        ("calcATR", 15),
        ("calcKeltnerChannels", 15),
        ("calcADX", 15),
    ];
    assert_eq!(counts.len(), expected.len(), "volatility function count");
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
        60,
        "total volatility fixture count"
    );
}

#[test]
fn bollinger_matches_every_golden_fixture() {
    let mut datasets = Datasets::default();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&["calcBollingerBands"]) {
        let fixture = read_fixture(&relative, "calcBollingerBands");
        assert_eq!(fixture.series, "close", "{}: input series", fixture.label);
        let candles = datasets.candles(&fixture.dataset);
        let actual = bollinger(
            &closes(candles),
            usize_param(&fixture, "period"),
            f64_param(&fixture, "stdDevMult"),
        );
        assert_series(
            &fixture.field("upper"),
            &actual.upper,
            &fixture.output["upper"],
        );
        assert_series(
            &fixture.field("middle"),
            &actual.middle,
            &fixture.output["middle"],
        );
        assert_series(
            &fixture.field("lower"),
            &actual.lower,
            &fixture.output["lower"],
        );
        checked += 1;
    }

    assert_eq!(checked, 15, "calcBollingerBands: fixture count");
}

#[test]
fn atr_matches_every_golden_fixture() {
    let mut datasets = Datasets::default();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&["calcATR"]) {
        let fixture = read_fixture(&relative, "calcATR");
        assert_eq!(fixture.series, "candles", "{}: input series", fixture.label);
        let candles = datasets.candles(&fixture.dataset);
        let actual = atr(candles, usize_param(&fixture, "period"));
        assert_series(&fixture.label, &actual, &fixture.output);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcATR: fixture count");
}

#[test]
fn keltner_matches_every_golden_fixture() {
    let mut datasets = Datasets::default();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&["calcKeltnerChannels"]) {
        let fixture = read_fixture(&relative, "calcKeltnerChannels");
        assert_eq!(fixture.series, "candles", "{}: input series", fixture.label);
        let candles = datasets.candles(&fixture.dataset);
        let actual = keltner(
            candles,
            usize_param(&fixture, "period"),
            f64_param(&fixture, "atrMult"),
        );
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

    assert_eq!(checked, 15, "calcKeltnerChannels: fixture count");
}

/// Golden parity for ADX on every frozen dataset and period variant.
///
/// Known boundary defect (not a port defect): `eurusd_1h` carries 17
/// significant digits, but `Candle` deserialization goes through
/// `Decimal::from_f64`, which keeps 16. At bar 669 the reference saw an exact
/// tie (`up_move == down_move`, both `1.3005733489990234e-4`) while the
/// quantized values differ by 2.2e-16, so the reference emits no directional
/// movement and this port emits `-DM`; ADX then differs for hundreds of bars.
/// Replaying the reference algorithm on the dataset's exact doubles matches all
/// three `eurusd_1h` fixtures, so exact parity needs `Price` to keep the JSON
/// literal and `CandleView` to parse the decimal text instead of calling
/// `Decimal::to_f64` (which double-rounds). Every other ADX fixture passes.
#[test]
fn adx_matches_every_golden_fixture() {
    let mut datasets = Datasets::default();
    let mut checked = 0_usize;

    for relative in indicator_fixtures(&["calcADX"]) {
        let fixture = read_fixture(&relative, "calcADX");
        assert_eq!(fixture.series, "candles", "{}: input series", fixture.label);
        let candles = datasets.candles(&fixture.dataset);
        let actual = adx(candles, usize_param(&fixture, "period"));
        assert_series(&fixture.label, &actual, &fixture.output);
        checked += 1;
    }

    assert_eq!(checked, 15, "calcADX: fixture count");
}

#[test]
fn volatility_outputs_are_causal_on_a_series_prefix() {
    let mut datasets = Datasets::default();
    let candles = datasets.candles("btc_1h");
    let full_closes = closes(candles);
    let split = 400;
    let head_candles = &candles[..split];
    let head_closes = &full_closes[..split];

    for period in [9_usize, 14, 21] {
        let full_bands = bollinger(&full_closes, period, 2.0);
        let head_bands = bollinger(head_closes, period, 2.0);
        assert_prefix("bollinger.upper", &full_bands.upper, &head_bands.upper);
        assert_prefix("bollinger.middle", &full_bands.middle, &head_bands.middle);
        assert_prefix("bollinger.lower", &full_bands.lower, &head_bands.lower);

        assert_prefix("atr", &atr(candles, period), &atr(head_candles, period));

        let full_channels = keltner(candles, period, 2.0);
        let head_channels = keltner(head_candles, period, 2.0);
        assert_prefix("keltner.upper", &full_channels.upper, &head_channels.upper);
        assert_prefix("keltner.lower", &full_channels.lower, &head_channels.lower);

        assert_prefix("adx", &adx(candles, period), &adx(head_candles, period));
    }
}

#[test]
fn empty_input_yields_empty_output() {
    let candles: Vec<Candle> = Vec::new();
    let values: Vec<f64> = Vec::new();

    let bands = bollinger(&values, 20, 2.0);
    assert!(bands.upper.is_empty());
    assert!(bands.middle.is_empty());
    assert!(bands.lower.is_empty());

    assert!(atr(&candles, 14).is_empty());

    let channels = keltner(&candles, 20, 2.0);
    assert!(channels.upper.is_empty());
    assert!(channels.lower.is_empty());

    assert!(adx(&candles, 14).is_empty());
}

#[test]
fn zero_and_oversized_periods_yield_no_values() {
    let candles = flat_candles(10, "100.0");
    let values = closes(&candles);

    for period in [0_usize, 100] {
        let bands = bollinger(&values, period, 2.0);
        assert!(
            bands.upper.iter().all(Option::is_none),
            "bollinger upper period {period}"
        );
        assert!(
            bands.middle.iter().all(Option::is_none),
            "bollinger middle period {period}"
        );
        assert!(
            bands.lower.iter().all(Option::is_none),
            "bollinger lower period {period}"
        );

        assert!(
            atr(&candles, period).iter().all(Option::is_none),
            "atr period {period}"
        );

        let channels = keltner(&candles, period, 2.0);
        assert!(
            channels.upper.iter().all(Option::is_none),
            "keltner upper period {period}"
        );
        assert!(
            channels.lower.iter().all(Option::is_none),
            "keltner lower period {period}"
        );

        assert!(
            adx(&candles, period).iter().all(Option::is_none),
            "adx period {period}"
        );
    }
}

#[test]
fn flat_series_collapses_to_zero_range_and_zero_variance() {
    let candles = flat_candles(60, "100.0");
    let values = closes(&candles);

    let bands = bollinger(&values, 20, 2.0);
    assert!(
        bands.upper[..19].iter().all(Option::is_none),
        "bollinger upper warm-up"
    );
    assert_flat("bollinger.upper", &bands.upper, 100.0);
    assert_flat("bollinger.middle", &bands.middle, 100.0);
    assert_flat("bollinger.lower", &bands.lower, 100.0);

    let ranges = atr(&candles, 14);
    assert!(
        ranges[..14].iter().all(Option::is_none),
        "atr warm-up excludes the seed bar"
    );
    assert!(ranges[14].is_some(), "atr seeds at index period");
    assert_flat("atr", &ranges, 0.0);

    let channels = keltner(&candles, 20, 2.0);
    assert!(
        channels.upper[..20].iter().all(Option::is_none),
        "keltner upper warm-up"
    );
    assert_flat("keltner.upper", &channels.upper, 100.0);
    assert_flat("keltner.lower", &channels.lower, 100.0);

    let strength = adx(&candles, 14);
    assert!(
        strength[..27].iter().all(Option::is_none),
        "adx warm-up is two periods minus one"
    );
    assert!(strength[27].is_some(), "adx seeds at index 2 * period - 1");
    assert_flat("adx", &strength, 0.0);
}
