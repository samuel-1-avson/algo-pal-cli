//! Rehydration of still-live orders at reopen (REM-T04a).
//!
//! The paper venue is in memory, so a restarted service restores the
//! projection from the log but the venue holds none of the orders the log
//! calls live. These cases drive the real [`OmsService`] and a real SQLite
//! event store to prove that opening registers those orders again, without
//! writing a ledger event, and that the re-registered order can fill.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::float_cmp,
    clippy::similar_names,
    clippy::items_after_statements
)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use ap_core::enums::{Actor, OrderSide, OrderType, TimeInForce};
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{BookId, OrderProgress};
use ap_core::money::{Price, Qty};
use ap_core::types::{MarketQuote, RiskPolicy};
use ap_core::{AccountId, IntentId, OrderId};
use ap_oms::{
    ConfirmOutcome, L2Book, Level, OmsConfig, OmsError, OmsService, PaperVenue, PreviewRequest,
    QuoteError, QuoteSource, SubmitRequest, TradePrint, TrailingStop,
};
use ap_store::EventStore;
use ap_store::projection::{InstrumentSpec, OrderPhase};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::json;

/// `2026-01-01T00:00:00Z`.
const BASE_MS: i64 = 1_767_225_600_000;
const BTC: &str = "BTC/USD";

/// An instant `offset_ms` after the base.
fn ts(offset_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(BASE_MS + offset_ms).expect("test instant")
}

fn price(text: &str) -> Price {
    text.parse().expect("test price")
}

fn qty(text: &str) -> Qty {
    text.parse().expect("test quantity")
}

fn dec(text: &str) -> Decimal {
    text.parse().expect("test decimal")
}

fn account() -> AccountId {
    AccountId::from_parts(1, 1).expect("account id")
}

fn level(price_text: &str, qty_text: &str) -> Level {
    Level {
        price: price(price_text),
        qty: qty(qty_text),
    }
}

fn book(symbol: &str, bid: i64, ask: i64, at: Timestamp) -> L2Book {
    L2Book {
        symbol: symbol.to_owned(),
        bids: vec![level(&bid.to_string(), "1000000")],
        asks: vec![level(&ask.to_string(), "1000000")],
        at,
    }
}

/// A healthy quote for `symbol` at `price`, stamped at `at`.
fn quote(symbol: &str, kind: &str, price: i64, at: Timestamp) -> MarketQuote {
    serde_json::from_value(json!({
        "ask": price + 1,
        "assetClass": "CRYPTO",
        "bid": price - 1,
        "change24h": 0,
        "changePct24h": 0.0,
        "dataQualityScore": 99,
        "exchange": "Hyperliquid",
        "instrumentType": kind,
        "latencyMs": 1,
        "name": symbol,
        "prevClose": price,
        "price": price,
        "provider": "HYPERLIQUID",
        "receivedAt": at.as_millisecond(),
        "sessionState": "OPEN_24_7",
        "status": "LIVE",
        "symbol": symbol,
        "timestamp": at.as_millisecond(),
        "tradableInPaper": true
    }))
    .expect("quote")
}

/// A scripted market: one quote and one book per symbol.
#[derive(Debug)]
struct Scripted {
    quotes: Mutex<BTreeMap<String, MarketQuote>>,
    books: Mutex<BTreeMap<String, L2Book>>,
}

impl Scripted {
    fn new(quotes: Vec<MarketQuote>, books: Vec<L2Book>) -> Self {
        Self {
            quotes: Mutex::new(
                quotes
                    .into_iter()
                    .map(|quote| (quote.symbol.clone(), quote))
                    .collect(),
            ),
            books: Mutex::new(
                books
                    .into_iter()
                    .map(|book| (book.symbol.clone(), book))
                    .collect(),
            ),
        }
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

/// A temporary event-store file that removes itself and its WAL siblings.
struct TempDb {
    path: PathBuf,
}

impl TempDb {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "algopal-rem-t04a-{tag}-{}-{}.sqlite",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        Self { path }
    }

    fn open(&self) -> EventStore {
        EventStore::open(&self.path).expect("open store")
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let mut path = self.path.clone().into_os_string();
            path.push(suffix);
            let _ = std::fs::remove_file(path);
        }
    }
}

/// One account, one registry, one scripted market and one policy.
struct Setup {
    db: TempDb,
    account: AccountId,
    registry: InstrumentRegistry,
    specs: Vec<InstrumentSpec>,
    policy: RiskPolicy,
    quotes: std::sync::Arc<Scripted>,
}

impl Setup {
    /// A setup with a spec and one quote/book at 60,000 for `BTC`.
    fn new(tag: &str) -> Self {
        let registry = InstrumentRegistry::load().expect("registry");
        let instrument = registry.get(BTC).expect("instrument");
        let specs = vec![InstrumentSpec::from_instrument(instrument).expect("spec")];
        let kind = if instrument.instrument_type == ap_core::enums::InstrumentType::Spot {
            "SPOT"
        } else {
            "PERPETUAL"
        };
        let quotes = vec![quote(BTC, kind, 60_000, ts(0))];
        let books = vec![book(BTC, 59_999, 60_000, ts(0))];
        Self {
            db: TempDb::new(tag),
            account: account(),
            registry,
            specs,
            policy: permissive(),
            quotes: std::sync::Arc::new(Scripted::new(quotes, books)),
        }
    }

    /// Opens a service on the same store with a fresh in-memory venue, exactly
    /// as a restarted daemon does.
    fn open(&self) -> OmsService {
        self.open_with_venue(PaperVenue::default())
            .expect("open service")
    }

    /// Opens a service with a caller-built venue, for drift tests.
    fn open_with_venue(&self, venue: PaperVenue) -> Result<OmsService, OmsError> {
        OmsService::open(
            self.db.open(),
            self.specs.clone(),
            self.registry.clone(),
            self.policy.clone(),
            venue,
            self.quotes.clone(),
            OmsConfig::new(self.account, "UTC", None),
        )
    }
}

/// A permissive paper policy: enough room for the resting and market orders.
fn permissive() -> RiskPolicy {
    RiskPolicy {
        max_order_notional_usd: dec("1000000"),
        max_position_concentration_pct: 1000.0,
        max_daily_loss_pct: 100.0,
        max_account_drawdown_pct: 100.0,
        max_spread_bps: 1000.0,
        max_data_age_seconds: 3600,
        max_open_positions: 20,
        allow_shorting: true,
        max_gross_leverage: 20.0,
        max_net_leverage: 20.0,
        ..RiskPolicy::default()
    }
}

fn market_request(
    book_id: BookId,
    symbol: &str,
    side: OrderSide,
    qty_text: &str,
    client: &str,
) -> PreviewRequest {
    PreviewRequest {
        book: book_id,
        symbol: symbol.to_owned(),
        side,
        order_type: OrderType::Market,
        qty: qty(qty_text),
        limit_price: None,
        stop_price: None,
        trailing: None,
        time_force: Some(TimeInForce::Gtc),
        expires_at: None,
        reduce_only: false,
        client_order_id: client.to_owned(),
    }
}

fn limit_request(
    book_id: BookId,
    symbol: &str,
    side: OrderSide,
    qty_text: &str,
    limit: &str,
    client: &str,
) -> PreviewRequest {
    PreviewRequest {
        order_type: OrderType::Limit,
        limit_price: Some(price(limit)),
        ..market_request(book_id, symbol, side, qty_text, client)
    }
}

fn gtd_request(
    book_id: BookId,
    symbol: &str,
    side: OrderSide,
    qty_text: &str,
    limit: &str,
    client: &str,
) -> PreviewRequest {
    PreviewRequest {
        time_force: Some(TimeInForce::Gtd),
        expires_at: Some(ts(3_600_000)),
        ..limit_request(book_id, symbol, side, qty_text, limit, client)
    }
}

fn manual() -> BookId {
    BookId::Manual
}

fn trailing_request(
    book_id: BookId,
    symbol: &str,
    side: OrderSide,
    qty_text: &str,
    distance_bps: u32,
    client: &str,
) -> PreviewRequest {
    PreviewRequest {
        order_type: OrderType::StopLoss,
        stop_price: None,
        trailing: Some(TrailingStop { distance_bps }),
        ..market_request(book_id, symbol, side, qty_text, client)
    }
}

/// Confirms `intent` and returns the order id.
fn confirmed_order(
    service: &mut OmsService,
    actor: Actor,
    intent: IntentId,
    now: Timestamp,
) -> OrderId {
    match service.confirm(actor, intent, now).expect("confirm") {
        ConfirmOutcome::Order(order_id) | ConfirmOutcome::AlreadyConfirmed(order_id) => order_id,
        other => panic!("expected an order, got {other:?}"),
    }
}

/// The projection's phase for `order`.
fn order_phase(service: &OmsService, order: OrderId) -> OrderPhase {
    service
        .projection()
        .account(&account())
        .expect("account")
        .ledger
        .orders
        .get(&order)
        .expect("order")
        .phase
}

/// The projection's cumulative filled quantity for `order`.
fn filled_qty(service: &OmsService, order: OrderId) -> Qty {
    service
        .projection()
        .account(&account())
        .expect("account")
        .ledger
        .orders
        .get(&order)
        .expect("order")
        .filled_qty
}

/// Submits and confirms one resting limit buy at 59,000 and pumps it to
/// `Accepted`.
fn resting_limit(service: &mut OmsService, client: &str) -> OrderId {
    let intent = service
        .preview(
            Actor::Operator,
            limit_request(manual(), BTC, OrderSide::Buy, "0.1", "59000", client),
            ts(0),
        )
        .expect("preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    let order_id = confirmed_order(service, Actor::Operator, intent.id, ts(0));
    service.pump(ts(100)).expect("pump the first process");
    assert_eq!(order_phase(service, order_id), OrderPhase::Accepted);
    order_id
}

#[test]
fn a_a_resting_limit_order_is_re_registered_and_fills_after_a_restart() {
    let setup = Setup::new("resting");
    let mut service = setup.open();
    let order_id = resting_limit(&mut service, "rehydrate-resting");
    drop(service);

    // The second process has the same log but a brand-new in-memory venue.
    let mut reopened = setup.open();
    let summary = reopened.rehydrated().clone();
    assert!(
        summary.restored.contains(&order_id),
        "the resting order was not re-registered: {summary:?}"
    );
    assert!(summary.skipped.is_empty(), "{summary:?}");
    assert_eq!(order_phase(&reopened, order_id), OrderPhase::Accepted);

    // The first pump absorbs the re-registration's accept acknowledgement.
    reopened.pump(ts(150)).expect("accept after the restart");
    assert_eq!(order_phase(&reopened, order_id), OrderPhase::Accepted);

    // A print through the limit fills the order only rehydration kept alive.
    reopened
        .on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price("58000"),
            qty: qty("1"),
            at: ts(200),
        })
        .expect("print");
    reopened.pump(ts(250)).expect("fill after the restart");
    assert_eq!(order_phase(&reopened, order_id), OrderPhase::Filled);
}

#[test]
fn b_a_terminal_order_is_not_re_registered() {
    let setup = Setup::new("terminal");
    let mut service = setup.open();
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "rehydrate-terminal"),
            ts(0),
        )
        .expect("preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    let order_id = confirmed_order(&mut service, Actor::Operator, intent.id, ts(0));
    service.pump(ts(50)).expect("pump the first process");
    assert_eq!(order_phase(&service, order_id), OrderPhase::Filled);
    drop(service);

    let reopened = setup.open();
    let summary = reopened.rehydrated();
    assert!(
        !summary.restored.contains(&order_id),
        "a filled order was re-registered: {summary:?}"
    );
    assert!(summary.skipped.is_empty(), "{summary:?}");
}

#[test]
fn c_reopening_writes_no_ledger_events() {
    let setup = Setup::new("count");
    let mut service = setup.open();
    let _order_id = resting_limit(&mut service, "rehydrate-count");
    let before = service.store().len().expect("event count");
    let last_seq = service.projection().last_seq();
    drop(service);

    let reopened = setup.open();
    let after = reopened
        .store()
        .len()
        .expect("event count after the reopen");
    assert_eq!(after, before, "rehydration wrote a ledger event");
    assert_eq!(reopened.projection().last_seq(), last_seq);
    assert!(!reopened.rehydrated().restored.is_empty());
}

#[test]
fn d_a_live_gtd_order_restores_with_its_original_expiry() {
    let setup = Setup::new("gtd");
    let mut service = setup.open();
    let intent = service
        .preview(
            Actor::Operator,
            gtd_request(
                manual(),
                BTC,
                OrderSide::Buy,
                "0.1",
                "59000",
                "rehydrate-gtd",
            ),
            ts(0),
        )
        .expect("preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    let order_id = confirmed_order(&mut service, Actor::Operator, intent.id, ts(0));
    assert_eq!(order_phase(&service, order_id), OrderPhase::Submitted);
    drop(service);

    // The expiry was persisted on ORDER_SUBMITTED, so the order comes back
    // with the operator's real expiry rather than being skipped or made GTC.
    let mut reopened = setup.open();
    let summary = reopened.rehydrated();
    assert!(
        summary.restored.contains(&order_id),
        "a GTD order was not re-registered: {summary:?}"
    );
    assert!(summary.skipped.is_empty(), "{summary:?}");
    reopened.pump(ts(150)).expect("accept after restart");
    assert_eq!(order_phase(&reopened, order_id), OrderPhase::Accepted);

    // It stays live before its expiry and expires after it.
    reopened.pump(ts(1_000)).expect("pump before expiry");
    assert_eq!(order_phase(&reopened, order_id), OrderPhase::Accepted);
    reopened.pump(ts(3_600_100)).expect("pump past expiry");
    assert_eq!(order_phase(&reopened, order_id), OrderPhase::Expired);
}

#[test]
fn f_a_live_trailing_stop_restores_its_distance_and_keeps_trailing() {
    let setup = Setup::new("trailing");
    let mut service = setup.open();
    let intent = service
        .preview(
            Actor::Operator,
            trailing_request(
                manual(),
                BTC,
                OrderSide::Sell,
                "0.1",
                500,
                "rehydrate-trailing",
            ),
            ts(0),
        )
        .expect("preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    let order_id = confirmed_order(&mut service, Actor::Operator, intent.id, ts(0));
    assert_eq!(order_phase(&service, order_id), OrderPhase::Submitted);
    drop(service);

    let mut reopened = setup.open();
    let summary = reopened.rehydrated();
    assert!(
        summary.restored.contains(&order_id),
        "a trailing stop was not re-registered: {summary:?}"
    );
    assert!(summary.skipped.is_empty(), "{summary:?}");
    reopened.pump(ts(150)).expect("accept after restart");
    assert_eq!(order_phase(&reopened, order_id), OrderPhase::Accepted);

    // The first print sets the 60,000 extreme (trigger 57,000); a fall to
    // 56,000 triggers the restored trailing stop.
    reopened
        .on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price("60000"),
            qty: qty("1"),
            at: ts(200),
        })
        .expect("first print");
    reopened.pump(ts(250)).expect("pump first print");
    assert_eq!(order_phase(&reopened, order_id), OrderPhase::Accepted);
    reopened
        .on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price("56000"),
            qty: qty("1"),
            at: ts(300),
        })
        .expect("trigger print");
    reopened.pump(ts(350)).expect("fill after trigger");
    assert_eq!(order_phase(&reopened, order_id), OrderPhase::Filled);
}

#[test]
fn g_an_open_venue_order_missing_from_the_ledger_refuses_to_open() {
    let setup = Setup::new("ghost");
    let mut venue = PaperVenue::default();
    venue
        .on_book(book(BTC, 59_999, 60_000, ts(0)))
        .expect("book");
    let ghost = OrderId::from_parts(9_999, 7).expect("order id");
    venue
        .restore(
            SubmitRequest {
                client_order_id: "ghost".to_owned(),
                book: manual(),
                symbol: BTC.to_owned(),
                side: OrderSide::Buy,
                order_type: OrderType::Limit,
                qty: qty("0.1"),
                limit_price: Some(price("59000")),
                stop_price: None,
                trailing: None,
                time_in_force: TimeInForce::Gtc,
                expires_at: None,
                reduce_only: false,
            },
            ghost,
            OrderProgress::default(),
            ts(50),
        )
        .expect("restore ghost");

    let error = setup
        .open_with_venue(venue)
        .expect_err("drift must refuse the open");
    match error {
        OmsError::Unreconciled { drift } => {
            assert_eq!(drift.len(), 1, "{drift:?}");
            assert_eq!(drift[0].order_id, ghost);
            assert!(drift[0].detail.contains("no submission"), "{drift:?}");
        }
        other => panic!("expected Unreconciled, got {other:?}"),
    }
}

#[test]
fn h_a_venue_order_that_disagrees_with_the_ledger_refuses_to_open() {
    let setup = Setup::new("mismatch");
    let mut service = setup.open();
    let order_id = resting_limit(&mut service, "rehydrate-mismatch");
    drop(service);

    let mut venue = PaperVenue::default();
    venue
        .on_book(book(BTC, 59_999, 60_000, ts(50)))
        .expect("book");
    venue
        .restore(
            SubmitRequest {
                client_order_id: "rehydrate-mismatch".to_owned(),
                book: manual(),
                symbol: BTC.to_owned(),
                side: OrderSide::Buy,
                order_type: OrderType::Limit,
                qty: qty("0.2"),
                limit_price: Some(price("59000")),
                stop_price: None,
                trailing: None,
                time_in_force: TimeInForce::Gtc,
                expires_at: None,
                reduce_only: false,
            },
            order_id,
            OrderProgress::default(),
            ts(60),
        )
        .expect("restore mismatched order");

    let error = setup
        .open_with_venue(venue)
        .expect_err("a quantity mismatch must refuse the open");
    match error {
        OmsError::Unreconciled { drift } => {
            let entry = drift
                .iter()
                .find(|entry| entry.order_id == order_id)
                .expect("drift for the mismatched order");
            assert!(entry.detail.contains("remaining quantity"), "{drift:?}");
        }
        other => panic!("expected Unreconciled, got {other:?}"),
    }
}

#[test]
fn e_a_partially_filled_order_re_registers_only_its_remainder() {
    let setup = Setup::new("partial");
    let mut service = setup.open();
    let order_id = resting_limit(&mut service, "rehydrate-partial");

    // A print smaller than the order fills part of it.
    service
        .on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price("58000"),
            qty: qty("0.04"),
            at: ts(200),
        })
        .expect("partial print");
    service.pump(ts(250)).expect("partial fill");
    assert_eq!(order_phase(&service, order_id), OrderPhase::PartiallyFilled);
    let filled = filled_qty(&service, order_id);
    assert_eq!(filled, qty("0.04"));
    drop(service);

    // The venue starts empty, so it must be told about the remainder only. If
    // it were given the order's total, the next fill would push the ledger
    // past the order's quantity.
    let mut reopened = setup.open();
    let summary = reopened.rehydrated().clone();
    assert!(
        summary.restored.contains(&order_id),
        "the partially filled order was not re-registered: {summary:?}"
    );
    reopened.pump(ts(300)).expect("accept after the restart");

    reopened
        .on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price("58000"),
            qty: qty("1"),
            at: ts(350),
        })
        .expect("print after the restart");
    reopened.pump(ts(400)).expect("fill after the restart");

    assert_eq!(order_phase(&reopened, order_id), OrderPhase::Filled);
    assert_eq!(
        filled_qty(&reopened, order_id),
        qty("0.1"),
        "the re-registered order filled more than its quantity"
    );
}
