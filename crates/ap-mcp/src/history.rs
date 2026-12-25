//! The history of the ledger: what a host can ask for, and what of an entry it sees.

use ap_api::{AuditQueryParams, METHOD_AUDIT_QUERY};
use ap_core::enums::Actor;
use ap_core::ledger::{BookId, LedgerEvent};
use rmcp::model::JsonObject;
use serde_json::{Value, json};

use crate::failure::Failure;
use crate::page::Page;

/// The largest whole number that every reader of JSON keeps exactly.
const LARGEST: u64 = (1 << 53) - 1;

/// What of an event a host sees, at whatever depth it is.
///
/// Not in it are texts that can say anything (`reason`, `blockedReasons`, `detail`,
/// `exitReason`, `rejectionReason`), the names that somebody else gave to an order
/// (`clientOrderId`, `venueOrderId`), and three values of the limits that decide nothing
/// (`maxLeverage`, `liveTradingLocked`, `tradingDayTimeZone`). A test compares this list
/// with one entry of every kind.
const FACTS: [&str; 83] = [
    "allowShorting",
    "amount",
    "approved",
    "blackoutMinutesBeforeAfter",
    "blackoutWindowEnabled",
    "botId",
    "budget",
    "cashDelta",
    "checks",
    "createdAt",
    "currency",
    "epoch",
    "estimatedFeeUsd",
    "estimatedNotionalUsd",
    "estimatedSlippageUsd",
    "evaluatedAt",
    "expiresAt",
    "feeUsd",
    "fill",
    "fillId",
    "fillPrice",
    "filledAt",
    "filledQty",
    "freezeNewPositions",
    "gtdExpiresAt",
    "id",
    "intent",
    "intentId",
    "killSwitchActive",
    "killSwitchLevel",
    "level",
    "limitPrice",
    "mark",
    "maxAccountDrawdownPct",
    "maxDailyLossPct",
    "maxDataAgeSeconds",
    "maxGrossLeverage",
    "maxLossPerDay",
    "maxNetLeverage",
    "maxOpenPositions",
    "maxOrderNotional",
    "maxOrderNotionalUsd",
    "maxOrdersPerDay",
    "maxPositionConcentrationPct",
    "maxSpreadBps",
    "mode",
    "observedAt",
    "order",
    "orderId",
    "orderType",
    "passed",
    "policy",
    "priceTimestamp",
    "progress",
    "provider",
    "qty",
    "queueAhead",
    "realizedPnlUsd",
    "reduceOnly",
    "reduceOnlyMode",
    "referencePrice",
    "requestedPrice",
    "riskEvaluation",
    "rule",
    "side",
    "slippageUsd",
    "startOfDayEquity",
    "startingCash",
    "status",
    "stopLossPrice",
    "stopPrice",
    "stopTriggered",
    "subject",
    "symbol",
    "takeProfitPrice",
    "timeInForce",
    "timezone",
    "tradingDay",
    "trailingDistanceBps",
    "trailingExtreme",
    "twapSlices",
    "twapSlicesDone",
    "updatedAt",
];

/// The schema of the arguments, without those of a page.
pub fn properties() -> [(&'static str, Value); 6] {
    let seq = |description: &str| {
        json!({
            "type": "integer", "minimum": 1, "maximum": LARGEST, "description": description,
        })
    };
    [
        (
            "from_seq",
            seq("The first `seq` to look at. Without it, 1."),
        ),
        (
            "to_seq",
            seq("The last `seq` to look at. Without it, the newest entry."),
        ),
        (
            "actor",
            json!({
                "type": "string",
                "enum": Actor::KINDS,
                "description": "Only entries that this kind of actor caused. SYSTEM is the \
                                program itself, and the fills and fees of every order are \
                                its entries.",
            }),
        ),
        (
            "caller_client",
            json!({
                "type": "string",
                "maxLength": 64,
                "description": "Only entries that this client wrote: `cli`, `app`, `engine` \
                                or `mcp:` and a name.",
            }),
        ),
        (
            "event_type",
            json!({
                "type": "string",
                "enum": LedgerEvent::KINDS,
                "description": "Only entries of this type.",
            }),
        ),
        (
            "book",
            json!({
                "type": "string",
                "maxLength": 48,
                "description": "Only entries that name this book: `MANUAL`, or `BOT:` and the \
                                id of a bot. Entries that only name an order or an intent \
                                have no book.",
            }),
        ),
    ]
}

/// What the daemon is asked for `page` and the checked `arguments`.
pub fn question(page: &Page, arguments: &JsonObject) -> Result<AuditQueryParams, Failure> {
    let number = |name: &str| arguments.get(name).and_then(Value::as_u64);
    let text = |name: &str| arguments.get(name).and_then(Value::as_str);
    let first = number("from_seq").unwrap_or(1);
    let last = number("to_seq");
    if last.is_some_and(|last| last < first) {
        return Err(Failure::invalid("`to_seq` has to be at least `from_seq`"));
    }
    let book = book(arguments)?;
    // A position is a `seq`.
    let from = if arguments.contains_key("cursor") {
        if page.first < first || last.is_some_and(|last| page.first > last) {
            return Err(Page::unknown());
        }
        page.first
    } else {
        first
    };
    Ok(AuditQueryParams {
        from_seq: Some(from),
        to_seq: last,
        actor: text("actor").map(str::to_owned),
        client: text("caller_client").map(str::to_owned),
        kind: text("event_type").map(str::to_owned),
        book,
        limit: usize::try_from(page.rows).ok(),
    })
}

/// The `book` argument of checked arguments, read as a [`BookId`].
pub fn book(arguments: &JsonObject) -> Result<Option<String>, Failure> {
    let book = arguments.get("book").and_then(Value::as_str);
    if book.is_some_and(|book| book.parse::<BookId>().is_err()) {
        return Err(Failure::invalid(
            "`book` has to be MANUAL, or BOT: and the id of a bot",
        ));
    }
    Ok(book.map(str::to_owned))
}

/// What a host gets of the daemon's `answer`.
pub fn answer(page: &Page, answer: &JsonObject) -> Result<Value, Failure> {
    let strange = |name: &str| Failure::strange(format!("{METHOD_AUDIT_QUERY}: no {name}"));
    let events = answer.get("events").and_then(Value::as_array);
    let entries: Vec<Value> = events
        .ok_or_else(|| strange("events"))?
        .iter()
        .map(entry)
        .collect();
    let next = match answer.get("nextSeq") {
        Some(Value::Null) => None,
        next => Some(
            next.and_then(Value::as_u64)
                .ok_or_else(|| strange("nextSeq"))?,
        ),
    };
    Ok(json!({
        "entries": entries,
        "headSeq": answer.get("headSeq"),
        "next_cursor": next.map(|next| page.cursor(next)),
    }))
}

/// One entry, without the number of the account.
pub fn entry(event: &Value) -> Value {
    let stored = &event["entry"];
    json!({
        "seq": event["seq"],
        "at": stored["at"],
        "eventType": stored["event"]["kind"],
        "actor": stored["actor"],
        "callerClient": stored["callerClient"],
        "book": event["book"],
        "epoch": stored["epoch"],
        "correlation": stored["correlation"],
        "causationSeq": stored["causationSeq"],
        "facts": facts(&stored["event"]),
    })
}

/// What of `value` is in [`FACTS`].
fn facts(value: &Value) -> Value {
    match value {
        Value::Object(fields) => fields
            .iter()
            .filter(|(name, _)| FACTS.contains(&name.as_str()))
            .map(|(name, value)| (name.clone(), facts(value)))
            .collect(),
        Value::Array(items) => items.iter().map(facts).collect(),
        plain => plain.clone(),
    }
}
