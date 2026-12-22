//! Safety regressions from the 2026-12-13 audit.
//!
//! Each case asserts a control under the condition that used to defeat it: an
//! order the venue has forgotten, a failed append, a second writer, several
//! orders that are each harmless alone. They drive the real [`OmsService`], a
//! real SQLite ledger and the paper venue; only the market is scripted.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::similar_names
)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ap_core::enums::{Actor, EconomicCountry, EventImpact, OrderSide, OrderType, TimeInForce};
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{BookId, KillSwitchLevel, LedgerEvent};
use ap_core::money::{Price, Qty};
use ap_core::types::{EconomicEvent, MarketQuote, RiskPolicy};
use ap_core::{AccountId, BotId, OrderId};
use ap_oms::{
    BlackoutError, BlackoutSource, ConfirmOutcome, L2Book, Level, OmsConfig, OmsError, OmsService,
    PaperVenue, PreviewRequest, QuoteError, QuoteSource, TradePrint, TrailingStop,
};
use ap_store::EventStore;
use ap_store::projection::{InstrumentSpec, OrderPhase};
use jiff::{SignedDuration, Timestamp, Zoned};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use rust_decimal::Decimal;
use serde_json::json;

/// `2026-01-01T00:00:00Z`.
const BASE_MS: i64 = 1_767_225_600_000;
const BTC: &str = "BTC/USD";
const ETH: &str = "ETH/USD";

fn ts(offset_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(BASE_MS + offset_ms).expect("instant")
}

fn price(text: &str) -> Price {
    text.parse().expect("price")
}

fn qty(text: &str) -> Qty {
    text.parse().expect("qty")
}

fn dec(text: &str) -> Decimal {
    text.parse().expect("decimal")
}

fn account() -> AccountId {
    AccountId::from_parts(1, 1).expect("account")
}

fn bot(seed: u128) -> BotId {
    BotId::from_parts(2, seed).expect("bot")
}

fn quote(symbol: &str, last: &str, at: Timestamp) -> MarketQuote {
    let last = dec(last);
    serde_json::from_value(json!({
        "ask": (last + Decimal::ONE).to_string(), "assetClass": "CRYPTO",
        "bid": (last - Decimal::ONE).to_string(), "change24h": 0, "changePct24h": 0.0,
        "dataQualityScore": 99, "exchange": "Hyperliquid", "instrumentType": "PERPETUAL",
        "latencyMs": 1, "name": symbol, "prevClose": last.to_string(),
        "price": last.to_string(), "provider": "HYPERLIQUID",
        "receivedAt": at.as_millisecond(), "sessionState": "OPEN_24_7", "status": "LIVE",
        "symbol": symbol, "timestamp": at.as_millisecond(), "tradableInPaper": true
    }))
    .expect("quote")
}

fn book(symbol: &str, bid: &str, ask: &str, at: Timestamp) -> L2Book {
    let level = |text: &str| Level {
        price: price(text),
        qty: qty("1000000"),
    };
    L2Book {
        symbol: symbol.to_owned(),
        bids: vec![level(bid)],
        asks: vec![level(ask)],
        at,
    }
}

/// A market whose quotes and books a test sets by hand.
#[derive(Debug, Default)]
struct Scripted {
    quotes: Mutex<BTreeMap<String, MarketQuote>>,
    books: Mutex<BTreeMap<String, L2Book>>,
}

impl Scripted {
    /// Puts `symbol` at `last` as of `at`, with a one-unit spread.
    fn set(&self, symbol: &str, last: &str, at: Timestamp) {
        let bid = (dec(last) - Decimal::ONE).to_string();
        self.quotes
            .lock()
            .unwrap()
            .insert(symbol.to_owned(), quote(symbol, last, at));
        self.books
            .lock()
            .unwrap()
            .insert(symbol.to_owned(), book(symbol, &bid, last, at));
    }
}

impl QuoteSource for Scripted {
    fn quote(&self, symbol: &str) -> Result<Option<MarketQuote>, QuoteError> {
        Ok(self.quotes.lock().unwrap().get(symbol).cloned())
    }

    fn book(&self, symbol: &str) -> Result<Option<L2Book>, QuoteError> {
        Ok(self.books.lock().unwrap().get(symbol).cloned())
    }
}

/// One ledger file, one market and one policy; `open` starts a process on it.
struct Desk {
    path: PathBuf,
    registry: InstrumentRegistry,
    specs: Vec<InstrumentSpec>,
    policy: RiskPolicy,
    market: Arc<Scripted>,
    snapshot_every: Option<u64>,
    /// What the clock says when the next process opens the ledger.
    opens_at: Option<Timestamp>,
}

impl Desk {
    fn new(tag: &str, policy: RiskPolicy) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "algopal-oms-safety-{tag}-{}-{}.sqlite",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        let registry = InstrumentRegistry::load().expect("registry");
        let specs = [BTC, ETH]
            .iter()
            .map(|symbol| {
                InstrumentSpec::from_instrument(registry.get(symbol).expect("instrument"))
                    .expect("spec")
            })
            .collect();
        let market = Arc::new(Scripted::default());
        market.set(BTC, "60000", ts(0));
        market.set(ETH, "3000", ts(0));
        Self {
            path,
            registry,
            specs,
            policy,
            market,
            snapshot_every: None,
            opens_at: None,
        }
    }

    /// Makes every insert into `table` that meets `condition` fail, as a full
    /// disk or a lock would, until [`mend`](Self::mend).
    fn break_writes(&self, table: &str, condition: &str) {
        rusqlite::Connection::open(&self.path)
            .expect("open")
            .execute_batch(&format!(
                "CREATE TRIGGER injected_fault BEFORE INSERT ON {table} WHEN {condition} \
                 BEGIN SELECT RAISE(ABORT, 'injected fault'); END;"
            ))
            .expect("inject");
    }

    fn mend(&self) {
        rusqlite::Connection::open(&self.path)
            .expect("open")
            .execute_batch("DROP TRIGGER injected_fault;")
            .expect("mend");
    }

    fn try_open(&self) -> Result<OmsService, OmsError> {
        let mut config = OmsConfig::new(account(), "UTC", self.snapshot_every);
        config.opened_at = self.opens_at;
        OmsService::open(
            EventStore::open(&self.path).expect("store"),
            self.specs.clone(),
            self.registry.clone(),
            self.policy.clone(),
            PaperVenue::default(),
            self.market.clone(),
            config,
        )
    }

    fn open(&self) -> OmsService {
        self.try_open().expect("open service")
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

/// Room for every case that is not about a limit; shorting stays off.
fn roomy() -> RiskPolicy {
    RiskPolicy {
        max_order_notional_usd: dec("1000000"),
        max_position_concentration_pct: 1000.0,
        max_daily_loss_pct: 100.0,
        max_account_drawdown_pct: 100.0,
        max_spread_bps: 1000.0,
        max_data_age_seconds: 86_400,
        max_open_positions: 20,
        max_gross_leverage: 20.0,
        max_net_leverage: 20.0,
        ..RiskPolicy::default()
    }
}

fn market(side: OrderSide, size: &str, client: &str) -> PreviewRequest {
    PreviewRequest {
        book: BookId::Manual,
        symbol: BTC.to_owned(),
        side,
        order_type: OrderType::Market,
        qty: qty(size),
        limit_price: None,
        stop_price: None,
        trailing: None,
        time_force: Some(TimeInForce::Gtc),
        expires_at: None,
        reduce_only: false,
        client_order_id: client.to_owned(),
    }
}

fn limit(side: OrderSide, size: &str, at: &str, client: &str) -> PreviewRequest {
    PreviewRequest {
        order_type: OrderType::Limit,
        limit_price: Some(price(at)),
        ..market(side, size, client)
    }
}

/// Previews and confirms `request`; `None` when risk refused it.
fn place(
    service: &mut OmsService,
    actor: Actor,
    request: PreviewRequest,
    at: Timestamp,
) -> Option<OrderId> {
    let intent = service.preview(actor, request, at).expect("preview");
    if !intent.risk_evaluation.approved {
        return None;
    }
    match service.confirm(actor, intent.id, at).expect("confirm") {
        ConfirmOutcome::Order(order) => Some(order),
        ConfirmOutcome::Rejected { .. } => None,
        other => panic!("unexpected outcome {other:?}"),
    }
}

/// Buys `size` BTC at market and lets it fill.
fn go_long(service: &mut OmsService, size: &str) {
    place(
        service,
        Actor::Operator,
        market(OrderSide::Buy, size, "entry"),
        ts(0),
    )
    .expect("entry order");
    service.pump(ts(60)).expect("entry fill");
    service
        .update_mark(Actor::System, BTC, price("60000"), ts(60), ts(60))
        .expect("mark");
    assert_eq!(position(service, BookId::Manual, BTC), dec(size));
}

fn position(service: &OmsService, book: BookId, symbol: &str) -> Decimal {
    service
        .projection()
        .account(&account())
        .and_then(|state| state.ledger.books.get(&book))
        .and_then(|state| state.positions.get(symbol))
        .map_or(Decimal::ZERO, |position| position.qty.amount())
}

fn phase(service: &OmsService, order: OrderId) -> OrderPhase {
    service
        .projection()
        .account(&account())
        .unwrap()
        .ledger
        .orders[&order]
        .phase
}

fn trade(service: &mut OmsService, at_price: &str, size: &str, at: Timestamp) {
    service
        .on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price(at_price),
            qty: qty(size),
            at,
        })
        .expect("print");
    service.pump(at).expect("pump");
}

// --- AP-015: lot and tick size ----------------------------------------------

#[test]
fn a_quantity_that_is_not_a_whole_number_of_lots_is_refused() {
    let desk = Desk::new("lot", roomy());
    let mut service = desk.open();
    // BTC/USD trades in lots of 0.0001.
    for bad in ["0.00005", "0.012345678901234567"] {
        let refused = service.preview(
            Actor::Operator,
            market(OrderSide::Buy, bad, &format!("lot-{bad}")),
            ts(0),
        );
        assert!(
            matches!(&refused, Err(OmsError::InvalidOrder { reason }) if reason.contains("0.0001")),
            "{bad}: {refused:?}"
        );
    }
    assert!(
        place(
            &mut service,
            Actor::Operator,
            market(OrderSide::Buy, "0.0001", "one-lot"),
            ts(0)
        )
        .is_some()
    );
}

#[test]
fn a_limit_price_between_ticks_is_refused() {
    let desk = Desk::new("tick", roomy());
    let mut service = desk.open();
    // BTC/USD has a tick of 1.
    let refused = service.preview(
        Actor::Operator,
        limit(OrderSide::Buy, "0.1", "59000.5", "off-tick"),
        ts(0),
    );
    assert!(
        matches!(&refused, Err(OmsError::InvalidOrder { reason }) if reason.contains("tick")),
        "{refused:?}"
    );
}

#[test]
fn passive_rounding_never_costs_the_owner_more() {
    let registry = InstrumentRegistry::load().expect("registry");
    let btc = registry.get(BTC).expect("instrument");
    for (side, raw, expected) in [
        (OrderSide::Buy, "47755.5", "47755"),
        (OrderSide::Sell, "47755.5", "47756"),
        (OrderSide::Buy, "47755", "47755"),
        (OrderSide::Sell, "47755", "47755"),
    ] {
        let rounded = btc.passive_tick(side, price(raw)).expect("a tick");
        assert_eq!(rounded, price(expected), "{side:?} {raw}");
        assert!(btc.is_on_tick(rounded));
    }
    assert_eq!(btc.passive_tick(OrderSide::Buy, price("0.5")), None);
}

// --- AP-001: the kill switch does as much as it can --------------------------

/// A GTD order is the simplest one a restarted venue cannot take back.
fn gtd(side: OrderSide, size: &str, at: &str, client: &str) -> PreviewRequest {
    PreviewRequest {
        time_force: Some(TimeInForce::Gtd),
        expires_at: Some(ts(86_400_000)),
        ..limit(side, size, at, client)
    }
}

/// A long position plus one open order, ready for the caller to forget at the venue.
fn desk_with_a_forgotten_order(tag: &str) -> (Desk, OrderId) {
    let desk = Desk::new(tag, roomy());
    let mut service = desk.open();
    go_long(&mut service, "0.1");
    let order = place(
        &mut service,
        Actor::Operator,
        gtd(OrderSide::Buy, "0.1", "50000", "gtd"),
        ts(100),
    )
    .expect("resting order");
    service.pump(ts(200)).expect("accept");
    drop(service);
    (desk, order)
}

#[test]
fn flatten_closes_the_position_when_the_venue_has_forgotten_an_order() {
    let (desk, forgotten) = desk_with_a_forgotten_order("forgotten");
    let mut service = desk.open();
    assert!(service.forget_venue_order_for_test(forgotten));
    let closes = service
        .set_kill_switch(Actor::Operator, Some(KillSwitchLevel::Flatten), ts(1_000))
        .expect("flatten must not stop at the forgotten order");
    assert_eq!(closes.len(), 1);
    service.pump(ts(2_000)).expect("pump");
    assert_eq!(position(&service, BookId::Manual, BTC), Decimal::ZERO);
    assert_eq!(phase(&service, forgotten), OrderPhase::Canceled);
}

#[test]
fn cancel_settles_an_order_the_venue_has_forgotten() {
    let (desk, forgotten) = desk_with_a_forgotten_order("cancel-forgotten");
    let mut service = desk.open();
    assert!(service.forget_venue_order_for_test(forgotten));
    service
        .cancel(Actor::Operator, forgotten, ts(1_000))
        .expect("the operator can always clear an open order");
    assert_eq!(phase(&service, forgotten), OrderPhase::Canceled);
    assert!(matches!(
        service.cancel(Actor::Operator, forgotten, ts(1_100)),
        Err(OmsError::OrderNotOpen { .. })
    ));
    // The log stays replayable.
    drop(service);
    assert_eq!(phase(&desk.open(), forgotten), OrderPhase::Canceled);
}

#[test]
fn a_position_that_cannot_be_closed_does_not_protect_the_others() {
    let desk = Desk::new("partial-flatten", roomy());
    let mut service = desk.open();
    go_long(&mut service, "0.1");
    place(
        &mut service,
        Actor::Operator,
        PreviewRequest {
            symbol: ETH.to_owned(),
            ..market(OrderSide::Buy, "1", "eth")
        },
        ts(100),
    )
    .expect("eth order");
    service.pump(ts(200)).expect("fill");
    service
        .update_mark(Actor::System, ETH, price("3000"), ts(200), ts(200))
        .expect("mark");
    let refused_symbol = BTC;
    desk.market.quotes.lock().unwrap().remove(refused_symbol);

    let error = service
        .set_kill_switch(Actor::Operator, Some(KillSwitchLevel::Flatten), ts(1_000))
        .expect_err("one position has no price");
    assert!(error.to_string().contains(refused_symbol), "{error}");
    service.pump(ts(2_000)).expect("pump");
    assert_eq!(
        position(&service, BookId::Manual, ETH),
        Decimal::ZERO,
        "the position that could be closed was not: {error}"
    );
    assert_eq!(position(&service, BookId::Manual, BTC), dec("0.1"));
}

#[test]
fn a_cancel_never_discards_a_fill_the_venue_has_not_reported() {
    let desk = Desk::new("unreported", roomy());
    let mut service = desk.open();
    let order = place(
        &mut service,
        Actor::Operator,
        limit(OrderSide::Buy, "0.1", "59000", "rest"),
        ts(0),
    )
    .expect("order");
    service.pump(ts(100)).expect("accept");
    // The print fills the order at the venue; no pump has recorded it yet.
    service
        .on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price("58000"),
            qty: qty("1"),
            at: ts(200),
        })
        .expect("print");
    let late = service.cancel(Actor::Operator, order, ts(210));
    assert!(
        matches!(late, Err(OmsError::OrderNotOpen { .. })),
        "{late:?}"
    );
    assert_eq!(phase(&service, order), OrderPhase::Filled);
    assert_eq!(position(&service, BookId::Manual, BTC), dec("0.1"));
}

// --- AP-002: an open position always has a mark ------------------------------

fn mark(service: &OmsService, symbol: &str) -> Option<Decimal> {
    service
        .projection()
        .account(&account())
        .and_then(|state| state.marks.get(symbol))
        .map(|mark| mark.price.amount())
}

#[test]
fn a_fill_on_an_unmarked_symbol_leaves_the_account_usable() {
    let desk = Desk::new("unmarked", roomy());
    let mut service = desk.open();
    assert_eq!(mark(&service, BTC), None);
    place(
        &mut service,
        Actor::Operator,
        market(OrderSide::Buy, "0.1", "first"),
        ts(0),
    )
    .expect("order");
    service.pump(ts(60)).expect("fill");

    // The observed quote, not the fill price, is what values the position.
    assert_eq!(mark(&service, BTC), Some(dec("60000")));
    service
        .projection()
        .valuation(&account())
        .expect("the account can be valued");
    let closes = service
        .set_kill_switch(Actor::Operator, Some(KillSwitchLevel::Flatten), ts(1_000))
        .expect("flatten");
    assert_eq!(closes.len(), 1);
    service.pump(ts(2_000)).expect("pump");
    assert_eq!(position(&service, BookId::Manual, BTC), Decimal::ZERO);
}

#[test]
fn the_tick_keeps_the_mark_of_an_open_position_fresh() {
    let desk = Desk::new("cadence", roomy());
    let mut service = desk.open();
    go_long(&mut service, "0.1");
    let before = service.store().len().expect("len");

    // Nothing newer to record: no event.
    service.tick(ts(30_000)).expect("tick");
    assert_eq!(service.store().len().expect("len"), before);

    desk.market.set(BTC, "57000", ts(90_000));
    service.tick(ts(90_000)).expect("tick");
    assert_eq!(mark(&service, BTC), Some(dec("57000")));

    // One mark a minute, not one a tick.
    let after = service.store().len().expect("len");
    desk.market.set(BTC, "56990", ts(91_000));
    service.tick(ts(91_000)).expect("tick");
    assert_eq!(service.store().len().expect("len"), after);

    // A symbol without a position is not marked.
    desk.market.set(ETH, "2900", ts(200_000));
    service.tick(ts(200_000)).expect("tick");
    assert_eq!(mark(&service, ETH), None);
}

// --- AP-007: one ledger, one current writer ---------------------------------

#[test]
fn a_second_writer_gets_a_conflict_and_the_ledger_stays_readable() {
    let desk = Desk::new("two-writers", roomy());
    let mut first = desk.open();
    let intent = first
        .preview(
            Actor::Operator,
            market(OrderSide::Buy, "0.1", "shared"),
            ts(0),
        )
        .expect("preview");
    // The second process opens while the intent is pending, so its own copy of
    // the state still allows the confirm that the first one is about to make.
    let mut second = desk.open();
    first
        .confirm(Actor::Operator, intent.id, ts(10))
        .expect("the first confirm");
    let written = first.store().len().expect("len");

    let late = second
        .confirm(Actor::Operator, intent.id, ts(20))
        .expect_err("the second confirm was checked against an old state");
    assert!(late.to_string().contains("another process"), "{late}");
    let late = second
        .update_mark(Actor::System, BTC, price("60100"), ts(30), ts(30))
        .expect_err("a single event is checked the same way");
    assert!(late.to_string().contains("another process"), "{late}");
    assert_eq!(
        first.store().len().expect("len"),
        written,
        "a refused writer wrote something"
    );

    // The first writer is not disturbed, and the ledger opens again.
    first.pump(ts(60)).expect("pump");
    drop(first);
    drop(second);
    let reopened = desk.try_open().expect("the ledger must stay readable");
    assert_eq!(
        reopened
            .projection()
            .account(&account())
            .unwrap()
            .ledger
            .orders
            .len(),
        1
    );
}

// --- AP-006 and AP-018: what the venue did reaches the ledger, once ----------

/// How many `kind` events the log holds.
fn count(service: &OmsService, kind: &str) -> usize {
    service
        .store()
        .read_range(1, 10_000)
        .expect("log")
        .iter()
        .filter(|stored| stored.entry.event.kind() == kind)
        .count()
}

#[test]
fn a_failed_append_loses_no_venue_event_and_splits_no_fill_from_its_fee() {
    for kind in ["FEE_CHARGED", "ORDER_FILLED", "ORDER_ACCEPTED"] {
        let desk = Desk::new("fault", roomy());
        let mut service = desk.open();
        let order = place(
            &mut service,
            Actor::Operator,
            market(OrderSide::Buy, "0.1", "fault"),
            ts(0),
        )
        .expect("order");
        desk.break_writes("events", &format!("NEW.kind = '{kind}'"));
        service.pump(ts(60)).expect_err("the append fails");
        assert_eq!(
            count(&service, "ORDER_FILLED"),
            count(&service, "FEE_CHARGED"),
            "{kind}: a fill and its fee are one fact"
        );

        desk.mend();
        service.pump(ts(120)).expect("the next pump succeeds");
        assert_eq!(
            phase(&service, order),
            OrderPhase::Filled,
            "{kind}: the fill was lost"
        );
        assert_eq!(position(&service, BookId::Manual, BTC), dec("0.1"));
        assert_eq!(count(&service, "ORDER_FILLED"), 1, "{kind}");
        assert_eq!(count(&service, "FEE_CHARGED"), 1, "{kind}");
        drop(service);
        assert_eq!(position(&desk.open(), BookId::Manual, BTC), dec("0.1"));
    }
}

#[test]
fn a_failed_append_loses_no_cancel() {
    let desk = Desk::new("fault-cancel", roomy());
    let mut service = desk.open();
    let order = place(
        &mut service,
        Actor::Operator,
        limit(OrderSide::Buy, "0.1", "59000", "rest"),
        ts(0),
    )
    .expect("order");
    service.pump(ts(100)).expect("accept");
    service
        .cancel(Actor::Operator, order, ts(200))
        .expect("cancel");
    desk.break_writes("events", "NEW.kind = 'ORDER_CANCELED'");
    service.pump(ts(300)).expect_err("the append fails");
    desk.mend();
    service.pump(ts(400)).expect("the next pump succeeds");
    assert_eq!(phase(&service, order), OrderPhase::Canceled);
}

#[test]
fn a_confirm_that_could_not_be_saved_leaves_nothing_behind() {
    let desk = Desk::new("fault-confirm", roomy());
    let mut service = desk.open();
    let intent = service
        .preview(
            Actor::Operator,
            market(OrderSide::Buy, "0.1", "unsaved"),
            ts(0),
        )
        .expect("preview");
    desk.break_writes("events", "NEW.kind = 'ORDER_SUBMITTED'");
    service
        .confirm(Actor::Operator, intent.id, ts(0))
        .expect_err("the append fails");
    desk.mend();

    // The venue takes the order back, and its answer names an order the ledger
    // never had. That must not disturb the order behind it.
    let next = place(
        &mut service,
        Actor::Operator,
        market(OrderSide::Buy, "0.2", "next"),
        ts(10),
    )
    .expect("order");
    service.pump(ts(100)).expect("pump");
    assert_eq!(phase(&service, next), OrderPhase::Filled);
    assert_eq!(position(&service, BookId::Manual, BTC), dec("0.2"));
}

#[test]
fn a_failed_snapshot_is_not_a_failed_write() {
    let mut desk = Desk::new("fault-snapshot", roomy());
    desk.snapshot_every = Some(1);
    let mut service = desk.open();
    let order = place(
        &mut service,
        Actor::Operator,
        market(OrderSide::Buy, "0.1", "snapshot"),
        ts(0),
    )
    .expect("order");
    desk.break_writes("snapshots", "1");
    service
        .pump(ts(60))
        .expect("the events are saved; only the cache is not");
    assert_eq!(phase(&service, order), OrderPhase::Filled);
    desk.mend();
    service.pump(ts(120)).expect("pump");
    assert_eq!(count(&service, "ORDER_FILLED"), 1, "recorded twice");
    assert_eq!(position(&service, BookId::Manual, BTC), dec("0.1"));
}

// --- AP-003: working orders count, and closing orders only close -------------

fn closing(request: PreviewRequest) -> PreviewRequest {
    PreviewRequest {
        reduce_only: true,
        ..request
    }
}

/// One times equity gross and net, and nothing else in the way.
fn one_times() -> RiskPolicy {
    RiskPolicy {
        max_gross_leverage: 1.0,
        max_net_leverage: 1.0,
        ..roomy()
    }
}

#[test]
fn resting_orders_count_against_the_exposure_caps() {
    let desk = Desk::new("stacked-limits", one_times());
    let mut service = desk.open();
    let placed = (0..10)
        .filter_map(|n| {
            place(
                &mut service,
                Actor::Operator,
                limit(OrderSide::Buy, "0.4", "59000", &format!("stack-{n}")),
                ts(n),
            )
        })
        .count();
    service.pump(ts(100)).expect("accept");
    trade(&mut service, "58000", "100", ts(200));
    let held = position(&service, BookId::Manual, BTC);
    assert!(
        held * dec("60000") <= dec("100000"),
        "{placed} orders filled into {held} BTC, above one times equity"
    );
    assert_eq!(placed, 4, "four orders of $24,000 fit into $100,000");
}

#[test]
fn orders_still_on_their_way_count_against_the_exposure_caps() {
    let desk = Desk::new("in-flight", one_times());
    let mut service = desk.open();
    let placed = (0..10)
        .filter_map(|n| {
            place(
                &mut service,
                Actor::Operator,
                market(OrderSide::Buy, "0.4", &format!("flight-{n}")),
                ts(n),
            )
        })
        .count();
    service.pump(ts(1_000)).expect("pump");
    assert_eq!(placed, 4);
    assert_eq!(position(&service, BookId::Manual, BTC), dec("1.6"));
}

#[test]
fn an_order_on_another_symbol_counts_too() {
    let desk = Desk::new("other-symbol", one_times());
    let mut service = desk.open();
    place(
        &mut service,
        Actor::Operator,
        limit(OrderSide::Buy, "1.5", "59000", "btc"),
        ts(0),
    )
    .expect("$90,000 fits");
    let eth = |size: &str, client: &str| PreviewRequest {
        symbol: ETH.to_owned(),
        ..market(OrderSide::Buy, size, client)
    };
    assert!(place(&mut service, Actor::Operator, eth("4", "eth-big"), ts(1)).is_none());
    assert!(place(&mut service, Actor::Operator, eth("3", "eth-fits"), ts(2)).is_some());
}

#[test]
fn closing_orders_together_never_open_a_position() {
    let desk = Desk::new("stacked-closes", roomy());
    let mut service = desk.open();
    go_long(&mut service, "0.1");
    // A take-profit ladder: each order may close the whole position, and that
    // must stay possible.
    let ladder: Vec<OrderId> = ["61000", "61100", "61200"]
        .into_iter()
        .map(|at| {
            place(
                &mut service,
                Actor::Operator,
                closing(limit(OrderSide::Sell, "0.1", at, at)),
                ts(100),
            )
            .expect("a close is admitted")
        })
        .collect();
    service.pump(ts(200)).expect("accept");
    trade(&mut service, "62000", "10", ts(300));
    assert_eq!(
        position(&service, BookId::Manual, BTC),
        Decimal::ZERO,
        "closing orders opened a short"
    );
    for order in ladder {
        assert!(
            !phase(&service, order).is_open(),
            "nothing is left to close"
        );
    }
}

#[test]
fn closing_orders_confirmed_before_one_pump_never_open_a_position() {
    let desk = Desk::new("double-close", roomy());
    let mut service = desk.open();
    go_long(&mut service, "0.1");
    for client in ["one", "two", "three"] {
        place(
            &mut service,
            Actor::Operator,
            closing(market(OrderSide::Sell, "0.1", client)),
            ts(100),
        );
    }
    service.pump(ts(1_000)).expect("pump");
    assert_eq!(position(&service, BookId::Manual, BTC), Decimal::ZERO);
}

#[test]
fn an_order_admitted_as_a_close_stays_one() {
    let desk = Desk::new("plain-close", roomy());
    let mut service = desk.open();
    go_long(&mut service, "0.1");
    // Not flagged, but it skipped the exposure checks because it only closes.
    let target = place(
        &mut service,
        Actor::Operator,
        limit(OrderSide::Sell, "0.1", "61000", "target"),
        ts(100),
    )
    .expect("order");
    // The position is spoken for, so a second plain sell would open a short.
    assert!(
        place(
            &mut service,
            Actor::Operator,
            limit(OrderSide::Sell, "0.1", "61500", "second"),
            ts(110),
        )
        .is_none(),
        "two sells of one position passed as two closes"
    );
    service.pump(ts(200)).expect("accept");
    place(
        &mut service,
        Actor::Operator,
        closing(market(OrderSide::Sell, "0.1", "now")),
        ts(300),
    )
    .expect("a flagged close is never refused because of the resting one");
    service.pump(ts(400)).expect("fill");
    trade(&mut service, "62000", "10", ts(500));
    assert_eq!(position(&service, BookId::Manual, BTC), Decimal::ZERO);
    assert!(!phase(&service, target).is_open());
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 24,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(0x5EED_0003),
        ..ProptestConfig::default()
    })]

    /// Whatever the desk accepts, and in whichever order it fills, the account
    /// stays inside its caps.
    #[test]
    fn no_accepted_set_of_orders_breaches_a_cap(
        shorting in any::<bool>(),
        up_first in any::<bool>(),
        orders in prop::collection::vec(
            (any::<bool>(), any::<bool>(), 0_u8..3, 1_u32..12, any::<bool>(), any::<bool>()),
            1..14,
        ),
    ) {
        let desk = Desk::new("caps", RiskPolicy { allow_shorting: shorting, ..one_times() });
        let mut service = desk.open();
        let mut now = 0;
        for (n, (btc, buy, kind, size, flagged, pump)) in orders.into_iter().enumerate() {
            let (symbol, lots, low, high) = if btc {
                (BTC, "0.1", "59000", "61000")
            } else {
                (ETH, "2", "2950", "3050")
            };
            let side = if buy { OrderSide::Buy } else { OrderSide::Sell };
            let size = (dec(lots) * Decimal::from(size)).to_string();
            let client = format!("order-{n}");
            let mut request = if kind == 0 {
                market(side, &size, &client)
            } else {
                limit(side, &size, if buy { low } else { high }, &client)
            };
            request.symbol = symbol.to_owned();
            request.reduce_only = flagged;
            now += 10;
            place(&mut service, Actor::Operator, request, ts(now));
            if pump {
                now += 100;
                service.pump(ts(now)).expect("pump");
                check_caps(&service, shorting)?;
            }
        }
        now += 100;
        service.pump(ts(now)).expect("pump");
        let mut prints = [(BTC, "58000", "62000"), (ETH, "2900", "3100")].to_vec();
        prints.extend(prints.clone());
        for (pass, (symbol, down, up)) in prints.into_iter().enumerate() {
            let rising = up_first == (pass < 2);
            now += 100;
            service
                .on_trade(&TradePrint {
                    symbol: symbol.to_owned(),
                    price: price(if rising { up } else { down }),
                    qty: qty("10000"),
                    at: ts(now),
                })
                .expect("print");
            service.pump(ts(now)).expect("pump");
            check_caps(&service, shorting)?;
        }
    }
}

/// Gross exposure at the fixed marks, against the $100,000 the account opened
/// with. One percent covers the fees and the spread paid since an order was
/// admitted.
fn check_caps(service: &OmsService, shorting: bool) -> Result<(), TestCaseError> {
    let btc = position(service, BookId::Manual, BTC);
    let eth = position(service, BookId::Manual, ETH);
    let gross = btc.abs() * dec("60000") + eth.abs() * dec("3000");
    prop_assert!(
        gross <= dec("101000"),
        "{btc} BTC and {eth} ETH are ${gross} against $100,000"
    );
    if !shorting {
        prop_assert!(
            btc >= Decimal::ZERO && eth >= Decimal::ZERO,
            "short {btc} BTC, {eth} ETH with shorting off"
        );
    }
    Ok(())
}

// --- AP-005 and AP-013: what a halt stops, and what it lets through ----------

#[test]
fn halt_new_cancels_orders_that_add_risk_and_keeps_those_that_close() {
    let desk = Desk::new("halt", roomy());
    let mut service = desk.open();
    go_long(&mut service, "0.1");
    let adds = place(
        &mut service,
        Actor::Operator,
        limit(OrderSide::Buy, "0.1", "59000", "adds"),
        ts(100),
    )
    .expect("order");
    let closes = place(
        &mut service,
        Actor::Operator,
        closing(limit(OrderSide::Sell, "0.1", "61000", "closes")),
        ts(100),
    )
    .expect("order");
    service.pump(ts(200)).expect("accept");
    service
        .set_kill_switch(Actor::Operator, Some(KillSwitchLevel::HaltNew), ts(300))
        .expect("halt");
    service.pump(ts(400)).expect("pump");
    trade(&mut service, "58000", "10", ts(500));
    assert_eq!(
        position(&service, BookId::Manual, BTC),
        dec("0.1"),
        "a halted account bought more"
    );
    assert_eq!(phase(&service, adds), OrderPhase::Canceled);
    assert_eq!(phase(&service, closes), OrderPhase::Accepted);
    trade(&mut service, "62000", "10", ts(600));
    assert_eq!(position(&service, BookId::Manual, BTC), Decimal::ZERO);
}

#[test]
fn a_trade_cannot_overtake_a_cancel_that_was_due_before_it() {
    // The daemon ticks every 250 ms and a cancel takes 25 ms, so trades arrive
    // in between. No tick runs in this case: the trade is the next thing the
    // venue hears after the halt.
    let desk = Desk::new("overtake", roomy());
    let mut service = desk.open();
    let order = place(
        &mut service,
        Actor::Operator,
        limit(OrderSide::Buy, "0.5", "59000", "rest"),
        ts(0),
    )
    .expect("order");
    service.pump(ts(50)).expect("accept");
    service
        .set_kill_switch(Actor::Operator, Some(KillSwitchLevel::HaltNew), ts(100))
        .expect("halt");
    trade(&mut service, "58000", "1000", ts(200));
    assert_eq!(
        position(&service, BookId::Manual, BTC),
        Decimal::ZERO,
        "a canceled order filled"
    );
    assert_eq!(phase(&service, order), OrderPhase::Canceled);
}

#[test]
fn a_halted_bot_can_close_its_position_and_nothing_more() {
    let desk = Desk::new("halted-bot", roomy());
    let mut service = desk.open();
    let id = bot(7);
    let (actor, owned) = (Actor::Bot(id), BookId::Bot(id));
    // A bot never sets the flag; only the direction of its order says it closes.
    let order = |side, size: &str, client: &str| PreviewRequest {
        book: owned,
        ..market(side, size, client)
    };
    place(
        &mut service,
        actor,
        order(OrderSide::Buy, "0.1", "in"),
        ts(0),
    )
    .expect("entry");
    service.pump(ts(100)).expect("fill");
    service
        .set_kill_switch(Actor::Operator, Some(KillSwitchLevel::HaltNew), ts(200))
        .expect("halt");
    for (side, size) in [(OrderSide::Buy, "0.1"), (OrderSide::Sell, "0.2")] {
        let refused = service.preview(actor, order(side, size, "risk"), ts(300));
        assert!(
            matches!(refused, Err(OmsError::KillSwitch { .. })),
            "{side:?} {size}: {refused:?}"
        );
    }
    let close = service
        .preview(actor, order(OrderSide::Sell, "0.1", "out"), ts(400))
        .expect("a halt must not trap a position");
    service.confirm(actor, close.id, ts(400)).expect("confirm");
    service.pump(ts(500)).expect("fill");
    assert_eq!(position(&service, owned, BTC), Decimal::ZERO);
}

#[test]
fn flatten_also_closes_what_fills_after_it() {
    let desk = Desk::new("late-fill", roomy());
    let mut service = desk.open();
    go_long(&mut service, "0.1");
    // Confirmed 40 ms before the switch: the venue accepts it before the cancel
    // arrives, so it fills behind the close that was sized without it.
    place(
        &mut service,
        Actor::Operator,
        market(OrderSide::Buy, "0.2", "late"),
        ts(1_000),
    )
    .expect("order");
    service
        .set_kill_switch(Actor::Operator, Some(KillSwitchLevel::Flatten), ts(1_040))
        .expect("flatten");
    for offset in (1_250..12_000).step_by(250) {
        service.tick(ts(offset)).expect("tick");
    }
    assert_eq!(
        position(&service, BookId::Manual, BTC),
        Decimal::ZERO,
        "FLATTEN is in force and a position is open"
    );
}

#[test]
fn a_cancel_survives_a_restart() {
    let desk = Desk::new("cancel-restart", roomy());
    let mut service = desk.open();
    let order = place(
        &mut service,
        Actor::Operator,
        limit(OrderSide::Buy, "0.1", "59000", "rest"),
        ts(0),
    )
    .expect("order");
    service.pump(ts(100)).expect("accept");
    service
        .cancel(Actor::Operator, order, ts(200))
        .expect("cancel");
    drop(service);

    let mut service = desk.open();
    service.settle_skipped_orders(ts(300)).expect("settle");
    service.pump(ts(400)).expect("pump");
    trade(&mut service, "58000", "10", ts(500));
    assert_eq!(phase(&service, order), OrderPhase::Canceled);
    assert_eq!(position(&service, BookId::Manual, BTC), Decimal::ZERO);
}

// --- AP-017: a stop is risked where it fires ---------------------------------

#[test]
fn a_buy_stop_is_risked_at_its_trigger() {
    let desk = Desk::new(
        "stop-risk",
        RiskPolicy {
            max_order_notional_usd: dec("25000"),
            ..one_times()
        },
    );
    let mut service = desk.open();
    let stop = |size: &str, trigger: Option<&str>, trailing: Option<u32>| PreviewRequest {
        order_type: OrderType::StopLoss,
        stop_price: trigger.map(price),
        trailing: trailing.map(|distance_bps| TrailingStop { distance_bps }),
        ..market(
            OrderSide::Buy,
            size,
            &format!("{size}-{trigger:?}-{trailing:?}"),
        )
    };
    // 0.4 BTC is $24,000 now. It is $48,000 when a stop at 120,000 fires, and
    // $26,400 when a ten percent trail does.
    for (request, approved) in [
        (stop("0.4", Some("120000"), None), false),
        (stop("0.4", Some("61000"), None), true),
        (stop("0.4", None, Some(1_000)), false),
        (stop("0.4", None, Some(100)), true),
    ] {
        let label = request.client_order_id.clone();
        let intent = service
            .preview(Actor::Operator, request, ts(0))
            .expect("preview");
        assert_eq!(
            intent.risk_evaluation.approved, approved,
            "{label}: {:?}",
            intent.risk_evaluation.blocked_reasons
        );
    }
}

#[test]
fn a_buy_stop_counts_at_its_trigger_against_the_exposure_caps() {
    let desk = Desk::new("stop-exposure", one_times());
    let mut service = desk.open();
    let stop = |order_type, trigger: &str, limit: Option<&str>| PreviewRequest {
        order_type,
        stop_price: Some(price(trigger)),
        limit_price: limit.map(price),
        ..market(OrderSide::Buy, "1.6", &format!("{trigger}-{limit:?}"))
    };
    // 1.6 BTC is $96,000 at the quote, and $112,000 when it fires at 70,000.
    for request in [
        stop(OrderType::StopLoss, "70000", None),
        stop(OrderType::StopLimit, "70000", Some("70000")),
    ] {
        let intent = service
            .preview(Actor::Operator, request, ts(0))
            .expect("preview");
        assert!(
            !intent.risk_evaluation.approved,
            "{:?} passed a one times cap",
            intent.order_type
        );
    }
}

// --- AP-009: a restart does not rewrite the past -----------------------------

/// Asserts that no entry after `from` is stamped before the one it follows.
fn assert_time_moves_forward(service: &OmsService, from: usize) {
    let log = service.store().read_range(1, 10_000).expect("log");
    for pair in log[from.saturating_sub(1)..].windows(2) {
        assert!(
            pair[0].entry.at <= pair[1].entry.at,
            "seq {} at {} comes before seq {} at {}",
            pair[1].seq,
            pair[1].entry.at,
            pair[0].seq,
            pair[0].entry.at
        );
    }
}

#[test]
fn an_order_that_was_on_its_way_fills_after_the_restart_and_not_before() {
    const HOUR: i64 = 3_600_000;
    let mut desk = Desk::new("restart-market", roomy());
    let mut service = desk.open();
    let order = place(
        &mut service,
        Actor::Operator,
        market(OrderSide::Buy, "0.1", "on-its-way"),
        ts(0),
    )
    .expect("order");
    let written = usize::try_from(service.store().len().expect("len")).unwrap();
    drop(service);

    desk.market.set(BTC, "58000", ts(HOUR));
    desk.opens_at = Some(ts(HOUR));
    let mut service = desk.open();
    service.pump(ts(HOUR + 250)).expect("pump");
    assert_eq!(phase(&service, order), OrderPhase::Filled);
    let fill = service
        .store()
        .read_range(1, 10_000)
        .expect("log")
        .into_iter()
        .find(|stored| stored.entry.event.kind() == "ORDER_FILLED")
        .expect("fill");
    assert!(
        fill.entry.at >= ts(HOUR),
        "a price first seen at {} filled an order at {}",
        ts(HOUR),
        fill.entry.at
    );
    assert_time_moves_forward(&service, written);
}

#[test]
fn a_resting_order_rests_again_after_a_restart() {
    const HOUR: i64 = 3_600_000;
    let mut desk = Desk::new("restart-resting", roomy());
    let mut service = desk.open();
    let order = place(
        &mut service,
        Actor::Operator,
        limit(OrderSide::Buy, "0.1", "59000", "rests"),
        ts(0),
    )
    .expect("order");
    service.pump(ts(100)).expect("accept");
    let written = usize::try_from(service.store().len().expect("len")).unwrap();
    drop(service);

    // The market is through the limit when the next process starts. The order
    // was resting, so it trades as a maker, at its own price, on the next print;
    // it does not become a taker at a price it never asked for.
    desk.market.set(BTC, "58000", ts(HOUR));
    desk.opens_at = Some(ts(HOUR));
    let mut service = desk.open();
    service.pump(ts(HOUR + 250)).expect("pump");
    assert_eq!(phase(&service, order), OrderPhase::Accepted);
    trade(&mut service, "58000", "1", ts(HOUR + 500));
    assert_eq!(phase(&service, order), OrderPhase::Filled);
    let cost = service
        .projection()
        .account(&account())
        .unwrap()
        .ledger
        .books[&BookId::Manual]
        .positions[BTC]
        .cost_basis;
    assert_eq!(cost, dec("5900"));
    assert_time_moves_forward(&service, written);
}

// --- AP-031: flatten client order ids do not repeat ---------------------------

/// The `client_order_id` the submitted order with this id carries in the log.
fn client_order_id_of(service: &OmsService, order_id: OrderId) -> String {
    service
        .store()
        .read_range(1, 10_000)
        .expect("read log")
        .into_iter()
        .find_map(|stored| match stored.entry.event {
            LedgerEvent::OrderSubmitted { order, .. } if order.id == order_id => {
                Some(order.client_order_id)
            }
            _ => None,
        })
        .expect("order submitted event")
}

#[test]
fn a_flatten_after_a_restart_does_not_reuse_an_earlier_client_order_id() {
    // AP-031: ids consumed by failed previews are not written to the log, so
    // after a restart the shared counter can return to a value an old flatten
    // already used. Reusing that client order id makes preview return the old,
    // already-filled intent, and the flatten closes nothing.
    let desk = Desk::new("flatten-restart", roomy());
    let mut service = desk.open();
    go_long(&mut service, "0.1");

    // Failed previews consume the flatten's fresh id without writing events.
    desk.market.quotes.lock().unwrap().remove(BTC);
    for _ in 0..64 {
        let refused = service.flatten(Actor::Operator, BookId::Manual, ts(100));
        assert!(refused.is_err(), "a flatten without a quote must fail");
    }
    desk.market.set(BTC, "60000", ts(100));
    let first = service
        .flatten(Actor::Operator, BookId::Manual, ts(100))
        .expect("first flatten");
    assert_eq!(first.len(), 1, "one position, one close order");
    let first_order = first[0];
    let first_client_id = client_order_id_of(&service, first_order);
    assert!(
        first_client_id.starts_with("flatten-"),
        "{first_client_id:?}"
    );
    // The flatten generates its client order id, intent id and order id in that
    // order from the shared counter, so the order's random component is two
    // above the client order id's counter.
    let old_counter = first_order
        .random()
        .checked_sub(2)
        .expect("counter above two");
    service.pump(ts(200)).expect("close the first position");
    assert_eq!(position(&service, BookId::Manual, BTC), Decimal::ZERO);
    drop(service);

    // A restart restores the counter from the last event, behind old_counter.
    let mut service = desk.open();
    desk.market.set(BTC, "60000", ts(1_000));
    let intent = service
        .preview(
            Actor::Operator,
            market(OrderSide::Buy, "0.1", "re-entry"),
            ts(1_000),
        )
        .expect("second entry preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    let order = match service
        .confirm(Actor::Operator, intent.id, ts(1_000))
        .expect("confirm")
    {
        ConfirmOutcome::Order(order) => order,
        other => panic!("expected an order, got {other:?}"),
    };
    service.pump(ts(1_100)).expect("second entry fill");

    // Where the shared counter stands now, read from the ids the second entry
    // just spent.
    let mut highest = intent.id.random().max(order.random());
    {
        let account = service.projection().account(&account()).expect("account");
        for (fill_id, fill) in &account.ledger.fills {
            if fill.order_id == order {
                highest = highest.max(fill_id.random());
            }
        }
    }
    let failed_previews = old_counter
        .checked_sub(highest + 1)
        .expect("failed previews must have pushed the old id ahead");

    // Walk the counter back to old_counter with failed previews, which write
    // nothing, then flatten the same position as the first flatten did.
    desk.market.quotes.lock().unwrap().remove(BTC);
    let head = service.store().head().expect("head").seq;
    for _ in 0..failed_previews {
        let refused = service.flatten(Actor::Operator, BookId::Manual, ts(1_200));
        assert!(refused.is_err(), "a flatten without a quote must fail");
    }
    assert_eq!(
        service.store().head().expect("head").seq,
        head,
        "refused previews must write no events"
    );
    desk.market.set(BTC, "60000", ts(1_200));
    let second = service
        .flatten(Actor::Operator, BookId::Manual, ts(1_200))
        .expect("second flatten");
    assert_eq!(second.len(), 1, "one position, one close order");
    let second_order = second[0];
    let second_client_id = client_order_id_of(&service, second_order);
    assert_ne!(
        second_client_id, first_client_id,
        "a flatten after a restart must not reuse an earlier client order id"
    );
    assert_ne!(
        second_order, first_order,
        "the flatten must submit a new close, not return the old one"
    );
    service.pump(ts(1_300)).expect("close the second position");
    assert_eq!(
        position(&service, BookId::Manual, BTC),
        Decimal::ZERO,
        "the second flatten must close the new position"
    );
}

// --- F03: the news blackout when its calendar is missing ----------------------

/// How old its file may be before [`Planner`] no longer trusts it.
const PLANNER_KEEPS: SignedDuration = SignedDuration::from_hours(24);

/// A local calendar that a test can lose, let grow old and bring back.
#[derive(Debug)]
struct Planner {
    events: Vec<EconomicEvent>,
    /// When its file was written, or `None` when there is no file.
    written: Mutex<Option<Timestamp>>,
}

impl Planner {
    fn new(written: Option<Timestamp>, events: Vec<EconomicEvent>) -> Arc<Self> {
        Arc::new(Self {
            events,
            written: Mutex::new(written),
        })
    }

    fn set(&self, written: Option<Timestamp>) {
        *self.written.lock().unwrap() = written;
    }
}

impl BlackoutSource for Planner {
    fn events(&self, now: Timestamp) -> Result<Vec<EconomicEvent>, BlackoutError> {
        let unavailable = |reason: String| BlackoutError::Unavailable { reason };
        let written = *self.written.lock().unwrap();
        let written = written.ok_or_else(|| unavailable("the file is gone".to_owned()))?;
        if now.duration_since(written) > PLANNER_KEEPS {
            return Err(unavailable(format!("the file is from {written}")));
        }
        Ok(self.events.clone())
    }
}

/// A day and an hour before the first instant of these cases: too old to trust.
fn too_old() -> Timestamp {
    ts(-25 * 3_600_000)
}

/// A high-impact release at a local time such as `2026-03-06T08:30[America/New_York]`.
fn release(local: &str) -> EconomicEvent {
    EconomicEvent {
        id: "US-NFP".to_owned(),
        title: "Employment Situation".to_owned(),
        country: EconomicCountry::Us,
        institution: "a synthetic calendar".to_owned(),
        impact: EventImpact::High,
        scheduled_at: local.parse::<Zoned>().expect("local time").timestamp(),
        affected_assets: Vec::new(),
        source_url: "https://example.invalid".to_owned(),
    }
}

fn with_blackout(policy: RiskPolicy) -> RiskPolicy {
    RiskPolicy {
        blackout_window_enabled: true,
        ..policy
    }
}

fn head(service: &OmsService) -> u64 {
    service.store().head().expect("head").seq
}

/// Why `request` was refused, whether it was recorded as rejected or not at all.
fn refusal(service: &mut OmsService, request: PreviewRequest, at: Timestamp) -> String {
    match service.preview(Actor::Operator, request, at) {
        Err(error @ OmsError::Blackout { .. }) => error.to_string(),
        Ok(intent) if !intent.risk_evaluation.approved => {
            intent.risk_evaluation.blocked_reasons.join("; ")
        }
        other => panic!("the order was not refused: {other:?}"),
    }
}

#[test]
fn the_blackout_window_is_not_switched_on_without_a_usable_calendar() {
    let desk = Desk::new("blackout-on", roomy());
    let mut service = desk.open();
    let kept = service.effective_policy().expect("policy");
    let written = head(&service);
    // One change with two limits in it: neither may be applied without the other.
    let wanted = RiskPolicy {
        max_open_positions: 3,
        ..with_blackout(roomy())
    };
    let planner = Planner::new(None, Vec::new());
    for (calendar, why) in [
        (None, "no economic calendar is configured"),
        (Some(None), "the file is gone"),
        (
            Some(Some(too_old())),
            "the file is from 2025-12-30T23:00:00Z",
        ),
    ] {
        if let Some(file) = calendar {
            planner.set(file);
            service.set_blackout_source(planner.clone());
        }
        let refused = service.set_risk_policy(Actor::Operator, wanted.clone(), ts(0));
        assert!(
            matches!(&refused, Err(error @ OmsError::BlackoutNotEnabled { .. })
                if error.to_string().contains(why)),
            "{why}: {refused:?}"
        );
        assert_eq!(service.effective_policy().expect("policy"), kept, "{why}");
        assert_eq!(head(&service), written, "{why}: something was recorded");
    }
    let order = market(OrderSide::Buy, "0.01", "still-taken");
    assert!(place(&mut service, Actor::Operator, order, ts(0)).is_some());

    planner.set(Some(ts(0)));
    service
        .set_risk_policy(Actor::Operator, wanted.clone(), ts(0))
        .expect("the calendar is there");
    assert_eq!(service.effective_policy().expect("policy"), wanted);
}

#[test]
fn the_window_can_be_tightened_and_switched_off_without_a_calendar() {
    // How a ledger from before F03 can look: the window is on, nothing feeds it.
    let desk = Desk::new("blackout-off", with_blackout(roomy()));
    let mut service = desk.open();
    let tighter = RiskPolicy {
        max_open_positions: 2,
        ..with_blackout(roomy())
    };
    service
        .set_risk_policy(Actor::Operator, tighter.clone(), ts(0))
        .expect("the window was on before, so this switches nothing on");
    let why = refusal(&mut service, market(OrderSide::Buy, "0.01", "on"), ts(0));
    assert!(why.contains("no economic calendar is configured"), "{why}");

    let off = RiskPolicy {
        blackout_window_enabled: false,
        ..tighter.clone()
    };
    service
        .set_risk_policy(Actor::Operator, off, ts(0))
        .expect("off needs no calendar");
    let order = market(OrderSide::Buy, "0.01", "off");
    assert!(place(&mut service, Actor::Operator, order, ts(0)).is_some());
    let again = service.set_risk_policy(Actor::Operator, tighter, ts(0));
    assert!(
        matches!(again, Err(OmsError::BlackoutNotEnabled { .. })),
        "{again:?}"
    );
}

#[test]
fn the_window_follows_the_clock_of_the_place_that_publishes() {
    // 08:30 in New York is 13:30 UTC, and 12:30 UTC once its clocks went forward
    // on 2026-03-08.
    for (day, utc) in [("2026-03-06", "13:30"), ("2026-03-09", "12:30")] {
        let released: Timestamp = format!("{day}T{utc}:00Z").parse().expect("instant");
        let desk = Desk::new("blackout-zone", with_blackout(roomy()));
        let mut service = desk.open();
        service.set_blackout_source(Planner::new(
            Some(released),
            vec![release(&format!("{day}T08:30[America/New_York]"))],
        ));
        for (minutes, taken) in [
            (-31, true),
            (-30, false),
            (0, false),
            (30, false),
            (31, true),
        ] {
            let at = released + SignedDuration::from_mins(minutes);
            desk.market.set(BTC, "60000", at);
            let order = market(OrderSide::Buy, "0.01", &format!("at {minutes}"));
            if taken {
                let order = place(&mut service, Actor::Operator, order, at);
                assert!(order.is_some(), "{day} {minutes:+} min: refused");
            } else {
                let why = refusal(&mut service, order, at);
                assert!(
                    why.starts_with("ECONOMIC_BLACKOUT_WINDOW:")
                        && why.contains("Employment Situation"),
                    "{day} {minutes:+} min: {why}"
                );
            }
        }
    }
}

#[test]
fn whatever_the_calendar_does_a_position_can_be_closed_and_not_added_to() {
    for (case, file) in [
        ("an event right now", Some(ts(0))),
        ("the file is gone", None),
        ("the file is too old", Some(too_old())),
    ] {
        let desk = Desk::new("blackout-exit", roomy());
        let mut service = desk.open();
        go_long(&mut service, "0.1");
        let planner = Planner::new(
            Some(ts(0)),
            vec![release("2025-12-31T19:00[America/New_York]")],
        );
        service.set_blackout_source(planner.clone());
        service
            .set_risk_policy(Actor::Operator, with_blackout(roomy()), ts(100))
            .expect("the calendar is there");
        planner.set(file);

        for request in [
            market(OrderSide::Buy, "0.01", "adds"),
            market(OrderSide::Sell, "0.2", "closes and opens a short"),
            // The flag alone proves nothing: this one would add to the long.
            closing(market(OrderSide::Buy, "0.01", "only says that it closes")),
        ] {
            let name = request.client_order_id.clone();
            let why = refusal(&mut service, request, ts(200));
            assert!(
                why.contains("ECONOMIC_BLACKOUT_WINDOW") || why.contains("blackout calendar"),
                "{case}, {name}: {why}"
            );
        }

        let exit = service
            .preview(
                Actor::Operator,
                market(OrderSide::Sell, "0.1", "explained"),
                ts(250),
            )
            .unwrap_or_else(|error| panic!("{case}: the position is trapped: {error}"));
        let checks = &exit.risk_evaluation.checks;
        let row = checks
            .iter()
            .find(|row| row.rule == "ECONOMIC_BLACKOUT_WINDOW")
            .expect("the rule is on");
        assert!(row.passed, "{case}: {row:?}");
        if file != Some(ts(0)) {
            // The record must not claim to know that nothing is near.
            assert!(row.detail.contains("the file is"), "{case}: {row:?}");
            assert!(!row.detail.contains("no active"), "{case}: {row:?}");
        }

        for (request, at) in [
            (market(OrderSide::Sell, "0.05", "plain exit"), 300),
            (
                closing(market(OrderSide::Sell, "0.05", "flagged exit")),
                500,
            ),
        ] {
            place(&mut service, Actor::Operator, request, ts(at)).expect("exit");
            service.pump(ts(at + 100)).expect("fill");
        }
        let left = position(&service, BookId::Manual, BTC);
        assert_eq!(left, Decimal::ZERO, "{case}");
    }
}

#[test]
fn a_buy_is_not_confirmed_once_the_calendar_is_gone() {
    let desk = Desk::new("blackout-confirm", with_blackout(roomy()));
    let mut service = desk.open();
    let planner = Planner::new(Some(ts(0)), Vec::new());
    service.set_blackout_source(planner.clone());
    let order = market(OrderSide::Buy, "0.01", "late");
    let intent = service
        .preview(Actor::Operator, order, ts(0))
        .expect("preview");
    assert!(intent.risk_evaluation.approved);

    planner.set(None);
    let refused = service.confirm(Actor::Operator, intent.id, ts(100));
    assert!(
        matches!(&refused, Err(error @ OmsError::Blackout { .. })
            if error.to_string().contains("the file is gone")),
        "{refused:?}"
    );
    assert_eq!(count(&service, "ORDER_SUBMITTED"), 0);

    planner.set(Some(ts(0)));
    let confirmed = service.confirm(Actor::Operator, intent.id, ts(200));
    assert!(
        matches!(confirmed, Ok(ConfirmOutcome::Order(_))),
        "{confirmed:?}"
    );
}

#[test]
fn halt_cancel_and_flatten_work_after_a_restart_without_the_calendar() {
    let desk = Desk::new("blackout-emergency", roomy());
    let mut service = desk.open();
    go_long(&mut service, "0.1");
    let resting = |price: &str| limit(OrderSide::Buy, "0.1", price, price);
    let by_hand = place(&mut service, Actor::Operator, resting("58000"), ts(100));
    let adds = place(&mut service, Actor::Operator, resting("59000"), ts(100));
    let (by_hand, adds) = (by_hand.expect("order"), adds.expect("order"));
    service.pump(ts(200)).expect("accept");
    service.set_blackout_source(Planner::new(Some(ts(0)), Vec::new()));
    service
        .set_risk_policy(Actor::Operator, with_blackout(roomy()), ts(200))
        .expect("the calendar is there");
    drop(service);

    // The ledger remembers that the window is on. This process has no calendar.
    let mut service = desk.open();
    let policy = service.effective_policy().expect("policy");
    assert!(
        policy.blackout_window_enabled,
        "a restart changed the policy"
    );
    let why = refusal(&mut service, market(OrderSide::Buy, "0.01", "new"), ts(300));
    assert!(why.contains("no economic calendar is configured"), "{why}");

    // The stop that protects the position is a closing order as well.
    let stop = PreviewRequest {
        order_type: OrderType::StopLoss,
        stop_price: Some(price("55000")),
        ..closing(market(OrderSide::Sell, "0.1", "stop"))
    };
    let stop = place(&mut service, Actor::Operator, stop, ts(400)).expect("stop");
    service.pump(ts(500)).expect("accept");

    service
        .cancel(Actor::Operator, by_hand, ts(600))
        .expect("cancel");
    service
        .set_kill_switch(Actor::Operator, Some(KillSwitchLevel::HaltNew), ts(700))
        .expect("halt");
    service.pump(ts(800)).expect("cancels");
    assert_eq!(phase(&service, by_hand), OrderPhase::Canceled);
    assert_eq!(phase(&service, adds), OrderPhase::Canceled);
    assert_eq!(phase(&service, stop), OrderPhase::Accepted);

    let closes = service
        .set_kill_switch(Actor::Operator, Some(KillSwitchLevel::Flatten), ts(900))
        .expect("a missing calendar must not keep a position open");
    assert_eq!(closes.len(), 1);
    service.pump(ts(1_000)).expect("fill");
    assert_eq!(position(&service, BookId::Manual, BTC), Decimal::ZERO);

    // DISCONNECT still refuses everything: nothing here goes around the levels.
    service
        .set_kill_switch(
            Actor::Operator,
            Some(KillSwitchLevel::Disconnect),
            ts(1_100),
        )
        .expect("disconnect");
    let refused = service.preview(
        Actor::Operator,
        closing(market(OrderSide::Sell, "0.1", "after")),
        ts(1_200),
    );
    assert!(
        matches!(refused, Err(OmsError::KillSwitch { .. })),
        "{refused:?}"
    );
}

// --- The harness itself -------------------------------------------------------

#[test]
fn the_harness_fills_and_reads_back_a_position() {
    let desk = Desk::new("harness", roomy());
    let mut service = desk.open();
    go_long(&mut service, "0.1");
    let order = place(
        &mut service,
        Actor::Operator,
        limit(OrderSide::Buy, "0.1", "59000", "rest"),
        ts(100),
    )
    .unwrap();
    service.pump(ts(200)).unwrap();
    assert_eq!(phase(&service, order), OrderPhase::Accepted);
    trade(&mut service, "58900", "1", ts(300));
    assert_eq!(position(&service, BookId::Manual, BTC), dec("0.2"));
    assert_eq!(position(&service, BookId::Bot(bot(1)), BTC), Decimal::ZERO);
}
