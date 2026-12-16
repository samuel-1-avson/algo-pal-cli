//! Partitioned Parquet compaction and retention (T-05 / B-64).
//!
//! Appends create one small `part-<pid>-<seq>.parquet` file per flush inside
//! each `(source, venue, symbol, timeframe, year, month)` directory. Over a
//! 24-hour tape session that produces thousands of small parts per day.
//!
//! [`HistoryStore::compact`] walks every leaf partition directory without
//! following symlinks, skips read-only files/directories (protecting read-only
//! golden fixtures), skips parts younger than [`CompactionOptions::min_age`]
//! (default 1 hour), and by default skips parts touching the current open UTC
//! day. Eligible parts in each partition are read, deduplicated using the same
//! identity rule as [`HistoryStore::query_sql`] (preferring venue bars over
//! legacy ticker rows and otherwise the greatest `received_at_ms`), optionally
//! filtered by [`CompactionOptions::retention_days`], and published as **one
//! ZSTD Parquet file per partition per UTC day**
//! (`compact-YYYY-MM-DD-<pid>-<seq>.parquet`).
//!
//! Every new daily file is written to a dot-prefixed `.tmp` sibling, `fsync`ed,
//! closed, and atomically renamed into place **before** any superseded source
//! part is unlinked. If writing any day fails, newly published files for that
//! partition are rolled back and every original source file stays untouched.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use arrow::array::{Array, ArrayRef, Int64Array, StringArray, UInt32Array};
use arrow::datatypes::SchemaRef;
use arrow::record_batch::RecordBatch;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};
use parquet::arrow::ArrowWriter;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde::{Deserialize, Serialize};

use super::schema::history_schema;
use super::writer::{publish_part, write_and_close, writer_properties};
use super::{HistoryError, HistoryStore, io_error};

/// Default minimum age of a part file before compaction will touch it (1 hour).
pub const DEFAULT_COMPACT_MIN_AGE: Duration = Duration::from_secs(3_600);

/// How many compacted names [`reserve_compact_path`] tries before giving up.
const COMPACT_NAME_ATTEMPTS: u64 = 64;

/// How many times [`remove_file_with_retry`] retries an unlink held up on Windows.
const UNLINK_ATTEMPTS: u32 = 5;

/// Backoff between Windows unlink retries.
const UNLINK_BACKOFF: Duration = Duration::from_millis(20);

/// Process-wide sequence keeping compacted file names unique.
static COMPACT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Policy controlling one [`HistoryStore::compact`] pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionOptions {
    /// Current clock instant used to determine today's UTC date and file ages.
    pub now: Timestamp,
    /// Skip any part modified more recently than `now - min_age`.
    pub min_age: Duration,
    /// Skip parts containing bars from `now`'s UTC date or later (active open day).
    pub skip_open_day: bool,
    /// Optional retention window in UTC days; bars strictly older than
    /// `today_utc - retention_days` are pruned.
    pub retention_days: Option<u32>,
    /// Compute the compaction plan without writing or removing any files.
    pub dry_run: bool,
}

impl CompactionOptions {
    /// Builds default compaction options for `now`:
    /// `min_age = 1 hour`, `skip_open_day = true`, no retention deletion, `dry_run = false`.
    #[must_use]
    pub const fn new(now: Timestamp) -> Self {
        Self {
            now,
            min_age: DEFAULT_COMPACT_MIN_AGE,
            skip_open_day: true,
            retention_days: None,
            dry_run: false,
        }
    }

    /// Sets the minimum file age required before a part is eligible.
    #[must_use]
    pub const fn with_min_age(mut self, min_age: Duration) -> Self {
        self.min_age = min_age;
        self
    }

    /// Controls whether parts touching today's UTC day are skipped.
    #[must_use]
    pub const fn with_skip_open_day(mut self, skip_open_day: bool) -> Self {
        self.skip_open_day = skip_open_day;
        self
    }

    /// Sets the retention window in UTC days.
    #[must_use]
    pub const fn with_retention_days(mut self, days: u32) -> Self {
        self.retention_days = Some(days);
        self
    }

    /// Enables or disables dry-run mode.
    #[must_use]
    pub const fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }
}

/// Summary of one [`HistoryStore::compact`] pass.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionReport {
    /// Leaf partition directories scanned.
    pub partitions_scanned: usize,
    /// Leaf partition directories compacted or pruned.
    pub partitions_compacted: usize,
    /// Source Parquet files merged and removed.
    pub files_merged: usize,
    /// New daily compacted Parquet files published.
    pub files_written: usize,
    /// Expired Parquet files removed solely by retention.
    pub files_pruned: usize,
    /// Deduplicated rows written to new daily files.
    pub rows_written: usize,
    /// Duplicate rows collapsed during merging.
    pub rows_deduplicated: usize,
    /// Rows dropped by retention.
    pub rows_pruned: usize,
    /// Total bytes of source files replaced or pruned.
    pub bytes_before: u64,
    /// Total bytes of newly written compacted files.
    pub bytes_after: u64,
    /// Source files skipped because they were younger than `min_age`.
    pub skipped_young: usize,
    /// Source files skipped because they contained bars from the active UTC day.
    pub skipped_open_day: usize,
    /// Source files skipped because a file or its partition directory is read-only.
    pub skipped_readonly: usize,
    /// Partitions already at 1 compacted file per day with nothing to rewrite.
    pub skipped_already_compact: usize,
}

/// One raw stored row, keeping exact decimal string spellings intact.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredRow {
    symbol: String,
    venue: String,
    timeframe: String,
    open_time_ms: i64,
    open: String,
    high: String,
    low: String,
    close: String,
    volume: String,
    trades: Option<u32>,
    received_at_ms: i64,
}

impl StoredRow {
    /// Matches the legacy ticker-row rule in `schema::rows_sql`: a one-minute
    /// row with no trade count and `"0"` volume from Kraken, Hyperliquid, or
    /// Coinbase.
    fn is_legacy_ticker(&self) -> bool {
        self.trades.is_none()
            && self.volume == "0"
            && self.timeframe == "1m"
            && matches!(self.venue.as_str(), "KRAKEN" | "HYPERLIQUID" | "COINBASE")
    }

    /// Deduplication key matching `history_setup_sql`.
    fn dedup_key(&self) -> (String, String, String, i64) {
        (
            self.symbol.clone(),
            self.venue.clone(),
            self.timeframe.clone(),
            self.open_time_ms,
        )
    }

    /// True when `self` should replace `existing` for the same dedup key.
    fn supersedes(&self, existing: &Self) -> bool {
        match (self.is_legacy_ticker(), existing.is_legacy_ticker()) {
            (false, true) => true,
            (true, false) => false,
            _ => self.received_at_ms > existing.received_at_ms,
        }
    }
}

/// Metadata of one candidate Parquet file in a partition directory.
struct CandidateFile {
    path: PathBuf,
    size: u64,
    compacted_date: Option<Date>,
}

impl HistoryStore {
    /// Compacts aged Parquet parts into one deduplicated file per partition per
    /// completed UTC day, optionally pruning bars older than `retention_days`.
    ///
    /// # Errors
    ///
    /// Returns [`HistoryError`] when the store root is invalid or an eligible
    /// part cannot be read, written, or removed.
    pub fn compact(&self, options: &CompactionOptions) -> Result<CompactionReport, HistoryError> {
        let root = self.checked_root()?;
        if !root.exists() {
            emit_compaction_done(&CompactionReport::default(), options.dry_run);
            return Ok(CompactionReport::default());
        }

        let today_utc = options.now.to_zoned(TimeZone::UTC).date();
        let cutoff_date = options
            .retention_days
            .map(|days| retention_cutoff(today_utc, days));
        let now_system = SystemTime::from(options.now);

        let mut partitions = Vec::new();
        collect_partition_dirs(root, &mut partitions)?;
        partitions.sort();

        let mut report = CompactionReport::default();
        for dir in partitions {
            compact_partition(
                root,
                &dir,
                options,
                today_utc,
                cutoff_date,
                now_system,
                &mut report,
            )?;
        }

        emit_compaction_done(&report, options.dry_run);
        Ok(report)
    }
}

/// Emits the `data.compaction_done` structured log event (T-05 observability).
fn emit_compaction_done(report: &CompactionReport, dry_run: bool) {
    tracing::info!(
        event = "data.compaction_done",
        partitions_scanned = report.partitions_scanned,
        partitions_compacted = report.partitions_compacted,
        files_merged = report.files_merged,
        files_written = report.files_written,
        files_pruned = report.files_pruned,
        rows_written = report.rows_written,
        rows_deduplicated = report.rows_deduplicated,
        rows_pruned = report.rows_pruned,
        bytes_before = report.bytes_before,
        bytes_after = report.bytes_after,
        skipped_young = report.skipped_young,
        skipped_open_day = report.skipped_open_day,
        skipped_readonly = report.skipped_readonly,
        skipped_already_compact = report.skipped_already_compact,
        dry_run,
        "data.compaction_done"
    );
}

/// Computes `today_utc - days`, saturating at [`Date::MIN`].
fn retention_cutoff(today_utc: Date, days: u32) -> Date {
    today_utc
        .checked_sub(Span::new().days(i64::from(days)))
        .unwrap_or(Date::MIN)
}

/// Walks `dir` without following symlinks and records every directory that
/// directly holds at least one non-hidden `.parquet` file.
fn collect_partition_dirs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), HistoryError> {
    let entries = fs::read_dir(dir).map_err(|error| io_error(dir, error))?;
    let mut has_parquet = false;
    let mut subdirs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| io_error(dir, error))?;
        let file_type = entry
            .file_type()
            .map_err(|error| io_error(&entry.path(), error))?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            subdirs.push(path);
        } else if file_type.is_file() && is_visible_parquet(&path) {
            has_parquet = true;
        }
    }
    if has_parquet {
        out.push(dir.to_path_buf());
    }
    for subdir in subdirs {
        collect_partition_dirs(&subdir, out)?;
    }
    Ok(())
}

/// True for a visible `.parquet` file (ignores dot-prefixed `.tmp` siblings).
fn is_visible_parquet(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    !name.starts_with('.')
        && path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("parquet"))
}

/// Parses `YYYY-MM-DD` from a `compact-YYYY-MM-DD-<rest>.parquet` file name.
fn parse_compacted_date(path: &Path) -> Option<Date> {
    let name = path.file_name()?.to_str()?;
    let rest = name.strip_prefix("compact-")?;
    let rest = rest.strip_suffix(".parquet")?;
    let date_part = rest.get(..10)?;
    if rest.as_bytes().get(10).is_none_or(|b| *b != b'-') {
        return None;
    }
    date_part.parse::<Date>().ok()
}

/// Returns `true` when `path` is marked read-only by the OS.
fn is_readonly(path: &Path) -> Result<bool, HistoryError> {
    let meta = fs::metadata(path).map_err(|error| io_error(path, error))?;
    Ok(meta.permissions().readonly())
}

/// Partition candidates split into merge inputs, direct prunes, and untouched files.
struct PartitionSelection {
    sources: Vec<CandidateFile>,
    raw_rows: Vec<StoredRow>,
    direct_pruned: usize,
    direct_pruned_bytes: u64,
    untouched_compacted: usize,
}

/// Deduplicated rows grouped by UTC calendar day alongside pruning counts.
struct GroupedDays {
    by_day: BTreeMap<Date, Vec<StoredRow>>,
    rows_deduplicated: usize,
    rows_pruned: usize,
}

/// Compacts one leaf partition directory.
fn compact_partition(
    root: &Path,
    dir: &Path,
    options: &CompactionOptions,
    today_utc: Date,
    cutoff_date: Option<Date>,
    now_system: SystemTime,
    report: &mut CompactionReport,
) -> Result<(), HistoryError> {
    let Some(candidates) = collect_eligible_candidates(dir, options, now_system, report)? else {
        return Ok(());
    };
    if candidates.is_empty() {
        return Ok(());
    }

    let selection = select_partition_sources(candidates, options, today_utc, cutoff_date, report)?;

    if selection.sources.is_empty() {
        if selection.direct_pruned > 0 {
            report.partitions_compacted += 1;
            report.files_pruned += selection.direct_pruned;
            report.bytes_before += selection.direct_pruned_bytes;
            if !options.dry_run {
                prune_empty_ancestors(root, dir);
            }
        } else if selection.untouched_compacted > 0 {
            report.skipped_already_compact += 1;
        }
        return Ok(());
    }

    let grouped = dedup_and_group_by_day(selection.raw_rows, cutoff_date)?;
    let bytes_before: u64 = selection.direct_pruned_bytes
        + selection
            .sources
            .iter()
            .map(|source| source.size)
            .sum::<u64>();
    let rows_written: usize = grouped.by_day.values().map(Vec::len).sum();
    let files_written = grouped.by_day.len();

    let bytes_after = if options.dry_run {
        0
    } else {
        publish_and_unlink(
            root,
            dir,
            &grouped.by_day,
            &selection.sources,
            selection.untouched_compacted,
        )?
    };

    report.partitions_compacted += 1;
    report.files_pruned += selection.direct_pruned;
    if files_written == 0 {
        report.files_pruned += selection.sources.len();
    } else {
        report.files_merged += selection.sources.len();
    }
    report.files_written += files_written;
    report.rows_written += rows_written;
    report.rows_deduplicated += grouped.rows_deduplicated;
    report.rows_pruned += grouped.rows_pruned;
    report.bytes_before += bytes_before;
    report.bytes_after += bytes_after;
    Ok(())
}

/// Scans `dir` for aged, writable `.parquet` files. Returns `Ok(None)` when the
/// directory is empty or read-only (protecting read-only golden fixtures).
fn collect_eligible_candidates(
    dir: &Path,
    options: &CompactionOptions,
    now_system: SystemTime,
    report: &mut CompactionReport,
) -> Result<Option<Vec<CandidateFile>>, HistoryError> {
    let files = list_visible_parquet(dir)?;
    if files.is_empty() {
        return Ok(None);
    }
    report.partitions_scanned += 1;

    if is_readonly(dir)? {
        report.skipped_readonly += files.len();
        return Ok(None);
    }

    let total_files = files.len();
    let mut candidates = Vec::with_capacity(total_files);
    for path in files {
        let meta = fs::metadata(&path).map_err(|error| io_error(&path, error))?;
        if meta.permissions().readonly() {
            report.skipped_readonly += total_files;
            return Ok(None);
        }
        if !options.min_age.is_zero() {
            let modified = meta.modified().map_err(|error| io_error(&path, error))?;
            let is_young = match now_system.duration_since(modified) {
                Ok(age) => age < options.min_age,
                Err(_) => true,
            };
            if is_young {
                report.skipped_young += 1;
                continue;
            }
        }
        candidates.push(CandidateFile {
            compacted_date: parse_compacted_date(&path),
            size: meta.len(),
            path,
        });
    }
    Ok(Some(candidates))
}

/// Splits candidate parts into merge sources, direct retention prunes, and
/// untouched already-compacted daily files so unaffected days are never re-read.
fn select_partition_sources(
    candidates: Vec<CandidateFile>,
    options: &CompactionOptions,
    today_utc: Date,
    cutoff_date: Option<Date>,
    report: &mut CompactionReport,
) -> Result<PartitionSelection, HistoryError> {
    let mut compacted_by_date: BTreeMap<Date, Vec<CandidateFile>> = BTreeMap::new();
    let mut uncompacted: Vec<CandidateFile> = Vec::new();
    for candidate in candidates {
        if let Some(date) = candidate.compacted_date {
            compacted_by_date.entry(date).or_default().push(candidate);
        } else {
            uncompacted.push(candidate);
        }
    }

    let mut sources: Vec<CandidateFile> = Vec::new();
    let mut raw_rows: Vec<StoredRow> = Vec::new();
    let mut affected_dates: HashSet<Date> = HashSet::new();
    for candidate in uncompacted {
        let rows = read_parquet_rows(&candidate.path)?;
        if options.skip_open_day && touches_open_day(&rows, today_utc)? {
            report.skipped_open_day += 1;
            continue;
        }
        for row in &rows {
            affected_dates.insert(utc_date_of_ms(row.open_time_ms)?);
        }
        sources.push(candidate);
        raw_rows.extend(rows);
    }

    let mut direct_pruned = 0usize;
    let mut direct_pruned_bytes = 0u64;
    let mut untouched_compacted = 0usize;
    for (date, group) in compacted_by_date {
        if options.skip_open_day && date >= today_utc {
            report.skipped_open_day += group.len();
            continue;
        }
        if cutoff_date.is_some_and(|cutoff| date < cutoff) {
            for file in group {
                if !options.dry_run {
                    remove_file_with_retry(&file.path)
                        .map_err(|error| io_error(&file.path, error))?;
                }
                direct_pruned += 1;
                direct_pruned_bytes += file.size;
            }
            continue;
        }
        if group.len() > 1 || affected_dates.contains(&date) {
            for file in group {
                let rows = read_parquet_rows(&file.path)?;
                sources.push(file);
                raw_rows.extend(rows);
            }
        } else {
            untouched_compacted += group.len();
        }
    }

    Ok(PartitionSelection {
        sources,
        raw_rows,
        direct_pruned,
        direct_pruned_bytes,
        untouched_compacted,
    })
}

/// Deduplicates `raw_rows`, filters out rows older than `cutoff_date`, and
/// groups the surviving rows by UTC date in deterministic order.
fn dedup_and_group_by_day(
    raw_rows: Vec<StoredRow>,
    cutoff_date: Option<Date>,
) -> Result<GroupedDays, HistoryError> {
    let total_input_rows = raw_rows.len();
    let mut deduped: HashMap<(String, String, String, i64), StoredRow> =
        HashMap::with_capacity(total_input_rows);
    for row in raw_rows {
        let key = row.dedup_key();
        match deduped.get(&key) {
            Some(existing) if !row.supersedes(existing) => {}
            _ => {
                deduped.insert(key, row);
            }
        }
    }
    let rows_deduplicated = total_input_rows.saturating_sub(deduped.len());

    let mut by_day: BTreeMap<Date, Vec<StoredRow>> = BTreeMap::new();
    let mut rows_pruned = 0usize;
    for row in deduped.into_values() {
        let date = utc_date_of_ms(row.open_time_ms)?;
        if cutoff_date.is_some_and(|cutoff| date < cutoff) {
            rows_pruned += 1;
            continue;
        }
        by_day.entry(date).or_default().push(row);
    }

    for rows in by_day.values_mut() {
        rows.sort_by(|left, right| {
            left.open_time_ms
                .cmp(&right.open_time_ms)
                .then_with(|| left.symbol.cmp(&right.symbol))
                .then_with(|| left.venue.cmp(&right.venue))
                .then_with(|| left.timeframe.cmp(&right.timeframe))
                .then_with(|| left.received_at_ms.cmp(&right.received_at_ms))
        });
    }
    Ok(GroupedDays {
        by_day,
        rows_deduplicated,
        rows_pruned,
    })
}

/// Atomically publishes every new daily compacted file before unlinking any
/// superseded source file. Rolls back newly published files if any day fails.
fn publish_and_unlink(
    root: &Path,
    dir: &Path,
    by_day: &BTreeMap<Date, Vec<StoredRow>>,
    sources: &[CandidateFile],
    untouched_compacted: usize,
) -> Result<u64, HistoryError> {
    let mut published: Vec<PathBuf> = Vec::with_capacity(by_day.len());
    let mut bytes_after = 0u64;
    for (date, rows) in by_day {
        match write_compacted_day(dir, *date, rows) {
            Ok((path, written_bytes)) => {
                published.push(path);
                bytes_after += written_bytes;
            }
            Err(error) => {
                for rollback_path in &published {
                    let _ = remove_file_with_retry(rollback_path);
                }
                return Err(error);
            }
        }
    }

    for source in sources {
        remove_file_with_retry(&source.path).map_err(|error| io_error(&source.path, error))?;
    }

    if by_day.is_empty() && untouched_compacted == 0 {
        prune_empty_ancestors(root, dir);
    }
    Ok(bytes_after)
}

/// Lists all visible `.parquet` files directly inside `dir`, sorted by path.
fn list_visible_parquet(dir: &Path) -> Result<Vec<PathBuf>, HistoryError> {
    let entries = fs::read_dir(dir).map_err(|error| io_error(dir, error))?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| io_error(dir, error))?;
        let file_type = entry
            .file_type()
            .map_err(|error| io_error(&entry.path(), error))?;
        if file_type.is_symlink() || !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        if is_visible_parquet(&path) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Returns `true` if any row in `rows` has an `open_time_ms` on or after `today_utc`.
fn touches_open_day(rows: &[StoredRow], today_utc: Date) -> Result<bool, HistoryError> {
    for row in rows {
        if utc_date_of_ms(row.open_time_ms)? >= today_utc {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Converts a Unix-millisecond timestamp into its UTC calendar date.
fn utc_date_of_ms(millis: i64) -> Result<Date, HistoryError> {
    let ts = Timestamp::from_millisecond(millis).map_err(|error| HistoryError::MalformedRow {
        field: "open_time_ms",
        reason: format!("{millis} is not a representable timestamp: {error}"),
    })?;
    Ok(ts.to_zoned(TimeZone::UTC).date())
}

/// Reads every row from one Parquet part using the Arrow reader, preserving
/// exact decimal string spellings.
fn read_parquet_rows(path: &Path) -> Result<Vec<StoredRow>, HistoryError> {
    let file = File::open(path).map_err(|error| io_error(path, error))?;
    let reader = ParquetRecordBatchReaderBuilder::try_new(file)?.build()?;
    let mut rows = Vec::new();
    for batch_result in reader {
        let batch = batch_result?;
        extract_batch_rows(&batch, &mut rows)?;
    }
    Ok(rows)
}

/// Extracts all 11 columns from one `RecordBatch` into [`StoredRow`] values.
fn extract_batch_rows(batch: &RecordBatch, out: &mut Vec<StoredRow>) -> Result<(), HistoryError> {
    let symbols = string_col(batch, "symbol")?;
    let venues = string_col(batch, "venue")?;
    let timeframes = string_col(batch, "timeframe")?;
    let open_times = int64_col(batch, "open_time_ms")?;
    let opens = string_col(batch, "open")?;
    let highs = string_col(batch, "high")?;
    let lows = string_col(batch, "low")?;
    let closes = string_col(batch, "close")?;
    let volumes = string_col(batch, "volume")?;
    let trades = uint32_col(batch, "trades")?;
    let received = int64_col(batch, "received_at_ms")?;

    out.reserve(batch.num_rows());
    for row in 0..batch.num_rows() {
        out.push(StoredRow {
            symbol: non_null_str(symbols, row, "symbol")?.to_owned(),
            venue: non_null_str(venues, row, "venue")?.to_owned(),
            timeframe: non_null_str(timeframes, row, "timeframe")?.to_owned(),
            open_time_ms: non_null_i64(open_times, row, "open_time_ms")?,
            open: non_null_str(opens, row, "open")?.to_owned(),
            high: non_null_str(highs, row, "high")?.to_owned(),
            low: non_null_str(lows, row, "low")?.to_owned(),
            close: non_null_str(closes, row, "close")?.to_owned(),
            volume: non_null_str(volumes, row, "volume")?.to_owned(),
            trades: if trades.is_null(row) {
                None
            } else {
                Some(trades.value(row))
            },
            received_at_ms: non_null_i64(received, row, "received_at_ms")?,
        });
    }
    Ok(())
}

fn string_col<'a>(
    batch: &'a RecordBatch,
    name: &'static str,
) -> Result<&'a StringArray, HistoryError> {
    let column = batch
        .column_by_name(name)
        .ok_or_else(|| HistoryError::MalformedRow {
            field: name,
            reason: "column missing from Parquet part".to_owned(),
        })?;
    column
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| HistoryError::MalformedRow {
            field: name,
            reason: "column is not Utf8".to_owned(),
        })
}

fn int64_col<'a>(
    batch: &'a RecordBatch,
    name: &'static str,
) -> Result<&'a Int64Array, HistoryError> {
    let column = batch
        .column_by_name(name)
        .ok_or_else(|| HistoryError::MalformedRow {
            field: name,
            reason: "column missing from Parquet part".to_owned(),
        })?;
    column
        .as_any()
        .downcast_ref::<Int64Array>()
        .ok_or_else(|| HistoryError::MalformedRow {
            field: name,
            reason: "column is not Int64".to_owned(),
        })
}

fn uint32_col<'a>(
    batch: &'a RecordBatch,
    name: &'static str,
) -> Result<&'a UInt32Array, HistoryError> {
    let column = batch
        .column_by_name(name)
        .ok_or_else(|| HistoryError::MalformedRow {
            field: name,
            reason: "column missing from Parquet part".to_owned(),
        })?;
    column
        .as_any()
        .downcast_ref::<UInt32Array>()
        .ok_or_else(|| HistoryError::MalformedRow {
            field: name,
            reason: "column is not UInt32".to_owned(),
        })
}

fn non_null_str<'a>(
    array: &'a StringArray,
    row: usize,
    field: &'static str,
) -> Result<&'a str, HistoryError> {
    if array.is_null(row) {
        return Err(HistoryError::MalformedRow {
            field,
            reason: "unexpected null value".to_owned(),
        });
    }
    Ok(array.value(row))
}

fn non_null_i64(array: &Int64Array, row: usize, field: &'static str) -> Result<i64, HistoryError> {
    if array.is_null(row) {
        return Err(HistoryError::MalformedRow {
            field,
            reason: "unexpected null value".to_owned(),
        });
    }
    Ok(array.value(row))
}

/// Builds a `RecordBatch` directly from [`StoredRow`]s without altering decimal strings.
fn batch_from_rows(schema: &SchemaRef, rows: &[StoredRow]) -> Result<RecordBatch, HistoryError> {
    let mut symbols = Vec::with_capacity(rows.len());
    let mut venues = Vec::with_capacity(rows.len());
    let mut timeframes = Vec::with_capacity(rows.len());
    let mut open_times = Vec::with_capacity(rows.len());
    let mut opens = Vec::with_capacity(rows.len());
    let mut highs = Vec::with_capacity(rows.len());
    let mut lows = Vec::with_capacity(rows.len());
    let mut closes = Vec::with_capacity(rows.len());
    let mut volumes = Vec::with_capacity(rows.len());
    let mut trades = Vec::with_capacity(rows.len());
    let mut received = Vec::with_capacity(rows.len());

    for row in rows {
        symbols.push(row.symbol.as_str());
        venues.push(row.venue.as_str());
        timeframes.push(row.timeframe.as_str());
        open_times.push(row.open_time_ms);
        opens.push(row.open.as_str());
        highs.push(row.high.as_str());
        lows.push(row.low.as_str());
        closes.push(row.close.as_str());
        volumes.push(row.volume.as_str());
        trades.push(row.trades);
        received.push(row.received_at_ms);
    }

    let columns: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from(symbols)),
        Arc::new(StringArray::from(venues)),
        Arc::new(StringArray::from(timeframes)),
        Arc::new(Int64Array::from(open_times)),
        Arc::new(StringArray::from(opens)),
        Arc::new(StringArray::from(highs)),
        Arc::new(StringArray::from(lows)),
        Arc::new(StringArray::from(closes)),
        Arc::new(StringArray::from(volumes)),
        Arc::new(UInt32Array::from(trades)),
        Arc::new(Int64Array::from(received)),
    ];
    RecordBatch::try_new(Arc::clone(schema), columns).map_err(HistoryError::from)
}

/// Writes one daily compacted Parquet file atomically (`.tmp` -> `sync_all` -> rename).
fn write_compacted_day(
    directory: &Path,
    date: Date,
    rows: &[StoredRow],
) -> Result<(PathBuf, u64), HistoryError> {
    let schema = history_schema();
    let batch = batch_from_rows(&schema, rows)?;
    let (temporary, final_path) = reserve_compact_path(directory, date)?;

    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| io_error(&temporary, error))?;
    let writer = match ArrowWriter::try_new(file, schema, Some(writer_properties())) {
        Ok(writer) => writer,
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            return Err(HistoryError::from(error));
        }
    };
    let file = match write_and_close(writer, &batch) {
        Ok(file) => file,
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
    };
    if let Err(error) = file.sync_all() {
        drop(file);
        let _ = fs::remove_file(&temporary);
        return Err(io_error(&temporary, error));
    }
    let written_bytes = file.metadata().map_or(0, |meta| meta.len());
    // Close before rename so Windows never rejects the rename on an open handle.
    drop(file);
    if let Err(error) = publish_part(&temporary, &final_path) {
        let _ = fs::remove_file(&temporary);
        return Err(io_error(&final_path, error));
    }
    Ok((final_path, written_bytes))
}

/// Reserves a unique `compact-YYYY-MM-DD-<pid>-<seq>.parquet` path and temp sibling.
fn reserve_compact_path(directory: &Path, date: Date) -> Result<(PathBuf, PathBuf), HistoryError> {
    let pid = std::process::id();
    let date_label = format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day());
    for _ in 0..COMPACT_NAME_ATTEMPTS {
        let sequence = COMPACT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let name = format!("compact-{date_label}-{pid}-{sequence:012}.parquet");
        let final_path = directory.join(&name);
        if final_path.exists() {
            continue;
        }
        let temporary = directory.join(format!(".{name}.tmp"));
        if temporary.exists() {
            continue;
        }
        return Ok((temporary, final_path));
    }
    Err(HistoryError::InvalidPath {
        reason: format!(
            "could not reserve a unique compacted file name in {}",
            directory.display()
        ),
    })
}

/// Unlinks `path`, retrying briefly when Windows AV/OneDrive holds a handle.
fn remove_file_with_retry(path: &Path) -> io::Result<()> {
    let mut last_error = match fs::remove_file(path) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => error,
    };
    for _ in 0..UNLINK_ATTEMPTS {
        std::thread::sleep(UNLINK_BACKOFF);
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

/// Best-effort removal of empty hive directories beneath `root` after retention
/// pruning removes the last file in a month/year directory.
fn prune_empty_ancestors(root: &Path, leaf: &Path) {
    let mut current = Some(leaf);
    while let Some(dir) = current {
        if dir == root {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}
