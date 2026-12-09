//! `algopal mark set <SYMBOL> <PRICE>` (operator).
//!
//! Records a mark: the account's `MARK_UPDATED` entry. `order confirm` and the
//! risk checks read the latest mark from the store, so until the engine feeds
//! marks (B-52) this is how a paper order gets a price it can be confirmed at.
//!
//! When a daemon owns the store the write is sent to it, and the daemon records
//! the mark in its own quote source so the next preview sees the new price.
//!
//! The write goes through [`OmsService::update_mark`](ap_oms::OmsService::update_mark),
//! which refuses an unknown instrument and a price that is not strictly
//! positive. The symbol accepts the short form (`BTC`), like `order preview`,
//! and the price is an exact decimal, never a float.

use ap_core::money::Price;
use ap_oms::OmsService;
use jiff::Timestamp;
use serde_json::json;

use crate::cli::{MarkArgs, MarkCommand, MarkSetArgs};
use crate::error::CliError;
use crate::output::Output;

use super::Dispatched;
use super::daemon;
use super::ledger::{
    LedgerContext, cli_actor, now_ms, oms_failure, open_service, path_text, store_error,
};
use super::order::parse_price;

/// Run a `mark` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the store cannot be opened, read, or appended to,
/// or when the price is not a positive decimal.
pub fn run(args: &MarkArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        MarkCommand::Set(args) => set(args, out),
    }
}

/// Record one mark, or hand it to the daemon that owns the store.
fn set(args: &MarkSetArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let symbol = super::canonical_symbol(&args.symbol);
    let price = parse_price(&args.price)?;
    if daemon::is_running(&context) {
        return daemon::route(
            &context,
            "mark.set",
            &json!({ "symbol": symbol, "price": price.to_string() }),
            out,
        );
    }
    let mut service = open_service(&context, None)?;
    mark_set_in(&mut service, &context, &symbol, price, now_ms(), out)
}

/// Record one mark through `service` and report it with the sequence number it
/// was written at.
///
/// The direct command and the daemon both call this, so both write the same
/// entry for the same request.
///
/// # Errors
///
/// Returns a [`CliError`] when the store cannot be read after the write, or when
/// the printed line cannot be written.
pub fn mark_set_in(
    service: &mut OmsService,
    context: &LedgerContext,
    symbol: &str,
    price: Price,
    now: Timestamp,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    if let Err(error) = service.update_mark(cli_actor(), symbol, price, now, now) {
        let (error, exit) = oms_failure(error);
        return Ok(Dispatched::failure(error, exit));
    }
    let seq = service.store().head().map_err(store_error)?.seq;

    out.text(&format!("mark {symbol} = {price} (recorded as seq {seq})"))?;
    Ok(Dispatched::done(json!({
        "store": path_text(&context.store_path),
        "account": context.account.to_string(),
        "symbol": symbol,
        "price": price.to_string(),
        "observedAt": now.to_string(),
        "seq": seq,
    })))
}
