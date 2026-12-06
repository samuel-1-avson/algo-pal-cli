//! `algopal data backfill`: fetch closed bars and append them to the local
//! Parquet history store.
//!
//! The request range is `[from, to)` in UTC. `--to` defaults to the caller's
//! clock. Pages are bounded by [`backfill_page`] and spaced by
//! [`BACKFILL_PAGE_SPACING`], so a long range never turns into an unpaced burst
//! of venue calls. Nothing here touches an order, account, or credential path.

use ap_config::AppPaths;
use ap_core::{Clock, WallClock};
use ap_data::{BackfillRequest, HistoryError, HistoryStore};
use serde_json::json;
use tokio::task::spawn_blocking;

use super::{ProviderSet, backfill_page, canonical_symbol, parse_date, parse_timeframe};
use crate::cli::{BackfillArgs, DataArgs, DataCommand};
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
    let provider = ProviderSet::resolve(&symbol, args.provider)?;
    let providers = ProviderSet::from_env();
    let request = BackfillRequest::new(symbol, timeframe, start, end);
    let bars = providers
        .backfill_paged(provider, request, backfill_page(timeframe))
        .await?;

    let paths = AppPaths::discover()?;
    let root = paths.data_dir.join("history");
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
    use super::history_error;
    use crate::error::ErrorKind;
    use ap_data::HistoryError;
    use std::path::PathBuf;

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
