//! Integration tests for `HistoryStore::compact` (T-05 / B-64).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Price, Qty};
use ap_data::Bar;
use ap_data::history::{
    BarSource, CompactionOptions, DEFAULT_COMPACT_MIN_AGE, HistoryQuery, HistoryStore,
};
use jiff::Timestamp;

/// `2026-12-14T00:00:00Z` in Unix milliseconds.
const DAY_14_MS: i64 = 1_797_206_400_000;
const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
const MINUTE_MS: i64 = 60_000;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ap-data-compact-{}-{unique}-{label}",
            std::process::id()
        ));
        let _ = remove_tree_writable(&path);
        fs::create_dir_all(&path).expect("temp dir creatable");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = remove_tree_writable(&self.path);
    }
}

/// Clears read-only bits before removing a temp tree (required on Windows).
fn remove_tree_writable(root: &Path) -> std::io::Result<()> {
    if !root.exists() {
        return Ok(());
    }
    clear_readonly_recursive(root);
    fs::remove_dir_all(root)
}

#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly_recursive(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            clear_readonly_recursive(&entry.path());
        }
    }
}

fn instant(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).expect("valid timestamp")
}

fn make_bar(symbol: &str, open_ms: i64, close: &str, received_ms: i64) -> Bar {
    Bar {
        symbol: symbol.to_owned(),
        venue: ProviderId::Hyperliquid,
        timeframe: Timeframe::M1,
        open_time: instant(open_ms),
        open: Price::try_from("95000.10").unwrap(),
        high: Price::try_from("95100.50").unwrap(),
        low: Price::try_from("94900.00").unwrap(),
        close: Price::try_from(close).unwrap(),
        volume: Qty::try_from("12.3450").unwrap(),
        trades: Some(42),
        received_at: instant(received_ms),
    }
}

fn collect_parquet_files(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                walk(&path, out);
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("parquet"))
            {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out.sort();
    out
}

#[test]
fn compact_merges_multiple_parts_into_one_file_per_partition_per_day_and_preserves_exact_rows() {
    let dir = TempDir::new("merge-daily");
    let store = HistoryStore::new(dir.path());

    // 4 separate appends on Dec 14 (including a duplicate bar with newer received_at)
    // and 2 separate appends on Dec 15.
    store
        .append(&[
            make_bar("BTC/USD", DAY_14_MS, "95010.10", DAY_14_MS + MINUTE_MS),
            make_bar(
                "BTC/USD",
                DAY_14_MS + MINUTE_MS,
                "95020.20",
                DAY_14_MS + 2 * MINUTE_MS,
            ),
        ])
        .unwrap();
    store
        .append(&[
            // Duplicate of minute 1 with a newer received_at and updated close.
            make_bar(
                "BTC/USD",
                DAY_14_MS + MINUTE_MS,
                "95025.25",
                DAY_14_MS + 5 * MINUTE_MS,
            ),
        ])
        .unwrap();
    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS + HOUR_MS,
            "95030.30",
            DAY_14_MS + HOUR_MS + MINUTE_MS,
        )])
        .unwrap();
    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS + 2 * HOUR_MS,
            "95040.40",
            DAY_14_MS + 2 * HOUR_MS + MINUTE_MS,
        )])
        .unwrap();

    let day_15 = DAY_14_MS + DAY_MS;
    store
        .append(&[make_bar("BTC/USD", day_15, "96000.00", day_15 + MINUTE_MS)])
        .unwrap();
    store
        .append(&[make_bar(
            "BTC/USD",
            day_15 + HOUR_MS,
            "96100.00",
            day_15 + HOUR_MS + MINUTE_MS,
        )])
        .unwrap();

    assert_eq!(collect_parquet_files(dir.path()).len(), 6);

    // Compact on Dec 16 with min_age = 0 so newly created test files are eligible.
    let now = instant(DAY_14_MS + 2 * DAY_MS + 6 * HOUR_MS);
    let options = CompactionOptions::new(now).with_min_age(Duration::ZERO);
    let report = store.compact(&options).unwrap();

    assert_eq!(report.partitions_scanned, 1);
    assert_eq!(report.partitions_compacted, 1);
    assert_eq!(report.files_merged, 6);
    assert_eq!(report.files_written, 2);
    assert_eq!(report.rows_written, 6);
    assert_eq!(report.rows_deduplicated, 1);

    let files = collect_parquet_files(dir.path());
    assert_eq!(files.len(), 2, "expected 1 compacted file per UTC day");
    let names: Vec<String> = files
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().any(|n| n.starts_with("compact-2026-12-14-")));
    assert!(names.iter().any(|n| n.starts_with("compact-2026-12-15-")));

    // Query returns exact deduplicated rows with newer received_at winning.
    let query = HistoryQuery::new(
        "BTC/USD",
        Timeframe::M1,
        instant(DAY_14_MS),
        instant(DAY_14_MS + 3 * DAY_MS),
    );
    let bars = store.query(&query).unwrap();
    assert_eq!(bars.len(), 6);
    assert_eq!(bars[0].open.to_string(), "95000.10");
    assert_eq!(bars[0].volume.to_string(), "12.3450");
    assert_eq!(bars[1].close.to_string(), "95025.25");
    assert_eq!(bars[4].close.to_string(), "96000.00");
    assert_eq!(bars[5].close.to_string(), "96100.00");
}

#[test]
fn compact_is_idempotent_on_second_run() {
    let dir = TempDir::new("idempotent");
    let store = HistoryStore::new(dir.path());

    store
        .append(&[make_bar(
            "ETH/USD",
            DAY_14_MS,
            "3200.00",
            DAY_14_MS + MINUTE_MS,
        )])
        .unwrap();
    store
        .append(&[make_bar(
            "ETH/USD",
            DAY_14_MS + HOUR_MS,
            "3210.00",
            DAY_14_MS + HOUR_MS + MINUTE_MS,
        )])
        .unwrap();

    let now = instant(DAY_14_MS + 2 * DAY_MS);
    let options = CompactionOptions::new(now).with_min_age(Duration::ZERO);
    let first = store.compact(&options).unwrap();
    assert_eq!(first.files_merged, 2);
    assert_eq!(first.files_written, 1);

    let files_after_first = collect_parquet_files(dir.path());
    let second = store.compact(&options).unwrap();
    assert_eq!(second.partitions_compacted, 0);
    assert_eq!(second.files_merged, 0);
    assert_eq!(second.files_written, 0);
    assert_eq!(second.skipped_already_compact, 1);
    assert_eq!(collect_parquet_files(dir.path()), files_after_first);
}

#[test]
fn compact_skips_young_parts_within_min_age() {
    let dir = TempDir::new("min-age");
    let store = HistoryStore::new(dir.path());

    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS,
            "95010.00",
            DAY_14_MS + MINUTE_MS,
        )])
        .unwrap();
    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS + HOUR_MS,
            "95020.00",
            DAY_14_MS + HOUR_MS + MINUTE_MS,
        )])
        .unwrap();

    // Use real wall time so the just-written files are younger than DEFAULT_COMPACT_MIN_AGE (1h).
    let now_wall = Timestamp::now();
    let default_opts = CompactionOptions::new(now_wall);
    assert_eq!(default_opts.min_age, DEFAULT_COMPACT_MIN_AGE);
    let first = store.compact(&default_opts).unwrap();
    assert_eq!(first.skipped_young, 2);
    assert_eq!(first.files_merged, 0);
    assert_eq!(collect_parquet_files(dir.path()).len(), 2);

    // Advance `now` by 2 hours past the files' mtime (and well past DAY_14_MS): now eligible.
    let later = now_wall
        .checked_add(jiff::SignedDuration::from_hours(2))
        .unwrap();
    let second = store.compact(&CompactionOptions::new(later)).unwrap();
    assert_eq!(second.skipped_young, 0);
    assert_eq!(second.files_merged, 2);
    assert_eq!(second.files_written, 1);
}

#[test]
fn compact_skips_active_open_utc_day_by_default() {
    let dir = TempDir::new("open-day");
    let store = HistoryStore::new(dir.path());

    let day_15 = DAY_14_MS + DAY_MS;
    // Two parts from yesterday (Dec 14) and two parts from today (Dec 15).
    store
        .append(&[make_bar(
            "SOL/USD",
            DAY_14_MS,
            "180.00",
            DAY_14_MS + MINUTE_MS,
        )])
        .unwrap();
    store
        .append(&[make_bar(
            "SOL/USD",
            DAY_14_MS + HOUR_MS,
            "181.00",
            DAY_14_MS + HOUR_MS + MINUTE_MS,
        )])
        .unwrap();
    store
        .append(&[make_bar("SOL/USD", day_15, "185.00", day_15 + MINUTE_MS)])
        .unwrap();
    store
        .append(&[make_bar(
            "SOL/USD",
            day_15 + HOUR_MS,
            "186.00",
            day_15 + HOUR_MS + MINUTE_MS,
        )])
        .unwrap();

    // Compact while Dec 15 is still the active UTC day.
    let now_dec_15 = instant(day_15 + 12 * HOUR_MS);
    let options = CompactionOptions::new(now_dec_15).with_min_age(Duration::ZERO);
    let report = store.compact(&options).unwrap();
    assert_eq!(report.files_merged, 2);
    assert_eq!(report.files_written, 1);
    assert_eq!(report.skipped_open_day, 2);
    // 1 compacted file for Dec 14 + 2 untouched parts for Dec 15.
    assert_eq!(collect_parquet_files(dir.path()).len(), 3);

    // Explicitly opting into compacting today merges Dec 15 as well.
    let report_all = store.compact(&options.with_skip_open_day(false)).unwrap();
    assert_eq!(report_all.files_merged, 2);
    assert_eq!(report_all.files_written, 1);
    assert_eq!(collect_parquet_files(dir.path()).len(), 2);
}

#[test]
fn compact_retention_prunes_bars_and_files_older_than_cutoff() {
    let dir = TempDir::new("retention");
    let store = HistoryStore::new(dir.path());

    // Dec 1, Dec 10, and Dec 14.
    let day_01 = DAY_14_MS - 13 * DAY_MS;
    let day_10 = DAY_14_MS - 4 * DAY_MS;
    store
        .append(&[make_bar("BTC/USD", day_01, "90000.00", day_01 + MINUTE_MS)])
        .unwrap();
    store
        .append(&[make_bar("BTC/USD", day_10, "93000.00", day_10 + MINUTE_MS)])
        .unwrap();
    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS,
            "95000.00",
            DAY_14_MS + MINUTE_MS,
        )])
        .unwrap();

    // On Dec 15 with retention_days = 7 (cutoff = Dec 8), Dec 1 is pruned.
    let dec_15 = instant(DAY_14_MS + DAY_MS + 6 * HOUR_MS);
    let first = store
        .compact(
            &CompactionOptions::new(dec_15)
                .with_min_age(Duration::ZERO)
                .with_retention_days(7),
        )
        .unwrap();
    assert_eq!(first.rows_pruned, 1);
    assert_eq!(first.files_written, 2);

    let bars = store
        .query(&HistoryQuery::new(
            "BTC/USD",
            Timeframe::M1,
            instant(day_01),
            instant(DAY_14_MS + 2 * DAY_MS),
        ))
        .unwrap();
    assert_eq!(bars.len(), 2);
    assert_eq!(bars[0].open_time, instant(day_10));
    assert_eq!(bars[1].open_time, instant(DAY_14_MS));

    // On Dec 20 with retention_days = 7 (cutoff = Dec 13), already-compacted Dec 10 is pruned directly.
    let dec_20 = instant(DAY_14_MS + 6 * DAY_MS);
    let second = store
        .compact(
            &CompactionOptions::new(dec_20)
                .with_min_age(Duration::ZERO)
                .with_retention_days(7),
        )
        .unwrap();
    assert_eq!(second.files_pruned, 1);
    assert_eq!(collect_parquet_files(dir.path()).len(), 1);
}

#[test]
fn compact_never_mutates_readonly_files() {
    let dir = TempDir::new("readonly-fixture");
    let store = HistoryStore::new(dir.path());

    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS,
            "95010.00",
            DAY_14_MS + MINUTE_MS,
        )])
        .unwrap();
    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS + HOUR_MS,
            "95020.00",
            DAY_14_MS + HOUR_MS + MINUTE_MS,
        )])
        .unwrap();

    let files = collect_parquet_files(dir.path());
    assert_eq!(files.len(), 2);
    let original_bytes = fs::read(&files[0]).unwrap();

    let mut perms = fs::metadata(&files[0]).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&files[0], perms).unwrap();

    let now = instant(DAY_14_MS + 2 * DAY_MS);
    let report = store
        .compact(&CompactionOptions::new(now).with_min_age(Duration::ZERO))
        .unwrap();
    assert_eq!(report.partitions_compacted, 0);
    assert_eq!(report.files_merged, 0);
    assert!(report.skipped_readonly >= 1);
    assert_eq!(collect_parquet_files(dir.path()), files);
    assert_eq!(fs::read(&files[0]).unwrap(), original_bytes);
}

#[test]
fn compact_keeps_ticker_and_venue_sources_isolated() {
    let dir = TempDir::new("source-isolation");
    let store = HistoryStore::new(dir.path());

    store
        .append_from(
            BarSource::Venue,
            &[make_bar(
                "BTC/USD",
                DAY_14_MS,
                "95010.00",
                DAY_14_MS + MINUTE_MS,
            )],
        )
        .unwrap();
    store
        .append_from(
            BarSource::Venue,
            &[make_bar(
                "BTC/USD",
                DAY_14_MS + HOUR_MS,
                "95020.00",
                DAY_14_MS + HOUR_MS + MINUTE_MS,
            )],
        )
        .unwrap();
    store
        .append_from(
            BarSource::Ticker,
            &[make_bar(
                "BTC/USD",
                DAY_14_MS + 2 * HOUR_MS,
                "95030.00",
                DAY_14_MS + 2 * HOUR_MS + MINUTE_MS,
            )],
        )
        .unwrap();
    store
        .append_from(
            BarSource::Ticker,
            &[make_bar(
                "BTC/USD",
                DAY_14_MS + 3 * HOUR_MS,
                "95040.00",
                DAY_14_MS + 3 * HOUR_MS + MINUTE_MS,
            )],
        )
        .unwrap();

    let now = instant(DAY_14_MS + 2 * DAY_MS);
    let report = store
        .compact(&CompactionOptions::new(now).with_min_age(Duration::ZERO))
        .unwrap();
    assert_eq!(report.partitions_compacted, 2);
    assert_eq!(report.files_merged, 4);
    assert_eq!(report.files_written, 2);

    let base_query = HistoryQuery::new(
        "BTC/USD",
        Timeframe::M1,
        instant(DAY_14_MS),
        instant(DAY_14_MS + DAY_MS),
    );
    assert_eq!(store.query(&base_query).unwrap().len(), 2);
    assert_eq!(
        store.query(&base_query.with_ticker_built()).unwrap().len(),
        4
    );
}

#[test]
fn compact_dry_run_reports_changes_without_modifying_disk() {
    let dir = TempDir::new("dry-run");
    let store = HistoryStore::new(dir.path());

    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS,
            "95010.00",
            DAY_14_MS + MINUTE_MS,
        )])
        .unwrap();
    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS + HOUR_MS,
            "95020.00",
            DAY_14_MS + HOUR_MS + MINUTE_MS,
        )])
        .unwrap();
    let before = collect_parquet_files(dir.path());

    let now = instant(DAY_14_MS + 2 * DAY_MS);
    let report = store
        .compact(
            &CompactionOptions::new(now)
                .with_min_age(Duration::ZERO)
                .with_dry_run(true),
        )
        .unwrap();
    assert_eq!(report.partitions_compacted, 1);
    assert_eq!(report.files_merged, 2);
    assert_eq!(report.files_written, 1);
    assert_eq!(collect_parquet_files(dir.path()), before);
}

#[test]
fn compact_handles_late_backfill_part_into_already_compacted_day() {
    let dir = TempDir::new("late-backfill");
    let store = HistoryStore::new(dir.path());

    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS,
            "95010.00",
            DAY_14_MS + MINUTE_MS,
        )])
        .unwrap();
    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS + HOUR_MS,
            "95020.00",
            DAY_14_MS + HOUR_MS + MINUTE_MS,
        )])
        .unwrap();

    let now = instant(DAY_14_MS + 2 * DAY_MS);
    let opts = CompactionOptions::new(now).with_min_age(Duration::ZERO);
    store.compact(&opts).unwrap();
    assert_eq!(collect_parquet_files(dir.path()).len(), 1);

    // Late backfill arrives for the same day.
    store
        .append(&[make_bar(
            "BTC/USD",
            DAY_14_MS + 2 * HOUR_MS,
            "95030.00",
            DAY_14_MS + 2 * HOUR_MS + MINUTE_MS,
        )])
        .unwrap();
    assert_eq!(collect_parquet_files(dir.path()).len(), 2);

    let report = store.compact(&opts).unwrap();
    assert_eq!(report.files_merged, 2);
    assert_eq!(report.files_written, 1);
    assert_eq!(report.rows_written, 3);
    assert_eq!(collect_parquet_files(dir.path()).len(), 1);

    let bars = store
        .query(&HistoryQuery::new(
            "BTC/USD",
            Timeframe::M1,
            instant(DAY_14_MS),
            instant(DAY_14_MS + DAY_MS),
        ))
        .unwrap();
    assert_eq!(bars.len(), 3);
}
