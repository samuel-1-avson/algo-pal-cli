//! Partitioned Parquet market history and the paged backfill helper.
//!
//! # Layout
//!
//! Closed bars are appended to hive-style partitions under the store root:
//!
//! ```text
//! <root>/venue=HYPERLIQUID/symbol=BTC-USD/timeframe=1h/year=2026/month=01/part-<id>.parquet
//! ```
//!
//! A bar that this machine folded from ticker quotes is stored apart from what
//! the venue reported, under `source=TICKER/` in front of the same path (see
//! [`BarSource`]). It is a sample of prices with no volume, so reads leave it out
//! unless they ask for it, a venue bar for the same minute always replaces it,
//! and a download resumes as if it were not there (AP-010).
//!
//! [`HistoryStore::new`] touches no filesystem entries. Directories appear only
//! when [`HistoryStore::append`] writes its first part. Each part is compressed
//! with ZSTD (the `parquet` crate's `zstd` feature is on in this workspace),
//! written to a temporary file in the destination directory, `fsync`ed, and
//! renamed into place, and an existing part file is never overwritten. One
//! append writes at most one part per `(venue, symbol, timeframe, month)`
//! partition.
//!
//! Parts are immutable once published: a retry appends a new part rather than
//! rewriting a partition file, so compaction into daily or monthly fragments
//! would have to replace published files and invalidate readers mid-query. The
//! append-only layout is therefore kept as is, and duplicate rows across parts
//! are removed by reads instead.
//!
//! Symbols are percent-encoded into a single path segment: everything outside
//! `[A-Za-z0-9._-]` becomes `%XX` with uppercase hex. The mapping is injective
//! (`%` itself is encoded), so `BTC/USD`, `^GSPC`, and `EUR/USD` cannot collide
//! or create nested directories. Empty symbols and symbols that could escape the
//! partition directory are rejected.
//!
//! # Exactness
//!
//! Prices and volumes are stored as `Utf8` decimal strings, never as floating
//! point. A `Decimal128` column is the obvious alternative, but it would need a
//! per-column scale and a conversion on both ends, while the string form keeps
//! the exact wire spelling (`0.10` stays `0.10`) and parses straight back into
//! [`ap_core::Price`]/[`ap_core::Qty`]. Timestamps are `Int64` Unix milliseconds, trade counts are
//! nullable `UInt32`, and everything else is `Utf8`.
//!
//! # Queries
//!
//! [`HistoryStore::query`] and [`HistoryStore::count`] read every part through
//! `DuckDB`'s `read_parquet`, filtering in SQL on symbol, timeframe, optional
//! venue, and the half-open `[start, end)` window. Reads are ordered by
//! `open_time_ms` and use `DISTINCT`, because appends may create duplicate rows
//! while readers must not see them. [`HistoryStore::series`] is the read for a
//! chart or a backtest: one venue, and one copy of each bar.
//! [`HistoryStore::page`] reads a piece of the same with a bound on the work.
//! [`HistoryStore::query_sql`] deduplicates by
//! bar identity instead, keeping the row with the greatest `received_at_ms` (see
//! `history_setup_sql`), so a bar re-ingested later cannot shadow the original.
//! A malformed stored row becomes a typed
//! [`HistoryError::MalformedRow`], never a silently skipped value.
//!
//! The glob is bound as a statement parameter, so no path text is concatenated
//! into SQL. Hive inference is switched off (`hive_partitioning = false`): the
//! `key=value` directories are a storage convention, and the columns inside each
//! file stay authoritative for venue, symbol, and timeframe.
//!
//! The store is research plumbing: paper and testnet only, no live trading, and
//! nothing here reads a wall clock for market state.
//!
//! # Modules
//!
//! The implementation is split into `writer` (the append-only write path),
//! `query` (the read path and the sandboxed SQL console), and `schema` (the
//! stored schema, its encodings, row decoding, and the read-only SQL policy).
//! Every public item is re-exported here, so `ap_data::history::*` paths are
//! unchanged.

#![allow(clippy::module_name_repetitions)]

mod compact;
mod query;
mod schema;
mod writer;

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ap_core::enums::{ProviderId, Timeframe};
use jiff::SignedDuration;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tokio::time::sleep;

use crate::source::{DataError, MarketDataSource};
use crate::types::{BackfillRequest, Bar};

use self::schema::validate_symbol;

pub use compact::{CompactionOptions, CompactionReport, DEFAULT_COMPACT_MIN_AGE};
pub use schema::validate_read_only_sql;

/// Maximum number of page requests one [`backfill_paged`] call will issue.
///
/// A request whose range needs more pages than this is rejected before the
/// first venue call, so a bad page size cannot turn into thousands of REST
/// requests. At one page per second the cap is roughly 17 minutes of paging.
pub const MAX_BACKFILL_PAGES: u64 = 1_024;

/// Default maximum row count returned by [`HistoryStore::query_sql`].
pub const DEFAULT_SQL_MAX_ROWS: usize = 200;

/// Hard upper bound on row count returned by [`HistoryStore::query_sql`].
pub const MAX_SQL_ROWS: usize = 2_000;

/// Default `DuckDB` memory cap (`memory_limit`) for [`HistoryStore::query_sql`], in MiB.
pub const DEFAULT_SQL_MAX_MEMORY_MB: u32 = 512;

/// Default `DuckDB` worker thread cap (`threads`) for [`HistoryStore::query_sql`].
pub const DEFAULT_SQL_THREADS: u16 = 2;

/// Default per-query time budget for [`HistoryStore::query_sql`], in milliseconds.
pub const DEFAULT_SQL_TIMEOUT_MS: u64 = 10_000;

/// Resource caps applied to every [`HistoryStore::query_sql`] and
/// [`HistoryStore::page`] connection.
///
/// The limits are set before any history data is bound and before the
/// connection is sealed (`lock_configuration = true`), so caller SQL can
/// neither raise them nor change them. A query that runs past `timeout_ms` is
/// interrupted and returns [`HistoryError::SqlTimeout`]; an allocation past
/// `max_memory_mb` fails with a `DuckDB` out-of-memory error. Spill space
/// (`max_temp_directory_size`) is bounded to four times `max_memory_mb`, so a
/// hostile query cannot fill the disk after it is pushed out of RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SqlLimits {
    /// Maximum memory in MiB (`SET memory_limit = '<n>MB'`). Spill space is
    /// bounded to four times this value (`max_temp_directory_size`).
    pub max_memory_mb: u32,
    /// Worker threads (`SET threads = <n>`).
    pub threads: u16,
    /// Time budget in milliseconds before the query is interrupted.
    pub timeout_ms: u64,
}

impl Default for SqlLimits {
    fn default() -> Self {
        Self {
            max_memory_mb: DEFAULT_SQL_MAX_MEMORY_MB,
            threads: DEFAULT_SQL_THREADS,
            timeout_ms: DEFAULT_SQL_TIMEOUT_MS,
        }
    }
}

/// Tabular output of a read-only SQL query over [`HistoryStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlTable {
    /// Column names in result projection order.
    pub columns: Vec<String>,
    /// String-formatted rows (NULL rendered as `"NULL"`).
    pub rows: Vec<Vec<String>>,
    /// True when the query produced more rows than `max_rows`.
    pub truncated: bool,
    /// Query execution time in milliseconds.
    pub elapsed_ms: u64,
}

/// The newest stored bar of one `(symbol, timeframe)` series.
///
/// Produced by [`HistoryStore::newest_opens`], which answers "how current is
/// every series the chart can draw" in a single pass over the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOpen {
    /// Canonical symbol exactly as stored.
    pub symbol: String,
    /// Timeframe of the series.
    pub timeframe: Timeframe,
    /// Open time of the newest stored bar.
    pub open_time: Timestamp,
}

/// One venue's closed bars, one per open time and oldest first.
///
/// Produced by [`HistoryStore::series`] and [`HistoryStore::page`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySeries {
    /// The venue every bar comes from.
    pub venue: ProviderId,
    /// The bars. Never empty.
    pub bars: Vec<Bar>,
}

/// The end of a series at which a page of [`HistoryStore::page`] begins. The bars
/// of a page are oldest first either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageEnd {
    /// The oldest bars of the window.
    Oldest,
    /// The newest bars of the window.
    Newest,
}

/// Where a stored bar came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BarSource {
    /// The venue reported the bar, or it was folded from the venue's trades.
    #[default]
    Venue,
    /// Folded on this machine from ticker quotes. The open, high, low and close
    /// are samples, and there is no volume and no trade count.
    Ticker,
}

/// Errors the history store returns.
///
/// Messages are safe to log: they carry a local path, a column name, or the
/// symbol, never credentials, tokens, or URLs.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HistoryError {
    /// A local file or directory operation failed.
    #[error("history store I/O failed for {path}: {source}")]
    Io {
        /// Path that failed. Local paths are not secret.
        path: PathBuf,
        /// Underlying operating-system error.
        #[source]
        source: io::Error,
    },
    /// A Parquet or Arrow encoding operation failed.
    #[error("history Parquet failure: {message}")]
    Parquet {
        /// Sanitized description of the encoding failure.
        message: String,
    },
    /// `DuckDB` could not run the query.
    #[error("history SQL failure: {message}")]
    Sql {
        /// Sanitized description of the `DuckDB` failure.
        message: String,
    },
    /// `DuckDB` interrupted a query that exceeded its time budget.
    #[error("history SQL query exceeded the {timeout_ms} ms time limit and was interrupted")]
    SqlTimeout {
        /// Time budget that was exceeded, in milliseconds.
        timeout_ms: u64,
    },
    /// The caller cancelled the query before it finished.
    #[error("history query cancelled by caller")]
    Cancelled,
    /// The query is not one the store can serve.
    #[error("invalid history query: {field}: {reason}")]
    InvalidQuery {
        /// Offending field, in `camelCase` as it appears in [`HistoryQuery`].
        field: &'static str,
        /// Why the value is rejected.
        reason: String,
    },
    /// The store root or a partition path is unusable.
    #[error("invalid history path: {reason}")]
    InvalidPath {
        /// Why the path is rejected.
        reason: String,
    },
    /// A stored row does not honor the schema contract.
    #[error("malformed history row: {field}: {reason}")]
    MalformedRow {
        /// Column that could not be decoded.
        field: &'static str,
        /// Why the value is rejected.
        reason: String,
    },
}

impl From<duckdb::Error> for HistoryError {
    fn from(error: duckdb::Error) -> Self {
        Self::Sql {
            message: error.to_string(),
        }
    }
}

impl From<parquet::errors::ParquetError> for HistoryError {
    fn from(error: parquet::errors::ParquetError) -> Self {
        Self::Parquet {
            message: error.to_string(),
        }
    }
}

impl From<arrow::error::ArrowError> for HistoryError {
    fn from(error: arrow::error::ArrowError) -> Self {
        Self::Parquet {
            message: error.to_string(),
        }
    }
}

/// Wraps an I/O failure with the path that failed.
fn io_error(path: &Path, source: io::Error) -> HistoryError {
    HistoryError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// One filter and ordering recipe for a read.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HistoryQuery {
    /// Internal Algo Pal symbol, for example `BTC/USD`.
    pub symbol: String,
    /// Restrict to one venue, or `None` for every venue in the store.
    pub venue: Option<ProviderId>,
    /// Bar interval to read.
    pub timeframe: Timeframe,
    /// Inclusive start of the range, in Unix milliseconds.
    pub start: Timestamp,
    /// Exclusive end of the range, in Unix milliseconds.
    pub end: Timestamp,
    /// Maximum number of bars to return, or `None` for all of them.
    ///
    /// `Some(0)` is valid and returns no bars.
    pub limit: Option<usize>,
    /// Whether a minute the venue never reported may be answered with a bar
    /// folded from ticker quotes ([`BarSource::Ticker`]).
    ///
    /// Right for a chart, which would otherwise show a hole. Wrong for research:
    /// the prices are samples and the volume is missing.
    pub ticker_built: bool,
}

impl HistoryQuery {
    /// Creates a query for `[start, end)` over one symbol and timeframe.
    #[must_use]
    pub fn new(
        symbol: impl Into<String>,
        timeframe: Timeframe,
        start: Timestamp,
        end: Timestamp,
    ) -> Self {
        Self {
            symbol: symbol.into(),
            venue: None,
            timeframe,
            start,
            end,
            limit: None,
            ticker_built: false,
        }
    }

    /// Also returns bars folded from ticker quotes where there is no venue bar.
    #[must_use]
    pub fn with_ticker_built(mut self) -> Self {
        self.ticker_built = true;
        self
    }

    /// Restricts the query to one venue.
    #[must_use]
    pub fn with_venue(mut self, venue: ProviderId) -> Self {
        self.venue = Some(venue);
        self
    }

    /// Caps the number of returned bars.
    #[must_use]
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Rejects a query the store cannot answer.
    fn validate(&self) -> Result<(), HistoryError> {
        validate_symbol(&self.symbol)?;
        if self.start >= self.end {
            return Err(HistoryError::InvalidQuery {
                field: "range",
                reason: "start must be before end".to_owned(),
            });
        }
        Ok(())
    }

    /// Reads the optional limit as the `i64` `DuckDB` binds.
    fn limit_bound(&self) -> Result<Option<i64>, HistoryError> {
        self.limit
            .map(|limit| {
                i64::try_from(limit).map_err(|_| HistoryError::InvalidQuery {
                    field: "limit",
                    reason: "does not fit in a 64-bit integer".to_owned(),
                })
            })
            .transpose()
    }
}

/// A partitioned Parquet store for closed bars.
///
/// Cloning is cheap: the store is a root path plus the SQL console's resource
/// caps, and all other state lives on disk.
#[derive(Debug, Clone)]
pub struct HistoryStore {
    /// Directory that holds the hive partitions.
    root: PathBuf,
    /// Resource caps applied to every [`HistoryStore::query_sql`] and
    /// [`HistoryStore::page`] connection.
    sql_limits: SqlLimits,
}

impl HistoryStore {
    /// Creates a store rooted at `root` without touching the filesystem.
    ///
    /// The SQL console starts with the default [`SqlLimits`].
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            sql_limits: SqlLimits::default(),
        }
    }

    /// Replaces the SQL console's resource caps (see [`SqlLimits`]).
    #[must_use]
    pub fn with_sql_limits(mut self, limits: SqlLimits) -> Self {
        self.sql_limits = limits;
        self
    }

    /// The SQL console's resource caps.
    #[must_use]
    pub const fn sql_limits(&self) -> SqlLimits {
        self.sql_limits
    }

    /// The store root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Rejects an empty or non-UTF-8 root before it reaches the filesystem.
    fn checked_root(&self) -> Result<&Path, HistoryError> {
        if self.root.as_os_str().is_empty() {
            return Err(HistoryError::InvalidPath {
                reason: "store root must not be empty".to_owned(),
            });
        }
        if self.root.to_string_lossy().contains('\0') {
            return Err(HistoryError::InvalidPath {
                reason: "store root must not contain a zero byte".to_owned(),
            });
        }
        Ok(&self.root)
    }

    /// The `DuckDB` `read_parquet` glob for every part, or `None` when the store
    /// has no data yet.
    ///
    /// The glob is `<absolute root>/**/*.parquet` with forward slashes. `DuckDB`
    /// gives glob characters in the root itself no escape hatch, so a root that
    /// contains `*`, `?`, or `[` is not supported.
    fn glob_pattern(&self) -> Result<Option<String>, HistoryError> {
        let root = self.checked_root()?;
        if !root.exists() {
            return Ok(None);
        }
        if !contains_parquet(root) {
            return Ok(None);
        }
        Ok(Some(format!("{}/**/*.parquet", glob_root(root)?)))
    }
}

/// The absolute path of `root` as a `DuckDB` glob begins with it.
fn glob_root(root: &Path) -> Result<String, HistoryError> {
    let absolute = std::path::absolute(root).map_err(|error| io_error(root, error))?;
    let text = absolute.to_str().ok_or_else(|| HistoryError::InvalidPath {
        reason: "store root is not valid UTF-8".to_owned(),
    })?;
    Ok(text.replace('\\', "/"))
}

/// Returns `true` when `directory` contains a Parquet file at any depth.
fn contains_parquet(directory: &Path) -> bool {
    let Ok(entries) = fs::read_dir(directory) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if contains_parquet(&path) {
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

/// Fetches `request` one page at a time and merges the results.
///
/// The half-open range is split into consecutive windows of `page`, requested in
/// order, with `min_interval` slept between windows (never before the first or
/// after the last). No page request extends past `request.end`. Bars are
/// deduplicated exactly, sorted by `open_time`, and truncated to
/// `request.max_bars` when it is set. Each page is requested without a per-page
/// cap, so the caller's cap cannot hide the earliest bars of a page. A page
/// smaller than one millisecond is rejected because the history contract is
/// millisecond based.
///
/// # Errors
///
/// Returns [`DataError::InvalidRequest`] when the request is invalid, when
/// `page` is not at least one millisecond, or when the range needs more than
/// [`MAX_BACKFILL_PAGES`] pages (checked before the first call); otherwise
/// propagates the source's error unchanged.
pub async fn backfill_paged(
    source: &dyn MarketDataSource,
    request: BackfillRequest,
    page: SignedDuration,
    min_interval: Duration,
) -> Result<Vec<Bar>, DataError> {
    request.validate()?;
    let page_ms = i64::try_from(page.as_millis())
        .ok()
        .filter(|millis| *millis > 0)
        .ok_or_else(|| DataError::InvalidRequest {
            field: "page",
            reason: "must be a positive number of milliseconds".to_owned(),
        })?;

    let start_ms = request.start.as_millisecond();
    let end_ms = request.end.as_millisecond();
    let span = end_ms
        .checked_sub(start_ms)
        .ok_or_else(|| DataError::InvalidRequest {
            field: "range",
            reason: "range is not representable".to_owned(),
        })?;
    let span = u64::try_from(span).map_err(|_| DataError::InvalidRequest {
        field: "range",
        reason: "range is not representable".to_owned(),
    })?;
    let page_width = u64::try_from(page_ms).map_err(|_| DataError::InvalidRequest {
        field: "page",
        reason: "page is not representable".to_owned(),
    })?;
    if span.div_ceil(page_width) > MAX_BACKFILL_PAGES {
        return Err(DataError::InvalidRequest {
            field: "page",
            reason: format!(
                "range needs more than the {MAX_BACKFILL_PAGES} pages this helper will request"
            ),
        });
    }

    let mut bars: Vec<Bar> = Vec::new();
    let mut seen: HashSet<Bar> = HashSet::new();
    let mut cursor = start_ms;
    while cursor < end_ms {
        let window_end = cursor.saturating_add(page_ms).min(end_ms);
        let page_request = BackfillRequest {
            symbol: request.symbol.clone(),
            timeframe: request.timeframe,
            start: page_instant(cursor)?,
            end: page_instant(window_end)?,
            // The caller's cap applies to the merged result, not to one page:
            // capping each request could hide the earliest bars of a page.
            max_bars: None,
        };
        for bar in source.backfill(&page_request).await? {
            if seen.insert(bar.clone()) {
                bars.push(bar);
            }
        }
        cursor = window_end;
        if cursor < end_ms && !min_interval.is_zero() {
            sleep(min_interval).await;
        }
    }

    bars.retain(|bar| bar.open_time >= request.start && bar.open_time < request.end);
    bars.sort_by(|left, right| {
        left.open_time
            .cmp(&right.open_time)
            .then_with(|| left.venue.cmp(&right.venue))
            .then_with(|| left.symbol.cmp(&right.symbol))
    });
    if let Some(max_bars) = request.max_bars {
        bars.truncate(max_bars);
    }
    Ok(bars)
}

/// Converts a page boundary back into a [`Timestamp`].
fn page_instant(millis: i64) -> Result<Timestamp, DataError> {
    Timestamp::from_millisecond(millis).map_err(|_| DataError::InvalidRequest {
        field: "range",
        reason: "page boundary is not a representable instant".to_owned(),
    })
}
