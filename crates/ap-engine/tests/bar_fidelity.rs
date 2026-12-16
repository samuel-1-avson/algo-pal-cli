//! Bar fidelity & partial first bar tests (`T-05` / `B-65`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ap_core::enums::Timeframe;
use ap_core::instruments::InstrumentRegistry;
use ap_core::types::{Candle, MarketQuote, RiskPolicy};
use ap_core::{AccountId, BotId, Price, Qty};
use ap_engine::{BarClose, BotControl, BotSpec, Engine, MarkBarBuilder};
use ap_oms::{L2Book, Level, OmsConfig, OmsService, PaperVenue, QuoteError, QuoteSource};
use ap_store::EventStore;
use ap_store::projection::InstrumentSpec;
use ap_strategy::StrategyId;
use jiff::{SignedDuration, Timestamp};
use rust_decimal::Decimal;
use serde_json::json;

const SYMBOL: &str = "BTC/USD";

fn price(text: &str) -> Price {
    text.parse().expect("valid price")
}

fn qty(text: &str) -> Qty {
    text.parse().expect("valid qty")
}

fn ts(text: &str) -> Timestamp {
    text.parse().expect("valid timestamp")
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

struct TempDb(PathBuf);

impl TempDb {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ap-engine-bar-fidelity-{tag}-{}-{}.db",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        Self(path)
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let mut path = self.0.clone().into_os_string();
            path.push(suffix);
            let _ = std::fs::remove_file(path);
        }
    }
}

fn oms(tag: &str, at: Timestamp) -> (OmsService, TempDb) {
    let registry = InstrumentRegistry::load().expect("registry");
    let specs = vec![
        InstrumentSpec::from_instrument(registry.get(SYMBOL).expect("instrument")).expect("spec"),
    ];
    let policy = RiskPolicy {
        allow_shorting: true,
        max_position_concentration_pct: 100.0,
        ..RiskPolicy::default()
    };
    let quote: MarketQuote = serde_json::from_value(json!({
        "ask": 99_001,
        "assetClass": "CRYPTO",
        "bid": 98_999,
        "change24h": 0,
        "changePct24h": 0.0,
        "dataQualityScore": 99,
        "exchange": "Hyperliquid",
        "instrumentType": "SPOT",
        "latencyMs": 1,
        "name": SYMBOL,
        "prevClose": 99_000,
        "price": 99_000,
        "provider": "HYPERLIQUID",
        "receivedAt": at.as_millisecond(),
        "sessionState": "OPEN_24_7",
        "status": "LIVE",
        "symbol": SYMBOL,
        "timestamp": at.as_millisecond(),
        "tradableInPaper": true
    }))
    .expect("quote");
    let book = L2Book {
        symbol: SYMBOL.to_owned(),
        bids: vec![Level {
            price: price("98999"),
            qty: qty("10"),
        }],
        asks: vec![Level {
            price: price("99001"),
            qty: qty("10"),
        }],
        at,
    };
    let db = TempDb::new(tag);
    let service = OmsService::open(
        EventStore::open(&db.0).expect("open store"),
        specs,
        registry,
        policy,
        PaperVenue::default(),
        Arc::new(StaticMarket { quote, book }),
        OmsConfig::new(AccountId::from_parts(1, 1).unwrap(), "UTC", None),
    )
    .expect("open service");
    (service, db)
}

#[test]
fn bar_fidelity_partial_first_bar_flagged_when_started_mid_bucket_and_complete_when_aligned() {
    // Started 37 seconds into the 12:00 1m bucket -> 12:00 bar is partial, 12:01 is complete.
    let mut mid_start = MarkBarBuilder::with_started_at(ts("2026-12-10T12:00:37Z"));
    mid_start.watch(SYMBOL, Timeframe::M1);

    assert!(
        mid_start
            .observe_trade(
                SYMBOL,
                price("95000.00"),
                qty("0.25"),
                ts("2026-12-10T12:00:39Z"),
            )
            .is_empty()
    );
    let first_closed = mid_start.observe_trade(
        SYMBOL,
        price("95010.00"),
        qty("0.50"),
        ts("2026-12-10T12:01:02Z"),
    );
    assert_eq!(first_closed.len(), 1);
    assert_eq!(first_closed[0].candle.time, ts("2026-12-10T12:00:00Z"));
    assert!(
        first_closed[0].partial,
        "first bar started at 12:00:37Z must be flagged partial"
    );

    let second_closed = mid_start.close_due(ts("2026-12-10T12:02:00Z"));
    assert_eq!(second_closed.len(), 1);
    assert_eq!(second_closed[0].candle.time, ts("2026-12-10T12:01:00Z"));
    assert!(
        !second_closed[0].partial,
        "subsequent bar 12:01:00Z started after 12:00:37Z must be complete"
    );

    // Started right on the exact bucket boundary 12:00:00Z -> 12:00 bar is NOT partial.
    let mut aligned = MarkBarBuilder::with_started_at(ts("2026-12-10T12:00:00Z"));
    aligned.watch(SYMBOL, Timeframe::M1);
    aligned.observe_trade(
        SYMBOL,
        price("95000.00"),
        qty("1.0"),
        ts("2026-12-10T12:00:01Z"),
    );
    let closed = aligned.close_due(ts("2026-12-10T12:01:00Z"));
    assert_eq!(closed.len(), 1);
    assert!(
        !closed[0].partial,
        "bar started on exact bucket boundary must not be flagged partial"
    );
}

#[test]
fn bar_fidelity_second_series_watched_mid_bucket_flags_only_new_series_partial() {
    let mut bars = MarkBarBuilder::with_started_at(ts("2026-12-10T11:55:00Z"));
    bars.watch_at(SYMBOL, Timeframe::M1, ts("2026-12-10T11:55:00Z"));

    // BTC/USD has been watched since 11:55 -> its 12:00 bar is complete.
    bars.observe_trade(SYMBOL, price("95000"), qty("1"), ts("2026-12-10T12:00:02Z"));
    // SOL/USD starts watching mid-bucket at 12:00:25Z -> only SOL/USD's 12:00 bar is partial.
    bars.watch_at("SOL/USD", Timeframe::M1, ts("2026-12-10T12:00:25Z"));
    // Watching BTC/USD again mid-bucket must NOT retroactively mark BTC/USD partial.
    bars.watch_at(SYMBOL, Timeframe::M1, ts("2026-12-10T12:00:25Z"));
    bars.observe_trade(
        "SOL/USD",
        price("200"),
        qty("10"),
        ts("2026-12-10T12:00:30Z"),
    );

    let closed = bars.close_due(ts("2026-12-10T12:01:00Z"));
    assert_eq!(closed.len(), 2);
    let btc = closed.iter().find(|b| b.symbol == SYMBOL).unwrap();
    let sol = closed.iter().find(|b| b.symbol == "SOL/USD").unwrap();
    assert!(!btc.partial, "BTC/USD was watched before 12:00:00Z");
    assert!(sol.partial, "SOL/USD started watching at 12:00:25Z");
}

#[test]
fn bar_fidelity_partial_first_bar_skipped_by_engine_and_window_marks_gap_for_backfill() {
    let started_at = ts("2026-12-10T12:00:37Z");
    let (mut svc, _db) = oms("partial-skip", started_at);

    let mut engine = Engine::new();
    engine.set_started_at(started_at);
    let id = BotId::from_parts(9, 42).unwrap();
    let mut spec = BotSpec::new(
        id,
        "fidelity",
        SYMBOL,
        Timeframe::M1,
        StrategyId::from_str("ema_crossover").unwrap(),
        qty("0.01"),
    );
    spec.window_bars = 64;
    engine.create(spec).expect("create bot");
    engine.control(id, &BotControl::Start).expect("start bot");

    // Warm up with 60 complete bars through 11:59:00Z (falling then sharply rising
    // so an immediate close at 12:00 would otherwise trigger a crossover entry).
    let base = ts("2026-12-10T11:00:00Z");
    let history: Vec<Candle> = (0..60)
        .map(|i| {
            let p = if i < 55 {
                price(&format!("{}", 100_000 - i * 100))
            } else {
                price(&format!("{}", 94_500 + (i - 54) * 500))
            };
            Candle {
                time: base
                    .checked_add(SignedDuration::from_mins(i))
                    .expect("time"),
                open: p,
                high: p,
                low: p,
                close: p,
                volume: qty("10"),
                trades: None,
            }
        })
        .collect();

    // First trade arrives mid-bucket at 12:00:40Z -> forms a partial 12:00 bar.
    engine.observe_trade(
        SYMBOL,
        price("99000"),
        qty("0.1"),
        ts("2026-12-10T12:00:40Z"),
    );
    let series = engine.unfilled();
    assert_eq!(series.len(), 1);
    assert_eq!(series[0].until, ts("2026-12-10T12:00:00Z"));
    engine.fill(&series[0], &history).expect("fill history");
    assert!(!engine.needs_history());

    // 12:01:02Z trade closes the partial 12:00 bar and opens the complete 12:01 bar.
    let closed = engine.observe_trade(
        SYMBOL,
        price("99100"),
        qty("2.0"),
        ts("2026-12-10T12:01:02Z"),
    );
    assert_eq!(closed.len(), 1);
    assert!(closed[0].partial);

    // Engine::on_bar MUST NOT evaluate or place an order on the partial bar, AND
    // must NOT insert the partial bar into the runner's window.
    let outcomes = engine.on_bar(&closed[0], &mut svc, ts("2026-12-10T12:01:02Z"));
    assert!(
        outcomes.is_empty(),
        "partial first bar must produce zero bot outcomes: {outcomes:?}"
    );
    // Because 12:00 was not inserted into the window while 12:01 is now forming,
    // `needs_history()` automatically becomes true so Windows backfills the true
    // venue 12:00:00Z candle!
    assert!(
        engine.needs_history(),
        "skipping partial 12:00 bar must trigger venue backfill of complete 12:00 candle"
    );
    let unfilled = engine.unfilled();
    assert_eq!(unfilled.len(), 1);
    assert_eq!(unfilled[0].until, ts("2026-12-10T12:01:00Z"));
}

#[test]
fn bar_fidelity_trade_only_bars_match_venue_ohlcv_within_zero_bps() {
    let mut bars = MarkBarBuilder::with_started_at(ts("2026-12-10T12:00:00Z"));
    bars.watch(SYMBOL, Timeframe::M1);

    let trades = [
        ("95000.50", "0.40", "2026-12-10T12:00:01Z"),
        ("95042.00", "1.25", "2026-12-10T12:00:19Z"),
        ("94980.25", "0.80", "2026-12-10T12:00:44Z"),
        ("95012.75", "0.55", "2026-12-10T12:00:58Z"),
    ];
    for (p, q, at) in trades {
        assert!(
            bars.observe_trade(SYMBOL, price(p), qty(q), ts(at))
                .is_empty()
        );
    }
    let closed: Vec<BarClose> = bars.close_due(ts("2026-12-10T12:01:00Z"));
    assert_eq!(closed.len(), 1);
    let bar = &closed[0];
    assert!(!bar.partial);
    assert_eq!(bar.candle.open, price("95000.50"));
    assert_eq!(bar.candle.high, price("95042.00"));
    assert_eq!(bar.candle.low, price("94980.25"));
    assert_eq!(bar.candle.close, price("95012.75"));
    assert_eq!(bar.candle.volume, qty("3.00"));

    // Close drift vs venue candle close (95012.75) is identically 0 bps (<= 1 bp).
    let venue_close = Decimal::from_str_exact("95012.75").unwrap();
    let drift_bps =
        ((bar.candle.close.amount() - venue_close).abs() / venue_close) * Decimal::from(10_000);
    assert!(drift_bps <= Decimal::ONE, "drift was {drift_bps} bps");
}
