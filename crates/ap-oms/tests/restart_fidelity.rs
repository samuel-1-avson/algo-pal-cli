//! A restart changes nothing about an order (F13).
//!
//! Each case plays one script against the real [`OmsService`], a real SQLite
//! ledger and the paper venue: once without a pause, and once more for every
//! step with the process ended right after it. The orders, fills, fees, cash,
//! positions and the order of the ledger entries must come out the same.
//!
//! The market publishes a new book at every step, as a live feed does, so no
//! case depends on the depth an earlier order took.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ap_core::AccountId;
use ap_core::enums::{Actor, OrderSide, OrderType, TimeInForce};
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{BookId, LedgerEvent};
use ap_core::money::{Price, Qty};
use ap_core::types::{MarketQuote, RiskPolicy};
use ap_oms::{
    ConfirmOutcome, L2Book, Level, OmsConfig, OmsError, OmsService, PaperVenue, PreviewRequest,
    QuoteError, QuoteSource, TradePrint, TrailingStop,
};
use ap_store::EventStore;
use ap_store::projection::{InstrumentSpec, OrderPhase};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};

/// `2026-01-01T00:00:00Z`.
const BASE_MS: i64 = 1_767_225_600_000;
const HOUR: i64 = 3_600_000;
const BTC: &str = "BTC/USD";
/// More depth than any order here takes.
const DEEP: &str = "1000";
/// The client order id of the one order that each case is about.
const ORDER: &str = "the-order";

fn ts(offset_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(BASE_MS + offset_ms).expect("instant")
}

fn price(text: &str) -> Price {
    text.parse().expect("price")
}

fn dec(text: &str) -> Decimal {
    text.parse().expect("decimal")
}

fn account() -> AccountId {
    AccountId::from_parts(1, 1).expect("account")
}

/// Best first: `(price, quantity)`.
type Side = Vec<(&'static str, &'static str)>;

/// A market whose book the script sets.
#[derive(Debug, Default)]
struct Market {
    now: Mutex<Option<L2Book>>,
}

impl Market {
    fn set(&self, bids: &Side, asks: &Side, at: Timestamp) {
        let levels = |side: &Side| {
            side.iter()
                .map(|(at_price, size)| Level {
                    price: price(at_price),
                    qty: size.parse().expect("qty"),
                })
                .collect()
        };
        *self.now.lock().unwrap() = Some(L2Book {
            symbol: BTC.to_owned(),
            bids: levels(bids),
            asks: levels(asks),
            at,
        });
    }

    /// The same levels, published again at `at`.
    fn publish(&self, at: Timestamp) {
        self.now.lock().unwrap().as_mut().expect("a book").at = at;
    }
}

impl QuoteSource for Market {
    fn quote(&self, symbol: &str) -> Result<Option<MarketQuote>, QuoteError> {
        let now = self.now.lock().unwrap();
        let book = now.as_ref().expect("a book");
        let (bid, ask) = (book.bids[0].price, book.asks[0].price);
        let at = book.at.as_millisecond();
        Ok(Some(
            serde_json::from_value(json!({
                "ask": ask.to_string(), "assetClass": "CRYPTO", "bid": bid.to_string(),
                "change24h": 0, "changePct24h": 0.0, "dataQualityScore": 99,
                "exchange": "Hyperliquid", "instrumentType": "PERPETUAL", "latencyMs": 1,
                "name": symbol, "prevClose": ask.to_string(), "price": ask.to_string(),
                "provider": "HYPERLIQUID", "receivedAt": at, "sessionState": "OPEN_24_7",
                "status": "LIVE", "symbol": symbol, "timestamp": at, "tradableInPaper": true
            }))
            .expect("quote"),
        ))
    }

    fn book(&self, _symbol: &str) -> Result<Option<L2Book>, QuoteError> {
        Ok(self.now.lock().unwrap().clone())
    }
}

/// One ledger file and one market; `open` starts a process on them.
struct Desk {
    path: PathBuf,
    registry: InstrumentRegistry,
    specs: Vec<InstrumentSpec>,
    market: Arc<Market>,
}

impl Desk {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "algopal-restart-fidelity-{}-{}.sqlite",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        let registry = InstrumentRegistry::load().expect("registry");
        let spec = InstrumentSpec::from_instrument(registry.get(BTC).expect("instrument"));
        let market = Arc::new(Market::default());
        market.set(&vec![("59999", DEEP)], &vec![("60000", DEEP)], ts(0));
        Self {
            path,
            specs: vec![spec.expect("spec")],
            registry,
            market,
        }
    }

    fn open(&self, at: Timestamp) -> Result<OmsService, OmsError> {
        OmsService::open(
            EventStore::open(&self.path).expect("store"),
            self.specs.clone(),
            self.registry.clone(),
            roomy(),
            PaperVenue::default(),
            self.market.clone(),
            OmsConfig::new(account(), "UTC", None).opened_at(at),
        )
    }

    /// Ends `service` and starts the next process, as the daemon does: open, then
    /// settle what the venue could not take back.
    fn restart(&self, service: OmsService, at: Timestamp) -> Result<OmsService, OmsError> {
        drop(service);
        let mut service = self.open(at)?;
        service.settle_skipped_orders(at)?;
        Ok(service)
    }

    /// Makes the ledger refuse every entry that meets `condition`, as a full disk
    /// would. A process that ends in that state never recorded the entry.
    fn refuse_entries(&self, condition: &str) {
        rusqlite::Connection::open(&self.path)
            .expect("open")
            .execute_batch(&format!(
                "CREATE TRIGGER cut_off BEFORE INSERT ON events WHEN {condition} \
                 BEGIN SELECT RAISE(ABORT, 'cut off'); END;"
            ))
            .expect("inject");
    }

    fn accept_entries_again(&self) {
        rusqlite::Connection::open(&self.path)
            .expect("open")
            .execute_batch("DROP TRIGGER cut_off;")
            .expect("mend");
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let mut path = self.path.clone().into_os_string();
            path.push(suffix);
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Room for every order here, short ones included.
fn roomy() -> RiskPolicy {
    RiskPolicy {
        max_order_notional_usd: dec("1000000"),
        max_position_concentration_pct: 1000.0,
        max_daily_loss_pct: 100.0,
        max_account_drawdown_pct: 100.0,
        max_spread_bps: 1000.0,
        max_data_age_seconds: 86_400,
        max_open_positions: 20,
        allow_shorting: true,
        max_gross_leverage: 20.0,
        max_net_leverage: 20.0,
        ..RiskPolicy::default()
    }
}

/// What happens at one step. Time then passes to the step's instant.
#[derive(Clone)]
enum Step {
    Place(PreviewRequest),
    /// The market moves: new bids and asks.
    Book(Side, Side),
    /// A trade at a price and a quantity.
    Print(&'static str, &'static str),
    Cancel,
    Wait,
}

type Script = Vec<(i64, Step)>;

fn order(order_type: OrderType, side: OrderSide, amount: &str) -> PreviewRequest {
    PreviewRequest {
        book: BookId::Manual,
        symbol: BTC.to_owned(),
        side,
        order_type,
        qty: amount.parse().expect("qty"),
        limit_price: None,
        stop_price: None,
        trailing: None,
        time_force: Some(TimeInForce::Gtc),
        expires_at: None,
        reduce_only: false,
        client_order_id: ORDER.to_owned(),
    }
}

fn limit(side: OrderSide, amount: &str, at: &str) -> PreviewRequest {
    PreviewRequest {
        limit_price: Some(price(at)),
        ..order(OrderType::Limit, side, amount)
    }
}

/// Everything about a run that a restart must not change.
#[derive(Debug, Clone, PartialEq)]
struct Outcome {
    /// Each ledger entry without its identifiers, which depend on a counter.
    entries: Vec<String>,
    times: Vec<i64>,
    phase: OrderPhase,
    filled: Qty,
    /// Cash, fees and positions of every book.
    books: Value,
}

impl Outcome {
    fn of(service: &OmsService) -> Self {
        let mut names = BTreeMap::new();
        let log = service.store().read_range(1, 10_000).expect("log");
        let state = service.projection().account(&account()).expect("account");
        let id = service
            .projection()
            .account(&account())
            .expect("account")
            .ledger
            .orders
            .keys()
            .find(|id| service.order(**id).expect("terms").client_order_id == ORDER)
            .copied()
            .expect("the order");
        let order = &state.ledger.orders[&id];
        Self {
            entries: log
                .iter()
                .map(|stored| {
                    let mut event = serde_json::to_value(&stored.entry.event).expect("event");
                    anonymize(&mut event, &mut names);
                    event.to_string()
                })
                .collect(),
            times: log
                .iter()
                .map(|stored| stored.entry.at.as_millisecond() - BASE_MS)
                .collect(),
            phase: order.phase,
            filled: order.filled_qty,
            books: serde_json::to_value(&state.ledger.books).expect("books"),
        }
    }

    fn count(&self, kind: &str) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.contains(&format!("\"kind\":\"{kind}\"")))
            .count()
    }

    /// What `other` has and this one has not, and the other way round.
    fn difference(&self, other: &Self) -> String {
        let common = self
            .entries
            .iter()
            .zip(&other.entries)
            .zip(self.times.iter().zip(&other.times))
            .take_while(|((left, right), (at, then))| left == right && at == then)
            .count();
        let from = |outcome: &Self| {
            outcome
                .entries
                .iter()
                .zip(&outcome.times)
                .skip(common)
                .map(|(entry, at)| format!("\n      {at:>8} {}", entry.get(..230).unwrap_or(entry)))
                .collect::<Vec<_>>()
                .concat()
        };
        format!(
            "\n    without a restart: {:?}, {} filled{}\n    with it: {:?}, {} filled{}",
            self.phase,
            self.filled,
            from(self),
            other.phase,
            other.filled,
            from(other)
        )
    }
}

/// Replaces every identifier by the order in which it first appeared. The venue's
/// own number for an order says nothing about the order.
fn anonymize(value: &mut Value, names: &mut BTreeMap<String, usize>) {
    match value {
        Value::Object(fields) => {
            for (key, field) in fields {
                let is_id = key == "id" || key.ends_with("_id") || key.ends_with("Id");
                match field {
                    Value::String(_) if key.starts_with("venue") => *field = json!("venue"),
                    Value::String(id) if is_id => {
                        let next = names.len();
                        *field = json!(*names.entry(id.clone()).or_insert(next));
                    }
                    _ => anonymize(field, names),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| anonymize(item, names)),
        _ => {}
    }
}

fn place(service: &mut OmsService, request: PreviewRequest, at: Timestamp) {
    let intent = service
        .preview(Actor::Operator, request, at)
        .expect("preview");
    match service
        .confirm(Actor::Operator, intent.id, at)
        .expect("confirm")
    {
        ConfirmOutcome::Order(_) => {}
        other => panic!("{other:?}: {:?}", intent.risk_evaluation),
    }
}

/// Does what `step` says at `at`, and lets the venue catch up.
fn take(desk: &Desk, service: &mut OmsService, step: &Step, at: Timestamp) -> Result<(), OmsError> {
    desk.market.publish(at);
    match step {
        Step::Place(request) => place(service, request.clone(), at),
        Step::Book(bids, asks) => desk.market.set(bids, asks, at),
        Step::Print(at_price, size) => service.on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price(at_price),
            qty: size.parse().expect("qty"),
            at,
        })?,
        Step::Cancel => {
            let account = service.projection().account(&account()).expect("account");
            let order = *account.ledger.orders.keys().next().expect("an order");
            service.cancel(Actor::Operator, order, at)?;
        }
        Step::Wait => {}
    }
    service.pump(at).map(drop)
}

/// Plays `script`, and ends the process right after the step `restart_after`.
fn play(script: &Script, restart_after: Option<usize>) -> Result<Outcome, OmsError> {
    let desk = Desk::new();
    let mut service = desk.open(ts(0))?;
    for (index, (offset, step)) in script.iter().enumerate() {
        take(&desk, &mut service, step, ts(*offset))?;
        if restart_after == Some(index) {
            service = desk.restart(service, ts(*offset))?;
        }
    }
    Ok(Outcome::of(&service))
}

/// Plays `script` without a restart and with one after every step, and returns
/// the uninterrupted outcome once all of them agree.
fn the_same_with_a_restart_anywhere(script: &Script) -> Outcome {
    let whole = play(script, None).expect("the uninterrupted run");
    let mut failures = Vec::new();
    for index in 0..script.len() {
        match play(script, Some(index)) {
            Ok(restarted) if restarted == whole => {}
            Ok(restarted) => failures.push(format!(
                "\n  restarted after step {index}:{}",
                whole.difference(&restarted)
            )),
            Err(error) => {
                failures.push(format!("\n  restarted after step {index}: {error}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "a restart changed the run:{}",
        failures.concat()
    );
    whole
}

/// The market trades at `at_price`, and its book moves there.
fn trades(offset: i64, at_price: &'static str, bid: &'static str) -> [(i64, Step); 2] {
    [
        (
            offset,
            Step::Book(vec![(bid, DEEP)], vec![(at_price, DEEP)]),
        ),
        (offset, Step::Print(at_price, "1")),
    ]
}

/// `request` at the start, accepted, and then `steps`.
fn script(request: PreviewRequest, steps: impl IntoIterator<Item = (i64, Step)>) -> Script {
    let mut script = vec![(0, Step::Place(request)), (100, Step::Wait)];
    script.extend(steps);
    script
}

// --- Trailing stops: the best price since the order was placed ---------------

#[test]
fn a_trailing_sell_keeps_its_highest_price() {
    let request = PreviewRequest {
        trailing: Some(TrailingStop { distance_bps: 500 }),
        ..order(OrderType::StopLoss, OrderSide::Sell, "0.1")
    };
    // The high is 66,000, so the stop is at 62,700. A stop that only knows the
    // prints after a restart would be at 59,850 when 62,000 trades.
    let outcome = the_same_with_a_restart_anywhere(&script(
        request,
        [
            trades(200, "60000", "59999"),
            trades(300, "66000", "65999"),
            trades(400, "63000", "62999"),
            trades(500, "62000", "61999"),
            trades(600, "58000", "57999"),
        ]
        .concat(),
    ));
    assert_eq!(outcome.phase, OrderPhase::Filled);
    assert!(outcome.entries.iter().any(|entry| entry.contains("61999")));
}

#[test]
fn a_trailing_buy_keeps_its_lowest_price() {
    let request = PreviewRequest {
        trailing: Some(TrailingStop { distance_bps: 500 }),
        ..order(OrderType::StopLoss, OrderSide::Buy, "0.1")
    };
    // The low is 54,000, so the stop is at 56,700.
    let outcome = the_same_with_a_restart_anywhere(&script(
        request,
        [
            trades(200, "60000", "59999"),
            trades(300, "54000", "53999"),
            trades(400, "56000", "55999"),
            trades(500, "57000", "56999"),
            trades(600, "61000", "60999"),
        ]
        .concat(),
    ));
    assert_eq!(outcome.phase, OrderPhase::Filled);
    assert!(
        outcome
            .entries
            .iter()
            .any(|entry| entry.contains("\"fillPrice\":\"57000\""))
    );
}

// --- Stop-limits: once triggered, a limit order -------------------------------

/// A sell stop-limit whose trigger trades while nobody pays its limit, so it
/// rests at 58,900.
fn triggered_stop_limit() -> Script {
    let request = PreviewRequest {
        stop_price: Some(price("59000")),
        limit_price: Some(price("58900")),
        ..order(OrderType::StopLimit, OrderSide::Sell, "0.1")
    };
    script(
        request,
        [
            (
                200,
                Step::Book(vec![("58000", DEEP)], vec![("59000", DEEP)]),
            ),
            (300, Step::Print("59000", "1")),
        ],
    )
}

#[test]
fn a_triggered_stop_limit_stays_triggered() {
    let mut steps = triggered_stop_limit();
    // Someone pays more than the limit: the resting order sells, as a maker.
    steps.push((400, Step::Print("58950", "1")));
    let outcome = the_same_with_a_restart_anywhere(&steps);
    assert_eq!(outcome.phase, OrderPhase::Filled);
    assert_eq!(outcome.count("ORDER_FILLED"), 1);
}

#[test]
fn a_partly_filled_stop_limit_keeps_working_at_its_limit() {
    let mut steps = triggered_stop_limit();
    steps.extend([
        (400, Step::Print("58950", "0.04")),
        (500, Step::Print("58950", "0.03")),
        (600, Step::Print("58950", "1")),
    ]);
    let outcome = the_same_with_a_restart_anywhere(&steps);
    assert_eq!(outcome.phase, OrderPhase::Filled);
    assert_eq!(outcome.count("ORDER_FILLED"), 3);
}

#[test]
fn an_armed_stop_limit_stays_armed() {
    let request = PreviewRequest {
        stop_price: Some(price("59000")),
        limit_price: Some(price("58900")),
        ..order(OrderType::StopLimit, OrderSide::Sell, "0.1")
    };
    // A trade above the limit before the trigger must not fill it.
    let outcome = the_same_with_a_restart_anywhere(&script(
        request,
        [
            (200, Step::Print("59500", "1")),
            (
                300,
                Step::Book(vec![("58950", DEEP)], vec![("59000", DEEP)]),
            ),
            (400, Step::Print("58990", "1")),
        ],
    ));
    assert_eq!(outcome.phase, OrderPhase::Filled);
    assert_eq!(outcome.count("ORDER_FILLED"), 1);
}

// --- Limit orders: their place in the queue -----------------------------------

#[test]
fn a_limit_order_keeps_its_place_in_the_queue() {
    // One coin is bid at 59,000 before the order joins, and 0.6 of it trades.
    let bids = vec![("59000", "1")];
    let mut steps = vec![(0, Step::Book(bids, vec![("60000", DEEP)]))];
    steps.extend(script(
        limit(OrderSide::Buy, "0.1", "59000"),
        [
            (200, Step::Print("59000", "0.6")),
            (300, Step::Print("59000", "0.45")),
            (400, Step::Print("59000", "0.02")),
            (500, Step::Print("59000", "1")),
        ],
    ));
    let outcome = the_same_with_a_restart_anywhere(&steps);
    assert_eq!(outcome.phase, OrderPhase::Filled);
    assert_eq!(outcome.count("ORDER_FILLED"), 3);
}

// --- The other ways an order can end ------------------------------------------

#[test]
fn a_fixed_stop_fires_where_it_would_have() {
    let request = PreviewRequest {
        stop_price: Some(price("57000")),
        ..order(OrderType::StopLoss, OrderSide::Sell, "0.1")
    };
    let outcome = the_same_with_a_restart_anywhere(&script(
        request,
        [
            trades(200, "60000", "59999"),
            trades(300, "57500", "57499"),
            trades(400, "56500", "56499"),
        ]
        .concat(),
    ));
    assert_eq!(outcome.phase, OrderPhase::Filled);
}

#[test]
fn a_cancel_on_its_way_still_cancels() {
    let steps = script(
        limit(OrderSide::Buy, "0.1", "59000"),
        [
            (200, Step::Print("59000", "0.04")),
            (300, Step::Cancel),
            (400, Step::Wait),
            (500, Step::Print("58000", "1")),
        ],
    );
    let whole = play(&steps, None).expect("the uninterrupted run");
    assert_eq!(whole.phase, OrderPhase::Canceled);
    for index in 0..steps.len() {
        let mut restarted = play(&steps, Some(index)).expect("a restart");
        // The next process confirms a cancel when it starts. The one that was
        // asked would have taken the venue's 25 ms.
        restarted.times.clone_from(&whole.times);
        assert_eq!(restarted, whole, "restarted after step {index}");
    }
}

#[test]
fn an_order_that_ran_out_while_nothing_ran_expires() {
    let steps = script(
        PreviewRequest {
            time_force: Some(TimeInForce::Gtd),
            expires_at: Some(ts(HOUR)),
            ..limit(OrderSide::Buy, "0.1", "59000")
        },
        [(200, Step::Print("59000", "0.04"))],
    );
    let run = || {
        let desk = Desk::new();
        let mut service = desk.open(ts(0)).expect("open");
        for (offset, step) in &steps {
            take(&desk, &mut service, step, ts(*offset)).expect("step");
        }
        (desk, service)
    };
    let expect = |mut service: OmsService| {
        service.pump(ts(2 * HOUR)).expect("pump");
        Outcome::of(&service)
    };
    let (_desk, service) = run();
    let whole = expect(service);
    assert_eq!(whole.phase, OrderPhase::Expired);
    assert_eq!(whole.times.last(), Some(&HOUR));

    let (desk, service) = run();
    let service = desk
        .restart(service, ts(2 * HOUR))
        .expect("an order that ran out must not lock the ledger");
    let mut late = expect(service);
    // Nothing is stamped before the process that did it (AP-009).
    assert_eq!(late.times.last(), Some(&(2 * HOUR)));
    late.times.clone_from(&whole.times);
    assert_eq!(late, whole);
}

// --- A process that ends between two entries of one order ---------------------

/// Places `request`, and ends the process while the ledger refuses the entries
/// that meet `condition`. Returns the next process.
fn cut_off(
    desk: &Desk,
    request: PreviewRequest,
    trigger: Option<&str>,
    condition: &str,
) -> Result<OmsService, OmsError> {
    let mut service = desk.open(ts(0)).expect("open");
    place(&mut service, request, ts(0));
    if let Some(at_price) = trigger {
        service.pump(ts(100)).expect("accept");
        desk.market.publish(ts(200));
        desk.refuse_entries(condition);
        service
            .on_trade(&TradePrint {
                symbol: BTC.to_owned(),
                price: price(at_price),
                qty: "1".parse().expect("qty"),
                at: ts(200),
            })
            .expect("print");
    } else {
        desk.refuse_entries(condition);
    }
    let refused = service.pump(ts(300));
    assert!(
        matches!(refused, Err(OmsError::Store { .. })),
        "{refused:?}"
    );
    desk.accept_entries_again();
    desk.market.publish(ts(400));
    desk.restart(service, ts(400))
}

#[test]
fn a_market_order_cut_off_before_its_fill_still_fills() {
    let request = order(OrderType::Market, OrderSide::Buy, "0.1");
    let desk = Desk::new();
    let mut service = cut_off(&desk, request.clone(), None, "NEW.kind = 'ORDER_FILLED'")
        .expect("an order that was executing must not lock the ledger");
    service.pump(ts(500)).expect("pump");
    let mut late = Outcome::of(&service);
    assert_eq!(late.phase, OrderPhase::Filled);

    let whole = play(&script(request, []), None).expect("the uninterrupted run");
    assert_eq!(late.entries.len(), whole.entries.len());
    assert_eq!(late.count("ORDER_FILLED"), 1);
    assert_eq!(late.count("FEE_CHARGED"), 1);
    // It fills when the next process gets to it, not before (AP-009).
    assert_eq!(late.times.last(), Some(&450));
    late.times.clone_from(&whole.times);
    assert_eq!(late.filled, whole.filled);
}

#[test]
fn an_immediate_order_cut_off_before_its_fill_still_fills() {
    let request = PreviewRequest {
        time_force: Some(TimeInForce::Ioc),
        ..limit(OrderSide::Buy, "0.1", "60000")
    };
    let desk = Desk::new();
    let mut service = cut_off(&desk, request, None, "NEW.kind = 'ORDER_FILLED'")
        .expect("an order that was executing must not lock the ledger");
    service.pump(ts(500)).expect("pump");
    assert_eq!(Outcome::of(&service).phase, OrderPhase::Filled);
}

#[test]
fn a_stop_cut_off_between_two_fills_sells_the_rest() {
    let request = PreviewRequest {
        stop_price: Some(price("59500")),
        ..order(OrderType::StopLoss, OrderSide::Sell, "0.1")
    };
    let desk = Desk::new();
    desk.market.set(
        &vec![("59400", "0.06"), ("59390", DEEP)],
        &vec![("60000", DEEP)],
        ts(0),
    );
    let mut service = cut_off(
        &desk,
        request,
        Some("59450"),
        "NEW.kind = 'ORDER_FILLED' AND \
         (SELECT count(*) FROM events WHERE kind = 'ORDER_FILLED') > 0",
    )
    .expect("an order that was executing must not lock the ledger");
    // The market has come back above the trigger. The stop has fired already.
    desk.market
        .set(&vec![("59900", DEEP)], &vec![("60000", DEEP)], ts(450));
    service.pump(ts(500)).expect("pump");
    let outcome = Outcome::of(&service);
    assert_eq!(outcome.phase, OrderPhase::Filled);
    assert_eq!(outcome.filled, "0.1".parse().expect("qty"));
    let sold: Vec<&String> = outcome
        .entries
        .iter()
        .filter(|entry| entry.contains("\"kind\":\"ORDER_FILLED\""))
        .collect();
    assert_eq!(sold.len(), 2);
    assert!(sold[0].contains("\"qty\":\"0.06\""), "{}", sold[0]);
    assert!(sold[1].contains("\"qty\":\"0.04\""), "{}", sold[1]);
}

// --- The daemon's scheduled check of the venue against the ledger -------------

#[test]
fn the_daily_check_accepts_an_order_whose_stop_has_triggered() {
    let steps = triggered_stop_limit();
    let desk = Desk::new();
    let mut service = desk.open(ts(0)).expect("open");
    for (offset, step) in &steps {
        take(&desk, &mut service, step, ts(*offset)).expect("step");
        service.reconcile_now().expect("no drift");
    }
}

#[test]
fn the_daily_check_waits_for_a_fill_that_is_not_recorded_yet() {
    let desk = Desk::new();
    let mut service = desk.open(ts(0)).expect("open");
    let request = limit(OrderSide::Buy, "0.1", "59000");
    take(&desk, &mut service, &Step::Place(request), ts(0)).expect("place");
    take(&desk, &mut service, &Step::Wait, ts(100)).expect("accept");
    service
        .on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price("58000"),
            qty: "1".parse().expect("qty"),
            at: ts(200),
        })
        .expect("print");
    service.reconcile_now().expect("the fill is on its way");
    assert_eq!(Outcome::of(&service).phase, OrderPhase::Filled);
}

// --- What the ledger pays for it ----------------------------------------------

/// Bots protect their positions with fixed stops. Those have nothing to remember.
#[test]
fn a_fixed_stop_adds_no_entries() {
    let request = PreviewRequest {
        stop_price: Some(price("57000")),
        ..order(OrderType::StopLoss, OrderSide::Sell, "0.1")
    };
    let steps = script(request, trades(200, "60000", "59999"));
    let outcome = play(&steps, None).expect("run");
    assert_eq!(outcome.phase, OrderPhase::Accepted);
    assert_eq!(outcome.count("ORDER_PROGRESSED"), 0);
}

/// One entry for each time the pump finds the order further on, however many
/// prints moved it, and none while it stays where it is.
#[test]
fn an_order_is_recorded_once_for_each_pump_that_moved_it() {
    let desk = Desk::new();
    let mut service = desk.open(ts(0)).expect("open");
    let request = PreviewRequest {
        trailing: Some(TrailingStop { distance_bps: 500 }),
        ..order(OrderType::StopLoss, OrderSide::Sell, "0.1")
    };
    take(&desk, &mut service, &Step::Place(request), ts(0)).expect("place");
    take(&desk, &mut service, &Step::Wait, ts(100)).expect("accept");
    for (offset, at_price) in [
        (110, "60000"),
        (120, "61000"),
        (130, "62000"),
        (140, "61500"),
    ] {
        service
            .on_trade(&TradePrint {
                symbol: BTC.to_owned(),
                price: price(at_price),
                qty: "1".parse().expect("qty"),
                at: ts(offset),
            })
            .expect("print");
    }
    for offset in [150, 400, 650] {
        service.pump(ts(offset)).expect("pump");
    }
    let outcome = Outcome::of(&service);
    assert_eq!(outcome.count("ORDER_PROGRESSED"), 1);
    assert!(
        outcome
            .entries
            .last()
            .unwrap()
            .contains("\"trailingExtreme\":\"62000\"")
    );
    assert_eq!(outcome.times.last(), Some(&150));
}

/// The market and the ledger entries this file needs exist under these names.
#[test]
fn the_entries_are_recognized() {
    let event = LedgerEvent::OrderCanceled {
        order_id: ap_core::OrderId::from_parts(1, 1).expect("order"),
    };
    assert_eq!(event.kind(), "ORDER_CANCELED");
    let mut value = serde_json::to_value(&event).expect("event");
    anonymize(&mut value, &mut BTreeMap::new());
    assert_eq!(value, json!({"kind": "ORDER_CANCELED", "orderId": 0}));
}
