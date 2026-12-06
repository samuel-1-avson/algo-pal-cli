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
//! [`HistoryStore::new`] touches no filesystem entries. Directories appear only
//! when [`HistoryStore::append`] writes its first part. Each part is written to a
//! temporary file in the destination directory and renamed into place, and an
//! existing part file is never overwritten. One append writes at most one part
//! per `(venue, symbol, timeframe, month)` partition.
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
//! [`Price`]/[`Qty`]. Timestamps are `Int64` Unix milliseconds, trade counts are
//! nullable `UInt32`, and everything else is `Utf8`.
//!
//! # Queries
//!
//! [`HistoryStore::query`] and [`HistoryStore::count`] read every part through
//! `DuckDB`'s `read_parquet`, filtering in SQL on symbol, timeframe, optional
//! venue, and the half-open `[start, end)` window. Reads are ordered by
//! `open_time_ms` and use `DISTINCT`, because appends may create duplicate rows
//! while readers must not see them. A malformed stored row becomes a typed
//! [`HistoryError::MalformedRow`], never a silently skipped value.
//!
//! The glob is bound as a statement parameter, so no path text is concatenated
//! into SQL. Hive inference is switched off (`hive_partitioning = false`): the
//! `key=value` directories are a storage convention, and the columns inside each
//! file stay authoritative for venue, symbol, and timeframe.
//!
//! The store is research plumbing: paper and testnet only, no live trading, and
//! nothing here reads a wall clock for market state.

#![allow(clippy::module_name_repetitions)]

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ap_core::Price;
use ap_core::Qty;
use ap_core::enums::{ProviderId, Timeframe};
use arrow::array::{ArrayRef, Int64Array, StringArray, UInt32Array};
use arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use arrow::record_batch::RecordBatch;
use duckdb::Connection;
use duckdb::types::ToSql;
use jiff::SignedDuration;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use parquet::arrow::ArrowWriter;
use serde_json::Value;
use tokio::time::sleep;

use crate::source::{DataError, MarketDataSource};
use crate::types::{BackfillRequest, Bar};

/// Maximum number of page requests one [`backfill_paged`] call will issue.
///
/// A request whose range needs more pages than this is rejected before the
/// first venue call, so a bad page size cannot turn into thousands of REST
/// requests. At one page per second the cap is roughly 17 minutes of paging.
pub const MAX_BACKFILL_PAGES: u64 = 1_024;

/// Columns selected from every Parquet part, in schema order.
const SELECT_COLUMNS: &str = "symbol, venue, timeframe, open_time_ms, open, high, low, close, \
     volume, trades, received_at_ms";

/// Characters that stay verbatim in a sanitized symbol.
const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";

/// How many part names [`reserve_part_path`] tries before giving up.
const PART_NAME_ATTEMPTS: u64 = 64;

/// Process-wide sequence that keeps part file names unique.
static PART_SEQUENCE: AtomicU64 = AtomicU64::new(0);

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
        }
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
/// Cloning is cheap: the store is only a root path and all state lives on disk.
#[derive(Debug, Clone)]
pub struct HistoryStore {
    /// Directory that holds the hive partitions.
    root: PathBuf,
}

impl HistoryStore {
    /// Creates a store rooted at `root` without touching the filesystem.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The store root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Appends `bars` and returns the number of rows written.
    ///
    /// Bars are grouped into `(venue, symbol, timeframe, year, month)`
    /// partitions from `open_time` in UTC. Directories are created here, one
    /// temporary Parquet file per partition is written, and each is renamed to
    /// its final `part-<id>.parquet` name. Duplicate rows across appends are
    /// kept on disk and removed by reads.
    ///
    /// # Errors
    ///
    /// Returns [`HistoryError::InvalidQuery`] for an unusable symbol,
    /// [`HistoryError::InvalidPath`] for an empty root, and
    /// [`HistoryError::Io`] / [`HistoryError::Parquet`] when a directory, part,
    /// or batch cannot be written.
    pub fn append(&self, bars: &[Bar]) -> Result<usize, HistoryError> {
        if bars.is_empty() {
            return Ok(0);
        }
        self.checked_root()?;

        let mut partitions: BTreeMap<PartitionKey, Vec<&Bar>> = BTreeMap::new();
        for bar in bars {
            partitions
                .entry(PartitionKey::for_bar(bar)?)
                .or_default()
                .push(bar);
        }

        let mut written = 0;
        for (key, mut rows) in partitions {
            rows.sort_by_key(|bar| {
                (
                    bar.open_time.as_millisecond(),
                    bar.received_at.as_millisecond(),
                )
            });
            let directory = self.partition_dir(&key);
            fs::create_dir_all(&directory).map_err(|error| io_error(&directory, error))?;
            written += write_partition(&directory, &rows)?;
        }
        Ok(written)
    }

    /// Reads the bars matching `query`, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`HistoryError::InvalidQuery`] for an empty or invalid symbol or
    /// a reversed range, [`HistoryError::InvalidPath`] when the root cannot be
    /// resolved, [`HistoryError::Sql`] when `DuckDB` rejects the read, and
    /// [`HistoryError::MalformedRow`] when a stored row breaks the schema.
    pub fn query(&self, query: &HistoryQuery) -> Result<Vec<Bar>, HistoryError> {
        let Some(plan) = QueryPlan::for_query(self, query, true)? else {
            return Ok(Vec::new());
        };
        let mut sql = format!(
            "SELECT DISTINCT {SELECT_COLUMNS} FROM read_parquet(?, hive_partitioning = false) WHERE {} ORDER BY open_time_ms ASC",
            plan.where_clause()
        );
        if plan.limit.is_some() {
            sql.push_str(" LIMIT ?");
        }

        let connection = Connection::open_in_memory()?;
        let mut statement = connection.prepare(&sql)?;
        let bars = statement
            .query_and_then(plan.params().as_slice(), row_to_bar)?
            .collect::<Result<Vec<Bar>, HistoryError>>()?;
        Ok(bars)
    }

    /// Counts the distinct bars matching `query` without loading them.
    ///
    /// The count uses the same filters as [`HistoryStore::query`] but ignores
    /// `limit`.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`HistoryStore::query`].
    pub fn count(&self, query: &HistoryQuery) -> Result<usize, HistoryError> {
        let Some(plan) = QueryPlan::for_query(self, query, false)? else {
            return Ok(0);
        };
        let sql = format!(
            "SELECT COUNT(*) FROM (SELECT DISTINCT {SELECT_COLUMNS} FROM read_parquet(?, hive_partitioning = false) WHERE {}) AS history_rows",
            plan.where_clause()
        );

        let connection = Connection::open_in_memory()?;
        let mut statement = connection.prepare(&sql)?;
        let total =
            statement.query_row(plan.params().as_slice(), |row| row.get::<usize, i64>(0))?;
        usize::try_from(total).map_err(|_| HistoryError::MalformedRow {
            field: "count",
            reason: "row count is negative or does not fit in usize".to_owned(),
        })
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

    /// The hive directory for one partition.
    fn partition_dir(&self, key: &PartitionKey) -> PathBuf {
        self.root
            .join(format!("venue={}", key.venue))
            .join(format!("symbol={}", key.symbol))
            .join(format!("timeframe={}", key.timeframe))
            .join(format!("year={:04}", key.year))
            .join(format!("month={:02}", key.month))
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
        let absolute = std::path::absolute(root).map_err(|error| io_error(root, error))?;
        if !contains_parquet(&absolute) {
            return Ok(None);
        }
        let text = absolute.to_str().ok_or_else(|| HistoryError::InvalidPath {
            reason: "store root is not valid UTF-8".to_owned(),
        })?;
        Ok(Some(format!("{}/**/*.parquet", text.replace('\\', "/"))))
    }
}

/// One hive partition address.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PartitionKey {
    /// Venue wire name, for example `HYPERLIQUID`.
    venue: String,
    /// Sanitized symbol, safe as one path segment.
    symbol: String,
    /// Timeframe wire name, for example `1h`.
    timeframe: String,
    /// UTC year of the bar open.
    year: i16,
    /// UTC month of the bar open, `1..=12`.
    month: i8,
}

impl PartitionKey {
    /// Derives the partition from a bar's venue, symbol, timeframe, and open
    /// time in UTC.
    fn for_bar(bar: &Bar) -> Result<Self, HistoryError> {
        let local = bar.open_time.to_zoned(TimeZone::UTC);
        Ok(Self {
            venue: venue_wire(bar.venue)?,
            symbol: sanitize_symbol(&bar.symbol)?,
            timeframe: timeframe_wire(bar.timeframe)?,
            year: local.year(),
            month: local.month(),
        })
    }
}

/// A resolved read: the Parquet glob plus every SQL parameter.
struct QueryPlan {
    /// Glob passed to `read_parquet`.
    pattern: String,
    /// Symbol filter.
    symbol: String,
    /// Timeframe filter, in wire form.
    timeframe: String,
    /// Inclusive lower bound, in Unix milliseconds.
    start_ms: i64,
    /// Exclusive upper bound, in Unix milliseconds.
    end_ms: i64,
    /// Optional venue filter, in wire form.
    venue: Option<String>,
    /// Optional row limit, already range-checked.
    limit: Option<i64>,
}

impl QueryPlan {
    /// Builds a plan, or `None` when the store holds no Parquet files at all.
    fn for_query(
        store: &HistoryStore,
        query: &HistoryQuery,
        include_limit: bool,
    ) -> Result<Option<Self>, HistoryError> {
        query.validate()?;
        let Some(pattern) = store.glob_pattern()? else {
            return Ok(None);
        };
        Ok(Some(Self {
            pattern,
            symbol: query.symbol.clone(),
            timeframe: timeframe_wire(query.timeframe)?,
            start_ms: query.start.as_millisecond(),
            end_ms: query.end.as_millisecond(),
            venue: query.venue.map(venue_wire).transpose()?,
            limit: if include_limit {
                query.limit_bound()?
            } else {
                None
            },
        }))
    }

    /// The `WHERE` clause; `?` order matches [`QueryPlan::params`].
    fn where_clause(&self) -> &'static str {
        if self.venue.is_some() {
            "symbol = ? AND timeframe = ? AND open_time_ms >= ? AND open_time_ms < ? AND venue = ?"
        } else {
            "symbol = ? AND timeframe = ? AND open_time_ms >= ? AND open_time_ms < ?"
        }
    }

    /// Positional parameters, in the order the placeholders appear.
    fn params(&self) -> Vec<&dyn ToSql> {
        let mut params: Vec<&dyn ToSql> = vec![
            &self.pattern,
            &self.symbol,
            &self.timeframe,
            &self.start_ms,
            &self.end_ms,
        ];
        if let Some(venue) = &self.venue {
            params.push(venue);
        }
        if let Some(limit) = &self.limit {
            params.push(limit);
        }
        params
    }
}

/// The Parquet schema of one part.
///
/// Prices and volumes are `Utf8` on purpose; see the module documentation.
fn history_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("symbol", DataType::Utf8, false),
        Field::new("venue", DataType::Utf8, false),
        Field::new("timeframe", DataType::Utf8, false),
        Field::new("open_time_ms", DataType::Int64, false),
        Field::new("open", DataType::Utf8, false),
        Field::new("high", DataType::Utf8, false),
        Field::new("low", DataType::Utf8, false),
        Field::new("close", DataType::Utf8, false),
        Field::new("volume", DataType::Utf8, false),
        Field::new("trades", DataType::UInt32, true),
        Field::new("received_at_ms", DataType::Int64, false),
    ]))
}

/// Validates a symbol before it is written or queried.
///
/// Symbols may contain `/`, `^`, `=` and spaces; those are encoded, not
/// rejected. Only values that cannot name one partition are refused.
fn validate_symbol(symbol: &str) -> Result<(), HistoryError> {
    if symbol.trim().is_empty() {
        return Err(HistoryError::InvalidQuery {
            field: "symbol",
            reason: "must not be empty".to_owned(),
        });
    }
    if symbol.contains('\0') {
        return Err(HistoryError::InvalidQuery {
            field: "symbol",
            reason: "must not contain a zero byte".to_owned(),
        });
    }
    if symbol == "." || symbol == ".." || symbol.split(['/', '\\']).any(|part| part == "..") {
        return Err(HistoryError::InvalidQuery {
            field: "symbol",
            reason: "must not contain a path-traversal segment".to_owned(),
        });
    }
    Ok(())
}

/// Encodes a symbol as one filesystem-safe path segment.
///
/// Everything outside `[A-Za-z0-9._-]` becomes `%XX`. Because `%` is itself
/// encoded, two different symbols can never map to the same segment.
fn sanitize_symbol(symbol: &str) -> Result<String, HistoryError> {
    validate_symbol(symbol)?;
    let mut encoded = String::with_capacity(symbol.len());
    for byte in symbol.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-' => {
                encoded.push(char::from(byte));
            }
            _ => {
                encoded.push('%');
                encoded.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
                encoded.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
            }
        }
    }
    Ok(encoded)
}

/// The serde wire name of a venue, for example `HYPERLIQUID`.
fn venue_wire(venue: ProviderId) -> Result<String, HistoryError> {
    let value = serde_json::to_value(venue).map_err(|error| HistoryError::InvalidPath {
        reason: format!("venue {venue:?} has no wire name: {error}"),
    })?;
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| HistoryError::InvalidPath {
            reason: format!("venue {venue:?} is not a string on the wire"),
        })
}

/// Parses a venue wire name back into a [`ProviderId`].
fn venue_from_wire(raw: &str) -> Result<ProviderId, HistoryError> {
    serde_json::from_value::<ProviderId>(Value::String(raw.to_owned())).map_err(|error| {
        HistoryError::MalformedRow {
            field: "venue",
            reason: format!("{raw:?} is not a known venue: {error}"),
        }
    })
}

/// The serde wire name of a timeframe, for example `1h`.
fn timeframe_wire(timeframe: Timeframe) -> Result<String, HistoryError> {
    let value = serde_json::to_value(timeframe).map_err(|error| HistoryError::InvalidPath {
        reason: format!("timeframe {timeframe:?} has no wire name: {error}"),
    })?;
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| HistoryError::InvalidPath {
            reason: format!("timeframe {timeframe:?} is not a string on the wire"),
        })
}

/// Parses a timeframe wire name back into a [`Timeframe`].
fn timeframe_from_wire(raw: &str) -> Result<Timeframe, HistoryError> {
    serde_json::from_value::<Timeframe>(Value::String(raw.to_owned())).map_err(|error| {
        HistoryError::MalformedRow {
            field: "timeframe",
            reason: format!("{raw:?} is not a known timeframe: {error}"),
        }
    })
}

/// Builds the one `RecordBatch` a partition part holds.
fn record_batch(schema: &SchemaRef, bars: &[&Bar]) -> Result<RecordBatch, HistoryError> {
    let mut symbols = Vec::with_capacity(bars.len());
    let mut venues = Vec::with_capacity(bars.len());
    let mut timeframes = Vec::with_capacity(bars.len());
    let mut open_times = Vec::with_capacity(bars.len());
    let mut opens = Vec::with_capacity(bars.len());
    let mut highs = Vec::with_capacity(bars.len());
    let mut lows = Vec::with_capacity(bars.len());
    let mut closes = Vec::with_capacity(bars.len());
    let mut volumes = Vec::with_capacity(bars.len());
    let mut trades = Vec::with_capacity(bars.len());
    let mut received = Vec::with_capacity(bars.len());

    for bar in bars {
        symbols.push(bar.symbol.clone());
        venues.push(venue_wire(bar.venue)?);
        timeframes.push(timeframe_wire(bar.timeframe)?);
        open_times.push(bar.open_time.as_millisecond());
        opens.push(bar.open.to_string());
        highs.push(bar.high.to_string());
        lows.push(bar.low.to_string());
        closes.push(bar.close.to_string());
        volumes.push(bar.volume.to_string());
        trades.push(bar.trades);
        received.push(bar.received_at.as_millisecond());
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

/// Writes one partition part: temp file first, then an atomic rename.
fn write_partition(directory: &Path, bars: &[&Bar]) -> Result<usize, HistoryError> {
    let schema = history_schema();
    let batch = record_batch(&schema, bars)?;
    let (temporary, part) = reserve_part_path(directory)?;

    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| io_error(&temporary, error))?;
    let writer = ArrowWriter::try_new(file, schema, None)?;
    if let Err(error) = write_and_close(writer, &batch) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temporary, &part) {
        let _ = fs::remove_file(&temporary);
        return Err(io_error(&part, error));
    }
    Ok(bars.len())
}

/// Writes the batch and closes the Parquet writer.
fn write_and_close(mut writer: ArrowWriter<File>, batch: &RecordBatch) -> Result<(), HistoryError> {
    writer.write(batch)?;
    writer.close()?;
    Ok(())
}

/// Reserves a unique part name and its temporary sibling.
///
/// The process-wide sequence makes collisions within one process impossible;
/// the existence checks make a collision with a leftover file harmless. An
/// existing part file is never reused.
fn reserve_part_path(directory: &Path) -> Result<(PathBuf, PathBuf), HistoryError> {
    let pid = std::process::id();
    for _ in 0..PART_NAME_ATTEMPTS {
        let sequence = PART_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let name = format!("part-{pid}-{sequence:012}.parquet");
        let part = directory.join(&name);
        if part.exists() {
            continue;
        }
        let temporary = directory.join(format!(".{name}.tmp"));
        if temporary.exists() {
            continue;
        }
        return Ok((temporary, part));
    }
    Err(HistoryError::InvalidPath {
        reason: format!(
            "could not reserve a unique part file name in {}",
            directory.display()
        ),
    })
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

/// Reads one non-null text column.
fn text_column(row: &duckdb::Row<'_>, field: &'static str) -> Result<String, HistoryError> {
    row.get::<&str, Option<String>>(field)
        .map_err(|error| HistoryError::MalformedRow {
            field,
            reason: error.to_string(),
        })?
        .ok_or_else(|| HistoryError::MalformedRow {
            field,
            reason: "NULL value in a non-null column".to_owned(),
        })
}

/// Reads one non-null `Int64` column.
fn int_column(row: &duckdb::Row<'_>, field: &'static str) -> Result<i64, HistoryError> {
    row.get::<&str, Option<i64>>(field)
        .map_err(|error| HistoryError::MalformedRow {
            field,
            reason: error.to_string(),
        })?
        .ok_or_else(|| HistoryError::MalformedRow {
            field,
            reason: "NULL value in a non-null column".to_owned(),
        })
}

/// Reads one exact price column.
fn price_column(row: &duckdb::Row<'_>, field: &'static str) -> Result<Price, HistoryError> {
    let raw = text_column(row, field)?;
    Price::try_from(raw.as_str()).map_err(|error| HistoryError::MalformedRow {
        field,
        reason: error.to_string(),
    })
}

/// Reads one exact quantity column.
fn qty_column(row: &duckdb::Row<'_>, field: &'static str) -> Result<Qty, HistoryError> {
    let raw = text_column(row, field)?;
    Qty::try_from(raw.as_str()).map_err(|error| HistoryError::MalformedRow {
        field,
        reason: error.to_string(),
    })
}

/// Converts Unix milliseconds into a [`Timestamp`].
fn instant_column(millis: i64, field: &'static str) -> Result<Timestamp, HistoryError> {
    Timestamp::from_millisecond(millis).map_err(|error| HistoryError::MalformedRow {
        field,
        reason: error.to_string(),
    })
}

/// Decodes one stored row into a [`Bar`].
fn row_to_bar(row: &duckdb::Row<'_>) -> Result<Bar, HistoryError> {
    let trades =
        row.get::<&str, Option<u32>>("trades")
            .map_err(|error| HistoryError::MalformedRow {
                field: "trades",
                reason: error.to_string(),
            })?;

    Ok(Bar {
        symbol: text_column(row, "symbol")?,
        venue: venue_from_wire(&text_column(row, "venue")?)?,
        timeframe: timeframe_from_wire(&text_column(row, "timeframe")?)?,
        open_time: instant_column(int_column(row, "open_time_ms")?, "open_time_ms")?,
        open: price_column(row, "open")?,
        high: price_column(row, "high")?,
        low: price_column(row, "low")?,
        close: price_column(row, "close")?,
        volume: qty_column(row, "volume")?,
        trades,
        received_at: instant_column(int_column(row, "received_at_ms")?, "received_at_ms")?,
    })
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
