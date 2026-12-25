//! The read path: structured queries, counts, and the sandboxed SQL console.
//!
//! [`HistoryStore::query`] and [`HistoryStore::count`] read every part through
//! `DuckDB`'s `read_parquet` and remove duplicate rows with `DISTINCT`.
//! [`HistoryStore::series`] reads one venue's bars, each in its newest copy, and
//! [`HistoryStore::page`] a piece of them within the store's [`SqlLimits`].
//! [`HistoryStore::query_sql`] bootstraps the `candles`/`bars` temporary tables,
//! seals the connection (`enable_external_access = false`, then
//! `lock_configuration = true`), and only then runs the caller's statement,
//! wrapped in `SELECT * FROM (...) LIMIT n + 1` so truncation is visible.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use std::{fs, io};

use ap_core::enums::{ProviderId, Timeframe};
use duckdb::Connection;
use duckdb::types::ToSql;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::types::{Bar, timeframe_millis};

use super::schema::{
    SELECT_COLUMNS, format_value_ref, history_setup_sql, row_to_bar, rows_sql, sanitize_symbol,
    timeframe_from_wire, timeframe_wire, validate_read_only_sql, venue_from_wire, venue_wire,
};
use super::{
    DEFAULT_SQL_MAX_ROWS, HistoryError, HistoryQuery, HistorySeries, HistoryStore, MAX_SQL_ROWS,
    PageEnd, SqlLimits, SqlTable, StoredOpen, contains_parquet, glob_root, io_error,
};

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
    /// Whether bars folded from quotes may fill in for missing venue bars.
    ticker_built: bool,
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
        let mut plan = Self::over(pattern, query)?;
        if include_limit {
            plan.limit = query.limit_bound()?;
        }
        Ok(Some(plan))
    }

    /// The plan for a checked `query` over the files of `pattern`, without its limit.
    fn over(pattern: String, query: &HistoryQuery) -> Result<Self, HistoryError> {
        Ok(Self {
            pattern,
            symbol: query.symbol.clone(),
            timeframe: timeframe_wire(query.timeframe)?,
            start_ms: query.start.as_millisecond(),
            end_ms: query.end.as_millisecond(),
            venue: query.venue.map(venue_wire).transpose()?,
            limit: None,
            ticker_built: query.ticker_built,
        })
    }

    /// This plan without the bars that are still open when its window ends.
    fn closed(mut self, timeframe: Timeframe) -> Self {
        // `open + width <= end`, written as an exclusive bound on `open`.
        self.end_ms = self
            .end_ms
            .saturating_sub(timeframe_millis(timeframe))
            .saturating_add(1);
        self
    }

    /// Every stored copy of the bars in the window, bars folded from quotes
    /// included.
    fn stored(&self) -> String {
        format!("({}) WHERE {}", rows_sql("?"), self.where_clause())
    }

    /// [`QueryPlan::stored`] without the bars this plan may not use.
    fn usable(&self) -> String {
        let source = if self.ticker_built {
            ""
        } else {
            " AND source = 'VENUE'"
        };
        format!("{}{source}", self.stored())
    }

    /// The distinct rows this plan selects, as a relation.
    fn rows(&self) -> String {
        let stored = self.stored();
        if self.ticker_built {
            format!(
                "SELECT DISTINCT {SELECT_COLUMNS} FROM ( \
                     SELECT *, bool_or(source = 'VENUE') OVER ( \
                         PARTITION BY symbol, venue, timeframe, open_time_ms \
                     ) AS reported FROM {stored} \
                 ) WHERE source = 'VENUE' OR NOT reported"
            )
        } else {
            format!("SELECT DISTINCT {SELECT_COLUMNS} FROM {stored} AND source = 'VENUE'")
        }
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

impl HistoryStore {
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
        let mut sql = format!("{} ORDER BY open_time_ms ASC", plan.rows());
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

    /// Reads the series a chart or a backtest is made from: the closed bars of
    /// one venue, one per open time, oldest first.
    ///
    /// Several venues can store the same symbol, and mixing them would put
    /// unrelated prices into one series. A query that names no venue gets
    /// Coinbase when it has a closed bar in the window (D-016 makes it the
    /// history seeder), otherwise the first such venue in `ProviderId` order.
    /// Of the copies of one bar the one received last counts, and a venue's own
    /// bar always counts over one folded from quotes. A bar that has not closed
    /// by `query.end` is not part of the series.
    ///
    /// `query.limit` is applied after all of this, so it counts the bars that
    /// are returned: other venues and older copies never use it up (F11).
    ///
    /// Returns `None` when no closed bar matches.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`HistoryStore::query`].
    pub fn series(&self, query: &HistoryQuery) -> Result<Option<HistorySeries>, HistoryError> {
        let Some(plan) = QueryPlan::for_query(self, query, false)? else {
            return Ok(None);
        };
        let mut plan = plan.closed(query.timeframe);

        let connection = Connection::open_in_memory()?;
        let venue = match query.venue {
            Some(venue) => venue,
            None => match preferred_venue(&connection, &plan)? {
                Some(venue) => venue,
                None => return Ok(None),
            },
        };
        plan.venue = Some(venue_wire(venue)?);
        plan.limit = query.limit_bound()?;
        let bars = newest_copies(&connection, &plan, PageEnd::Oldest)?;
        Ok((!bars.is_empty()).then_some(HistorySeries { venue, bars }))
    }

    /// Reads `query.limit` bars of a [`series`](Self::series), from its oldest or its
    /// newest bar on, with a bound on the work.
    ///
    /// This is the read for a program that must not be held up, such as the daemon. It
    /// keeps to the [`SqlLimits`] of the store, writes no temporary file, and opens the
    /// files of the one series only, month by month from `end` until the page is full.
    /// So a page costs the same however long the history is.
    ///
    /// From the newest bar on, a query that names no venue gets the one with the newest
    /// closed bar, because one that stopped long ago is not the one to read, and
    /// [`series`](Self::series)' choice among equals. Bars folded from quotes are never
    /// part of a page.
    ///
    /// Returns `None` when no closed bar matches.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`HistoryStore::query`], and [`HistoryError::SqlTimeout`]
    /// when the read takes longer than the limits allow.
    pub fn page(
        &self,
        query: &HistoryQuery,
        end: PageEnd,
    ) -> Result<Option<HistorySeries>, HistoryError> {
        self.page_inner(query, end, None)
    }

    /// Like [`HistoryStore::page`], but stops promptly when `cancel` becomes `true`.
    ///
    /// Checks `cancel` before opening `DuckDB`, between month partitions, and from the
    /// watchdog thread so an in-flight Parquet scan is interrupted within ~20 ms when
    /// a caller disconnects or cancels.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`HistoryStore::page`], and [`HistoryError::Cancelled`]
    /// when `cancel` is set before the read completes.
    pub fn page_cancellable(
        &self,
        query: &HistoryQuery,
        end: PageEnd,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Option<HistorySeries>, HistoryError> {
        self.page_inner(query, end, Some(cancel))
    }

    fn page_inner(
        &self,
        query: &HistoryQuery,
        end: PageEnd,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<Option<HistorySeries>, HistoryError> {
        query.validate()?;
        if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(HistoryError::Cancelled);
        }
        let venues = self.stored_months(query, end)?;
        if venues.is_empty() {
            return Ok(None);
        }
        let connection = page_connection(self.sql_limits)?;
        in_time_cancellable(&connection, self.sql_limits, cancel, |connection| {
            let mut found: Option<HistorySeries> = None;
            for (venue, months) in venues {
                if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                    return Err(HistoryError::Cancelled);
                }
                let bars = read_months(connection, query, venue, &months, end)?;
                let Some(newest) = bars.last().map(|bar| bar.open_time) else {
                    continue;
                };
                let best = found.as_ref().and_then(|found| found.bars.last());
                if best.is_none_or(|best| best.open_time < newest) {
                    found = Some(HistorySeries { venue, bars });
                }
                if end == PageEnd::Oldest {
                    break;
                }
            }
            Ok(found)
        })
    }

    /// The folders with the parts that venues reported for a checked `query`, one for
    /// each month of its window. The months are in the order in which a page from `end`
    /// reads them, and the venues in the order in which a series prefers them.
    fn stored_months(
        &self,
        query: &HistoryQuery,
        end: PageEnd,
    ) -> Result<Vec<(ProviderId, Vec<PathBuf>)>, HistoryError> {
        let series = format!(
            "symbol={}/timeframe={}",
            sanitize_symbol(&query.symbol)?,
            timeframe_wire(query.timeframe)?
        );
        let window = month_of(query.start)..=month_of(query.end);
        let mut venues = Vec::new();
        for (venue, folder) in partitions(self.checked_root()?, "venue=")? {
            let Ok(venue) = venue_from_wire(&venue) else {
                continue;
            };
            if query.venue.is_some_and(|wanted| wanted != venue) {
                continue;
            }
            let mut months = Vec::new();
            for (year, folder) in partitions(&folder.join(&series), "year=")? {
                for (month, folder) in partitions(&folder, "month=")? {
                    if let (Ok(year), Ok(month)) = (year.parse(), month.parse())
                        && window.contains(&(year, month))
                        && contains_parquet(&folder)
                    {
                        months.push(((year, month), folder));
                    }
                }
            }
            months.sort();
            if end == PageEnd::Newest {
                months.reverse();
            }
            if !months.is_empty() {
                let folders = months.into_iter().map(|(_, folder)| folder).collect();
                venues.push((venue, folders));
            }
        }
        venues.sort_by_key(|(venue, _)| preference(*venue));
        Ok(venues)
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
        let sql = format!("SELECT COUNT(*) FROM ({}) AS history_rows", plan.rows());

        let connection = Connection::open_in_memory()?;
        let mut statement = connection.prepare(&sql)?;
        let total =
            statement.query_row(plan.params().as_slice(), |row| row.get::<usize, i64>(0))?;
        usize::try_from(total).map_err(|_| HistoryError::MalformedRow {
            field: "count",
            reason: "row count is negative or does not fit in usize".to_owned(),
        })
    }

    /// The newest stored open time of every series the caller asked about, in
    /// one pass over the store.
    ///
    /// A live chart open has to know how current each `(symbol, timeframe)`
    /// pair is before it can ask a venue for the missing tail. One scan per
    /// series costs a full `DuckDB` bootstrap each, which dominates a cold
    /// start, so this reads them all at once. Pairs with nothing stored are
    /// absent from the result.
    ///
    /// Only bars the venue reported count. A bar folded from quotes is a stand-in
    /// for one that was never fetched, and resuming after it would leave the
    /// minute, and any gap before it, unfetched for good (AP-010).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`HistoryStore::query`].
    pub fn newest_opens(
        &self,
        venue: ProviderId,
        symbols: &[String],
    ) -> Result<Vec<StoredOpen>, HistoryError> {
        let Some(pattern) = self.glob_pattern()? else {
            return Ok(Vec::new());
        };
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        // Symbols are canonical registry strings; escape the quote exactly the
        // way the setup SQL escapes the glob.
        let list = symbols
            .iter()
            .map(|symbol| format!("'{}'", symbol.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(", ");
        let venue_text = venue_wire(venue)?;
        let sql = format!(
            "SELECT symbol, timeframe, MAX(open_time_ms) AS newest \
             FROM ({rows}) \
             WHERE symbol IN ({list}) AND venue = ? AND source = 'VENUE' \
             GROUP BY 1, 2",
            rows = rows_sql("?")
        );
        let params: Vec<&dyn ToSql> = vec![&pattern, &venue_text];

        let connection = Connection::open_in_memory()?;
        let mut statement = connection.prepare(&sql)?;
        let rows = statement.query_map(params.as_slice(), |row| {
            Ok((
                row.get::<usize, String>(0)?,
                row.get::<usize, String>(1)?,
                row.get::<usize, i64>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (symbol, timeframe, newest_ms) = row?;
            out.push(StoredOpen {
                symbol,
                timeframe: timeframe_from_wire(&timeframe)?,
                open_time: Timestamp::from_millisecond(newest_ms).map_err(|_| {
                    HistoryError::MalformedRow {
                        field: "open_time_ms",
                        reason: format!("{newest_ms} is not a valid timestamp"),
                    }
                })?,
            });
        }
        Ok(out)
    }

    /// Runs a validated read-only `DuckDB` SQL query over the store's Parquet data.
    ///
    /// Exposes temporary tables `candles` and `bars` backed by all Parquet parts in
    /// the store (with `DOUBLE` numeric OHLCV columns `open`, `high`, `low`,
    /// `close`, `volume`, exact string `*_exact` columns, `open_time_ms`, and
    /// `TIMESTAMP` `open_time`). Only single-statement `SELECT` / `WITH` queries
    /// are permitted.
    ///
    /// Both tables are deduplicated by `(symbol, venue, timeframe, open_time_ms)`
    /// keeping the row with the greatest `received_at_ms`, so a bar re-ingested
    /// by a retry or a backfill appears once and the newest row wins. `bars` is
    /// derived from `candles`, so the two agree. The `source` column is `TICKER`
    /// for a bar folded from quotes and `VENUE` for every other; a venue bar
    /// always wins over the stand-in for its minute.
    ///
    /// The connection is sandboxed before `sql` runs: the history parts are
    /// materialized first (binding them needs local file access), then external
    /// access is disabled and the configuration is locked, so caller SQL can
    /// never read another local file or list the filesystem.
    ///
    /// The connection is also resource-capped before any history data is bound
    /// (see [`SqlLimits`]): `memory_limit` is set from `max_memory_mb`, the
    /// worker pool from `threads`, and a timer interrupts the caller's query
    /// after `timeout_ms`. The caps are set before `lock_configuration = true`,
    /// so caller SQL cannot raise them. The timer covers the caller's statement
    /// only; the local data materialization the sandbox needs is not counted
    /// against it.
    ///
    /// # Errors
    ///
    /// Returns [`HistoryError::InvalidQuery`] if `sql` is empty, contains multiple
    /// statements, or attempts a non-read-only operation; [`HistoryError::InvalidPath`]
    /// if the store root is invalid; [`HistoryError::SqlTimeout`] when the query
    /// runs past its time budget and is interrupted; and [`HistoryError::Sql`] if
    /// `DuckDB` fails for another reason (including an out-of-memory failure).
    pub fn query_sql(&self, sql: &str, max_rows: usize) -> Result<SqlTable, HistoryError> {
        let normalized = validate_read_only_sql(sql)?;
        let effective_limit = if max_rows == 0 {
            DEFAULT_SQL_MAX_ROWS
        } else {
            max_rows.min(MAX_SQL_ROWS)
        };
        let started = Instant::now();
        let glob = self.glob_pattern()?;
        let limits = self.sql_limits;

        let connection = Connection::open_in_memory()?;
        apply_sql_caps(&connection, &limits)?;
        connection.execute_batch(&history_setup_sql(glob.as_deref()))?;

        // The history parts are materialized above, so the rest of the
        // connection can be sealed: no file systems, no globbing, and no
        // configuration changes that could re-open either or raise the caps.
        connection
            .execute_batch("SET enable_external_access = false; SET lock_configuration = true;")?;

        let wrapped = format!(
            "SELECT * FROM ({normalized}) AS _ap_query LIMIT {}",
            effective_limit.saturating_add(1)
        );
        let WrappedQuery {
            columns,
            rows,
            truncated,
        } = in_time(&connection, limits, |connection| {
            execute_wrapped(connection, &wrapped, effective_limit)
        })?;

        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(SqlTable {
            columns,
            rows,
            truncated,
            elapsed_ms,
        })
    }
}

/// The year and the month, in UTC, of the partition of a bar that opened `at`.
fn month_of(at: Timestamp) -> (i16, i8) {
    let at = at.to_zoned(TimeZone::UTC);
    (at.year(), at.month())
}

/// The folders in `path` whose name is `key` and a value, with the value. There are
/// none in a folder that does not exist.
fn partitions(path: &Path, key: &str) -> Result<Vec<(String, PathBuf)>, HistoryError> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io_error(path, error)),
    };
    let named = entries.flatten().filter_map(|entry| {
        let value = entry.file_name().to_str()?.strip_prefix(key)?.to_owned();
        Some((value, entry.path()))
    });
    Ok(named.collect())
}

/// The closed bars of `venue` that `query` asks for, oldest first, out of the parts in
/// `months`. It reads them in their order, and no more of them than the limit needs.
fn read_months(
    connection: &Connection,
    query: &HistoryQuery,
    venue: ProviderId,
    months: &[PathBuf],
    end: PageEnd,
) -> Result<Vec<Bar>, HistoryError> {
    let mut rest = HistoryQuery {
        venue: Some(venue),
        ticker_built: false,
        ..query.clone()
    };
    let mut bars = Vec::new();
    for month in months {
        rest.limit = query.limit.map(|limit| limit.saturating_sub(bars.len()));
        if rest.limit == Some(0) {
            break;
        }
        let parts = format!("{}/*.parquet", glob_root(month)?);
        let mut plan = QueryPlan::over(parts, &rest)?.closed(query.timeframe);
        plan.limit = rest.limit_bound()?;
        bars.extend(newest_copies(connection, &plan, end)?);
    }
    if end == PageEnd::Newest {
        bars.reverse();
    }
    Ok(bars)
}

/// The bars that `plan` selects, each in its newest copy, from `end` of the window on.
fn newest_copies(
    connection: &Connection,
    plan: &QueryPlan,
    end: PageEnd,
) -> Result<Vec<Bar>, HistoryError> {
    let order = match end {
        PageEnd::Oldest => "ASC",
        PageEnd::Newest => "DESC",
    };
    let mut sql = format!(
        "SELECT {SELECT_COLUMNS} FROM {} \
         QUALIFY row_number() OVER ( \
             PARTITION BY open_time_ms \
             ORDER BY (source = 'VENUE') DESC, received_at_ms DESC \
         ) = 1 \
         ORDER BY open_time_ms {order}",
        plan.usable()
    );
    if plan.limit.is_some() {
        sql.push_str(" LIMIT ?");
    }
    let mut statement = connection.prepare(&sql)?;
    statement
        .query_and_then(plan.params().as_slice(), row_to_bar)?
        .collect()
}

/// The place of `venue` among those that a series can come from, best first.
fn preference(venue: ProviderId) -> (bool, ProviderId) {
    (venue != ProviderId::Coinbase, venue)
}

/// The venue a series comes from when the caller names none, out of those with a
/// usable bar in the window of `plan`.
fn preferred_venue(
    connection: &Connection,
    plan: &QueryPlan,
) -> Result<Option<ProviderId>, HistoryError> {
    let sql = format!("SELECT DISTINCT venue FROM {}", plan.usable());
    let mut statement = connection.prepare(&sql)?;
    let venues = statement
        .query_and_then(plan.params().as_slice(), |row| {
            venue_from_wire(&row.get::<usize, String>(0)?)
        })?
        .collect::<Result<Vec<ProviderId>, HistoryError>>()?;
    Ok(venues.into_iter().min_by_key(|venue| preference(*venue)))
}

/// A connection for [`HistoryStore::page`]: capped, and without a folder to spill to.
fn page_connection(limits: SqlLimits) -> Result<Connection, HistoryError> {
    let connection = Connection::open_in_memory()?;
    apply_sql_caps(&connection, &limits)?;
    connection.execute_batch("SET temp_directory = '';")?;
    Ok(connection)
}

/// Runs `read` on `connection` and interrupts it when the time of `limits` is over.
fn in_time<T>(
    connection: &Connection,
    limits: SqlLimits,
    read: impl FnOnce(&Connection) -> Result<T, HistoryError>,
) -> Result<T, HistoryError> {
    in_time_cancellable(connection, limits, None, read)
}

/// Runs `read` on `connection` and interrupts it when the time of `limits` is over or
/// when `cancel` becomes `true`.
fn in_time_cancellable<T>(
    connection: &Connection,
    limits: SqlLimits,
    cancel: Option<&Arc<AtomicBool>>,
    read: impl FnOnce(&Connection) -> Result<T, HistoryError>,
) -> Result<T, HistoryError> {
    let started = Instant::now();
    let watchdog =
        InterruptAfter::start_cancellable(connection, limits.timeout_ms, cancel.cloned())?;
    let outcome = read(connection);
    let interrupted = watchdog.stop();
    let cancelled = cancel.is_some_and(|flag| flag.load(Ordering::Acquire));
    match outcome {
        Err(HistoryError::Cancelled) => Err(HistoryError::Cancelled),
        Err(error) if cancelled && is_interrupt_error(&error) => Err(HistoryError::Cancelled),
        Err(error) if interrupted && is_interrupt_error(&error) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            tracing::warn!(
                event = "data.duckdb_query_timeout",
                timeout_ms = limits.timeout_ms,
                elapsed_ms,
                "data.duckdb_query_timeout"
            );
            Err(HistoryError::SqlTimeout {
                timeout_ms: limits.timeout_ms,
            })
        }
        outcome => outcome,
    }
}

/// Applies the resource caps before any history data is bound to the connection.
fn apply_sql_caps(connection: &Connection, limits: &SqlLimits) -> Result<(), HistoryError> {
    // Spilling to `temp_directory` is allowed, but bounded to four times the
    // memory cap so a hostile aggregate cannot refill the disk after it is
    // pushed out of RAM.
    let temp_cap_mb = u64::from(limits.max_memory_mb).saturating_mul(4);
    connection.execute_batch(&format!(
        "SET memory_limit = '{}MB'; SET threads = {}; SET max_temp_directory_size = '{}MB';",
        limits.max_memory_mb, limits.threads, temp_cap_mb
    ))?;
    Ok(())
}

/// The formatted result of running the wrapped caller query.
struct WrappedQuery {
    /// Column names of the caller statement, in select order.
    columns: Vec<String>,
    /// Rows rendered as strings, capped at the effective limit.
    rows: Vec<Vec<String>>,
    /// Whether the effective limit trimmed at least one more row.
    truncated: bool,
}

/// Whether `error` is `DuckDB`'s interruption error from our timeout watchdog.
///
/// The watchdog sets its flag right before calling `interrupt()`, so the flag
/// alone can race with a query that failed for another reason at the same
/// instant. Requiring the interruption wording keeps a real error (such as an
/// out-of-memory failure) from being reported as a timeout.
fn is_interrupt_error(error: &HistoryError) -> bool {
    matches!(
        error,
        HistoryError::Sql { message } if message.to_ascii_lowercase().contains("interrupt")
    )
}

/// Runs `wrapped`, formatting every row and reporting truncation.
fn execute_wrapped(
    connection: &Connection,
    wrapped: &str,
    effective_limit: usize,
) -> Result<WrappedQuery, HistoryError> {
    let mut statement = connection.prepare(wrapped)?;
    let mut result_rows = statement.query([])?;

    let columns: Vec<String> = result_rows
        .as_ref()
        .map(|stmt| {
            let count = stmt.column_count();
            (0..count)
                .map(|idx| {
                    stmt.column_name(idx)
                        .map_or_else(|_| format!("col_{idx}"), Clone::clone)
                })
                .collect()
        })
        .unwrap_or_default();
    let mut rows = Vec::new();
    let mut truncated = false;

    while let Some(row) = result_rows.next()? {
        if rows.len() >= effective_limit {
            truncated = true;
            break;
        }
        let mut formatted = Vec::with_capacity(columns.len());
        for idx in 0..columns.len() {
            let value = row.get_ref(idx)?;
            formatted.push(format_value_ref(value));
        }
        rows.push(formatted);
    }
    Ok(WrappedQuery {
        columns,
        rows,
        truncated,
    })
}

/// How long the timer of [`InterruptAfter`] waits before it interrupts again.
const INTERRUPT_AGAIN: Duration = Duration::from_millis(20);

/// Interrupts a `DuckDB` connection when the query budget runs out.
///
/// `DuckDB`'s interrupt handle is thread-safe, so a named timer thread sleeps
/// for the budget and calls `interrupt()` only if the query has not already
/// finished. An interrupt ends the statement that runs at that moment, and one
/// between two statements is lost, so the timer goes on until it is stopped.
/// Dropping the cancel sender wakes the timer thread immediately, so
/// a fast query does not wait out the budget on shutdown.
struct InterruptAfter {
    /// Dropped by [`InterruptAfter::stop`] to wake the timer thread.
    cancel: Option<mpsc::Sender<()>>,
    /// The timer thread; joined by [`InterruptAfter::stop`].
    timer: Option<std::thread::JoinHandle<()>>,
    /// Set by the timer thread right before it interrupts the connection.
    fired: Arc<AtomicBool>,
}

impl InterruptAfter {
    /// Starts the timer thread for `connection`, watching both `timeout_ms` and an
    /// optional cooperative cancellation flag.
    fn start_cancellable(
        connection: &Connection,
        timeout_ms: u64,
        external_cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Self, HistoryError> {
        let interrupt = connection.interrupt_handle();
        let fired = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&fired);
        let (cancel, receiver) = mpsc::channel::<()>();
        let timer = std::thread::Builder::new()
            .name("ap-duckdb-timeout".to_owned())
            .spawn(move || {
                let deadline = Instant::now() + Duration::from_millis(timeout_ms);
                loop {
                    let wait = match &external_cancel {
                        Some(_) => {
                            INTERRUPT_AGAIN.min(deadline.saturating_duration_since(Instant::now()))
                        }
                        None => deadline.saturating_duration_since(Instant::now()),
                    };
                    if !matches!(receiver.recv_timeout(wait), Err(RecvTimeoutError::Timeout)) {
                        break;
                    }
                    let cancelled = external_cancel
                        .as_ref()
                        .is_some_and(|c| c.load(Ordering::Acquire));
                    if cancelled || Instant::now() >= deadline {
                        if !cancelled {
                            flag.store(true, Ordering::SeqCst);
                        }
                        interrupt.interrupt();
                        // Keep interrupting until the query stops, in case an interrupt
                        // arrived between two statements.
                        while matches!(
                            receiver.recv_timeout(INTERRUPT_AGAIN),
                            Err(RecvTimeoutError::Timeout)
                        ) {
                            interrupt.interrupt();
                        }
                        break;
                    }
                }
            })
            .map_err(|error| HistoryError::Sql {
                message: format!("could not start the SQL timeout timer: {error}"),
            })?;
        Ok(Self {
            cancel: Some(cancel),
            timer: Some(timer),
            fired,
        })
    }

    /// Stops the timer and reports whether it interrupted the query.
    fn stop(mut self) -> bool {
        self.cancel.take();
        if let Some(timer) = self.timer.take() {
            let _ = timer.join();
        }
        self.fired.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod newest_open_tests {
    #![allow(clippy::expect_used)]

    use super::*;
    use ap_core::Price;
    use ap_core::Qty;
    use ap_core::enums::Timeframe;
    use std::str::FromStr;

    fn bar(symbol: &str, venue: ProviderId, timeframe: Timeframe, open_ms: i64) -> Bar {
        let open_time = Timestamp::from_millisecond(open_ms).expect("valid open");
        Bar {
            symbol: symbol.to_owned(),
            venue,
            timeframe,
            open_time,
            open: Price::from_str("95000").expect("open"),
            high: Price::from_str("95100").expect("high"),
            low: Price::from_str("94900").expect("low"),
            close: Price::from_str("95050").expect("close"),
            volume: Qty::from_str("1.5").expect("vol"),
            trades: Some(7),
            received_at: open_time,
        }
    }

    #[test]
    fn newest_opens_reports_the_latest_bar_per_series_and_venue() {
        let dir = std::env::temp_dir().join(format!(
            "ap-history-newest-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let store = HistoryStore::new(&dir);
        let minute = 60_000_i64;
        store
            .append(&[
                bar(
                    "BTC/USD",
                    ProviderId::Hyperliquid,
                    Timeframe::M1,
                    1_000 * minute,
                ),
                bar(
                    "BTC/USD",
                    ProviderId::Hyperliquid,
                    Timeframe::M1,
                    1_002 * minute,
                ),
                bar(
                    "BTC/USD",
                    ProviderId::Hyperliquid,
                    Timeframe::H1,
                    20 * 3_600_000,
                ),
                bar(
                    "ETH/USD",
                    ProviderId::Hyperliquid,
                    Timeframe::M1,
                    900 * minute,
                ),
                bar("BTC/USD", ProviderId::Kraken, Timeframe::M1, 5_000 * minute),
            ])
            .expect("append bars");

        let newest = store
            .newest_opens(
                ProviderId::Hyperliquid,
                &[
                    "BTC/USD".to_owned(),
                    "ETH/USD".to_owned(),
                    "XAU/USD".to_owned(),
                ],
            )
            .expect("read newest opens");
        let mut rows: Vec<(String, Timeframe, i64)> = newest
            .into_iter()
            .map(|open| (open.symbol, open.timeframe, open.open_time.as_millisecond()))
            .collect();
        rows.sort_by_key(|row| (row.0.clone(), format!("{:?}", row.1)));
        assert_eq!(
            rows,
            vec![
                ("BTC/USD".to_owned(), Timeframe::H1, 20 * 3_600_000),
                ("BTC/USD".to_owned(), Timeframe::M1, 1_002 * minute),
                ("ETH/USD".to_owned(), Timeframe::M1, 900 * minute),
            ],
            "one row per stored series, newest open only, other venues excluded"
        );
        assert!(
            store
                .newest_opens(ProviderId::Coinbase, &["BTC/USD".to_owned()])
                .expect("read empty venue")
                .is_empty(),
            "a venue with nothing stored reports nothing"
        );
        assert!(
            store
                .newest_opens(ProviderId::Hyperliquid, &[])
                .expect("read no symbols")
                .is_empty(),
            "no symbols means no work"
        );
    }
}

#[cfg(test)]
mod sql_tests {
    #![allow(clippy::expect_used)]

    use super::*;
    use ap_core::Price;
    use ap_core::Qty;
    use ap_core::enums::{ProviderId, Timeframe};
    use jiff::Timestamp;
    use std::str::FromStr;

    #[test]
    fn validate_read_only_sql_accepts_select_and_with_and_blocks_mutations() {
        assert_eq!(
            validate_read_only_sql("  SELECT symbol, COUNT(*) FROM candles;  ")
                .expect("select should pass"),
            "SELECT symbol, COUNT(*) FROM candles"
        );
        assert!(validate_read_only_sql("WITH x AS (SELECT 1) SELECT * FROM x").is_ok());
        assert!(validate_read_only_sql("").is_err());
        assert!(validate_read_only_sql("DROP TABLE candles").is_err());
        assert!(validate_read_only_sql("SELECT 1; DROP TABLE candles").is_err());
        assert!(validate_read_only_sql("SELECT * FROM candles WHERE symbol = 'DROP'").is_ok());
        assert!(validate_read_only_sql("PRAGMA show_tables").is_err());
    }

    #[test]
    fn query_sql_runs_against_empty_and_populated_history_stores() {
        let dir = std::env::temp_dir().join(format!(
            "ap-history-sql-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let store = HistoryStore::new(&dir);
        let empty = store
            .query_sql("SELECT COUNT(*) AS n FROM candles", 50)
            .expect("empty store query should succeed");
        assert_eq!(empty.columns, vec!["n".to_owned()]);
        assert_eq!(empty.rows, vec![vec!["0".to_owned()]]);
        assert!(!empty.truncated);

        let bar = Bar {
            symbol: "BTC-USD".to_owned(),
            venue: ProviderId::Hyperliquid,
            timeframe: Timeframe::H1,
            open_time: Timestamp::from_millisecond(1_735_689_600_000).expect("valid ts"),
            open: Price::from_str("95000.5").expect("open"),
            high: Price::from_str("95500").expect("high"),
            low: Price::from_str("94900").expect("low"),
            close: Price::from_str("95250").expect("close"),
            volume: Qty::from_str("12.5").expect("vol"),
            trades: Some(42),
            received_at: Timestamp::from_millisecond(1_735_693_200_000).expect("recv"),
        };
        store.append(&[bar]).expect("append bar");

        let table = store
            .query_sql(
                "SELECT symbol, timeframe, close, trades FROM bars WHERE symbol = 'BTC-USD'",
                10,
            )
            .expect("populated query should succeed");
        assert_eq!(
            table.columns,
            vec![
                "symbol".to_owned(),
                "timeframe".to_owned(),
                "close".to_owned(),
                "trades".to_owned()
            ]
        );
        assert_eq!(
            table.rows,
            vec![vec![
                "BTC-USD".to_owned(),
                "1h".to_owned(),
                "95250".to_owned(),
                "42".to_owned(),
            ]]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Creates a unique temporary store root for one test.
    fn temp_root(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "ap-history-sql-{tag}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ))
    }

    #[test]
    fn query_sql_deduplicates_reingested_bars_keeping_the_newest_receipt() {
        let dir = temp_root("dedupe");
        let store = HistoryStore::new(&dir);
        let original = Bar {
            symbol: "BTC-USD".to_owned(),
            venue: ProviderId::Hyperliquid,
            timeframe: Timeframe::H1,
            open_time: Timestamp::from_millisecond(1_735_689_600_000).expect("valid ts"),
            open: Price::from_str("95000.5").expect("open"),
            high: Price::from_str("95500").expect("high"),
            low: Price::from_str("94900").expect("low"),
            close: Price::from_str("95250").expect("close"),
            volume: Qty::from_str("12.5").expect("vol"),
            trades: Some(42),
            received_at: Timestamp::from_millisecond(1_735_693_200_000).expect("recv"),
        };
        let mut revised = original.clone();
        revised.high = Price::from_str("95600").expect("high");
        revised.close = Price::from_str("95300").expect("close");
        revised.trades = Some(43);
        revised.received_at = Timestamp::from_millisecond(1_735_700_000_000).expect("recv");

        // Two appends write two parts; both hold the same bar identity.
        store.append(&[original]).expect("append original");
        store.append(&[revised]).expect("append revision");

        let candles = store
            .query_sql(
                "SELECT COUNT(*) AS n, MAX(close_exact) AS close, \
                 MAX(received_at_ms) AS received FROM candles",
                10,
            )
            .expect("candles query succeeds");
        assert_eq!(
            candles.rows,
            vec![vec![
                "1".to_owned(),
                "95300".to_owned(),
                "1735700000000".to_owned(),
            ]],
            "one row per bar identity, with the newest receipt winning"
        );

        let bars = store
            .query_sql(
                "SELECT COUNT(*) AS n, MAX(close_exact) AS close, \
                 MAX(received_at_ms) AS received FROM bars",
                10,
            )
            .expect("bars query succeeds");
        assert_eq!(
            bars.rows,
            vec![vec![
                "1".to_owned(),
                "95300".to_owned(),
                "1735700000000".to_owned(),
            ]],
            "bars is derived from candles and agrees with it"
        );

        // The sandbox is still sealed on the connection that ran the query.
        let settings = store
            .query_sql(
                "SELECT current_setting('enable_external_access') AS external, \
                 current_setting('lock_configuration') AS locked",
                1,
            )
            .expect("sandbox settings are queryable");
        assert_eq!(
            settings.rows,
            vec![vec!["false".to_owned(), "true".to_owned()]]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn query_sql_sandbox_rejects_local_file_reads_and_globs() {
        let dir = temp_root("sandbox");
        let store = HistoryStore::new(&dir);

        // The guard is in force on the very connection the caller's SQL sees.
        let settings = store
            .query_sql(
                "SELECT current_setting('enable_external_access') AS external, \
                 current_setting('lock_configuration') AS locked",
                1,
            )
            .expect("the sandbox settings are queryable");
        assert_eq!(
            settings.rows,
            vec![vec!["false".to_owned(), "true".to_owned()]],
            "external access must be off and the configuration locked before caller SQL"
        );

        let hostile = [
            "SELECT * FROM read_text('Cargo.toml')",
            "SELECT * FROM read_csv('Cargo.toml')",
            "SELECT * FROM read_parquet('Cargo.toml')",
            "SELECT * FROM glob('*')",
            "SELECT COUNT(*) AS n FROM glob('/**/*.parquet')",
        ];
        for sql in hostile {
            let error = store
                .query_sql(sql, 10)
                .expect_err("the sandbox must reject a filesystem read");
            let text = error.to_string().to_ascii_lowercase();
            // DuckDB reports the sandbox breach as either a permission error on
            // external access or, when an extension still has to autoload, as a
            // configuration-disabled filesystem error. Both are rejections.
            assert!(
                text.contains("external access")
                    || text.contains("permission")
                    || text.contains("disabled")
                    || text.contains("cannot access"),
                "unexpected sandbox error for {sql}: {text}"
            );
        }

        // The same sandboxed connection still serves the curated tables.
        let table = store
            .query_sql("SELECT COUNT(*) AS n FROM bars", 10)
            .expect("a normal bars query must still succeed");
        assert_eq!(table.rows, vec![vec!["0".to_owned()]]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn query_sql_sandbox_survives_connection_reuse_and_still_returns_rows() {
        let dir = temp_root("reuse");
        let store = HistoryStore::new(&dir);
        let bar = Bar {
            symbol: "BTC-USD".to_owned(),
            venue: ProviderId::Hyperliquid,
            timeframe: Timeframe::H1,
            open_time: Timestamp::from_millisecond(1_735_689_600_000).expect("valid ts"),
            open: Price::from_str("95000.5").expect("open"),
            high: Price::from_str("95500").expect("high"),
            low: Price::from_str("94900").expect("low"),
            close: Price::from_str("95250").expect("close"),
            volume: Qty::from_str("12.5").expect("vol"),
            trades: Some(42),
            received_at: Timestamp::from_millisecond(1_735_693_200_000).expect("recv"),
        };
        store.append(&[bar]).expect("append bar");

        // First checkout is hostile; the sandbox must hold.
        assert!(
            store
                .query_sql("SELECT * FROM read_text('Cargo.toml')", 10)
                .is_err()
        );

        // Every query_sql call opens a fresh in-memory connection, so the guard
        // is applied per checkout rather than once per cached connection.
        let first = store
            .query_sql("SELECT close_exact FROM bars", 10)
            .expect("bars query after a rejected query");
        assert_eq!(first.rows, vec![vec!["95250".to_owned()]]);

        let second = store
            .query_sql("SELECT close_exact FROM bars", 10)
            .expect("bars query on a fresh sandboxed connection");
        assert_eq!(second.rows, vec![vec!["95250".to_owned()]]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duckdb_caps_default_limits_are_512_mb_two_threads_and_ten_seconds() {
        let dir = temp_root("caps-defaults");
        let store = HistoryStore::new(&dir);
        let limits = store.sql_limits();
        assert_eq!(limits, SqlLimits::default());
        assert_eq!(limits.max_memory_mb, 512);
        assert_eq!(limits.threads, 2);
        assert_eq!(limits.timeout_ms, 10_000);

        // The caps are in force on the connection caller SQL runs on, and the
        // configuration is still locked afterwards.
        let settings = store
            .query_sql(
                "SELECT current_setting('threads') AS threads, \
                 current_setting('memory_limit') AS memory, \
                 current_setting('max_temp_directory_size') AS temp_limit, \
                 current_setting('lock_configuration') AS locked",
                1,
            )
            .expect("caps settings are queryable");
        assert_eq!(settings.rows.len(), 1);
        assert_eq!(
            settings.rows[0][0], "2",
            "DuckDB threads must be capped to 2"
        );
        assert!(
            settings.rows[0][1].contains("MiB") || settings.rows[0][1].contains("MB"),
            "memory_limit must be a bounded size, got {:?}",
            settings.rows[0][1]
        );
        // 512 MiB of RAM allows 2 GiB of spill, not DuckDB's 100 GiB default.
        assert!(
            settings.rows[0][2].contains("GiB") && !settings.rows[0][2].contains("100"),
            "max_temp_directory_size must be bounded to four times the memory cap, got {:?}",
            settings.rows[0][2]
        );
        assert_eq!(settings.rows[0][3], "true", "configuration stays locked");

        // Custom limits are honoured by the builder.
        let tuned = HistoryStore::new(&dir).with_sql_limits(SqlLimits {
            max_memory_mb: 256,
            threads: 1,
            timeout_ms: 2_500,
        });
        assert_eq!(tuned.sql_limits().max_memory_mb, 256);
        assert_eq!(tuned.sql_limits().threads, 1);
        assert_eq!(tuned.sql_limits().timeout_ms, 2_500);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duckdb_caps_interrupt_hostile_cross_join_at_the_timeout() {
        let dir = temp_root("caps-timeout");
        let store = HistoryStore::new(&dir).with_sql_limits(SqlLimits {
            timeout_ms: 150,
            ..SqlLimits::default()
        });

        let started = Instant::now();
        let error = store
            .query_sql(
                "SELECT COUNT(*) AS n FROM range(1000000) a, range(1000000) b \
                 WHERE hash(a.range, b.range) % 7 = 3",
                10,
            )
            .expect_err("a hostile cross join must be interrupted");
        let elapsed = started.elapsed();
        assert!(
            matches!(error, HistoryError::SqlTimeout { timeout_ms: 150 }),
            "expected the typed timeout, got {error:?}"
        );
        assert!(error.to_string().contains("150 ms"));
        assert!(
            elapsed < Duration::from_secs(5),
            "the interrupt timer must stop a runaway query quickly, took {elapsed:?}"
        );

        // A timeout does not poison the store: normal queries still work.
        let table = store
            .query_sql("SELECT 1 AS one", 1)
            .expect("a normal query after a timeout");
        assert_eq!(table.rows, vec![vec!["1".to_owned()]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A page has a statement for each month, and the time can run out between two.
    #[test]
    fn duckdb_caps_hold_for_every_statement_of_one_read() {
        let connection = Connection::open_in_memory().expect("connection");
        connection.execute_batch("SELECT 1").expect("warm");
        let limits = SqlLimits {
            timeout_ms: 300,
            ..SqlLimits::default()
        };
        let outcome = in_time(&connection, limits, |connection| {
            connection.execute_batch("SELECT 1")?;
            std::thread::sleep(Duration::from_millis(600));
            // Ends by itself after some seconds, so a lost limit fails and does not hang.
            let long = "SELECT COUNT(*) FROM range(1000000) a, range(300) b \
                        WHERE hash(a.range, b.range) % 7 = 3";
            let count = connection.query_row(long, [], |row| row.get::<usize, i64>(0))?;
            Ok(count)
        });
        assert!(
            matches!(outcome, Err(HistoryError::SqlTimeout { timeout_ms: 300 })),
            "{outcome:?}"
        );
    }

    /// Who only reads leaves no file, also when the memory is not enough.
    #[test]
    fn the_connection_of_a_page_writes_no_temporary_files() {
        let connection = page_connection(SqlLimits::default()).expect("connection");
        let folder = connection
            .query_row("SELECT current_setting('temp_directory')", [], |row| {
                row.get::<usize, String>(0)
            })
            .expect("setting");
        assert_eq!(folder, "");
    }

    #[test]
    fn duckdb_caps_enforce_the_memory_limit_on_large_allocations() {
        let dir = temp_root("caps-memory");
        let store = HistoryStore::new(&dir).with_sql_limits(SqlLimits {
            max_memory_mb: 16,
            ..SqlLimits::default()
        });

        // A high-cardinality hash aggregate needs far more than 16 MiB for its
        // hash table; `DuckDB` must refuse to allocate past the cap.
        let error = store
            .query_sql(
                "SELECT COUNT(DISTINCT hash(i)::VARCHAR) AS n FROM range(1500000) t(i)",
                1,
            )
            .expect_err("a high-cardinality aggregate must exceed a 16 MiB memory limit");
        let text = error.to_string().to_ascii_lowercase();
        assert!(
            text.contains("out of memory"),
            "expected an out-of-memory failure, got: {text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn in_time_cancellable_interrupts_when_external_cancel_fires() {
        let connection = Connection::open_in_memory().expect("open");
        connection.execute_batch("SELECT 1").expect("warm");
        let limits = SqlLimits {
            timeout_ms: 10_000,
            ..SqlLimits::default()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let trigger = Arc::clone(&cancel);
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            trigger.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let outcome = in_time_cancellable(&connection, limits, Some(&cancel), |connection| {
            let long = "SELECT COUNT(*) FROM range(1000000) a, range(300) b \
                        WHERE hash(a.range, b.range) % 7 = 3";
            let count = connection.query_row(long, [], |row| row.get::<usize, i64>(0))?;
            Ok(count)
        });
        handle.join().expect("trigger joined");
        assert!(
            matches!(outcome, Err(HistoryError::Cancelled)),
            "expected Cancelled, got {outcome:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "cancellation should stop well before the 10s SQL timeout: {:?}",
            started.elapsed()
        );
    }
}
