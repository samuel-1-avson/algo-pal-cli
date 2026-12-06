//! Golden-fixture parity for `runHistoricalBacktest`.
//!
//! Every file under `fixtures/golden/backtest` is a full `BacktestResult` the
//! reference produced from one frozen dataset, one strategy, and the fixed
//! request in its `input`. The test replays the request and compares the whole
//! document: the assumptions, the per-bar equity curve, every trade, and the
//! metric block.
//!
//! Comparison rules (see `agent-kit/skills/algopal-parity-testing`):
//! strings, enums, booleans, and integral numbers are exact; `f64` fields use
//! `abs(a - b) <= max(1e-9 * max(|a|, |b|), 1e-12)`; arrays must align
//! element for element; and objects must have identical key sets, so a missing
//! or extra field fails.
//!
//! There are 14 strategies x 5 datasets = 70 fixtures, one test each, so a
//! regression names the dataset and strategy in the test name.

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::unwrap_used,
    non_snake_case
)]
// The test names mirror the `<dataset>__<strategy>` fixture file names, so a
// failure names the exact fixture; the double underscore is intentional.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use ap_backtest::{BacktestRequest, BacktestResult, run_historical_backtest};
use ap_core::types::Candle;
use ap_strategy::StrategyId;
use ap_testkit::{DatasetFixtures, GoldenFixtures};
use serde::Deserialize;
use serde_json::Value;

/// The fixture payload shape written by `scripts/export-golden-fixtures.ts`.
#[derive(Debug, Deserialize)]
struct GoldenBacktestFixture {
    /// Golden schema version.
    schema: u64,
    /// Reference tag the fixture was exported from.
    source_tag: String,
    /// Exported function name.
    function: String,
    /// Export inputs.
    input: GoldenInput,
    /// The reference's `BacktestResult`.
    output: BacktestResult,
}

/// The `input` object of a backtest fixture.
#[derive(Debug, Deserialize)]
struct GoldenInput {
    /// Frozen dataset id.
    dataset: String,
    /// The request the exporter used.
    request: BacktestRequest,
}

/// Per-dataset candle cache: five datasets are loaded once, not 70 times.
fn cache() -> &'static Mutex<BTreeMap<String, Arc<Vec<Candle>>>> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, Arc<Vec<Candle>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Loads one frozen dataset, reusing the cached copy.
fn candles_for(dataset: &str) -> Arc<Vec<Candle>> {
    if let Some(candles) = cache().lock().expect("dataset cache poisoned").get(dataset) {
        return Arc::clone(candles);
    }
    let loaded = DatasetFixtures::new()
        .load(dataset)
        .expect("frozen dataset loads");
    assert_eq!(
        loaded.count,
        loaded.candles.len(),
        "{dataset}: manifest count disagrees with the candle array"
    );
    let candles = Arc::new(loaded.candles);
    let mut guard = cache().lock().expect("dataset cache poisoned");
    Arc::clone(guard.entry(dataset.to_owned()).or_insert(candles))
}

/// Resolves a fixture path, preferring plain JSON over gzip.
fn fixture_path(fixtures: &GoldenFixtures, dataset: &str, id: StrategyId) -> PathBuf {
    let plain = PathBuf::from(format!("backtest/{dataset}__{}.json", id.as_str()));
    if fixtures.root().join(&plain).is_file() {
        return plain;
    }
    PathBuf::from(format!("backtest/{dataset}__{}.json.gz", id.as_str()))
}

/// Replays one golden fixture and compares the complete document.
fn run_fixture(dataset: &str, id: StrategyId) {
    let fixtures = GoldenFixtures::new();
    let relative = fixture_path(&fixtures, dataset, id);
    let label = relative.display().to_string();
    let fixture: GoldenBacktestFixture = fixtures
        .read_typed(&relative)
        .unwrap_or_else(|error| panic!("{label}: {error}"));

    assert_eq!(fixture.schema, 1, "{label}: schema");
    assert_eq!(
        fixture.source_tag, "web-reference-v0",
        "{label}: source tag"
    );
    assert_eq!(
        fixture.function, "runHistoricalBacktest",
        "{label}: function"
    );
    assert_eq!(fixture.input.dataset, dataset, "{label}: dataset");
    assert_eq!(
        fixture.input.request.strategy_id, id,
        "{label}: strategy id"
    );

    let candles = candles_for(dataset);
    let actual = run_historical_backtest(
        &fixture.input.request,
        &candles,
        fixture.output.provider,
        fixture.output.generated_at,
    )
    .unwrap_or_else(|error| panic!("{label}: {error}"));

    let actual = serde_json::to_value(&actual).expect("result serializes");
    let expected = serde_json::to_value(&fixture.output).expect("golden serializes");
    assert_json_parity(&actual, &expected, &label);
}

/// Recursively compares a serialized result against the golden document.
fn assert_json_parity(actual: &Value, expected: &Value, path: &str) {
    match (actual, expected) {
        (Value::Object(actual_fields), Value::Object(expected_fields)) => {
            assert_eq!(
                actual_fields.len(),
                expected_fields.len(),
                "{path}: field count differs (actual {actual_fields:?})"
            );
            for (key, expected_value) in expected_fields {
                let actual_value = actual_fields
                    .get(key)
                    .unwrap_or_else(|| panic!("{path}: missing field `{key}`"));
                assert_json_parity(actual_value, expected_value, &format!("{path}.{key}"));
            }
        }
        (Value::Array(actual_items), Value::Array(expected_items)) => {
            assert_eq!(
                actual_items.len(),
                expected_items.len(),
                "{path}: array length differs"
            );
            for (index, (actual_item, expected_item)) in
                actual_items.iter().zip(expected_items).enumerate()
            {
                assert_json_parity(actual_item, expected_item, &format!("{path}[{index}]"));
            }
        }
        (Value::Number(actual_number), Value::Number(expected_number)) => {
            let actual_value = actual_number
                .as_f64()
                .unwrap_or_else(|| panic!("{path}: non-f64 number {actual_number}"));
            let expected_value = expected_number
                .as_f64()
                .unwrap_or_else(|| panic!("{path}: non-f64 number {expected_number}"));
            if actual_value.fract() == 0.0 && expected_value.fract() == 0.0 {
                assert_eq!(
                    actual_value, expected_value,
                    "{path}: integer value differs"
                );
                return;
            }
            let difference = (actual_value - expected_value).abs();
            let tolerance = (1e-9 * actual_value.abs().max(expected_value.abs())).max(1e-12);
            assert!(
                difference <= tolerance,
                "{path}: actual {actual_value:?} vs expected {expected_value:?} \
                 (difference {difference:e}, tolerance {tolerance:e})"
            );
        }
        _ => assert_eq!(actual, expected, "{path}: value differs"),
    }
}

/// Guards the comparator itself: a perturbed number, a missing field, or a
/// short array must fail, so the 70 passing fixtures cannot be vacuous.
#[test]
fn the_comparator_rejects_mismatches() {
    let expected = serde_json::json!({"price": 1.0, "nested": {"count": 3}, "rows": [1.0, 2.0]});

    let perturbed = serde_json::json!({"price": 1.5, "nested": {"count": 3}, "rows": [1.0, 2.0]});
    assert!(
        std::panic::catch_unwind(|| assert_json_parity(&perturbed, &expected, "probe")).is_err(),
        "a 50% float error must fail"
    );

    let missing = serde_json::json!({"price": 1.0, "rows": [1.0, 2.0]});
    assert!(
        std::panic::catch_unwind(|| assert_json_parity(&missing, &expected, "probe")).is_err(),
        "a missing field must fail"
    );

    let short = serde_json::json!({"price": 1.0, "nested": {"count": 3}, "rows": [1.0]});
    assert!(
        std::panic::catch_unwind(|| assert_json_parity(&short, &expected, "probe")).is_err(),
        "a short array must fail"
    );

    let exact_integer =
        serde_json::json!({"price": 1.0, "nested": {"count": 4}, "rows": [1.0, 2.0]});
    assert!(
        std::panic::catch_unwind(|| assert_json_parity(&exact_integer, &expected, "probe"))
            .is_err(),
        "an off-by-one count must fail"
    );

    let within_tolerance =
        serde_json::json!({"price": 1.0 + 1e-12, "nested": {"count": 3}, "rows": [1.0, 2.0]});
    assert_json_parity(&within_tolerance, &expected, "probe");
}

/// Every fixture in the frozen tree is present exactly once.
#[test]
fn all_seventy_backtest_fixtures_are_present() {
    let fixtures = GoldenFixtures::new();
    let mut count = 0_usize;
    for dataset in ap_testkit::DATASET_IDS {
        for id in StrategyId::ALL {
            let relative = fixture_path(&fixtures, dataset, id);
            assert!(
                fixtures.root().join(&relative).is_file(),
                "missing fixture {}",
                relative.display()
            );
            count += 1;
        }
    }
    assert_eq!(count, 70, "expected 70 backtest fixtures");

    let directory = fixtures.root().join("backtest");
    let files = std::fs::read_dir(&directory)
        .expect("backtest directory")
        .filter(|entry| {
            entry
                .as_ref()
                .is_ok_and(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        })
        .count();
    assert_eq!(files, 70, "backtest directory holds 70 files");
}

/// Declares one `#[test]` per fixture, named `<dataset>__<strategy>`.
macro_rules! golden_cases {
    ($($name:ident => ($dataset:literal, $strategy:ident)),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                run_fixture($dataset, StrategyId::$strategy);
            }
        )*
    };
}

golden_cases! {
    golden_btc_1h__ema_crossover => ("btc_1h", EmaCrossover),
    golden_btc_1h__rsi_mean_reversion => ("btc_1h", RsiMeanReversion),
    golden_btc_1h__macd_momentum => ("btc_1h", MacdMomentum),
    golden_btc_1h__bollinger_reversion => ("btc_1h", BollingerReversion),
    golden_btc_1h__donchian_breakout => ("btc_1h", DonchianBreakout),
    golden_btc_1h__vwap_reversion => ("btc_1h", VwapReversion),
    golden_btc_1h__volatility_breakout => ("btc_1h", VolatilityBreakout),
    golden_btc_1h__regime_adaptive => ("btc_1h", RegimeAdaptive),
    golden_btc_1h__multi_factor_confluence => ("btc_1h", MultiFactorConfluence),
    golden_btc_1h__supertrend_ichimoku_fusion => ("btc_1h", SupertrendIchimokuFusion),
    golden_btc_1h__mean_reversion_sniper => ("btc_1h", MeanReversionSniper),
    golden_btc_1h__keltner_squeeze_breakout => ("btc_1h", KeltnerSqueezeBreakout),
    golden_btc_1h__smart_money_flow => ("btc_1h", SmartMoneyFlow),
    golden_btc_1h__ai_adaptive_ensemble => ("btc_1h", AiAdaptiveEnsemble),

    golden_eth_15m__ema_crossover => ("eth_15m", EmaCrossover),
    golden_eth_15m__rsi_mean_reversion => ("eth_15m", RsiMeanReversion),
    golden_eth_15m__macd_momentum => ("eth_15m", MacdMomentum),
    golden_eth_15m__bollinger_reversion => ("eth_15m", BollingerReversion),
    golden_eth_15m__donchian_breakout => ("eth_15m", DonchianBreakout),
    golden_eth_15m__vwap_reversion => ("eth_15m", VwapReversion),
    golden_eth_15m__volatility_breakout => ("eth_15m", VolatilityBreakout),
    golden_eth_15m__regime_adaptive => ("eth_15m", RegimeAdaptive),
    golden_eth_15m__multi_factor_confluence => ("eth_15m", MultiFactorConfluence),
    golden_eth_15m__supertrend_ichimoku_fusion => ("eth_15m", SupertrendIchimokuFusion),
    golden_eth_15m__mean_reversion_sniper => ("eth_15m", MeanReversionSniper),
    golden_eth_15m__keltner_squeeze_breakout => ("eth_15m", KeltnerSqueezeBreakout),
    golden_eth_15m__smart_money_flow => ("eth_15m", SmartMoneyFlow),
    golden_eth_15m__ai_adaptive_ensemble => ("eth_15m", AiAdaptiveEnsemble),

    golden_eurusd_1h__ema_crossover => ("eurusd_1h", EmaCrossover),
    golden_eurusd_1h__rsi_mean_reversion => ("eurusd_1h", RsiMeanReversion),
    golden_eurusd_1h__macd_momentum => ("eurusd_1h", MacdMomentum),
    golden_eurusd_1h__bollinger_reversion => ("eurusd_1h", BollingerReversion),
    golden_eurusd_1h__donchian_breakout => ("eurusd_1h", DonchianBreakout),
    golden_eurusd_1h__vwap_reversion => ("eurusd_1h", VwapReversion),
    golden_eurusd_1h__volatility_breakout => ("eurusd_1h", VolatilityBreakout),
    golden_eurusd_1h__regime_adaptive => ("eurusd_1h", RegimeAdaptive),
    golden_eurusd_1h__multi_factor_confluence => ("eurusd_1h", MultiFactorConfluence),
    golden_eurusd_1h__supertrend_ichimoku_fusion => ("eurusd_1h", SupertrendIchimokuFusion),
    golden_eurusd_1h__mean_reversion_sniper => ("eurusd_1h", MeanReversionSniper),
    golden_eurusd_1h__keltner_squeeze_breakout => ("eurusd_1h", KeltnerSqueezeBreakout),
    golden_eurusd_1h__smart_money_flow => ("eurusd_1h", SmartMoneyFlow),
    golden_eurusd_1h__ai_adaptive_ensemble => ("eurusd_1h", AiAdaptiveEnsemble),

    golden_paxg_1d__ema_crossover => ("paxg_1d", EmaCrossover),
    golden_paxg_1d__rsi_mean_reversion => ("paxg_1d", RsiMeanReversion),
    golden_paxg_1d__macd_momentum => ("paxg_1d", MacdMomentum),
    golden_paxg_1d__bollinger_reversion => ("paxg_1d", BollingerReversion),
    golden_paxg_1d__donchian_breakout => ("paxg_1d", DonchianBreakout),
    golden_paxg_1d__vwap_reversion => ("paxg_1d", VwapReversion),
    golden_paxg_1d__volatility_breakout => ("paxg_1d", VolatilityBreakout),
    golden_paxg_1d__regime_adaptive => ("paxg_1d", RegimeAdaptive),
    golden_paxg_1d__multi_factor_confluence => ("paxg_1d", MultiFactorConfluence),
    golden_paxg_1d__supertrend_ichimoku_fusion => ("paxg_1d", SupertrendIchimokuFusion),
    golden_paxg_1d__mean_reversion_sniper => ("paxg_1d", MeanReversionSniper),
    golden_paxg_1d__keltner_squeeze_breakout => ("paxg_1d", KeltnerSqueezeBreakout),
    golden_paxg_1d__smart_money_flow => ("paxg_1d", SmartMoneyFlow),
    golden_paxg_1d__ai_adaptive_ensemble => ("paxg_1d", AiAdaptiveEnsemble),

    golden_spy_1h__ema_crossover => ("spy_1h", EmaCrossover),
    golden_spy_1h__rsi_mean_reversion => ("spy_1h", RsiMeanReversion),
    golden_spy_1h__macd_momentum => ("spy_1h", MacdMomentum),
    golden_spy_1h__bollinger_reversion => ("spy_1h", BollingerReversion),
    golden_spy_1h__donchian_breakout => ("spy_1h", DonchianBreakout),
    golden_spy_1h__vwap_reversion => ("spy_1h", VwapReversion),
    golden_spy_1h__volatility_breakout => ("spy_1h", VolatilityBreakout),
    golden_spy_1h__regime_adaptive => ("spy_1h", RegimeAdaptive),
    golden_spy_1h__multi_factor_confluence => ("spy_1h", MultiFactorConfluence),
    golden_spy_1h__supertrend_ichimoku_fusion => ("spy_1h", SupertrendIchimokuFusion),
    golden_spy_1h__mean_reversion_sniper => ("spy_1h", MeanReversionSniper),
    golden_spy_1h__keltner_squeeze_breakout => ("spy_1h", KeltnerSqueezeBreakout),
    golden_spy_1h__smart_money_flow => ("spy_1h", SmartMoneyFlow),
    golden_spy_1h__ai_adaptive_ensemble => ("spy_1h", AiAdaptiveEnsemble),
}
