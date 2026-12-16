//! `algopal data`: inspect the symbol universe and fetch closed bars into the
//! local Parquet history store.
//!
//! The backfill request range is `[from, to)` in UTC. `--to` defaults to the
//! caller's clock. Pages are bounded by [`backfill_page`] and spaced by
//! [`BACKFILL_PAGE_SPACING`], so a long range never turns into an unpaced burst
//! of venue calls. Nothing here touches an order, account, or credential path.

use std::time::Duration;

use ap_config::AppPaths;
use ap_core::enums::AssetClass;
use ap_core::{Clock, WallClock};
use ap_data::{BackfillRequest, CompactionOptions, HistoryError, HistoryStore, UniverseEntry};
use serde_json::json;
use tokio::task::spawn_blocking;

use super::{ProviderSet, backfill_page, canonical_symbol, parse_date, parse_timeframe};
use crate::cli::{
    BackfillArgs, CompactArgs, DataArgs, DataCommand, ProviderChoice, SymbolsArgs, WarmArgs,
};
use crate::error::{CliError, ErrorKind};
use crate::output::{Outcome, Output};

/// Run a `data` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the request is invalid, the venue fails, or the
/// history store cannot be written.
pub async fn run(args: &DataArgs, out: &mut Output) -> Result<Outcome, CliError> {
    match &args.command {
        DataCommand::Backfill(backfill) => backfill_history(backfill, out).await,
        DataCommand::Compact(compact) => compact_history(compact, out).await,
        DataCommand::Symbols(symbols) => list_symbols(symbols, out),
        DataCommand::Warm(warm) => warm_history(warm, out).await,
    }
}

/// Run `data compact`: merge aged Parquet parts into one file per partition per
/// completed UTC day and optionally prune bars beyond `--retention-days`.
async fn compact_history(args: &CompactArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let root = super::discover_history_root()?;
    let mut options = CompactionOptions::new(WallClock.now())
        .with_min_age(Duration::from_secs(args.min_age))
        .with_skip_open_day(!args.include_today)
        .with_dry_run(args.dry_run);
    if let Some(days) = args.retention_days {
        options = options.with_retention_days(days);
    }

    let store_root = root.clone();
    let opts = options.clone();
    let report = spawn_blocking(move || HistoryStore::new(store_root).compact(&opts))
        .await
        .map_err(|error| {
            CliError::new(
                ErrorKind::Config,
                format!("history compaction task failed: {error}"),
            )
        })?
        .map_err(|error| history_error(&error))?;

    let prefix = if args.dry_run {
        "history compact (dry-run)"
    } else {
        "history compact"
    };
    out.text(&format!(
        "{prefix}: scanned {} partitions, compacted {}, merged {} -> {} files ({} rows, {} deduplicated, {} pruned)",
        report.partitions_scanned,
        report.partitions_compacted,
        report.files_merged,
        report.files_written,
        report.rows_written,
        report.rows_deduplicated,
        report.rows_pruned,
    ))?;
    out.text(&format!("history root: {}", root.display()))?;

    Ok(Outcome::Done {
        data: json!({
            "root": root.to_string_lossy(),
            "dryRun": args.dry_run,
            "minAgeSeconds": args.min_age,
            "includeToday": args.include_today,
            "retentionDays": args.retention_days,
            "report": report,
        }),
    })
}

/// Run `data warm`: fill `1m` history for every tape symbol, at venue pace.
///
/// The TUI runs the same warm in the background when it starts; this command is
/// the foreground spelling, for a terminal that wants to watch it finish or a
/// cron that keeps the store current.
async fn warm_history(args: &WarmArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let root = super::discover_history_root()?;
    if !args.force && super::live_history::warm_is_fresh(&root) {
        out.text("history warm: skipped, the last warm is still fresh")?;
        return Ok(Outcome::Done {
            data: json!({"status": "fresh", "root": root.to_string_lossy()}),
        });
    }
    let summary = super::live_history::warm_universe(root.clone(), args.bars).await?;
    out.text(&summary.line())?;
    for (symbol, reason) in summary.skipped.iter().take(10) {
        out.text(&format!("  skipped {symbol}: {reason}"))?;
    }
    Ok(Outcome::Done {
        data: json!({
            "series": summary.series,
            "stored": summary.stored,
            "current": summary.current,
            "skipped": summary.skipped.len(),
            "seconds": summary.elapsed.as_secs(),
            "root": root.to_string_lossy(),
        }),
    })
}

/// A venue the universe tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SymbolVenue {
    /// Kraken public Spot REST.
    Kraken,
    /// Hyperliquid public `POST /info`.
    Hyperliquid,
    /// Coinbase Exchange public products.
    Coinbase,
}

/// Run `data symbols`.
fn list_symbols(args: &SymbolsArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let venue = match args.venue {
        None => None,
        Some(ProviderChoice::Kraken) => Some(SymbolVenue::Kraken),
        Some(ProviderChoice::Hyperliquid) => Some(SymbolVenue::Hyperliquid),
        Some(ProviderChoice::Coinbase) => Some(SymbolVenue::Coinbase),
        Some(ProviderChoice::Yahoo) => {
            return Err(CliError::validation(
                "venue",
                "the universe covers kraken, hyperliquid, and coinbase",
            ));
        }
    };
    let rows = universe_rows(venue, args.search.as_deref());

    out.text(&format!(
        "{:<16}  {:<9}  {:<14}  {:<14}  {}",
        "SYMBOL", "CLASS", "HYPERLIQUID", "KRAKEN", "COINBASE"
    ))?;
    for entry in &rows {
        out.text(&format!(
            "{:<16}  {:<9}  {:<14}  {:<14}  {}",
            entry.symbol,
            class_label(entry.asset_class),
            entry.hyperliquid.unwrap_or("-"),
            entry.kraken.unwrap_or("-"),
            entry.coinbase.unwrap_or("-"),
        ))?;
    }

    Ok(Outcome::Done {
        data: json!({
            "count": rows.len(),
            "symbols": rows
                .iter()
                .map(|entry| json!({
                    "symbol": entry.symbol,
                    "class": class_label(entry.asset_class),
                    "hyperliquid": entry.hyperliquid,
                    "kraken": entry.kraken,
                    "coinbase": entry.coinbase,
                }))
                .collect::<Vec<_>>(),
        }),
    })
}

/// Universe rows for one venue, narrowed by a case-insensitive substring.
fn universe_rows(venue: Option<SymbolVenue>, search: Option<&str>) -> Vec<&'static UniverseEntry> {
    let needle = search
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_ascii_uppercase);
    ap_data::UNIVERSE
        .iter()
        .filter(|entry| match venue {
            None => true,
            Some(SymbolVenue::Kraken) => entry.kraken.is_some(),
            Some(SymbolVenue::Hyperliquid) => entry.hyperliquid.is_some(),
            Some(SymbolVenue::Coinbase) => entry.coinbase.is_some(),
        })
        .filter(|entry| match &needle {
            None => true,
            Some(needle) => entry.symbol.to_ascii_uppercase().contains(needle.as_str()),
        })
        .collect()
}

/// Lower-case asset-class label used by the table and the JSON payload.
fn class_label(class: AssetClass) -> &'static str {
    match class {
        AssetClass::Crypto => "crypto",
        AssetClass::Forex => "fx",
        AssetClass::Commodities => "commodity",
        AssetClass::Stocks => "stock",
        AssetClass::Indices => "index",
        _ => "other",
    }
}

/// Run `data backfill`.
async fn backfill_history(args: &BackfillArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let timeframe = parse_timeframe(&args.tf)?;
    let start = parse_date(&args.from, "from")?;
    let end = match &args.to {
        Some(text) => parse_date(text, "to")?,
        None => WallClock.now(),
    };
    if start >= end {
        return Err(CliError::validation(
            "range",
            "--from must be before --to (the range is half-open)",
        ));
    }

    let symbol = canonical_symbol(&args.symbol);
    let provider = ProviderSet::resolve_backfill(&symbol, args.provider)?;
    let providers = ProviderSet::from_env()?;
    let request = BackfillRequest::new(symbol, timeframe, start, end);
    let bars = providers
        .backfill_paged(provider, request, backfill_page(timeframe))
        .await?;

    let paths = AppPaths::discover()?;
    let root = paths.history_dir.clone();
    let store = HistoryStore::new(root.clone());
    let rows = bars;
    let count = spawn_blocking(move || store.append(&rows))
        .await
        .map_err(|error| {
            CliError::new(
                ErrorKind::Config,
                format!("history writer task failed: {error}"),
            )
        })?
        .map_err(|error| history_error(&error))?;

    out.text(&format!("stored bars: {count}"))?;
    out.text(&format!("history root: {}", root.display()))?;

    Ok(Outcome::Done {
        data: json!({
            "count": count,
            "root": root.to_string_lossy(),
        }),
    })
}

/// Maps a store failure onto the CLI error contract.
fn history_error(error: &HistoryError) -> CliError {
    let kind = match error {
        HistoryError::Io { .. } | HistoryError::InvalidPath { .. } => ErrorKind::Paths,
        _ => ErrorKind::Config,
    };
    CliError::new(kind, error.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{SymbolVenue, history_error, universe_rows};
    use crate::error::ErrorKind;
    use ap_data::HistoryError;
    use std::path::PathBuf;

    #[test]
    fn universe_rows_filter_by_venue_and_search() {
        assert_eq!(universe_rows(None, None).len(), ap_data::UNIVERSE.len());
        assert_eq!(
            universe_rows(None, Some("   ")).len(),
            ap_data::UNIVERSE.len(),
            "blank search is no search"
        );

        let perps = universe_rows(Some(SymbolVenue::Hyperliquid), None);
        assert!(perps.iter().all(|entry| entry.hyperliquid.is_some()));
        assert!(perps.iter().any(|entry| entry.symbol == "BTC/USD"));
        assert!(
            !perps.iter().any(|entry| entry.symbol == "EUR/USD"),
            "the fx pair is not a Hyperliquid perp"
        );

        let kraken = universe_rows(Some(SymbolVenue::Kraken), None);
        assert!(kraken.iter().any(|entry| entry.symbol == "EUR/USD"));

        let coinbase = universe_rows(Some(SymbolVenue::Coinbase), None);
        assert!(coinbase.iter().all(|entry| entry.coinbase.is_some()));
        assert!(!coinbase.iter().any(|entry| entry.symbol == "EUR/USD"));

        let found = universe_rows(None, Some("pAxG"));
        assert_eq!(found.len(), 1, "the search ignores case");
        assert_eq!(found[0].symbol, "PAXG/USD");
        assert!(universe_rows(None, Some("no-such-symbol")).is_empty());
    }

    #[test]
    fn io_failures_are_path_errors() {
        let error = HistoryError::InvalidPath {
            reason: "empty root".to_owned(),
        };
        assert_eq!(history_error(&error).kind(), ErrorKind::Paths);

        let error = HistoryError::Io {
            path: PathBuf::from("/tmp/history"),
            source: std::io::Error::other("denied"),
        };
        assert_eq!(history_error(&error).kind(), ErrorKind::Paths);
    }
}
