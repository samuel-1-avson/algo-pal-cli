//! `algopal kill status|halt|flatten|off` (P5-T15).
//!
//! The kill switch is ledger state, not configuration: `halt`, `flatten` and
//! `off` drive [`OmsService::set_kill_switch`], which appends a
//! [`LedgerEvent::KillSwitchSet`] entry (and, for `flatten`, submits the
//! reduce-only closing orders and returns their ids). `status` reports the
//! level of the **last** such entry. Nothing here edits `config.toml`; the
//! config's static limits and the recorded level are separate facts, and the
//! ledger is the auditable one (D-035).
//!
//! When a daemon owns the store it also owns the kill switch: `halt`,
//! `flatten`, `off` and `status` are sent to it over IPC (`kill.set`,
//! `kill.status`) and its reply is replayed here, so the printed lines, the
//! `--json` payload and the exit status are the ones the direct path produces.
//! Without a daemon the command writes the store itself.
//!
//! The level is account-wide (D-049 (5), D-REM-2). `--book` selects the book
//! reported by the command and never narrows what the level does; the service's
//! `FLATTEN` obligation still closes every book, which is what the level means.
//! The returned order ids are grouped by their real book rather than silently
//! attributed to the requested one.
//!
//! The store has no kind index yet, so `status` scans the log in batches and
//! keeps the last `KILL_SWITCH_SET` it sees. That is linear in the log size, on
//! a local single-operator ledger, which is the right trade until a projection
//! table exists.
//!
//! A missing ledger reads as `off`: no event recorded a level, so there is
//! nothing to report and nothing was armed.

use std::path::Path;

use ap_api::ipc::{self, Endpoint};
use ap_api::{METHOD_KILL_SET, METHOD_KILL_STATUS};
use ap_core::{BookId, KillSwitchLevel, LedgerEvent, OrderId};
use ap_oms::OmsService;
use ap_store::{EventStore, StoredEvent};
use serde_json::{Value, json};

use crate::cli::{KillArgs, KillCommand, KillSetArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::daemon;
use super::ledger::{
    LedgerContext, cli_actor, now_ms, oms_failure, open_service, parse_book, path_text, store_error,
};

/// Number of rows `status` reads per batch while scanning for the last level.
const SCAN_BATCH: usize = 512;

/// Run a `kill` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the store cannot be opened, read, or appended to.
pub fn run(args: &KillArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        KillCommand::Status(args) => status(args.store.as_deref(), out),
        KillCommand::Halt(args) => set(Some(KillSwitchLevel::HaltNew), args, out),
        KillCommand::Flatten(args) => set(Some(KillSwitchLevel::Flatten), args, out),
        KillCommand::Off(args) => set(None, args, out),
    }
}

/// CLI label of a kill-switch level; `off` means "no level set".
///
/// These are the words this command accepts (`halt`, `flatten`, `off`) plus
/// `disconnect`, which no CLI action sets but a future engine or config can
/// record; an unknown future level prints as `unknown` instead of being
/// silently folded into `off`.
pub fn level_name(level: Option<KillSwitchLevel>) -> &'static str {
    match level {
        None => "off",
        Some(KillSwitchLevel::HaltNew) => "halt",
        Some(KillSwitchLevel::Flatten) => "flatten",
        Some(KillSwitchLevel::Disconnect) => "disconnect",
        Some(_) => "unknown",
    }
}

/// Parse the wire spelling of a kill-switch level; `off` clears the switch.
///
/// This is the inverse of [`level_name`] for the three words the CLI accepts.
/// `disconnect` is not settable from the command line, so it is refused here
/// rather than folded into another level.
///
/// # Errors
///
/// Returns a validation error naming `level` for a word this build does not
/// accept.
pub fn parse_level(raw: &str) -> Result<Option<KillSwitchLevel>, CliError> {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "off" => Ok(None),
        "halt" => Ok(Some(KillSwitchLevel::HaltNew)),
        "flatten" => Ok(Some(KillSwitchLevel::Flatten)),
        _ => Err(CliError::validation(
            "level",
            format!("expected `halt`, `flatten` or `off`, got {trimmed:?}"),
        )),
    }
}

/// Print the level recorded by the last `KILL_SWITCH_SET`, or `off`.
///
/// A live daemon owns the store it is reading, so the answer comes from it. The
/// endpoint is derived from the store path alone: `status` stays readable
/// without loading the configuration, exactly as it is today.
fn status(store: Option<&Path>, out: &mut Output) -> Result<Dispatched, CliError> {
    let path = super::ledger::resolve_store_path(store)?;
    let endpoint = Endpoint::for_store(&path);
    if ipc::is_live(&endpoint) {
        return daemon::route_to(&endpoint, METHOD_KILL_STATUS, &json!({}), out);
    }
    if !path.exists() {
        out.text(&format!("no ledger at {}", path.display()))?;
        out.text("kill switch: off")?;
        return Ok(Dispatched::done(json!({
            "store": path_text(&path),
            "present": false,
            "level": "off",
            "reason": null,
            "seq": null,
        })));
    }

    let event_store = EventStore::open(&path).map_err(store_error)?;
    status_in(&event_store, &path, out)
}

/// Report the level recorded in `store`, the log the daemon owns while it runs.
///
/// The direct command and the daemon both call this, so both print the same
/// lines for the same ledger.
///
/// # Errors
///
/// Returns a [`CliError`] when the log cannot be read or a printed line cannot
/// be written.
pub fn status_in(
    store: &EventStore,
    path: &Path,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let last = last_kill_switch(store)?;
    if let Some(event) = &last {
        let (level, reason) = kill_switch_facts(event);
        out.text(&format!("kill switch: {}", level_name(level)))?;
        out.text(&format!(
            "recorded as seq {} at {}: {reason}",
            event.seq, event.entry.at
        ))?;
        Ok(Dispatched::done(json!({
            "store": path_text(path),
            "present": true,
            "level": level_name(level),
            "reason": reason,
            "seq": event.seq,
        })))
    } else {
        out.text("kill switch: off")?;
        out.text(&format!("no kill-switch event in {}", path.display()))?;
        Ok(Dispatched::done(json!({
            "store": path_text(path),
            "present": true,
            "level": "off",
            "reason": null,
            "seq": null,
        })))
    }
}

/// Drive the OMS kill switch, or hand the request to the daemon that owns it.
fn set(
    level: Option<KillSwitchLevel>,
    args: &KillSetArgs,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let requested_book = parse_book(&args.book)?;
    if daemon::is_running(&context) {
        return daemon::route(
            &context,
            METHOD_KILL_SET,
            &json!({
                "level": level_name(level),
                "reason": args.reason.as_str(),
                "book": requested_book.to_string(),
            }),
            out,
        );
    }
    let mut service = open_service(&context, None)?;
    set_in(
        &mut service,
        &context,
        level,
        &args.reason,
        requested_book,
        out,
    )
}

/// Set the level through `service` and report the new level plus any flatten
/// orders.
///
/// The direct command and the daemon both call this, so both append the same
/// entry for the same request. The level is account-wide (D-REM-2); `book` only
/// labels the report.
///
/// # Errors
///
/// Returns a [`CliError`] when the store cannot be read after the write, or
/// when a printed line cannot be written. An OMS refusal is returned as a
/// [`Dispatched::failure`] with its own exit status, not as an error.
pub fn set_in(
    service: &mut OmsService,
    context: &LedgerContext,
    level: Option<KillSwitchLevel>,
    reason: &str,
    book: BookId,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let now = now_ms();
    let before = service
        .store()
        .head()
        .map_err(super::ledger::store_error)?
        .seq;

    let order_ids = match service.set_kill_switch_because(cli_actor(), level, reason, now) {
        Ok(order_ids) => order_ids,
        Err(error) => {
            let (error, exit) = oms_failure(error);
            return Ok(Dispatched::failure(error, exit));
        }
    };
    // Report the entry itself. A flatten or a halt writes more after it, and the
    // service may have recorded the reason in a cleaner form than it was given.
    let recorded = service
        .store()
        .read_range(before.saturating_add(1), SCAN_BATCH)
        .map_err(super::ledger::store_error)?
        .into_iter()
        .find(|event| matches!(event.entry.event, LedgerEvent::KillSwitchSet { .. }))
        .ok_or_else(|| {
            CliError::new(
                ErrorKind::Config,
                "the kill switch was set, but its ledger entry cannot be found".to_owned(),
            )
        })?;
    let seq = recorded.seq;
    let (_, reason) = kill_switch_facts(&recorded);

    let orders = flatten_orders(service, context, &order_ids);
    out.text(&format!(
        "kill switch: {} (reason: {reason}; recorded as seq {seq})",
        level_name(level)
    ))?;
    for order in &orders {
        out.text(&format!(
            "flatten {}  {}  {}  {}",
            order.book, order.order_id, order.symbol, order.side
        ))?;
    }
    if level == Some(KillSwitchLevel::Flatten) && orders.is_empty() {
        out.text(&format!("no open position on {book} to flatten"))?;
    }

    Ok(Dispatched::done(json!({
        "store": path_text(&context.store_path),
        "account": context.account.to_string(),
        "level": level_name(level),
        "reason": reason,
        "book": book.to_string(),
        "seq": seq,
        "orderIds": order_ids.iter().map(ToString::to_string).collect::<Vec<String>>(),
        "orders": orders.iter().map(FlattenOrder::to_json).collect::<Vec<Value>>(),
    })))
}

/// One flatten order's identity, grouped by the book that owns it.
struct FlattenOrder {
    order_id: OrderId,
    book: String,
    symbol: String,
    side: String,
}

impl FlattenOrder {
    /// Machine representation.
    fn to_json(&self) -> Value {
        json!({
            "orderId": self.order_id.to_string(),
            "book": self.book,
            "symbol": self.symbol,
            "side": self.side,
        })
    }
}

/// Look up the book, symbol and side of every submitted flatten order.
fn flatten_orders(
    service: &OmsService,
    context: &LedgerContext,
    order_ids: &[OrderId],
) -> Vec<FlattenOrder> {
    let account = service.projection().account(&context.account);
    order_ids
        .iter()
        .map(|order_id| {
            let state = account.and_then(|account| account.ledger.orders.get(order_id));
            FlattenOrder {
                order_id: *order_id,
                book: state.map_or_else(
                    || context.account.to_string(),
                    |order| order.book.to_string(),
                ),
                symbol: state.map_or_else(String::new, |order| order.symbol.clone()),
                side: state.map_or_else(String::new, |order| match order.side {
                    ap_core::enums::OrderSide::Buy => "BUY".to_owned(),
                    ap_core::enums::OrderSide::Sell => "SELL".to_owned(),
                    _ => "UNKNOWN".to_owned(),
                }),
            }
        })
        .collect()
}

/// Scan the log in `seq` order and return the last `KILL_SWITCH_SET` event.
fn last_kill_switch(store: &EventStore) -> Result<Option<StoredEvent>, CliError> {
    let mut from = 1_u64;
    let mut last = None;
    loop {
        let batch = store.read_range(from, SCAN_BATCH).map_err(store_error)?;
        let Some(last_event) = batch.last() else {
            return Ok(last);
        };
        from = last_event.seq.saturating_add(1);
        for event in &batch {
            if matches!(event.entry.event, LedgerEvent::KillSwitchSet { .. }) {
                last = Some(event.clone());
            }
        }
        if batch.len() < SCAN_BATCH {
            return Ok(last);
        }
    }
}

/// The level and reason recorded by one `KILL_SWITCH_SET` entry.
///
/// `level` is `None` when the entry recorded `null` (the switch was turned off).
fn kill_switch_facts(event: &StoredEvent) -> (Option<KillSwitchLevel>, String) {
    match &event.entry.event {
        LedgerEvent::KillSwitchSet { level, reason } => (*level, reason.clone()),
        _ => (None, String::new()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use ap_core::KillSwitchLevel;

    use super::{level_name, parse_level};

    #[test]
    fn every_level_has_a_stable_cli_label() {
        assert_eq!(level_name(None), "off");
        assert_eq!(level_name(Some(KillSwitchLevel::HaltNew)), "halt");
        assert_eq!(level_name(Some(KillSwitchLevel::Flatten)), "flatten");
        assert_eq!(level_name(Some(KillSwitchLevel::Disconnect)), "disconnect");
    }

    #[test]
    fn the_wire_level_round_trips_through_its_label() {
        for level in [
            Some(KillSwitchLevel::HaltNew),
            Some(KillSwitchLevel::Flatten),
            None,
        ] {
            assert_eq!(parse_level(level_name(level)).unwrap(), level);
        }
    }

    #[test]
    fn an_unknown_or_missing_level_is_refused() {
        for word in ["", "disconnect", "halt-now", "halt new"] {
            let error = parse_level(word).unwrap_err();
            assert_eq!(error.field(), Some("level"), "{word:?} names the field");
        }
    }
}
