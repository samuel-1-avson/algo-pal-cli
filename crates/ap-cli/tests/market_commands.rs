//! End-to-end market-command tests against wiremock.
//!
//! Every test runs the real `algopal` binary with `ALGOPAL_*_DIR` pointed at a
//! private temporary directory and the provider base URLs pointed at a wiremock
//! server, so the default suite never opens a live network connection. The
//! `#[ignore]` tests at the bottom are the opt-in live smoke checks.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::too_many_lines)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// Base URL override for Kraken.
const KRAKEN_URL: &str = "ALGOPAL_KRAKEN_BASE_URL";

/// Base URL override for Hyperliquid.
const HYPERLIQUID_URL: &str = "ALGOPAL_HYPERLIQUID_BASE_URL";

/// Base URL override for Coinbase Exchange public candles.
const COINBASE_URL: &str = "ALGOPAL_COINBASE_BASE_URL";

/// A fresh, unique scratch root under the system temp directory.
fn temp_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "algopal-market-tests/{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// Run the binary with a hermetic environment rooted at `root`.
fn run_blocking(root: &Path, env: &[(&str, String)], args: &[String]) -> Output {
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

/// Run the binary without blocking the wiremock runtime.
async fn run(root: PathBuf, env: Vec<(&'static str, String)>, args: Vec<&str>) -> Output {
    let owned: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    tokio::task::spawn_blocking(move || run_blocking(&root, &env, &owned))
        .await
        .unwrap()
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

/// Assert a typed JSON failure.
fn error_value(output: &Output, command: &str) -> Value {
    assert_eq!(output.status.code(), Some(1), "expected exit 1");
    let value = json_stdout(output);
    assert_eq!(value["schema"], "algopal.cli.v1");
    assert_eq!(value["command"], command);
    assert_eq!(value["status"], "error");
    value["error"].clone()
}

/// One Kraken `Ticker` envelope for the `BTC/USD` response key.
fn ticker_body() -> Value {
    json!({
        "error": [],
        "result": {
            "XXBTZUSD": {
                "a": ["60001.0", "1", "1"],
                "b": ["59999.0", "1", "1"],
                "c": ["60000.0", "0.1"],
            }
        }
    })
}

/// Kraken `OHLC` rows around the current hour.
///
/// The CLI asks for a window that ends at its own clock, so fixture rows must be
/// recent. Nine hourly rows are produced; at least the last three are closed
/// regardless of where inside the hour the test runs.
fn ohlc_body() -> Value {
    let hour = (jiff::Timestamp::now().as_second() / 3_600) * 3_600;
    let mut rows = Vec::with_capacity(9);
    for index in 0..9 {
        let open = 59_000 + index * 100;
        let time = hour - (8 - index) * 3_600;
        rows.push(json!([
            time,
            open.to_string(),
            (open + 200).to_string(),
            (open - 200).to_string(),
            (open + 100).to_string(),
            (open + 50).to_string(),
            "4.5",
            11 + index
        ]));
    }
    json!({
        "error": [],
        "result": { "XXBTZUSD": rows, "last": hour }
    })
}

/// Kraken `OHLC` rows fixed inside 2023-11-14/15, for `data backfill`.
fn historical_ohlc_body() -> Value {
    json!({
        "error": [],
        "result": {
            "XXBTZUSD": [
                [1_700_000_000, "59000", "59200", "58800", "59100", "59050", "4.5", 11],
                [1_700_003_600, "59100", "59300", "59000", "59200", "59150", "5.5", 12],
                [1_700_007_200, "59200", "59400", "59100", "59300", "59250", "6.5", 13],
                [1_700_010_800, "59300", "59500", "59200", "59400", "59350", "7.5", 14],
            ],
            "last": 1_700_007_200,
        }
    })
}

/// Kraken `Depth` envelope with two levels per side.
fn depth_body() -> Value {
    json!({
        "error": [],
        "result": {
            "XXBTZUSD": {
                "bids": [
                    ["59999.0", "1.5", 1_700_000_000],
                    ["59998.0", "2.5", 1_700_000_000],
                ],
                "asks": [
                    ["60001.0", "0.5", 1_700_000_000],
                    ["60002.0", "1.0", 1_700_000_000],
                ],
            }
        }
    })
}

/// Coinbase candles rows fixed inside 2023-11-14/15, newest first.
///
/// Each row is `[time, low, high, open, close, volume]` with epoch seconds and
/// JSON numbers, matching the public venue's wire shape. The body is raw text so
/// no test value ever passes through `f64`.
const COINBASE_CANDLES_BODY: &str = r"[
    [1700010800, 59300.0, 59500.0, 59400.0, 59350.0, 7.5],
    [1700007200, 59200.0, 59400.0, 59300.0, 59250.0, 6.5],
    [1700003600, 59100.0, 59300.0, 59200.0, 59150.0, 5.5],
    [1700000000, 59000.0, 59200.0, 59100.0, 59050.0, 4.5]
]";

/// Return `true` when `directory` contains a Parquet file at any depth.
fn has_parquet(directory: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if has_parquet(&path) {
                return true;
            }
        } else if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("parquet"))
        {
            return true;
        }
    }
    false
}

#[tokio::test]
async fn quote_kraken_ticker_returns_json_with_provenance() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/0/public/Ticker"))
        .and(query_param("pair", "XBTUSD"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ticker_body()))
        .mount(&server)
        .await;

    let root = temp_root("quote-json");
    let output = run(
        root,
        vec![(KRAKEN_URL, server.uri())],
        vec!["--json", "quote", "BTC/USD"],
    )
    .await;
    let data = ok_data(&output, "quote");
    let quote = &data["quotes"][0];

    assert_eq!(quote["symbol"], "BTC/USD");
    assert_eq!(quote["venue"], "KRAKEN");
    assert_eq!(quote["bid"], "59999.0");
    assert_eq!(quote["ask"], "60001.0");
    assert_eq!(quote["last"], "60000.0");
    assert!(
        quote["receivedAt"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
    assert_eq!(quote["provenance"]["provider"], "KRAKEN");
    assert_eq!(quote["provenance"]["endpoint"], "/0/public");
    assert_eq!(quote["provenance"]["unofficial"], false);
}

#[tokio::test]
async fn quote_accepts_the_short_ticker_form() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/0/public/Ticker"))
        .and(query_param("pair", "XBTUSD"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ticker_body()))
        .mount(&server)
        .await;

    let root = temp_root("quote-short");
    let output = run(
        root,
        vec![(KRAKEN_URL, server.uri())],
        vec!["--json", "quote", "BTC"],
    )
    .await;
    let data = ok_data(&output, "quote");
    let quotes = data["quotes"].as_array().unwrap();

    assert_eq!(quotes.len(), 1);
    assert_eq!(quotes[0]["symbol"], "BTC/USD");
}

#[tokio::test]
async fn quote_human_output_has_a_header_and_one_row() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/0/public/Ticker"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ticker_body()))
        .mount(&server)
        .await;

    let root = temp_root("quote-text");
    let output = run(
        root,
        vec![(KRAKEN_URL, server.uri())],
        vec!["quote", "BTC/USD"],
    )
    .await;
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let text = String::from_utf8_lossy(&output.stdout);

    assert!(text.contains("SYMBOL"));
    assert!(text.contains("BTC/USD"));
    assert!(text.contains("59999"));
    assert!(text.contains("60001"));
}

#[tokio::test]
async fn quote_hyperliquid_uses_l2book_without_inventing_a_last() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "coin": "BTC",
            "time": 1_700_000_000_000_i64,
            "levels": [
                [{ "px": "59999.0", "sz": "1.0", "n": 2 }],
                [{ "px": "60001.0", "sz": "1.5", "n": 3 }],
            ],
        })))
        .mount(&server)
        .await;

    let root = temp_root("quote-hyperliquid");
    let output = run(
        root,
        vec![(HYPERLIQUID_URL, server.uri())],
        vec!["--json", "quote", "BTC/USD", "--provider", "hyperliquid"],
    )
    .await;
    let data = ok_data(&output, "quote");
    let quote = &data["quotes"][0];

    assert_eq!(quote["venue"], "HYPERLIQUID");
    assert_eq!(quote["bid"], "59999.0");
    assert_eq!(quote["ask"], "60001.0");
    assert!(quote["last"].is_null(), "l2Book has no last trade: {quote}");
    assert_eq!(quote["provenance"]["endpoint"], "/info");
    assert_eq!(quote["provenance"]["unofficial"], false);
}

#[tokio::test]
async fn quote_yahoo_fails_closed_without_the_feature() {
    let root = temp_root("quote-yahoo");
    let output = run(
        root,
        Vec::new(),
        vec!["--json", "quote", "SPY", "--provider", "yahoo"],
    )
    .await;
    let error = error_value(&output, "quote");

    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "provider");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("unofficial-sources")),
        "unexpected message: {error}"
    );
}

#[tokio::test]
async fn quote_rejects_an_unknown_symbol_with_a_typed_error() {
    let root = temp_root("quote-unknown");
    let output = run(root, Vec::new(), vec!["--json", "quote", "NOPE"]).await;
    let error = error_value(&output, "quote");

    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "symbol");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("NOPE")),
        "unexpected message: {error}"
    );
}

#[tokio::test]
async fn candles_kraken_ohlc_applies_limit_after_sorting() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/0/public/OHLC"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ohlc_body()))
        .mount(&server)
        .await;

    let root = temp_root("candles-text");
    let output = run(
        root,
        vec![(KRAKEN_URL, server.uri())],
        vec!["candles", "BTC/USD", "--tf", "1h", "--limit", "2"],
    )
    .await;
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let text = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = text.lines().collect();

    assert_eq!(lines.len(), 3, "header plus two bars: {text}");
    // The oldest rows must be dropped by `--limit` after sorting.
    assert!(!text.contains("59000"), "limit kept the oldest bar: {text}");
    assert!(text.contains("59"), "{text}");
}

#[tokio::test]
async fn candles_csv_prints_a_header_and_limited_rows() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/0/public/OHLC"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ohlc_body()))
        .mount(&server)
        .await;

    let root = temp_root("candles-csv");
    let output = run(
        root,
        vec![(KRAKEN_URL, server.uri())],
        vec!["candles", "BTC/USD", "--tf", "1h", "--limit", "2", "--csv"],
    )
    .await;
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let text = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = text.lines().collect();

    assert_eq!(lines.len(), 3, "header plus two rows: {text}");
    assert_eq!(lines[0], "time,open,high,low,close,volume,trades");
    assert_eq!(lines[1].split(',').count(), 7, "{text}");
    assert_eq!(lines[2].split(',').count(), 7, "{text}");
}

#[tokio::test]
async fn candles_json_reports_only_closed_bars() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/0/public/OHLC"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ohlc_body()))
        .mount(&server)
        .await;

    let root = temp_root("candles-json");
    let output = run(
        root,
        vec![(KRAKEN_URL, server.uri())],
        vec!["--json", "candles", "BTC/USD", "--tf", "1h", "--limit", "3"],
    )
    .await;
    let data = ok_data(&output, "candles");

    assert_eq!(data["symbol"], "BTC/USD");
    assert_eq!(data["timeframe"], "1h");
    assert_eq!(data["count"], 3);
    assert_eq!(data["bars"][0]["venue"], "KRAKEN");
    assert!(data["bars"][0]["close"].is_string());
}

#[tokio::test]
async fn live_start_backfills_the_chart_history_before_the_first_frame() {
    // One closed candle is worth a minute; the chart asks for a window, and
    // the venue answers with the tail it has. The mock answers every
    // candleSnapshot with the last three closed candles for that interval, so
    // a correct backfill puts three fresh bars into each of the six series the
    // chart can draw without ever inventing a bar that has not closed.
    let now_ms = now_millis();
    let server = MockServer::start().await;
    for (interval, step_ms) in LIVE_INTERVALS {
        Mock::given(method("POST"))
            .and(path("/info"))
            .and(body_partial_json(json!({
                "type": "candleSnapshot",
                "req": { "coin": "BTC", "interval": interval }
            })))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(hyperliquid_candles(interval, step_ms, now_ms, 3)),
            )
            .mount(&server)
            .await;
    }

    let root = temp_root("live-backfill");
    let output = run(
        root.clone(),
        vec![(HYPERLIQUID_URL, server.uri())],
        vec![
            "--plain",
            "--live",
            "--venue",
            "hyperliquid",
            "--symbol",
            "BTC/USD",
        ],
    )
    .await;

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("history: BTC/USD 1m +3"),
        "the startup line must report the fetched bars: {stderr}"
    );
    for interval in ["5m", "15m", "1h", "4h", "1d"] {
        assert!(
            stderr.contains(&format!("BTC/USD {interval} +3")),
            "every ladder interval is backfilled: {stderr}"
        );
    }

    // A second start finds the store current: it asks the venue again, takes
    // nothing it already holds, and reports no new bars.
    let again = run(
        root.clone(),
        vec![(HYPERLIQUID_URL, server.uri())],
        vec![
            "--plain",
            "--live",
            "--venue",
            "hyperliquid",
            "--symbol",
            "BTC/USD",
        ],
    )
    .await;
    assert!(again.status.success());
    let again_stderr = String::from_utf8_lossy(&again.stderr);
    assert!(
        again_stderr.contains("history: BTC/USD 1m +0"),
        "an up-to-date store appends nothing: {again_stderr}"
    );

    // The rows really landed in the Parquet store the TUI reads (`sql` sees
    // the same directory the backfill wrote).
    let query = run(
        root,
        Vec::new(),
        vec![
            "--json",
            "query",
            "SELECT timeframe, count(*) AS n FROM bars GROUP BY timeframe",
        ],
    )
    .await;
    let data = ok_data(&query, "sql");
    let counts: Vec<(String, i64)> = data["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row[0].as_str().unwrap().to_owned(),
                // SQL scalars arrive as strings; the JSON contract keeps
                // decimals exact rather than risking a float round trip.
                row[1].as_str().unwrap().parse::<i64>().unwrap(),
            )
        })
        .collect();

    assert_eq!(
        counts.len(),
        6,
        "each ladder interval has its own series: {counts:?}"
    );
    assert!(
        counts.iter().all(|(_, count)| *count == 3),
        "each series holds exactly the three closed bars: {counts:?}"
    );
}

/// The ladder the chart can switch to, with each interval's length in ms.
const LIVE_INTERVALS: [(&str, i64); 6] = [
    ("1m", 60_000),
    ("5m", 300_000),
    ("15m", 900_000),
    ("1h", 3_600_000),
    ("4h", 14_400_000),
    ("1d", 86_400_000),
];

/// Milliseconds since the Unix epoch.
fn now_millis() -> i64 {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    i64::try_from(millis).unwrap()
}

/// Hyperliquid `candleSnapshot` body: `count` closed candles, oldest first,
/// ending with the last interval that finished before `now_ms`.
fn hyperliquid_candles(interval: &str, step_ms: i64, now_ms: i64, count: i64) -> String {
    let latest_open = (now_ms / step_ms) * step_ms - step_ms;
    let candles: Vec<Value> = (0..count)
        .rev()
        .map(|index| {
            let open = latest_open - index * step_ms;
            json!({
                "t": open,
                "T": open + step_ms - 1,
                "s": "BTC",
                "i": interval,
                "o": "60000.0",
                "c": "60010.0",
                "h": "60020.0",
                "l": "59990.0",
                "v": "12.5",
                "n": 42
            })
        })
        .collect();
    serde_json::to_string(&candles).unwrap()
}

#[tokio::test]
async fn candles_empty_result_is_successful_with_zero_bars() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/0/public/OHLC"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": [],
            "result": { "XXBTZUSD": [], "last": 0 }
        })))
        .mount(&server)
        .await;

    let root = temp_root("candles-empty");
    let output = run(
        root,
        vec![(KRAKEN_URL, server.uri())],
        vec!["--json", "candles", "BTC/USD", "--tf", "1h", "--limit", "5"],
    )
    .await;
    let data = ok_data(&output, "candles");

    assert_eq!(data["count"], 0);
    assert_eq!(data["bars"].as_array().map(Vec::len), Some(0));
}

#[tokio::test]
async fn book_kraken_depth_returns_a_ladder_and_json() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/0/public/Depth"))
        .and(query_param("pair", "XBTUSD"))
        .and(query_param("count", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(depth_body()))
        .mount(&server)
        .await;

    let root = temp_root("book-json");
    let output = run(
        root,
        vec![(KRAKEN_URL, server.uri())],
        vec!["--json", "book", "BTC/USD", "--depth", "2"],
    )
    .await;
    let data = ok_data(&output, "book");

    assert_eq!(data["symbol"], "BTC/USD");
    assert_eq!(data["venue"], "KRAKEN");
    assert_eq!(data["bids"][0]["price"], "59999.0");
    assert_eq!(data["asks"][0]["price"], "60001.0");
    assert_eq!(data["bids"].as_array().map(Vec::len), Some(2));
    assert_eq!(data["asks"].as_array().map(Vec::len), Some(2));
}

#[tokio::test]
async fn book_rejects_a_depth_the_venue_cannot_serve() {
    let server = MockServer::start().await;
    let root = temp_root("book-depth");
    let output = run(
        root,
        vec![(KRAKEN_URL, server.uri())],
        vec!["--json", "book", "BTC/USD", "--depth", "501"],
    )
    .await;
    let error = error_value(&output, "book");

    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "depth");
}

#[tokio::test]
async fn data_backfill_writes_parquet_under_the_data_dir() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/0/public/OHLC"))
        .respond_with(ResponseTemplate::new(200).set_body_json(historical_ohlc_body()))
        .mount(&server)
        .await;

    let root = temp_root("backfill");
    let output = run(
        root.clone(),
        vec![(KRAKEN_URL, server.uri())],
        vec![
            "--json",
            "data",
            "backfill",
            "BTC/USD",
            "--tf",
            "1h",
            "--from",
            "2023-11-14",
            "--to",
            "2023-11-16",
        ],
    )
    .await;
    let data = ok_data(&output, "data backfill");

    assert_eq!(data["count"], 4);
    let history = root.join("data").join("history");
    assert_eq!(
        data["root"],
        Value::String(history.to_string_lossy().into_owned())
    );
    assert!(
        has_parquet(&history),
        "no parquet part under {}",
        history.display()
    );
}

#[tokio::test]
async fn data_backfill_rejects_a_reversed_range() {
    let root = temp_root("backfill-range");
    let output = run(
        root,
        Vec::new(),
        vec![
            "--json",
            "data",
            "backfill",
            "BTC/USD",
            "--tf",
            "1h",
            "--from",
            "2024-02-01",
            "--to",
            "2024-01-01",
        ],
    )
    .await;
    let error = error_value(&output, "data backfill");

    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "range");
}

#[tokio::test]
async fn data_backfill_coinbase_seeds_parquet_through_the_public_candles_endpoint() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/products/BTC-USD/candles"))
        .and(query_param("granularity", "3600"))
        .and(query_param("start", "2023-11-14T00:00:00Z"))
        .and(query_param("end", "2023-11-16T00:00:00Z"))
        .respond_with(ResponseTemplate::new(200).set_body_string(COINBASE_CANDLES_BODY))
        .mount(&server)
        .await;

    let root = temp_root("backfill-coinbase");
    let output = run(
        root.clone(),
        vec![(COINBASE_URL, server.uri())],
        vec![
            "--json",
            "data",
            "backfill",
            "BTC/USD",
            "--tf",
            "1h",
            "--from",
            "2023-11-14",
            "--to",
            "2023-11-16",
            "--provider",
            "coinbase",
        ],
    )
    .await;
    let data = ok_data(&output, "data backfill");

    assert_eq!(data["count"], 4);
    let history = root.join("data").join("history");
    assert!(
        has_parquet(&history),
        "no parquet part under {}",
        history.display()
    );
}

#[tokio::test]
async fn coinbase_is_rejected_outside_data_backfill() {
    let cases: &[&[&str]] = &[
        &["--json", "quote", "BTC/USD", "--provider", "coinbase"],
        &["--json", "book", "BTC/USD", "--provider", "coinbase"],
        &["--json", "candles", "BTC/USD", "--provider", "coinbase"],
    ];

    for args in cases {
        let root = temp_root("coinbase-seeder-only");
        let output = run(root, Vec::new(), args.to_vec()).await;
        let noun = args[1];
        let error = error_value(&output, noun);

        assert_eq!(error["kind"], "validation", "{noun}: {error}");
        assert_eq!(error["field"], "provider", "{noun}: {error}");
        let message = error["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("history seeder only"),
            "{noun}: unexpected message: {error}"
        );
        assert!(
            message.contains("data backfill"),
            "{noun}: the error must point at the seeder command: {error}"
        );
    }
}

#[tokio::test]
async fn help_lists_coinbase_for_data_backfill() {
    let root = temp_root("help-backfill-coinbase");
    let output = run(root, Vec::new(), vec!["data", "backfill", "--help"]).await;
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);

    assert!(help.contains("coinbase"), "{help}");
}

/// One BEA ICS schedule with a GDP release inside January 2027.
fn bea_ics() -> &'static str {
    "BEGIN:VCALENDAR\n\
     VERSION:2.0\n\
     PRODID:-//Algo Pal//calendar test//EN\n\
     BEGIN:VEVENT\n\
     UID:test-gdp-1\n\
     DTSTART:20270128T133000Z\n\
     SUMMARY:Gross Domestic Product\\, 4th Quarter and Year 2026\n\
     DESCRIPTION:www.bea.gov\n\
     END:VEVENT\n\
     BEGIN:VEVENT\n\
     UID:test-trade-1\n\
     DTSTART:20270205T133000Z\n\
     SUMMARY:U.S. International Trade in Goods and Services\\, December 2026\n\
     END:VEVENT\n\
     END:VCALENDAR\n"
}

/// One BLS ICS schedule with a CPI release inside January 2027.
fn bls_ics() -> &'static str {
    "BEGIN:VCALENDAR\n\
     VERSION:2.0\n\
     X-WR-TIMEZONE:US-Eastern\n\
     BEGIN:VTIMEZONE\n\
     TZID:US-Eastern\n\
     BEGIN:STANDARD\n\
     DTSTART:20071104T020000\n\
     TZOFFSETFROM:-0400\n\
     TZOFFSETTO:-0500\n\
     END:STANDARD\n\
     END:VTIMEZONE\n\
     BEGIN:VEVENT\n\
     UID:test-cpi-1\n\
     DTSTART;TZID=US-Eastern:20270113T083000\n\
     SUMMARY:Consumer Price Index\\, December 2026\n\
     END:VEVENT\n\
     END:VCALENDAR\n"
}

/// One override adding an FOMC decision.
fn overrides_toml() -> &'static str {
    "schema_version = 1\n\
     \n\
     [[event]]\n\
     id = \"FOMC-test-2027-01\"\n\
     title = \"FOMC Statement\"\n\
     country = \"US\"\n\
     impact = \"HIGH\"\n\
     scheduled_at = \"2027-01-20T19:00:00Z\"\n\
     source = \"FOMC\"\n"
}

#[tokio::test]
async fn calendar_merges_bea_bls_and_default_overrides() {
    let root = temp_root("calendar");
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let bea = config.join("bea.ics");
    let bls = config.join("bls.ics");
    std::fs::write(&bea, bea_ics()).unwrap();
    std::fs::write(&bls, bls_ics()).unwrap();
    // The default override path is picked up without an explicit flag.
    std::fs::write(config.join("calendar_overrides.toml"), overrides_toml()).unwrap();

    let bea_arg = bea.to_string_lossy().into_owned();
    let bls_arg = format!("bls:{bls}", bls = bls.display());
    let output = run(
        root,
        Vec::new(),
        vec![
            "--json",
            "calendar",
            "--from",
            "2027-01-01",
            "--to",
            "2027-02-01",
            "--ics",
            &bea_arg,
            "--ics",
            &bls_arg,
        ],
    )
    .await;
    let data = ok_data(&output, "calendar");

    assert_eq!(data["count"], 3);
    let events = data["events"].as_array().unwrap();
    assert_eq!(events[0]["source"], "BLS");
    assert_eq!(events[0]["impact"], "HIGH");
    assert_eq!(events[0]["scheduledAt"], "2027-01-13T13:30:00Z");
    assert_eq!(events[1]["source"], "FOMC");
    assert_eq!(events[1]["impact"], "HIGH");
    assert_eq!(events[2]["source"], "BEA");
    assert_eq!(events[2]["impact"], "MEDIUM");
    assert_eq!(events[2]["scheduledAt"], "2027-01-28T13:30:00Z");
}

#[tokio::test]
async fn calendar_limit_is_applied_after_sorting() {
    let root = temp_root("calendar-limit");
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let bea = config.join("bea.ics");
    std::fs::write(&bea, bea_ics()).unwrap();

    let output = run(
        root,
        Vec::new(),
        vec![
            "--json",
            "calendar",
            "--from",
            "2027-01-01",
            "--to",
            "2027-02-01",
            "--ics",
            bea.to_str().unwrap(),
            "--limit",
            "1",
        ],
    )
    .await;
    let data = ok_data(&output, "calendar");

    assert_eq!(data["count"], 1);
    assert_eq!(data["events"][0]["scheduledAt"], "2027-01-28T13:30:00Z");
}

#[tokio::test]
async fn calendar_empty_range_is_a_successful_empty_result() {
    let root = temp_root("calendar-empty");
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let bea = config.join("bea.ics");
    std::fs::write(&bea, bea_ics()).unwrap();

    let output = run(
        root,
        Vec::new(),
        vec![
            "--json",
            "calendar",
            "--from",
            "2028-01-01",
            "--to",
            "2028-02-01",
            "--ics",
            bea.to_str().unwrap(),
        ],
    )
    .await;
    let data = ok_data(&output, "calendar");

    assert_eq!(data["count"], 0);
    assert_eq!(data["events"].as_array().map(Vec::len), Some(0));
}

#[tokio::test]
async fn calendar_missing_ics_file_is_a_clear_typed_error() {
    let root = temp_root("calendar-missing");
    let missing = root.join("nope.ics");
    let output = run(
        root,
        Vec::new(),
        vec![
            "--json",
            "calendar",
            "--from",
            "2027-01-01",
            "--to",
            "2027-02-01",
            "--ics",
            missing.to_str().unwrap(),
        ],
    )
    .await;
    let error = error_value(&output, "calendar");

    assert_eq!(error["kind"], "validation");
    assert_eq!(error["field"], "ics");
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("not found")),
        "unexpected message: {error}"
    );
}

#[tokio::test]
async fn help_lists_calendar() {
    let root = temp_root("help-calendar");
    let output = run(root, Vec::new(), vec!["--help"]).await;
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);

    assert!(help.contains("calendar"), "{help}");
}

#[test]
#[ignore = "live Kraken public network smoke test"]
fn live_quote_btc_eth_eurusd() {
    let root = temp_root("live-quote");
    let args: Vec<String> = ["--json", "quote", "BTC", "ETH", "EURUSD"]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    let output = run_blocking(&root, &[], &args);
    assert!(
        output.status.success(),
        "live quote failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data = ok_data(&output, "quote");
    let quotes = data["quotes"].as_array().unwrap();

    assert_eq!(quotes.len(), 3);
    for quote in quotes {
        assert_eq!(quote["venue"], "KRAKEN", "unexpected quote: {quote}");
        assert!(quote["last"].is_number(), "missing last: {quote}");
        assert!(quote["receivedAt"].is_string());
    }
}
