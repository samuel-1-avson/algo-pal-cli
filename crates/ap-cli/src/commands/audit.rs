//! `algopal audit verify|tail` over the local event store (P5-T15).
//!
//! The commands run in-process against the same SQLite file the engine writes
//! (`<data dir>/ledger.sqlite` by default). They never create the store: a
//! missing default file means there is nothing to verify or tail yet, which is
//! a normal first-run state, so both commands say `no ledger at <path>` and
//! exit zero. An explicit `--store <path>` that does not exist is different:
//! the caller named a ledger to verify and it is absent, so `verify` fails
//! closed with a `config` error (AP-027) instead of reporting a pass.
//!
//! `verify` recomputes the BLAKE3 chain row by row and stops at the first break
//! (D-032). A broken chain is **not** a transport failure: the report is the
//! result, so it is printed like any other output and the process exits
//! [`EXIT_BROKEN`] (`2`) to tell scripts apart from an I/O or schema error
//! (`1`). `tail` prints the last events in ascending `seq` order, one line per
//! event, with the facts that matter for a paper-ledger review.

use std::path::Path;

use ap_config::secrets::SecretStore;
use ap_core::{Clock, LedgerEvent, OrderProgress, WallClock};
use ap_store::export::{
    AUDIT_SIGNING_KEY_NAME, BundleError, export_audit_bundle, parse_signing_key,
};
use ap_store::{ChainHead, EventStore, StoredEvent};
use secrecy::ExposeSecret;
use serde_json::{Value, json};

use crate::cli::{AuditArgs, AuditCommand, AuditExportArgs, AuditTailArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::kill::level_name;
use super::ledger::{path_text, resolve_store_path, store_error};

/// Largest number of events `audit tail` prints; a bigger `--limit` is capped.
pub const MAX_TAIL: usize = 500;

/// Exit status when the hash chain is broken.
pub const EXIT_BROKEN: u8 = 2;

/// Run an `audit` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the store cannot be opened or read, or when
/// `--limit` is zero.
pub fn run(args: &AuditArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        AuditCommand::Verify(args) => verify(args.store.as_deref(), out),
        AuditCommand::Tail(args) => tail(args, out),
        AuditCommand::Export(args) => export(args, out),
    }
}

/// Write a signed audit bundle to `--out` or stdout.
///
/// The signing key is read from the OS keyring entry `audit_signing_key` (or
/// `ALGOPAL_SECRET_AUDIT_SIGNING_KEY` when the keyring is unavailable). A
/// broken chain is refused before any file is written.
fn export(args: &AuditExportArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let path = resolve_store_path(args.store.as_deref())?;
    if !path.exists() {
        return Err(CliError::new(
            ErrorKind::Config,
            format!("no ledger at {}; nothing to export", path.display()),
        ));
    }
    let event_store = EventStore::open(&path).map_err(store_error)?;
    let report = event_store.verify().map_err(store_error)?;
    if !report.is_intact() {
        let (seq, reason) = report
            .first_break
            .as_ref()
            .map_or((0, "unknown".to_owned()), |b| (b.seq, b.reason.to_string()));
        return Ok(Dispatched::failure(
            CliError::validation(
                "store",
                format!(
                    "the ledger hash chain is broken at seq {seq} ({reason}); refusing to export"
                ),
            ),
            EXIT_BROKEN,
        ));
    }
    let secret_store = SecretStore::default();
    let key_text = secret_store
        .get(AUDIT_SIGNING_KEY_NAME)
        .map_err(|error| CliError::new(ErrorKind::Config, error.to_string()))?
        .ok_or_else(|| CliError::new(ErrorKind::Config, BundleError::MissingKey.to_string()))?;
    let key = parse_signing_key(key_text.expose_secret())
        .map_err(|error| CliError::validation("signingKey", error.to_string()))?;
    let exported_at_ms = WallClock.now().as_millisecond();
    let bundle =
        export_audit_bundle(&event_store, &key, exported_at_ms).map_err(|error| match error {
            BundleError::ChainBroken { seq, reason } => CliError::validation(
                "store",
                format!(
                    "the ledger hash chain is broken at seq {seq} ({reason}); refusing to export"
                ),
            ),
            other => CliError::new(ErrorKind::Config, other.to_string()),
        })?;
    let rendered = serde_json::to_string_pretty(&bundle)
        .map_err(|error| CliError::new(ErrorKind::Output, error.to_string()))?;

    let out_path = if let Some(destination) = &args.out {
        if let Some(parent) = destination.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|error| {
                CliError::new(
                    ErrorKind::Output,
                    format!("cannot create {}: {error}", parent.display()),
                )
            })?;
        }
        let temporary = destination.with_extension("json.tmp");
        std::fs::write(&temporary, format!("{rendered}\n")).map_err(|error| {
            CliError::new(
                ErrorKind::Output,
                format!("cannot write {}: {error}", temporary.display()),
            )
        })?;
        std::fs::rename(&temporary, destination).map_err(|error| {
            let _ = std::fs::remove_file(&temporary);
            CliError::new(
                ErrorKind::Output,
                format!("cannot replace {}: {error}", destination.display()),
            )
        })?;
        Some(destination.clone())
    } else {
        if out.is_json() {
            // The envelope carries the complete bundle in `data`.
        } else {
            out.text(&rendered)?;
        }
        None
    };
    if let Some(destination) = &out_path
        && !out.is_json()
    {
        out.text(&format!(
            "exported {} events to {} ({} signature)",
            report.checked,
            destination.display(),
            bundle["manifest"]["keyId"].as_str().unwrap_or("unknown")
        ))?;
    }

    let mut data = bundle;
    if let Some(object) = data.as_object_mut() {
        object.insert(
            "out".to_owned(),
            out_path
                .as_ref()
                .map_or(Value::Null, |destination| json!(path_text(destination))),
        );
        object.insert("store".to_owned(), json!(path_text(&path)));
    }
    Ok(Dispatched::done(data))
}

/// Verify the whole hash chain and report the first break.
fn verify(store: Option<&Path>, out: &mut Output) -> Result<Dispatched, CliError> {
    let path = resolve_store_path(store)?;
    if !path.exists() {
        if store.is_some() {
            return Err(CliError::new(
                ErrorKind::Config,
                format!(
                    "no ledger at {}; `--store` must name an existing ledger file",
                    path.display()
                ),
            ));
        }
        out.text(&format!("no ledger at {}", path.display()))?;
        return Ok(Dispatched::done(absent_verify_payload(&path)));
    }

    let event_store = EventStore::open(&path).map_err(store_error)?;
    let report = event_store.verify().map_err(store_error)?;

    out.text(&format!("checked {} events", report.checked))?;
    if report.checked == 0 {
        out.text("verified range empty")?;
    } else {
        out.text(&format!("verified range 1..={}", report.checked))?;
    }
    out.text(&format!(
        "head seq {} {}",
        report.head.seq,
        report.head.hash_hex()
    ))?;
    if let Some(broken) = &report.first_break {
        out.text(&format!("BROKEN at seq {}: {}", broken.seq, broken.reason))?;
    }

    let data = json!({
        "store": path_text(&path),
        "present": true,
        "checked": report.checked,
        "head": {
            "seq": report.head.seq,
            "hash": report.head.hash_hex(),
        },
        "verifiedRange": {
            "fromSeq": 1,
            "toSeq": report.checked,
        },
        "intact": report.is_intact(),
        "break": report.first_break.as_ref().map(|broken| json!({
            "seq": broken.seq,
            "reason": broken.reason.to_string(),
        })),
    });

    let dispatched = Dispatched::done(data);
    Ok(if report.is_intact() {
        dispatched
    } else {
        dispatched.with_exit(EXIT_BROKEN)
    })
}

/// The JSON payload of `verify` when no store file exists.
fn absent_verify_payload(path: &Path) -> Value {
    json!({
        "store": path_text(path),
        "present": false,
        "checked": 0,
        "head": {
            "seq": ChainHead::GENESIS.seq,
            "hash": ChainHead::GENESIS.hash_hex(),
        },
        "verifiedRange": {
            "fromSeq": 0,
            "toSeq": 0,
        },
        "intact": true,
        "break": null,
    })
}

/// Print the last events, or follow the log until interrupted.
fn tail(args: &AuditTailArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    if args.limit == 0 {
        return Err(CliError::validation(
            "limit",
            "must be at least 1 event; the default is 20",
        ));
    }
    let limit = args.limit.min(MAX_TAIL);
    let path = resolve_store_path(args.store.as_deref())?;
    if !path.exists() {
        out.text(&format!("no ledger at {}", path.display()))?;
        return Ok(Dispatched::done(json!({
            "store": path_text(&path),
            "present": false,
            "limit": limit,
            "events": [],
        })));
    }

    let event_store = EventStore::open(&path).map_err(store_error)?;
    let events = event_store.tail(limit).map_err(store_error)?;
    let mut last_seq = 0;
    for event in &events {
        print_event(out, event)?;
        last_seq = event.seq;
    }

    if args.follow {
        if out.is_closed() {
            return Ok(follow_closed(&path, last_seq));
        }
        return follow(&event_store, out, limit, last_seq, &path);
    }

    Ok(Dispatched::done(json!({
        "store": path_text(&path),
        "present": true,
        "limit": limit,
        "events": events.iter().map(event_json).collect::<Vec<Value>>(),
    })))
}

/// Poll the store for new events and print them until the reader goes away.
///
/// A follow loop ends cleanly when its reader closes the pipe (B-70), as
/// `algopal audit tail --follow | head` does, and on `Ctrl-C`. `limit` bounds
/// each poll, not the total.
fn follow(
    store: &EventStore,
    out: &mut Output,
    limit: usize,
    mut last_seq: u64,
    path: &Path,
) -> Result<Dispatched, CliError> {
    loop {
        if out.is_closed() {
            return Ok(follow_closed(path, last_seq));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        let batch = store.tail(limit).map_err(store_error)?;
        let mut last = last_seq;
        for event in &batch {
            if event.seq > last {
                print_event(out, event)?;
                last = event.seq;
            }
            if out.is_closed() {
                return Ok(follow_closed(path, last));
            }
        }
        last_seq = last;
    }
}

/// Payload returned when a follow ends because its reader closed the pipe.
fn follow_closed(path: &Path, last_seq: u64) -> Dispatched {
    Dispatched::done(json!({
        "store": path_text(path),
        "present": true,
        "follow": true,
        "closed": true,
        "lastSeq": last_seq,
    }))
}

/// Print one human-readable event on one line.
pub(super) fn print_event(out: &mut Output, event: &StoredEvent) -> Result<(), CliError> {
    let entry = &event.entry;
    out.text(&format!(
        "{:>6}  {}  {:<24}  {:<10}  {:<20}  {}",
        event.seq,
        entry.at,
        entry.event.kind(),
        entry.actor,
        book_or_account(event),
        summary(&entry.event),
    ))?;
    Ok(())
}

/// The book an event names, or the account when it names none.
fn book_or_account(event: &StoredEvent) -> String {
    event
        .entry
        .event
        .book()
        .map_or_else(|| event.entry.account.to_string(), |book| book.to_string())
}

/// A one-line summary of the event's payload facts.
fn summary(event: &LedgerEvent) -> String {
    match event {
        LedgerEvent::AccountOpened {
            currency,
            starting_cash,
            timezone,
        } => format!(
            "open {} starting {} tz {timezone}",
            currency.as_str(),
            starting_cash.amount()
        ),
        LedgerEvent::DayRolled {
            trading_day,
            start_of_day_equity,
            ..
        } => format!("day {trading_day} start {}", start_of_day_equity.amount()),
        LedgerEvent::RiskPolicySet { policy } => format!(
            "max order ${} daily loss {}% drawdown {}% gross {}x net {}x",
            policy.max_order_notional_usd,
            policy.max_daily_loss_pct,
            policy.max_account_drawdown_pct,
            policy.max_gross_leverage,
            policy.max_net_leverage
        ),
        LedgerEvent::KillSwitchSet { level, reason } => {
            format!("kill switch {} ({reason})", level_name(*level))
        }
        LedgerEvent::MarkUpdated { symbol, mark, .. } => {
            format!("mark {symbol} {mark}")
        }
        LedgerEvent::IntentCreated { book, intent } => format!(
            "intent {} {book} {} {} {} @ {} risk {}",
            intent.id,
            intent.symbol,
            side_name(intent.side),
            intent.qty,
            intent.reference_price,
            if intent.risk_evaluation.approved {
                "approved"
            } else {
                "blocked"
            }
        ),
        LedgerEvent::IntentConfirmed {
            intent_id,
            order_id,
        } => format!("intent {intent_id} -> order {order_id}"),
        LedgerEvent::IntentRejected { intent_id, reason } => {
            format!("intent {intent_id} rejected: {reason}")
        }
        LedgerEvent::IntentExpired { intent_id } => format!("intent {intent_id} expired"),
        LedgerEvent::OrderSubmitted { book, order } => format!(
            "order {} {book} {} {} {} {}",
            order.id,
            order.symbol,
            side_name(order.side),
            order.qty,
            order_type_name(order.order_type)
        ),
        LedgerEvent::OrderFilled { book, fill } => format!(
            "fill {} {book} order {} {} {} @ {} fee {}",
            fill.id, fill.order_id, fill.symbol, fill.qty, fill.fill_price, fill.fee_usd
        ),
        LedgerEvent::OrderAccepted { order_id, .. } => format!("order {order_id} accepted"),
        LedgerEvent::OrderProgressed { order_id, progress } => {
            format!("order {order_id} {}", progress_words(progress))
        }
        LedgerEvent::OrderRejected { order_id, reason } => {
            format!("order {order_id} rejected: {reason}")
        }
        LedgerEvent::OrderCancelRequested { order_id, .. } => {
            format!("order {order_id} cancel requested")
        }
        LedgerEvent::OrderCanceled { order_id } => format!("order {order_id} canceled"),
        LedgerEvent::OrderExpired { order_id } => format!("order {order_id} expired"),
        LedgerEvent::FeeCharged {
            order_id, amount, ..
        } => format!("order {order_id} fee {}", amount.amount()),
        LedgerEvent::FundingAccrued {
            symbol, cash_delta, ..
        } => format!("funding {symbol} {}", cash_delta.amount()),
        LedgerEvent::BorrowCharged { symbol, amount, .. } => {
            format!("borrow {symbol} {}", amount.amount())
        }
        LedgerEvent::CashDeposited { amount, .. } => {
            format!("deposit {}", amount.amount())
        }
        LedgerEvent::CashWithdrawn { amount, .. } => {
            format!("withdrawal {}", amount.amount())
        }
        LedgerEvent::PaperAccountReset { epoch, .. } => {
            format!("paper reset to epoch {}", epoch.get())
        }
        LedgerEvent::BudgetSet { subject, .. } => format!("budget {subject}"),
        LedgerEvent::IntentApprovalRequested { intent_id } => {
            format!("intent {intent_id} approval requested")
        }
        LedgerEvent::IntentApproved { intent_id } => format!("intent {intent_id} approved"),
        _ => event.kind().to_owned(),
    }
}

/// What an `ORDER_PROGRESSED` entry says about its order.
fn progress_words(progress: &OrderProgress) -> String {
    let facts: Vec<String> = [
        progress.stop_triggered.then(|| "stop triggered".to_owned()),
        progress
            .trailing_extreme
            .map(|price| format!("best price {price}")),
        progress
            .queue_ahead
            .map(|qty| format!("{qty} ahead in the queue")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if facts.is_empty() {
        "resting".to_owned()
    } else {
        facts.join(", ")
    }
}

/// Machine representation of one stored event.
///
/// `entry` is the decoded canonical payload verbatim; the other fields are
/// denormalized for scripts that do not want to walk the entry.
pub(super) fn event_json(event: &StoredEvent) -> Value {
    let entry = &event.entry;
    json!({
        "seq": event.seq,
        "at": entry.at.as_millisecond(),
        "kind": entry.event.kind(),
        "actor": entry.actor.to_string(),
        "client": entry.caller_client.as_deref().unwrap_or("unknown"),
        "account": entry.account.to_string(),
        "book": entry.event.book().map(|book| book.to_string()),
        "epoch": entry.epoch.get(),
        "entry": serde_json::to_value(entry).unwrap_or(Value::Null),
    })
}

/// Wire name of an order side, for the one-line intent summary.
fn side_name(side: ap_core::enums::OrderSide) -> &'static str {
    match side {
        ap_core::enums::OrderSide::Buy => "BUY",
        ap_core::enums::OrderSide::Sell => "SELL",
        _ => "UNKNOWN",
    }
}

/// Wire name of an order type, for the one-line order summary.
fn order_type_name(order_type: ap_core::enums::OrderType) -> &'static str {
    match order_type {
        ap_core::enums::OrderType::Market => "MARKET",
        ap_core::enums::OrderType::Limit => "LIMIT",
        ap_core::enums::OrderType::StopLoss => "STOP",
        ap_core::enums::OrderType::StopLimit => "STOP_LIMIT",
        _ => "UNKNOWN",
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::{EXIT_BROKEN, absent_verify_payload};

    #[test]
    fn a_missing_store_reports_intact_zero_events() {
        let payload = absent_verify_payload(std::path::Path::new("ledger.sqlite"));

        assert_eq!(payload["present"], false);
        assert_eq!(payload["checked"], 0);
        assert_eq!(payload["intact"], true);
        assert_eq!(payload["head"]["seq"], 0);
        assert_eq!(
            payload["head"]["hash"].as_str().unwrap().len(),
            64,
            "the genesis hash is 32 bytes of hex"
        );
        assert!(payload["break"].is_null());
    }

    #[test]
    fn a_broken_chain_has_its_own_exit_status() {
        assert_eq!(EXIT_BROKEN, 2, "1 stays the CLI failure status");
    }
}
