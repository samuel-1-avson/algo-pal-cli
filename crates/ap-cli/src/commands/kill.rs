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
//! The level is account-wide (D-049 (5)). `--book` selects the book reported by
//! the command; the service's `FLATTEN` obligation still closes every book,
//! which is what the level means. The returned order ids are grouped by their
//! real book rather than silently attributed to the requested one.
//!
//! The store has no kind index yet, so `status` scans the log in batches and
//! keeps the last `KILL_SWITCH_SET` it sees. That is linear in the log size, on
//! a local single-operator ledger, which is the right trade until a projection
//! table exists.
//!
//! A missing ledger reads as `off`: no event recorded a level, so there is
//! nothing to report and nothing was armed.

use std::path::Path;

use ap_core::{KillSwitchLevel, LedgerEvent, OrderId};
use ap_store::{EventStore, StoredEvent};
use serde_json::{Value, json};

use crate::cli::{KillArgs, KillCommand, KillSetArgs};
use crate::error::CliError;
use crate::output::Output;

use super::Dispatched;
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

/// Print the level recorded by the last `KILL_SWITCH_SET`, or `off`.
fn status(store: Option<&Path>, out: &mut Output) -> Result<Dispatched, CliError> {
    let path = super::ledger::resolve_store_path(store)?;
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
    let last = last_kill_switch(&event_store)?;
    if let Some(event) = &last {
        let (level, reason) = kill_switch_facts(event);
        out.text(&format!("kill switch: {}", level_name(level)))?;
        out.text(&format!(
            "recorded as seq {} at {}: {reason}",
            event.seq, event.entry.at
        ))?;
        Ok(Dispatched::done(json!({
            "store": path_text(&path),
            "present": true,
            "level": level_name(level),
            "reason": reason,
            "seq": event.seq,
        })))
    } else {
        out.text("kill switch: off")?;
        out.text(&format!("no kill-switch event in {}", path.display()))?;
        Ok(Dispatched::done(json!({
            "store": path_text(&path),
            "present": true,
            "level": "off",
            "reason": null,
            "seq": null,
        })))
    }
}

/// Drive the OMS kill switch and report the new level plus any flatten orders.
fn set(
    level: Option<KillSwitchLevel>,
    args: &KillSetArgs,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let requested_book = parse_book(&args.book)?;
    let mut service = open_service(&context, None)?;
    let now = now_ms();

    let order_ids = match service.set_kill_switch(cli_actor(), level, now) {
        Ok(order_ids) => order_ids,
        Err(error) => {
            let (error, exit) = oms_failure(error);
            return Ok(Dispatched::failure(error, exit));
        }
    };
    let seq = service
        .store()
        .head()
        .map_err(super::ledger::store_error)?
        .seq;

    let orders = flatten_orders(&service, &context, &order_ids);
    out.text(&format!(
        "kill switch: {} (reason: {}; recorded as seq {seq})",
        level_name(level),
        args.reason
    ))?;
    for order in &orders {
        out.text(&format!(
            "flatten {}  {}  {}  {}",
            order.book, order.order_id, order.symbol, order.side
        ))?;
    }
    if level == Some(KillSwitchLevel::Flatten) && orders.is_empty() {
        out.text(&format!("no open position on {requested_book} to flatten"))?;
    }

    Ok(Dispatched::done(json!({
        "store": path_text(&context.store_path),
        "account": context.account.to_string(),
        "level": level_name(level),
        "reason": args.reason,
        "book": requested_book.to_string(),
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
    service: &ap_oms::OmsService,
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

    use super::level_name;

    #[test]
    fn every_level_has_a_stable_cli_label() {
        assert_eq!(level_name(None), "off");
        assert_eq!(level_name(Some(KillSwitchLevel::HaltNew)), "halt");
        assert_eq!(level_name(Some(KillSwitchLevel::Flatten)), "flatten");
        assert_eq!(level_name(Some(KillSwitchLevel::Disconnect)), "disconnect");
    }
}
