//! DSL v2 compatibility with the frozen DSL v1 contract.
//!
//! Two independent checks:
//!
//! 1. Every one of the 39 v1 predicates is evaluated through a converted v2
//!    strategy and compared bar-for-bar with the v1 evaluator on all five
//!    frozen datasets.
//! 2. The 13 valid v1 golden YAML specs are replayed through v2 and compared
//!    with their recorded `evaluateYamlStrategyAtBar` signal streams.
//!
//! Both are exact string comparisons. No network and no new golden fixtures.

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::unwrap_used
)]

use std::path::{Path, PathBuf};

use ap_core::types::Candle;
use ap_strategy::dsl::predicate::SUPPORTED_YAML_PREDICATES;
use ap_strategy::dsl::v2::DslV2Context;
use ap_strategy::{
    DslV2Strategy, IndicatorSnapshot, ParsedYamlStrategy, evaluate_yaml_strategy_at_bar,
    parse_and_validate_yaml_strategy,
};
use ap_testkit::{DATASET_IDS, DatasetFixtures, GoldenFixtures};
use serde::Deserialize;

/// A `rsi_14 > 999` exit can never fire because RSI is at most 100, so each
/// predicate test isolates the entry condition.
const NEVER_EXIT: &str = "rsi_14 > 999";

/// Builds a validated v1 strategy shape with fixed risk metadata.
fn v1_strategy(entry: Vec<String>, exit: Vec<String>) -> ParsedYamlStrategy {
    ParsedYamlStrategy {
        name: "compat".to_owned(),
        description: "v1 compatibility".to_owned(),
        entry_conditions: entry,
        exit_conditions: exit,
        risk_per_trade_pct: 1.0,
        stop_loss_atr_mult: 2.0,
        take_profit_rr: Some(2.0),
        trailing_stop_atr_mult: None,
        cooldown_bars: 0,
        warnings: Vec::new(),
    }
}

#[test]
fn every_v1_predicate_matches_the_v1_evaluator_on_all_five_datasets() {
    let fixtures = DatasetFixtures::new();
    let mut comparisons = 0_usize;
    let mut expected_comparisons = 0_usize;
    for dataset in DATASET_IDS {
        let loaded = fixtures
            .load(dataset)
            .unwrap_or_else(|error| panic!("{dataset}: {error}"));
        let candles: &[Candle] = &loaded.candles;
        assert_eq!(candles.len(), loaded.count, "{dataset}: count");
        let snapshot = IndicatorSnapshot::from_candles(candles);
        expected_comparisons += SUPPORTED_YAML_PREDICATES.len() * candles.len();

        for predicate in SUPPORTED_YAML_PREDICATES {
            let v1 = v1_strategy(vec![(*predicate).to_owned()], vec![NEVER_EXIT.to_owned()]);
            let v2 = DslV2Strategy::from_v1(&v1)
                .unwrap_or_else(|errors| panic!("{dataset}/{predicate}: {errors:?}"));
            let context = DslV2Context::new(&v2, candles, &snapshot, &[])
                .unwrap_or_else(|errors| panic!("{dataset}/{predicate}: {errors:?}"));
            for index in 0..candles.len() {
                let expected = evaluate_yaml_strategy_at_bar(&v1, candles, &snapshot, index);
                let actual = context.signal(index);
                assert_eq!(
                    actual.as_str(),
                    expected.as_str(),
                    "{dataset}/{predicate}: first mismatch at bar {index}"
                );
                comparisons += 1;
            }
        }
    }
    assert_eq!(
        comparisons, expected_comparisons,
        "every predicate bar was compared"
    );
}

/// One golden DSL case, reduced to the fields this test reads.
#[derive(Debug, Deserialize)]
struct GoldenCase {
    /// Input block.
    input: GoldenInput,
    /// Output block.
    output: GoldenOutput,
}

/// The fixture's `input` block.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenInput {
    /// YAML source path relative to the golden root.
    yaml_file: String,
}

/// The fixture's `output` block.
#[derive(Debug, Deserialize)]
struct GoldenOutput {
    /// One signal string per bar from index 25 onward.
    #[serde(default)]
    signals: Vec<String>,
}

/// Resolves a case path, preferring plain JSON over gzip.
fn case_path(fixtures: &GoldenFixtures, case: &str) -> PathBuf {
    let plain = PathBuf::from(format!("dsl/{case}.json"));
    if fixtures.root().join(&plain).is_file() {
        return plain;
    }
    PathBuf::from(format!("dsl/{case}.json.gz"))
}

/// Replays one valid v1 fixture through the v2 evaluator.
fn replay_case(case: &str) {
    let fixtures = GoldenFixtures::new();
    let path = case_path(&fixtures, case);
    let label = path.display().to_string();
    let fixture: GoldenCase = fixtures
        .read_typed(&path)
        .unwrap_or_else(|error| panic!("{label}: {error}"));
    let source_bytes = fixtures
        .read_bytes(Path::new(&fixture.input.yaml_file))
        .unwrap_or_else(|error| panic!("{label}: {error}"));
    let source = String::from_utf8(source_bytes)
        .unwrap_or_else(|error| panic!("{label}: YAML is not UTF-8: {error}"));

    let parsed = parse_and_validate_yaml_strategy(&source);
    let v1 = parsed
        .strategy
        .unwrap_or_else(|| panic!("{label}: invalid v1 spec: {:?}", parsed.errors));
    let v2 = DslV2Strategy::from_v1(&v1).unwrap_or_else(|errors| panic!("{label}: {errors:?}"));

    let candles = DatasetFixtures::new()
        .load("btc_1h")
        .expect("btc_1h loads")
        .candles;
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let context = DslV2Context::new(&v2, &candles, &snapshot, &[])
        .unwrap_or_else(|errors| panic!("{label}: {errors:?}"));

    let start = ap_strategy::dsl::EVALUATION_WARMUP_BARS;
    assert_eq!(
        fixture.output.signals.len(),
        candles.len() - start,
        "{label}: signal count"
    );
    for (offset, expected) in fixture.output.signals.iter().enumerate() {
        let index = start + offset;
        assert_eq!(
            context.signal(index).as_str(),
            expected.as_str(),
            "{label}: first mismatch at bar {index}"
        );
    }
}

macro_rules! replay_cases {
    ($($test:ident => $case:literal),+ $(,)?) => {
        $(
            #[test]
            fn $test() {
                replay_case($case);
            }
        )+
    };
}

replay_cases! {
    v2_replays_case_01_supertrend_rsi => "case_01_supertrend_rsi",
    v2_replays_case_02_ema_trend => "case_02_ema_trend",
    v2_replays_case_03_ema_pullback => "case_03_ema_pullback",
    v2_replays_case_04_macd_flow => "case_04_macd_flow",
    v2_replays_case_05_bb_reversion => "case_05_bb_reversion",
    v2_replays_case_06_keltner_breakout => "case_06_keltner_breakout",
    v2_replays_case_07_ichimoku_trend => "case_07_ichimoku_trend",
    v2_replays_case_08_stoch_reversion => "case_08_stoch_reversion",
    v2_replays_case_09_cci_momentum => "case_09_cci_momentum",
    v2_replays_case_10_mfi_flow => "case_10_mfi_flow",
    v2_replays_case_11_roc_trend => "case_11_roc_trend",
    v2_replays_case_12_upper_breakout => "case_12_upper_breakout",
    v2_replays_case_13_leverage_clamp => "case_13_leverage_clamp",
}
