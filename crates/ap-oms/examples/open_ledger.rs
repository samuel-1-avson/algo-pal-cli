//! Builds a synthetic ledger, and opens one as a restarted process does (F13).
//!
//! ```text
//! open_ledger make FILE EVENTS [snapshot]
//! open_ledger open FILE
//! ```
//!
//! `make` writes a new ledger of `EVENTS` entries: a market order that fills every
//! minute with 14 price marks after it, and one limit order that still rests at
//! the end. With `snapshot` it also stores a snapshot 1,000 entries before the
//! end, or halfway in a shorter log.
//!
//! `open` prints how long the service took, and a fingerprint of everything it
//! rebuilt. Two versions of the program that rebuild the same state print the same
//! one. Peak memory and bytes read are for the caller to measure from outside.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use ap_core::enums::{Actor, OrderSide, OrderType, TimeInForce};
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{BookId, Epoch, LedgerEntry, LedgerEvent};
use ap_core::types::{MarketQuote, RiskPolicy};
use ap_core::{AccountId, IntentId};
use ap_oms::{
    ConfirmOutcome, L2Book, Level, OmsConfig, OmsService, PaperVenue, PreviewRequest, QuoteError,
    QuoteSource,
};
use ap_store::{EventStore, InstrumentSpec};
use jiff::Timestamp;
use serde_json::{Value, json};

const SYMBOL: &str = "BTC/USD";
/// The account of the command line, so that `algopal` can open the ledger too.
const ACCOUNT: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
/// `2026-01-01T00:00:00Z` in Unix milliseconds.
const BASE_MS: i64 = 1_767_225_600_000;
const ROUND_MS: i64 = 60_000;
const MARKS: i64 = 14;
const BATCH: usize = 5_000;

fn ts(offset_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(BASE_MS + offset_ms).expect("instant")
}

/// A market that never moves.
#[derive(Debug)]
struct Still;

impl QuoteSource for Still {
    fn quote(&self, symbol: &str) -> Result<Option<MarketQuote>, QuoteError> {
        Ok(Some(
            serde_json::from_value(json!({
                "ask": "60000", "assetClass": "CRYPTO", "bid": "59999",
                "change24h": 0, "changePct24h": 0.0, "dataQualityScore": 99,
                "exchange": "Hyperliquid", "instrumentType": "PERPETUAL", "latencyMs": 1,
                "name": symbol, "prevClose": "60000", "price": "60000",
                "provider": "HYPERLIQUID", "receivedAt": BASE_MS, "sessionState": "OPEN_24_7",
                "status": "LIVE", "symbol": symbol, "timestamp": BASE_MS, "tradableInPaper": true
            }))
            .expect("quote"),
        ))
    }

    fn book(&self, symbol: &str) -> Result<Option<L2Book>, QuoteError> {
        let side = |price: &str| {
            vec![Level {
                price: price.parse().expect("price"),
                qty: "100".parse().expect("qty"),
            }]
        };
        Ok(Some(L2Book {
            symbol: symbol.to_owned(),
            bids: side("59999"),
            asks: side("60000"),
            at: ts(0),
        }))
    }
}

fn service(path: &Path, at: Timestamp) -> OmsService {
    let registry = InstrumentRegistry::load().expect("registry");
    OmsService::open(
        EventStore::open(path).expect("store"),
        specs(&registry),
        registry,
        RiskPolicy::default(),
        PaperVenue::default(),
        Arc::new(Still),
        OmsConfig::new(account(), "UTC", None).opened_at(at),
    )
    .expect("the ledger opens")
}

fn account() -> AccountId {
    ACCOUNT.parse().expect("account")
}

/// Every instrument, as the command line has them.
fn specs(registry: &InstrumentRegistry) -> Vec<InstrumentSpec> {
    registry
        .iter()
        .map(|instrument| InstrumentSpec::from_instrument(instrument).expect("spec"))
        .collect()
}

/// The entries of one order that the real service wrote, to be written again with
/// other identifiers at other times.
struct Pattern {
    entries: Vec<Value>,
    /// When the order was placed, after [`BASE_MS`].
    placed_at: i64,
}

impl Pattern {
    /// The entry `index` of the order number `number`, placed at `at`.
    fn entry(&self, index: usize, number: u128, at: i64, seq: u64) -> LedgerEntry {
        let mut value = self.entries[index].clone();
        let mut names = BTreeMap::new();
        // Identifiers appear in the same order every time.
        for entry in &self.entries {
            collect(entry, &mut names);
        }
        let millis = u64::try_from(BASE_MS + at).expect("instant");
        for (place, name) in names.values_mut().enumerate() {
            let random = number * 8 + u128::try_from(place).expect("small");
            *name = IntentId::from_parts(millis, random)
                .expect("id")
                .to_string();
        }
        rewrite(&mut value, &names, at - self.placed_at, number);
        let mut entry: LedgerEntry = serde_json::from_value(value).expect("entry");
        // The only cause that is recorded is the fill of a fee, right before it.
        entry.causation_seq = entry.causation_seq.map(|_| seq - 1);
        entry
    }
}

/// Notes every identifier in `value`, except the account's.
fn collect(value: &Value, names: &mut BTreeMap<String, String>) {
    match value {
        Value::String(text) if is_id(text) => {
            names.entry(text.clone()).or_default();
        }
        Value::Array(items) => items.iter().for_each(|item| collect(item, names)),
        Value::Object(fields) => fields.values().for_each(|field| collect(field, names)),
        _ => {}
    }
}

fn is_id(text: &str) -> bool {
    text.len() == 26 && text != ACCOUNT && text.parse::<IntentId>().is_ok()
}

/// Gives `value` its own identifiers and moves its instants by `shift`.
fn rewrite(value: &mut Value, names: &BTreeMap<String, String>, shift: i64, number: u128) {
    match value {
        Value::String(text) => {
            if let Some(name) = names.get(text.as_str()) {
                text.clone_from(name);
            } else if text.starts_with("pattern-") {
                *text = format!("order-{number}");
            }
        }
        Value::Number(count) => {
            if let Some(at) = count.as_i64().filter(|at| *at >= BASE_MS) {
                *value = json!(at + shift);
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| rewrite(item, names, shift, number)),
        Value::Object(fields) => fields
            .values_mut()
            .for_each(|field| rewrite(field, names, shift, number)),
        _ => {}
    }
}

/// Places a buy, a sell and a limit order with the real service, and returns what
/// opened the account and the entries of each order.
fn patterns(path: &Path) -> (Vec<LedgerEntry>, [Pattern; 3]) {
    let mut service = service(path, ts(0));
    let mut place = |side, order_type, limit: Option<&str>, at: i64| {
        let start = service.projection().last_seq() + 1;
        let request = PreviewRequest {
            book: BookId::Manual,
            symbol: SYMBOL.to_owned(),
            side,
            order_type,
            qty: "0.001".parse().expect("qty"),
            limit_price: limit.map(|price| price.parse().expect("price")),
            stop_price: None,
            trailing: None,
            time_force: Some(TimeInForce::Gtc),
            expires_at: None,
            reduce_only: false,
            client_order_id: format!("pattern-{at}"),
        };
        let intent = service
            .preview(Actor::Operator, request, ts(at))
            .expect("preview");
        let outcome = service
            .confirm(Actor::Operator, intent.id, ts(at))
            .expect("confirm");
        assert!(matches!(outcome, ConfirmOutcome::Order(_)), "{outcome:?}");
        service.pump(ts(at + 100)).expect("pump");
        let entries = service
            .store()
            .read_range(start, 100)
            .expect("entries")
            .into_iter()
            .map(|stored| stored.entry);
        (entries.collect::<Vec<_>>(), at)
    };
    let buy = place(OrderSide::Buy, OrderType::Market, None, 1_000);
    let sell = place(OrderSide::Sell, OrderType::Market, None, 2_000);
    let rest = place(OrderSide::Buy, OrderType::Limit, Some("50000"), 3_000);
    let first = service.store().get(1).expect("read").expect("entry").entry;
    // The first order of a day is preceded by the day itself.
    let (day, bought): (Vec<_>, Vec<_>) = buy
        .0
        .into_iter()
        .partition(|entry| matches!(entry.event, LedgerEvent::DayRolled { .. }));
    let pattern = |entries: Vec<LedgerEntry>, placed_at| Pattern {
        entries: entries
            .iter()
            .map(|entry| serde_json::to_value(entry).expect("entry"))
            .collect(),
        placed_at,
    };
    (
        std::iter::once(first).chain(day).collect(),
        [
            pattern(bought, buy.1),
            pattern(sell.0, sell.1),
            pattern(rest.0, rest.1),
        ],
    )
}

fn mark(at: i64) -> LedgerEntry {
    LedgerEntry {
        at: ts(at),
        actor: Actor::System,
        caller_client: None,
        account: account(),
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event: LedgerEvent::MarkUpdated {
            symbol: SYMBOL.to_owned(),
            mark: "60000".parse().expect("price"),
            observed_at: ts(at),
        },
    }
}

/// The log, written in large transactions.
struct Writer {
    store: EventStore,
    waiting: Vec<LedgerEntry>,
    next_seq: u64,
    snapshot_at: Option<u64>,
}

impl Writer {
    fn push(&mut self, entry: LedgerEntry) {
        self.waiting.push(entry);
        self.next_seq += 1;
        if self.snapshot_at == Some(self.next_seq - 1) {
            self.flush();
            let registry = InstrumentRegistry::load().expect("registry");
            let restored = self.store.restore(specs(&registry)).expect("restore");
            self.store
                .save_snapshot(&restored.projection)
                .expect("snapshot");
        } else if self.waiting.len() == BATCH {
            self.flush();
        }
    }

    fn flush(&mut self) {
        self.store.append_batch(&self.waiting).expect("append");
        self.waiting.clear();
    }
}

fn make(path: &Path, events: u64, snapshot: bool) {
    assert!(!path.exists(), "{} exists", path.display());
    assert!(events >= 100, "at least 100 events");
    let scratch = path.with_extension("pattern");
    let (opening, [buy, sell, rest]) = patterns(&scratch);
    for suffix in ["", "-wal", "-shm"] {
        let mut file = scratch.clone().into_os_string();
        file.push(suffix);
        let _ = std::fs::remove_file(file);
    }
    let mut writer = Writer {
        store: EventStore::open(path).expect("store"),
        waiting: Vec::new(),
        next_seq: 1,
        snapshot_at: snapshot.then(|| events - 1_000.min(events / 2)),
    };
    for entry in opening {
        writer.push(entry);
    }
    let resting = u64::try_from(rest.entries.len()).expect("small");
    let round = u64::try_from(buy.entries.len()).expect("small") + MARKS.unsigned_abs();
    let mut at = ROUND_MS;
    let mut number = 1;
    while writer.next_seq + round + resting <= events + 1 {
        let pattern = if number % 2 == 1 { &buy } else { &sell };
        for index in 0..pattern.entries.len() {
            let entry = pattern.entry(index, number, at, writer.next_seq);
            writer.push(entry);
        }
        for step in 1..=MARKS {
            writer.push(mark(at + step * 4_000));
        }
        at += ROUND_MS;
        number += 1;
    }
    while writer.next_seq + resting <= events {
        writer.push(mark(at));
        at += 1_000;
    }
    for index in 0..rest.entries.len() {
        let entry = rest.entry(index, number, at, writer.next_seq);
        writer.push(entry);
    }
    writer.flush();
    assert_eq!(writer.store.head().expect("head").seq, events);
}

fn open(path: &Path) {
    let started = Instant::now();
    // Four years after the start, so later than every entry of a million.
    let service = service(path, ts(4 * 365 * 86_400_000));
    let took = started.elapsed();

    let state = service.projection().account(&account()).expect("account");
    let mut print = DefaultHasher::new();
    serde_json::to_string(service.projection())
        .expect("projection")
        .hash(&mut print);
    for order in state.ledger.orders.keys() {
        format!("{:?}", service.order(*order)).hash(&mut print);
    }
    format!("{:?}", service.rehydrated()).hash(&mut print);
    println!(
        "{}",
        json!({
            "events": service.projection().last_seq(),
            "orders": state.ledger.orders.len(),
            "restored": service.rehydrated().restored.len(),
            "path": format!("{:?}", service.restore_path()),
            "open_ms": u64::try_from(took.as_millis()).expect("a short time"),
            "fingerprint": format!("{:016x}", print.finish()),
        })
    );
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words[..] {
        ["make", file, events] => make(Path::new(file), events.parse().expect("a number"), false),
        ["make", file, events, "snapshot"] => {
            make(Path::new(file), events.parse().expect("a number"), true);
        }
        ["open", file] => open(Path::new(file)),
        _ => panic!("usage: open_ledger make FILE EVENTS [snapshot] | open FILE"),
    }
}
