//! Golden-fixture parity for all 14 built-in strategies.
//!
//! Every file under `fixtures/golden/strategies` replays
//! `evaluateStrategyAtBar` on the frozen dataset named in its input, starting
//! at `startIndex` and running to the last bar. The comparison is exact: each
//! bar must produce the same `BUY`/`SELL`/`HOLD` string as the reference.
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

use ap_core::types::Candle;
use ap_strategy::{IndicatorSnapshot, Strategy, StrategyId, StrategyRegistry, StrategySignal};
use ap_testkit::{DatasetFixtures, GoldenFixtures};
use serde::Deserialize;

/// The fixture payload shape written by `scripts/export-golden-fixtures.ts`.
#[derive(Debug, Deserialize)]
struct GoldenStrategyFixture {
    /// Golden schema version.
    schema: u64,
    /// Reference tag the fixture was exported from.
    source_tag: String,
    /// Exported function name.
    function: String,
    /// Export inputs.
    input: GoldenInput,
    /// Expected signal per bar, starting at `input.start_index`.
    output: Vec<String>,
}

/// The `input` object of a strategy fixture.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenInput {
    /// Frozen dataset id.
    dataset: String,
    /// First evaluated bar.
    start_index: usize,
    /// Strategy id.
    strategy_id: String,
}

/// Per-dataset load cache: five snapshots are built once, not 70 times.
#[derive(Debug, Default)]
struct DatasetCache {
    /// Loaded candle series.
    candles: BTreeMap<String, Arc<Vec<Candle>>>,
    /// Snapshot built from `candles`.
    snapshots: BTreeMap<String, Arc<IndicatorSnapshot>>,
}

/// Process-wide cache shared by the 70 tests.
fn cache() -> &'static Mutex<DatasetCache> {
    static CACHE: OnceLock<Mutex<DatasetCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(DatasetCache::default()))
}

/// Loads one frozen dataset, reusing the cached copy.
fn candles_for(dataset: &str) -> Arc<Vec<Candle>> {
    let mut guard = cache().lock().expect("dataset cache poisoned");
    if let Some(candles) = guard.candles.get(dataset) {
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
    guard
        .candles
        .insert(dataset.to_owned(), Arc::clone(&candles));
    candles
}

/// Builds (once) the snapshot for one frozen dataset.
fn snapshot_for(dataset: &str) -> Arc<IndicatorSnapshot> {
    if let Some(snapshot) = cache()
        .lock()
        .expect("dataset cache poisoned")
        .snapshots
        .get(dataset)
    {
        return Arc::clone(snapshot);
    }
    let candles = candles_for(dataset);
    let snapshot = Arc::new(IndicatorSnapshot::from_candles(&candles));
    let mut guard = cache().lock().expect("dataset cache poisoned");
    Arc::clone(
        guard
            .snapshots
            .entry(dataset.to_owned())
            .or_insert(snapshot),
    )
}

/// Resolves a fixture path, preferring plain JSON over gzip.
fn fixture_path(fixtures: &GoldenFixtures, dataset: &str, id: StrategyId) -> PathBuf {
    let plain = PathBuf::from(format!("strategies/{dataset}__{}.json", id.as_str()));
    if fixtures.root().join(&plain).is_file() {
        return plain;
    }
    PathBuf::from(format!("strategies/{dataset}__{}.json.gz", id.as_str()))
}

/// Replays one golden fixture bar by bar.
fn run_fixture(dataset: &str, id: StrategyId) {
    let fixtures = GoldenFixtures::new();
    let relative = fixture_path(&fixtures, dataset, id);
    let label = relative.display().to_string();
    let fixture: GoldenStrategyFixture = fixtures
        .read_typed(&relative)
        .unwrap_or_else(|error| panic!("{label}: {error}"));

    assert_eq!(fixture.schema, 1, "{label}: schema");
    assert_eq!(
        fixture.source_tag, "web-reference-v0",
        "{label}: source tag"
    );
    assert_eq!(
        fixture.function, "evaluateStrategyAtBar",
        "{label}: function"
    );
    assert_eq!(fixture.input.dataset, dataset, "{label}: dataset");
    assert_eq!(
        fixture.input.strategy_id,
        id.as_str(),
        "{label}: strategy id"
    );

    let candles = candles_for(dataset);
    let snapshot = snapshot_for(dataset);
    let start = fixture.input.start_index;
    assert!(start < candles.len(), "{label}: start index past the data");
    assert_eq!(
        fixture.output.len(),
        candles.len() - start,
        "{label}: signal count"
    );

    let strategy = StrategyRegistry::get(id);
    for (offset, expected) in fixture.output.iter().enumerate() {
        let expected_signal: StrategySignal = expected
            .parse()
            .unwrap_or_else(|error| panic!("{label}: {error}"));
        let index = start + offset;
        let actual = strategy.evaluate(&candles, &snapshot, index);
        assert_eq!(
            actual, expected_signal,
            "{label}: first mismatch at bar {index} (expected {expected})"
        );
    }
}

/// Every fixture in the frozen tree is present exactly once.
#[test]
fn all_seventy_strategy_fixtures_are_present() {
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
    assert_eq!(count, 70, "expected 70 strategy fixtures");

    let directory = fixtures.root().join("strategies");
    let files = std::fs::read_dir(&directory)
        .expect("strategies directory")
        .filter(|entry| {
            entry
                .as_ref()
                .is_ok_and(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        })
        .count();
    assert_eq!(files, 70, "strategies directory holds 70 files");
}

// btc_1h
#[test]
fn golden_btc_1h__ema_crossover() {
    run_fixture("btc_1h", StrategyId::EmaCrossover);
}

#[test]
fn golden_btc_1h__rsi_mean_reversion() {
    run_fixture("btc_1h", StrategyId::RsiMeanReversion);
}

#[test]
fn golden_btc_1h__macd_momentum() {
    run_fixture("btc_1h", StrategyId::MacdMomentum);
}

#[test]
fn golden_btc_1h__bollinger_reversion() {
    run_fixture("btc_1h", StrategyId::BollingerReversion);
}

#[test]
fn golden_btc_1h__donchian_breakout() {
    run_fixture("btc_1h", StrategyId::DonchianBreakout);
}

#[test]
fn golden_btc_1h__vwap_reversion() {
    run_fixture("btc_1h", StrategyId::VwapReversion);
}

#[test]
fn golden_btc_1h__volatility_breakout() {
    run_fixture("btc_1h", StrategyId::VolatilityBreakout);
}

#[test]
fn golden_btc_1h__regime_adaptive() {
    run_fixture("btc_1h", StrategyId::RegimeAdaptive);
}

#[test]
fn golden_btc_1h__multi_factor_confluence() {
    run_fixture("btc_1h", StrategyId::MultiFactorConfluence);
}

#[test]
fn golden_btc_1h__supertrend_ichimoku_fusion() {
    run_fixture("btc_1h", StrategyId::SupertrendIchimokuFusion);
}

#[test]
fn golden_btc_1h__mean_reversion_sniper() {
    run_fixture("btc_1h", StrategyId::MeanReversionSniper);
}

#[test]
fn golden_btc_1h__keltner_squeeze_breakout() {
    run_fixture("btc_1h", StrategyId::KeltnerSqueezeBreakout);
}

#[test]
fn golden_btc_1h__smart_money_flow() {
    run_fixture("btc_1h", StrategyId::SmartMoneyFlow);
}

#[test]
fn golden_btc_1h__ai_adaptive_ensemble() {
    run_fixture("btc_1h", StrategyId::AiAdaptiveEnsemble);
}

// eth_15m
#[test]
fn golden_eth_15m__ema_crossover() {
    run_fixture("eth_15m", StrategyId::EmaCrossover);
}

#[test]
fn golden_eth_15m__rsi_mean_reversion() {
    run_fixture("eth_15m", StrategyId::RsiMeanReversion);
}

#[test]
fn golden_eth_15m__macd_momentum() {
    run_fixture("eth_15m", StrategyId::MacdMomentum);
}

#[test]
fn golden_eth_15m__bollinger_reversion() {
    run_fixture("eth_15m", StrategyId::BollingerReversion);
}

#[test]
fn golden_eth_15m__donchian_breakout() {
    run_fixture("eth_15m", StrategyId::DonchianBreakout);
}

#[test]
fn golden_eth_15m__vwap_reversion() {
    run_fixture("eth_15m", StrategyId::VwapReversion);
}

#[test]
fn golden_eth_15m__volatility_breakout() {
    run_fixture("eth_15m", StrategyId::VolatilityBreakout);
}

#[test]
fn golden_eth_15m__regime_adaptive() {
    run_fixture("eth_15m", StrategyId::RegimeAdaptive);
}

#[test]
fn golden_eth_15m__multi_factor_confluence() {
    run_fixture("eth_15m", StrategyId::MultiFactorConfluence);
}

#[test]
fn golden_eth_15m__supertrend_ichimoku_fusion() {
    run_fixture("eth_15m", StrategyId::SupertrendIchimokuFusion);
}

#[test]
fn golden_eth_15m__mean_reversion_sniper() {
    run_fixture("eth_15m", StrategyId::MeanReversionSniper);
}

#[test]
fn golden_eth_15m__keltner_squeeze_breakout() {
    run_fixture("eth_15m", StrategyId::KeltnerSqueezeBreakout);
}

#[test]
fn golden_eth_15m__smart_money_flow() {
    run_fixture("eth_15m", StrategyId::SmartMoneyFlow);
}

#[test]
fn golden_eth_15m__ai_adaptive_ensemble() {
    run_fixture("eth_15m", StrategyId::AiAdaptiveEnsemble);
}

// eurusd_1h
#[test]
fn golden_eurusd_1h__ema_crossover() {
    run_fixture("eurusd_1h", StrategyId::EmaCrossover);
}

#[test]
fn golden_eurusd_1h__rsi_mean_reversion() {
    run_fixture("eurusd_1h", StrategyId::RsiMeanReversion);
}

#[test]
fn golden_eurusd_1h__macd_momentum() {
    run_fixture("eurusd_1h", StrategyId::MacdMomentum);
}

#[test]
fn golden_eurusd_1h__bollinger_reversion() {
    run_fixture("eurusd_1h", StrategyId::BollingerReversion);
}

#[test]
fn golden_eurusd_1h__donchian_breakout() {
    run_fixture("eurusd_1h", StrategyId::DonchianBreakout);
}

#[test]
fn golden_eurusd_1h__vwap_reversion() {
    run_fixture("eurusd_1h", StrategyId::VwapReversion);
}

#[test]
fn golden_eurusd_1h__volatility_breakout() {
    run_fixture("eurusd_1h", StrategyId::VolatilityBreakout);
}

#[test]
fn golden_eurusd_1h__regime_adaptive() {
    run_fixture("eurusd_1h", StrategyId::RegimeAdaptive);
}

#[test]
fn golden_eurusd_1h__multi_factor_confluence() {
    run_fixture("eurusd_1h", StrategyId::MultiFactorConfluence);
}

#[test]
fn golden_eurusd_1h__supertrend_ichimoku_fusion() {
    run_fixture("eurusd_1h", StrategyId::SupertrendIchimokuFusion);
}

#[test]
fn golden_eurusd_1h__mean_reversion_sniper() {
    run_fixture("eurusd_1h", StrategyId::MeanReversionSniper);
}

#[test]
fn golden_eurusd_1h__keltner_squeeze_breakout() {
    run_fixture("eurusd_1h", StrategyId::KeltnerSqueezeBreakout);
}

#[test]
fn golden_eurusd_1h__smart_money_flow() {
    run_fixture("eurusd_1h", StrategyId::SmartMoneyFlow);
}

#[test]
fn golden_eurusd_1h__ai_adaptive_ensemble() {
    run_fixture("eurusd_1h", StrategyId::AiAdaptiveEnsemble);
}

// paxg_1d
#[test]
fn golden_paxg_1d__ema_crossover() {
    run_fixture("paxg_1d", StrategyId::EmaCrossover);
}

#[test]
fn golden_paxg_1d__rsi_mean_reversion() {
    run_fixture("paxg_1d", StrategyId::RsiMeanReversion);
}

#[test]
fn golden_paxg_1d__macd_momentum() {
    run_fixture("paxg_1d", StrategyId::MacdMomentum);
}

#[test]
fn golden_paxg_1d__bollinger_reversion() {
    run_fixture("paxg_1d", StrategyId::BollingerReversion);
}

#[test]
fn golden_paxg_1d__donchian_breakout() {
    run_fixture("paxg_1d", StrategyId::DonchianBreakout);
}

#[test]
fn golden_paxg_1d__vwap_reversion() {
    run_fixture("paxg_1d", StrategyId::VwapReversion);
}

#[test]
fn golden_paxg_1d__volatility_breakout() {
    run_fixture("paxg_1d", StrategyId::VolatilityBreakout);
}

#[test]
fn golden_paxg_1d__regime_adaptive() {
    run_fixture("paxg_1d", StrategyId::RegimeAdaptive);
}

#[test]
fn golden_paxg_1d__multi_factor_confluence() {
    run_fixture("paxg_1d", StrategyId::MultiFactorConfluence);
}

#[test]
fn golden_paxg_1d__supertrend_ichimoku_fusion() {
    run_fixture("paxg_1d", StrategyId::SupertrendIchimokuFusion);
}

#[test]
fn golden_paxg_1d__mean_reversion_sniper() {
    run_fixture("paxg_1d", StrategyId::MeanReversionSniper);
}

#[test]
fn golden_paxg_1d__keltner_squeeze_breakout() {
    run_fixture("paxg_1d", StrategyId::KeltnerSqueezeBreakout);
}

#[test]
fn golden_paxg_1d__smart_money_flow() {
    run_fixture("paxg_1d", StrategyId::SmartMoneyFlow);
}

#[test]
fn golden_paxg_1d__ai_adaptive_ensemble() {
    run_fixture("paxg_1d", StrategyId::AiAdaptiveEnsemble);
}

// spy_1h
#[test]
fn golden_spy_1h__ema_crossover() {
    run_fixture("spy_1h", StrategyId::EmaCrossover);
}

#[test]
fn golden_spy_1h__rsi_mean_reversion() {
    run_fixture("spy_1h", StrategyId::RsiMeanReversion);
}

#[test]
fn golden_spy_1h__macd_momentum() {
    run_fixture("spy_1h", StrategyId::MacdMomentum);
}

#[test]
fn golden_spy_1h__bollinger_reversion() {
    run_fixture("spy_1h", StrategyId::BollingerReversion);
}

#[test]
fn golden_spy_1h__donchian_breakout() {
    run_fixture("spy_1h", StrategyId::DonchianBreakout);
}

#[test]
fn golden_spy_1h__vwap_reversion() {
    run_fixture("spy_1h", StrategyId::VwapReversion);
}

#[test]
fn golden_spy_1h__volatility_breakout() {
    run_fixture("spy_1h", StrategyId::VolatilityBreakout);
}

#[test]
fn golden_spy_1h__regime_adaptive() {
    run_fixture("spy_1h", StrategyId::RegimeAdaptive);
}

#[test]
fn golden_spy_1h__multi_factor_confluence() {
    run_fixture("spy_1h", StrategyId::MultiFactorConfluence);
}

#[test]
fn golden_spy_1h__supertrend_ichimoku_fusion() {
    run_fixture("spy_1h", StrategyId::SupertrendIchimokuFusion);
}

#[test]
fn golden_spy_1h__mean_reversion_sniper() {
    run_fixture("spy_1h", StrategyId::MeanReversionSniper);
}

#[test]
fn golden_spy_1h__keltner_squeeze_breakout() {
    run_fixture("spy_1h", StrategyId::KeltnerSqueezeBreakout);
}

#[test]
fn golden_spy_1h__smart_money_flow() {
    run_fixture("spy_1h", StrategyId::SmartMoneyFlow);
}

#[test]
fn golden_spy_1h__ai_adaptive_ensemble() {
    run_fixture("spy_1h", StrategyId::AiAdaptiveEnsemble);
}
