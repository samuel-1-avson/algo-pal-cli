//! Integration tests for `algopal sql`, TUI startup flags, and short CLI aliases.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::str::FromStr;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Price, Qty};
use ap_data::{Bar, HistoryStore};
use jiff::Timestamp;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_algopal");

fn temp_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "algopal-cli-sql-ergo/{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn algopal(root: &Path, args: &[&str]) -> Output {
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
        .env("ALGOPAL_LOG_DIR", root.join("logs"))
        .args(args);

    command.output().unwrap()
}

fn json_stdout(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(text.trim())
        .unwrap_or_else(|error| panic!("stdout is not one JSON object ({error}): {text}"))
}

#[test]
fn sql_command_queries_seeded_history_and_blocks_mutations() {
    let root = temp_root("sql-cmd");
    let history_root = root.join("data").join("history");
    let store = HistoryStore::new(&history_root);
    let bar = Bar {
        symbol: "BTC/USD".to_owned(),
        venue: ProviderId::Hyperliquid,
        timeframe: Timeframe::H1,
        open_time: Timestamp::from_millisecond(1_767_225_600_000).unwrap(),
        open: Price::from_str("90000").unwrap(),
        high: Price::from_str("90500").unwrap(),
        low: Price::from_str("89500").unwrap(),
        close: Price::from_str("90250").unwrap(),
        volume: Qty::from_str("22.5").unwrap(),
        trades: Some(12),
        received_at: Timestamp::from_millisecond(1_767_229_200_000).unwrap(),
    };
    store.append(&[bar]).unwrap();

    // Default inventory summary via `algopal sql --json`
    let inv = algopal(&root, &["--json", "sql"]);
    assert!(
        inv.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&inv.stderr)
    );
    let inv_json = json_stdout(&inv);
    assert_eq!(inv_json["status"], "ok");
    assert_eq!(inv_json["data"]["rowCount"], 1);

    // Custom SQL query via alias `query`
    let custom = algopal(
        &root,
        &[
            "--json",
            "query",
            "SELECT symbol, timeframe, close FROM bars WHERE close > 90000",
            "--limit",
            "10",
        ],
    );
    assert!(custom.status.success());
    let custom_json = json_stdout(&custom);
    assert_eq!(custom_json["data"]["rows"][0][0], "BTC/USD");

    // Read-only enforcement blocks DROP TABLE with non-zero exit
    let bad = algopal(&root, &["--json", "sql", "DROP TABLE candles"]);
    assert!(!bad.status.success());
    let bad_json = json_stdout(&bad);
    assert_eq!(bad_json["status"], "error");
}

#[test]
fn short_aliases_and_ergonomic_tui_flags_work() {
    let root = temp_root("aliases");

    for alias in ["q", "c", "ob", "bt", "strat", "sc", "ui", "live", "query"] {
        let out = algopal(&root, &[alias, "--help"]);
        assert!(
            out.status.success(),
            "alias `{alias} --help` failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let plain_mtf = algopal(&root, &["--plain", "--mtf", "-s", "BTC", "-p", "scalping"]);
    assert!(
        plain_mtf.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&plain_mtf.stderr)
    );
    let text = String::from_utf8_lossy(&plain_mtf.stdout);
    assert!(text.contains("Workspace: Markets"), "{text}");
    assert!(text.contains("Layout: Scalping"), "{text}");
}
