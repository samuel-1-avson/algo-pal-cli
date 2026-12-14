//! One recorded market through both paths: the backtester and the live bot
//! (AP-014).
//!
//! A backtest is the reason to run a bot, so the bot has to make the same trades
//! when it sees the same market. The backtester reads the frozen BTC/USD hours
//! directly. The bot gets the same hours as a tape: every print goes through the
//! bar builder, the strategy, the risk checks, the ledger and the paper venue, on
//! the same code the daemon runs.
//!
//! The two must agree on which bars a trade opens and closes in, and on why it
//! closes. Their prices, sizes and results may differ by [`PRICE_BPS`],
//! [`SIZE_PCT`] and [`RESULT_PCT`], for three reasons that belong to a live market:
//!
//! - prices and sizes are rounded to whole ticks and lots;
//! - the bot sizes an entry at the close that gave the signal, because the next
//!   open has not happened yet;
//! - a stop fills at the print that triggers it, not at its exact level.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout
)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ap_backtest::{BacktestRequest, BacktestTrade, ExitReason, run_historical_backtest};
use ap_core::enums::{OrderSide, OrderType, ProviderId, Timeframe};
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::BookId;
use ap_core::money::{Price, Qty};
use ap_core::types::{Candle, Instrument, MarketQuote, RiskPolicy};
use ap_core::{AccountId, BotId};
use ap_engine::{BotControl, BotSize, BotSpec, Engine, record_bar_mark};
use ap_oms::{
    L2Book, OmsConfig, OmsService, PaperVenue, QuoteError, QuoteSource, TradePrint, assumed_book,
};
use ap_store::EventStore;
use ap_store::projection::InstrumentSpec;
use ap_strategy::StrategyId;
use ap_testkit::DatasetFixtures;
use jiff::Timestamp;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::json;

const SYMBOL: &str = "BTC/USD";
const HOUR_MS: i64 = 3_600_000;

/// Hours replayed: about six weeks.
const BARS: usize = 1_000;

/// Prints between the open and the low of an hour, where a stop triggers.
const STEPS: i64 = 40;

/// Largest difference in a fill price, in basis points.
const PRICE_BPS: f64 = 4.0;

/// Largest difference in a trade's size, in percent.
const SIZE_PCT: f64 = 0.2;

/// Largest difference in the total result, in percent of the capital.
const RESULT_PCT: f64 = 0.2;

/// The market both the OMS and the venue see: the last print, and the stated
/// slippage around it because the tape has no depth.
#[derive(Debug)]
struct Tape {
    instrument: Instrument,
    last: Mutex<(Price, Timestamp)>,
}

impl Tape {
    fn book(&self) -> L2Book {
        let (price, at) = *self.last.lock().unwrap();
        assumed_book(&self.instrument, price, at)
    }
}

impl QuoteSource for Tape {
    fn quote(&self, _: &str) -> Result<Option<MarketQuote>, QuoteError> {
        let (price, at) = *self.last.lock().unwrap();
        let book = self.book();
        let mut quote: MarketQuote = serde_json::from_value(json!({
            "assetClass": "CRYPTO", "dataQualityScore": 99, "exchange": "Hyperliquid",
            "instrumentType": "PERPETUAL", "latencyMs": 1, "name": SYMBOL,
            "price": null, "bid": null, "ask": null, "prevClose": null,
            "change24h": null, "changePct24h": null, "provider": "HYPERLIQUID",
            "receivedAt": at.as_millisecond(), "sessionState": "OPEN_24_7",
            "status": "LIVE", "symbol": SYMBOL, "timestamp": at.as_millisecond(),
            "tradableInPaper": true
        }))
        .expect("quote");
        quote.price = Some(price);
        quote.bid = book.bids.first().map(|level| level.price);
        quote.ask = book.asks.first().map(|level| level.price);
        Ok(Some(quote))
    }

    fn book(&self, _: &str) -> Result<Option<L2Book>, QuoteError> {
        Ok(Some(Tape::book(self)))
    }
}

/// A ledger file that is removed with the test.
struct Ledger(PathBuf);

impl Ledger {
    fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("ap-engine-replay-{tag}-{}.db", std::process::id()));
        let ledger = Self(path);
        ledger.remove();
        ledger
    }

    fn remove(&self) {
        for suffix in ["", "-wal", "-shm"] {
            let mut path = self.0.clone().into_os_string();
            path.push(suffix);
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for Ledger {
    fn drop(&mut self) {
        self.remove();
    }
}

/// One finished trade, in the terms both paths share.
#[derive(Debug, Clone, PartialEq)]
struct Trade {
    opened: i64,
    closed: i64,
    stopped: bool,
    qty: f64,
    entry: f64,
    exit: f64,
    net: f64,
}

impl From<&BacktestTrade> for Trade {
    fn from(trade: &BacktestTrade) -> Self {
        Self {
            opened: trade.entry_time.as_millisecond(),
            closed: trade.exit_time.as_millisecond(),
            stopped: trade.exit_reason == ExitReason::StopLoss,
            qty: trade.qty,
            entry: trade.entry_price,
            exit: trade.exit_price,
            net: trade.net_pnl,
        }
    }
}

/// The prints of one hour: the open, down to the low in small steps, the high and
/// the close. The low comes first because the backtester assumes that a stop is
/// hit before anything good happens.
fn prints(candle: &Candle) -> Vec<(i64, Price)> {
    let (open, low) = (candle.open.amount(), candle.low.amount());
    let mut prints: Vec<(i64, Price)> = (0..=STEPS)
        .map(|step| {
            let price = open - (open - low) * Decimal::from(step) / Decimal::from(STEPS);
            (step * 1_000 + 1_000, Price::new(price.round_dp(2)).unwrap())
        })
        .collect();
    prints.push((HOUR_MS / 2, candle.high));
    prints.push((HOUR_MS - 1_000, candle.close));
    prints
}

/// Replays `candles` through one bot. With `restart_every`, the engine is saved
/// and started again after that many hours, each time, as a daemon would.
fn replay(
    candles: &[Candle],
    strategy: StrategyId,
    tag: &str,
    restart_every: Option<usize>,
) -> Vec<Trade> {
    let registry = InstrumentRegistry::load().unwrap();
    let instrument = registry.get(SYMBOL).unwrap().clone();
    let start = candles[0].time;
    let tape = Arc::new(Tape {
        instrument: instrument.clone(),
        last: Mutex::new((candles[0].open, start)),
    });
    let ledger = Ledger::new(tag);
    // The backtester has no account limits, so this comparison has wide ones.
    let policy = RiskPolicy {
        max_order_notional_usd: Decimal::from(10_000_000_u32),
        max_position_concentration_pct: 100.0,
        max_daily_loss_pct: 99.0,
        max_account_drawdown_pct: 99.0,
        ..RiskPolicy::default()
    };
    let account = AccountId::from_parts(1, 1).unwrap();
    let mut oms = OmsService::open(
        EventStore::open(&ledger.0).unwrap(),
        vec![InstrumentSpec::from_instrument(&instrument).unwrap()],
        registry,
        policy,
        PaperVenue::default(),
        tape.clone(),
        OmsConfig::new(account, "UTC", None),
    )
    .unwrap();

    let bot = BotId::from_parts(9, 1).unwrap();
    let mut spec = BotSpec::new(
        bot,
        "replay",
        SYMBOL,
        Timeframe::H1,
        strategy,
        "1".parse().unwrap(),
    );
    spec.size = BotSize::Risk {
        capital_usd: Decimal::from(100_000_u32),
        risk_pct: Decimal::ONE,
    };
    spec.window_bars = candles.len();
    let mut engine = Engine::new();
    engine.create(spec).unwrap();
    engine.control(bot, &BotControl::Start).unwrap();

    for (hour, candle) in candles.iter().enumerate() {
        if restart_every.is_some_and(|every| hour > 0 && hour % every == 0) {
            let saved = engine.snapshot();
            engine = Engine::new();
            engine.restore(saved).unwrap();
        }
        let opened = candle.time.as_millisecond();
        let at = |offset: i64| Timestamp::from_millisecond(opened + offset).unwrap();
        let prints = prints(candle);
        let share = Qty::new(
            (candle.volume.amount() / Decimal::from(prints.len()))
                .max(Decimal::new(1, 8))
                .round_dp(8),
        )
        .unwrap();
        for (offset, price) in prints {
            let now = at(offset);
            *tape.last.lock().unwrap() = (price, now);
            assert!(engine.observe_trade(SYMBOL, price, share, now).is_empty());
            // A bot that just started gets the hours it missed; see the daemon's
            // `windows` module.
            for series in engine.unfilled() {
                let filled = engine.fill(&series, &candles[..hour]).unwrap();
                assert_eq!(filled, [(bot, hour)], "every hour before this one");
            }
            oms.on_trade(&TradePrint {
                symbol: SYMBOL.to_owned(),
                price,
                qty: share,
                at: now,
            })
            .unwrap();
            oms.tick(now).unwrap();
            for (_, placed) in engine.protect(&mut oms, now) {
                placed.expect("the stop is accepted");
            }
        }
        let close = at(HOUR_MS);
        for bar in engine.close_due(close) {
            // Each hour reaches the strategy as it was recorded.
            let built = bar.candle;
            assert_eq!(
                (built.time, built.open, built.high, built.low, built.close),
                (
                    candle.time,
                    candle.open,
                    candle.high,
                    candle.low,
                    candle.close
                )
            );
            record_bar_mark(&mut oms, &bar, close).unwrap();
            for outcome in engine.on_bar(&bar, &mut oms, close) {
                outcome.executed.expect("the decision is executed");
            }
        }
    }
    trades(&oms, bot, start)
}

/// Pairs the bot's fills into trades.
fn trades(oms: &OmsService, bot: BotId, start: Timestamp) -> Vec<Trade> {
    let number = |value: Decimal| value.to_f64().unwrap();
    let hour = |at: Timestamp| {
        let start = start.as_millisecond();
        start + (at.as_millisecond() - start).div_euclid(HOUR_MS) * HOUR_MS
    };
    let mut fills: Vec<_> = oms
        .projection()
        .account(oms.account())
        .unwrap()
        .ledger
        .fills
        .values()
        .filter(|fill| fill.book == BookId::Bot(bot))
        .collect();
    fills.sort_by_key(|fill| fill.filled_at);
    fills
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[entry, exit]| {
            assert_eq!((entry.side, exit.side), (OrderSide::Buy, OrderSide::Sell));
            assert_eq!(entry.qty, exit.qty, "an exit sells all of it");
            let qty = number(entry.qty.amount());
            let (bought, sold) = (number(entry.price.amount()), number(exit.price.amount()));
            let exit_order = oms.order(exit.order_id).unwrap();
            Trade {
                opened: hour(entry.filled_at),
                closed: hour(exit.filled_at),
                stopped: exit_order.order_type == OrderType::StopLoss,
                qty,
                entry: bought,
                exit: sold,
                net: (sold - bought) * qty - number(entry.fee_usd) - number(exit.fee_usd),
            }
        })
        .collect()
}

/// How far `live` is from `expected`, in `unit`s of it (100 for percent).
fn apart(live: f64, expected: f64, unit: f64) -> f64 {
    ((live - expected) / expected).abs() * unit
}

fn compare(strategy: StrategyId, tag: &str, restart_every: Option<usize>) {
    let dataset = DatasetFixtures::new().load("btc_1h").unwrap();
    let candles = &dataset.candles[..BARS];
    let request = BacktestRequest {
        symbol: SYMBOL.to_owned(),
        timeframe: Timeframe::H1,
        strategy_id: strategy,
        initial_capital: 100_000.0,
        fee_bps: 4.0,
        slippage_bps: 3.0,
        risk_per_trade_pct: 1.0,
        stop_loss_atr_mult: 2.0,
    };
    let result = run_historical_backtest(
        &request,
        candles,
        ProviderId::Hyperliquid,
        candles[BARS - 1].time,
    )
    .unwrap();
    // A position still open at the end is closed by the backtester and kept by
    // the bot.
    let expected: Vec<Trade> = result
        .trades
        .iter()
        .filter(|trade| trade.exit_reason != ExitReason::EndOfData)
        .map(Trade::from)
        .collect();
    let live = replay(candles, strategy, tag, restart_every);

    let bars = |trades: &[Trade]| -> Vec<(i64, i64, bool)> {
        trades
            .iter()
            .map(|trade| (trade.opened, trade.closed, trade.stopped))
            .collect()
    };
    assert!(
        expected.len() >= 5,
        "too few trades to compare: {expected:?}"
    );
    assert_eq!(
        bars(&live),
        bars(&expected),
        "the same bars, the same reasons"
    );

    let mut worst = (0.0_f64, 0.0_f64);
    for (live, expected) in live.iter().zip(&expected) {
        worst.0 = worst
            .0
            .max(apart(live.entry, expected.entry, 10_000.0))
            .max(apart(live.exit, expected.exit, 10_000.0));
        worst.1 = worst.1.max(apart(live.qty, expected.qty, 100.0));
        assert!(
            worst.0 <= PRICE_BPS && worst.1 <= SIZE_PCT,
            "{worst:?} apart\nlive     {live:?}\nbacktest {expected:?}"
        );
    }
    let total = |trades: &[Trade]| trades.iter().map(|trade| trade.net).sum::<f64>();
    let drift = (total(&live) - total(&expected)).abs() / request.initial_capital * 100.0;
    println!(
        "{tag}: {} trades, {} stopped; worst price {:.2} bps, worst size {:.3}%, \
         net {:.2} live against {:.2} in the backtest ({drift:.3}% of the capital)",
        live.len(),
        live.iter().filter(|trade| trade.stopped).count(),
        worst.0,
        worst.1,
        total(&live),
        total(&expected),
    );
    assert!(drift <= RESULT_PCT, "{drift}% of the capital apart");
}

#[test]
fn a_crossover_bot_makes_the_trades_of_its_backtest() {
    compare(StrategyId::EmaCrossover, "ema-crossover", None);
}

#[test]
fn a_momentum_bot_makes_the_trades_of_its_backtest() {
    compare(StrategyId::MacdMomentum, "macd-momentum", None);
}

#[test]
fn a_breakout_bot_makes_the_trades_of_its_backtest() {
    compare(StrategyId::DonchianBreakout, "donchian-breakout", None);
}

#[test]
fn a_bot_that_is_restarted_every_day_still_makes_the_trades_of_its_backtest() {
    // A day is 24 bars and the crossover needs 50, so a bot that forgot its bars
    // would never trade (B-66).
    for (strategy, tag) in [
        (StrategyId::EmaCrossover, "ema-crossover-restarted"),
        (StrategyId::MacdMomentum, "macd-momentum-restarted"),
        (StrategyId::DonchianBreakout, "donchian-breakout-restarted"),
    ] {
        compare(strategy, tag, Some(24));
    }
}
