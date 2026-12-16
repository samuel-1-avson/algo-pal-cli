//! Governance jobs exposed on the CLI: `ledger compact` and `db vacuum`.
//!
//! Both are offline maintenance entry points over the same SQLite event store
//! the daemon writes. They never delete ledger events; `ledger compact` trims
//! old projection snapshots and folds the WAL, and `db vacuum` rebuilds the
//! file to return free pages. Run them while the daemon is stopped for the
//! shortest pause (SQLite still protects the file with its own locking).

use ap_store::EventStore;
use serde_json::json;

use crate::cli::{DbArgs, DbCommand, LedgerArgs, LedgerCommand, LedgerCompactArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::audit::EXIT_BROKEN;
use super::ledger::{path_text, resolve_store_path, store_error};

/// Run the `ledger` noun.
///
/// # Errors
///
/// Returns a [`CliError`] when the store is missing, unreadable, or corrupt.
pub fn run_ledger(args: &LedgerArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        LedgerCommand::Compact(compact_args) => compact(compact_args, args.store.as_deref(), out),
    }
}

/// Run `db vacuum`.
///
/// # Errors
///
/// Returns a [`CliError`] when the store is missing, unreadable, or corrupt.
pub fn run_db(args: &DbArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        DbCommand::Vacuum => vacuum(args.store.as_deref(), out),
    }
}

fn open_existing(
    explicit: Option<&std::path::Path>,
) -> Result<(std::path::PathBuf, EventStore), CliError> {
    let path = resolve_store_path(explicit)?;
    if !path.exists() {
        return Err(CliError::new(
            ErrorKind::Config,
            format!("no ledger at {}", path.display()),
        ));
    }
    let store = EventStore::open(&path).map_err(store_error)?;
    Ok((path, store))
}

fn compact(
    args: &LedgerCompactArgs,
    explicit: Option<&std::path::Path>,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let (path, mut store) = open_existing(explicit)?;
    let report = store.verify().map_err(store_error)?;
    if !report.is_intact() {
        let (seq, reason) = report
            .first_break
            .as_ref()
            .map_or((0, "unknown".to_owned()), |b| (b.seq, b.reason.to_string()));
        return Ok(Dispatched::failure(
            CliError::validation(
                "store",
                format!("ledger hash chain is broken at seq {seq} ({reason}); refusing to compact"),
            ),
            EXIT_BROKEN,
        ));
    }
    let keep = usize::try_from(args.keep_snapshots).map_err(|_| {
        CliError::validation(
            "keepSnapshots",
            "snapshot retention is out of range".to_owned(),
        )
    })?;
    let retention = store.compact_retention(keep).map_err(store_error)?;
    let checkpoint = store.checkpoint_wal().map_err(store_error)?;
    if !out.is_json() {
        out.text(&format!(
            "kept {} snapshot(s), removed {}, checkpointed {} of {} WAL frame(s) to {}",
            retention.kept,
            retention.removed,
            checkpoint.checkpointed_frames,
            checkpoint.log_frames,
            path_text(&path)
        ))?;
    }
    Ok(Dispatched::done(json!({
        "store": path_text(&path),
        "verifiedEvents": report.checked,
        "keepSnapshots": args.keep_snapshots,
        "retention": retention,
        "checkpoint": checkpoint,
    })))
}

fn vacuum(explicit: Option<&std::path::Path>, out: &mut Output) -> Result<Dispatched, CliError> {
    let (path, mut store) = open_existing(explicit)?;
    if !store.quick_check().map_err(store_error)? {
        return Err(CliError::validation(
            "store",
            format!(
                "SQLite quick_check failed for {}; refusing to vacuum until the file is repaired or replaced",
                path.display()
            ),
        ));
    }
    let report = store.vacuum().map_err(store_error)?;
    if !out.is_json() {
        out.text(&format!(
            "vacuumed {}: {} -> {} bytes (reclaimed {}), {} -> {} page(s), checkpointed {} WAL frame(s)",
            path_text(&path),
            report.bytes_before,
            report.bytes_after,
            report.reclaimed_bytes,
            report.pages_before,
            report.pages_after,
            report.checkpoint.checkpointed_frames
        ))?;
    }
    Ok(Dispatched::done(json!({
        "store": path_text(&path),
        "vacuum": report,
    })))
}
