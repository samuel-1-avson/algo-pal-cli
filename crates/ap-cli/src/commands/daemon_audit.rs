//! `audit.query`: the history of the ledger, page by page.
//!
//! It reads the file through a connection of its own, which cannot write. So a long
//! look does not hold the lock that the trading loop needs, and an answer has a bound
//! on its work: a client goes on with `nextSeq`.

use std::fmt::Display;
use std::path::Path;

use ap_api::ipc::RpcError;
use ap_api::{AuditEvent, AuditQueryParams, AuditQueryResponse};
use ap_core::enums::Actor;
use ap_core::ledger::{BookId, LedgerEvent};
use ap_store::{EventFilter, EventStore};
use serde_json::Value;

/// How many entries one answer looks at.
///
/// With large entries and a filter for a book, for which each entry has to be decoded,
/// this many take half a second.
const SPAN: u64 = 20_000;
/// The most entries of one answer.
const MOST: usize = 200;
/// The entries of an answer when a client does not say how many it wants.
const USUAL: usize = 50;

/// The page that `params` ask for, from the ledger at `store`.
pub(super) fn answer(store: &Path, params: &Value) -> Result<Value, RpcError> {
    let request: AuditQueryParams = serde_json::from_value(params.clone()).map_err(invalid)?;
    let (filter, rows) = checked(request)?;
    let page = EventStore::open_read_only(store)
        .and_then(|store| store.search(&filter, rows, SPAN))
        .map_err(|error| RpcError::domain(error.to_string()))?;
    let events = page.events.into_iter().map(|stored| AuditEvent {
        seq: stored.seq,
        book: stored.entry.event.book(),
        entry: stored.entry,
    });
    let response = AuditQueryResponse {
        events: events.collect(),
        next_seq: page.next_seq,
        head_seq: page.head_seq,
    };
    serde_json::to_value(response).map_err(|error| RpcError::internal(error.to_string()))
}

/// What to look for and how many entries to give.
///
/// A filter that fits no entry whatever happens is refused. An empty answer would say
/// that nothing of the kind happened.
fn checked(request: AuditQueryParams) -> Result<(EventFilter, usize), RpcError> {
    let rows = request.limit.unwrap_or(USUAL);
    if !(1..=MOST).contains(&rows) {
        return Err(invalid(format!("`limit` has to be from 1 to {MOST}")));
    }
    let from_seq = request.from_seq.unwrap_or(1);
    if request.to_seq.is_some_and(|to| to < from_seq) {
        return Err(invalid("`toSeq` has to be at least `fromSeq`"));
    }
    known("kind", request.kind.as_deref(), &LedgerEvent::KINDS)?;
    known("actor", request.actor.as_deref(), &Actor::KINDS)?;
    let book = request.book.map(|book| book.parse::<BookId>()).transpose();
    let filter = EventFilter {
        from_seq,
        to_seq: request.to_seq,
        kind: request.kind,
        actor: request.actor,
        caller_client: request.client,
        book: book.map_err(invalid)?,
    };
    Ok((filter, rows))
}

/// Refuses a `word` that is not one of `words`.
fn known(name: &str, word: Option<&str>, words: &[&str]) -> Result<(), RpcError> {
    if word.is_none_or(|word| words.contains(&word)) {
        return Ok(());
    }
    let words = words.join(", ");
    Err(invalid(format!("`{name}` has to be one of {words}")))
}

fn invalid(what: impl Display) -> RpcError {
    RpcError::invalid_params(what.to_string())
}
