//! The engine against the real OMS, a real SQLite store and a scripted market.
//!
//! These cases are the E06 contract: a created bot is inert, the lifecycle is
//! the table's, a restored registry resumes, a rising market closes bars that
//! reach a running bot exactly once, and a paused bot trades nothing.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::items_after_statements
)]

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use ap_core::enums::{Actor, OrderSide, Timeframe};
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::BookId as LedgerBook;
use ap_core::types::{MarketQuote, RiskPolicy};
use ap_core::{AccountId, BotId};
use ap_engine::{BotControl, BotSpec, Engine, EngineError, Executed, PersistedBot, RegistryFile};
use ap_oms::{L2Book, Level, OmsConfig, OmsService, PaperVenue, QuoteError, QuoteSource};
use ap_store::EventStore;
use ap_store::projection::InstrumentSpec;
use ap_strategy::StrategyId;
use jiff::Timestamp;
use serde_json::json;

const SYMBOL: &str = "BTC/USD";
const BASE_MS: i64 = 1_767_225_600_000;
const MINUTE: i64 = 60_000;

fn ts(offset_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(BASE_MS + offset_ms).expect("instant")
}

fn price(text: &str) -> ap_core::money::Price {
    text.parse().expect("price")
}

fn qty(text: &str) -> ap_core::money::Qty {
    text.parse().expect("qty")
}

fn account() -> AccountId {
    AccountId::from_parts(1, 1).expect("account id")
}

fn bot_id(n: u128) -> BotId {
    BotId::from_parts(9, n).expect("bot id")
}

fn spec(id: BotId) -> BotSpec {
    let mut spec = BotSpec::new(
        id,
        format!("engine test {id}"),
        SYMBOL,
        Timeframe::M1,
        StrategyId::from_str("ema_crossover").expect("strategy"),
        qty("0.01"),
    );
    spec.window_bars = 64;
    spec
}

fn quote(at: Timestamp) -> MarketQuote {
    serde_json::from_value(json!({
        "ask": 60_001,
        "assetClass": "CRYPTO",
        "bid": 59_999,
        "change24h": 0,
        "changePct24h": 0.0,
        "dataQualityScore": 99,
        "exchange": "Hyperliquid",
        "instrumentType": "SPOT",
        "latencyMs": 1,
        "name": SYMBOL,
        "prevClose": 60_000,
        "price": 60_000,
        "provider": "HYPERLIQUID",
        "receivedAt": at.as_millisecond(),
        "sessionState": "OPEN_24_7",
        "status": "LIVE",
        "symbol": SYMBOL,
        "timestamp": at.as_millisecond(),
        "tradableInPaper": true
    }))
    .expect("quote")
}

fn book(at: Timestamp) -> L2Book {
    L2Book {
        symbol: SYMBOL.to_owned(),
        bids: vec![Level {
            price: price("59999"),
            qty: qty("1000"),
        }],
        asks: vec![Level {
            price: price("60001"),
            qty: qty("1000"),
        }],
        at,
    }
}

#[derive(Debug)]
struct StaticMarket {
    quote: MarketQuote,
    book: L2Book,
}

impl QuoteSource for StaticMarket {
    fn quote(&self, symbol: &str) -> Result<Option<MarketQuote>, QuoteError> {
        Ok((symbol == self.quote.symbol).then(|| self.quote.clone()))
    }

    fn book(&self, symbol: &str) -> Result<Option<L2Book>, QuoteError> {
        Ok((symbol == self.book.symbol).then(|| self.book.clone()))
    }
}

struct TempDb {
    path: PathBuf,
}

impl TempDb {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ap-engine-engine-{tag}-{}-{seq}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        Self { path }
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

fn oms(tag: &str) -> (OmsService, TempDb) {
    let registry = InstrumentRegistry::load().expect("registry");
    let specs = vec![
        InstrumentSpec::from_instrument(registry.get(SYMBOL).expect("instrument")).expect("spec"),
    ];
    let policy = RiskPolicy {
        allow_shorting: true,
        max_position_concentration_pct: 100.0,
        ..RiskPolicy::default()
    };
    let db = TempDb::new(tag);
    let service = OmsService::open(
        EventStore::open(&db.path).expect("open store"),
        specs,
        registry,
        policy,
        PaperVenue::default(),
        std::sync::Arc::new(StaticMarket {
            quote: quote(ts(0)),
            book: book(ts(0)),
        }),
        OmsConfig::new(account(), "UTC", None),
    )
    .expect("open service");
    (service, db)
}

/// Feeds `count` one-minute marks along `shape` and returns every bar that
/// closed, oldest first.
fn pump(engine: &mut Engine, count: i64, shape: fn(i64) -> i64) -> Vec<ap_engine::BarClose> {
    let mut closed = Vec::new();
    for i in 0..count {
        let now = ts(i * MINUTE + 10);
        let px = price(&format!("{}", shape(i)));
        closed.extend(engine.observe_mark(SYMBOL, px, now));
        closed.extend(engine.close_due(now));
    }
    closed
}

/// A market that only rises: both averages rise, no golden cross.
fn rising(i: i64) -> i64 {
    100 + i
}

/// A market that falls for an hour and then rises: one golden cross.
fn v_shape(i: i64) -> i64 {
    if i < 60 { 140 - i } else { 80 + (i - 60) }
}

#[test]
fn a_created_bot_is_inert() {
    let mut engine = Engine::new();
    let record = engine.create(spec(bot_id(1))).expect("create");
    assert_eq!(record.state(), ap_engine::BotState::Created);
    let status = engine.status();
    assert_eq!((status.total, status.created, status.running), (1, 1, 0));

    let (mut oms, _db) = oms("inert");
    let closed = pump(&mut engine, 90, rising);
    assert!(!closed.is_empty());
    let mut outcomes = 0;
    for bar in &closed {
        outcomes += engine.on_bar(bar, &mut oms, ts(0)).len();
    }
    assert_eq!(outcomes, 0, "a created bot evaluates nothing");
    assert_eq!(
        engine.info(bot_id(1)).expect("info").state(),
        ap_engine::BotState::Created
    );
}

#[test]
fn duplicates_and_unknown_ids_are_refused() {
    let mut engine = Engine::new();
    engine.create(spec(bot_id(1))).expect("create");
    let error = engine.create(spec(bot_id(1))).expect_err("duplicate");
    assert!(matches!(error, EngineError::DuplicateBot { .. }));
    let error = engine
        .control(bot_id(9), &BotControl::Start)
        .expect_err("unknown");
    assert!(matches!(error, EngineError::UnknownBot { .. }));
}

#[test]
fn the_lifecycle_is_the_table() {
    let mut engine = Engine::new();
    engine.create(spec(bot_id(1))).expect("create");
    let error = engine
        .control(bot_id(1), &BotControl::Pause)
        .expect_err("pause before start");
    assert!(matches!(error, EngineError::Transition(_)));

    engine
        .control(bot_id(1), &BotControl::Start)
        .expect("start");
    assert_eq!(engine.status().running, 1);
    engine
        .control(bot_id(1), &BotControl::Pause)
        .expect("pause");
    assert_eq!(engine.status().paused, 1);
    engine
        .control(bot_id(1), &BotControl::Resume)
        .expect("resume");
    assert_eq!(engine.status().running, 1);
    engine.control(bot_id(1), &BotControl::Stop).expect("stop");
    let status = engine.status();
    assert_eq!(
        (status.stopped, status.running, status.series.len()),
        (1, 0, 0)
    );
}

#[test]
fn stopping_a_bot_leaves_the_series_of_the_others_alone() {
    let mut engine = Engine::new();
    for n in [1, 2, 3] {
        engine.create(spec(bot_id(n))).expect("create");
        engine
            .control(bot_id(n), &BotControl::Start)
            .expect("start");
    }
    pump(&mut engine, 5, rising);
    let bars_after = |engine: &mut Engine, from: i64| {
        (from..from + 5)
            .flat_map(|i| {
                let now = ts(i * MINUTE + 10);
                engine.observe_mark(SYMBOL, price(&rising(i).to_string()), now)
            })
            .count()
    };

    engine
        .control(bot_id(1), &BotControl::Stop)
        .expect("stop one");
    assert!(
        bars_after(&mut engine, 5) > 0,
        "bot 2 is running on a series that no longer closes bars"
    );
    // A halted bot comes back, so it still needs its series.
    let reason = "test".to_owned();
    engine
        .control(bot_id(2), &BotControl::Halt { reason })
        .expect("halt");
    engine
        .control(bot_id(3), &BotControl::Stop)
        .expect("stop the last running one");
    assert!(bars_after(&mut engine, 10) > 0);

    // Once nobody needs it, the series goes.
    assert_eq!(engine.control_all(&BotControl::Stop), vec![bot_id(2)]);
    assert_eq!(engine.status().series.len(), 0);
    assert_eq!(bars_after(&mut engine, 15), 0);
}

#[test]
fn engine_pause_skips_the_bots_the_table_refuses() {
    let mut engine = Engine::new();
    engine.create(spec(bot_id(1))).expect("create");
    engine.create(spec(bot_id(2))).expect("create");
    engine
        .control(bot_id(1), &BotControl::Start)
        .expect("start");

    let changed = engine.control_all(&BotControl::Pause);
    assert_eq!(
        changed,
        vec![bot_id(1)],
        "the created bot has no pause edge"
    );
    assert_eq!(
        engine.info(bot_id(1)).expect("info").state(),
        ap_engine::BotState::Paused
    );
    assert_eq!(
        engine.info(bot_id(2)).expect("info").state(),
        ap_engine::BotState::Created
    );
}

#[test]
fn a_rising_market_closes_bars_and_the_bot_trades_once() {
    let mut engine = Engine::new();
    engine.create(spec(bot_id(1))).expect("create");
    engine
        .control(bot_id(1), &BotControl::Start)
        .expect("start");
    let (mut oms, _db) = oms("rising");

    let closed = pump(&mut engine, 160, v_shape);
    assert!(
        closed.len() >= 140,
        "one bar per minute, got {}",
        closed.len()
    );
    // No bar is ever the forming one: every bar opened strictly before the
    // newest mark, and they are strictly increasing.
    for pair in closed.windows(2) {
        assert!(pair[0].candle.time < pair[1].candle.time);
    }

    let mut submitted = Vec::new();
    let mut outcomes = 0;
    for bar in &closed {
        let results = engine.on_bar(bar, &mut oms, ts(0));
        outcomes += results.len();
        for result in results {
            if let Ok(Executed::Submitted { order, .. }) = result.executed {
                submitted.push(order);
            }
        }
    }
    assert!(outcomes >= 100, "every closed bar was evaluated");
    assert_eq!(submitted.len(), 1, "one golden cross, one order");

    let state = oms.projection().account(&account()).expect("account");
    let order = state.ledger.orders.get(&submitted[0]).expect("order");
    assert_eq!(order.side, OrderSide::Buy);
    assert_eq!(order.qty, qty("0.01"));

    let writes: Vec<Actor> = oms
        .store()
        .tail(256)
        .expect("tail")
        .into_iter()
        .filter(|event| event.entry.actor == Actor::Bot(bot_id(1)))
        .map(|event| event.entry.actor)
        .collect();
    assert!(!writes.is_empty(), "the order carries the bot as its actor");
    assert_eq!(order.book, LedgerBook::Bot(bot_id(1)));
}

#[test]
fn a_paused_bot_trades_nothing() {
    let mut engine = Engine::new();
    engine.create(spec(bot_id(1))).expect("create");
    engine
        .control(bot_id(1), &BotControl::Start)
        .expect("start");
    engine
        .control(bot_id(1), &BotControl::Pause)
        .expect("pause");
    let (mut oms, _db) = oms("paused");

    let closed = pump(&mut engine, 120, rising);
    let mut outcomes = 0;
    for bar in &closed {
        outcomes += engine.on_bar(bar, &mut oms, ts(0)).len();
    }
    assert_eq!(outcomes, 0);
    assert_eq!(
        oms.projection()
            .account(&account())
            .expect("account")
            .ledger
            .orders
            .len(),
        0
    );
}

#[test]
fn a_restored_registry_resumes_and_keeps_its_windows_empty() {
    let mut engine = Engine::new();
    engine.create(spec(bot_id(1))).expect("create");
    engine.create(spec(bot_id(2))).expect("create");
    engine
        .control(bot_id(1), &BotControl::Start)
        .expect("start");
    engine
        .control(
            bot_id(2),
            &BotControl::Halt {
                reason: "operator".to_owned(),
            },
        )
        .expect_err("halt before start");

    let snapshot = engine.snapshot();
    assert_eq!(snapshot.len(), 2);

    let mut restored = Engine::new();
    let ids = restored.restore(snapshot.clone()).expect("restore");
    assert_eq!(ids, vec![bot_id(1), bot_id(2)]);
    let status = restored.status();
    assert_eq!((status.running, status.created), (1, 1));
    assert_eq!(restored.list().len(), 2);

    // The window is rebuilt by the next bars, not persisted.
    let (mut oms, _db) = oms("restore");
    let closed = pump(&mut restored, 40, rising);
    assert!(!closed.is_empty());
    let outcomes: usize = closed
        .iter()
        .map(|bar| restored.on_bar(bar, &mut oms, ts(0)).len())
        .sum();
    assert!(
        outcomes > 0,
        "a resumed running bot evaluates the bars it sees"
    );
}

/// F06: the daemon saves this before the change takes effect, so it has to be
/// exactly what the change leads to.
#[test]
fn what_a_change_leads_to_is_known_before_it_is_made() {
    let mut engine = Engine::new();
    let expected = engine.after_create(&spec(bot_id(1))).expect("a new bot");
    assert!(engine.list().is_empty(), "nothing was created yet");
    engine.create(spec(bot_id(1))).expect("create");
    assert_eq!(engine.snapshot(), expected);
    engine.create(spec(bot_id(2))).expect("create");
    engine.create(spec(bot_id(3))).expect("create");

    let halt = BotControl::Halt {
        reason: "a drill".to_owned(),
    };
    for control in [
        BotControl::Start,
        BotControl::Pause,
        BotControl::Resume,
        halt,
        BotControl::ClearHalt,
        BotControl::Stop,
    ] {
        let before = engine.snapshot();
        let expected = engine.after(bot_id(2), &control).expect("accepted");
        assert_ne!(expected, before, "{control}");
        assert_eq!(engine.snapshot(), before, "{control} is only asked about");
        engine.control(bot_id(2), &control).expect("accepted");
        assert_eq!(engine.snapshot(), expected, "{control}");
        // Every bot at once, of which some refuse it.
        let expected = engine.after_all(&control);
        engine.control_all(&control);
        assert_eq!(engine.snapshot(), expected, "{control} for all");
    }

    // What would be refused is refused here too, in the same words.
    let before = engine.snapshot();
    for (id, control) in [
        (bot_id(2), BotControl::Start),
        (bot_id(9), BotControl::Start),
    ] {
        let asked = engine.after(id, &control).expect_err("refused");
        assert_eq!(asked, engine.control(id, &control).expect_err("refused"));
    }
    let candidate = StrategyId::from_str("macd_momentum").expect("strategy");
    let mut same_shadows = spec(bot_id(4));
    same_shadows.shadow = vec![ap_engine::ShadowStrategy::BuiltIn(candidate); 2];
    let mut no_window = spec(bot_id(4));
    no_window.window_bars = 0;
    for refused in [spec(bot_id(1)), same_shadows, no_window] {
        let asked = engine.after_create(&refused).expect_err("refused");
        assert_eq!(asked, engine.create(refused).expect_err("refused"));
    }
    assert_eq!(engine.snapshot(), before);
}

#[test]
fn the_registry_file_saves_and_loads_the_snapshot() {
    let mut engine = Engine::new();
    engine.create(spec(bot_id(1))).expect("create");
    engine
        .control(bot_id(1), &BotControl::Start)
        .expect("start");

    let path = std::env::temp_dir().join(format!(
        "ap-engine-registry-snapshot-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let file = RegistryFile::new(&path);
    file.save(&engine.snapshot()).expect("save");
    let loaded: Vec<PersistedBot> = file.load().expect("load");
    assert_eq!(loaded, engine.snapshot());
    let _ = std::fs::remove_file(path);
}
