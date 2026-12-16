//! The bot-to-OMS bridge against the real service, a real SQLite store and a
//! scripted quote source.
//!
//! These cases are the E04 contract: a Buy or Sell becomes an intent and an
//! order as `Actor::Bot`, a Hold leaves no trace, replaying a bar is
//! idempotent, risk blocks the order without one being written, and a bot that
//! is not running trades nothing.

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
use ap_core::ledger::BookId;
use ap_core::types::{MarketQuote, RiskPolicy};
use ap_core::{AccountId, BotId};
use ap_engine::{
    BarClose, BotControl, BotDecision, BotRecord, BotRunner, BotSpec, Executed, execute,
};
use ap_oms::{L2Book, Level, OmsConfig, OmsService, PaperVenue, QuoteError, QuoteSource};
use ap_store::EventStore;
use ap_store::projection::{InstrumentSpec, ProjectionError};
use ap_strategy::{StrategyId, StrategySignal};
use jiff::Timestamp;
use serde_json::json;

const SYMBOL: &str = "BTC/USD";
const BASE_MS: i64 = 1_767_225_600_000;

fn ts(offset_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(BASE_MS + offset_ms).expect("instant")
}

fn bot_id() -> BotId {
    BotId::from_parts(9, 5).expect("bot id")
}

fn account() -> AccountId {
    AccountId::from_parts(1, 1).expect("account id")
}

fn price(text: &str) -> ap_core::money::Price {
    text.parse().expect("price")
}

fn qty(text: &str) -> ap_core::money::Qty {
    text.parse().expect("qty")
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

/// One fixed market.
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

/// A store file that deletes itself.
struct TempDb {
    path: PathBuf,
}

impl TempDb {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ap-engine-bridge-{tag}-{}-{seq}.db",
            std::process::id()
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

struct Harness {
    db: TempDb,
    registry: InstrumentRegistry,
    specs: Vec<InstrumentSpec>,
    policy: RiskPolicy,
}

impl Harness {
    fn new(tag: &str, policy: RiskPolicy) -> Self {
        let registry = InstrumentRegistry::load().expect("registry");
        let specs = vec![
            InstrumentSpec::from_instrument(registry.get(SYMBOL).expect("instrument"))
                .expect("spec"),
        ];
        Self {
            db: TempDb::new(tag),
            registry,
            specs,
            policy,
        }
    }

    fn open(&self) -> OmsService {
        OmsService::open(
            self.db.open(),
            self.specs.clone(),
            self.registry.clone(),
            self.policy.clone(),
            PaperVenue::default(),
            std::sync::Arc::new(StaticMarket {
                quote: quote(ts(0)),
                book: book(ts(0)),
            }),
            OmsConfig::new(account(), "UTC", None),
        )
        .expect("open service")
    }
}

fn permissive() -> RiskPolicy {
    RiskPolicy {
        allow_shorting: true,
        max_position_concentration_pct: 100.0,
        ..RiskPolicy::default()
    }
}

fn spec() -> BotSpec {
    BotSpec::new(
        bot_id(),
        "bridge test",
        SYMBOL,
        Timeframe::M5,
        StrategyId::from_str("ema_crossover").expect("strategy"),
        qty("0.01"),
    )
}

fn runner() -> BotRunner {
    BotRunner::new(BotRecord::new(spec()).expect("record"))
}

fn decision(signal: StrategySignal) -> BotDecision {
    BotDecision {
        bot: bot_id(),
        strategy: StrategyId::from_str("ema_crossover").expect("strategy"),
        symbol: SYMBOL.to_owned(),
        timeframe: Timeframe::M5,
        bar_time: ts(0),
        signal,
        close: price("60000"),
        atr: None,
    }
}

fn event_count(oms: &OmsService) -> u64 {
    oms.store().len().expect("len")
}

#[test]
fn a_buy_becomes_an_order_as_the_bot() {
    let harness = Harness::new("buy", permissive());
    let mut oms = harness.open();
    let mut runner = runner();
    runner.apply(&BotControl::Start).expect("start");
    let start = event_count(&oms);

    let outcome =
        execute(&mut oms, &runner, &decision(StrategySignal::Buy), ts(0)).expect("execute");
    let Executed::Submitted { intent, order } = outcome else {
        panic!("expected a submitted order, got {outcome:?}");
    };

    let account_state = oms.projection().account(&account()).expect("account");
    assert_eq!(account_state.ledger.orders.len(), 1);
    let order_state = account_state.ledger.orders.get(&order).expect("order");
    assert_eq!(order_state.book, BookId::Bot(bot_id()));
    assert_eq!(order_state.side, OrderSide::Buy);
    assert_eq!(order_state.qty, qty("0.01"));
    assert_eq!(order_state.intent_id, intent);
    let intent_state = account_state.ledger.intents.get(&intent).expect("intent");
    assert_eq!(
        intent_state.phase,
        ap_store::projection::IntentPhase::Confirmed
    );
    assert_eq!(intent_state.order_id, Some(order));

    // Every write this execution produced carries the bot as its actor: the
    // bridge never moves as `Operator` or `System`.
    let writes: Vec<(Actor, String)> = oms
        .store()
        .tail(64)
        .expect("tail")
        .into_iter()
        .filter(|event| event.seq > start)
        .map(|event| (event.entry.actor, event.entry.event.kind().to_owned()))
        .collect();
    assert!(!writes.is_empty(), "the order wrote events");
    let mut submissions = 0_u32;
    for (actor, kind) in &writes {
        // Day rolls and other housekeeping are the OMS's own; every event on
        // the order path must carry the bot.
        if matches!(
            kind.as_str(),
            "INTENT_CREATED" | "INTENT_CONFIRMED" | "ORDER_SUBMITTED" | "ORDER_ACCEPTED"
        ) {
            assert!(
                matches!(actor, Actor::Bot(id) if *id == bot_id()),
                "the bridge wrote {kind} as {actor:?}"
            );
            submissions += 1;
        }
        assert!(
            !matches!(actor, Actor::Operator),
            "the bridge never acts as the operator"
        );
    }
    assert!(submissions >= 3, "intent and order events were written");
}

#[test]
fn a_hold_leaves_no_trace() {
    let harness = Harness::new("hold", permissive());
    let mut oms = harness.open();
    let mut runner = runner();
    runner.apply(&BotControl::Start).expect("start");
    let before = event_count(&oms);

    let outcome =
        execute(&mut oms, &runner, &decision(StrategySignal::Hold), ts(0)).expect("execute");

    assert_eq!(outcome, Executed::Hold);
    assert_eq!(event_count(&oms), before, "a hold writes nothing");
    assert!(
        oms.projection()
            .account(&account())
            .expect("account")
            .ledger
            .intents
            .is_empty()
    );
}

#[test]
fn replaying_a_bar_does_not_trade_twice() {
    let harness = Harness::new("replay", permissive());
    let mut oms = harness.open();
    let mut runner = runner();
    runner.apply(&BotControl::Start).expect("start");

    let first = execute(&mut oms, &runner, &decision(StrategySignal::Buy), ts(0)).expect("first");
    let Executed::Submitted { order, .. } = first else {
        panic!("expected an order");
    };
    let after_first = event_count(&oms);

    let second = execute(&mut oms, &runner, &decision(StrategySignal::Buy), ts(0)).expect("second");
    assert_eq!(
        second,
        Executed::AlreadySubmitted {
            intent: match first {
                Executed::Submitted { intent, .. } => intent,
                _ => unreachable!("checked above"),
            },
            order,
        }
    );
    assert_eq!(event_count(&oms), after_first, "a replay writes nothing");
    assert_eq!(
        oms.projection()
            .account(&account())
            .expect("account")
            .ledger
            .orders
            .len(),
        1
    );
}

#[test]
fn risk_blocks_the_order_instead_of_writing_one() {
    let mut policy = permissive();
    policy.max_order_notional_usd = rust_decimal::Decimal::ONE;
    let harness = Harness::new("reject", policy);
    let mut oms = harness.open();
    let mut runner = runner();
    runner.apply(&BotControl::Start).expect("start");
    let before = event_count(&oms);

    let outcome =
        execute(&mut oms, &runner, &decision(StrategySignal::Buy), ts(0)).expect("execute");
    let Executed::RiskRejected { intent, reasons } = outcome else {
        panic!("expected a rejection, got {outcome:?}");
    };

    assert!(!reasons.is_empty(), "a rejection names its rules");
    assert!(
        oms.projection()
            .account(&account())
            .expect("account")
            .ledger
            .orders
            .is_empty()
    );
    assert!(event_count(&oms) > before, "the rejection is recorded");
    let intent_state = oms
        .projection()
        .account(&account())
        .expect("account")
        .ledger
        .intents
        .get(&intent)
        .expect("intent");
    assert_eq!(
        intent_state.phase,
        ap_store::projection::IntentPhase::Rejected
    );
}

#[test]
fn a_bot_that_is_not_running_trades_nothing() {
    let harness = Harness::new("paused", permissive());
    let mut oms = harness.open();
    let mut runner = runner();
    runner.apply(&BotControl::Start).expect("start");
    runner.apply(&BotControl::Pause).expect("pause");
    let before = event_count(&oms);

    let outcome =
        execute(&mut oms, &runner, &decision(StrategySignal::Buy), ts(0)).expect("execute");

    assert_eq!(outcome, Executed::NotRunning);
    assert_eq!(event_count(&oms), before);
}

#[test]
fn the_kill_switch_blocks_a_new_bot_order() {
    let harness = Harness::new("kill-switch", permissive());
    let mut oms = harness.open();
    oms.set_kill_switch(
        Actor::Operator,
        Some(ap_core::ledger::KillSwitchLevel::HaltNew),
        ts(0),
    )
    .expect("halt new");
    let mut runner = runner();
    runner.apply(&BotControl::Start).expect("start");
    let before = event_count(&oms);

    let outcome =
        execute(&mut oms, &runner, &decision(StrategySignal::Buy), ts(0)).expect("execute");
    let Executed::Blocked { reason } = outcome else {
        panic!("expected the kill switch to block, got {outcome:?}");
    };

    assert!(
        reason.contains("HaltNew"),
        "the reason names the level: {reason}"
    );
    assert!(
        oms.projection()
            .account(&account())
            .expect("account")
            .ledger
            .orders
            .is_empty(),
        "no order is written under HALT_NEW"
    );
    assert!(
        oms.projection()
            .account(&account())
            .expect("account")
            .ledger
            .intents
            .is_empty(),
        "the switch refuses before an intent exists"
    );
    assert_eq!(event_count(&oms), before, "a blocked order writes nothing");
}

#[test]
fn a_decision_from_another_bot_is_refused() {
    let harness = Harness::new("mismatch", permissive());
    let mut oms = harness.open();
    let runner = runner();
    let mut foreign = decision(StrategySignal::Buy);
    foreign.bot = BotId::from_parts(9, 6).expect("bot id");

    let error = execute(&mut oms, &runner, &foreign, ts(0)).expect_err("must refuse");

    assert!(matches!(
        error,
        ap_engine::ExecutionError::MismatchedDecision { .. }
    ));
}

#[test]
fn a_running_runner_sees_the_closed_bar_it_trades() {
    // The end-to-end shape of E04: a bar closes, the runner decides, the bridge
    // trades. The market zig-zags so the strategy eventually emits something,
    // and every emission must be either a hold or a recorded order.
    let harness = Harness::new("end-to-end", permissive());
    let mut oms = harness.open();
    let mut runner = runner();
    runner.apply(&BotControl::Start).expect("start");

    let mut decided = 0_u32;
    let mut traded = 0_usize;
    for index in 0..30_i64 {
        let time = ts(index * 300_000);
        let close = 60_000 + (index % 7) * 250;
        let bar = BarClose {
            symbol: SYMBOL.to_owned(),
            timeframe: Timeframe::M5,
            candle: ap_core::types::Candle {
                time,
                open: price(&close.to_string()),
                high: price(&(close + 100).to_string()),
                low: price(&(close - 100).to_string()),
                close: price(&close.to_string()),
                volume: qty("1"),
                trades: None,
            },
            partial: false,
        };
        let Some(decision) = runner.on_bar(&bar) else {
            panic!("a running bot decides every bar");
        };
        decided += 1;
        if matches!(
            execute(&mut oms, &runner, &decision, time).expect("execute"),
            Executed::Submitted { .. }
        ) {
            traded += 1;
        }
    }

    assert_eq!(decided, 30);
    assert_eq!(
        oms.projection()
            .account(&account())
            .expect("account")
            .ledger
            .orders
            .len(),
        traded,
        "one order per submitted decision, no phantom writes"
    );
}

/// A bar that closed on the grid its timeframe defines.
fn candle(time: Timestamp, close: &str) -> ap_core::types::Candle {
    ap_core::types::Candle {
        time,
        open: price("60000"),
        high: price("60010"),
        low: price("59990"),
        close: price(close),
        volume: qty("1"),
        trades: Some(1),
    }
}

#[test]
fn a_closed_bar_marks_its_symbol_before_a_position_needs_valued() {
    let harness = Harness::new("mark", permissive());
    let mut oms = harness.open();
    let mut runner = runner();
    runner.apply(&BotControl::Start).expect("start");

    let outcome =
        execute(&mut oms, &runner, &decision(StrategySignal::Buy), ts(0)).expect("execute");
    assert!(
        matches!(outcome, Executed::Submitted { .. }),
        "the buy must reach the venue, got {outcome:?}"
    );
    oms.pump(ts(2_000)).expect("pump");
    let filled: usize = oms
        .projection()
        .account(&account())
        .expect("account")
        .ledger
        .books
        .values()
        .map(|book| book.positions.len())
        .sum();
    assert_eq!(filled, 1, "the paper venue filled the order");

    // The confirm recorded the quote it was risked at, so the position can be
    // valued from its first fill. Without that mark it could not be, which is
    // the state that halted every bot in P5b-E07 run 2 (D-086, D-091).
    oms.projection()
        .valuation(&account())
        .expect("a filled position always has a mark");

    // The bar that closes for the traded symbol marks it, and the position
    // values at that mark.
    let bar = BarClose {
        symbol: SYMBOL.to_owned(),
        timeframe: Timeframe::M5,
        candle: candle(ts(0), "60005"),
        partial: false,
    };
    ap_engine::record_bar_mark(&mut oms, &bar, ts(300_001)).expect("record mark");
    let valuation = oms.projection().valuation(&account()).expect("valuation");
    assert!(
        valuation.books.contains_key(&BookId::Bot(bot_id())),
        "the bot's book is valued at the bar's close"
    );

    // A second bar with a later close moves the mark; an older one is refused
    // as stale and leaves the newer mark in place.
    let later = BarClose {
        symbol: SYMBOL.to_owned(),
        timeframe: Timeframe::M5,
        candle: candle(ts(300_000), "60050"),
        partial: false,
    };
    ap_engine::record_bar_mark(&mut oms, &later, ts(600_001)).expect("record later mark");
    assert!(
        matches!(
            ap_engine::record_bar_mark(&mut oms, &bar, ts(600_002)),
            Err(ap_oms::OmsError::Ledger {
                source: ProjectionError::StaleMark { .. },
                ..
            })
        ),
        "an older bar cannot overwrite a newer mark"
    );
}

/// Executes `signal` as bar number `index` and lets the venue fill the order.
fn trade(oms: &mut OmsService, runner: &BotRunner, signal: StrategySignal, index: i64) -> Executed {
    let mut decision = decision(signal);
    decision.bar_time = ts(index * 200);
    let outcome = execute(oms, runner, &decision, ts(index * 200)).expect("execute");
    oms.pump(ts(index * 200 + 100)).expect("pump");
    outcome
}

/// What the bot's book holds.
fn held(oms: &OmsService) -> String {
    oms.projection()
        .account(&account())
        .expect("account")
        .ledger
        .books
        .get(&BookId::Bot(bot_id()))
        .and_then(|book| book.positions.get(SYMBOL))
        .map_or_else(|| "0".to_owned(), |position| position.qty.to_string())
}

#[test]
fn a_bot_trades_on_what_it_holds() {
    // The reference and the backtester both enter only when flat and sell only
    // what they hold (AP-014). Shorting is allowed here, so nothing but the bot
    // itself keeps it from opening a short.
    let harness = Harness::new("position", permissive());
    let mut oms = harness.open();
    let mut runner = runner();
    runner.apply(&BotControl::Start).expect("start");

    let outcome = trade(&mut oms, &runner, StrategySignal::Sell, 0);
    assert!(
        !matches!(outcome, Executed::Submitted { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        held(&oms),
        "0",
        "a sell with nothing to sell opened a short"
    );

    let outcome = trade(&mut oms, &runner, StrategySignal::Buy, 1);
    assert!(matches!(outcome, Executed::Submitted { .. }), "{outcome:?}");
    assert_eq!(held(&oms), "0.01");

    let before = event_count(&oms);
    let outcome = trade(&mut oms, &runner, StrategySignal::Buy, 2);
    assert!(
        !matches!(outcome, Executed::Submitted { .. }),
        "{outcome:?}"
    );
    assert_eq!(held(&oms), "0.01", "a second buy added to the position");
    assert_eq!(event_count(&oms), before, "nothing to do leaves no trace");

    let outcome = trade(&mut oms, &runner, StrategySignal::Sell, 3);
    let Executed::Submitted { order, .. } = outcome else {
        panic!("the exit was not sent: {outcome:?}");
    };
    assert_eq!(held(&oms), "0", "the exit sells the whole position");
    assert!(
        oms.order(order).expect("order").reduce_only,
        "an exit must never be able to open a short"
    );
}

#[test]
fn a_second_entry_waits_until_the_first_one_is_done() {
    let harness = Harness::new("working", permissive());
    let mut oms = harness.open();
    let mut runner = runner();
    runner.apply(&BotControl::Start).expect("start");

    let mut first = decision(StrategySignal::Buy);
    first.bar_time = ts(0);
    execute(&mut oms, &runner, &first, ts(0)).expect("execute");
    // The venue has not filled it yet, so the book is still flat.
    let mut second = decision(StrategySignal::Buy);
    second.bar_time = ts(10);
    let outcome = execute(&mut oms, &runner, &second, ts(10)).expect("execute");
    assert!(
        !matches!(outcome, Executed::Submitted { .. }),
        "{outcome:?}"
    );
    oms.pump(ts(1_000)).expect("pump");
    assert_eq!(held(&oms), "0.01");
}
