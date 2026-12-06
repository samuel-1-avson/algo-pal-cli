//! Golden-fixture parity for DSL v1: all 20 frozen YAML specs.
//!
//! Each `fixtures/golden/dsl/case_*.json[.gz]` fixture replays
//! `parseAndValidateYamlStrategy` on its `dsl/inputs/*.yaml` source and, for
//! the 13 valid specs, `evaluateYamlStrategyAtBar` on every bar of `btc_1h`
//! from index 25 to the end of the series.
//!
//! The comparison is exact:
//!
//! - `output.parse.valid`, `output.parse.strategy`, and `output.parse.errors`
//!   must match, with one documented exception below;
//! - every signal string must match.
//!
//! `output.backtest` is **not** compared here: `backtestYamlStrategy` is not
//! part of this task. See the TODO in `run_case`.

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::unwrap_used
)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use ap_core::types::Candle;
use ap_strategy::dsl::{EVALUATION_WARMUP_BARS, SYNTAX_ERROR_PREFIX};
use ap_strategy::{
    IndicatorSnapshot, StrategySignal, YamlStrategyParse, evaluate_yaml_strategy_at_bar,
    parse_and_validate_yaml_strategy,
};
use ap_testkit::{DatasetFixtures, GoldenFixtures};
use serde::Deserialize;

/// One golden DSL case.
#[derive(Debug, Deserialize)]
struct GoldenDslCase {
    /// Golden schema version.
    schema: u64,
    /// Reference tag the fixture was exported from.
    source_tag: String,
    /// Exported function chain.
    function: String,
    /// Export inputs.
    input: GoldenDslInput,
    /// Expected parse and signal output.
    output: GoldenDslOutput,
}

/// The `input` object of a DSL fixture.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenDslInput {
    /// YAML source, relative to the golden root.
    yaml_file: String,
    /// Frozen dataset the signals were recorded on; absent for invalid specs.
    #[serde(default)]
    dataset: Option<String>,
}

/// The `output` object of a DSL fixture.
#[derive(Debug, Deserialize)]
struct GoldenDslOutput {
    /// `parseAndValidateYamlStrategy` result.
    parse: YamlStrategyParse,
    /// One signal per bar from index 25 onward; absent for invalid specs.
    #[serde(default)]
    signals: Vec<String>,
}

/// Per-dataset load cache: the candle series and snapshot are built once.
#[derive(Debug, Default)]
struct DatasetCache {
    /// Loaded candle series.
    candles: Option<Arc<Vec<Candle>>>,
    /// Snapshot built from `candles`.
    snapshot: Option<Arc<IndicatorSnapshot>>,
}

/// Process-wide cache shared by the 13 signal tests.
fn cache() -> &'static Mutex<DatasetCache> {
    static CACHE: OnceLock<Mutex<DatasetCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(DatasetCache::default()))
}

/// Loads `btc_1h` once and shares it.
fn candles_for(dataset: &str) -> Arc<Vec<Candle>> {
    let mut guard = cache().lock().expect("dataset cache poisoned");
    if let Some(candles) = &guard.candles {
        return Arc::clone(candles);
    }
    let loaded = DatasetFixtures::new()
        .load(dataset)
        .expect("frozen dataset loads");
    assert_eq!(
        loaded.candles.len(),
        loaded.count,
        "{dataset}: candle count"
    );
    let candles = Arc::new(loaded.candles);
    guard.candles = Some(Arc::clone(&candles));
    candles
}

/// Builds (once) the indicator snapshot for `btc_1h`.
fn snapshot_for(dataset: &str) -> Arc<IndicatorSnapshot> {
    if let Some(snapshot) = &cache().lock().expect("dataset cache poisoned").snapshot {
        return Arc::clone(snapshot);
    }
    let candles = candles_for(dataset);
    let snapshot = Arc::new(IndicatorSnapshot::from_candles(&candles));
    let mut guard = cache().lock().expect("dataset cache poisoned");
    Arc::clone(guard.snapshot.get_or_insert(snapshot))
}

/// Resolves the golden case path, preferring plain JSON over gzip.
fn fixture_path(fixtures: &GoldenFixtures, case: &str) -> PathBuf {
    let plain = PathBuf::from(format!("dsl/{case}.json"));
    if fixtures.root().join(&plain).is_file() {
        return plain;
    }
    PathBuf::from(format!("dsl/{case}.json.gz"))
}

/// Compares one parse outcome with the fixture.
///
/// Everything is exact except the text after [`SYNTAX_ERROR_PREFIX`] on a
/// syntax-error case: the reference embeds the message of the `yaml` npm
/// parser, which is a JavaScript-library diagnostic that no Rust parser
/// reproduces. The prefix, the error count, and the strategy payload are still
/// compared exactly.
fn assert_parse_matches(case: &str, actual: &YamlStrategyParse, expected: &YamlStrategyParse) {
    assert_eq!(actual.valid, expected.valid, "{case}: valid");
    assert_eq!(actual.strategy, expected.strategy, "{case}: strategy");
    let syntax_only = !expected.errors.is_empty()
        && expected
            .errors
            .iter()
            .all(|error| error.starts_with(SYNTAX_ERROR_PREFIX));
    if syntax_only {
        assert_eq!(actual.errors.len(), expected.errors.len(), "{case}: errors");
        for error in &actual.errors {
            assert!(
                error.starts_with(SYNTAX_ERROR_PREFIX),
                "{case}: `{error}` lacks the reference prefix"
            );
            assert!(
                error.len() > SYNTAX_ERROR_PREFIX.len(),
                "{case}: empty syntax diagnostic"
            );
        }
    } else {
        assert_eq!(actual.errors, expected.errors, "{case}: errors");
    }
}

/// Replays one golden DSL case end to end.
fn run_case(case: &str) {
    let fixtures = GoldenFixtures::new();
    let relative = fixture_path(&fixtures, case);
    let label = relative.display().to_string();
    let fixture: GoldenDslCase = fixtures
        .read_typed(&relative)
        .unwrap_or_else(|error| panic!("{label}: {error}"));

    assert_eq!(fixture.schema, 1, "{label}: schema");
    assert_eq!(
        fixture.source_tag, "web-reference-v0",
        "{label}: source tag"
    );
    // Valid cases record the whole chain; invalid cases stop after the parser.
    assert!(
        fixture.function
            == "parseAndValidateYamlStrategy + evaluateYamlStrategyAtBar + backtestYamlStrategy"
            || fixture.function == "parseAndValidateYamlStrategy",
        "{label}: unexpected function `{}`",
        fixture.function
    );

    let source_bytes = fixtures
        .read_bytes(Path::new(&fixture.input.yaml_file))
        .unwrap_or_else(|error| panic!("{label}: {error}"));
    let source = String::from_utf8(source_bytes)
        .unwrap_or_else(|error| panic!("{label}: YAML input is not UTF-8: {error}"));

    let actual = parse_and_validate_yaml_strategy(&source);
    assert_parse_matches(case, &actual, &fixture.output.parse);

    let Some(dataset) = fixture.input.dataset.as_deref() else {
        assert!(
            fixture.output.signals.is_empty(),
            "{label}: invalid spec cannot carry signals"
        );
        return;
    };

    let strategy = actual
        .strategy
        .clone()
        .unwrap_or_else(|| panic!("{label}: valid spec produced no strategy"));
    let candles = candles_for(dataset);
    let snapshot = snapshot_for(dataset);
    let start = EVALUATION_WARMUP_BARS;
    assert_eq!(
        fixture.output.signals.len(),
        candles.len() - start,
        "{label}: signal count"
    );

    // TODO(P3-T08): compare `output.backtest` once `backtestYamlStrategy` is ported
    // into `ap-backtest`. The block is deliberately ignored here; this task covers
    // parse/validate/serialize and the per-bar signal evaluation only.
    for (offset, expected) in fixture.output.signals.iter().enumerate() {
        let index = start + offset;
        let actual_signal = evaluate_yaml_strategy_at_bar(&strategy, &candles, &snapshot, index);
        assert_eq!(
            actual_signal.as_str(),
            expected.as_str(),
            "{label}: first mismatch at bar {index}"
        );
    }

    for index in 0..start.min(candles.len()) {
        assert_eq!(
            evaluate_yaml_strategy_at_bar(&strategy, &candles, &snapshot, index),
            StrategySignal::Hold,
            "{label}: bar {index} is inside the warm-up window"
        );
    }
    assert_eq!(
        evaluate_yaml_strategy_at_bar(&strategy, &candles, &snapshot, candles.len()),
        StrategySignal::Hold,
        "{label}: a bar past the end is HOLD"
    );
}

/// Generates one test per golden case so a failure names the fixture.
macro_rules! golden_cases {
    ($($test:ident => $case:literal),+ $(,)?) => {
        $(
            #[test]
            fn $test() {
                run_case($case);
            }
        )+
    };
}

golden_cases! {
    golden_case_01_supertrend_rsi => "case_01_supertrend_rsi",
    golden_case_02_ema_trend => "case_02_ema_trend",
    golden_case_03_ema_pullback => "case_03_ema_pullback",
    golden_case_04_macd_flow => "case_04_macd_flow",
    golden_case_05_bb_reversion => "case_05_bb_reversion",
    golden_case_06_keltner_breakout => "case_06_keltner_breakout",
    golden_case_07_ichimoku_trend => "case_07_ichimoku_trend",
    golden_case_08_stoch_reversion => "case_08_stoch_reversion",
    golden_case_09_cci_momentum => "case_09_cci_momentum",
    golden_case_10_mfi_flow => "case_10_mfi_flow",
    golden_case_11_roc_trend => "case_11_roc_trend",
    golden_case_12_upper_breakout => "case_12_upper_breakout",
    golden_case_13_leverage_clamp => "case_13_leverage_clamp",
    golden_case_14_invalid_empty => "case_14_invalid_empty",
    golden_case_15_invalid_oversize => "case_15_invalid_oversize",
    golden_case_16_invalid_top_level_array => "case_16_invalid_top_level_array",
    golden_case_17_invalid_yaml_syntax => "case_17_invalid_yaml_syntax",
    golden_case_18_invalid_missing_name => "case_18_invalid_missing_name",
    golden_case_19_invalid_missing_conditions => "case_19_invalid_missing_conditions",
    golden_case_20_invalid_unsupported_condition => "case_20_invalid_unsupported_condition",
}

/// The frozen tree holds exactly 20 JSON cases and 20 YAML inputs.
#[test]
fn all_twenty_dsl_fixtures_are_present() {
    let fixtures = GoldenFixtures::new();
    let mut json_cases = 0_usize;
    let mut yaml_inputs = 0_usize;
    for entry in fixtures
        .json_files()
        .expect("golden JSON fixtures are readable")
    {
        if entry.parent().is_some_and(|parent| parent.ends_with("dsl")) {
            json_cases += 1;
        }
    }
    for entry in fixtures.all_files().expect("golden files are readable") {
        if entry
            .components()
            .any(|component| component.as_os_str() == "inputs")
        {
            yaml_inputs += 1;
        }
    }
    assert_eq!(json_cases, 20, "DSL JSON cases");
    assert_eq!(yaml_inputs, 20, "DSL YAML inputs");
}
