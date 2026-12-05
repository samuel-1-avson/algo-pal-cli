#![cfg(feature = "parity")]
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::unwrap_used
)]

//! Phase 1 parity coverage for the frozen fixture contract (P1-T09).
//!
//! Every golden JSON fixture must parse, the 200 risk cases and the five frozen
//! candle datasets must deserialize into `ap_core` types, and the golden tree
//! must keep its 505-file shape. Typed models for indicators, strategies,
//! backtests, DSL, research, render, snapshot, and CLI land in Phase 3; in this
//! phase those families are parsed as JSON only.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ap_core::enums::OperationalMode;
use ap_core::types::{MarketQuote, PortfolioState, RiskEvaluation, RiskPolicy};
use ap_testkit::{
    CandleDataset, DatasetFixtures, FixtureError, GOLDEN_FILE_COUNT, GOLDEN_JSON_FILE_COUNT,
    GOLDEN_SCHEMA, GOLDEN_SOURCE_COMMIT, GOLDEN_SOURCE_TAG, GoldenFixtures, deserialize_value,
};
use serde_json::Value;

/// Counts fixture files by their first path component below the root.
fn family_counts(files: &[PathBuf], root: &Path) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for path in files {
        let relative = path
            .strip_prefix(root)
            .expect("fixture path is under the golden root");
        let family = relative
            .components()
            .next()
            .and_then(|component| component.as_os_str().to_str())
            .expect("fixture has a family directory")
            .to_owned();
        *counts.entry(family).or_insert(0_usize) += 1;
    }
    counts
}

#[test]
fn golden_tree_matches_the_frozen_505_file_contract() {
    let fixtures = GoldenFixtures::new();
    let files = fixtures
        .all_files()
        .expect("golden fixture tree is readable");
    assert_eq!(files.len(), GOLDEN_FILE_COUNT, "golden payload file count");

    let json_files = fixtures
        .json_files()
        .expect("golden JSON fixtures are readable");
    assert_eq!(
        json_files.len(),
        GOLDEN_JSON_FILE_COUNT,
        "golden JSON fixture count"
    );

    let counts = family_counts(&files, fixtures.root());
    assert_eq!(counts.get("indicators").copied(), Some(295));
    assert_eq!(counts.get("strategies").copied(), Some(70));
    assert_eq!(counts.get("backtest").copied(), Some(70));
    assert_eq!(
        counts.get("dsl").copied(),
        Some(40),
        "20 JSON DSL cases plus 20 YAML inputs"
    );
    assert_eq!(counts.get("render").copied(), Some(17));
    assert_eq!(counts.get("research").copied(), Some(6));
    assert_eq!(counts.get("snapshot").copied(), Some(5));
    assert_eq!(counts.get("cli").copied(), Some(1));
    assert_eq!(counts.get("risk").copied(), Some(1));

    let yaml_files = files
        .iter()
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("yaml"))
        .count();
    assert_eq!(yaml_files, 20, "YAML DSL input count");
}

#[test]
fn every_golden_json_file_parses_with_frozen_provenance() {
    let fixtures = GoldenFixtures::new();
    let parsed = fixtures
        .parse_all()
        .expect("every golden JSON fixture parses");
    assert_eq!(parsed.len(), GOLDEN_JSON_FILE_COUNT);

    for fixture in &parsed {
        let path = fixture.relative.display();
        let object = fixture
            .value
            .as_object()
            .unwrap_or_else(|| panic!("{path} is not a JSON object"));
        assert_eq!(
            object.get("schema").and_then(Value::as_u64),
            Some(GOLDEN_SCHEMA),
            "{path}: schema"
        );
        assert_eq!(
            object.get("source_tag").and_then(Value::as_str),
            Some(GOLDEN_SOURCE_TAG),
            "{path}: source_tag"
        );
        assert_eq!(
            object.get("source_commit").and_then(Value::as_str),
            Some(GOLDEN_SOURCE_COMMIT),
            "{path}: source_commit"
        );
        assert!(
            object.get("function").is_some_and(Value::is_string),
            "{path}: function"
        );
        assert!(object.contains_key("input"), "{path}: input");
        assert!(object.contains_key("output"), "{path}: output");
    }
}

/// One risk case after all four payloads deserialized into `ap_core` types.
#[derive(Debug)]
struct TypedRiskCase {
    case_id: String,
    portfolio: PortfolioState,
    policy: RiskPolicy,
    quote: MarketQuote,
    evaluation: RiskEvaluation,
}

#[test]
fn risk_cases_deserialize_into_ap_core_types() {
    let fixtures = GoldenFixtures::new();
    let document = fixtures
        .read_json(Path::new("risk/cases.json.gz"))
        .expect("risk fixture loads");
    assert_eq!(
        document["input"]["caseCount"].as_u64(),
        Some(200),
        "declared risk case count"
    );
    let cases = document["output"]
        .as_array()
        .expect("risk fixture output is an array");
    assert_eq!(cases.len(), 200, "risk case count");

    let mut typed = Vec::with_capacity(cases.len());
    for (index, case) in cases.iter().enumerate() {
        let base = format!("risk/cases.json.gz#/output/{index}");
        let input = case
            .get("input")
            .unwrap_or_else(|| panic!("{base}: missing input"));
        let case_id = case
            .get("caseId")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("{base}: missing caseId"))
            .to_owned();

        typed.push(TypedRiskCase {
            case_id,
            portfolio: deserialize_value(&input["portfolio"], format!("{base}/input/portfolio"))
                .expect("portfolio state deserializes"),
            policy: deserialize_value(&input["policy"], format!("{base}/input/policy"))
                .expect("risk policy deserializes"),
            quote: deserialize_value(&input["quote"], format!("{base}/input/quote"))
                .expect("market quote deserializes"),
            evaluation: deserialize_value(&case["output"], format!("{base}/output"))
                .expect("risk evaluation deserializes"),
        });
    }

    assert_eq!(typed.len(), 200, "every risk case produced typed values");
    let ids: BTreeSet<&str> = typed.iter().map(|case| case.case_id.as_str()).collect();
    assert_eq!(ids.len(), typed.len(), "risk case ids are unique");
    assert!(
        typed.iter().all(|case| case.policy.live_trading_locked),
        "every frozen risk policy must keep live trading locked"
    );
    assert!(
        typed
            .iter()
            .all(|case| case.portfolio.mode == OperationalMode::Paper),
        "every frozen portfolio must be in paper mode"
    );
    assert!(
        typed
            .iter()
            .all(|case| !case.quote.symbol.is_empty() && !case.quote.exchange.is_empty()),
        "every frozen quote must identify its symbol and venue"
    );
    assert!(
        typed.iter().all(|case| !case.evaluation.checks.is_empty()),
        "every evaluation must run at least one check"
    );
    assert!(
        typed.iter().any(|case| case.evaluation.approved),
        "the fixture set must include approved cases"
    );
    assert!(
        typed.iter().any(|case| !case.evaluation.approved),
        "the fixture set must include blocked cases"
    );
}

#[test]
fn frozen_datasets_deserialize_into_ap_core_candles() {
    let datasets = DatasetFixtures::new();
    let manifest = datasets.manifest().expect("dataset manifest loads");
    assert_eq!(manifest.schema, 1);
    assert_eq!(manifest.datasets.len(), 5);

    let expected = [
        ("btc_1h", 3_000_usize),
        ("eth_15m", 3_000),
        ("spy_1h", 2_000),
        ("eurusd_1h", 3_000),
        ("paxg_1d", 720),
    ];
    assert_eq!(ap_testkit::DATASET_IDS.len(), expected.len());

    for (id, count) in expected {
        let dataset: CandleDataset = datasets.load(id).expect("frozen dataset loads");
        assert_eq!(dataset.id, id, "{id}: dataset id");
        assert_eq!(dataset.count, count, "{id}: declared count");
        assert_eq!(dataset.candles.len(), count, "{id}: candle count");

        let entry = manifest
            .datasets
            .iter()
            .find(|entry| entry.id == id)
            .unwrap_or_else(|| panic!("{id}: manifest entry"));
        assert_eq!(entry.count, count, "{id}: manifest count");

        assert!(
            dataset
                .candles
                .windows(2)
                .all(|pair| pair[0].time < pair[1].time),
            "{id}: candles must be strictly ordered by open time"
        );
        assert!(
            dataset
                .candles
                .iter()
                .all(|candle| candle.high >= candle.low),
            "{id}: candle high must not be below low"
        );
    }
}

#[test]
fn gzip_fixtures_are_transparently_decompressed() {
    let fixtures = GoldenFixtures::new();
    let compressed = fixtures
        .read_bytes(Path::new("risk/cases.json.gz"))
        .expect("gzip fixture reads");
    let plain = fixtures
        .read_bytes(Path::new("cli/commands.json"))
        .expect("plain fixture reads");

    assert!(
        compressed.starts_with(b"{"),
        "gzip fixture must be returned decompressed"
    );
    assert!(
        plain.starts_with(b"{"),
        "plain fixture must be returned unchanged"
    );
}

#[test]
fn fixture_errors_are_typed_and_name_the_path() {
    let absent = GoldenFixtures::with_root(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("missing-fixture-root"),
    );
    assert!(matches!(
        absent.all_files(),
        Err(FixtureError::MissingRoot { .. })
    ));

    let fixtures = GoldenFixtures::new();
    assert!(matches!(
        fixtures.read_bytes(Path::new("../datasets/btc_1h.json")),
        Err(FixtureError::PathEscape { .. })
    ));

    let datasets = DatasetFixtures::new();
    assert!(matches!(
        datasets.load("not_a_dataset"),
        Err(FixtureError::UnknownDataset { .. })
    ));
}
