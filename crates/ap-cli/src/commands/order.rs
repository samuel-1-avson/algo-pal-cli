//! `algopal order preview|confirm|cancel` over the local event store (P5-T15).
//!
//! The commands drive the one [`OmsService`](ap_oms::OmsService) writer from
//! D-049: `preview` builds an intent, runs the corrected pre-trade evaluator
//! and appends `INTENT_CREATED` (plus `INTENT_REJECTED` when the verdict is
//! blocked); `confirm` re-reads the intent from the projection, checks the TTL,
//! re-fetches the mark, re-runs risk and appends `INTENT_CONFIRMED` /
//! `ORDER_SUBMITTED` or rejects; `cancel` appends `ORDER_CANCEL_REQUESTED` for
//! one working order.
//!
//! # When a cancel takes effect
//!
//! A cancel reaches the venue after the venue's latency, so the order can still
//! trade in between, as on a real venue. `algopal orders` lists the order until
//! the venue confirms. Without a daemon there is no venue to confirm: the request
//! is recorded, and the next daemon closes the order before it can trade
//! (AP-001). Canceling is never refused by the kill switch.
//!
//! # Where the price comes from
//!
//! The service's quote source answers from the account's latest `MARK_UPDATED`
//! entry (see [`super::ledger::StoreQuotes`]). `order preview --price` (alias
//! `--limit`) replaces that mark for the preview only, which is how an operator
//! tests an intended limit price before the feed exists; `order confirm` always
//! re-reads the store, exactly like the engine will.
//!
//! # Routing
//!
//! When a daemon owns the store, the commands are sent to it. The daemon runs
//! [`preview_in`], [`confirm_in`] and [`cancel_in`], the same bodies the direct
//! path runs, so the printed lines and the JSON payload are the same either way.
//!
//! # Exit status
//!
//! A blocked preview or confirm exits [`EXIT_BLOCKED`] (`2`) and prints every
//! failed check. An expired, unknown or illegal intent, and an order that is
//! unknown or already finished, exit [`super::ledger::EXIT_STATE`] (`3`). None of
//! them writes an order.

use ap_api::{METHOD_ORDER_CANCEL, OrderCancelParams};
use ap_core::enums::{OrderSide, OrderType, TimeInForce};
use ap_core::money::{Price, Qty};
use ap_core::{BookId, IntentId, OrderId};
use ap_oms::{ConfirmOutcome, OmsError, OmsService, PreviewRequest};
use serde_json::{Value, json};

use crate::cli::{OrderArgs, OrderCancelArgs, OrderCommand, OrderKind, OrderPreviewArgs, Side};
use crate::error::CliError;
use crate::output::Output;

use super::Dispatched;
use super::account::{require_ledger, wire};
use super::daemon;
use super::ledger::LedgerContext;
use super::ledger::{
    cli_actor, now_ms, oms_failure, open_service, parse_book, path_text, store_error,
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
        OrderCommand::Cancel(args) => cancel(args, out),
    }
}

/// One preview request in the domain types that both the CLI and the daemon use.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewInput {
    /// The book the intent is recorded under.
    pub book: BookId,
    /// Canonical symbol.
    pub symbol: String,
    /// Buy or sell.
    pub side: OrderSide,
    /// Market or limit.
    pub order_type: OrderType,
    /// Strictly positive quantity.
    pub qty: Qty,
    /// The limit price, or the reference price override for this preview.
    pub price: Option<Price>,
    /// Whether the order may only reduce a position.
    pub reduce_only: bool,
}

impl PreviewInput {
    /// Build the request from parsed command-line arguments.
    ///
    /// # Errors
    ///
    /// Returns a validation [`CliError`] for an unknown book, a non-positive
    /// quantity or price, or an order type this build does not preview.
    pub fn from_args(args: &OrderPreviewArgs) -> Result<Self, CliError> {
        Ok(Self {
            book: parse_book(&args.book)?,
            symbol: super::canonical_symbol(&args.symbol),
            side: order_side(args.side),
            order_type: order_type(args.order_type)?,
            qty: positive_qty(&args.qty)?,
            price: args.price.as_deref().map(parse_price).transpose()?,
            reduce_only: args.reduce_only,
        })
    }

    /// The request as the JSON-RPC parameters the daemon accepts.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        json!({
            "book": self.book.to_string(),
            "symbol": self.symbol,
            "side": wire_side(self.side),
            "orderType": wire_order_type(self.order_type),
            "qty": self.qty.to_string(),
            "price": self.price.map(|price| price.to_string()),
            "reduceOnly": self.reduce_only,
        })
    }

    /// Parse the JSON-RPC parameters the daemon receives.
    ///
    /// # Errors
    ///
    /// Returns a validation [`CliError`] naming the field that does not parse.
    pub fn from_wire(params: &Value) -> Result<Self, CliError> {
        let side = match wire_text(params, "side")? {
            "buy" => OrderSide::Buy,
            "sell" => OrderSide::Sell,
            other => {
                return Err(CliError::validation(
                    "side",
                    format!("expected buy or sell, got {other:?}"),
                ));
            }
        };
        let order_type = match wire_text(params, "orderType")? {
            "market" => OrderType::Market,
            "limit" => OrderType::Limit,
            other => {
                return Err(CliError::validation(
                    "orderType",
                    format!("expected market or limit, got {other:?}"),
                ));
            }
        };
        let price = match params.get("price") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(parse_price(text)?),
            Some(_) => {
                return Err(CliError::validation("price", "must be a decimal string"));
            }
        };
        Ok(Self {
            book: parse_book(wire_text(params, "book")?)?,
            symbol: super::canonical_symbol(wire_text(params, "symbol")?),
            side,
            order_type,
            qty: positive_qty(wire_text(params, "qty")?)?,
            price,
            reduce_only: params
                .get("reduceOnly")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }
}

/// Evaluate one intent through the OMS, print it, and append the attempt.
fn preview(args: &OrderPreviewArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let input = PreviewInput::from_args(args)?;
    if daemon::is_running(&context) {
        return daemon::route(&context, "order.preview", &input.to_wire(), out);
    }
    let override_quote = input.price.map(|price| (input.symbol.as_str(), price));
    let mut service = open_service(&context, override_quote)?;
    preview_in(&mut service, &context, &input, out)
}

/// Evaluate `input` through `service`, print the verdict, and record the attempt.
///
/// # Errors
///
/// Returns a [`CliError`] when the store cannot be read after the attempt, when
/// a limit order has no price and no mark, or when a line cannot be printed.
#[allow(clippy::too_many_lines)]
pub fn preview_in(
    service: &mut OmsService,
    context: &LedgerContext,
    input: &PreviewInput,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let now = now_ms();

    // A limit order needs a price even when the quote comes from the store;
    // using the latest mark is the only non-invented default. Only a limit
    // order carries a limit price: for any other type `--price` is the quote
    // override (the reference price), not a limit, and the OMS refuses a
    // market order that carries one. A mark may sit between ticks, so the
    // default moves to the nearest tick that costs the operator no more.
    let limit_price = match input.order_type {
        OrderType::Limit => Some(match input.price {
            Some(price) => price,
            None => mark_of(service, context, &input.symbol)
                .and_then(|mark| service.passive_tick(&input.symbol, input.side, mark))
                .ok_or_else(|| {
                    CliError::validation(
                        "price",
                        format!(
                            "{} has no mark in the ledger; pass --price for a limit order",
                            input.symbol
                        ),
                    )
                })?,
        }),
        _ => None,
    };

    let request = PreviewRequest {
        book: input.book,
        symbol: input.symbol.clone(),
        side: input.side,
        order_type: input.order_type,
        qty: input.qty,
        limit_price,
        stop_price: None,
        trailing: None,
        time_force: Some(TimeInForce::Gtc),
        expires_at: None,
        reduce_only: input.reduce_only,
        client_order_id: client_order_id(now),
    };

    let intent = match service.preview(cli_actor(), request, now) {
        Ok(intent) => intent,
        Err(error) => return Ok(failure_from_oms(error)),
    };
    let seq = service.store().head().map_err(store_error)?.seq;

    out.text(&format!(
        "intent {}  {}  {} {} {}",
        intent.id,
        input.book,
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
        "book": input.book.to_string(),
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
    if daemon::is_running(&context) {
        return daemon::route(
            &context,
            "order.confirm",
            &json!({ "intentId": intent_id.to_string() }),
            out,
        );
    }
    let mut service = open_service(&context, None)?;
    confirm_in(&mut service, &context, intent_id, out)
}

/// Confirm `intent_id` through `service` and print the order or the reasons.
///
/// # Errors
///
/// Returns a [`CliError`] when a line cannot be printed. OMS refusals are
/// returned as a [`Dispatched`] with their own exit status.
pub fn confirm_in(
    service: &mut OmsService,
    context: &LedgerContext,
    intent_id: IntentId,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let now = now_ms();

    match service.confirm(cli_actor(), intent_id, now) {
        Ok(ConfirmOutcome::Order(order_id)) => {
            let data = order_payload(context, service, intent_id, order_id, "submitted");
            print_order(out, service, context, intent_id, order_id, "submitted")?;
            Ok(Dispatched::done(data))
        }
        Ok(ConfirmOutcome::AlreadyConfirmed(order_id)) => {
            let data = order_payload(context, service, intent_id, order_id, "already-confirmed");
            print_order(
                out,
                service,
                context,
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

/// Cancel one working order, through the daemon when it owns the store.
fn cancel(args: &OrderCancelArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let order_id = parse_order_id(&args.order_id)?;
    if daemon::is_running(&context) {
        let params = OrderCancelParams {
            order_id: order_id.to_string(),
        };
        return daemon::route(&context, METHOD_ORDER_CANCEL, &json!(params), out);
    }
    require_ledger(&context)?;
    let mut service = open_service(&context, None)?;
    let dispatched = cancel_in(&mut service, &context, order_id, out)?;
    if order_state(&service, &context, order_id).is_some_and(|order| order.phase.is_open()) {
        out.text("no daemon is running: the next one closes the order before it can trade")?;
    }
    Ok(dispatched)
}

/// Cancel `order_id` through `service` and print the order as it stands.
///
/// # Errors
///
/// Returns a [`CliError`] when a line cannot be printed. OMS refusals are
/// returned as a [`Dispatched`] with their own exit status.
pub fn cancel_in(
    service: &mut OmsService,
    context: &LedgerContext,
    order_id: OrderId,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    if let Err(error) = service.cancel(cli_actor(), order_id, now_ms()) {
        return Ok(failure_from_oms(error));
    }
    let Some(order) = order_state(service, context, order_id) else {
        return Ok(failure_from_oms(OmsError::UnknownOrder { order: order_id }));
    };
    let outcome = if order.phase.is_open() {
        "cancel requested"
    } else {
        "canceled"
    };
    out.text(&format!(
        "order {order_id} {outcome}: {} {} {}  filled {}",
        side_name(order.side),
        order.qty,
        order.symbol,
        order.filled_qty
    ))?;
    Ok(Dispatched::done(json!({
        "store": path_text(&context.store_path),
        "account": context.account.to_string(),
        "orderId": order_id.to_string(),
        "book": order.book.to_string(),
        "symbol": order.symbol,
        "side": side_name(order.side),
        "qty": order.qty.to_string(),
        "filledQty": order.filled_qty.to_string(),
        "status": wire(&order.phase),
        "cancelRequested": order.cancel_requested,
    })))
}

/// The latest mark of `symbol` in `context`'s account, from the service's own
/// projection, so a limit order can default to it without a second store read.
fn mark_of(service: &OmsService, context: &LedgerContext, symbol: &str) -> Option<Price> {
    service
        .projection()
        .account(&context.account)
        .and_then(|account| account.marks.get(symbol))
        .map(|mark| mark.price)
}

/// Print the confirmed order's identity and state.
fn print_order(
    out: &mut Output,
    service: &OmsService,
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
    service: &OmsService,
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
    service: &OmsService,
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
///
/// # Errors
///
/// Returns a validation error when the text is not an intent id.
pub fn parse_intent_id(text: &str) -> Result<IntentId, CliError> {
    text.trim()
        .parse::<IntentId>()
        .map_err(|error| CliError::validation("intent-id", format!("{text:?}: {error}")))
}

/// Parse the order id printed by `order confirm` and `orders`.
///
/// # Errors
///
/// Returns a validation error when the text is not an order id.
pub fn parse_order_id(text: &str) -> Result<OrderId, CliError> {
    text.trim()
        .parse::<OrderId>()
        .map_err(|error| CliError::validation("order-id", format!("{text:?}: {error}")))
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

/// Parses an exact, strictly positive decimal price. Shared with `mark set` and
/// the daemon's JSON-RPC parameters.
///
/// # Errors
///
/// Returns a validation error naming `price` when the text is not a positive
/// decimal.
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

/// A string field of the JSON-RPC parameters.
fn wire_text<'a>(params: &'a Value, key: &str) -> Result<&'a str, CliError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::validation(key, format!("missing string parameter `{key}`")))
}

/// Wire name of a side in the JSON-RPC parameters.
const fn wire_side(side: OrderSide) -> &'static str {
    match side {
        OrderSide::Buy => "buy",
        OrderSide::Sell => "sell",
        _ => "unsupported",
    }
}

/// Wire name of an order type in the JSON-RPC parameters.
const fn wire_order_type(order_type: OrderType) -> &'static str {
    match order_type {
        OrderType::Market => "market",
        OrderType::Limit => "limit",
        _ => "unsupported",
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
