//! The stored schema, its encodings, and row decoding.
//!
//! Prices and volumes are `Utf8` decimal strings, timestamps are `Int64` Unix
//! milliseconds, and `trades` is a nullable `UInt32`. This module maps those
//! columns to and from [`ap_core::Price`]/[`ap_core::Qty`], builds the `DuckDB`
//! temporary tables caller SQL sees, formats dynamic SQL cells for display, and
//! decides which statements the read-only console may run at all.

#![allow(clippy::module_name_repetitions)]

use std::sync::Arc;

use ap_core::Price;
use ap_core::Qty;
use ap_core::enums::{ProviderId, Timeframe};
use arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use duckdb::types::ValueRef;
use jiff::Timestamp;
use serde_json::Value;

use crate::types::Bar;

use super::HistoryError;

/// Columns selected from every Parquet part, in schema order.
pub(super) const SELECT_COLUMNS: &str = "symbol, venue, timeframe, open_time_ms, open, high, low, close, \
     volume, trades, received_at_ms";

/// First path segment of the bars that were folded from ticker quotes.
pub(super) const TICKER_SEGMENT: &str = "source=TICKER";

/// The stored rows of the parts `files` names, with a `source` column that says
/// `VENUE` or `TICKER`.
///
/// `files` is a SQL expression: a placeholder or an escaped literal. Bars folded
/// from quotes live under [`TICKER_SEGMENT`]. Older builds wrote them into the
/// venue's own partition, and those are recognised by what only they have: a one
/// minute bar, from a venue the tape streams, with no trade count and a volume
/// of exactly `0`. Kraken and Hyperliquid report a count for a quiet minute, and
/// Coinbase reports no bar for one.
pub(super) fn rows_sql(files: &str) -> String {
    format!(
        "SELECT {SELECT_COLUMNS}, \
         CASE WHEN contains(replace(filename, '\\', '/'), '/{TICKER_SEGMENT}/') \
                OR (trades IS NULL AND volume = '0' AND timeframe = '1m' \
                    AND venue IN ('KRAKEN', 'HYPERLIQUID', 'COINBASE')) \
              THEN 'TICKER' ELSE 'VENUE' END AS source \
         FROM read_parquet({files}, hive_partitioning = false, filename = true)"
    )
}

/// Characters that stay verbatim in a sanitized symbol.
const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";

/// The Parquet schema of one part.
///
/// Prices and volumes are `Utf8` on purpose; see the module documentation.
pub(super) fn history_schema() -> SchemaRef {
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
pub(super) fn validate_symbol(symbol: &str) -> Result<(), HistoryError> {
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
pub(super) fn sanitize_symbol(symbol: &str) -> Result<String, HistoryError> {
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
pub(super) fn venue_wire(venue: ProviderId) -> Result<String, HistoryError> {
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
pub(super) fn venue_from_wire(raw: &str) -> Result<ProviderId, HistoryError> {
    serde_json::from_value::<ProviderId>(Value::String(raw.to_owned())).map_err(|error| {
        HistoryError::MalformedRow {
            field: "venue",
            reason: format!("{raw:?} is not a known venue: {error}"),
        }
    })
}

/// The serde wire name of a timeframe, for example `1h`.
pub(super) fn timeframe_wire(timeframe: Timeframe) -> Result<String, HistoryError> {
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
pub(super) fn timeframe_from_wire(raw: &str) -> Result<Timeframe, HistoryError> {
    serde_json::from_value::<Timeframe>(Value::String(raw.to_owned())).map_err(|error| {
        HistoryError::MalformedRow {
            field: "timeframe",
            reason: format!("{raw:?} is not a known timeframe: {error}"),
        }
    })
}

/// Builds the `DuckDB` bootstrap that materializes the `candles` and `bars`
/// temporary tables from the history parts.
///
/// An empty store still gets empty, correctly typed tables so caller SQL sees a
/// stable schema. `glob` is a validated store-internal pattern; quotes are
/// escaped regardless, because the SQL string literal must stay well-formed.
///
/// Appends never overwrite a part, so the same bar can be stored twice: once on
/// ingest and again when a retry or a backfill re-delivers it with a newer
/// `received_at_ms`. The rows are therefore deduplicated here, inside the
/// `CREATE TEMP TABLE candles AS ...` statement, by
/// `(symbol, venue, timeframe, open_time_ms)` keeping a venue bar over one
/// folded from quotes, and then the greatest `received_at_ms`. The `source`
/// column says which of the two a row is. A plain `DISTINCT` over the full row cannot do this because
/// the re-ingested row differs in `received_at_ms`. `bars` is derived from
/// `candles`, so the two tables agree row for row.
pub(super) fn history_setup_sql(glob: Option<&str>) -> String {
    match glob {
        Some(pattern) => {
            let escaped = pattern.replace('\'', "''");
            format!(
                "CREATE TEMP TABLE candles AS \
                 SELECT \
                     symbol, \
                     venue, \
                     timeframe, \
                     open_time_ms, \
                     to_timestamp(open_time_ms / 1000.0) AS open_time, \
                     CAST(open AS DOUBLE) AS open, \
                     CAST(high AS DOUBLE) AS high, \
                     CAST(low AS DOUBLE) AS low, \
                     CAST(close AS DOUBLE) AS close, \
                     CAST(volume AS DOUBLE) AS volume, \
                     open AS open_exact, \
                     high AS high_exact, \
                     low AS low_exact, \
                     close AS close_exact, \
                     volume AS volume_exact, \
                     trades, \
                     received_at_ms, \
                     source \
                 FROM ({rows}) \
                 QUALIFY row_number() OVER ( \
                     PARTITION BY symbol, venue, timeframe, open_time_ms \
                     ORDER BY (source = 'VENUE') DESC, received_at_ms DESC \
                 ) = 1; \
                 CREATE TEMP TABLE bars AS SELECT * FROM candles;",
                rows = rows_sql(&format!("'{escaped}'"))
            )
        }
        None => "CREATE TEMP TABLE candles AS \
                 SELECT \
                     CAST(NULL AS VARCHAR) AS symbol, \
                     CAST(NULL AS VARCHAR) AS venue, \
                     CAST(NULL AS VARCHAR) AS timeframe, \
                     CAST(NULL AS BIGINT) AS open_time_ms, \
                     CAST(NULL AS TIMESTAMP) AS open_time, \
                     CAST(NULL AS DOUBLE) AS open, \
                     CAST(NULL AS DOUBLE) AS high, \
                     CAST(NULL AS DOUBLE) AS low, \
                     CAST(NULL AS DOUBLE) AS close, \
                     CAST(NULL AS DOUBLE) AS volume, \
                     CAST(NULL AS VARCHAR) AS open_exact, \
                     CAST(NULL AS VARCHAR) AS high_exact, \
                     CAST(NULL AS VARCHAR) AS low_exact, \
                     CAST(NULL AS VARCHAR) AS close_exact, \
                     CAST(NULL AS VARCHAR) AS volume_exact, \
                     CAST(NULL AS UINTEGER) AS trades, \
                     CAST(NULL AS BIGINT) AS received_at_ms, \
                     CAST(NULL AS VARCHAR) AS source \
                 WHERE 1 = 0; \
                 CREATE TEMP TABLE bars AS SELECT * FROM candles;"
            .to_owned(),
    }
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
pub(super) fn row_to_bar(row: &duckdb::Row<'_>) -> Result<Bar, HistoryError> {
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

/// Formats one dynamic `DuckDB` cell into a concise display string.
pub(super) fn format_value_ref(value: ValueRef<'_>) -> String {
    match value {
        ValueRef::Null => "NULL".to_owned(),
        ValueRef::Boolean(flag) => flag.to_string(),
        ValueRef::TinyInt(num) => num.to_string(),
        ValueRef::SmallInt(num) => num.to_string(),
        ValueRef::Int(num) => num.to_string(),
        ValueRef::BigInt(num) => num.to_string(),
        ValueRef::HugeInt(num) => num.to_string(),
        ValueRef::UTinyInt(num) => num.to_string(),
        ValueRef::USmallInt(num) => num.to_string(),
        ValueRef::UInt(num) => num.to_string(),
        ValueRef::UBigInt(num) => num.to_string(),
        ValueRef::Float(num) => format!("{num:.6}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned(),
        ValueRef::Double(num) => {
            if num.fract() == 0.0 && num.abs() < 1e15 {
                format!("{num:.0}")
            } else {
                let s = format!("{num:.6}");
                s.trim_end_matches('0').trim_end_matches('.').to_owned()
            }
        }
        ValueRef::Decimal(dec) => dec.to_string(),
        ValueRef::Timestamp(unit, raw) => {
            let nanos = match unit {
                duckdb::types::TimeUnit::Second => i128::from(raw) * 1_000_000_000,
                duckdb::types::TimeUnit::Millisecond => i128::from(raw) * 1_000_000,
                duckdb::types::TimeUnit::Microsecond => i128::from(raw) * 1_000,
                duckdb::types::TimeUnit::Nanosecond => i128::from(raw),
            };
            Timestamp::from_nanosecond(nanos).map_or_else(|_| raw.to_string(), |ts| ts.to_string())
        }
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        ValueRef::Blob(bytes) => format!("<blob:{}B>", bytes.len()),
        other => format!("{other:?}"),
    }
}

/// Disallowed SQL keywords outside string literals, quoted identifiers, and comments.
const FORBIDDEN_SQL_KEYWORDS: &[&str] = &[
    "ATTACH", "ALTER", "CALL", "COPY", "CREATE", "DELETE", "DETACH", "DROP", "EXPORT", "IMPORT",
    "INSERT", "INSTALL", "LOAD", "MERGE", "PRAGMA", "REPLACE", "SET", "TRUNCATE", "UPDATE",
    "UPSERT", "USE", "VACUUM",
];

/// Skips a SQL comment (`--` or `/* */`) or quoted token starting at `i`.
///
/// Returns `Ok(None)` when `bytes[i]` is not a comment or quote start.
fn skip_sql_literal_or_comment(bytes: &[u8], i: usize) -> Result<Option<usize>, HistoryError> {
    let b = bytes[i];
    if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
        let mut cursor = i + 2;
        while cursor < bytes.len() && bytes[cursor] != b'\n' {
            cursor += 1;
        }
        return Ok(Some(cursor));
    }
    if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
        let mut cursor = i + 2;
        while cursor + 1 < bytes.len() {
            if bytes[cursor] == b'*' && bytes[cursor + 1] == b'/' {
                return Ok(Some(cursor + 2));
            }
            cursor += 1;
        }
        return Err(HistoryError::InvalidQuery {
            field: "sql",
            reason: "unterminated SQL block comment".to_owned(),
        });
    }
    if b == b'\'' || b == b'"' {
        let quote = b;
        let mut cursor = i + 1;
        while cursor < bytes.len() {
            if bytes[cursor] == quote {
                cursor += 1;
                if bytes.get(cursor) == Some(&quote) {
                    cursor += 1;
                    continue;
                }
                break;
            }
            cursor += 1;
        }
        return Ok(Some(cursor));
    }
    Ok(None)
}

/// Validates that `sql` is a single read-only `SELECT` or `WITH` statement.
///
/// Strips leading/trailing whitespace and at most one trailing semicolon, then
/// tokenizes words outside single-quoted literals, double-quoted identifiers, and
/// SQL comments to ensure no additional statements or mutating keywords appear.
///
/// # Errors
///
/// Returns [`HistoryError::InvalidQuery`] with `field: "sql"` when the query is
/// empty, contains multiple statements, or uses mutating/system SQL statements.
pub fn validate_read_only_sql(sql: &str) -> Result<String, HistoryError> {
    let trimmed = sql.trim();
    let stripped = trimmed.strip_suffix(';').map_or(trimmed, str::trim_end);
    if stripped.is_empty() {
        return Err(HistoryError::InvalidQuery {
            field: "sql",
            reason: "SQL query must not be empty".to_owned(),
        });
    }

    let bytes = stripped.as_bytes();
    let mut i = 0usize;
    let mut first_keyword: Option<String> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if let Some(next_i) = skip_sql_literal_or_comment(bytes, i)? {
            i = next_i;
            continue;
        }
        if b == b';' {
            return Err(HistoryError::InvalidQuery {
                field: "sql",
                reason: "only a single SQL statement is allowed".to_owned(),
            });
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = stripped[start..i].to_ascii_uppercase();
            if first_keyword.is_none() {
                first_keyword = Some(word.clone());
            }
            if FORBIDDEN_SQL_KEYWORDS.contains(&word.as_str()) {
                return Err(HistoryError::InvalidQuery {
                    field: "sql",
                    reason: format!("disallowed SQL keyword `{word}` in read-only console"),
                });
            }
            continue;
        }
        i += 1;
    }

    match first_keyword.as_deref() {
        Some("SELECT" | "WITH") => Ok(stripped.to_owned()),
        Some(other) => Err(HistoryError::InvalidQuery {
            field: "sql",
            reason: format!("query must start with SELECT or WITH, found `{other}`"),
        }),
        None => Err(HistoryError::InvalidQuery {
            field: "sql",
            reason: "SQL query must not be empty".to_owned(),
        }),
    }
}
