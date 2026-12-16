//! CLI integration tests for `algopal data compact` (T-05 / B-64).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Price, Qty};
use ap_data::{Bar, HistoryStore};
use jiff::Timestamp;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// `2026-12-10T00:00:00Z` in Unix milliseconds (safely in the past relative to
/// any test run after 2026-12-11).
const PAST_DAY_MS: i64 = 1_796_860_800_000;
const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
const MINUTE_MS: i64 = 60_000;

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-data-compact-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("history")).unwrap();
        Self { root }
    }

    fn history_dir(&self) -> PathBuf {
        self.root.join("history")
    }

    fn run(&self, args: &[&str]) -> Output {
        let inherited: Vec<OsString> = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_string_lossy().starts_with("ALGOPAL_"))
            .collect();
        let mut command = Command::new(BIN);
        for key in inherited {
            command.env_remove(key);
        }
        command
            .env("ALGOPAL_CONFIG_DIR", self.root.join("config"))
            .env("ALGOPAL_DATA_DIR", self.root.join("data"))
            .env("ALGOPAL_CACHE_DIR", self.root.join("cache"))
            .env("ALGOPAL_LOG_DIR", self.root.join("logs"))
            .env("ALGOPAL_HISTORY_DIR", self.history_dir())
            .args(args);
        command.output().unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn bar(open_ms: i64, close: &str) -> Bar {
    Bar {
        symbol: "BTC/USD".to_owned(),
        venue: ProviderId::Hyperliquid,
        timeframe: Timeframe::M1,
        open_time: Timestamp::from_millisecond(open_ms).unwrap(),
        open: Price::try_from("95000.00").unwrap(),
        high: Price::try_from("95100.00").unwrap(),
        low: Price::try_from("94900.00").unwrap(),
        close: Price::try_from(close).unwrap(),
        volume: Qty::try_from("5.0").unwrap(),
        trades: Some(10),
        received_at: Timestamp::from_millisecond(open_ms + MINUTE_MS).unwrap(),
    }
}

fn count_parquet_files(root: &Path) -> usize {
    fn walk(dir: &Path, count: &mut usize) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                walk(&path, count);
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("parquet"))
            {
                *count += 1;
            }
        }
    }
    let mut count = 0usize;
    walk(root, &mut count);
    count
}

fn parse_json(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(text.trim())
        .unwrap_or_else(|error| panic!("invalid JSON stdout ({error}): {text}"))
}

#[test]
fn data_compact_cli_merges_parts_and_supports_dry_run_and_retention() {
    let sandbox = Sandbox::new("cli-compact");
    let store = HistoryStore::new(sandbox.history_dir());

    // 3 parts on a completed past day, plus 1 much older part (year 2024) for retention.
    let old_2024 = 1_704_067_200_000_i64; // 2024-01-01T00:00:00Z
    store.append(&[bar(old_2024, "42000.00")]).unwrap();
    store.append(&[bar(PAST_DAY_MS, "95010.00")]).unwrap();
    store
        .append(&[bar(PAST_DAY_MS + HOUR_MS, "95020.00")])
        .unwrap();
    store
        .append(&[bar(PAST_DAY_MS + 2 * HOUR_MS, "95030.00")])
        .unwrap();
    assert_eq!(count_parquet_files(&sandbox.history_dir()), 4);

    // Default min-age is 3600s, so freshly written parts are skipped safely.
    let young = sandbox.run(&["--json", "data", "compact"]);
    assert!(
        young.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&young.stderr)
    );
    let young_json = parse_json(&young);
    assert_eq!(young_json["data"]["report"]["skippedYoung"], 4);
    assert_eq!(young_json["data"]["report"]["filesMerged"], 0);
    assert_eq!(count_parquet_files(&sandbox.history_dir()), 4);

    // Dry run with --min-age 0 and --retention-days 365 reports plan without modifying disk.
    let dry = sandbox.run(&[
        "--json",
        "data",
        "compact",
        "--min-age",
        "0",
        "--retention-days",
        "365",
        "--dry-run",
    ]);
    assert!(
        dry.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_json = parse_json(&dry);
    assert_eq!(dry_json["data"]["dryRun"], true);
    assert_eq!(dry_json["data"]["report"]["filesMerged"], 3);
    assert_eq!(dry_json["data"]["report"]["filesPruned"], 1);
    assert_eq!(dry_json["data"]["report"]["filesWritten"], 1);
    assert_eq!(count_parquet_files(&sandbox.history_dir()), 4);

    // Live compaction merges the 3 parts into 1 daily file and prunes 2024.
    let live = sandbox.run(&[
        "--json",
        "data",
        "compact",
        "--min-age",
        "0",
        "--retention-days",
        "365",
    ]);
    assert!(
        live.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&live.stderr)
    );
    let live_json = parse_json(&live);
    assert_eq!(live_json["data"]["report"]["filesMerged"], 3);
    assert_eq!(live_json["data"]["report"]["filesPruned"], 1);
    assert_eq!(live_json["data"]["report"]["filesWritten"], 1);
    assert_eq!(count_parquet_files(&sandbox.history_dir()), 1);

    // Second run is a no-op (already compact).
    let again = sandbox.run(&["--json", "data", "compact", "--min-age", "0"]);
    assert!(again.status.success());
    let again_json = parse_json(&again);
    assert_eq!(again_json["data"]["report"]["filesMerged"], 0);
    assert_eq!(again_json["data"]["report"]["skippedAlreadyCompact"], 1);
}

#[test]
fn data_compact_cli_skips_today_unless_include_today_is_passed() {
    let sandbox = Sandbox::new("cli-open-day");
    let store = HistoryStore::new(sandbox.history_dir());

    let now_ms = Timestamp::now().as_millisecond();
    // Floor to the current UTC hour so both bars fall on today's UTC date.
    let today_base = (now_ms / DAY_MS) * DAY_MS;
    store.append(&[bar(today_base, "96000.00")]).unwrap();
    store
        .append(&[bar(today_base + MINUTE_MS, "96010.00")])
        .unwrap();
    assert_eq!(count_parquet_files(&sandbox.history_dir()), 2);

    let skipped = sandbox.run(&["--json", "data", "compact", "--min-age", "0"]);
    assert!(skipped.status.success());
    let skipped_json = parse_json(&skipped);
    assert_eq!(skipped_json["data"]["report"]["skippedOpenDay"], 2);
    assert_eq!(count_parquet_files(&sandbox.history_dir()), 2);

    let included = sandbox.run(&[
        "--json",
        "data",
        "compact",
        "--min-age",
        "0",
        "--include-today",
    ]);
    assert!(included.status.success());
    let included_json = parse_json(&included);
    assert_eq!(included_json["data"]["report"]["filesMerged"], 2);
    assert_eq!(included_json["data"]["report"]["filesWritten"], 1);
    assert_eq!(count_parquet_files(&sandbox.history_dir()), 1);
}
