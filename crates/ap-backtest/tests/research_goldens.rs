//! Golden-fixture parity and invariants for the deterministic research
//! studies.
//!
//! Ten frozen fixtures cover two datasets x five studies:
//! `research/{btc_1h,spy_1h}__{cpcv,reality_check,grid,walk_forward,monte_carlo}.json`. The
//! comparison rules are the parity contract's: strings, enums, booleans, and
//! integral numbers are exact; `f64` fields use
//! `abs(a - b) <= max(1e-9 * max(|a|, |b|), 1e-12)`; arrays align element for
//! element; and objects must have identical key sets.
//!
//! Beyond the fixtures, the suite pins the properties the studies must keep:
//! determinism on repeat runs, seed sensitivity of the bootstrap, chronological
//! train/test boundaries with no in-sample leakage, and typed errors for
//! invalid parameters.

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::unwrap_used,
    non_snake_case
)]
// The test names mirror the `<dataset>__<study>` fixture file names, so a
// failure names the exact fixture; the double underscore is intentional.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use ap_backtest::{
    AnalysisError, BacktestError, BacktestRequest, BacktestResult, DEFAULT_MONTE_CARLO_BLOCK_SIZE,
    DEFAULT_MONTE_CARLO_ITERATIONS, MonteCarloResult, OptimizationResult, StudyRequest,
    WalkForwardResult, WalkForwardSplit, WalkForwardVerdict, run_block_bootstrap_monte_carlo,
    run_historical_backtest, run_parameter_grid, run_walk_forward_validation, walk_forward_splits,
};
use ap_core::types::Candle;
use ap_strategy::StrategyId;
use ap_testkit::{DatasetFixtures, GoldenFixtures};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;

/// The exporter's frozen clock, 2026-01-01T00:00:00Z in Unix milliseconds.
const FROZEN_NOW: i64 = 1_767_225_600_000;

/// The fixture payload shape written by `scripts/export-golden-fixtures.ts`.
#[derive(Debug, Deserialize)]
struct GoldenFixture<T> {
    /// Golden schema version.
    schema: u64,
    /// Reference tag the fixture was exported from.
    source_tag: String,
    /// Exported function name.
    function: String,
    /// Export inputs.
    input: GoldenInput,
    /// The reference's typed output document.
    output: T,
}

/// The `input` object of a research fixture.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenInput {
    /// Frozen dataset id.
    dataset: String,
    /// Grid and walk-forward parameters.
    #[serde(default)]
    params: Option<GoldenParams>,
    /// Monte Carlo source backtest name, `<dataset>__<strategy>`.
    #[serde(default)]
    base_backtest: Option<String>,
    /// Monte Carlo path count.
    #[serde(default)]
    iterations: Option<usize>,
    /// Monte Carlo block length.
    #[serde(default)]
    block_size: Option<usize>,
}

/// The `params` object of a grid or walk-forward fixture.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenParams {
    /// Strategy the exporter replayed.
    strategy_id: StrategyId,
    /// Starting capital.
    initial_capital: f64,
    /// Taker fee in basis points.
    fee_bps: f64,
    /// Slippage in basis points.
    slippage_bps: f64,
}

/// A golden backtest fixture, used to recover the dataset's symbol, timeframe,
/// provider, and request.
#[derive(Debug, Deserialize)]
struct GoldenBacktestFixture {
    /// The request the exporter used.
    input: BacktestInput,
    /// The reference's full backtest result.
    output: BacktestResult,
}

/// The `input` object of a backtest fixture.
#[derive(Debug, Deserialize)]
struct BacktestInput {
    /// Request of the reference run.
    request: BacktestRequest,
}

/// Per-dataset candle cache: each dataset is loaded once, not once per test.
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

/// Loads the frozen `ema_crossover` backtest of a dataset.
fn backtest_fixture(dataset: &str) -> GoldenBacktestFixture {
    let fixtures = GoldenFixtures::new();
    let plain = PathBuf::from(format!("backtest/{dataset}__ema_crossover.json"));
    let relative = if fixtures.root().join(&plain).is_file() {
        plain
    } else {
        PathBuf::from(format!("backtest/{dataset}__ema_crossover.json.gz"))
    };
    fixtures
        .read_typed(&relative)
        .unwrap_or_else(|error| panic!("{}: {error}", relative.display()))
}

/// The frozen generation instant.
fn frozen_instant() -> Timestamp {
    Timestamp::from_millisecond(FROZEN_NOW).expect("valid frozen instant")
}

/// Reads one research fixture.
fn read_fixture<T: for<'de> Deserialize<'de>>(dataset: &str, study: &str) -> GoldenFixture<T> {
    let relative = PathBuf::from(format!("research/{dataset}__{study}.json"));
    GoldenFixtures::new()
        .read_typed(&relative)
        .unwrap_or_else(|error| panic!("{}: {error}", relative.display()))
}

/// Asserts the fixture envelope every research file shares.
fn assert_envelope<T>(fixture: &GoldenFixture<T>, dataset: &str, function: &str, label: &str) {
    assert_eq!(fixture.schema, 1, "{label}: schema");
    assert_eq!(
        fixture.source_tag, "web-reference-v0",
        "{label}: source tag"
    );
    assert_eq!(fixture.function, function, "{label}: function");
    assert_eq!(fixture.input.dataset, dataset, "{label}: dataset");
}

/// Builds the study request of a grid or walk-forward fixture.
fn study_request(params: &GoldenParams, reference: &BacktestResult) -> StudyRequest {
    StudyRequest {
        symbol: reference.symbol.clone(),
        timeframe: reference.timeframe,
        strategy_id: params.strategy_id,
        initial_capital: params.initial_capital,
        fee_bps: params.fee_bps,
        slippage_bps: params.slippage_bps,
    }
}

/// Builds one simulator request with the selected risk/stop parameters.
fn trial_request(request: &StudyRequest, params: ap_backtest::GridParameters) -> BacktestRequest {
    BacktestRequest {
        symbol: request.symbol.clone(),
        timeframe: request.timeframe,
        strategy_id: request.strategy_id,
        initial_capital: request.initial_capital,
        fee_bps: request.fee_bps,
        slippage_bps: request.slippage_bps,
        risk_per_trade_pct: params.risk_per_trade_pct,
        stop_loss_atr_mult: params.stop_loss_atr_mult,
    }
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

/// Replays one grid fixture and compares the complete report.
fn run_grid_fixture(dataset: &str) {
    let label = format!("research/{dataset}__grid.json");
    let fixture: GoldenFixture<OptimizationResult> = read_fixture(dataset, "grid");
    assert_envelope(&fixture, dataset, "runParameterGridOptimization", &label);
    assert_eq!(
        fixture.output.generated_at.as_millisecond(),
        FROZEN_NOW,
        "{label}: frozen clock"
    );
    let params = fixture.input.params.expect("grid fixture carries params");
    let reference = backtest_fixture(dataset).output;
    let request = study_request(&params, &reference);
    let candles = candles_for(dataset);

    let actual = run_parameter_grid(&request, &candles, reference.provider, frozen_instant())
        .unwrap_or_else(|error| panic!("{label}: {error}"));
    assert_eq!(actual.trials.len(), 16, "{label}: full 4x4 grid");
    assert_eq!(
        actual.best_trial.as_ref(),
        actual.trials.first(),
        "{label}: best trial is the head of the ranking"
    );
    assert!(
        actual
            .trials
            .windows(2)
            .all(|pair| pair[0].robust_score >= pair[1].robust_score),
        "{label}: trials are ranked by descending robust score"
    );

    let actual = serde_json::to_value(&actual).expect("result serializes");
    let expected = serde_json::to_value(&fixture.output).expect("golden serializes");
    assert_json_parity(&actual, &expected, &label);
}

/// Replays one walk-forward fixture and compares the complete report.
fn run_walk_forward_fixture(dataset: &str) {
    let label = format!("research/{dataset}__walk_forward.json");
    let fixture: GoldenFixture<WalkForwardResult> = read_fixture(dataset, "walk_forward");
    assert_envelope(&fixture, dataset, "runWalkForwardValidation", &label);
    assert_eq!(
        fixture.output.generated_at.as_millisecond(),
        FROZEN_NOW,
        "{label}: frozen clock"
    );
    let params = fixture
        .input
        .params
        .expect("walk-forward fixture carries params");
    let reference = backtest_fixture(dataset).output;
    let request = study_request(&params, &reference);
    let candles = candles_for(dataset);

    let actual =
        run_walk_forward_validation(&request, &candles, reference.provider, frozen_instant())
            .unwrap_or_else(|error| panic!("{label}: {error}"));
    assert_eq!(actual.windows.len(), 3, "{label}: three windows");

    let actual = serde_json::to_value(&actual).expect("result serializes");
    let expected = serde_json::to_value(&fixture.output).expect("golden serializes");
    assert_json_parity(&actual, &expected, &label);
}

/// Replays one Monte Carlo fixture from a freshly simulated source backtest.
fn run_monte_carlo_fixture(dataset: &str) {
    let label = format!("research/{dataset}__monte_carlo.json");
    let fixture: GoldenFixture<MonteCarloResult> = read_fixture(dataset, "monte_carlo");
    assert_envelope(&fixture, dataset, "runBlockBootstrapMonteCarlo", &label);
    let base_name = fixture
        .input
        .base_backtest
        .expect("monte carlo fixture names its base backtest");
    let (base_dataset, _) = base_name
        .split_once("__")
        .unwrap_or_else(|| panic!("{label}: malformed base backtest `{base_name}`"));
    assert_eq!(base_dataset, dataset, "{label}: base dataset");

    let backtest = backtest_fixture(base_dataset);
    let candles = candles_for(base_dataset);
    let base = run_historical_backtest(
        &backtest.input.request,
        &candles,
        backtest.output.provider,
        frozen_instant(),
    )
    .unwrap_or_else(|error| panic!("{label}: source backtest: {error}"));
    let iterations = fixture
        .input
        .iterations
        .unwrap_or(DEFAULT_MONTE_CARLO_ITERATIONS);
    let block_size = fixture
        .input
        .block_size
        .unwrap_or(DEFAULT_MONTE_CARLO_BLOCK_SIZE);

    let actual = run_block_bootstrap_monte_carlo(&base, iterations, block_size)
        .unwrap_or_else(|error| panic!("{label}: {error}"));
    let actual = serde_json::to_value(&actual).expect("result serializes");
    let expected = serde_json::to_value(&fixture.output).expect("golden serializes");
    assert_json_parity(&actual, &expected, &label);
}

/// Every research fixture in the frozen tree is present exactly once.
#[test]
fn all_ten_research_fixtures_are_present() {
    let directory = GoldenFixtures::new().root().join("research");
    let mut names: Vec<String> = std::fs::read_dir(&directory)
        .expect("research directory")
        .filter_map(|entry| {
            let entry = entry.ok()?;
            entry.file_type().ok()?.is_file().then(|| {
                entry
                    .file_name()
                    .to_str()
                    .expect("utf-8 fixture name")
                    .to_owned()
            })
        })
        .collect();
    names.sort();

    let mut expected: Vec<String> = ["btc_1h", "spy_1h"]
        .iter()
        .flat_map(|dataset| {
            [
                "cpcv",
                "reality_check",
                "grid",
                "monte_carlo",
                "walk_forward",
            ]
            .iter()
            .map(move |study| format!("{dataset}__{study}.json"))
        })
        .collect();
    expected.sort();
    assert_eq!(names, expected, "research fixture tree");
}

#[test]
fn golden_btc_1h__grid() {
    run_grid_fixture("btc_1h");
}

#[test]
fn golden_spy_1h__grid() {
    run_grid_fixture("spy_1h");
}

#[test]
fn golden_btc_1h__walk_forward() {
    run_walk_forward_fixture("btc_1h");
}

#[test]
fn golden_spy_1h__walk_forward() {
    run_walk_forward_fixture("spy_1h");
}

#[test]
fn golden_btc_1h__monte_carlo() {
    run_monte_carlo_fixture("btc_1h");
}

#[test]
fn golden_spy_1h__monte_carlo() {
    run_monte_carlo_fixture("spy_1h");
}

/// Repeat runs are byte-identical for every study.
#[test]
fn repeated_studies_are_identical() {
    let reference = backtest_fixture("btc_1h").output;
    let request = StudyRequest {
        symbol: reference.symbol.clone(),
        timeframe: reference.timeframe,
        strategy_id: StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: 4.0,
        slippage_bps: 3.0,
    };
    let candles = candles_for("btc_1h");

    let first_grid =
        run_parameter_grid(&request, &candles, reference.provider, frozen_instant()).unwrap();
    let second_grid =
        run_parameter_grid(&request, &candles, reference.provider, frozen_instant()).unwrap();
    assert_eq!(
        serde_json::to_value(&first_grid).unwrap(),
        serde_json::to_value(&second_grid).unwrap(),
        "grid search must be deterministic"
    );

    let first_walk =
        run_walk_forward_validation(&request, &candles, reference.provider, frozen_instant())
            .unwrap();
    let second_walk =
        run_walk_forward_validation(&request, &candles, reference.provider, frozen_instant())
            .unwrap();
    assert_eq!(
        serde_json::to_value(&first_walk).unwrap(),
        serde_json::to_value(&second_walk).unwrap(),
        "walk-forward must be deterministic"
    );

    let base = run_historical_backtest(
        &backtest_fixture("btc_1h").input.request,
        &candles,
        reference.provider,
        frozen_instant(),
    )
    .unwrap();
    let first_monte_carlo =
        run_block_bootstrap_monte_carlo(&base, 400, 5).expect("monte carlo runs");
    let second_monte_carlo =
        run_block_bootstrap_monte_carlo(&base, 400, 5).expect("monte carlo runs");
    assert_eq!(
        serde_json::to_value(&first_monte_carlo).unwrap(),
        serde_json::to_value(&second_monte_carlo).unwrap(),
        "monte carlo must be deterministic"
    );
}

/// The bootstrap is seeded from the return count, so a different equity curve
/// length produces a different path set, exactly like the reference.
#[test]
fn monte_carlo_stream_depends_on_the_seed_derived_from_the_return_count() {
    let backtest = backtest_fixture("btc_1h");
    let candles = candles_for("btc_1h");
    let base = run_historical_backtest(
        &backtest.input.request,
        &candles,
        backtest.output.provider,
        frozen_instant(),
    )
    .unwrap();

    let full = run_block_bootstrap_monte_carlo(&base, 400, 5).unwrap();
    let mut truncated = base.clone();
    truncated.equity_curve.truncate(base.equity_curve.len() - 1);
    let shorter = run_block_bootstrap_monte_carlo(&truncated, 400, 5).unwrap();

    assert_eq!(shorter.iterations, full.iterations);
    assert_ne!(
        shorter.median_equity, full.median_equity,
        "a different return count derives a different seed and path set"
    );
}

/// Inside a window, the out-of-sample slice begins at the first bar the
/// in-sample selection never saw.
#[test]
fn walk_forward_splits_have_no_in_sample_leakage() {
    for candle_count in [110_usize, 137, 480, 2_000, 3_000, 10_000] {
        let splits: Vec<WalkForwardSplit> = walk_forward_splits(candle_count).unwrap();
        assert_eq!(splits.len(), 3, "n={candle_count}");
        assert_eq!(
            splits
                .iter()
                .map(|split| split.window_index)
                .collect::<Vec<_>>(),
            vec![1, 2, 3],
            "n={candle_count}: one-based window numbers"
        );
        for split in &splits {
            assert_eq!(
                split.train_end, split.test_start,
                "n={candle_count}: test must start where train ends"
            );
            assert!(
                split.train_end - split.train_start >= 36,
                "n={candle_count}: at least 36 in-sample bars"
            );
            assert!(
                split.test_end - split.test_start >= 35,
                "n={candle_count}: at least 35 out-of-sample bars"
            );
            assert!(
                split.test_end <= candle_count,
                "n={candle_count}: test stays inside the sample"
            );
        }
        let starts: Vec<usize> = splits.iter().map(|split| split.train_start).collect();
        assert!(
            starts.windows(2).all(|pair| pair[0] < pair[1]),
            "n={candle_count}: windows are chronological"
        );
    }
}

/// The fixture windows really were evaluated on their own slices: replaying a
/// window's in-sample run and its frozen out-of-sample run reproduces the
/// reported returns without touching a neighbouring bar.
#[test]
fn walk_forward_window_metrics_are_reproducible_from_their_slices() {
    let fixture: GoldenFixture<WalkForwardResult> = read_fixture("btc_1h", "walk_forward");
    let params = fixture.input.params.expect("params");
    let backtest = backtest_fixture("btc_1h");
    let request = study_request(&params, &backtest.output);
    let candles = candles_for("btc_1h");
    let splits = walk_forward_splits(candles.len()).unwrap();

    for (split, window) in splits.iter().zip(&fixture.output.windows) {
        let train = &candles[split.train_start..split.train_end];
        let test = &candles[split.test_start..split.test_end];

        let in_sample = run_historical_backtest(
            &trial_request(&request, window.selected_params),
            train,
            backtest.output.provider,
            frozen_instant(),
        )
        .unwrap();
        assert!(
            (in_sample.metrics.total_return_pct - window.in_sample_return_pct).abs() <= 1e-9,
            "window {}: in-sample return must come from the train slice",
            window.window_index
        );

        let out_of_sample = run_historical_backtest(
            &trial_request(&request, window.selected_params),
            test,
            backtest.output.provider,
            frozen_instant(),
        )
        .unwrap();
        assert!(
            (out_of_sample.metrics.total_return_pct - window.out_of_sample_return_pct).abs()
                <= 1e-9,
            "window {}: out-of-sample return must come from the test slice",
            window.window_index
        );
    }
}

/// A sample below 110 bars is a typed error, not a panic or a silent zero.
#[test]
fn walk_forward_rejects_samples_below_the_minimum() {
    let params = GoldenParams {
        strategy_id: StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: 4.0,
        slippage_bps: 3.0,
    };
    let backtest = backtest_fixture("btc_1h");
    let request = study_request(&params, &backtest.output);
    let candles = candles_for("btc_1h");

    let error = run_walk_forward_validation(
        &request,
        &candles[..109],
        backtest.output.provider,
        frozen_instant(),
    )
    .expect_err("109 candles are rejected");
    assert_eq!(
        error,
        AnalysisError::InsufficientWalkForwardCandles {
            received: 109,
            minimum: 110,
        }
    );
    assert_eq!(
        error.to_string(),
        "Walk-forward validation requires at least 110 candles (got 109)."
    );
}

/// A grid sample shorter than the simulator minimum is a typed simulator error.
#[test]
fn grid_rejects_samples_below_the_simulator_minimum() {
    let params = GoldenParams {
        strategy_id: StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: 4.0,
        slippage_bps: 3.0,
    };
    let backtest = backtest_fixture("btc_1h");
    let request = study_request(&params, &backtest.output);
    let candles = candles_for("btc_1h");

    let error = run_parameter_grid(
        &request,
        &candles[..34],
        backtest.output.provider,
        frozen_instant(),
    )
    .expect_err("34 candles are rejected");
    match error {
        AnalysisError::Backtest(BacktestError::InsufficientCandles {
            received, minimum, ..
        }) => {
            assert_eq!(received, 34);
            assert_eq!(minimum, 35);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

/// Zero paths or a zero-length block are typed errors.
#[test]
fn monte_carlo_rejects_zero_iterations_and_zero_block() {
    let backtest = backtest_fixture("btc_1h");
    let candles = candles_for("btc_1h");
    let base = run_historical_backtest(
        &backtest.input.request,
        &candles,
        backtest.output.provider,
        frozen_instant(),
    )
    .unwrap();

    assert_eq!(
        run_block_bootstrap_monte_carlo(&base, 0, 5),
        Err(AnalysisError::InvalidIterations { iterations: 0 })
    );
    assert_eq!(
        run_block_bootstrap_monte_carlo(&base, 400, 0),
        Err(AnalysisError::InvalidBlockSize { block_size: 0 })
    );
}

/// A curve with fewer than ten bar returns yields the reference's flat report.
#[test]
fn monte_carlo_returns_the_flat_report_for_short_curves() {
    let backtest = backtest_fixture("btc_1h");
    let candles = candles_for("btc_1h");
    let mut base = run_historical_backtest(
        &backtest.input.request,
        &candles,
        backtest.output.provider,
        frozen_instant(),
    )
    .unwrap();
    base.equity_curve.truncate(5);

    let result = run_block_bootstrap_monte_carlo(&base, 400, 5).unwrap();
    assert_eq!(result.iterations, 400);
    assert_eq!(result.block_size, 5);
    assert_eq!(result.initial_capital, base.initial_capital);
    assert_eq!(result.p05_equity, base.initial_capital);
    assert_eq!(result.median_equity, base.initial_capital);
    assert_eq!(result.p95_equity, base.initial_capital);
    assert_eq!(result.p95_max_drawdown_pct, 0.0);
    assert_eq!(result.prob_loss_pct, 0.0);
    assert_eq!(
        result.methodology,
        "Insufficient bars for block-bootstrap resampling."
    );
}

/// The walk-forward verdict is one of the three documented labels.
#[test]
fn walk_forward_verdicts_are_the_documented_labels() {
    let fixture: GoldenFixture<WalkForwardResult> = read_fixture("spy_1h", "walk_forward");
    assert_eq!(fixture.output.verdict, WalkForwardVerdict::Robust);

    let btc: GoldenFixture<WalkForwardResult> = read_fixture("btc_1h", "walk_forward");
    assert_eq!(btc.output.verdict, WalkForwardVerdict::OverfitWarning);
}
