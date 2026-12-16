//! `algopal sql`: read-only `DuckDB` SQL queries over local Parquet history.

use std::path::PathBuf;

use ap_config::{AppPaths, load as load_config};
use ap_data::{
    DEFAULT_SQL_MAX_ROWS, HistoryError, HistoryStore, MAX_SQL_ROWS, SqlLimits, SqlTable,
};
use serde_json::json;
use tokio::task::spawn_blocking;

use super::discover_history_root;
use crate::cli::SqlArgs;
use crate::error::{CliError, ErrorKind};
use crate::output::{Outcome, Output};

/// Default read-only SQL query executed when `algopal sql` is called bare.
pub const DEFAULT_SQL_QUERY: &str = "SELECT symbol, venue, timeframe, COUNT(*) AS bars, MIN(open_time) AS first_bar, MAX(open_time) AS last_bar FROM candles GROUP BY 1, 2, 3 ORDER BY 1, 2, 3";

/// The SQL console's resource caps from `config.toml` (`[data.sql]`).
#[must_use]
pub fn sql_limits(config: &ap_config::AppConfig) -> SqlLimits {
    SqlLimits {
        max_memory_mb: config.data.sql.max_memory_mb,
        threads: config.data.sql.threads,
        timeout_ms: config.data.sql.timeout_ms,
    }
}

/// The configured SQL caps, or the built-in defaults when no readable config
/// exists. Used by the TUI, whose startup must not depend on a config file.
#[must_use]
pub fn configured_sql_limits_or_default() -> SqlLimits {
    AppPaths::discover()
        .ok()
        .and_then(|paths| load_config(&paths).ok())
        .map_or_else(SqlLimits::default, |config| sql_limits(&config))
}

/// Executes `algopal sql` and writes either a human table or versioned JSON.
///
/// # Errors
///
/// Returns [`CliError`] if the SQL statement is not read-only, if the limit is
/// out of range, if `config.toml` is unreadable, or if `DuckDB` fails to
/// evaluate the query within its caps.
pub async fn run(args: &SqlArgs, out: &mut Output) -> Result<Outcome, CliError> {
    if args.limit == 0 || args.limit > MAX_SQL_ROWS {
        return Err(CliError::validation(
            "limit",
            format!("must be between 1 and {MAX_SQL_ROWS}"),
        ));
    }
    let query = args
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .unwrap_or(DEFAULT_SQL_QUERY)
        .to_owned();
    let max_rows = args.limit.min(MAX_SQL_ROWS);
    let root = discover_history_root()?;
    // The caps come from `[data.sql]`; an unreadable config is not silently
    // replaced here, so the caller knows which limits were (not) applied.
    let paths = AppPaths::discover()?;
    let limits = sql_limits(&load_config(&paths)?);

    let table = run_duckdb_query(root.clone(), query.clone(), max_rows, limits).await?;

    if !out.is_json() {
        write_human_table(&query, &root, &table, out)?;
    }

    Ok(Outcome::Done {
        data: json!({
            "query": query,
            "historyRoot": root.to_string_lossy(),
            "columns": table.columns,
            "rows": table.rows,
            "rowCount": table.rows.len(),
            "truncated": table.truncated,
            "elapsedMs": table.elapsed_ms,
        }),
    })
}

async fn run_duckdb_query(
    root: PathBuf,
    sql: String,
    max_rows: usize,
    limits: SqlLimits,
) -> Result<SqlTable, CliError> {
    let limit = if max_rows == 0 {
        DEFAULT_SQL_MAX_ROWS
    } else {
        max_rows
    };
    spawn_blocking(move || {
        HistoryStore::new(root)
            .with_sql_limits(limits)
            .query_sql(&sql, limit)
    })
    .await
    .map_err(|error| CliError::new(ErrorKind::Config, format!("SQL worker panicked: {error}")))?
    .map_err(map_history_error)
}

fn map_history_error(error: HistoryError) -> CliError {
    match error {
        HistoryError::InvalidQuery { field, reason } => CliError::validation(field, reason),
        HistoryError::InvalidPath { reason } => CliError::validation("historyDir", reason),
        HistoryError::SqlTimeout { timeout_ms } => CliError::validation(
            "query",
            format!("exceeded the {timeout_ms} ms SQL time limit and was interrupted"),
        ),
        other => CliError::new(ErrorKind::Config, format!("history SQL error: {other}")),
    }
}

fn write_human_table(
    query: &str,
    root: &std::path::Path,
    table: &SqlTable,
    out: &mut Output,
) -> Result<(), CliError> {
    out.text(&format!(
        "DuckDB SQL · {} · {} row(s) · {} ms{}",
        root.display(),
        table.rows.len(),
        table.elapsed_ms,
        if table.truncated { " (capped)" } else { "" }
    ))?;
    out.text(&format!("SQL> {query}"))?;

    if table.columns.is_empty() {
        out.text("(no columns returned)")?;
        return Ok(());
    }

    let mut widths: Vec<usize> = table
        .columns
        .iter()
        .map(|col| col.chars().count().max(1))
        .collect();
    for row in &table.rows {
        for (idx, cell) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(idx) {
                *w = (*w).max(cell.chars().count());
            }
        }
    }

    let header: Vec<String> = table
        .columns
        .iter()
        .zip(&widths)
        .map(|(col, w)| format!("{col:<w$}"))
        .collect();
    out.text(&header.join("  "))?;

    let rule: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
    out.text(&rule.join("  "))?;

    if table.rows.is_empty() {
        out.text("(0 rows)")?;
        return Ok(());
    }

    for row in &table.rows {
        let line: Vec<String> = widths
            .iter()
            .enumerate()
            .map(|(idx, w)| {
                let cell = row.get(idx).map_or("", String::as_str);
                format!("{cell:<w$}")
            })
            .collect();
        out.text(&line.join("  "))?;
    }
    Ok(())
}
