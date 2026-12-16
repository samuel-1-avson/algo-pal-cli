//! The OMS service contract, cases A-M of the P5-T13 brief.
//!
//! Every case drives the real [`OmsService`] against a real SQLite event store
//! and a scripted [`QuoteSource`]; there are no mocks of the ledger or the
//! venue. Numbers are exact decimal strings, and the event sequences are
//! asserted literally, including the lazy `DAY_ROLLED` that the brief's case A
//! list omits but D-049 (3) requires before any risk read.
//!
//! - A: end to end, with the exact `seq` order and the projection's position
//!   and cash;
//! - B: the intent TTL is exclusive at `expires_at`;
//! - C: a repeat confirm is idempotent;
//! - D: a preview the policy blocks records `INTENT_REJECTED` and no order;
//! - E: the confirm re-check uses a fresh quote;
//! - F: two UTC days roll the day before the second preview;
//! - G: a reduce-only flatten survives a negative equity and new exposure does
//!   not;
//! - H: `HALT_NEW`, `FLATTEN` and `DISCONNECT`;
//! - I: actors and per-bot books;
//! - J: a sub-millisecond instant is stored truncated;
//! - K: a projection rejection leaves the store's head unchanged;
//! - L: a restart restores byte-equal state, through a snapshot when due;
//! - M: funding and borrow accrue exactly on the interval boundary;
//! - N: REM-T08a: reduce-only is book-scoped, a limit order is risked at its
//!   worst case at preview and at confirm, and a refused preview batch writes
//!   nothing and burns no client order id.
//! - O-R (REM-T08b): funding is anchored to interval boundaries, so fills can
//!   neither evade nor duplicate a boundary charge, a position closed inside an
//!   interval pays nothing, and a reopen does not recharge a settled boundary;
//! - S-T (REM-T08b): order ids stay strictly increasing across a store reopen
//!   and across a snapshot restore, even when the new order reuses the earlier
//!   instant.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::float_cmp,
    clippy::unreadable_literal,
    clippy::struct_excessive_bools
)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use ap_core::enums::{Actor, IntentStatus, OrderSide, OrderType, TimeInForce};
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{BookId, Budget, BudgetSubject, Epoch, KillSwitchLevel, LedgerEvent};
use ap_core::money::{Currency, Money, Price, Qty};
use ap_core::types::{MarketQuote, RiskPolicy};
use ap_core::{AccountId, BotId, IntentId, LedgerEntry, OrderId};
use ap_oms::{
    ConfirmOutcome, L2Book, Level, NoBlackout, OmsConfig, OmsError, OmsService, PaperVenue,
    PreviewRequest, QuoteError, QuoteSource, TradePrint, TrailingStop,
};
use ap_store::projection::InstrumentSpec;
use ap_store::{EventStore, RestorePath};
use jiff::{SignedDuration, Timestamp};
use rust_decimal::Decimal;
use serde_json::json;

/// `2026-01-01T00:00:00Z`.
const BASE_MS: i64 = 1_767_225_600_000;
const BTC: &str = "BTC/USD";
const PAXG: &str = "PAXG/USD";
const ETH: &str = "ETH/USD";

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

fn bot(seed: u128) -> BotId {
    BotId::from_parts(2, seed).expect("bot id")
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

    fn set_quote(&self, quote: MarketQuote) {
        self.quotes
            .lock()
            .unwrap()
            .insert(quote.symbol.clone(), quote);
    }

    fn set_book(&self, book: L2Book) {
        self.books.lock().unwrap().insert(book.symbol.clone(), book);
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
            "algopal-p5-t13-{tag}-{}-{}.sqlite",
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
    /// A setup with specs for `symbols` and one quote/book per symbol at 60,000
    /// (BTC), 2,000 (PAXG) or 3,000 (anything else).
    fn new(tag: &str, symbols: &[&str], policy: RiskPolicy) -> Self {
        let registry = InstrumentRegistry::load().expect("registry");
        let mut specs = Vec::new();
        let mut quotes = Vec::new();
        let mut books = Vec::new();
        for symbol in symbols {
            let instrument = registry.get(symbol).expect("instrument");
            specs.push(InstrumentSpec::from_instrument(instrument).expect("spec"));
            let mark = match *symbol {
                BTC => 60_000,
                PAXG => 2_000,
                _ => 3_000,
            };
            let kind = if instrument.instrument_type == ap_core::enums::InstrumentType::Spot {
                "SPOT"
            } else {
                "PERPETUAL"
            };
            quotes.push(quote(symbol, kind, mark, ts(0)));
            books.push(book(symbol, mark - 1, mark, ts(0)));
        }
        Self {
            db: TempDb::new(tag),
            account: account(),
            registry,
            specs,
            policy,
            quotes: std::sync::Arc::new(Scripted::new(quotes, books)),
        }
    }

    fn open(&self, snapshot_every: Option<u64>) -> OmsService {
        OmsService::open(
            self.db.open(),
            self.specs.clone(),
            self.registry.clone(),
            self.policy.clone(),
            PaperVenue::default(),
            self.quotes.clone(),
            OmsConfig::new(self.account, "UTC", snapshot_every),
        )
        .expect("open service")
    }
}

/// A permissive paper policy: enough room for the shorting and flatten cases.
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

/// A policy whose single-order cap is the reference $25,000.
fn tight_notional() -> RiskPolicy {
    RiskPolicy {
        max_order_notional_usd: dec("25000"),
        ..permissive()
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

fn reduce_only(mut request: PreviewRequest) -> PreviewRequest {
    request.reduce_only = true;
    request
}

/// Every stored event's kind, in `seq` order.
fn kinds(store: &EventStore) -> Vec<&'static str> {
    store
        .read_range(1, 10_000)
        .expect("read log")
        .iter()
        .map(|stored| stored.entry.event.kind())
        .collect()
}

fn events(store: &EventStore) -> Vec<LedgerEntry> {
    store
        .read_range(1, 10_000)
        .expect("read log")
        .into_iter()
        .map(|stored| stored.entry)
        .collect()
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

fn manual() -> BookId {
    BookId::Manual
}

#[test]
fn a_end_to_end_preview_confirm_pump_and_exact_sequence() {
    let setup = Setup::new("a", &[BTC], permissive());
    let mut service = setup.open(None);
    let now = ts(0);
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "a-1"),
            now,
        )
        .expect("preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    let order_id = confirmed_order(&mut service, Actor::Operator, intent.id, now);
    service.pump(ts(50)).expect("pump");

    assert_eq!(
        kinds(service.store()),
        [
            "ACCOUNT_OPENED",
            "DAY_ROLLED",
            "INTENT_CREATED",
            "MARK_UPDATED",
            "INTENT_CONFIRMED",
            "ORDER_SUBMITTED",
            "ORDER_ACCEPTED",
            "ORDER_FILLED",
            "FEE_CHARGED",
        ],
        "the exact seq order"
    );
    let stored = service.store().read_range(1, 100).expect("log");
    let seqs: Vec<u64> = stored.iter().map(|stored| stored.seq).collect();
    assert_eq!(seqs, (1..=9).collect::<Vec<u64>>());
    // The first order on a symbol records the quote it was risked at, so the
    // position it opens can be valued (D-091). INTENT_CONFIRMED and
    // ORDER_SUBMITTED are in the same atomic batch, and the order names the
    // confirmation as its cause.
    assert_eq!(stored[5].entry.causation_seq, Some(stored[4].seq));

    let account = service
        .projection()
        .account(&setup.account)
        .expect("account");
    let book_state = account.ledger.books.get(&BookId::Manual).expect("book");
    let position = book_state.positions.get(BTC).expect("position");
    assert_eq!(position.qty, qty("0.1"));
    assert_eq!(position.cost_basis, dec("6000"));
    // A perpetual moves collateral by realized PnL only; the fee is separate.
    assert_eq!(book_state.cash, dec("99997.6"));
    assert_eq!(book_state.fees, dec("2.4"));
    assert!(service.store().verify().expect("verify").is_intact());

    // The order carries the intent's id and the fresh reference price.
    let order = service
        .projection()
        .account(&setup.account)
        .expect("account")
        .ledger
        .orders
        .get(&order_id)
        .expect("order");
    assert_eq!(order.phase, ap_store::projection::OrderPhase::Filled);
    assert_eq!(order.filled_qty, qty("0.1"));
}

#[test]
fn b_ttl_is_exclusive_at_the_expiry_instant() {
    let setup = Setup::new("b", &[BTC], permissive());
    let mut service = setup.open(None);
    let now = ts(0);
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "b-1"),
            now,
        )
        .expect("preview");
    assert_eq!(intent.expires_at, ts(120_000));
    let error = service
        .confirm(Actor::Operator, intent.id, intent.expires_at)
        .expect_err("expired");
    assert!(matches!(error, OmsError::Expired { .. }), "{error:?}");
    assert_eq!(kinds(service.store()).last(), Some(&"INTENT_EXPIRED"));
    assert!(
        !kinds(service.store())
            .iter()
            .any(|kind| kind.starts_with("ORDER_")),
        "no order may exist"
    );
}

#[test]
fn c_a_second_confirm_returns_the_same_order_and_appends_nothing() {
    let setup = Setup::new("c", &[BTC], permissive());
    let mut service = setup.open(None);
    let now = ts(0);
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "c-1"),
            now,
        )
        .expect("preview");
    let first = match service
        .confirm(Actor::Operator, intent.id, now)
        .expect("confirm")
    {
        ConfirmOutcome::Order(order_id) => order_id,
        other => panic!("first confirm must submit, got {other:?}"),
    };
    let head = service.store().head().expect("head");
    match service
        .confirm(Actor::Operator, intent.id, ts(1_000))
        .expect("repeat")
    {
        ConfirmOutcome::AlreadyConfirmed(order_id) => assert_eq!(order_id, first),
        other => panic!("expected AlreadyConfirmed, got {other:?}"),
    }
    assert_eq!(service.store().head().expect("head").seq, head.seq);
    assert_eq!(
        kinds(service.store())
            .iter()
            .filter(|kind| **kind == "ORDER_SUBMITTED")
            .count(),
        1
    );
}

#[test]
fn d_a_policy_block_records_the_rejection_and_no_order() {
    let setup = Setup::new("d", &[BTC], permissive());
    let mut service = setup.open(None);
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "10", "d-1"),
            ts(0),
        )
        .expect("preview");
    assert!(!intent.risk_evaluation.approved);
    assert!(!intent.risk_evaluation.blocked_reasons.is_empty());
    assert_eq!(
        kinds(service.store()),
        [
            "ACCOUNT_OPENED",
            "DAY_ROLLED",
            "INTENT_CREATED",
            "INTENT_REJECTED",
        ]
    );
    let rejected = service
        .store()
        .read_range(4, 1)
        .expect("log")
        .pop()
        .expect("rejection")
        .entry
        .event;
    match rejected {
        LedgerEvent::IntentRejected { reason, .. } => assert!(!reason.is_empty()),
        other => panic!("expected IntentRejected, got {other:?}"),
    }
    assert!(
        !kinds(service.store())
            .iter()
            .any(|kind| kind.starts_with("ORDER_"))
    );

    // B-49 (i): confirming a rejected intent, even after its TTL, is a
    // transition error and never writes a second terminal intent event.
    let head = service.store().head().expect("head");
    let replay = service.confirm(Actor::Operator, intent.id, ts(200_000));
    assert!(
        matches!(replay, Err(OmsError::Transition { .. })),
        "{replay:?}"
    );
    assert_eq!(service.store().head().expect("head"), head);
}

#[test]
fn e_the_confirm_recheck_uses_a_fresh_quote() {
    let setup = Setup::new("e", &[BTC], tight_notional());
    let mut service = setup.open(None);
    let now = ts(0);
    // 0.4 BTC at 50,000 is $20,000: inside the $25,000 cap.
    setup.quotes.set_quote(quote(BTC, "PERPETUAL", 50_000, now));
    setup.quotes.set_book(book(BTC, 49_999, 50_000, now));
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.4", "e-1"),
            now,
        )
        .expect("preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );

    // The price doubles before the confirmation: $40,000 is over the cap.
    setup
        .quotes
        .set_quote(quote(BTC, "PERPETUAL", 100_000, ts(1_000)));
    setup.quotes.set_book(book(BTC, 99_999, 100_000, ts(1_000)));
    match service
        .confirm(Actor::Operator, intent.id, ts(1_000))
        .expect("confirm")
    {
        ConfirmOutcome::Rejected { reasons } => {
            assert!(
                reasons
                    .iter()
                    .any(|reason| reason.starts_with("MAX_ORDER_NOTIONAL")),
                "{reasons:?}"
            );
        }
        other => panic!("expected Rejected, got {other:?}"),
    }
    assert_eq!(kinds(service.store()).last(), Some(&"INTENT_REJECTED"));
    assert!(
        !kinds(service.store())
            .iter()
            .any(|kind| kind.starts_with("ORDER_"))
    );
}

#[test]
fn f_two_trading_days_roll_before_the_second_preview() {
    let setup = Setup::new("f", &[BTC], permissive());
    let mut service = setup.open(None);
    let first = ts(12 * 3_600_000);
    let second = ts(36 * 3_600_000);
    setup
        .quotes
        .set_quote(quote(BTC, "PERPETUAL", 60_000, first));
    service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "f-1"),
            first,
        )
        .expect("first preview");
    setup
        .quotes
        .set_quote(quote(BTC, "PERPETUAL", 60_000, second));
    service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "f-2"),
            second,
        )
        .expect("second preview");

    let log = events(service.store());
    assert_eq!(
        log.iter()
            .map(|entry| entry.event.kind())
            .collect::<Vec<_>>(),
        [
            "ACCOUNT_OPENED",
            "DAY_ROLLED",
            "INTENT_CREATED",
            "DAY_ROLLED",
            "INTENT_CREATED",
        ]
    );
    let roll = match &log[3].event {
        LedgerEvent::DayRolled {
            trading_day,
            start_of_day_equity,
            ..
        } => (*trading_day, *start_of_day_equity),
        other => panic!("expected the second DAY_ROLLED, got {other:?}"),
    };
    assert_eq!(roll.0.to_string(), "2026-01-02");
    assert_eq!(roll.1.amount(), dec("100000"));
}

#[test]
fn g_a_reduce_only_flatten_survives_a_negative_equity() {
    let setup = Setup::new("g", &[PAXG], permissive());
    let mut service = setup.open(None);
    let entry = ts(0);
    // Short 25 PAXG at 2,000. REM-T06 made AVAILABLE_CAPITAL reserve the opening
    // notional of a short, not only of a long, so the order must fit inside the
    // 100,000 cash: 50,000 of notional plus a 20 fee.
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), PAXG, OrderSide::Sell, "25", "g-1"),
            entry,
        )
        .expect("preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    confirmed_order(&mut service, Actor::Operator, intent.id, entry);
    service.pump(ts(50)).expect("pump");
    let filled_at = ts(50);
    // Mark and quote at 6,500: equity 149,955.01 - 162,500 < 0.
    service
        .update_mark(Actor::System, PAXG, price("6500"), filled_at, filled_at)
        .expect("mark");
    setup
        .quotes
        .set_quote(quote(PAXG, "SPOT", 6_500, filled_at));
    setup.quotes.set_book(book(PAXG, 6_499, 6_500, filled_at));
    assert!(
        service
            .projection()
            .to_portfolio_state(&setup.account)
            .is_err(),
        "the projection's ratios must be undefined for this case"
    );

    let flatten_at = ts(60_000);
    let orders = service
        .flatten(Actor::Operator, manual(), flatten_at)
        .expect("flatten");
    assert_eq!(orders.len(), 1, "one position, one flatten order");
    service.pump(ts(60_050)).expect("pump");
    let account = service
        .projection()
        .account(&setup.account)
        .expect("account");
    let book_state = account.ledger.books.get(&BookId::Manual).expect("book");
    assert!(
        !book_state.positions.contains_key(PAXG),
        "flat after flatten"
    );
    // 100,000 + 25 × 1,999 - 19.99 - 25 × 6,500 - 65.
    assert_eq!(book_state.cash, dec("-12609.99"));

    // New exposure is refused once equity is negative.
    let refused = service.preview(
        Actor::Operator,
        market_request(manual(), PAXG, OrderSide::Buy, "1", "g-2"),
        ts(120_000),
    );
    assert!(refused.is_err(), "new risk must be refused: {refused:?}");
}

#[test]
fn o_a_reduce_only_flatten_passes_a_bot_budget_that_blocks_new_orders() {
    // Reviewer finding 2: a bot whose orders-per-day budget is spent must still
    // be able to close its position. The flatten order used to be checked against
    // that budget, so the kill switch could leave the position open.
    let setup = Setup::new("o", &[BTC], permissive());
    let owner = bot(21);
    let owned = BookId::Bot(owner);
    let mut service = setup.open(None);
    let intent = service
        .preview(
            Actor::Bot(owner),
            market_request(owned, BTC, OrderSide::Buy, "0.1", "o-1"),
            ts(0),
        )
        .expect("preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    confirmed_order(&mut service, Actor::Bot(owner), intent.id, ts(0));
    service.pump(ts(50)).expect("pump");
    // A close needs the position's mark, as in case G.
    service
        .update_mark(Actor::System, BTC, price("60000"), ts(50), ts(50))
        .expect("mark");
    drop(service);

    // The opening order is the bot's one order today, so a budget of one spends it.
    let mut store = setup.db.open();
    let budget = LedgerEntry {
        at: ts(100),
        actor: Actor::Operator,
        caller_client: None,
        account: setup.account,
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event: LedgerEvent::BudgetSet {
            subject: BudgetSubject::Bot(owner),
            budget: Some(Budget {
                max_order_notional: Money::parse("1000000", Currency::Usd).expect("money"),
                max_orders_per_day: 1,
                max_loss_per_day: Money::parse("1000000", Currency::Usd).expect("money"),
                expires_at: None,
            }),
        },
    };
    store.append(&budget).expect("append the budget");
    drop(store);

    let mut service = setup.open(None);
    let blocked = service.preview(
        Actor::Bot(owner),
        market_request(owned, BTC, OrderSide::Buy, "0.1", "o-2"),
        ts(200),
    );
    let refused = match blocked {
        Ok(intent) => !intent.risk_evaluation.approved,
        Err(_) => true,
    };
    assert!(refused, "a new order must be refused by the spent budget");

    let orders = service
        .flatten(Actor::Operator, owned, ts(300))
        .expect("the flatten must pass the spent budget");
    assert_eq!(orders.len(), 1, "one open position, one close order");
}

#[test]
fn p_a_double_flatten_before_pump_submits_one_close() {
    // B-53: the venue applies a cancel only after acceptance, and a market close
    // fills at acceptance. A second flatten that cancels the first close and
    // submits another one used to leave two closes that both fill.
    let setup = Setup::new("p", &[BTC], permissive());
    let mut service = setup.open(None);
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "p-1"),
            ts(0),
        )
        .expect("preview");
    confirmed_order(&mut service, Actor::Operator, intent.id, ts(0));
    service.pump(ts(50)).expect("pump");
    service
        .update_mark(Actor::System, BTC, price("60000"), ts(50), ts(50))
        .expect("mark");

    let first = service
        .flatten(Actor::Operator, manual(), ts(100))
        .expect("first flatten");
    let second = service
        .flatten(Actor::Operator, manual(), ts(100))
        .expect("second flatten, before pump");
    assert_eq!(first.len(), 1, "one position, one close order");
    assert_eq!(second, first, "the second flatten reuses the working close");

    service.pump(ts(60_000)).expect("pump");
    let account = service
        .projection()
        .account(&setup.account)
        .expect("account");
    let orders_on_manual = account
        .ledger
        .orders
        .values()
        .filter(|order| order.book == manual())
        .count();
    assert_eq!(
        orders_on_manual, 2,
        "the opening order and one close, never two closes"
    );
    let book_state = account.ledger.books.get(&manual()).expect("book");
    assert!(
        !book_state.positions.contains_key(BTC),
        "flat after one close"
    );
}

#[test]
fn q_a_trailing_stop_and_gtd_survive_a_restart_before_confirm() {
    // B-51: the trailing distance and the GTD expiry live in the ledger's intent,
    // so a restart between preview and confirm still confirms both orders.
    let setup = Setup::new("q", &[BTC], permissive());
    let trailing = PreviewRequest {
        order_type: OrderType::StopLoss,
        trailing: Some(TrailingStop { distance_bps: 500 }),
        ..market_request(manual(), BTC, OrderSide::Sell, "0.1", "q-trail")
    };
    let gtd = PreviewRequest {
        order_type: OrderType::Limit,
        limit_price: Some(price("50000")),
        time_force: Some(TimeInForce::Gtd),
        expires_at: Some(ts(3_600_000)),
        ..market_request(manual(), BTC, OrderSide::Buy, "0.1", "q-gtd")
    };
    let mut service = setup.open(None);
    let trail_intent = service
        .preview(Actor::Operator, trailing, ts(0))
        .expect("preview the trailing stop");
    let gtd_intent = service
        .preview(Actor::Operator, gtd, ts(0))
        .expect("preview the GTD order");
    assert!(
        trail_intent.risk_evaluation.approved,
        "{:?}",
        trail_intent.risk_evaluation
    );
    assert!(
        gtd_intent.risk_evaluation.approved,
        "{:?}",
        gtd_intent.risk_evaluation
    );
    assert_eq!(trail_intent.trailing_distance_bps, Some(500));
    assert_eq!(gtd_intent.gtd_expires_at, Some(ts(3_600_000)));
    drop(service);

    let mut service = setup.open(None);
    confirmed_order(&mut service, Actor::Operator, trail_intent.id, ts(10));
    confirmed_order(&mut service, Actor::Operator, gtd_intent.id, ts(10));
}

#[test]
fn q_b_a_repeat_preview_that_changes_the_trailing_distance_conflicts() {
    // The fingerprint covers the trailing distance and the GTD expiry, so a
    // repeated client order id with different terms is a conflict, not a replay.
    let setup = Setup::new("q2", &[BTC], permissive());
    let mut service = setup.open(None);
    let first = PreviewRequest {
        order_type: OrderType::StopLoss,
        trailing: Some(TrailingStop { distance_bps: 500 }),
        ..market_request(manual(), BTC, OrderSide::Sell, "0.1", "q-same")
    };
    let changed = PreviewRequest {
        trailing: Some(TrailingStop { distance_bps: 700 }),
        ..market_request(manual(), BTC, OrderSide::Sell, "0.1", "q-same")
    };
    service
        .preview(Actor::Operator, first, ts(0))
        .expect("first preview");
    let repeat = service.preview(Actor::Operator, changed, ts(0));
    assert!(
        repeat.is_err(),
        "a different trailing distance must conflict: {repeat:?}"
    );
}

#[test]
fn r_a_account_opened_takes_the_configured_instant() {
    // B-55 (b): the opening instant is an input, so replaying the log gives the
    // same ACCOUNT_OPENED entry whatever the wall clock says.
    let setup = Setup::new("r", &[BTC], permissive());
    let service = OmsService::open(
        setup.db.open(),
        setup.specs.clone(),
        setup.registry.clone(),
        setup.policy.clone(),
        PaperVenue::default(),
        setup.quotes.clone(),
        OmsConfig::new(setup.account, "UTC", None).opened_at(ts(7)),
    )
    .expect("open service");
    drop(service);
    let store = setup.db.open();
    let opening = events(&store)
        .into_iter()
        .next()
        .expect("the opening event");
    assert_eq!(opening.at, ts(7));
    assert_eq!(opening.event.kind(), "ACCOUNT_OPENED");
}

/// An agent, an MCP client and a plugin, each with a fixed id.
fn proposers() -> [Actor; 3] {
    [
        Actor::Agent("00000000000000000000000001".parse().expect("agent id")),
        Actor::Mcp("00000000000000000000000002".parse().expect("client id")),
        Actor::Plugin("00000000000000000000000003".parse().expect("plugin id")),
    ]
}

#[test]
fn s_a_agents_mcp_clients_and_plugins_propose_into_approval() {
    // D-056: an agent, an MCP client or a plugin may propose, but its intent waits
    // for an operator. It can neither confirm nor approve a proposal of its own.
    let setup = Setup::new("s", &[BTC], permissive());
    let mut service = setup.open(None);
    for (index, actor) in proposers().into_iter().enumerate() {
        let client = format!("s-proposal-{index}");
        let proposal = service
            .preview(
                actor,
                market_request(manual(), BTC, OrderSide::Buy, "0.1", &client),
                ts(0),
            )
            .expect("the proposal is accepted");
        assert_eq!(proposal.status, IntentStatus::PendingApproval, "{actor}");
        let confirm = service.confirm(actor, proposal.id, ts(10));
        assert!(
            matches!(confirm, Err(OmsError::ActorNotAllowed { .. })),
            "{actor} may not confirm: {confirm:?}"
        );
        let approve = service.approve(actor, proposal.id, ts(10));
        assert!(
            matches!(approve, Err(OmsError::ActorNotAllowed { .. })),
            "{actor} may not approve: {approve:?}"
        );
    }
    // The operator may still trade the manual book directly.
    service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "s-operator"),
            ts(0),
        )
        .expect("the operator may still trade the manual book");
}

#[test]
fn s_b_an_operator_approval_releases_a_proposal_to_confirmation() {
    let setup = Setup::new("s2", &[BTC], permissive());
    let mut service = setup.open(None);
    let [agent, _, _] = proposers();
    let proposal = service
        .preview(
            agent,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "s-approve"),
            ts(0),
        )
        .expect("the proposal is accepted");
    assert!(
        service
            .confirm(Actor::Operator, proposal.id, ts(10))
            .is_err(),
        "an unapproved proposal must not confirm"
    );
    service
        .approve(Actor::Operator, proposal.id, ts(20))
        .expect("the operator approves");
    let order = confirmed_order(&mut service, Actor::Operator, proposal.id, ts(30));
    service.pump(ts(60)).expect("pump");
    let account = service
        .projection()
        .account(&setup.account)
        .expect("account");
    assert!(
        account.ledger.orders.contains_key(&order),
        "the approved proposal became an order"
    );
}

#[test]
fn s_c_a_denied_proposal_can_neither_be_approved_nor_confirmed() {
    let setup = Setup::new("s3", &[BTC], permissive());
    let mut service = setup.open(None);
    let [_, mcp, _] = proposers();
    let proposal = service
        .preview(
            mcp,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "s-deny"),
            ts(0),
        )
        .expect("the proposal is accepted");
    let attempt = service.deny(mcp, proposal.id, "not mine to deny", ts(10));
    assert!(
        matches!(attempt, Err(OmsError::ActorNotAllowed { .. })),
        "a proposer may not deny: {attempt:?}"
    );
    service
        .deny(Actor::Operator, proposal.id, "too large", ts(10))
        .expect("the operator denies");
    assert!(
        service
            .approve(Actor::Operator, proposal.id, ts(20))
            .is_err(),
        "a denied proposal cannot be approved"
    );
    assert!(
        service
            .confirm(Actor::Operator, proposal.id, ts(30))
            .is_err(),
        "a denied proposal cannot be confirmed"
    );
}

#[test]
fn s_d_an_approval_after_the_ttl_expires_the_proposal() {
    let setup = Setup::new("s4", &[BTC], permissive());
    let mut service = setup.open(None);
    let [agent, _, _] = proposers();
    let proposal = service
        .preview(
            agent,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "s-late"),
            ts(0),
        )
        .expect("the proposal is accepted");
    // The confirmation TTL is 120 s; the approval falls at its exact expiry.
    let late = service.approve(Actor::Operator, proposal.id, ts(120_000));
    assert!(
        matches!(late, Err(OmsError::Expired { .. })),
        "a late approval must expire the proposal: {late:?}"
    );
    assert!(
        service
            .confirm(Actor::Operator, proposal.id, ts(121_000))
            .is_err(),
        "an expired proposal cannot be confirmed"
    );
}

#[test]
fn s_e_an_agent_proposal_is_checked_against_the_agents_own_budget() {
    // D-055 left the agent budget unreachable; with proposals it applies again.
    let setup = Setup::new("s5", &[BTC], permissive());
    let [agent, _, _] = proposers();
    let Actor::Agent(agent_id) = agent else {
        panic!("the first proposer is an agent");
    };
    // Open once so ACCOUNT_OPENED exists, then write the budget into the log.
    drop(setup.open(None));
    let mut store = setup.db.open();
    let budget = LedgerEntry {
        at: ts(0),
        actor: Actor::Operator,
        caller_client: None,
        account: setup.account,
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event: LedgerEvent::BudgetSet {
            subject: BudgetSubject::Agent(agent_id),
            budget: Some(Budget {
                max_order_notional: Money::parse("1000000", Currency::Usd).expect("money"),
                max_orders_per_day: 0,
                max_loss_per_day: Money::parse("1000000", Currency::Usd).expect("money"),
                expires_at: None,
            }),
        },
    };
    store.append(&budget).expect("append the budget");
    drop(store);

    let mut service = setup.open(None);
    let proposal = service
        .preview(
            agent,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "s-budget"),
            ts(10),
        )
        .expect("the refusal is recorded in the returned intent");
    assert!(
        !proposal.risk_evaluation.approved,
        "a zero-order agent budget must refuse the proposal"
    );
    assert_eq!(proposal.status, IntentStatus::Rejected);
}

#[test]
fn t_a_an_enabled_blackout_window_without_a_calendar_refuses_new_risk() {
    // B-58 (b), D-057: the window is on and no calendar is set, so the service
    // cannot show that the window is clear, and it refuses rather than passing.
    let policy = RiskPolicy {
        blackout_window_enabled: true,
        ..permissive()
    };
    let setup = Setup::new("t", &[BTC], policy);
    let mut service = setup.open(None);
    let refused = service.preview(
        Actor::Operator,
        market_request(manual(), BTC, OrderSide::Buy, "0.1", "t-uncalendared"),
        ts(0),
    );
    assert!(
        matches!(refused, Err(OmsError::Blackout { .. })),
        "{refused:?}"
    );
    // A calendar that reports a clear window admits the same order.
    service.set_blackout_source(std::sync::Arc::new(NoBlackout));
    service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "t-clear"),
            ts(0),
        )
        .expect("a clear calendar admits the order");
}

#[test]
fn t_b_a_crossed_quote_refuses_a_new_position() {
    // B-58 (d), D-057: an ask below the bid gives no usable spread, so the
    // preview's SPREAD_THRESHOLD row fails and the intent is rejected.
    let setup = Setup::new("t2", &[BTC], permissive());
    let mut crossed = quote(BTC, "PERPETUAL", 60_000, ts(0));
    crossed.ask = Some(price("59998"));
    setup.quotes.set_quote(crossed);
    let mut service = setup.open(None);
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "t-crossed"),
            ts(0),
        )
        .expect("the preview returns the refusal in the intent");
    assert!(
        !intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    assert!(
        intent
            .risk_evaluation
            .blocked_reasons
            .iter()
            .any(|reason| reason.starts_with("SPREAD_THRESHOLD:")),
        "{:?}",
        intent.risk_evaluation
    );
}

#[test]
fn h_the_three_kill_switch_levels() {
    let setup = Setup::new("h", &[BTC], permissive());
    let mut service = setup.open(None);
    let entry = ts(0);
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "h-long"),
            entry,
        )
        .expect("preview");
    confirmed_order(&mut service, Actor::Operator, intent.id, entry);
    service.pump(ts(50)).expect("pump");
    service
        .update_mark(Actor::System, BTC, price("60000"), ts(50), ts(50))
        .expect("mark");

    // A resting order to be cancelled by FLATTEN, placed before the halt:
    // HALT_NEW refuses any new risk, including this one.
    let resting = service
        .preview(
            Actor::Operator,
            limit_request(manual(), BTC, OrderSide::Buy, "0.01", "50000", "h-resting"),
            ts(100),
        )
        .expect("resting preview");
    let resting_order = confirmed_order(&mut service, Actor::Operator, resting.id, ts(100));
    service.pump(ts(150)).expect("pump");

    // A pending reduce-only close survives HALT_NEW; a new buy does not.
    let reduce = service
        .preview(
            Actor::Operator,
            reduce_only(market_request(
                manual(),
                BTC,
                OrderSide::Sell,
                "0.05",
                "h-reduce",
            )),
            ts(1_000),
        )
        .expect("reduce preview");
    assert!(
        service
            .set_kill_switch(Actor::Operator, Some(KillSwitchLevel::HaltNew), ts(2_000))
            .expect("halt")
            .is_empty()
    );
    let refused = service.preview(
        Actor::Operator,
        market_request(manual(), BTC, OrderSide::Buy, "0.01", "h-new"),
        ts(3_000),
    );
    assert!(
        matches!(refused, Err(OmsError::KillSwitch { .. })),
        "{refused:?}"
    );
    let reduce_order = confirmed_order(&mut service, Actor::Operator, reduce.id, ts(3_000));
    service.pump(ts(3_050)).expect("pump");
    assert_eq!(
        service
            .projection()
            .account(&setup.account)
            .expect("account")
            .ledger
            .books
            .get(&BookId::Manual)
            .expect("book")
            .positions
            .get(BTC)
            .expect("position")
            .qty,
        qty("0.05")
    );

    let flatten_orders = service
        .set_kill_switch(Actor::Operator, Some(KillSwitchLevel::Flatten), ts(5_000))
        .expect("flatten");
    assert_eq!(flatten_orders.len(), 1, "one position to flatten");
    assert_ne!(flatten_orders[0], reduce_order);
    service.pump(ts(5_050)).expect("pump");
    let log = events(service.store());
    assert!(
        log.iter().any(|entry| matches!(
            &entry.event,
            LedgerEvent::OrderCancelRequested { order_id, .. } if *order_id == resting_order
        )),
        "the resting order must be cancelled"
    );
    assert!(
        log.iter().any(|entry| matches!(
            &entry.event,
            LedgerEvent::OrderCanceled { order_id } if *order_id == resting_order
        )),
        "the venue must confirm the cancel"
    );
    assert!(
        !service
            .projection()
            .account(&setup.account)
            .expect("account")
            .ledger
            .books
            .get(&BookId::Manual)
            .expect("book")
            .positions
            .contains_key(BTC),
        "FLATTEN closes the position"
    );

    // DISCONNECT refuses everything but reads.
    service
        .set_kill_switch(
            Actor::Operator,
            Some(KillSwitchLevel::Disconnect),
            ts(6_000),
        )
        .expect("disconnect");
    let refused = service.preview(
        Actor::Operator,
        reduce_only(market_request(
            manual(),
            BTC,
            OrderSide::Buy,
            "0.01",
            "h-disconnect",
        )),
        ts(6_100),
    );
    assert!(
        matches!(refused, Err(OmsError::KillSwitch { .. })),
        "{refused:?}"
    );
}

#[test]
fn i_actors_are_confined_to_their_books() {
    let setup = Setup::new("i", &[BTC], permissive());
    let mut service = setup.open(None);
    let first = bot(11);
    let second = bot(12);

    let refused = service.preview(
        Actor::Bot(first),
        market_request(manual(), BTC, OrderSide::Buy, "0.1", "i-1"),
        ts(0),
    );
    assert!(
        matches!(refused, Err(OmsError::ActorNotAllowed { .. })),
        "{refused:?}"
    );

    let owns = service
        .preview(
            Actor::Bot(first),
            market_request(BookId::Bot(first), BTC, OrderSide::Buy, "0.1", "i-2"),
            ts(0),
        )
        .expect("a bot may preview its own book");
    assert_eq!(owns.bot_id, Some(first));

    let wrong_book = service.preview(
        Actor::Bot(first),
        market_request(BookId::Bot(second), BTC, OrderSide::Buy, "0.1", "i-3"),
        ts(0),
    );
    assert!(
        matches!(wrong_book, Err(OmsError::ActorNotAllowed { .. })),
        "{wrong_book:?}"
    );

    let account_event =
        service.set_kill_switch(Actor::Bot(first), Some(KillSwitchLevel::HaltNew), ts(1_000));
    assert!(
        matches!(account_event, Err(OmsError::ActorNotAllowed { .. })),
        "{account_event:?}"
    );
    let mark = service.update_mark(Actor::Bot(first), BTC, price("60000"), ts(1_000), ts(1_000));
    assert!(
        matches!(mark, Err(OmsError::ActorNotAllowed { .. })),
        "{mark:?}"
    );
}

#[test]
fn j_sub_millisecond_instants_are_stored_truncated() {
    let setup = Setup::new("j", &[BTC], permissive());
    let mut service = setup.open(None);
    let fine = ts(0)
        .checked_add(SignedDuration::from_nanos(500_000))
        .expect("sub-millisecond instant");
    assert_eq!(fine.as_millisecond(), BASE_MS);
    assert_ne!(fine, ts(0));
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "j-1"),
            fine,
        )
        .expect("preview");
    assert_eq!(intent.created_at, ts(0));
    assert_eq!(intent.expires_at, ts(120_000));
    let stored = service
        .store()
        .tail(1)
        .expect("tail")
        .pop()
        .expect("an event");
    assert_eq!(stored.entry.at, ts(0));
    assert_eq!(stored.entry.at.as_millisecond(), BASE_MS);
}

#[test]
fn k_a_projection_rejection_leaves_the_head_unchanged() {
    // The projection values only BTC; ETH exists in the registry and the quote
    // source but has no spec, so the ledger refuses its intent.
    let setup = Setup::new("k", &[BTC], permissive());
    setup
        .quotes
        .set_quote(quote(ETH, "PERPETUAL", 3_000, ts(1_000)));
    setup.quotes.set_book(book(ETH, 2_999, 3_000, ts(1_000)));
    let mut service = setup.open(None);
    service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "k-roll"),
            ts(0),
        )
        .expect("the day must roll first");
    let head = service.store().head().expect("head");
    let error = service.preview(
        Actor::Operator,
        market_request(manual(), ETH, OrderSide::Buy, "0.1", "k-eth"),
        ts(1_000),
    );
    assert!(matches!(error, Err(OmsError::Ledger { .. })), "{error:?}");
    assert_eq!(service.store().head().expect("head"), head);
}

#[test]
fn l_a_restart_restores_byte_equal_state_through_the_snapshot() {
    let setup = Setup::new("l", &[BTC], permissive());
    let mut service = setup.open(Some(2));
    let now = ts(0);
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "l-1"),
            now,
        )
        .expect("preview");
    confirmed_order(&mut service, Actor::Operator, intent.id, now);
    service.pump(ts(50)).expect("pump");
    let before = serde_json::to_value(service.projection()).expect("projection json");
    assert!(service.store().verify().expect("verify").is_intact());
    drop(service);

    let mut reopened = setup.open(Some(2));
    assert!(
        matches!(reopened.restore_path(), RestorePath::Snapshot { .. }),
        "{:?}",
        reopened.restore_path()
    );
    assert_eq!(
        serde_json::to_value(reopened.projection()).expect("projection json"),
        before
    );
    assert!(reopened.store().verify().expect("verify").is_intact());
    // The rebuilt client-order index still recognises the same request.
    let again = reopened
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "l-1"),
            ts(1_000),
        )
        .expect("idempotent preview");
    assert_eq!(again.id, intent.id);
}

#[test]
fn m_funding_and_borrow_accrue_on_the_interval_boundary() {
    let setup = Setup::new("m", &[BTC, PAXG], permissive());
    let mut service = setup.open(None);
    let entry = ts(0);
    // A perpetual long 0.1 BTC (funding) and a spot short 2 PAXG (borrow).
    let long = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "m-long"),
            entry,
        )
        .expect("long");
    let short = service
        .preview(
            Actor::Operator,
            market_request(manual(), PAXG, OrderSide::Sell, "2", "m-short"),
            entry,
        )
        .expect("short");
    confirmed_order(&mut service, Actor::Operator, long.id, entry);
    confirmed_order(&mut service, Actor::Operator, short.id, entry);
    service.pump(ts(50)).expect("pump");
    let filled_at = ts(50);
    service
        .update_mark(Actor::System, BTC, price("60000"), filled_at, filled_at)
        .expect("btc mark");
    service
        .update_mark(Actor::System, PAXG, price("2000"), filled_at, filled_at)
        .expect("paxg mark");

    service.set_funding_model(ap_oms::FundingModel {
        interval: SignedDuration::from_hours(8),
        rate_bps: 10,
    });
    service.set_borrow_model(ap_oms::BorrowModel {
        interval: SignedDuration::from_hours(8),
        rate_bps: 5,
    });

    // Funding settles on epoch-aligned interval boundaries (00:00, 08:00,
    // 16:00 UTC for 8h), not on a fixed offset from the fill: the fill at
    // ts(50) belongs to the interval that ends at ts(8h).
    let boundary = ts(8 * 3_600_000);
    let just_before = boundary
        .checked_sub(SignedDuration::from_millis(1))
        .expect("before");
    service.tick(just_before).expect("early tick");
    assert!(
        !kinds(service.store())
            .iter()
            .any(|kind| *kind == "FUNDING_ACCRUED" || *kind == "BORROW_CHARGED"),
        "nothing accrues before the interval"
    );
    service.tick(boundary).expect("boundary tick");

    let log = events(service.store());
    let funding: Vec<_> = log
        .iter()
        .filter_map(|entry| match &entry.event {
            LedgerEvent::FundingAccrued {
                symbol, cash_delta, ..
            } if symbol == BTC => Some(*cash_delta),
            _ => None,
        })
        .collect();
    let borrow: Vec<_> = log
        .iter()
        .filter_map(|entry| match &entry.event {
            LedgerEvent::BorrowCharged { symbol, amount, .. } if symbol == PAXG => Some(*amount),
            _ => None,
        })
        .collect();
    assert_eq!(funding.len(), 1, "one funding interval");
    // 0.1 BTC × 60,000 × 10 bps = 6.00 paid by the long.
    assert_eq!(funding[0].amount(), dec("-6"));
    assert_eq!(borrow.len(), 1, "one borrow interval");
    // 2 PAXG × 2,000 × 5 bps = 2.00 charged to the short.
    assert_eq!(borrow[0].amount(), dec("2"));
}

#[test]
fn n_the_tape_fills_a_resting_limit_through_the_service() {
    let setup = Setup::new("n", &[BTC], permissive());
    let mut service = setup.open(None);
    let entry = ts(0);
    let intent = service
        .preview(
            Actor::Operator,
            limit_request(manual(), BTC, OrderSide::Buy, "0.1", "59000", "n-1"),
            entry,
        )
        .expect("preview");
    confirmed_order(&mut service, Actor::Operator, intent.id, entry);
    service.pump(ts(50)).expect("accept");
    assert!(
        !kinds(service.store()).contains(&"ORDER_FILLED"),
        "a resting limit does not fill because acceptance happened"
    );
    service
        .on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price("59000"),
            qty: qty("1"),
            at: ts(100),
        })
        .expect("tape");
    service.pump(ts(100)).expect("pump");
    assert_eq!(kinds(service.store()).last(), Some(&"FEE_CHARGED"));
    assert!(
        kinds(service.store()).contains(&"ORDER_FILLED"),
        "the trade print fills the resting order"
    );
}

// --- Live-clock precision: a nanosecond stamp must not poison the log --------

#[test]
fn a_sub_millisecond_quote_stamp_is_recorded_at_millisecond_precision() {
    // A live adapter stamps `receivedAt`/`timestamp` from a nanosecond clock;
    // the ledger stores Unix milliseconds and refuses an event that changes
    // value across its own canonical form. The soak died on exactly this:
    // `INTENT_CREATED ... does not survive a canonical JSON round trip`.
    let setup = Setup::new("p5-subms-quote", &[BTC], tight_notional());
    let base = ts(0);
    let mut stale = quote(BTC, "PERPETUAL", 60_000, base);
    stale.timestamp = base
        .checked_add(SignedDuration::from_nanos(500_000))
        .expect("instant");
    setup.quotes.set_quote(stale);
    let mut service = setup.open(None);
    let now = base
        .checked_add(SignedDuration::from_millis(2))
        .expect("instant");
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.01", "p5-subms-1"),
            now,
        )
        .expect("preview survives the round trip");
    assert_eq!(
        intent.price_timestamp, base,
        "the record keeps the millisecond"
    );
    assert!(kinds(service.store()).contains(&"INTENT_CREATED"));
}

#[test]
fn a_sub_millisecond_trade_print_still_fills_through_the_service() {
    // Same clock, different door: the paper venue stamps the fill at the tape
    // print's instant, so `FILL_APPENDED` would carry the nanoseconds too.
    let setup = Setup::new("p5-subms-fill", &[BTC], permissive());
    let mut service = setup.open(None);
    let entry = ts(0);
    let intent = service
        .preview(
            Actor::Operator,
            limit_request(manual(), BTC, OrderSide::Buy, "0.1", "59000", "p5-subms-2"),
            entry,
        )
        .expect("preview");
    confirmed_order(&mut service, Actor::Operator, intent.id, entry);
    service.pump(ts(50)).expect("accept");
    let finer = ts(100)
        .checked_add(SignedDuration::from_nanos(250_000))
        .expect("instant");
    service
        .on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price("59000"),
            qty: qty("1"),
            at: finer,
        })
        .expect("tape");
    service.pump(finer).expect("pump");
    assert!(
        kinds(service.store()).contains(&"ORDER_FILLED"),
        "the tape print fills the resting limit"
    );
}

// --- REM-T08b: funding boundary checkpoints and restart-safe ids -------------

/// Refreshes the scripted quote at `mark` and records the same mark, so a
/// preview at `at` passes the data-age rule and accrual uses that price.
fn mark_and_quote(setup: &Setup, service: &mut OmsService, symbol: &str, mark: i64, at: Timestamp) {
    let kind = if symbol == BTC { "PERPETUAL" } else { "SPOT" };
    setup.quotes.set_quote(quote(symbol, kind, mark, at));
    service
        .update_mark(Actor::System, symbol, price(&mark.to_string()), at, at)
        .expect("mark");
}

/// Opens a market position with a fresh quote and mark at `at`; the fill lands
/// at the venue's accept latency after the submission, in the pump that
/// advances past it.
#[allow(clippy::too_many_arguments)] // one argument per order field, test-only
fn market_fill(
    setup: &Setup,
    service: &mut OmsService,
    symbol: &str,
    mark: i64,
    side: OrderSide,
    qty_text: &str,
    client: &str,
    at: Timestamp,
) {
    mark_and_quote(setup, service, symbol, mark, at);
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), symbol, side, qty_text, client),
            at,
        )
        .expect("preview");
    confirmed_order(service, Actor::Operator, intent.id, at);
    // PaperVenue::DEFAULT accepts 50 ms after submission; a pump at the same
    // instant would only schedule the acceptance.
    service
        .pump(
            at.checked_add(SignedDuration::from_millis(50))
                .expect("accept latency"),
        )
        .expect("pump");
}

/// Every funding event's signed cash delta for `symbol`, in `seq` order.
fn funding_amounts(service: &OmsService, symbol: &str) -> Vec<Decimal> {
    events(service.store())
        .iter()
        .filter_map(|entry| match &entry.event {
            LedgerEvent::FundingAccrued {
                symbol: event_symbol,
                cash_delta,
                ..
            } if event_symbol == symbol => Some(cash_delta.amount()),
            _ => None,
        })
        .collect()
}

/// The manual book's signed position quantity, or `None` when flat.
fn position_qty(service: &OmsService, account: &AccountId, symbol: &str) -> Option<Qty> {
    service
        .projection()
        .account(account)
        .and_then(|account| account.ledger.books.get(&BookId::Manual))
        .and_then(|book| book.positions.get(symbol))
        .map(|position| position.qty)
}

#[test]
fn o_funding_charges_a_boundary_once_despite_micro_fills_either_side() {
    let setup = Setup::new("o", &[BTC], permissive());
    let mut service = setup.open(None);
    let interval = SignedDuration::from_hours(8);
    // The test base is a whole UTC day, so it sits on the interval grid.
    let boundary = ts(8 * 3_600_000);
    let next = boundary.checked_add(interval).expect("next boundary");
    let before = boundary
        .checked_sub(SignedDuration::from_secs(1))
        .expect("before the boundary");
    let after = boundary
        .checked_add(SignedDuration::from_secs(1))
        .expect("after the boundary");

    // The schedule comes from the model, not a hardcoded 8h constant.
    service.set_funding_model(ap_oms::FundingModel {
        interval,
        rate_bps: 10,
    });
    // A 0.1 BTC long opens at ts(0), inside the first interval.
    market_fill(
        &setup,
        &mut service,
        BTC,
        60_000,
        OrderSide::Buy,
        "0.1",
        "o-1",
        ts(0),
    );

    // A resting top-up fills one second before the boundary, inside the very
    // tick that settles it: accrual must not see that fill's `updated_at`.
    mark_and_quote(&setup, &mut service, BTC, 60_000, ts(0));
    let top_up = service
        .preview(
            Actor::Operator,
            limit_request(manual(), BTC, OrderSide::Buy, "0.1", "59000", "o-2"),
            ts(0),
        )
        .expect("preview");
    confirmed_order(&mut service, Actor::Operator, top_up.id, ts(0));
    service
        .pump(
            ts(0)
                .checked_add(SignedDuration::from_millis(50))
                .expect("accept"),
        )
        .expect("accept");
    service
        .on_trade(&TradePrint {
            symbol: BTC.to_owned(),
            price: price("59000"),
            qty: qty("1"),
            at: before,
        })
        .expect("tape");
    service.tick(boundary).expect("boundary tick");

    // Charged against the pre-fill 0.1: 0.1 × 60,000 × 10 bps = 6.00.
    assert_eq!(funding_amounts(&service, BTC), vec![dec("-6")]);
    // The fill was still applied, after the accrual.
    assert_eq!(
        position_qty(&service, &setup.account, BTC),
        Some(qty("0.2"))
    );

    // A micro-fill just after the boundary does not move the checkpoint ...
    market_fill(
        &setup,
        &mut service,
        BTC,
        60_000,
        OrderSide::Buy,
        "0.1",
        "o-3",
        after,
    );
    service
        .tick(
            after
                .checked_add(SignedDuration::from_millis(100))
                .expect("same-interval tick"),
        )
        .expect("same-interval tick");
    assert_eq!(funding_amounts(&service, BTC), vec![dec("-6")]);
    // ... and the next boundary is still charged for the whole position:
    // 0.3 × 60,000 × 10 bps = 18.00.
    service.tick(next).expect("next boundary");
    assert_eq!(funding_amounts(&service, BTC), vec![dec("-6"), dec("-18")]);
}

#[test]
fn p_funding_charges_three_periods_despite_fills_inside_every_interval() {
    let setup = Setup::new("p", &[BTC], permissive());
    let mut service = setup.open(None);
    let interval = SignedDuration::from_hours(8);
    let hours8 = 8 * 3_600_000;
    service.set_funding_model(ap_oms::FundingModel {
        interval,
        rate_bps: 10,
    });
    market_fill(
        &setup,
        &mut service,
        BTC,
        60_000,
        OrderSide::Buy,
        "0.1",
        "p-1",
        ts(0),
    );

    let mut expected = Vec::new();
    let mut position = dec("0.1");
    for period in 1..=3_i64 {
        service.tick(ts(hours8 * period)).expect("boundary tick");
        // 10 bps of 60,000 is 6.00 per 0.1 BTC per interval.
        expected.push(-(position * dec("60")));
        if period < 3 {
            // Two micro-fills a minute or two after each boundary, inside the
            // interval that follows it.
            market_fill(
                &setup,
                &mut service,
                BTC,
                60_000,
                OrderSide::Buy,
                "0.01",
                &format!("p-{period}-a"),
                ts(hours8 * period + 60_000),
            );
            market_fill(
                &setup,
                &mut service,
                BTC,
                60_000,
                OrderSide::Buy,
                "0.01",
                &format!("p-{period}-b"),
                ts(hours8 * period + 120_000),
            );
            position += dec("0.02");
        }
    }
    assert_eq!(
        funding_amounts(&service, BTC),
        expected,
        "one exact event per settled boundary"
    );
    assert_eq!(expected, vec![dec("-6"), dec("-7.2"), dec("-8.4")]);

    // A fill after the third boundary adds no fourth charge.
    market_fill(
        &setup,
        &mut service,
        BTC,
        60_000,
        OrderSide::Buy,
        "0.01",
        "p-3-a",
        ts(hours8 * 3 + 60_000),
    );
    service
        .tick(ts(hours8 * 3 + 120_000))
        .expect("same-interval tick");
    assert_eq!(funding_amounts(&service, BTC), expected);
}

#[test]
fn q_a_position_closed_inside_one_interval_accrues_nothing() {
    let setup = Setup::new("q", &[BTC], permissive());
    let mut service = setup.open(None);
    service.set_funding_model(ap_oms::FundingModel {
        interval: SignedDuration::from_hours(8),
        rate_bps: 10,
    });
    // Opened at 01:00 and closed at 02:00, both inside [00:00, 08:00).
    market_fill(
        &setup,
        &mut service,
        BTC,
        60_000,
        OrderSide::Buy,
        "0.1",
        "q-1",
        ts(3_600_000),
    );
    market_fill(
        &setup,
        &mut service,
        BTC,
        60_000,
        OrderSide::Sell,
        "0.1",
        "q-2",
        ts(7_200_000),
    );
    assert_eq!(position_qty(&service, &setup.account, BTC), None);
    service.tick(ts(8 * 3_600_000)).expect("next boundary");
    service
        .tick(ts(16 * 3_600_000))
        .expect("following boundary");
    assert!(
        funding_amounts(&service, BTC).is_empty(),
        "a position closed before the next boundary accrues nothing"
    );
}

#[test]
fn r_a_settled_funding_boundary_is_not_recharged_after_a_reopen() {
    let setup = Setup::new("r", &[BTC], permissive());
    let mut service = setup.open(None);
    let interval = SignedDuration::from_hours(8);
    let hours8 = 8 * 3_600_000;
    service.set_funding_model(ap_oms::FundingModel {
        interval,
        rate_bps: 10,
    });
    market_fill(
        &setup,
        &mut service,
        BTC,
        60_000,
        OrderSide::Buy,
        "0.1",
        "r-1",
        ts(0),
    );
    service.tick(ts(hours8)).expect("boundary tick");
    assert_eq!(funding_amounts(&service, BTC), vec![dec("-6")]);
    drop(service);

    let mut reopened = setup.open(None);
    assert!(
        matches!(reopened.restore_path(), RestorePath::Replay { .. }),
        "{:?}",
        reopened.restore_path()
    );
    // Funding models are configuration, not state: a reopened service needs
    // them set again. The checkpoint is rebuilt from the log's
    // FUNDING_ACCRUED entries (their settle instant floors to its boundary),
    // so the boundary that was already settled is not charged twice.
    reopened.set_funding_model(ap_oms::FundingModel {
        interval,
        rate_bps: 10,
    });
    reopened
        .tick(ts(hours8 + 60_000))
        .expect("same boundary after reopen");
    assert_eq!(funding_amounts(&reopened, BTC), vec![dec("-6")]);
    reopened
        .tick(ts(2 * hours8))
        .expect("next boundary after reopen");
    assert_eq!(
        funding_amounts(&reopened, BTC),
        vec![dec("-6"), dec("-6")],
        "the next boundary is charged once, and the settled one is not"
    );
}

#[test]
fn r_b_a_snapshot_restore_does_not_recharge_a_settled_boundary() {
    let setup = Setup::new("rb", &[BTC], permissive());
    // Snapshot after every event, so the settled funding event is only reachable
    // through the snapshot, not through a replayed tail.
    let mut service = setup.open(Some(1));
    let interval = SignedDuration::from_hours(8);
    let hours8 = 8 * 3_600_000;
    service.set_funding_model(ap_oms::FundingModel {
        interval,
        rate_bps: 10,
    });
    market_fill(
        &setup,
        &mut service,
        BTC,
        60_000,
        OrderSide::Buy,
        "0.1",
        "rb-1",
        ts(0),
    );
    service.tick(ts(hours8)).expect("boundary tick");
    assert_eq!(funding_amounts(&service, BTC), vec![dec("-6")]);
    drop(service);

    let mut reopened = setup.open(Some(1));
    assert!(
        matches!(reopened.restore_path(), RestorePath::Snapshot { .. }),
        "{:?}",
        reopened.restore_path()
    );
    reopened.set_funding_model(ap_oms::FundingModel {
        interval,
        rate_bps: 10,
    });
    reopened
        .tick(ts(hours8 + 60_000))
        .expect("same boundary after a snapshot restore");
    assert_eq!(
        funding_amounts(&reopened, BTC),
        vec![dec("-6")],
        "a settled boundary survives the snapshot restore"
    );
}

/// Previews and confirms a market buy at `ts(0)` and returns its order id.
fn order_at_base(service: &mut OmsService, client: &str) -> OrderId {
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", client),
            ts(0),
        )
        .expect("preview");
    let order_id = confirmed_order(service, Actor::Operator, intent.id, ts(0));
    service.pump(ts(0)).expect("pump");
    order_id
}

#[test]
fn s_order_ids_stay_strictly_increasing_across_a_store_reopen() {
    let setup = Setup::new("s", &[BTC], permissive());
    let mut service = setup.open(None);
    let before = [
        order_at_base(&mut service, "s-1"),
        order_at_base(&mut service, "s-2"),
    ];
    assert!(before[0] < before[1], "ids increase within one service");
    drop(service);

    let mut reopened = setup.open(None);
    assert!(
        matches!(reopened.restore_path(), RestorePath::Replay { .. }),
        "{:?}",
        reopened.restore_path()
    );
    // The new order is issued at the very instant every earlier id used, so
    // only a counter seeded from the store's head can keep the order strict.
    let after = order_at_base(&mut reopened, "s-3");
    let newest = before
        .iter()
        .copied()
        .max()
        .expect("ids before the restart");
    assert!(
        after > newest,
        "the post-restart order id {after} must exceed every earlier id, including {newest}"
    );
}

#[test]
fn t_order_ids_stay_strictly_increasing_across_a_snapshot_restore() {
    let setup = Setup::new("t", &[BTC], permissive());
    let mut service = setup.open(Some(2));
    let before = order_at_base(&mut service, "t-1");
    drop(service);

    let mut reopened = setup.open(Some(2));
    assert!(
        matches!(reopened.restore_path(), RestorePath::Snapshot { .. }),
        "{:?}",
        reopened.restore_path()
    );
    let after = order_at_base(&mut reopened, "t-2");
    assert!(
        after > before,
        "the post-restore order id {after} must exceed the earlier id {before}"
    );
}

// --- REM-T08a: the submitting book's position, worst-case limit pricing and
// the atomic preview commit --------------------------------------------------
//
// P0-2: the exemption a reduce-only order receives is decided by the position of
// the book that would take the risk, never by the account-wide net.
// P0-3: a limit-style order is risked at `max(limit_price, quote)`, and confirm
// re-applies the same rule to the quote as it is when the order is created.
// P0-11: `INTENT_CREATED` and its single outcome event are one append_batch, so
// neither can exist without the other and a refused batch writes nothing.

/// P0-2 end to end. Before REM-T08a the projection's account-wide sum decided
/// whether an order reduced: a flat bot's reduce-only sell was measured against
/// the manual book's long, passed, and opened a short in the bot's own book.
#[test]
fn a_reduce_only_order_from_a_flat_book_is_refused_when_another_book_holds_the_position() {
    let setup = Setup::new("p0-2", &[BTC], permissive());
    let mut service = setup.open(None);
    let entry = ts(0);
    // The manual book goes long 0.2 BTC at 60,000.
    let opened = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.2", "p02-1"),
            entry,
        )
        .expect("preview");
    assert!(
        opened.risk_evaluation.approved,
        "{:?}",
        opened.risk_evaluation
    );
    confirmed_order(&mut service, Actor::Operator, opened.id, entry);
    service.pump(ts(50)).expect("pump");
    // A close is valued against the position's mark, as in case G.
    service
        .update_mark(Actor::System, BTC, price("60000"), ts(50), ts(50))
        .expect("mark");

    // The bot's book is flat, though the account is long through the manual
    // book. Its reduce-only sell has nothing of its own to reduce.
    let flat = bot(31);
    let refused = service
        .preview(
            Actor::Bot(flat),
            reduce_only(market_request(
                BookId::Bot(flat),
                BTC,
                OrderSide::Sell,
                "0.1",
                "p02-2",
            )),
            ts(60),
        )
        .expect("the refusal is recorded in the returned intent");
    assert!(
        !refused.risk_evaluation.approved,
        "{:?}",
        refused.risk_evaluation
    );
    assert!(
        refused
            .risk_evaluation
            .blocked_reasons
            .iter()
            .any(|reason| reason.starts_with("REDUCE_ONLY_NO_POSITION")),
        "{:?}",
        refused.risk_evaluation
    );

    // The same order from the book that holds the position is approved, so the
    // refusal above is book scoping rather than a blanket refusal.
    let reduced = service
        .preview(
            Actor::Operator,
            reduce_only(market_request(
                manual(),
                BTC,
                OrderSide::Sell,
                "0.1",
                "p02-3",
            )),
            ts(60),
        )
        .expect("preview");
    assert!(
        reduced.risk_evaluation.approved,
        "{:?}",
        reduced.risk_evaluation
    );
}

/// P0-3. 0.4 BTC at the 60,000 mark is $24,000 and passes the $25,000 cap; at a
/// 100,000 limit the order can cost $40,000 and must not pass.
#[test]
fn a_buy_limit_above_market_is_risked_at_the_limit_price() {
    let setup = Setup::new("p0-3", &[BTC], tight_notional());
    let mut service = setup.open(None);
    let intent = service
        .preview(
            Actor::Operator,
            limit_request(manual(), BTC, OrderSide::Buy, "0.4", "100000", "p03-1"),
            ts(0),
        )
        .expect("preview");
    assert!(
        !intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    assert!(
        intent
            .risk_evaluation
            .blocked_reasons
            .iter()
            .any(|reason| reason.starts_with("MAX_ORDER_NOTIONAL")),
        "{:?}",
        intent.risk_evaluation
    );
    // The recorded intent agrees with the verdict it carries.
    assert_eq!(intent.reference_price, price("100000"));
    assert_eq!(intent.risk_evaluation.estimated_notional_usd, dec("40000"));
    assert_eq!(kinds(service.store()).last(), Some(&"INTENT_REJECTED"));
}

/// A buy's worst case is its limit, not the mark: the order cannot transact
/// above the limit, so a mark that runs away must not refuse it.
#[test]
fn a_resting_buy_below_the_mark_is_risked_at_its_limit() {
    let setup = Setup::new("p0-3c", &[BTC], tight_notional());
    let mut service = setup.open(None);
    // The mark is 60,000, but a bid at 50,000 can never pay more than 50,000:
    // 0.4 BTC risks $20,000 against the $25,000 cap. Charging it the mark
    // would refuse an order that cannot spend that much.
    let intent = service
        .preview(
            Actor::Operator,
            limit_request(manual(), BTC, OrderSide::Buy, "0.4", "50000", "p03c-1"),
            ts(0),
        )
        .expect("preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    assert_eq!(intent.reference_price, price("50000"));
    assert_eq!(intent.risk_evaluation.estimated_notional_usd, dec("20000"));

    // A mark that doubles does not change what the order can spend.
    setup
        .quotes
        .set_quote(quote(BTC, "PERPETUAL", 100_000, ts(1_000)));
    setup.quotes.set_book(book(BTC, 99_999, 100_000, ts(1_000)));
    let again = service
        .preview(
            Actor::Operator,
            limit_request(manual(), BTC, OrderSide::Buy, "0.4", "50000", "p03c-2"),
            ts(1_000),
        )
        .expect("preview");
    assert!(
        again.risk_evaluation.approved,
        "{:?}",
        again.risk_evaluation
    );
    assert_eq!(again.risk_evaluation.estimated_notional_usd, dec("20000"));
}

/// P0-3 at confirm: the same worst-case rule is applied to the quote as it is
/// when the order would be created, and a refusal creates nothing.
#[test]
fn a_confirm_refuses_when_the_quote_moves_past_the_caps() {
    let setup = Setup::new("p0-3b", &[BTC], tight_notional());
    let mut service = setup.open(None);
    // A market buy of 0.4 BTC at the 60,000 mark is $24,000, inside the
    // $25,000 cap. A market order has no limit to bound it, so the mark is
    // what confirm re-checks.
    let intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.4", "p03b-1"),
            ts(0),
        )
        .expect("preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );

    // The mark doubles before the confirmation: the order now risks $40,000
    // against the $25,000 cap.
    setup
        .quotes
        .set_quote(quote(BTC, "PERPETUAL", 100_000, ts(1_000)));
    setup.quotes.set_book(book(BTC, 99_999, 100_000, ts(1_000)));
    match service
        .confirm(Actor::Operator, intent.id, ts(1_000))
        .expect("confirm")
    {
        ConfirmOutcome::Rejected { reasons } => assert!(
            reasons
                .iter()
                .any(|reason| reason.starts_with("MAX_ORDER_NOTIONAL")),
            "{reasons:?}"
        ),
        other => panic!("expected a refusal, got {other:?}"),
    }
    service.pump(ts(1_050)).expect("pump");
    assert_eq!(kinds(service.store()).last(), Some(&"INTENT_REJECTED"));
    assert!(
        !kinds(service.store())
            .iter()
            .any(|kind| kind.starts_with("ORDER_")),
        "a refused confirmation creates no order"
    );
}

/// P0-3 fails closed: a limit order with no limit price is refused at preview
/// rather than risked at the mark.
#[test]
fn a_missing_limit_price_on_a_limit_order_is_refused() {
    let setup = Setup::new("p0-3c", &[BTC], permissive());
    let mut service = setup.open(None);
    let mut request = limit_request(manual(), BTC, OrderSide::Buy, "0.1", "50000", "p03c-1");
    request.limit_price = None;
    let refused = service.preview(Actor::Operator, request, ts(0));
    assert!(
        matches!(refused, Err(OmsError::InvalidOrder { .. })),
        "{refused:?}"
    );
    assert_eq!(
        kinds(service.store()),
        ["ACCOUNT_OPENED"],
        "a malformed limit order writes nothing"
    );
}

/// P0-11. `ap-store` exposes no failure injection point, so the crash atomicity
/// itself is a property of the single `append_batch` call; what this asserts is
/// everything that is observable: a refused batch writes no event, leaves no
/// intent, and does not burn the client order id.
#[test]
fn a_failed_preview_batch_leaves_no_intent_and_no_registered_client_order_id() {
    // ETH exists in the registry and the quote source but has no spec in the
    // projection, so the ledger refuses the batch (as in case K).
    let setup = Setup::new("p0-11", &[BTC], permissive());
    setup
        .quotes
        .set_quote(quote(ETH, "PERPETUAL", 3_000, ts(1_000)));
    setup.quotes.set_book(book(ETH, 2_999, 3_000, ts(1_000)));
    let mut service = setup.open(None);
    // Roll the day first, so the failed preview below is the only change.
    service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "p011-0"),
            ts(0),
        )
        .expect("the day must roll first");
    let head = service.store().head().expect("head");
    let intents = service
        .projection()
        .account(&setup.account)
        .expect("account")
        .ledger
        .intents
        .len();

    let failed = service.preview(
        Actor::Operator,
        market_request(manual(), ETH, OrderSide::Buy, "0.1", "p011-1"),
        ts(1_000),
    );
    assert!(matches!(failed, Err(OmsError::Ledger { .. })), "{failed:?}");
    assert_eq!(
        service.store().head().expect("head"),
        head,
        "a refused batch writes no event"
    );
    assert_eq!(
        service
            .projection()
            .account(&setup.account)
            .expect("account")
            .ledger
            .intents
            .len(),
        intents,
        "no intent survives a refused batch"
    );

    // The id was never registered: reusing it for another symbol is accepted,
    // where a registration left behind by the failed preview would be a
    // fingerprint conflict.
    let accepted = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "p011-1"),
            ts(1_100),
        )
        .expect("a failed preview must not reserve its client order id");
    assert_eq!(accepted.client_order_id, "p011-1");
    assert!(
        accepted.risk_evaluation.approved,
        "{:?}",
        accepted.risk_evaluation
    );
}

/// P0-3 both ways: what preview records as the reference price is what confirm
/// risks and what the resting order carries.
#[test]
fn preview_and_confirm_agree_on_the_reference_price_for_a_limit_order() {
    let setup = Setup::new("p0-3d", &[BTC], tight_notional());
    let mut service = setup.open(None);
    // 0.2 BTC at a 100,000 limit is $20,000; at the 60,000 mark it is $12,000.
    let intent = service
        .preview(
            Actor::Operator,
            limit_request(manual(), BTC, OrderSide::Buy, "0.2", "100000", "p03d-1"),
            ts(0),
        )
        .expect("preview");
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    assert_eq!(intent.reference_price, price("100000"));
    assert_eq!(intent.risk_evaluation.estimated_notional_usd, dec("20000"));

    confirmed_order(&mut service, Actor::Operator, intent.id, ts(0));
    let submitted = events(service.store())
        .into_iter()
        .find_map(|stored| match stored.event {
            LedgerEvent::OrderSubmitted { order, .. } => Some(*order),
            _ => None,
        })
        .expect("the order is submitted");
    assert_eq!(submitted.requested_price, price("100000"));
    assert_eq!(submitted.qty, qty("0.2"));
}

/// A budget with generous limits except for the fields this test sets.
fn test_budget(max_orders_per_day: u32, max_loss_usd: &str) -> Budget {
    Budget {
        max_order_notional: Money::parse("1000000", Currency::Usd).expect("money"),
        max_orders_per_day,
        max_loss_per_day: Money::parse(max_loss_usd, Currency::Usd).expect("money"),
        expires_at: None,
    }
}

/// Writes an operator entry at `at` into the setup's store while no service
/// is open, mirroring the fixture pattern used by the existing budget cases.
fn append_operator_entry(setup: &Setup, at: Timestamp, event: LedgerEvent) {
    let mut store = setup.db.open();
    let entry = LedgerEntry {
        at,
        actor: Actor::Operator,
        caller_client: None,
        account: setup.account,
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event,
    };
    store.append(&entry).expect("append fixture entry");
}

#[test]
fn budget_usage_scopes_bot_daily_loss_to_the_bots_own_book() {
    // T-02: a drawdown on one bot's book must exhaust only that bot's daily
    // loss budget. Before the fix, budget_usage measured account-wide loss, so
    // bot A's loss silently blocked bot B's unrelated book.
    let setup = Setup::new("t02-loss", &[BTC], permissive());
    let first = bot(31);
    let second = bot(32);
    drop(setup.open(None));
    for (index, owner) in [first, second].into_iter().enumerate() {
        let offset = i64::try_from(index).expect("small") * 10 + 1;
        append_operator_entry(
            &setup,
            ts(offset),
            LedgerEvent::CashDeposited {
                book: BookId::Bot(owner),
                amount: Money::parse("100000", Currency::Usd).expect("money"),
            },
        );
        append_operator_entry(
            &setup,
            ts(offset + 1),
            LedgerEvent::BudgetSet {
                subject: BudgetSubject::Bot(owner),
                budget: Some(test_budget(100, "100")),
            },
        );
    }
    let mut service = setup.open(None);
    let intent = service
        .preview(
            Actor::Bot(first),
            market_request(BookId::Bot(first), BTC, OrderSide::Buy, "1", "t02-open"),
            ts(100),
        )
        .expect("first bot may open");
    assert!(
        intent.risk_evaluation.approved,
        "opening order must pass: {:?}",
        intent.risk_evaluation
    );
    confirmed_order(&mut service, Actor::Bot(first), intent.id, ts(100));
    service.pump(ts(150)).expect("pump the fill");
    service
        .update_mark(Actor::System, BTC, price("58000"), ts(160), ts(160))
        .expect("mark the drawdown");
    setup
        .quotes
        .set_quote(quote(BTC, "PERPETUAL", 58_000, ts(160)));
    setup.quotes.set_book(book(BTC, 57_999, 58_000, ts(160)));

    let blocked = service
        .preview(
            Actor::Bot(first),
            market_request(
                BookId::Bot(first),
                BTC,
                OrderSide::Buy,
                "0.1",
                "t02-first-again",
            ),
            ts(170),
        )
        .expect("the refusal is recorded in the returned intent");
    assert!(
        !blocked.risk_evaluation.approved,
        "the bot whose book lost more than $100 must be blocked"
    );
    assert!(
        blocked
            .risk_evaluation
            .blocked_reasons
            .iter()
            .any(|reason| reason.starts_with("BUDGET_LOSS_PER_DAY")),
        "expected the budget loss rule: {:?}",
        blocked.risk_evaluation
    );

    let allowed = service
        .preview(
            Actor::Bot(second),
            market_request(
                BookId::Bot(second),
                BTC,
                OrderSide::Buy,
                "0.1",
                "t02-second",
            ),
            ts(170),
        )
        .expect("the second bot's preview is recorded");
    assert!(
        allowed.risk_evaluation.approved,
        "the second bot's own book has no loss and must not inherit the first bot's drawdown: {:?}",
        allowed.risk_evaluation
    );
}

#[test]
fn budget_usage_counts_orders_for_the_proposing_agent_not_every_order() {
    // T-02: an agent's order-count budget follows the agent's own proposals,
    // not every order in the account. An operator order must not consume it,
    // while an agent proposal confirmed by the operator must.
    let setup = Setup::new("t02-agent", &[BTC], permissive());
    let [agent, _, _] = proposers();
    let Actor::Agent(agent_id) = agent else {
        panic!("the first proposer is an agent");
    };
    drop(setup.open(None));
    append_operator_entry(
        &setup,
        ts(1),
        LedgerEvent::BudgetSet {
            subject: BudgetSubject::Agent(agent_id),
            budget: Some(test_budget(1, "1000000")),
        },
    );
    let mut service = setup.open(None);

    // An operator order today: it must not spend the agent's one-order budget.
    let operator_intent = service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "t02-operator"),
            ts(10),
        )
        .expect("operator preview");
    confirmed_order(&mut service, Actor::Operator, operator_intent.id, ts(10));
    service.pump(ts(20)).expect("operator fill");

    let proposal = service
        .preview(
            agent,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "t02-agent-first"),
            ts(30),
        )
        .expect("agent proposal");
    assert!(
        proposal.risk_evaluation.approved,
        "the agent still has its one order today: {:?}",
        proposal.risk_evaluation
    );
    service
        .approve(Actor::Operator, proposal.id, ts(40))
        .expect("approve the agent proposal");
    confirmed_order(&mut service, Actor::Operator, proposal.id, ts(50));
    service.pump(ts(60)).expect("agent proposal fill");

    let second = service
        .preview(
            agent,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "t02-agent-second"),
            ts(70),
        )
        .expect("the refusal is recorded in the returned intent");
    assert!(
        !second.risk_evaluation.approved,
        "the operator-confirmed order was the agent's one order today"
    );
    assert!(
        second
            .risk_evaluation
            .blocked_reasons
            .iter()
            .any(|reason| reason.starts_with("BUDGET_ORDERS_PER_DAY")),
        "expected the budget order-count rule: {:?}",
        second.risk_evaluation
    );
}

#[test]
fn budget_usage_excludes_cash_flows_from_a_bots_daily_loss() {
    // T-02: a withdrawal is not a trading loss. With the per-book day
    // baseline, the equity drop from moving cash out is offset by the drop in
    // the book's contributions, so the bot's loss budget stays unspent.
    let setup = Setup::new("t02-flow", &[BTC], permissive());
    let owner = bot(33);
    drop(setup.open(None));
    append_operator_entry(
        &setup,
        ts(1),
        LedgerEvent::CashDeposited {
            book: BookId::Bot(owner),
            amount: Money::parse("100000", Currency::Usd).expect("money"),
        },
    );
    append_operator_entry(
        &setup,
        ts(2),
        LedgerEvent::BudgetSet {
            subject: BudgetSubject::Bot(owner),
            budget: Some(test_budget(100, "100")),
        },
    );
    let mut service = setup.open(None);
    // Roll the day with the bot's $100,000 baseline in place.
    service
        .preview(
            Actor::Operator,
            market_request(manual(), BTC, OrderSide::Buy, "0.1", "t02-roll"),
            ts(10),
        )
        .expect("roll the day");
    drop(service);
    append_operator_entry(
        &setup,
        ts(20),
        LedgerEvent::CashWithdrawn {
            book: BookId::Bot(owner),
            amount: Money::parse("50000", Currency::Usd).expect("money"),
        },
    );
    let mut service = setup.open(None);
    let intent = service
        .preview(
            Actor::Bot(owner),
            market_request(
                BookId::Bot(owner),
                BTC,
                OrderSide::Buy,
                "0.1",
                "t02-after-withdrawal",
            ),
            ts(30),
        )
        .expect("the withdrawal is not a loss");
    assert!(
        intent.risk_evaluation.approved,
        "a $50,000 withdrawal must not exhaust a $100 loss budget: {:?}",
        intent.risk_evaluation
    );
}

mod budget_randomized {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(12))]
        #[test]
        fn budget_usage_randomized_sequence_stays_exact_for_each_bot_book(
            ops in prop::collection::vec((any::<bool>(), 52_000i64..68_000i64), 1..14),
        ) {
            let setup = Setup::new("t02-random", &[BTC], permissive());
            let first = bot(41);
            let second = bot(42);
            let owners = [first, second];
            drop(setup.open(None));
            for (index, owner) in owners.into_iter().enumerate() {
                let offset = i64::try_from(index).expect("small") * 10 + 1;
                append_operator_entry(
                    &setup,
                    ts(offset),
                    LedgerEvent::CashDeposited {
                        book: BookId::Bot(owner),
                        amount: Money::parse("100000", Currency::Usd).expect("money"),
                    },
                );
                append_operator_entry(
                    &setup,
                    ts(offset + 1),
                    LedgerEvent::BudgetSet {
                        subject: BudgetSubject::Bot(owner),
                        budget: Some(test_budget(1000, "500")),
                    },
                );
            }
            let mut service = setup.open(None);
            let mut baseline: BTreeMap<BotId, (Decimal, Decimal)> = BTreeMap::new();
            let limit = Decimal::from(500);

            for (step, (use_second, mark)) in ops.into_iter().enumerate() {
                let owner = if use_second { second } else { first };
                let book_id = BookId::Bot(owner);
                let now = ts(1_000 + i64::try_from(step).expect("small") * 100);
                service
                    .update_mark(
                        Actor::System,
                        BTC,
                        price(&mark.to_string()),
                        now,
                        now,
                    )
                    .expect("mark update");
                if step == 0 {
                    // The first preview rolls the day; snapshot the baseline
                    // before the first fill so the expected loss is independent
                    // of the projection's own baseline storage.
                    let probe = service
                        .preview(
                            Actor::Bot(owner),
                            market_request(book_id, BTC, OrderSide::Buy, "0.01", "t02-r0"),
                            now,
                        )
                        .expect("first preview");
                    prop_assert!(probe.risk_evaluation.approved);
                    let valuation = service
                        .projection()
                        .valuation(&setup.account)
                        .expect("valuation");
                    for owner in owners {
                        let value = valuation
                            .books
                            .get(&BookId::Bot(owner))
                            .expect("funded book is valued");
                        baseline.insert(owner, (value.equity, value.contributions));
                    }
                    let order = confirmed_order(&mut service, Actor::Bot(owner), probe.id, now);
                    let _ = order;
                    service.pump(now).expect("first fill");
                    continue;
                }
                let valuation = service
                    .projection()
                    .valuation(&setup.account)
                    .expect("valuation");
                let value = valuation.books.get(&book_id).expect("book is valued");
                let Some((start_equity, start_contributions)) = baseline.get(&owner) else {
                    prop_assert!(false, "baseline was captured for both bots");
                    unreachable!()
                };
                let pnl = (value.equity - *start_equity)
                    - (value.contributions - *start_contributions);
                let loss = (-pnl).max(Decimal::ZERO);
                let expected_block = loss >= limit;
                let intent = service
                    .preview(
                        Actor::Bot(owner),
                        market_request(
                            book_id,
                            BTC,
                            OrderSide::Buy,
                            "0.01",
                            &format!("t02-r{step}"),
                        ),
                        now,
                    )
                    .expect("random step preview");
                prop_assert_eq!(
                    intent.risk_evaluation.approved,
                    !expected_block,
                    "step {} loss {} reasons {:?}",
                    step,
                    loss,
                    intent.risk_evaluation.blocked_reasons
                );
                if expected_block {
                    prop_assert!(
                        intent
                            .risk_evaluation
                            .blocked_reasons
                            .iter()
                            .any(|reason| reason.starts_with("BUDGET_LOSS_PER_DAY"))
                    );
                } else {
                    confirmed_order(&mut service, Actor::Bot(owner), intent.id, now);
                    service.pump(now).expect("random step fill");
                }
            }
        }
    }
}

#[test]
fn service_records_the_caller_client_in_the_chain_schema_v3() {
    let setup = Setup::new("caller-client", &[BTC], permissive());
    let mut service = setup.open(None);
    let before = service.store().len().unwrap();
    service.set_caller_client(Some("app"));
    assert_eq!(service.caller_client(), Some("app"));
    service
        .update_mark(Actor::System, BTC, price("60000"), ts(1_000), ts(1_000))
        .expect("mark");
    let entries = events(service.store());
    assert!(entries.len() > usize::try_from(before).unwrap());
    for entry in &entries[usize::try_from(before).unwrap()..] {
        assert_eq!(entry.caller_client.as_deref(), Some("app"), "{entry:?}");
    }
    assert!(service.store().verify().unwrap().is_intact());

    service.set_caller_client(Some("mcp:research-agent"));
    service
        .update_mark(Actor::System, BTC, price("60001"), ts(2_000), ts(2_000))
        .expect("mark");
    let last = events(service.store()).pop().unwrap();
    assert_eq!(last.caller_client.as_deref(), Some("mcp:research-agent"));
    assert!(service.store().verify().unwrap().is_intact());
}
