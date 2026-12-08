//! `algopal order preview|confirm` over the local event store (P5-T15).
//!
//! Both commands drive the one [`OmsService`](ap_oms::OmsService) writer from
//! D-049: `preview` builds an intent, runs the corrected pre-trade evaluator
//! and appends `INTENT_CREATED` (plus `INTENT_REJECTED` when the verdict is
//! blocked); `confirm` re-reads the intent from the projection, checks the TTL,
//! re-fetches the mark, re-runs risk and appends `INTENT_CONFIRMED` /
//! `ORDER_SUBMITTED` or rejects.
//!
//! # Where the price comes from
//!
//! There is no market feed in this process. The service's quote source answers
//! from the account's latest `MARK_UPDATED` entry (see
//! [`super::ledger::StoreQuotes`]). `order preview --price` (alias `--limit`)
//! replaces that mark for the preview only, which is how an operator tests an
//! intended limit price before the feed exists; `order confirm` always re-reads
//! the store, exactly like the engine will.
//!
//! # Exit status
//!
//! A blocked preview or confirm exits [`EXIT_BLOCKED`] (`2`) and prints every
//! failed check. An expired, unknown or illegal intent exits
//! [`super::ledger::EXIT_STATE`] (`3`). Neither writes an order.

use ap_core::enums::{OrderSide, OrderType, TimeInForce};
use ap_core::money::{Price, Qty};
use ap_core::{IntentId, OrderId};
use ap_oms::{ConfirmOutcome, OmsError, PreviewRequest};
use serde_json::{Value, json};

use crate::cli::{OrderArgs, OrderCommand, OrderKind, OrderPreviewArgs, Side};
use crate::error::CliError;
use crate::output::Output;

use super::Dispatched;
use super::ledger::LedgerContext;
use super::ledger::{
    cli_actor, last_mark, now_ms, oms_failure, open_service, parse_book, path_text,
};

/// Run an `order` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the configuration cannot be loaded, an argument
/// is invalid, or the store cannot be opened.
pub fn run(args: &OrderArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        OrderCommand::Preview(args) => preview(args, out),
        OrderCommand::Confirm(args) => confirm(args, out),
    }
}

/// Evaluate one intent through the OMS, print it, and append the attempt.
#[allow(clippy::too_many_lines)]
fn preview(args: &OrderPreviewArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let book = parse_book(&args.book)?;
    let symbol = super::canonical_symbol(&args.symbol);
    let side = order_side(args.side);
    let qty = positive_qty(&args.qty)?;
    let order_type = order_type(args.order_type)?;
    let override_price = args.price.as_deref().map(parse_price).transpose()?;

    // A limit order needs a price even when the quote comes from the store;
    // using the latest mark is the only non-invented default.
    let limit_price = if order_type == OrderType::Limit && override_price.is_none() {
        Some(last_mark(&context, &symbol)?.ok_or_else(|| {
            CliError::validation(
                "price",
                format!("{symbol} has no mark in the ledger; pass --price for a limit order"),
            )
        })?)
    } else {
        override_price
    };

    let now = now_ms();
    let override_quote = override_price.map(|price| (symbol.as_str(), price));
    let mut service = open_service(&context, override_quote)?;
    let request = PreviewRequest {
        book,
        symbol: symbol.clone(),
        side,
        order_type,
        qty,
        limit_price,
        stop_price: None,
        trailing: None,
        time_force: Some(TimeInForce::Gtc),
        expires_at: None,
        reduce_only: args.reduce_only,
        client_order_id: client_order_id(now),
    };

    let intent = match service.preview(cli_actor(), request, now) {
        Ok(intent) => intent,
        Err(error) => return Ok(failure_from_oms(error)),
    };
    let seq = service
        .store()
        .head()
        .map_err(super::ledger::store_error)?
        .seq;

    out.text(&format!(
        "intent {}  {book}  {} {} {}",
        intent.id,
        intent.symbol,
        side_name(intent.side),
        order_type_name(intent.order_type)
    ))?;
    out.text(&format!(
        "qty {}  reference {}  limit {}",
        intent.qty,
        intent.reference_price,
        intent
            .limit_price
            .map_or_else(|| "-".to_owned(), |price| price.to_string())
    ))?;
    for check in &intent.risk_evaluation.checks {
        let status = if check.passed { "PASS" } else { "BLOCK" };
        out.text(&format!(
            "{status:<5}  {:<28}  {}",
            check.rule, check.detail
        ))?;
    }
    let verdict = if intent.risk_evaluation.approved {
        "approved"
    } else {
        "blocked"
    };
    out.text(&format!(
        "{verdict}: notional ${} fee ${} slippage ${}",
        intent.risk_evaluation.estimated_notional_usd,
        intent.risk_evaluation.estimated_fee_usd,
        intent.risk_evaluation.estimated_slippage_usd
    ))?;
    for reason in &intent.risk_evaluation.blocked_reasons {
        out.text(&format!("  {reason}"))?;
    }
    out.text(&format!(
        "expires {}  recorded as seq {}",
        intent.expires_at, seq
    ))?;

    let approved = intent.risk_evaluation.approved;
    let data = json!({
        "store": path_text(&context.store_path),
        "account": context.account.to_string(),
        "book": book.to_string(),
        "intentId": intent.id.to_string(),
        "clientOrderId": intent.client_order_id,
        "symbol": intent.symbol,
        "side": side_name(intent.side),
        "orderType": order_type_name(intent.order_type),
        "qty": intent.qty.to_string(),
        "limitPrice": intent.limit_price.map(|price| price.to_string()),
        "referencePrice": intent.reference_price.to_string(),
        "reduceOnly": intent.reduce_only,
        "mode": "PAPER",
        "approved": approved,
        "blockedReasons": intent.risk_evaluation.blocked_reasons,
        "checks": serde_json::to_value(&intent.risk_evaluation.checks).unwrap_or(Value::Null),
        "estimates": {
            "notionalUsd": intent.risk_evaluation.estimated_notional_usd.to_string(),
            "feeUsd": intent.risk_evaluation.estimated_fee_usd.to_string(),
            "slippageUsd": intent.risk_evaluation.estimated_slippage_usd.to_string(),
        },
        "createdAt": intent.created_at.as_millisecond(),
        "expiresAt": intent.expires_at.as_millisecond(),
        "seq": seq,
    });

    Ok(if approved {
        Dispatched::done(data)
    } else {
        Dispatched::blocked(data)
    })
}

/// Confirm one intent through the OMS and print the order or the reasons.
fn confirm(args: &crate::cli::OrderConfirmArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let intent_id = parse_intent_id(&args.intent_id)?;
    let mut service = open_service(&context, None)?;
    let now = now_ms();

    match service.confirm(cli_actor(), intent_id, now) {
        Ok(ConfirmOutcome::Order(order_id)) => {
            let data = order_payload(&context, &service, intent_id, order_id, "submitted");
            print_order(out, &service, &context, intent_id, order_id, "submitted")?;
            Ok(Dispatched::done(data))
        }
        Ok(ConfirmOutcome::AlreadyConfirmed(order_id)) => {
            let data = order_payload(&context, &service, intent_id, order_id, "already-confirmed");
            print_order(
                out,
                &service,
                &context,
                intent_id,
                order_id,
                "already confirmed",
            )?;
            Ok(Dispatched::done(data))
        }
        Ok(ConfirmOutcome::Rejected { reasons }) => {
            out.text(&format!("confirm blocked for intent {intent_id}"))?;
            for reason in &reasons {
                out.text(&format!("  {reason}"))?;
            }
            Ok(Dispatched::blocked(json!({
                "store": path_text(&context.store_path),
                "account": context.account.to_string(),
                "intentId": intent_id.to_string(),
                "outcome": "rejected",
                "orderId": null,
                "blockedReasons": reasons,
            })))
        }
        Ok(other) => Ok(Dispatched::failure(
            CliError::new(
                crate::error::ErrorKind::Config,
                format!("internal: unexpected confirm outcome {other:?}"),
            ),
            1,
        )),
        Err(error) => Ok(failure_from_oms(error)),
    }
}

/// Print the confirmed order's identity and state.
fn print_order(
    out: &mut Output,
    service: &ap_oms::OmsService,
    context: &LedgerContext,
    intent_id: IntentId,
    order_id: OrderId,
    outcome: &str,
) -> Result<(), CliError> {
    let order = order_state(service, context, order_id);
    match order {
        Some(order) => out.text(&format!(
            "order {order_id} {outcome}: intent {intent_id}  {} {} {} @ {}  {:?}",
            order.symbol,
            side_name(order.side),
            order.qty,
            order
                .avg_fill_price
                .map_or_else(|| "unfilled".to_owned(), |price| price.to_string()),
            order.phase
        ))?,
        None => out.text(&format!("order {order_id} {outcome}: intent {intent_id}"))?,
    }
    Ok(())
}

/// The machine payload of a confirm success.
fn order_payload(
    context: &LedgerContext,
    service: &ap_oms::OmsService,
    intent_id: IntentId,
    order_id: OrderId,
    outcome: &str,
) -> Value {
    let order = order_state(service, context, order_id);
    json!({
        "store": path_text(&context.store_path),
        "account": context.account.to_string(),
        "intentId": intent_id.to_string(),
        "outcome": outcome,
        "orderId": order_id.to_string(),
        "order": order.map_or(Value::Null, |order| {
            serde_json::to_value(&order).unwrap_or(Value::Null)
        }),
    })
}

/// One order from the service's live projection, if it is there.
fn order_state(
    service: &ap_oms::OmsService,
    context: &LedgerContext,
    order_id: OrderId,
) -> Option<ap_store::projection::OrderState> {
    service
        .projection()
        .account(&context.account)
        .and_then(|account| account.ledger.orders.get(&order_id).cloned())
}

/// Map an OMS refusal onto the CLI status contract.
fn failure_from_oms(error: OmsError) -> Dispatched {
    let (error, exit) = oms_failure(error);
    Dispatched::failure(error, exit)
}

/// Parse the intent id printed by `order preview`.
fn parse_intent_id(text: &str) -> Result<IntentId, CliError> {
    text.trim()
        .parse::<IntentId>()
        .map_err(|error| CliError::validation("intent-id", format!("{text:?}: {error}")))
}

/// Parse `--qty` and require a strictly positive quantity.
fn positive_qty(text: &str) -> Result<Qty, CliError> {
    let qty = Qty::try_from(text)
        .map_err(|error| CliError::validation("qty", format!("{text:?}: {error}")))?;
    if !qty.is_positive() {
        return Err(CliError::validation(
            "qty",
            "must be a strictly positive decimal",
        ));
    }
    Ok(qty)
}

/// Parse a `--price` / `--limit` override and require a positive price.
/// Parses an exact, strictly positive decimal price. Shared with `mark set`.
pub fn parse_price(text: &str) -> Result<Price, CliError> {
    let price = Price::try_from(text)
        .map_err(|error| CliError::validation("price", format!("{text:?}: {error}")))?;
    if !price.is_positive() {
        return Err(CliError::validation(
            "price",
            "must be a strictly positive decimal",
        ));
    }
    Ok(price)
}

/// Map `--type` onto the two order types the OMS preview supports here.
fn order_type(kind: OrderKind) -> Result<OrderType, CliError> {
    match kind {
        OrderKind::Market => Ok(OrderType::Market),
        OrderKind::Limit => Ok(OrderType::Limit),
        OrderKind::Stop | OrderKind::StopLimit => Err(CliError::validation(
            "type",
            "order preview supports market and limit orders; stop prices are not wired yet",
        )),
    }
}

/// A client order id unique within one ledger.
///
/// The service uses it as the idempotency key; the millisecond clock plus
/// sub-millisecond nanoseconds and the pid cannot repeat within one CLI
/// invocation history in practice. It is not a security token.
fn client_order_id(now: jiff::Timestamp) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    format!(
        "cli-{}-{nanos}-{}",
        now.as_millisecond(),
        std::process::id()
    )
}

/// Map the CLI side onto the domain side.
const fn order_side(side: Side) -> OrderSide {
    match side {
        Side::Buy => OrderSide::Buy,
        Side::Sell => OrderSide::Sell,
    }
}

/// Wire name of an order side.
const fn side_name(side: OrderSide) -> &'static str {
    match side {
        OrderSide::Buy => "BUY",
        OrderSide::Sell => "SELL",
        _ => "UNKNOWN",
    }
}

/// Wire name of an order type.
const fn order_type_name(order_type: OrderType) -> &'static str {
    match order_type {
        OrderType::Market => "MARKET",
        OrderType::Limit => "LIMIT",
        _ => "UNKNOWN",
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use ap_core::BookId;

    use super::parse_book;
    use super::positive_qty;
    use crate::commands::ledger::EXIT_BLOCKED;

    #[test]
    fn quantity_must_be_strictly_positive() {
        assert!(positive_qty("0.5").is_ok());
        assert!(positive_qty("0").is_err());
        assert!(positive_qty("-1").is_err());
        assert!(positive_qty("not-a-number").is_err());
    }

    #[test]
    fn books_parse_from_the_cli_spelling() {
        assert_eq!(parse_book("manual").unwrap(), BookId::Manual);
        assert_eq!(parse_book("MANUAL").unwrap(), BookId::Manual);
        assert!(
            parse_book("bot:01ARZ3NDEKTSV4RRFFQ69G5FAV").is_ok(),
            "a lowercase bot prefix is accepted"
        );
        assert!(
            parse_book("BOT:01ARZ3NDEKTSV4RRFFQ69G5FAV").is_ok(),
            "an uppercase BOT prefix is accepted"
        );
        assert!(parse_book("BOT:not-a-ulid").is_err());
        assert!(parse_book("ETHEREUM").is_err());
    }

    #[test]
    fn a_blocked_preview_has_its_own_exit_status() {
        assert_eq!(EXIT_BLOCKED, 2);
    }
}
