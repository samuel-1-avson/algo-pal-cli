//! End-to-end tests of the Phase 3 quant commands.
//!
//! Every test runs the real `algopal` binary against a private temporary
//! history store seeded from the frozen `fixtures/datasets/btc_1h.json`
//! candles. There is no network: the rest of the suite drops every inherited
//! `ALGOPAL_*` variable and points the platform directories at the temp root.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::too_many_lines)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_data::{Bar, HistoryStore};
use ap_tui::{
    Action, AppState, Effect, InProcessClient, cmdline, execute_effect, reduce,
    run_tearsheet_export,
};
use serde_json::Value;

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// Dataset id and symbol of the frozen hourly candles.
const SYMBOL: &str = "BTC/USD";
const TIMEFRAME: &str = "1h";
const DATASET: &str = "btc_1h";

/// A fresh, unique scratch root under the system temp directory.
fn temp_root(name: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("algopal-quant-tests/{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// Run the binary with a hermetic environment rooted at `root`.
fn run(root: &Path, env: &[(&str, String)], args: &[&str]) -> Output {
    let inherited: Vec<OsString> = std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| key.to_string_lossy().starts_with("ALGOPAL_"))
        .collect();

    let mut command = Command::new(BIN);
    for key in inherited {
        command.env_remove(key);
    }
    command
        .env("ALGOPAL_CONFIG_DIR", root.join("config"))
        .env("ALGOPAL_DATA_DIR", root.join("data"))
        .env("ALGOPAL_CACHE_DIR", root.join("cache"))
        .env("ALGOPAL_LOG_DIR", root.join("logs"));
    for (key, value) in env {
        command.env(key, value);
    }
    command.args(args);
    command.output().unwrap()
}

/// Parse stdout as one JSON object.
fn json_stdout(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(text.trim())
        .unwrap_or_else(|error| panic!("stdout is not one JSON object ({error}): {text}"))
}

/// Assert a successful JSON envelope and return its `data`.
fn ok_data(output: &Output, command: &str) -> Value {
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let value = json_stdout(output);
    assert_eq!(value["schema"], "algopal.cli.v1");
    assert_eq!(value["command"], command);
    assert_eq!(value["status"], "ok");
    value["data"].clone()
}

/// Assert a typed JSON failure and return its `error`.
fn error_value(output: &Output, command: &str) -> Value {
    assert_eq!(output.status.code(), Some(1), "expected exit 1");
    let value = json_stdout(output);
    assert_eq!(value["schema"], "algopal.cli.v1");
    assert_eq!(value["command"], command);
    assert_eq!(value["status"], "error");
    value["error"].clone()
}

/// Loads the frozen BTC/USD hourly candles.
fn btc_1h() -> Vec<Candle> {
    dataset(DATASET)
}

/// Loads one frozen dataset.
fn dataset(id: &str) -> Vec<Candle> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/datasets")
        .join(format!("{id}.json"));
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()));
    let value: Value = serde_json::from_str(&text).unwrap();
    value["candles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|candle| serde_json::from_value(candle.clone()).unwrap())
        .collect()
}

/// Projects fixture candles onto venue bars of one venue.
fn bars(candles: &[Candle], venue: ProviderId) -> Vec<Bar> {
    candles
        .iter()
        .map(|candle| Bar {
            symbol: SYMBOL.to_owned(),
            venue,
            timeframe: Timeframe::H1,
            open_time: candle.time,
            open: candle.open,
            high: candle.high,
            low: candle.low,
            close: candle.close,
            volume: candle.volume,
            trades: candle.trades,
            received_at: candle
                .time
                .checked_add(jiff::SignedDuration::from_hours(1))
                .unwrap(),
        })
        .collect()
}

/// Seeds the default history root (`<data dir>/history`) of `root`.
///
/// `limit` caps the number of candles; the fixture's most recent candles are
/// not special, so the first `limit` bars are used, which keeps a short sample
/// contiguous.
fn seed(root: &Path, limit: usize, venue: ProviderId) -> PathBuf {
    let candles = btc_1h();
    let selected = &candles[..limit.min(candles.len())];
    let store = HistoryStore::new(root.join("data").join("history"));
    store.append(&bars(selected, venue)).unwrap();
    store.root().to_path_buf()
}

#[test]
fn backtest_runs_over_seeded_history_with_the_reference_defaults() {
    let root = temp_root("backtest-json");
    seed(&root, usize::MAX, ProviderId::Hyperliquid);

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
        ],
    );
    let data = ok_data(&output, "backtest");

    assert_eq!(data["symbol"], SYMBOL);
    assert_eq!(data["timeframe"], TIMEFRAME);
    assert_eq!(data["venue"], "HYPERLIQUID");
    assert_eq!(data["researchOnly"], true);
    assert_eq!(data["strategy"]["id"], "ema_crossover");
    assert_eq!(data["result"]["candleCount"], 3000);
    assert_eq!(data["result"]["strategyId"], "ema_crossover");
    assert_eq!(data["result"]["provider"], "HYPERLIQUID");
    assert_eq!(data["result"]["initialCapital"], 100_000.0);
    assert_eq!(data["result"]["assumptions"]["feeBps"], 4.0);
    assert_eq!(data["result"]["assumptions"]["slippageBps"], 3.0);
    assert_eq!(
        data["result"]["equityCurve"].as_array().map(Vec::len),
        Some(3000)
    );
    assert!(
        data["result"]["metrics"]["totalTrades"].is_number(),
        "missing metrics: {data}"
    );
    assert!(
        data["result"]["metrics"]["maxDrawdownPct"].is_number(),
        "missing metrics: {data}"
    );
}

#[test]
fn backtest_prefers_coinbase_when_the_store_holds_several_venues() {
    let root = temp_root("backtest-venue");
    let candles = btc_1h();
    let store = HistoryStore::new(root.join("data").join("history"));
    store
        .append(&bars(&candles[..200], ProviderId::Hyperliquid))
        .unwrap();
    store
        .append(&bars(&candles[..200], ProviderId::Coinbase))
        .unwrap();

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "rsi_mean_reversion",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
        ],
    );
    let data = ok_data(&output, "backtest");

    assert_eq!(data["venue"], "COINBASE");
    assert_eq!(data["result"]["provider"], "COINBASE");
    assert_eq!(data["result"]["candleCount"], 200);
}

#[test]
fn backtest_sets_the_bars_it_held_against_the_window_it_was_asked_for() {
    // 240 bars, and the window runs from January to now (F11).
    let root = temp_root("backtest-coverage");
    seed(&root, 240, ProviderId::Hyperliquid);
    let args = [
        "backtest",
        "--strategy",
        "ema_crossover",
        "--symbol",
        SYMBOL,
        "--tf",
        TIMEFRAME,
        "--from",
        "2026-01-01",
    ];

    let json: Vec<&str> = std::iter::once("--json").chain(args).collect();
    let data = ok_data(&run(&root, &[], &json), "backtest");
    let coverage = &data["coverage"];
    assert_eq!(coverage["requestedStart"], 1_767_225_600_000_i64);
    assert!(coverage["requestedEnd"].is_i64(), "{coverage}");
    assert_eq!(coverage["firstOpen"], data["result"]["startTime"]);
    assert_eq!(coverage["lastOpen"], data["result"]["endTime"]);
    assert_eq!(coverage["bars"], 240);
    let expected = coverage["expectedBars"].as_u64().unwrap();
    assert!(expected > 240, "{coverage}");
    assert_eq!(coverage["missingBars"], expected - 240);

    let page = root.join("report.html");
    let page_arg = page.to_string_lossy().into_owned();
    let export: Vec<&str> = args
        .into_iter()
        .chain(["--export-html", page_arg.as_str()])
        .collect();
    let output = run(&root, &[], &export);
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let text = String::from_utf8_lossy(&output.stdout);
    let line = |start: &str| {
        text.lines()
            .find(|line| line.starts_with(start))
            .unwrap_or_else(|| panic!("no line starts with `{start}`: {text}"))
    };
    assert!(line("bars: 240 of ").contains(" missing)"), "{text}");
    assert!(
        line("period: ").contains("(requested: 2026-01-01T00:00:00Z -> "),
        "{text}"
    );
    let page = std::fs::read_to_string(&page).unwrap();
    assert!(
        page.contains("240 of ") && page.contains("requested 2026-01-01 00:00 UTC → "),
        "the exported page hides how much of the window it covers"
    );
}

#[test]
fn backtest_refuses_bars_that_were_built_from_quotes() {
    // The prices look like candles, but they are samples of a ticker and have
    // no volume. A result on them would look like any other result (AP-010).
    let root = temp_root("backtest-quoted");
    let store = HistoryStore::new(root.join("data").join("history"));
    let quoted: Vec<Bar> = bars(&btc_1h()[..200], ProviderId::Kraken)
        .into_iter()
        .zip(0..)
        .map(|(bar, minute)| Bar {
            timeframe: Timeframe::M1,
            open_time: jiff::Timestamp::from_second(1_767_225_600 + minute * 60).unwrap(),
            volume: "0".parse().unwrap(),
            trades: None,
            ..bar
        })
        .collect();
    store.append(&quoted).unwrap();

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            "1m",
            "--from",
            "2026-01-01",
        ],
    );
    let error = error_value(&output, "backtest");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("200 bars built from live quotes"),
        "the reader has to learn why the stored bars are not used: {message}"
    );
}

#[test]
fn backtest_honors_the_history_dir_override() {
    let root = temp_root("backtest-history-dir");
    let history = root.join("custom-history");
    let candles = btc_1h();
    let store = HistoryStore::new(&history);
    store
        .append(&bars(&candles[..120], ProviderId::Kraken))
        .unwrap();

    let output = run(
        &root,
        &[(
            "ALGOPAL_HISTORY_DIR",
            history.to_string_lossy().into_owned(),
        )],
        &[
            "--json",
            "backtest",
            "--strategy",
            "donchian_breakout",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
        ],
    );
    let data = ok_data(&output, "backtest");

    assert_eq!(data["venue"], "KRAKEN");
    assert_eq!(data["result"]["candleCount"], 120);
    assert_eq!(
        data["historyRoot"],
        Value::String(history.to_string_lossy().into_owned())
    );
}

#[test]
fn backtest_rejects_a_short_sample_with_the_minimum() {
    let root = temp_root("backtest-short");
    seed(&root, 20, ProviderId::Hyperliquid);

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
        ],
    );
    let error = error_value(&output, "backtest");

    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "bars");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("minimum 35 required")),
        "unexpected message: {error}"
    );
}

#[test]
fn backtest_reports_missing_history_with_a_seeder_hint() {
    let root = temp_root("backtest-missing");

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
        ],
    );
    let error = error_value(&output, "backtest");

    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "history");
    let message = error["message"].as_str().unwrap_or_default();
    assert!(message.contains("no closed 1h bars"), "{error}");
    assert!(message.contains("data backfill"), "{error}");
}

#[test]
fn backtest_rejects_bad_timeframes_and_dates() {
    let root = temp_root("backtest-input");
    seed(&root, 100, ProviderId::Hyperliquid);

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            "2h",
            "--from",
            "2026-01-01",
        ],
    );
    let error = error_value(&output, "backtest");
    assert_eq!(error["field"], "tf");

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "13/01/2026",
        ],
    );
    let error = error_value(&output, "backtest");
    assert_eq!(error["field"], "from");

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "not_a_strategy",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
        ],
    );
    let error = error_value(&output, "backtest");
    assert_eq!(error["field"], "strategy");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("strategy list")),
        "unexpected message: {error}"
    );
}

#[test]
fn backtest_cpcv_reports_folds_pbo_psr_dsr_and_mintrl() {
    let root = temp_root("backtest-cpcv");
    seed(&root, usize::MAX, ProviderId::Coinbase);

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
            "--compat",
            "--cpcv",
        ],
    );
    let data = ok_data(&output, "backtest");
    let research = &data["research"];

    let folds = research["cpcv_folds"].as_array().unwrap();
    assert_eq!(folds.len(), 15);
    assert_eq!(folds[0]["pathIndex"], 1);
    assert_eq!(folds[0]["testGroups"], serde_json::json!([1, 2]));
    assert_eq!(folds[14]["testGroups"], serde_json::json!([5, 6]));
    assert_eq!(folds[0]["testSegments"].as_array().map(Vec::len), Some(2));
    assert_eq!(research["trial_count"], 9);
    assert_eq!(research["config"]["groups"], 6);
    assert_eq!(research["config"]["testGroups"], 2);
    assert_eq!(research["config"]["purgeBars"], 1);
    assert_eq!(research["config"]["embargoBars"], 1);

    let pbo = research["pbo"].as_f64().unwrap();
    let psr = research["psr"].as_f64().unwrap();
    let dsr = research["dsr"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&pbo));
    assert!((0.0..=1.0).contains(&psr));
    assert!((0.0..=1.0).contains(&dsr));
    assert!(dsr <= psr);
    assert!(research["expected_max_sharpe"].is_number());
    assert!(research["avg_in_sample_sharpe"].is_number());
    assert!(research["avg_out_of_sample_sharpe"].is_number());
    assert!(data.get("walkForward").is_none());
}

#[test]
fn backtest_cpcv_honors_custom_groups_purge_and_embargo_flags() {
    let root = temp_root("backtest-cpcv-custom");
    seed(&root, usize::MAX, ProviderId::Coinbase);

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
            "--compat",
            "--cpcv",
            "--cpcv-groups",
            "4",
            "--cpcv-test-groups",
            "1",
            "--cpcv-purge",
            "2",
            "--cpcv-embargo",
            "3",
        ],
    );
    let data = ok_data(&output, "backtest");
    let research = &data["research"];

    assert_eq!(research["cpcv_folds"].as_array().map(Vec::len), Some(4));
    assert_eq!(research["config"]["groups"], 4);
    assert_eq!(research["config"]["testGroups"], 1);
    assert_eq!(research["config"]["purgeBars"], 2);
    assert_eq!(research["config"]["embargoBars"], 3);
    for fold in research["cpcv_folds"].as_array().unwrap() {
        let fold = &fold;
        let test = &fold["testRanges"][0];
        let test_start = usize::try_from(test["start"].as_u64().unwrap()).unwrap();
        let test_end = usize::try_from(test["end"].as_u64().unwrap()).unwrap();
        let forbidden_start = test_start.saturating_sub(2);
        let forbidden_end = test_end + 2 + 3;
        for train in fold["trainRanges"].as_array().unwrap() {
            let start = usize::try_from(train["start"].as_u64().unwrap()).unwrap();
            let end = usize::try_from(train["end"].as_u64().unwrap()).unwrap();
            assert!(end <= forbidden_start || start >= forbidden_end);
        }
    }
}

#[test]
fn backtest_cpcv_rejects_invalid_groups_with_typed_error() {
    let root = temp_root("backtest-cpcv-invalid");
    seed(&root, 400, ProviderId::Coinbase);

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
            "--cpcv",
            "--cpcv-groups",
            "4",
            "--cpcv-test-groups",
            "4",
        ],
    );
    let error = error_value(&output, "backtest");

    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "cpcv-test-groups");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("test groups must be between")),
        "unexpected message: {error}"
    );
}

#[test]
fn backtest_cpcv_rejects_short_history_with_the_required_minimum() {
    let root = temp_root("backtest-cpcv-short");
    seed(&root, 100, ProviderId::Hyperliquid);

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
            "--cpcv",
        ],
    );
    let error = error_value(&output, "backtest");

    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "bars");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("at least 210 candles")),
        "unexpected message: {error}"
    );
}

/// The refusal of a backtest over the whole frozen dataset with `extra` flags.
fn refused_study(root: &Path, extra: &[&str]) -> Value {
    let mut args = vec![
        "--json",
        "backtest",
        "--strategy",
        "ema_crossover",
        "--symbol",
        SYMBOL,
        "--tf",
        TIMEFRAME,
        "--from",
        "2026-01-01",
    ];
    args.extend(extra);
    let output = run(root, &[], &args);
    assert!(
        json_stdout(&output)["data"].is_null(),
        "{extra:?} returned a result"
    );
    let error = error_value(&output, "backtest");
    assert_eq!(error["kind"], "validation");
    error
}

#[test]
fn backtest_cpcv_refuses_folds_without_training_bars() {
    let root = temp_root("backtest-cpcv-untrained");
    seed(&root, usize::MAX, ProviderId::Hyperliquid);

    for (extra, field, fold) in [
        (
            ["--cpcv-purge", "3000", "--cpcv-embargo", "1"],
            "cpcv-purge",
            "fold 1 (groups 1 and 2 held out) has 0 training bars left",
        ),
        (
            ["--cpcv-purge", "500", "--cpcv-embargo", "1"],
            "cpcv-purge",
            "fold 8 (groups 2 and 5 held out) has 0 training bars left",
        ),
        (
            ["--cpcv-purge", "0", "--cpcv-embargo", "3000"],
            "cpcv-embargo",
            "fold 1 (groups 1 and 2 held out) has 0 training bars left",
        ),
    ] {
        let mut args = vec!["--cpcv"];
        args.extend(extra);
        let error = refused_study(&root, &args);
        assert_eq!(error["field"], field, "{extra:?}");
        assert!(
            error["message"]
                .as_str()
                .is_some_and(|message| message.contains(fold)),
            "{extra:?}: {error}"
        );
    }
}

#[test]
fn backtest_export_writes_no_report_for_folds_without_training_bars() {
    let root = temp_root("backtest-export-untrained");
    seed(&root, usize::MAX, ProviderId::Hyperliquid);
    let page = root.join("report.html");

    let error = refused_study(
        &root,
        &[
            "--cpcv-purge",
            "3000",
            "--export-html",
            page.to_str().unwrap(),
        ],
    );
    assert_eq!(error["field"], "cpcv-purge");
    assert!(!page.exists(), "a report was written for an invalid study");
}

#[test]
fn backtest_walk_forward_reports_three_windows() {
    let root = temp_root("backtest-wf");
    seed(&root, usize::MAX, ProviderId::Coinbase);

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "macd_momentum",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
            "--wf",
        ],
    );
    let data = ok_data(&output, "backtest");

    let windows = data["walkForward"]["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 3);
    assert!(data["walkForward"]["verdict"].is_string());
    assert!(windows[0]["outOfSampleSharpe"].is_number());
}

#[test]
fn backtest_walk_forward_rejects_less_than_110_bars() {
    let root = temp_root("backtest-wf-short");
    seed(&root, 50, ProviderId::Hyperliquid);

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
            "--wf",
        ],
    );
    let error = error_value(&output, "backtest");

    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "bars");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("at least 110 candles")),
        "unexpected message: {error}"
    );
}

#[test]
fn strategy_list_returns_the_fourteen_built_ins() {
    let root = temp_root("strategy-list");

    let output = run(&root, &[], &["--json", "strategy", "list"]);
    let data = ok_data(&output, "strategy list");

    assert_eq!(data["count"], 14);
    assert_eq!(data["strategies"].as_array().map(Vec::len), Some(14));
    assert_eq!(data["strategies"][0]["id"], "ema_crossover");
    assert_eq!(data["strategies"][13]["id"], "ai_adaptive_ensemble");
    assert_eq!(data["strategies"][0]["category"], "TREND");
}

#[test]
fn strategy_show_reports_metadata_and_defaults() {
    let root = temp_root("strategy-show");

    let output = run(&root, &[], &["--json", "strategy", "show", "ema_crossover"]);
    let data = ok_data(&output, "strategy show");

    assert_eq!(data["id"], "ema_crossover");
    assert_eq!(data["name"], "EMA 20/50 Trend Crossover");
    assert_eq!(data["params"].as_array().map(Vec::len), Some(3));
    assert_eq!(data["defaults"]["fastPeriod"], 20.0);
    assert_eq!(data["defaults"]["slowPeriod"], 50.0);
    assert!(
        data["rules"]["entry"]
            .as_array()
            .is_some_and(|rules| !rules.is_empty()),
        "missing entry rules: {data}"
    );
    assert!(data["assumptions"].is_array());

    let output = run(&root, &[], &["--json", "strategy", "show", "nope"]);
    let error = error_value(&output, "strategy show");
    assert_eq!(error["field"], "id");
}

#[test]
fn strategy_validate_accepts_and_rejects_dsl_v1_files() {
    let root = temp_root("strategy-validate");
    let good = root.join("good.yaml");
    std::fs::write(
        &good,
        "name: demo\ndescription: test strategy\nentry:\n  conditions:\n    - supertrend_up\n    - rsi_14 > 50\nexit:\n  conditions:\n    - supertrend_down\nrisk:\n  risk_per_trade_percent: 1.0\n  stop_loss_atr_multiplier: 2.0\n  leverage: 1\n",
    )
    .unwrap();
    let output = run(
        &root,
        &[],
        &["--json", "strategy", "validate", good.to_str().unwrap()],
    );
    let data = ok_data(&output, "strategy validate");

    assert_eq!(data["valid"], true);
    assert_eq!(data["name"], "demo");
    assert_eq!(data["entryConditions"].as_array().map(Vec::len), Some(2));
    assert_eq!(data["errors"].as_array().map(Vec::len), Some(0));

    let bad = root.join("bad.yaml");
    std::fs::write(
        &bad,
        "name: broken\nentry:\n  conditions:\n    - rm -rf everything\nexit:\n  conditions:\n    - supertrend_down\n",
    )
    .unwrap();
    let output = run(
        &root,
        &[],
        &["--json", "strategy", "validate", bad.to_str().unwrap()],
    );
    let error = error_value(&output, "strategy validate");
    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "strategy");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("Unsupported condition")),
        "unexpected message: {error}"
    );

    let missing = root.join("nope.yaml");
    let output = run(
        &root,
        &[],
        &["--json", "strategy", "validate", missing.to_str().unwrap()],
    );
    let error = error_value(&output, "strategy validate");
    assert_eq!(error["field"], "file");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("could not read")),
        "unexpected message: {error}"
    );
}

#[test]
fn strategy_new_writes_a_valid_scaffold_and_never_overwrites() {
    let root = temp_root("strategy-new");
    let target = root.join("momentum_v2.yaml");
    let target_arg = target.to_string_lossy().into_owned();

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "strategy",
            "new",
            "Momentum v2",
            "--out",
            &target_arg,
        ],
    );
    let data = ok_data(&output, "strategy new");
    assert_eq!(data["created"], true);
    assert_eq!(data["name"], "Momentum v2");
    assert!(target.is_file(), "scaffold was not written");

    let output = run(&root, &[], &["--json", "strategy", "validate", &target_arg]);
    let validated = ok_data(&output, "strategy validate");
    assert_eq!(validated["valid"], true);
    assert_eq!(validated["name"], "Momentum v2");

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "strategy",
            "new",
            "Momentum v2",
            "--out",
            &target_arg,
        ],
    );
    let error = error_value(&output, "strategy new");
    assert_eq!(error["field"], "file");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("refusing to overwrite")),
        "unexpected message: {error}"
    );
}

#[test]
fn strategy_new_rejects_a_name_that_could_escape_the_directory() {
    let root = temp_root("strategy-new-escape");
    let target = root.join("evil.yaml");
    let target_arg = target.to_string_lossy().into_owned();

    let output = run(
        &root,
        &[],
        &["--json", "strategy", "new", "../evil", "--out", &target_arg],
    );
    let error = error_value(&output, "strategy new");

    assert_eq!(error["field"], "name");
    assert!(!target.exists(), "a rejected name must not create a file");
}

#[test]
fn strategy_explain_reports_signals_over_local_bars() {
    let root = temp_root("strategy-explain");
    seed(&root, usize::MAX, ProviderId::Hyperliquid);

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "strategy",
            "explain",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--limit",
            "5",
        ],
    );
    let data = ok_data(&output, "strategy explain");

    assert_eq!(data["candleCount"], 3000);
    assert_eq!(data["window"]["bars"], 5);
    assert_eq!(data["window"]["endIndex"], 2999);
    let signals = data["signals"].as_array().unwrap();
    assert_eq!(signals.len(), 5);
    assert_eq!(signals[0]["index"], 2995);
    assert_eq!(signals[4]["index"], 2999);
    for signal in signals {
        let wire = signal["signal"].as_str().unwrap();
        assert!(
            matches!(wire, "BUY" | "SELL" | "HOLD"),
            "unexpected signal: {signal}"
        );
        assert!(signal["time"].is_string());
        assert!(signal["close"].is_string());
    }
    let counts = &data["counts"];
    let total = counts["buy"].as_u64().unwrap()
        + counts["sell"].as_u64().unwrap()
        + counts["hold"].as_u64().unwrap();
    assert_eq!(total, 5);
}

#[test]
fn strategy_promote_refuses_a_builtin_strategy() {
    let root = temp_root("strategy-promote");
    fs::create_dir_all(&root).unwrap();

    let output = run(
        &root,
        &[],
        &["--json", "strategy", "promote", "ema_crossover"],
    );
    assert_eq!(output.status.code(), Some(1));
    let value = json_stdout(&output);

    assert_eq!(value["schema"], "algopal.cli.v1");
    assert_eq!(value["command"], "strategy promote");
    assert_eq!(value["status"], "error");
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["kind"], "validation");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("built-in strategy")
    );
    assert!(value.get("data").is_none());
}

#[test]
fn scan_ranks_all_fourteen_strategies_deterministically() {
    let root = temp_root("scan-deterministic");
    seed(&root, usize::MAX, ProviderId::Hyperliquid);

    let args = [
        "--json",
        "scan",
        SYMBOL,
        "--tf",
        TIMEFRAME,
        "--from",
        "2026-01-01",
    ];
    let first = ok_data(&run(&root, &[], &args), "scan");
    let second = ok_data(&run(&root, &[], &args), "scan");

    assert_eq!(first["symbol"], SYMBOL);
    assert_eq!(first["timeframe"], TIMEFRAME);
    assert_eq!(first["venue"], "HYPERLIQUID");
    assert_eq!(first["candleCount"], 3000);
    assert!(first["barTime"].is_string());
    assert!(
        first["method"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );

    let strategies = first["strategies"].as_array().unwrap();
    assert_eq!(strategies.len(), 14);
    assert_eq!(
        first["strategies"], second["strategies"],
        "scan output must be byte-stable across runs"
    );

    let mut previous_score = f64::INFINITY;
    for (offset, strategy) in strategies.iter().enumerate() {
        assert_eq!(strategy["rank"], u64::try_from(offset + 1).unwrap());
        let wire = strategy["signal"].as_str().unwrap();
        assert!(matches!(wire, "BUY" | "SELL" | "HOLD"), "{strategy}");
        let score = strategy["score"].as_f64().unwrap();
        assert!(
            score <= previous_score,
            "rows are not ranked: {strategies:?}"
        );
        previous_score = score;
        assert!(strategy["name"].is_string());
        assert!(strategy["category"].is_string());
    }

    let counts = &first["counts"];
    let total = counts["buy"].as_u64().unwrap()
        + counts["sell"].as_u64().unwrap()
        + counts["hold"].as_u64().unwrap();
    assert_eq!(total, 14);

    let limited = ok_data(
        &run(
            &root,
            &[],
            &["--json", "scan", SYMBOL, "--tf", TIMEFRAME, "--limit", "3"],
        ),
        "scan",
    );
    assert_eq!(limited["strategies"].as_array().map(Vec::len), Some(3));
}

#[test]
fn scan_rejects_a_short_sample() {
    let root = temp_root("scan-short");
    seed(&root, 20, ProviderId::Hyperliquid);

    let output = run(&root, &[], &["--json", "scan", SYMBOL, "--tf", TIMEFRAME]);
    let error = error_value(&output, "scan");

    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "bars");
}

#[test]
fn quant_help_lists_the_new_surface() {
    let root = temp_root("quant-help");

    for (args, needle) in [
        (vec!["backtest", "--help"], "walk-forward"),
        (vec!["backtest", "--help"], "cpcv-purge"),
        (vec!["strategy", "--help"], "explain"),
        (vec!["scan", "--help"], "SYMBOL"),
    ] {
        let output = run(&root, &[], &args);
        assert!(output.status.success(), "help failed: {args:?}");
        let help = String::from_utf8_lossy(&output.stdout);
        assert!(
            help.contains(needle),
            "`{needle}` missing from {args:?}: {help}"
        );
    }
}

#[test]
fn backtest_json_envelope_keeps_the_quant_schema() {
    let root = temp_root("backtest-schema");
    seed(&root, usize::MAX, ProviderId::Hyperliquid);

    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--from",
            "2026-01-01",
        ],
    );
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let value = json_stdout(&output);

    assert_eq!(value["schema"], "algopal.cli.v1");
    assert_eq!(value["command"], "backtest");
    assert_eq!(value["status"], "ok");
    assert!(value["data"].get("result").is_some());
}

/// Backtests a frozen hourly dataset stored as the bars of `symbol` at `venue`.
/// Returns the Sharpe ratio, the bars it counts to a year and how it says so.
fn annualized(
    name: &str,
    id: &str,
    symbol: &str,
    venue: ProviderId,
    extra: &[&str],
) -> (f64, f64, String) {
    let root = temp_root(name);
    let store = HistoryStore::new(root.join("data").join("history"));
    let stored: Vec<Bar> = bars(&dataset(id), venue)
        .into_iter()
        .map(|bar| Bar {
            symbol: symbol.to_owned(),
            ..bar
        })
        .collect();
    store.append(&stored).unwrap();

    let mut args = vec![
        "--json",
        "backtest",
        "--strategy",
        "donchian_breakout",
        "--symbol",
        symbol,
        "--tf",
        TIMEFRAME,
        "--from",
        "2025-01-01",
    ];
    args.extend_from_slice(extra);
    let data = ok_data(&run(&root, &[], &args), "backtest");
    let result = &data["result"];
    let basis = result["assumptions"]["annualizationBasis"]
        .as_str()
        .unwrap()
        .to_owned();
    let periods = basis.split(' ').next().unwrap().parse().unwrap();
    let sharpe = result["metrics"]["sharpeRatio"].as_f64().unwrap();
    (sharpe, periods, basis)
}

/// Bars a year in a dataset, counted.
fn bars_a_year(id: &str) -> f64 {
    let candles = dataset(id);
    let (first, last) = (candles.first().unwrap(), candles.last().unwrap());
    let days = last.time.duration_since(first.time).as_secs_f64() / 86_400.0;
    let count: f64 = candles.iter().map(|_| 1.0).sum();
    count / days * 365.25
}

#[test]
fn a_market_that_closes_is_annualized_by_its_own_calendar() {
    // Every hourly series used to count 8,760 bars to a year. SPY has about 1,750,
    // so its Sharpe ratio came out more than twice too high (AP-020).
    for (name, id, symbol, calendar) in [
        ("annual-spy", "spy_1h", "SPY", "US_EQUITIES"),
        ("annual-eur", "eurusd_1h", "EUR/USD", "FX_24_5"),
    ] {
        let yahoo = ProviderId::YahooFinance;
        let (sharpe, periods, basis) = annualized(name, id, symbol, yahoo, &[]);
        assert!(basis.contains(calendar), "{symbol}: {basis}");
        let counted = bars_a_year(id);
        assert!(
            (periods / counted - 1.0).abs() < 0.02,
            "{symbol}: the calendar gives {periods} bars a year, the recording {counted}"
        );

        let (reference, always_open, basis) = annualized(name, id, symbol, yahoo, &["--compat"]);
        assert_eq!(basis, "8760 periods/yr (1h)", "--compat is the reference");
        assert!(
            (reference / sharpe - (always_open / periods).sqrt()).abs() < 1e-9,
            "{symbol}: {reference} against {sharpe}"
        );
    }
}

#[test]
fn a_venue_that_never_closes_is_annualized_around_the_clock() {
    // What counts is when the venue trades: Kraken quotes EUR/USD at weekends.
    for (name, id, symbol, venue) in [
        ("annual-btc", "btc_1h", SYMBOL, ProviderId::Hyperliquid),
        ("annual-krk", "eurusd_1h", "EUR/USD", ProviderId::Kraken),
    ] {
        let corrected = annualized(name, id, symbol, venue, &[]);
        assert_eq!(corrected.2, "8760 periods/yr (1h)", "{symbol}");
        assert_eq!(
            corrected,
            annualized(name, id, symbol, venue, &["--compat"]),
            "{symbol}"
        );
    }
}

#[test]
fn backtest_export_html_is_a_self_contained_tearsheet_and_reports_its_path_and_size() {
    let root = temp_root("backtest-tearsheet");
    seed(&root, usize::MAX, ProviderId::Hyperliquid);
    let html_path = root.join("exports").join("ts.html");
    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
            "--export-html",
            html_path.to_str().unwrap(),
        ],
    );
    let data = ok_data(&output, "backtest");

    let reported_path = data["tearsheet"]["path"].as_str().unwrap();
    assert_eq!(Path::new(reported_path), html_path.as_path());
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert_eq!(
        data["tearsheet"]["sizeBytes"].as_u64().unwrap(),
        u64::try_from(html.len()).unwrap()
    );
    assert!(
        html.len() < 500 * 1024,
        "tearsheet is {} bytes, over the 500 KB budget",
        html.len()
    );
    assert!(html.starts_with("<!doctype html>"));
    for section in [
        "equity-curve",
        "drawdown",
        "monthly-returns",
        "mae-mfe",
        "trades",
        "reality-check",
    ] {
        assert!(
            html.contains(&format!("id=\"{section}\"")),
            "missing tearsheet section {section}"
        );
    }
    assert!(html.contains("Equity curve"));
    assert!(html.contains("Drawdown"));
    assert!(html.contains("Monthly returns"));
    assert!(html.contains("MAE / MFE"));
    assert!(html.contains("Reality Check"));
    assert!(
        !html.contains("http://") && !html.contains("https://"),
        "the tearsheet must not reference external URLs"
    );
    assert!(!html.contains("<script"), "no scripts in the tearsheet");
    assert!(
        data["realityCheck"]["verdict"].is_string(),
        "the reality-check verdict is included in the JSON envelope: {data}"
    );
}

/// One section of a tearsheet file.
fn tearsheet_section(path: &Path, id: &str) -> String {
    let html = fs::read_to_string(path).unwrap();
    let section = html.split(&format!("<section id=\"{id}\"")).nth(1).unwrap();
    section.split("</section>").next().unwrap().to_owned()
}

/// Runs the study `:backtest` runs in the terminal app and exports it the way
/// `F7` does, over the history the CLI reads.
fn f7_export(root: &Path, path: &Path) {
    let client = InProcessClient::new(root.join("data").join("history"));
    let mut state = AppState::new();
    let command = format!(
        "backtest --strategy ema_crossover --symbol {SYMBOL} --tf {TIMEFRAME} --from 2026-01-01"
    );
    let actions = cmdline::parse(&command)
        .unwrap()
        .into_actions(jiff::Timestamp::now())
        .unwrap();
    for action in actions {
        for effect in reduce(&mut state, action) {
            let answer = execute_effect(&client, &effect).unwrap();
            let _ = reduce(&mut state, answer);
        }
    }

    let effects = reduce(&mut state, Action::ExportTearsheet);
    let [Effect::ExportTearsheet(job)] = effects.as_slice() else {
        panic!("F7 must export one report: {effects:?}");
    };
    let mut job = job.clone();
    job.destination = path.to_path_buf();
    let action = run_tearsheet_export(&job);
    assert!(
        matches!(action, Action::TearsheetExported { .. }),
        "{action:?}"
    );
}

#[test]
fn the_cli_and_f7_exports_draw_the_drawdown_of_the_raw_equity() {
    let root = temp_root("backtest-drawdown");
    seed(&root, usize::MAX, ProviderId::Hyperliquid);
    let html_path = root.join("cli.html");
    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
            "--export-html",
            html_path.to_str().unwrap(),
        ],
    );
    let data = ok_data(&output, "backtest");

    // The loss, from nothing but the equity in the JSON report.
    let (mut peak, mut deepest, mut at) = (f64::MIN, 0.0, 0);
    for point in data["result"]["equityCurve"].as_array().unwrap() {
        let equity = point["equity"].as_f64().unwrap();
        peak = peak.max(equity);
        let loss = (peak - equity) / peak * 100.0;
        if loss > deepest {
            deepest = loss;
            at = point["time"].as_i64().unwrap();
        }
    }
    let at = jiff::Timestamp::from_millisecond(at)
        .unwrap()
        .strftime("%Y-%m-%d %H:%M UTC");

    let section = tearsheet_section(&html_path, "drawdown");
    let caption = section.split("<p class=\"fine\">").nth(1).unwrap();
    assert!(
        caption.starts_with(&format!("Max drawdown {deepest:.2}% "))
            && caption.contains(&format!("worst point {at}")),
        "raw equity loses {deepest}% at {at}; the caption says {caption}"
    );
    let line = section.split("class=\"dd-line\" d=\"").nth(1).unwrap();
    let heights: Vec<f64> = line
        .split('"')
        .next()
        .unwrap()
        .split_whitespace()
        .map(|step| step.split_once(',').unwrap().1.parse().unwrap())
        .collect();
    let drawn = heights.iter().copied().fold(f64::MIN, f64::max)
        - heights.iter().copied().fold(f64::MAX, f64::min);
    assert!(
        drawn > 100.0,
        "the deepest loss spans the chart, not {drawn} of its 240 units"
    );

    // F7 in the terminal exports the same run with the same chart.
    let f7_path = root.join("f7.html");
    f7_export(&root, &f7_path);
    assert_eq!(tearsheet_section(&f7_path, "drawdown"), section);
}

#[test]
fn the_cli_and_f7_exports_measure_the_same_excursions() {
    let root = temp_root("backtest-excursions");
    seed(&root, usize::MAX, ProviderId::Hyperliquid);
    let html_path = root.join("cli.html");
    let output = run(
        &root,
        &[],
        &[
            "--json",
            "backtest",
            "--strategy",
            "ema_crossover",
            "--symbol",
            SYMBOL,
            "--tf",
            TIMEFRAME,
            "--from",
            "2026-01-01",
            "--export-html",
            html_path.to_str().unwrap(),
        ],
    );
    let data = ok_data(&output, "backtest");
    let f7_path = root.join("f7.html");
    f7_export(&root, &f7_path);

    let trades = data["result"]["trades"].as_array().unwrap();
    let f7 = tearsheet_section(&f7_path, "mae-mfe");
    assert_eq!(f7.matches("<circle").count(), trades.len());
    assert!(
        trades
            .iter()
            .filter(|trade| trade["returnPct"].as_f64().unwrap() > 0.0)
            .any(|trade| f7.contains(&format!(
                "<title>{} Long: MAE -",
                trade["id"].as_str().unwrap()
            ))),
        "F7 shows no winner that was ever under water: {f7}"
    );
    assert_eq!(f7, tearsheet_section(&html_path, "mae-mfe"));
}
