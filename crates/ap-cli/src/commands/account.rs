//! `algopal positions`, `orders` and `fills`: what the account holds, what is
//! still working, and what has traded (AP-019).
//!
//! The three commands only read. When a daemon owns the store it answers them
//! from the projection it already holds; without one the command restores the
//! projection itself. Both run [`show_in`], so the printed lines and the JSON
//! payload are the same either way.
//!
//! A missing ledger is an error and is never created: looking at an account must
//! not open one.
//!
//! # Lists are cut from the old end
//!
//! `--limit` keeps the newest rows and prints them oldest first, as `audit tail`
//! does. Rows that were left out are counted in the output, because a working
//! order that is silently missing from a list is an order nobody manages.

use std::path::Path;

use ap_api::{
    AccountListParams, METHOD_ACCOUNT_FILLS, METHOD_ACCOUNT_ORDERS, METHOD_ACCOUNT_POSITIONS,
};
use ap_core::BookId;
use ap_core::enums::OrderType;
use ap_oms::OmsService;
use ap_store::projection::AccountState;
use serde::Serialize;
use serde_json::{Value, json};

use crate::cli::{FillsArgs, OrdersArgs, PositionsArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::daemon;
use super::ledger::{LedgerContext, open_service, parse_book, path_text, projection_error};

/// Which list a command shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listing {
    /// Open positions, valued at the latest marks.
    Positions,
    /// Orders that are still working, or every order of the epoch.
    Orders,
    /// Executed trades.
    Fills,
}

impl Listing {
    /// The daemon method that answers this list.
    const fn method(self) -> &'static str {
        match self {
            Self::Positions => METHOD_ACCOUNT_POSITIONS,
            Self::Orders => METHOD_ACCOUNT_ORDERS,
            Self::Fills => METHOD_ACCOUNT_FILLS,
        }
    }

    /// The key of the rows in the JSON payload.
    const fn key(self) -> &'static str {
        match self {
            Self::Positions => "positions",
            Self::Orders => "orders",
            Self::Fills => "fills",
        }
    }
}

/// Which rows of a list the caller asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Filter {
    book: Option<BookId>,
    all: bool,
    limit: Option<usize>,
}

impl Filter {
    /// Parse the filter of a daemon request or of the command line.
    ///
    /// # Errors
    ///
    /// Returns a validation error naming `book` when it is not a book.
    pub fn parse(params: &AccountListParams) -> Result<Self, CliError> {
        Ok(Self {
            book: params.book.as_deref().map(parse_book).transpose()?,
            all: params.all,
            limit: params.limit,
        })
    }

    fn wants(&self, book: BookId) -> bool {
        self.book.is_none_or(|wanted| wanted == book)
    }
}

/// Run `positions`.
///
/// # Errors
///
/// Returns a [`CliError`] when the ledger is missing or cannot be read.
pub fn positions(args: &PositionsArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let params = AccountListParams {
        book: args.book.clone(),
        ..AccountListParams::default()
    };
    run(Listing::Positions, &params, args.store.as_deref(), out)
}

/// Run `orders`.
///
/// # Errors
///
/// Returns a [`CliError`] when the ledger is missing or cannot be read.
pub fn orders(args: &OrdersArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let params = AccountListParams {
        book: args.book.clone(),
        all: args.all,
        limit: Some(args.limit),
    };
    run(Listing::Orders, &params, args.store.as_deref(), out)
}

/// Run `fills`.
///
/// # Errors
///
/// Returns a [`CliError`] when the ledger is missing or cannot be read.
pub fn fills(args: &FillsArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let params = AccountListParams {
        book: args.book.clone(),
        all: false,
        limit: Some(args.limit),
    };
    run(Listing::Fills, &params, args.store.as_deref(), out)
}

/// Ask the daemon that owns the store, or read the store directly.
fn run(
    listing: Listing,
    params: &AccountListParams,
    store: Option<&Path>,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(store)?;
    let filter = Filter::parse(params)?;
    if daemon::is_running(&context) {
        let params = serde_json::to_value(params)
            .map_err(|error| CliError::validation("params", error.to_string()))?;
        return daemon::route(&context, listing.method(), &params, out);
    }
    require_ledger(&context)?;
    let service = open_service(&context, None)?;
    show_in(&service, &context, listing, &filter, out)
}

/// Refuse to go on when there is no ledger file: opening one would create it.
///
/// # Errors
///
/// Returns a [`CliError`] naming the path.
pub fn require_ledger(context: &LedgerContext) -> Result<(), CliError> {
    if context.store_path.exists() {
        return Ok(());
    }
    Err(not_open(context, "no ledger at"))
}

/// The error for an account this ledger does not hold.
fn not_open(context: &LedgerContext, why: &str) -> CliError {
    CliError::new(
        ErrorKind::Config,
        format!(
            "account {} is not open: {why} {}",
            context.account,
            path_text(&context.store_path)
        ),
    )
}

/// Print one list from `service` and return it as JSON.
///
/// The direct commands and the daemon both call this.
///
/// # Errors
///
/// Returns a [`CliError`] when the account is not open, a position cannot be
/// valued, or a line cannot be printed.
pub fn show_in(
    service: &OmsService,
    context: &LedgerContext,
    listing: Listing,
    filter: &Filter,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let account = service
        .projection()
        .account(&context.account)
        .ok_or_else(|| not_open(context, "no ACCOUNT_OPENED entry in"))?;
    let mut rows = match listing {
        Listing::Positions => position_rows(service, context, account, filter)?,
        Listing::Orders => order_rows(service, account, filter),
        Listing::Fills => fill_rows(account, filter),
    };
    let total = rows.len();
    let left_out = filter.limit.map_or(0, |limit| total.saturating_sub(limit));
    rows.drain(..left_out);

    if rows.is_empty() {
        out.text(match (listing, filter.all) {
            (Listing::Positions, _) => "no open positions",
            (Listing::Orders, false) => "no working orders (`--all` lists finished ones)",
            (Listing::Orders, true) => "no orders",
            (Listing::Fills, _) => "no fills",
        })?;
    }
    if left_out > 0 {
        out.text(&format!(
            "{left_out} older {} not shown; raise --limit to see them",
            listing.key()
        ))?;
    }
    for row in &rows {
        out.text(&row.line)?;
    }
    Ok(Dispatched::done(json!({
        "store": path_text(&context.store_path),
        "account": context.account.to_string(),
        "total": total,
        listing.key(): rows.into_iter().map(|row| row.data).collect::<Vec<Value>>(),
    })))
}

/// One row of a list, for people and for programs.
struct Row {
    line: String,
    data: Value,
}

/// Open positions by book and symbol, valued at the latest marks.
fn position_rows(
    service: &OmsService,
    context: &LedgerContext,
    account: &AccountState,
    filter: &Filter,
) -> Result<Vec<Row>, CliError> {
    let valuation = service
        .projection()
        .valuation(&context.account)
        .map_err(projection_error)?;
    let rows = valuation
        .total
        .positions
        .iter()
        .filter(|position| filter.wants(position.book))
        .map(|position| {
            let side = if position.qty.is_positive() {
                "LONG"
            } else {
                "SHORT"
            };
            let marked_at = account
                .marks
                .get(&position.symbol)
                .map(|mark| mark.observed_at);
            Row {
                line: format!(
                    "{}  {side} {} @ {}  mark {} ({})  unrealized ${}  fees ${}  book {}",
                    position.symbol,
                    position.qty,
                    position.avg_entry,
                    position.mark,
                    marked_at.map_or_else(|| "unknown time".to_owned(), |at| at.to_string()),
                    position.unrealized_pnl,
                    position.fees_paid,
                    position.book
                ),
                data: json!({
                    "book": position.book.to_string(),
                    "symbol": position.symbol,
                    "side": side,
                    "qty": position.qty.to_string(),
                    "avgEntry": position.avg_entry.to_string(),
                    "mark": position.mark.to_string(),
                    "markAt": marked_at.map(jiff::Timestamp::as_millisecond),
                    "marketValue": position.market_value.to_string(),
                    "unrealizedPnl": position.unrealized_pnl.to_string(),
                    "realizedPnl": position.realized_pnl.to_string(),
                    "feesPaid": position.fees_paid.to_string(),
                    "lockedMargin": position.locked_margin.to_string(),
                    "openedAt": position.opened_at.as_millisecond(),
                    "updatedAt": position.updated_at.as_millisecond(),
                }),
            }
        })
        .collect();
    Ok(rows)
}

/// Orders by submission, oldest first.
fn order_rows(service: &OmsService, account: &AccountState, filter: &Filter) -> Vec<Row> {
    let mut orders: Vec<_> = account
        .ledger
        .orders
        .iter()
        .filter(|(_, state)| filter.wants(state.book))
        .filter(|(_, state)| filter.all || state.phase.is_open())
        .collect();
    orders.sort_by_key(|(id, state)| (state.submitted_at, **id));
    orders
        .into_iter()
        .map(|(id, state)| {
            // The projection keeps what an order became; what it asked for is
            // in the order itself.
            let order = service.order(*id);
            let kind = order.map_or_else(|| "ORDER".to_owned(), |order| wire(&order.order_type));
            let limit = order
                .filter(|order| matches!(order.order_type, OrderType::Limit | OrderType::StopLimit))
                .map(|order| order.requested_price.to_string());
            let stop = order
                .and_then(|order| order.stop_price)
                .map(|price| price.to_string());
            let reduce_only = order.is_some_and(|order| order.reduce_only);
            let status = wire(&state.phase);

            let at = |label: &str, price: Option<String>| {
                price.map_or_else(String::new, |price| format!(" {label} {price}"))
            };
            let average = state.avg_fill_price.map(|price| price.to_string());
            let mut parts = vec![
                id.to_string(),
                state.symbol.clone(),
                format!(
                    "{} {kind} {}{}{}",
                    wire(&state.side),
                    state.qty,
                    at("@", limit.clone()),
                    at("stop", stop.clone())
                ),
                format!("filled {}{}", state.filled_qty, at("@", average)),
                status.clone(),
            ];
            if reduce_only {
                parts.push("reduce-only".to_owned());
            }
            if state.cancel_requested && state.phase.is_open() {
                parts.push("cancel requested".to_owned());
            }
            parts.push(format!("book {}", state.book));
            parts.push(state.submitted_at.to_string());

            Row {
                line: parts.join("  "),
                data: json!({
                    "orderId": id.to_string(),
                    "intentId": state.intent_id.to_string(),
                    "book": state.book.to_string(),
                    "symbol": state.symbol,
                    "side": wire(&state.side),
                    "type": kind,
                    "timeInForce": order
                        .and_then(|order| order.time_in_force)
                        .map(|time_in_force| wire(&time_in_force)),
                    "qty": state.qty.to_string(),
                    "filledQty": state.filled_qty.to_string(),
                    "limitPrice": limit,
                    "stopPrice": stop,
                    "avgFillPrice": state.avg_fill_price.map(|price| price.to_string()),
                    "reduceOnly": reduce_only,
                    "status": status,
                    "cancelRequested": state.cancel_requested,
                    "submittedAt": state.submitted_at.as_millisecond(),
                    "updatedAt": state.updated_at.as_millisecond(),
                }),
            }
        })
        .collect()
}

/// Fills by execution time, oldest first.
fn fill_rows(account: &AccountState, filter: &Filter) -> Vec<Row> {
    let mut fills: Vec<_> = account
        .ledger
        .fills
        .iter()
        .filter(|(_, fill)| filter.wants(fill.book))
        .collect();
    fills.sort_by_key(|(id, fill)| (fill.filled_at, **id));
    fills
        .into_iter()
        .map(|(id, fill)| Row {
            line: format!(
                "{}  {}  {} {} @ {}  fee ${}  realized ${}  order {}  book {}",
                fill.filled_at,
                fill.symbol,
                wire(&fill.side),
                fill.qty,
                fill.price,
                fill.fee_usd,
                fill.realized_pnl,
                fill.order_id,
                fill.book
            ),
            data: json!({
                "fillId": id.to_string(),
                "orderId": fill.order_id.to_string(),
                "book": fill.book.to_string(),
                "symbol": fill.symbol,
                "side": wire(&fill.side),
                "qty": fill.qty.to_string(),
                "price": fill.price.to_string(),
                "feeUsd": fill.fee_usd.to_string(),
                "realizedPnl": fill.realized_pnl.to_string(),
                "filledAt": fill.filled_at.as_millisecond(),
            }),
        })
        .collect()
}

/// The wire spelling of an enum, such as `PARTIALLY_FILLED`.
pub fn wire<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => name,
        _ => "UNKNOWN".to_owned(),
    }
}
