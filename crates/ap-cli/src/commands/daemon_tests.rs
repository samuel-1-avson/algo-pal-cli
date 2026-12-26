//! The daemon's [`Core`] against a real ledger, without a socket.
//!
//! The end-to-end suites start the binary and talk to it over IPC, which is the
//! right level for routing and process lifetime. The faults here need control
//! over the instant of a tick, a venue print or a failed append, so they call
//! the core the pump and the connections call.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};

use ap_config::AppConfig;
use ap_core::enums::ProviderId;
use ap_data::hyperliquid::{WsChannels, WsMessageParser};
use ap_data::{BookLevel, MarketEvent};
use jiff::SignedDuration;

use super::super::ledger::manual_account;
use super::*;

/// A core over a throw-away ledger, removed when the rig is dropped.
struct Rig {
    root: PathBuf,
    core: Core,
}

impl Rig {
    /// A daemon that only an operator prices.
    fn new(tag: &str) -> Self {
        Self::with_feed(tag, false)
    }

    /// A daemon whose prices come from a venue feed when `live` is set.
    fn with_feed(tag: &str, live: bool) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-daemon-core-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let core = open_core(&root, live);
        Self { root, core }
    }

    fn store(&self) -> PathBuf {
        self.root.join("ledger.sqlite")
    }

    /// Previews and confirms one manual order through the routed handlers.
    fn trade(&self, side: &str, order_type: &str, qty: &str, price: Option<&str>) -> String {
        let preview = self
            .core
            .order_preview(
                &json!({
                    "book": "MANUAL", "symbol": "BTC/USD", "side": side,
                    "orderType": order_type, "qty": qty, "price": price, "reduceOnly": false,
                }),
                "app",
            )
            .unwrap();
        assert_eq!(preview["outcome"], "done", "{preview}");
        let intent = preview["data"]["intentId"].as_str().unwrap().to_owned();
        let confirm = self
            .core
            .order_confirm(&json!({ "intentId": intent }), "app")
            .unwrap();
        assert_eq!(confirm["outcome"], "done", "{confirm}");
        confirm["data"]["orderId"].as_str().unwrap().to_owned()
    }

    fn mark(&self, price: &str) {
        let reply = self
            .core
            .mark_set(&json!({ "symbol": "BTC/USD", "price": price }), "app")
            .unwrap();
        assert_eq!(reply["outcome"], "done", "{reply}");
    }
}

#[test]
fn daemon_rpc_names_the_caller_on_new_entries_schema_v3() {
    let rig = Rig::new("caller-identity");
    rig.mark("60000");
    {
        let service = rig.core.lock_service().unwrap();
        let entries = service.store().read_range(1, 100).unwrap();
        let last = entries.last().unwrap();
        assert_eq!(last.entry.caller_client.as_deref(), Some("app"), "{last:?}");
    }
    let reply = rig
        .core
        .mark_set(&json!({ "symbol": "BTC/USD", "price": "60001" }), "cli")
        .unwrap();
    assert_eq!(reply["outcome"], "done", "{reply}");
    let service = rig.core.lock_service().unwrap();
    let entries = service.store().read_range(1, 200).unwrap();
    let last = entries.last().unwrap();
    assert_eq!(last.entry.caller_client.as_deref(), Some("cli"), "{last:?}");
    assert!(service.store().verify().unwrap().is_intact());
}

/// The kind and the client of every entry after `seq`, and the new last `seq`.
fn written_after(core: &Core, seq: u64) -> (Vec<(String, String)>, u64) {
    let service = core.lock_service().unwrap();
    let entries = service.store().read_range(seq + 1, 1_000).unwrap();
    let last = entries.last().map_or(seq, |entry| entry.seq);
    let named = entries.iter().map(|stored| {
        let client = stored.entry.caller_client.as_deref().unwrap_or("unknown");
        (stored.entry.event.kind().to_owned(), client.to_owned())
    });
    (named.collect(), last)
}

/// T-04: every entry an order request writes carries the client that sent it,
/// also when the daemon wrote for itself just before.
#[test]
fn every_order_request_is_recorded_under_the_client_that_sent_it() {
    let rig = Rig::new("order-callers");
    rig.mark("60000");
    let mut seq = 0;
    for client in Client::OWNERS {
        let mut ask = |method: &str, params: Value| {
            rig.core.tick_once(now_ms());
            (_, seq) = written_after(&rig.core, seq);
            let reply = rig.core.handle(client, method, params).unwrap();
            assert_eq!(reply["outcome"], "done", "{method}: {reply}");
            let (written, last) = written_after(&rig.core, seq);
            seq = last;
            assert!(!written.is_empty(), "{method} wrote nothing");
            for (kind, named) in written {
                assert_eq!(named, client.to_string(), "{kind} of {method}");
            }
            reply
        };
        // Far below the market, so that it rests until it is cancelled.
        let preview = ask(
            METHOD_ORDER_PREVIEW,
            json!({
                "book": "MANUAL", "symbol": "BTC/USD", "side": "buy", "orderType": "limit",
                "qty": "0.01", "price": "59000", "reduceOnly": false,
            }),
        );
        let intent = &preview["data"]["intentId"];
        let confirm = ask(METHOD_ORDER_CONFIRM, json!({ "intentId": intent }));
        let order = &confirm["data"]["orderId"];
        ask(METHOD_ORDER_CANCEL, json!({ "orderId": order }));
    }
}

/// The answer to a question that comes while the trading loop holds the ledger. It must
/// not wait for that.
fn beside_the_trading_loop(core: &Core, method: &str, params: Value) -> Value {
    let (answer, in_time) = std::thread::scope(|scope| {
        let held = core.lock_service().unwrap();
        let asked = scope.spawn(|| core.handle(Client::App, method, params));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !asked.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let in_time = asked.is_finished();
        drop(held);
        (asked.join().unwrap(), in_time)
    });
    assert!(in_time, "{method} waited for the trading loop");
    answer.unwrap()
}

/// Every one of `wrong` is refused as such, with a word that says why.
fn refused(core: &Core, method: &str, wrong: &[(Value, &str)]) {
    for (params, hint) in wrong {
        let refused = core.handle(Client::App, method, params.clone());
        let refused = refused.unwrap_err();
        assert_eq!(refused.code, ipc::INVALID_PARAMS, "{params}: {refused:?}");
        assert!(refused.message.contains(hint), "{params}: {refused:?}");
    }
}

/// M-02: a quote is what the daemon recorded. What it only assumes, or was told for one
/// order preview, is not a price of the market.
#[test]
fn a_quote_is_the_price_that_was_recorded() {
    let rig = Rig::with_feed("market-quote", true);
    let ask = |symbol: &str| {
        let params = json!({ "symbol": symbol });
        beside_the_trading_loop(&rig.core, "market.quote", params)
    };
    let nothing = |symbol: &str| {
        json!({
            "symbol": symbol, "price": null, "priceAt": null, "ageMs": null,
            "bid": null, "ask": null, "bookAt": null,
        })
    };
    assert_eq!(ask("BTC"), nothing("BTC/USD"));
    assert_eq!(ask("NOSUCH"), nothing("NOSUCH"));

    let price: Price = "60000.50".parse().unwrap();
    let at = later(now_ms(), -2_000);
    rig.core.ingest_mark("BTC/USD", price, at);
    let mut quote = ask("BTC");
    let age = quote["ageMs"].take().as_u64().unwrap();
    assert!((2_000..60_000).contains(&age), "{age}");
    let mut expected = nothing("BTC/USD");
    expected["price"] = json!(price);
    expected["priceAt"] = json!(at.as_millisecond());
    assert_eq!(quote, expected, "nobody published a book");

    let typed = rig.core.registry.get("BTC/USD").unwrap();
    let quotes = &rig.core.quotes;
    quotes.set_override(typed, "1".parse().unwrap(), now_ms());
    assert_eq!(ask("BTC")["price"], json!(price), "typed for one preview");
    quotes.clear_override("BTC/USD");

    let published = now_ms();
    feed::deliver(&rig.core, &image("59999", "60001", published));
    let quote = ask("BTC/USD");
    assert_eq!(quote["price"], json!(price), "{quote}");
    assert_eq!(
        (&quote["bid"], &quote["ask"]),
        (&json!("59999"), &json!("60001"))
    );
    assert_eq!(quote["bookAt"], published.as_millisecond(), "{quote}");

    // Long after the last book, the paper broker assumes one again.
    let last = later(published, 60_000);
    rig.core.ingest_mark("BTC/USD", price, last);
    let quote = ask("BTC/USD");
    assert_eq!(quote["priceAt"], last.as_millisecond(), "{quote}");
    assert_eq!(quote["ageMs"], 0, "a price from the next minute is not old");
    for assumed in ["bid", "ask", "bookAt"] {
        assert_eq!(quote[assumed], Value::Null, "{assumed}: {quote}");
    }

    refused(
        &rig.core,
        "market.quote",
        &[
            (json!({}), "symbol"),
            (json!({ "symbol": 7 }), "string"),
            (json!({ "symbol": "BTC", "venue": "KRAKEN" }), "venue"),
        ],
    );
}

/// M-02: stored bars come page by page, from one venue that the answer names.
#[test]
fn stored_bars_are_read_page_by_page() {
    const HOUR: i64 = 3_600_000;
    let mut rig = Rig::new("market-candles");
    let root = rig.root.join("history");
    let ask = |core: &Core, params: Value| beside_the_trading_loop(core, "market.candles", params);
    let recent = json!({ "symbol": "BTC", "timeframe": "1h" });
    let nothing = |answer: &Value| {
        assert_eq!(answer["venue"], Value::Null, "{answer}");
        assert_eq!(answer["candles"], json!([]), "{answer}");
        assert_eq!(answer["nextStart"], Value::Null, "{answer}");
    };
    nothing(&ask(&rig.core, recent.clone()));
    rig.core.history_root = Some(root.clone());
    nothing(&ask(&rig.core, recent.clone()));

    // Kraken has five closed hours and the one that goes on now, Coinbase the first two.
    let start = later(ap_engine::bars::bucket_start(now_ms(), HOUR), -5 * HOUR);
    let at = |hour: i64| later(start, hour * HOUR).as_millisecond();
    let store = ap_data::HistoryStore::new(&root);
    for (venue, hours) in [(ProviderId::Kraken, 0..6), (ProviderId::Coinbase, 0..2)] {
        let bars: Vec<ap_data::Bar> = hours
            .map(|hour| ap_data::Bar {
                symbol: "BTC/USD".to_owned(),
                venue,
                timeframe: ap_core::enums::Timeframe::H1,
                open_time: later(start, hour * HOUR),
                open: "60000.10".parse().unwrap(),
                high: "60200".parse().unwrap(),
                low: "59800".parse().unwrap(),
                close: format!("6010{hour}").parse().unwrap(),
                volume: "12.5".parse().unwrap(),
                trades: Some(340),
                received_at: later(start, (hour + 1) * HOUR),
            })
            .collect();
        store.append(&bars).unwrap();
    }
    let candle = |hour: i64| {
        let price = |text: &str| json!(text.parse::<Price>().unwrap());
        json!({
            "time": at(hour), "open": price("60000.10"), "high": price("60200"),
            "low": price("59800"), "close": price(&format!("6010{hour}")), "volume": "12.5",
            "trades": 340,
        })
    };
    let page = |params: &Value, more: Value| {
        let mut params = params.clone();
        for (name, value) in more.as_object().unwrap() {
            params[name] = value.clone();
        }
        ask(&rig.core, params)
    };
    let hours = |hours: std::ops::Range<i64>| json!(hours.map(candle).collect::<Vec<Value>>());

    // The newest closed bars, from the venue that has them.
    let answer = page(&recent, json!({}));
    assert_eq!(answer["symbol"], "BTC/USD", "{answer}");
    assert_eq!(answer["timeframe"], "1h", "{answer}");
    assert_eq!(answer["venue"], "KRAKEN", "{answer}");
    assert_eq!(answer["candles"], hours(0..5), "{answer}");
    assert_eq!(answer["nextStart"], Value::Null, "{answer}");
    assert!(answer["asOf"].as_i64().unwrap() >= at(5), "{answer}");
    let answer = page(&recent, json!({ "limit": 2, "end": at(4) }));
    assert_eq!(answer["candles"], hours(2..4), "{answer}");
    assert_eq!(answer["nextStart"], Value::Null, "{answer}");

    // From a start on, from the venue that the charts show.
    let answer = page(&recent, json!({ "start": at(0), "limit": 1 }));
    assert_eq!(answer["venue"], "COINBASE", "{answer}");
    assert_eq!(answer["candles"], hours(0..1), "{answer}");
    assert_eq!(answer["nextStart"], at(1), "{answer}");
    let mut ask_on = json!({ "start": at(0), "end": at(99), "venue": "KRAKEN", "limit": 2 });
    for (found, next) in [
        (0..2, json!(at(2))),
        (2..4, json!(at(4))),
        (4..5, Value::Null),
    ] {
        let answer = page(&recent, ask_on.clone());
        assert_eq!(answer["candles"], hours(found), "{answer}");
        assert_eq!(answer["nextStart"], next, "{answer}");
        ask_on["start"] = next;
    }
    nothing(&page(&recent, json!({ "start": at(6), "end": at(9) })));
    nothing(&page(&recent, json!({ "symbol": "ETH" })));
}

/// M-02: a question that does not fit is refused, and a file that cannot be read is not
/// the same as no bars.
#[test]
fn bars_that_cannot_be_read_are_a_failure() {
    let mut rig = Rig::new("market-candles-wrong");
    let root = rig.root.join("history");
    rig.core.history_root = Some(root.clone());
    refused(
        &rig.core,
        "market.candles",
        &[
            (json!({ "symbol": "BTC" }), "timeframe"),
            (json!({ "symbol": "BTC", "timeframe": "2h" }), "4h"),
            (
                json!({ "symbol": "BTC", "timeframe": "1h", "venue": "NYSE" }),
                "KRAKEN",
            ),
            (
                json!({ "symbol": "BTC", "timeframe": "1h", "limit": 0 }),
                "200",
            ),
            (
                json!({ "symbol": "BTC", "timeframe": "1h", "limit": 201 }),
                "200",
            ),
            (
                json!({ "symbol": "BTC", "timeframe": "1h", "start": 5, "end": 5 }),
                "`end`",
            ),
            (
                json!({ "symbol": "BTC", "timeframe": "1h", "since": 5 }),
                "since",
            ),
            (json!({ "symbol": "../x", "timeframe": "1h" }), "symbol"),
        ],
    );

    let folder = root.join("venue=KRAKEN/symbol=ETH%2FUSD/timeframe=1h/year=2026/month=01");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("part-broken.parquet"), "not a table").unwrap();
    let broken = json!({ "symbol": "ETH", "timeframe": "1h" });
    let failed = rig.core.handle(Client::App, "market.candles", broken);
    assert_eq!(failed.unwrap_err().code, ipc::DOMAIN_ERROR);
}

fn sample_backtest_bars(start: Timestamp, count: i64) -> Vec<ap_data::Bar> {
    const HOUR: i64 = 3_600_000;
    (0..count)
        .map(|hour| {
            let phase = ((hour % 30) - 15).abs();
            let base = 58_000_i64 + phase * 350;
            ap_data::Bar {
                symbol: "BTC/USD".to_owned(),
                venue: ProviderId::Kraken,
                timeframe: ap_core::enums::Timeframe::H1,
                open_time: later(start, hour * HOUR),
                open: format!("{base}.00").parse().unwrap(),
                high: format!("{}.00", base + 220).parse().unwrap(),
                low: format!("{}.00", base - 220).parse().unwrap(),
                close: format!("{}.00", base + if hour % 2 == 0 { 90 } else { -70 })
                    .parse()
                    .unwrap(),
                volume: "15.0".parse().unwrap(),
                trades: Some(210),
                received_at: later(start, (hour + 1) * HOUR),
            }
        })
        .collect()
}

fn assert_backtest_parity(bars: &[ap_data::Bar], answer: &Value) {
    let candles: Vec<ap_core::types::Candle> = bars
        .iter()
        .map(crate::commands::backtest::candle_from_bar)
        .collect();
    let direct = ap_backtest::run_historical_backtest_with(
        &ap_backtest::BacktestRequest {
            symbol: "BTC/USD".to_owned(),
            timeframe: ap_core::enums::Timeframe::H1,
            strategy_id: ap_strategy::StrategyId::EmaCrossover,
            initial_capital: 100_000.0,
            fee_bps: 4.0,
            slippage_bps: 3.0,
            risk_per_trade_pct: 1.0,
            stop_loss_atr_mult: 2.0,
        },
        &candles,
        ProviderId::Kraken,
        now_ms(),
        &ap_tui::client::annualization_of(
            "BTC/USD",
            ap_core::enums::Timeframe::H1,
            ProviderId::Kraken,
        ),
    )
    .unwrap();
    assert_eq!(
        answer["metrics"]["totalReturnPct"]
            .as_f64()
            .unwrap()
            .to_bits(),
        direct.metrics.total_return_pct.to_bits()
    );
    assert_eq!(
        answer["metrics"]["sharpeRatio"].as_f64().unwrap().to_bits(),
        direct.metrics.sharpe_ratio.to_bits()
    );
    assert_eq!(
        answer["metrics"]["totalTrades"].as_u64().unwrap(),
        direct.metrics.total_trades as u64
    );
}

/// M-02: `research.backtest` runs in memory beside the trading loop, never writes to
/// the ledger or history, states its assumptions, and matches `ap_backtest` directly.
#[test]
fn a_backtest_runs_beside_the_trading_loop_in_memory_only() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    const HOUR: i64 = 3_600_000;
    let mut rig = Rig::new("research-backtest");
    let root = rig.root.join("history");
    rig.core.history_root = Some(root.clone());

    let start = later(ap_engine::bars::bucket_start(now_ms(), HOUR), -90 * HOUR);
    let end = later(start, 80 * HOUR);
    let bars = sample_backtest_bars(start, 80);
    ap_data::HistoryStore::new(&root).append(&bars).unwrap();

    let entries_before = rig
        .core
        .lock_service()
        .unwrap()
        .store()
        .read_range(1, 1_000)
        .unwrap()
        .len();
    let files_before: Vec<_> = std::fs::read_dir(&rig.root)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();

    let params = json!({
        "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h",
        "start": start.as_millisecond(), "end": end.as_millisecond(),
        "initialCash": "100000.00", "feeBps": "4.0", "slippageBps": "3.0"
    });
    let answer = beside_the_trading_loop(&rig.core, "research.backtest", params.clone());
    assert_eq!(answer["strategyId"], "ema_crossover", "{answer}");
    assert_eq!(answer["symbol"], "BTC/USD", "{answer}");
    assert_eq!(answer["venue"], "KRAKEN", "{answer}");
    assert_eq!(answer["candleCount"], 80, "{answer}");
    assert_eq!(answer["assumptions"]["bars"], "closed_only", "{answer}");
    assert_eq!(
        answer["assumptions"]["fillTiming"], "next_bar_open",
        "{answer}"
    );
    assert_eq!(answer["assumptions"]["inMemoryOnly"], true, "{answer}");
    assert_eq!(answer["assumptions"]["feeBps"], "4.0", "{answer}");
    assert_eq!(answer["assumptions"]["slippageBps"], "3.0", "{answer}");
    assert_eq!(answer["equityCurve"].as_array().unwrap().len(), 80);
    assert_backtest_parity(&bars, &answer);

    // Zero writes to the ledger or workspace directory.
    let entries_after = rig
        .core
        .lock_service()
        .unwrap()
        .store()
        .read_range(1, 1_000)
        .unwrap()
        .len();
    assert_eq!(
        entries_after, entries_before,
        "backtest must not write to the ledger"
    );
    let files_after: Vec<_> = std::fs::read_dir(&rig.root)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(files_after, files_before, "backtest must not write files");

    // Pre-cancelled caller gets BUSY immediately.
    let cancelled = Arc::new(AtomicBool::new(true));
    let stopped = rig
        .core
        .handle_cancellable(Client::App, "research.backtest", params, &cancelled)
        .unwrap_err();
    assert_eq!(stopped.code, ipc::BUSY, "{stopped:?}");

    // Bad parameters are refused before touching DuckDB.
    let s = start.as_millisecond();
    let e = end.as_millisecond();
    refused(
        &rig.core,
        "research.backtest",
        &[
            (
                json!({ "strategyRef": "draft:my_strat", "symbol": "BTC", "timeframe": "1h", "start": s, "end": e }),
                "draft",
            ),
            (
                json!({ "strategyRef": "no_such_strategy", "symbol": "BTC", "timeframe": "1h", "start": s, "end": e }),
                "unknown",
            ),
            (
                json!({ "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h", "start": e, "end": s }),
                "`end`",
            ),
            (
                json!({ "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h", "start": s, "end": e, "feeBps": "-1.0" }),
                "feeBps",
            ),
            (
                json!({ "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h", "start": s, "end": e, "initialCash": "0" }),
                "initialCash",
            ),
        ],
    );
}

/// M-02 (Slice 6): `research.walk_forward`, `research.cpcv`, and `research.reality_check`
/// run in memory beside the trading loop, never write to the ledger or history, match
/// `ap_backtest` directly, respect cancellation, and refuse bad parameters before `DuckDB`.
#[test]
fn research_studies_run_beside_the_trading_loop_in_memory_only() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    const HOUR: i64 = 3_600_000;
    let mut rig = Rig::new("research-studies");
    let root = rig.root.join("history");
    rig.core.history_root = Some(root.clone());

    let start = later(ap_engine::bars::bucket_start(now_ms(), HOUR), -340 * HOUR);
    let end = later(start, 320 * HOUR);
    let bars = sample_backtest_bars(start, 320);
    ap_data::HistoryStore::new(&root).append(&bars).unwrap();

    let entries_before = rig
        .core
        .lock_service()
        .unwrap()
        .store()
        .read_range(1, 1_000)
        .unwrap()
        .len();
    let files_before: Vec<_> = std::fs::read_dir(&rig.root)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();

    let s = start.as_millisecond();
    let e = end.as_millisecond();
    let candles: Vec<ap_core::types::Candle> = bars
        .iter()
        .map(crate::commands::backtest::candle_from_bar)
        .collect();
    let direct_req = ap_backtest::StudyRequest {
        symbol: "BTC/USD".to_owned(),
        timeframe: ap_core::enums::Timeframe::H1,
        strategy_id: ap_strategy::StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: 4.0,
        slippage_bps: 3.0,
    };
    let annualization = ap_tui::client::annualization_of(
        "BTC/USD",
        ap_core::enums::Timeframe::H1,
        ProviderId::Kraken,
    );

    let wf_params =
        assert_walk_forward_parity(&rig.core, &direct_req, &candles, &annualization, s, e);
    let cpcv_params = assert_cpcv_parity(&rig.core, &direct_req, &candles, &annualization, s, e);
    let rc_params =
        assert_reality_check_parity(&rig.core, &direct_req, &candles, &annualization, s, e);

    let entries_after = rig
        .core
        .lock_service()
        .unwrap()
        .store()
        .read_range(1, 1_000)
        .unwrap()
        .len();
    assert_eq!(
        entries_after, entries_before,
        "studies must not write to the ledger"
    );
    let files_after: Vec<_> = std::fs::read_dir(&rig.root)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(files_after, files_before, "studies must not write files");

    let cancelled = Arc::new(AtomicBool::new(true));
    for (method, params) in [
        ("research.walk_forward", wf_params),
        ("research.cpcv", cpcv_params),
        ("research.reality_check", rc_params),
    ] {
        let stopped = rig
            .core
            .handle_cancellable(Client::App, method, params, &cancelled)
            .unwrap_err();
        assert_eq!(stopped.code, ipc::BUSY, "{method}: {stopped:?}");
    }

    assert_bad_study_params_refused(&rig.core, s, e);
}

fn assert_walk_forward_parity(
    core: &Core,
    direct_req: &ap_backtest::StudyRequest,
    candles: &[ap_core::types::Candle],
    annualization: &ap_backtest::Annualization,
    s: i64,
    e: i64,
) -> Value {
    let never = std::sync::atomic::AtomicBool::new(false);
    let wf_params = json!({
        "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h",
        "start": s, "end": e,
        "initialCash": "100000.00", "feeBps": "4.0", "slippageBps": "3.0",
        "folds": 3, "trainRatio": 0.65
    });
    let wf = beside_the_trading_loop(core, "research.walk_forward", wf_params.clone());
    assert_eq!(wf["strategyId"], "ema_crossover", "{wf}");
    assert_eq!(wf["candleCount"], 320, "{wf}");
    assert_eq!(wf["folds"], 3, "{wf}");
    assert_eq!(wf["assumptions"]["bars"], "closed_only", "{wf}");
    assert_eq!(wf["assumptions"]["fillTiming"], "next_bar_open", "{wf}");
    assert_eq!(wf["assumptions"]["inMemoryOnly"], true, "{wf}");
    let direct_wf = ap_backtest::run_walk_forward_validation_cancellable(
        direct_req,
        candles,
        ProviderId::Kraken,
        now_ms(),
        annualization,
        Some(ap_backtest::WalkForwardConfig {
            folds: 3,
            train_ratio: 0.65,
        }),
        &never,
        None,
    )
    .unwrap();
    assert_eq!(
        wf["windows"].as_array().unwrap().len(),
        direct_wf.windows.len()
    );
    assert_eq!(
        wf["avgOutOfSampleSharpe"].as_f64().unwrap().to_bits(),
        direct_wf.avg_out_of_sample_sharpe.to_bits()
    );
    wf_params
}

fn assert_cpcv_parity(
    core: &Core,
    direct_req: &ap_backtest::StudyRequest,
    candles: &[ap_core::types::Candle],
    annualization: &ap_backtest::Annualization,
    s: i64,
    e: i64,
) -> Value {
    let never = std::sync::atomic::AtomicBool::new(false);
    let cpcv_params = json!({
        "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h",
        "start": s, "end": e,
        "initialCash": "100000.00", "feeBps": "4.0", "slippageBps": "3.0",
        "groups": 6, "testGroups": 2, "purgeBars": 1, "embargoBars": 1, "nTrials": 25
    });
    let cpcv = beside_the_trading_loop(core, "research.cpcv", cpcv_params.clone());
    assert_eq!(cpcv["candleCount"], 320, "{cpcv}");
    assert_eq!(cpcv["trialCount"], 25, "{cpcv}");
    assert_eq!(cpcv["gridTrialCount"], 9, "{cpcv}");
    assert_eq!(cpcv["assumptions"]["inMemoryOnly"], true, "{cpcv}");
    let direct_cpcv = ap_backtest::run_cpcv_validation_cancellable(
        direct_req,
        candles,
        ProviderId::Kraken,
        now_ms(),
        &ap_backtest::CpcvConfig {
            groups: 6,
            test_groups: 2,
            purge_bars: 1,
            embargo_bars: 1,
        },
        annualization,
        Some(25),
        &never,
        None,
    )
    .unwrap();
    assert_eq!(
        cpcv["pbo"].as_f64().unwrap().to_bits(),
        direct_cpcv.pbo.to_bits()
    );
    assert_eq!(
        cpcv["dsr"].as_f64().unwrap().to_bits(),
        direct_cpcv.dsr.to_bits()
    );
    cpcv_params
}

fn assert_reality_check_parity(
    core: &Core,
    direct_req: &ap_backtest::StudyRequest,
    candles: &[ap_core::types::Candle],
    annualization: &ap_backtest::Annualization,
    s: i64,
    e: i64,
) -> Value {
    let never = std::sync::atomic::AtomicBool::new(false);
    let rc_params = json!({
        "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h",
        "start": s, "end": e, "nTrials": 24,
        "initialCash": "100000.00", "feeBps": "4.0", "slippageBps": "3.0",
        "cpcvGroups": 6, "cpcvTestGroups": 2, "purgeBars": 5, "embargoBars": 5,
        "costMultipliers": ["1.0", "2.0", "3.0"]
    });
    let rc = beside_the_trading_loop(core, "research.reality_check", rc_params.clone());
    assert_eq!(rc["candleCount"], 320, "{rc}");
    assert_eq!(rc["reportedTrials"], 24, "{rc}");
    assert_eq!(rc["effectiveTrialCount"], 24, "{rc}");
    assert_eq!(rc["checks"].as_array().unwrap().len(), 8, "{rc}");
    assert_eq!(rc["costStress"].as_array().unwrap().len(), 3, "{rc}");
    assert_eq!(rc["assumptions"]["inMemoryOnly"], true, "{rc}");
    let direct_rc = ap_backtest::run_reality_check_cancellable(
        direct_req,
        candles,
        ProviderId::Kraken,
        now_ms(),
        &ap_backtest::CpcvConfig {
            groups: 6,
            test_groups: 2,
            purge_bars: 5,
            embargo_bars: 5,
        },
        annualization,
        24,
        &[1.0, 2.0, 3.0],
        &never,
        None,
    )
    .unwrap();
    assert_eq!(
        rc["pbo"].as_f64().unwrap().to_bits(),
        direct_rc.report.pbo.to_bits()
    );
    assert_eq!(
        rc["dsr"].as_f64().unwrap().to_bits(),
        direct_rc.report.dsr.to_bits()
    );
    rc_params
}

fn assert_bad_study_params_refused(core: &Core, s: i64, e: i64) {
    refused(
        core,
        "research.walk_forward",
        &[
            (
                json!({ "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h", "start": s, "end": e, "folds": 1 }),
                "folds",
            ),
            (
                json!({ "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h", "start": s, "end": e, "trainRatio": 0.95 }),
                "trainRatio",
            ),
        ],
    );
    refused(
        core,
        "research.cpcv",
        &[
            (
                json!({ "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h", "start": s, "end": e, "groups": 12, "testGroups": 4 }),
                "30",
            ),
            (
                json!({ "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h", "start": s, "end": e, "nTrials": 0 }),
                "nTrials",
            ),
        ],
    );
    refused(
        core,
        "research.reality_check",
        &[
            (
                json!({ "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h", "start": s, "end": e, "nTrials": 0 }),
                "nTrials",
            ),
            (
                json!({ "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h", "start": s, "end": e, "nTrials": 12, "costMultipliers": [] }),
                "costMultipliers",
            ),
            (
                json!({ "strategyRef": "ema_crossover", "symbol": "BTC", "timeframe": "1h", "start": s, "end": e, "nTrials": 12, "costMultipliers": ["0.1"] }),
                "costMultipliers",
            ),
        ],
    );
}

/// M-02: the history is read page by page, as the ledger has it. That does not wait
/// for the trading loop, and the trading loop does not wait for it.
#[test]
fn the_history_is_read_beside_the_trading_loop() {
    let rig = Rig::new("audit-query");
    rig.mark("60000");
    rig.trade("buy", "market", "0.01", None);
    rig.core.tick_once(later(now_ms(), 300));
    let ask = |params: Value| rig.core.handle(Client::App, "audit.query", params);

    let stored = {
        let service = rig.core.lock_service().unwrap();
        service.store().read_range(1, 1_000).unwrap()
    };
    let whole = beside_the_trading_loop(&rig.core, "audit.query", json!({ "limit": 200 }));
    let events = whole["events"].as_array().unwrap();
    assert!(stored.len() > 5, "{whole}");
    assert_eq!(events.len(), stored.len(), "{whole}");
    for (event, stored) in events.iter().zip(&stored) {
        assert_eq!(event["seq"], stored.seq);
        let book = stored.entry.event.book().map(|book| book.to_string());
        assert_eq!(event["book"], json!(book), "{event}");
        assert_eq!(event["entry"], json!(stored.entry));
    }
    let head = stored.len();
    assert_eq!(
        (&whole["nextSeq"], &whole["headSeq"]),
        (&Value::Null, &json!(head))
    );

    let (mut found, mut from) = (Vec::new(), json!(1));
    while !from.is_null() {
        let page = ask(json!({ "fromSeq": from, "limit": 2 })).unwrap();
        found.extend(page["events"].as_array().unwrap().iter().cloned());
        from = page["nextSeq"].clone();
    }
    assert_eq!(&found, events, "the pages are the whole");

    let fill = stored
        .iter()
        .find(|it| it.entry.event.kind() == "ORDER_FILLED")
        .expect("the order filled");
    let mut filters = json!({
        "kind": "ORDER_FILLED", "actor": fill.entry.actor.kind(),
        "client": fill.entry.caller_client, "book": "MANUAL",
    });
    let found = ask(filters.clone()).unwrap();
    let place = usize::try_from(fill.seq).unwrap() - 1;
    assert_eq!(found["events"], json!([events[place]]));
    filters["client"] = json!("mcp:hermes");
    let found = ask(filters).unwrap();
    assert_eq!(found["events"], json!([]));

    // A filter that means nothing is refused. An empty answer would say that there is
    // no such entry.
    refused(
        &rig.core,
        "audit.query",
        &[
            (json!({ "kind": "FILLED" }), "ORDER_FILLED"),
            (json!({ "actor": "ENGINE" }), "SYSTEM"),
            (json!({ "book": "BOT" }), "BOT:<ulid>"),
            (json!({ "limit": 0 }), "200"),
            (json!({ "limit": 201 }), "200"),
            (json!({ "fromSeq": 5, "toSeq": 4 }), "toSeq"),
            (json!({ "since": 5 }), "since"),
        ],
    );
    let (written, _) = written_after(&rig.core, head as u64);
    assert_eq!(written, [], "reading writes nothing");
}

/// T-04: the daemon places a bot's stop on its own account. A request that
/// arrives between the tick and the stop must not be named as its author.
#[test]
fn a_bots_stop_is_recorded_as_the_engines_whoever_called_last() {
    let rig = Rig::with_feed("stop-caller", true);
    let bot = running_bot(&rig.core);
    let start = now_ms();
    let mut seq = 0;
    for minute in 0..110 {
        let at = later(start, minute * 60_000);
        let price = 50_000 + 100 * (minute - 60).abs();
        rig.core.ingest_trade(
            "BTC/USD",
            price.to_string().parse().unwrap(),
            "1".parse().unwrap(),
            at,
        );
        for millis in [250, 500, 750] {
            let now = later(at, millis);
            {
                let mut service = rig.core.lock_service().unwrap();
                service.set_caller_client(Some("engine"));
                service.tick(now).unwrap();
                service.set_caller_client(Some("app"));
            }
            (_, seq) = written_after(&rig.core, seq);
            rig.core.protect_positions(now).unwrap();
            let (written, _) = written_after(&rig.core, seq);
            if written.is_empty() {
                continue;
            }
            assert_eq!(bot_book(&rig.core, bot).working.len(), 1, "one stop");
            for (kind, named) in written {
                assert_eq!(named, "engine", "{kind} of the stop");
            }
            return;
        }
    }
    panic!("the bot never needed a stop");
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Opens a core on `root` the way `serve_store` does, minus the socket.
fn open_core(root: &Path, live: bool) -> Core {
    open_core_with_config(root, live, AppConfig::default())
}

fn open_core_with_config(root: &Path, live: bool, config: AppConfig) -> Core {
    let store_path = root.join("ledger.sqlite");
    let context = LedgerContext {
        config,
        store_path: store_path.clone(),
        account: manual_account().unwrap(),
        timezone: "UTC".to_owned(),
        snapshot_every: None,
    };
    let (mut service, quotes) = open_service_with_quotes(&context, None).unwrap();
    service.set_caller_client(Some("engine"));
    let mut out = Output::new(false, Box::new(std::io::sink()));
    let (engine, bots) = open_engine(&store_path, &mut out).unwrap();
    Core::new(Parts {
        service,
        engine,
        bots,
        quotes,
        registry: InstrumentRegistry::load().unwrap(),
        endpoint: endpoint_for(&context),
        history_root: None,
        context,
        shutdown: Arc::new(Shutdown::default()),
        live,
    })
}

/// A throw-away folder for tests that call [`open_engine`] without a daemon.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-daemon-registry-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn store(&self) -> PathBuf {
        self.0.join("ledger.sqlite")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Creates a valid practice ledger at `store`, the way [`open_core`] does.
fn create_ledger(store: &Path) {
    let context = LedgerContext {
        config: AppConfig::default(),
        store_path: store.to_path_buf(),
        account: manual_account().unwrap(),
        timezone: "UTC".to_owned(),
        snapshot_every: None,
    };
    let _ = open_service_with_quotes(&context, None).unwrap();
}

/// One persisted bot as the registry stores it.
fn persisted_bot(n: u128) -> ap_engine::PersistedBot {
    ap_engine::PersistedBot {
        spec: BotSpec::new(
            BotId::from_parts(1, n).expect("id"),
            format!("bot {n}"),
            "BTC/USD",
            ap_core::enums::Timeframe::M5,
            "ema_crossover".parse::<StrategyId>().expect("strategy"),
            "0.01".parse::<Qty>().expect("qty"),
        ),
        state: BotState::Running,
        halt_reason: None,
    }
}

#[test]
fn open_engine_refuses_to_start_on_a_registry_io_error() {
    let temp = TempDir::new("registry-io");
    let store = temp.store();
    create_ledger(&store);
    let registry = RegistryFile::beside_ledger(&store);
    // A directory at the registry path makes reading fail with an I/O error
    // that is not `NotFound` on both Unix and Windows.
    std::fs::create_dir_all(registry.path()).unwrap();
    let mut out = Output::new(false, Box::new(std::io::sink()));
    let Err(error) = open_engine(&store, &mut out) else {
        panic!("an unreadable bot registry must keep the daemon from starting");
    };
    assert_eq!(error.kind(), ErrorKind::Config, "{error}");
    assert!(error.to_string().contains("bot registry"), "{error}");
    assert!(
        registry.path().is_dir(),
        "an I/O error must not move the registry aside"
    );
    assert!(
        !registry.path().with_extension("json.bad").exists(),
        "an I/O error must not move the registry aside"
    );
}

#[test]
fn open_engine_moves_a_corrupt_registry_aside_and_starts_empty() {
    let temp = TempDir::new("registry-corrupt");
    let store = temp.store();
    create_ledger(&store);
    let registry = RegistryFile::beside_ledger(&store);
    std::fs::write(registry.path(), "{ not json").unwrap();
    let capture = Capture::default();
    let mut out = capture.output();
    let (engine, file) = open_engine(&store, &mut out).unwrap();
    assert_eq!(file.path(), registry.path());
    assert!(engine.list().is_empty(), "a corrupt registry starts empty");
    assert!(!registry.path().exists(), "the corrupt registry must move");
    let aside = registry.path().with_extension("json.bad");
    assert!(
        aside.exists(),
        "the corrupt registry must sit at {}",
        aside.display()
    );
    let printed = capture.lines().join("\n");
    assert!(printed.contains("moved aside"), "{printed}");
    assert!(printed.contains("is not valid"), "{printed}");
}

#[test]
fn open_engine_adopts_a_legacy_bots_json_for_its_ledger() {
    let temp = TempDir::new("registry-legacy");
    let store = temp.store();
    create_ledger(&store);
    let registry = RegistryFile::beside_ledger(&store);
    let legacy = temp.path().join("bots.json");
    assert_ne!(
        registry.path(),
        legacy,
        "the per-ledger registry must not share the legacy name"
    );
    let bot = persisted_bot(7);
    RegistryFile::new(&legacy)
        .save(std::slice::from_ref(&bot))
        .unwrap();

    let capture = Capture::default();
    let mut out = capture.output();
    let (engine, file) = open_engine(&store, &mut out).unwrap();

    assert_eq!(file.path(), registry.path());
    assert!(
        registry.path().exists(),
        "the adopted registry must be at the per-ledger path"
    );
    assert!(
        !legacy.exists(),
        "the legacy bots.json must be moved, not copied"
    );
    let ids: Vec<BotId> = engine
        .list()
        .iter()
        .map(|record| record.spec().id)
        .collect();
    assert_eq!(ids, [bot.spec.id]);
    assert_eq!(registry.load().unwrap(), [bot]);
    let printed = capture.lines().join("\n");
    assert!(printed.contains("bots.json"), "{printed}");
    assert!(printed.contains(&path_text(registry.path())), "{printed}");
}

#[test]
fn open_engine_leaves_legacy_bots_json_alone_when_the_per_ledger_file_exists() {
    let temp = TempDir::new("registry-both");
    let store = temp.store();
    create_ledger(&store);
    let registry = RegistryFile::beside_ledger(&store);
    let legacy = temp.path().join("bots.json");
    assert_ne!(registry.path(), legacy);
    RegistryFile::new(&legacy)
        .save(&[persisted_bot(1)])
        .unwrap();
    let legacy_text = std::fs::read_to_string(&legacy).unwrap();
    let current = persisted_bot(2);
    registry.save(std::slice::from_ref(&current)).unwrap();

    let capture = Capture::default();
    let mut out = capture.output();
    let (engine, _file) = open_engine(&store, &mut out).unwrap();

    assert!(legacy.exists(), "a legacy bots.json must be left alone");
    assert_eq!(std::fs::read_to_string(&legacy).unwrap(), legacy_text);
    let ids: Vec<BotId> = engine
        .list()
        .iter()
        .map(|record| record.spec().id)
        .collect();
    assert_eq!(ids, [current.spec.id]);
    assert!(capture.lines().is_empty(), "{:?}", capture.lines());
}

/// F06: what keeps the bot list from being saved.
#[derive(Debug, Clone, Copy)]
enum SaveFault {
    /// Its temporary file cannot be written.
    Write,
    /// The temporary file cannot replace the list.
    Rename,
}

const SAVE_FAULTS: [SaveFault; 2] = [SaveFault::Write, SaveFault::Rename];

/// Puts a folder that is not empty where a file has to go.
fn block(path: &Path) {
    std::fs::create_dir(path).unwrap();
    std::fs::write(path.join("in-the-way"), "").unwrap();
}

impl SaveFault {
    fn begin(self, list: &RegistryFile) {
        match self {
            Self::Write => block(&list.path().with_extension("json.tmp")),
            Self::Rename => {
                if list.path().exists() {
                    let kept = list.path().with_extension("json.kept");
                    std::fs::rename(list.path(), kept).unwrap();
                }
                block(list.path());
            }
        }
    }

    /// The disk is well again, with the list it had before the fault.
    fn end(self, list: &RegistryFile) {
        match self {
            Self::Write => {
                std::fs::remove_dir_all(list.path().with_extension("json.tmp")).unwrap();
            }
            Self::Rename => {
                std::fs::remove_dir_all(list.path()).unwrap();
                let kept = list.path().with_extension("json.kept");
                if kept.exists() {
                    std::fs::rename(kept, list.path()).unwrap();
                }
            }
        }
    }
}

/// Where the daemon notes the stops that it could not save.
fn note_path(list: &RegistryFile) -> PathBuf {
    list.path().with_extension("json.unsaved")
}

/// The state of every bot, as `bots list` reports it.
fn states(core: &Core) -> Vec<String> {
    let reply = core.bots_list();
    let bots = reply["data"]["bots"].as_array().unwrap().iter();
    bots.map(|bot| bot["state"].as_str().unwrap().to_owned())
        .collect()
}

/// Sends one control to `bot`, or to every bot without one.
fn send(core: &Core, bot: Option<&str>, control: &str) -> Value {
    match bot {
        Some(id) => {
            core.bots_control(&json!({ "id": id, "control": control, "reason": "a drill" }))
        }
        None => core.engine_control(&json!({ "control": control })),
    }
}

fn create_trend_bot(core: &Core) -> Value {
    core.bots_create(&json!({
        "name": "trend", "symbol": "BTC/USD", "timeframe": "1m",
        "strategy": "ema_crossover", "qty": "0.01",
    }))
}

/// F06: a request that leads to trading takes effect only once it is saved.
#[test]
fn a_bot_is_not_put_to_work_before_that_is_saved() {
    for fault in SAVE_FAULTS {
        let rig = Rig::new("save-first");
        let list = RegistryFile::beside_ledger(&rig.store());
        let refused_then_done = |what: &str, request: &dyn Fn() -> Value| {
            let before = states(&rig.core);
            fault.begin(&list);
            let reply = request();
            assert_eq!(reply["outcome"], "failure", "{fault:?} {what}: {reply}");
            assert_eq!(states(&rig.core), before, "{fault:?} {what}: {reply}");
            for part in ["could not be saved", "nothing changed"] {
                assert!(reply.to_string().contains(part), "{part}: {reply}");
            }
            fault.end(&list);
            let next = open_core(&rig.root, false);
            assert_eq!(states(&next), before, "{fault:?} {what} after a restart");

            // The same request again, now that the disk is well.
            let reply = request();
            assert_eq!(reply["outcome"], "done", "{fault:?} {what}: {reply}");
            let next = open_core(&rig.root, false);
            assert_eq!(states(&next), states(&rig.core), "{fault:?} {what}");
            reply
        };

        let created = refused_then_done("create", &|| create_trend_bot(&rig.core));
        assert_eq!(states(&rig.core), ["created"], "one bot, not two");
        let id = created["data"]["bot"]["id"].as_str().unwrap();
        for (stop, control, bot, after) in [
            (None, "start", Some(id), "running"),
            (Some("halt"), "clear_halt", Some(id), "paused"),
            (None, "resume", Some(id), "running"),
            (Some("pause"), "resume", None, "running"),
        ] {
            if let Some(stop) = stop {
                assert_eq!(send(&rig.core, Some(id), stop)["outcome"], "done");
            }
            refused_then_done(control, &|| send(&rig.core, bot, control));
            assert_eq!(states(&rig.core), [after], "{fault:?} {control}");
        }
    }
}

/// F06: a stop does not wait for the disk, and a restart does not undo it.
#[test]
fn a_stop_holds_even_when_it_cannot_be_saved() {
    for fault in SAVE_FAULTS {
        for (control, one_bot, state) in [
            ("pause", true, "paused"),
            ("halt", true, "halted"),
            ("stop", true, "stopped"),
            ("pause", false, "paused"),
        ] {
            let rig = Rig::new("stop-first");
            let list = RegistryFile::beside_ledger(&rig.store());
            let id = running_bot(&rig.core).to_string();
            fault.begin(&list);
            let reply = send(&rig.core, one_bot.then_some(id.as_str()), control);
            assert_eq!(reply["outcome"], "done", "{fault:?} {control}: {reply}");
            for said in [&reply["data"]["warning"], &reply["text"]] {
                assert!(said.to_string().contains("could not be saved"), "{reply}");
            }
            assert_eq!(states(&rig.core), [state], "{fault:?} {control}");
            rig.core.look(now_ms());
            assert!(
                listed(&rig.core).contains(&"Bot list not saved".to_owned()),
                "{fault:?} {control}: {:?}",
                listed(&rig.core)
            );

            // The daemon dies before it can try again, and its list says RUNNING.
            fault.end(&list);
            let text = std::fs::read_to_string(list.path()).unwrap();
            assert!(text.contains("RUNNING"), "{text}");
            let next = open_core(&rig.root, false);
            assert_eq!(states(&next), [state], "{fault:?} {control} came back");
            let text = std::fs::read_to_string(list.path()).unwrap();
            assert!(!text.contains("RUNNING"), "{fault:?} {control}: {text}");
            assert!(!note_path(&list).exists(), "the list has it now");
        }
    }
}

/// F06: with neither the list nor the note of the stop on disk, the reply must
/// not look like a success, and a restart on that disk must not trade.
#[test]
fn a_stop_that_is_nowhere_on_disk_is_an_error_until_it_is_saved() {
    let rig = Rig::new("stop-nowhere");
    let list = RegistryFile::beside_ledger(&rig.store());
    let id = running_bot(&rig.core).to_string();
    SaveFault::Write.begin(&list);
    block(&note_path(&list));
    for attempt in ["first", "second"] {
        let reply = send(&rig.core, Some(&id), "stop");
        assert_eq!(reply["outcome"], "failure", "{attempt}: {reply}");
        for part in ["is stopped", "do not restart the daemon"] {
            assert!(reply.to_string().contains(part), "{part}: {reply}");
        }
        assert_eq!(states(&rig.core), ["stopped"], "{attempt}");
    }
    let next = open_core(&rig.root, false);
    assert_eq!(states(&next), ["halted"], "nobody knows whether it may run");
    let mut told = titles_after(&next, 1);
    told.sort();
    assert_eq!(told, ["Bot halted", "Bot list not saved"]);

    // The trading loop goes on, and tries again on every tick.
    rig.core.tick_once(now_ms());
    assert_eq!(rig.core.health_json()["pumpErrors"], 0);
    rig.core.look(now_ms());
    assert_eq!(listed(&rig.core), ["Bot list not saved"]);
    SaveFault::Write.end(&list);
    std::fs::remove_dir_all(note_path(&list)).unwrap();
    rig.core.tick_once(now_ms());
    rig.core.look(now_ms());
    assert!(listed(&rig.core).is_empty(), "{:?}", listed(&rig.core));
    assert_eq!(send(&rig.core, Some(&id), "stop")["outcome"], "done");
    assert_eq!(states(&open_core(&rig.root, false)), ["stopped"]);
}

/// F06: a bot that the engine halts by itself has nobody waiting for a reply.
#[test]
fn a_halt_by_the_engine_survives_a_restart_without_a_save() {
    let temp = TempDir::new("engine-halt");
    let store = temp.store();
    let list = RegistryFile::beside_ledger(&store);
    // An order of less than one lot cannot be placed, which halts the bot.
    let mut bot = persisted_bot(1);
    bot.spec.timeframe = ap_core::enums::Timeframe::M1;
    bot.spec.size = BotSize::Fixed {
        qty: "0.00000001".parse().unwrap(),
    };
    list.save(&[bot]).unwrap();
    let core = open_core(temp.path(), true);
    SaveFault::Write.begin(&list);
    let start = now_ms();
    for minute in 0..120 {
        let price = if minute < 60 {
            60_000 - 100 * minute
        } else {
            54_000 + 100 * (minute - 60)
        };
        let price = price.to_string().parse().unwrap();
        let at = later(start, minute * 60_000);
        core.ingest_trade("BTC/USD", price, "1".parse().unwrap(), at);
        if states(&core) != ["running"] {
            break;
        }
    }
    assert_eq!(states(&core), ["halted"]);
    core.look(now_ms());
    let mut alerts = listed(&core);
    alerts.sort();
    assert_eq!(alerts, ["Bot halted", "Bot list not saved"]);
    assert_eq!(core.health_json()["pumpErrors"], 0, "trading goes on");

    SaveFault::Write.end(&list);
    assert_eq!(states(&open_core(temp.path(), false)), ["halted"]);
}

/// F06: the reply to a request can be lost, so its sender repeats it.
#[test]
fn a_control_that_is_repeated_changes_nothing_and_succeeds() {
    let rig = Rig::new("repeated");
    let created = create_trend_bot(&rig.core);
    let id = created["data"]["bot"]["id"].as_str().unwrap();
    for (control, state) in [
        ("start", "running"),
        ("pause", "paused"),
        ("resume", "running"),
        ("halt", "halted"),
        ("clear_halt", "paused"),
        ("stop", "stopped"),
    ] {
        let first = send(&rig.core, Some(id), control);
        assert_eq!(first["outcome"], "done", "{control}: {first}");
        let params = json!({ "id": id, "control": control, "reason": "another reason" });
        let again = rig.core.bots_control(&params);
        assert_eq!(again["outcome"], "done", "{control}: {again}");
        assert_eq!(again["data"], first["data"], "{control}");
        assert!(again["text"].to_string().contains("already"), "{again}");
        assert_eq!(states(&rig.core), [state]);
    }
    // Only the state that was asked for makes it a repetition.
    let reply = send(&rig.core, Some(id), "start");
    assert_eq!(reply["outcome"], "failure", "a stopped bot: {reply}");
    create_trend_bot(&rig.core);
    let bots = rig.core.bots_list()["data"]["bots"].clone();
    let fresh = bots.as_array().unwrap().iter();
    let mut fresh = fresh.filter(|bot| bot["state"] == "created");
    let fresh = fresh.next().unwrap()["id"].as_str().unwrap();
    let reply = send(&rig.core, Some(fresh), "pause");
    assert_eq!(reply["outcome"], "failure", "a created bot: {reply}");
}

/// F06: the process can end between any two steps of a save.
#[test]
fn a_daemon_that_dies_during_a_save_starts_with_the_safer_list() {
    let rig = Rig::new("save-dies");
    let list = RegistryFile::beside_ledger(&rig.store());
    let note = note_path(&list);
    let restarted = || states(&open_core(&rig.root, false));
    let created = create_trend_bot(&rig.core);
    let id = created["data"]["bot"]["id"].as_str().unwrap();

    // A start: its new list was half written, or it had replaced the old one.
    std::fs::write(list.path().with_extension("json.tmp"), "{ \"version\"").unwrap();
    assert_eq!(restarted(), ["created"]);
    let mut started = list.load().unwrap();
    started[0].state = BotState::Running;
    list.save(&started).unwrap();
    assert_eq!(restarted(), ["running"]);
    let running = std::fs::read(list.path()).unwrap();

    // A stop: it was noted, or the list had it before the note was gone.
    assert_eq!(send(&rig.core, Some(id), "start")["outcome"], "done");
    assert_eq!(send(&rig.core, Some(id), "pause")["outcome"], "done");
    let paused = std::fs::read(list.path()).unwrap();
    for (listed, noted) in [(&running, &paused), (&paused, &running)] {
        std::fs::write(list.path(), listed).unwrap();
        std::fs::write(&note, noted).unwrap();
        assert_eq!(restarted(), ["paused"]);
        assert!(!note.exists());
    }

    // The note was half written.
    std::fs::write(list.path(), &running).unwrap();
    std::fs::write(&note, "{ \"version\"").unwrap();
    assert_eq!(restarted(), ["halted"]);
}

fn later(now: Timestamp, millis: i64) -> Timestamp {
    now.checked_add(SignedDuration::from_millis(millis))
        .unwrap()
}

#[test]
fn a_fault_stays_visible_after_the_daemon_recovers() {
    let rig = Rig::new("fault");
    rig.mark("60000");
    rig.trade("buy", "market", "0.05", None);

    // Another process holds SQLite's write lock past the 5 s busy timeout, so
    // the tick that should append the fill cannot.
    let blocker = rusqlite::Connection::open(rig.store()).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    rig.core.tick_once(later(now_ms(), 1_000));
    let during = rig.core.health_json();
    assert_eq!(during["pumpFailing"], true, "{during}");
    blocker.execute_batch("ROLLBACK").unwrap();

    rig.core.tick_once(later(now_ms(), 2_000));
    let after = rig.core.health_json();
    assert!(
        after["lastPumpError"]
            .as_str()
            .is_some_and(|text| text.contains("locked")),
        "a fault must not vanish on the next good tick: {after}"
    );
    assert_eq!(after["pumpErrors"], 1, "{after}");
    assert!(after["lastPumpErrorAt"].is_i64(), "{after}");
    assert_eq!(after["pumpFailing"], false, "{after}");
}

/// The manual book's BTC quantity, as `risk show` would count it.
fn btc(core: &Core) -> String {
    core.lock_service()
        .unwrap()
        .projection()
        .account(&manual_account().unwrap())
        .and_then(|account| account.ledger.books.get(&ap_core::BookId::Manual))
        .and_then(|book| book.positions.get("BTC/USD"))
        .map_or_else(
            || "0".to_owned(),
            |position| position.qty.amount().normalize().to_string(),
        )
}

#[test]
fn a_manual_order_in_live_mode_never_locks_the_account() {
    // `daemon run --live` with no bots: the feed prices BTC/USD in memory and
    // nothing has ever written a mark to the ledger (AP-002).
    let rig = Rig::new("live-manual");
    let start = now_ms();
    rig.core
        .ingest_mark("BTC/USD", "47755.0".parse().unwrap(), start);
    rig.trade("buy", "market", "0.01", None);
    rig.core.tick_once(later(now_ms(), 300));
    assert_eq!(btc(&rig.core), "0.01");

    let reply = rig
        .core
        .kill_set(&json!({ "level": "flatten", "reason": "drill" }), "app")
        .unwrap();
    assert_eq!(reply["outcome"], "done", "{reply}");
    rig.core.tick_once(later(now_ms(), 600));
    assert_eq!(btc(&rig.core), "0", "flatten left the position open");
    assert_eq!(rig.core.health_json()["pumpErrors"], 0);
}

#[test]
fn the_kill_switch_reports_the_reason_and_the_entry_the_ledger_holds() {
    let rig = Rig::new("kill-reason");
    rig.mark("60000");
    rig.trade("buy", "market", "0.05", None);
    rig.core.tick_once(later(now_ms(), 300));

    // Flatten writes more entries after the switch, so "the last entry" is not
    // the one that holds it. The control characters must not reach a terminal.
    let reply = rig
        .core
        .kill_set(
            &json!({ "level": "flatten", "reason": "spread blew\u{1b}[2J out\non BTC" }),
            "app",
        )
        .unwrap();
    assert_eq!(reply["outcome"], "done", "{reply}");
    let status = rig.core.kill_status(&json!({})).unwrap();
    for answer in [&reply, &status] {
        assert_eq!(
            answer["data"]["reason"], "spread blew [2J out on BTC",
            "{answer}"
        );
    }
    assert_eq!(reply["data"]["seq"], status["data"]["seq"]);
}

#[test]
fn a_mark_through_the_limit_fills_a_resting_order_when_no_feed_is_attached() {
    // Without a feed the operator's marks are the only market there is, and a
    // resting order has to be able to trade in it (AP-004).
    let rig = Rig::new("mark-fills");
    rig.mark("60000");
    rig.trade("buy", "limit", "0.01", Some("59000"));
    std::thread::sleep(Duration::from_millis(100));
    rig.core.tick_once(now_ms());
    for (price, expected) in [("59500", "0"), ("58900", "0.01")] {
        rig.mark(price);
        rig.core.tick_once(now_ms());
        assert_eq!(btc(&rig.core), expected, "after a mark at {price}");
    }
    assert_eq!(rig.core.health_json()["pumpErrors"], 0);
}

#[test]
fn a_feed_trade_fills_a_resting_order_and_a_typed_mark_does_not() {
    let rig = Rig::with_feed("feed-fills", true);
    let print = |price: &str, qty: &str| {
        rig.core.ingest_trade(
            "BTC/USD",
            price.parse().unwrap(),
            qty.parse().unwrap(),
            now_ms(),
        );
        rig.core.tick_once(now_ms());
        btc(&rig.core)
    };
    assert_eq!(print("60000", "1"), "0");
    rig.trade("buy", "limit", "0.01", Some("59000"));
    std::thread::sleep(Duration::from_millis(100));
    rig.core.tick_once(now_ms());

    rig.mark("58000");
    rig.core.tick_once(now_ms());
    assert_eq!(btc(&rig.core), "0", "nobody traded at 58000");
    assert_eq!(print("59500", "1"), "0", "above the limit");
    // Only what traded can fill.
    assert_eq!(print("58900", "0.004"), "0.004");
    assert_eq!(print("58900", "5"), "0.01");
    assert_eq!(rig.core.health_json()["pumpErrors"], 0);
}

/// Every fill as side, quantity and price, in order.
fn fills(core: &Core) -> Vec<(String, String, String)> {
    core.lock_service()
        .unwrap()
        .projection()
        .account(&manual_account().unwrap())
        .unwrap()
        .ledger
        .fills
        .values()
        .map(|fill| {
            (
                format!("{:?}", fill.side),
                fill.qty.amount().normalize().to_string(),
                fill.price.amount().normalize().to_string(),
            )
        })
        .collect()
}

fn fill(side: &str, qty: &str, price: &str) -> (String, String, String) {
    (side.to_owned(), qty.to_owned(), price.to_owned())
}

/// A book image of one level a side, as the Hyperliquid feed delivers it.
fn image(bid: &str, ask: &str, received_at: Timestamp) -> MarketEvent {
    let level = |price: &str| BookLevel::new(price.parse().unwrap(), "2".parse().unwrap());
    MarketEvent::BookSnapshot(BookSnapshot::new(
        "BTC/USD",
        ProviderId::Hyperliquid,
        vec![level(bid)],
        vec![level(ask)],
        None,
        received_at,
        None,
    ))
}

#[test]
fn the_daemon_trades_against_the_depth_the_venue_published() {
    // A recorded Hyperliquid book: 28.4 BTC offered at 43200.0, and 0.18335 BTC
    // bid at 43199.0 with the rest below it (AP-016).
    let recorded = include_str!("../../../ap-data/tests/fixtures/hyperliquid_ws/l2_book_btc.json");
    let parser = WsMessageParser::new(
        &["BTC/USD".to_owned()],
        &WsChannels::defaults(),
        Arc::new(ap_core::WallClock),
    )
    .unwrap();
    let event = parser.parse(recorded).unwrap().remove(0);
    let MarketEvent::BookSnapshot(book) = &event else {
        panic!("expected a book, got {event:?}");
    };
    let below = book.bids[1].price.amount().normalize().to_string();

    let rig = Rig::with_feed("published-depth", true);
    feed::deliver(&rig.core, &event);
    rig.core
        .ingest_mark("BTC/USD", "43199.5".parse().unwrap(), now_ms());
    for side in ["buy", "buy", "sell", "sell"] {
        rig.trade(side, "market", "0.1", None);
        std::thread::sleep(Duration::from_millis(100));
        rig.core.tick_once(now_ms());
    }
    assert_eq!(
        fills(&rig.core),
        [
            fill("Buy", "0.1", "43200"),
            fill("Buy", "0.1", "43200"),
            fill("Sell", "0.1", "43199"),
            fill("Sell", "0.08335", "43199"),
            fill("Sell", "0.01665", &below),
        ]
    );
}

#[test]
fn without_depth_a_market_order_pays_the_stated_slippage() {
    // Only a price is known, so the fill is 3 basis points worse than it, the
    // reference's rate, and not one tick (AP-016).
    let rig = Rig::new("assumed-depth");
    rig.mark("60000");
    rig.trade("buy", "market", "0.01", None);
    rig.core.tick_once(later(now_ms(), 300));
    rig.trade("sell", "market", "0.01", None);
    rig.core.tick_once(later(now_ms(), 600));
    assert_eq!(
        fills(&rig.core),
        [fill("Buy", "0.01", "60018"), fill("Sell", "0.01", "59982")]
    );
}

#[test]
fn depth_from_before_a_gap_in_the_feed_is_not_traded_against() {
    let rig = Rig::with_feed("old-depth", true);
    let now = now_ms();
    feed::deliver(&rig.core, &image("58999", "59000", later(now, -60_000)));
    rig.core
        .ingest_mark("BTC/USD", "60000".parse().unwrap(), now);
    rig.trade("buy", "market", "0.01", None);
    rig.core.tick_once(later(now_ms(), 300));
    assert_eq!(fills(&rig.core), [fill("Buy", "0.01", "60018")]);
}

#[test]
fn a_market_that_is_too_wide_is_refused_by_the_spread_check() {
    let rig = Rig::with_feed("wide", true);
    feed::deliver(&rig.core, &image("59000", "61000", now_ms()));
    rig.core
        .ingest_mark("BTC/USD", "60000".parse().unwrap(), now_ms());
    let preview = rig
        .core
        .order_preview(
            &json!({
                "book": "MANUAL", "symbol": "BTC/USD", "side": "buy",
                "orderType": "market", "qty": "0.01", "price": null, "reduceOnly": false,
            }),
            "app",
        )
        .unwrap();
    assert_eq!(preview["outcome"], "blocked", "{preview}");
    let blocked: Vec<&str> = preview["data"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|check| check["passed"] == false)
        .map(|check| check["rule"].as_str().unwrap())
        .collect();
    assert_eq!(blocked, ["SPREAD_THRESHOLD"], "{preview}");
}

#[test]
fn a_change_to_the_book_moves_the_price_an_order_pays() {
    // Kraken sends one image and then only what changed.
    let rig = Rig::with_feed("book-change", true);
    feed::deliver(&rig.core, &image("59999", "60001", now_ms()));
    let level =
        |price: &str, qty: &str| BookLevel::new(price.parse().unwrap(), qty.parse().unwrap());
    feed::deliver(
        &rig.core,
        &MarketEvent::BookDelta(BookDelta {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Kraken,
            bids: Vec::new(),
            asks: vec![level("60001", "0"), level("60007", "1")],
            venue_time: None,
            received_at: now_ms(),
            sequence: None,
        }),
    );
    rig.core
        .ingest_mark("BTC/USD", "60000".parse().unwrap(), now_ms());
    rig.trade("buy", "market", "0.01", None);
    rig.core.tick_once(later(now_ms(), 300));
    assert_eq!(fills(&rig.core), [fill("Buy", "0.01", "60007")]);
}

#[test]
fn health_says_how_old_each_book_is_and_whether_it_is_assumed() {
    let rig = Rig::with_feed("book-health", true);
    assert_eq!(rig.core.health_json()["books"], json!([]), "no price yet");

    let now = now_ms();
    let price = || "60000".parse().unwrap();
    rig.core.ingest_mark("BTC/USD", price(), now);
    assert_eq!(
        rig.core.health_json()["books"],
        json!([{ "symbol": "BTC/USD", "assumed": true, "ageMs": null }]),
        "a price without depth"
    );

    let book_after = |age_ms: i64| {
        feed::deliver(&rig.core, &image("59999", "60001", later(now, -age_ms)));
        rig.core.ingest_mark("BTC/USD", price(), now);
        let books = rig.core.health_json()["books"].clone();
        assert_eq!(books.as_array().unwrap().len(), 1, "{books}");
        let age = books[0]["ageMs"].as_i64().unwrap();
        assert!((age_ms..age_ms + 10_000).contains(&age), "{books}");
        books[0]["assumed"].as_bool().unwrap()
    };
    assert!(!book_after(2_000), "a book of two seconds ago is used");
    assert!(book_after(60_000), "one of a minute ago is not");

    let said = |assumed: bool, age_ms: Option<i64>| {
        book_text(&json!({ "symbol": "BTC/USD", "assumed": assumed, "ageMs": age_ms }))
    };
    assert_eq!(said(false, Some(300)), "book BTC/USD published 0.3 s ago");
    assert_eq!(
        said(true, Some(60_000)),
        "book BTC/USD assumed from the price; the last published one is 60 s old"
    );
    assert_eq!(
        said(true, None),
        "book BTC/USD assumed from the price; none was published"
    );
}

/// One bot's position, its working orders and its fills, as text.
struct BotBook {
    held: String,
    entry: Option<Price>,
    working: Vec<ap_core::types::Order>,
}

fn bot_book(core: &Core, bot: BotId) -> BotBook {
    let service = core.lock_service().unwrap();
    let book = ap_core::BookId::Bot(bot);
    let ledger = &service
        .projection()
        .account(&manual_account().unwrap())
        .unwrap()
        .ledger;
    let position = ledger
        .books
        .get(&book)
        .and_then(|state| state.positions.get("BTC/USD"));
    BotBook {
        held: position.map_or_else(
            || "0".to_owned(),
            |position| position.qty.amount().normalize().to_string(),
        ),
        entry: ledger
            .fills
            .values()
            .rfind(|fill| fill.book == book && fill.side == ap_core::enums::OrderSide::Buy)
            .map(|fill| fill.price),
        working: ledger
            .orders
            .iter()
            .filter(|(_, order)| order.book == book && order.phase.is_open())
            .map(|(id, _)| service.order(*id).unwrap().clone())
            .collect(),
    }
}

#[test]
fn a_bots_position_has_a_stop_until_the_bot_exits() {
    let rig = Rig::with_feed("bot-stop", true);
    let created = rig.core.bots_create(&json!({
        "name": "trend", "symbol": "BTC/USD", "timeframe": "1m",
        "strategy": "ema_crossover", "qty": "0.01",
    }));
    let id = created["data"]["bot"]["id"].as_str().unwrap().to_owned();
    let started = rig
        .core
        .bots_control(&json!({ "id": id, "control": "start" }));
    assert_eq!(started["outcome"], "done", "{started}");
    let bot: BotId = id.parse().unwrap();

    // An hour down, forty minutes up, then down again: the bot enters on the way
    // up and leaves on the way down, well above its stop.
    let price_at = |minute: i64| match minute {
        0..60 => 56_000 - 100 * minute,
        60..110 => 50_000 + 100 * (minute - 60),
        _ => 55_000 - 100 * (minute - 110),
    };
    let start = now_ms();
    let (mut protected, mut exited) = (false, false);
    for minute in 0..160 {
        let at = later(start, minute * 60_000);
        let price = price_at(minute).to_string().parse().unwrap();
        rig.core
            .ingest_trade("BTC/USD", price, "1".parse().unwrap(), at);
        // The daemon looks four times a second.
        for millis in [250, 500, 750] {
            rig.core.tick_once(later(at, millis));
        }
        let book = bot_book(&rig.core, bot);
        if book.held == "0" {
            assert!(book.working.is_empty(), "flat with {:?}", book.working);
            exited |= protected;
            continue;
        }
        assert!(!exited, "the bot entered twice");
        assert_eq!(book.held, "0.01");
        let [stop] = &book.working[..] else {
            panic!("minute {minute}: one stop expected, got {:?}", book.working);
        };
        assert_eq!(stop.order_type, ap_core::enums::OrderType::StopLoss);
        assert!(stop.reduce_only);
        assert_eq!(stop.qty.to_string(), "0.01");
        assert!(stop.stop_price.unwrap() < book.entry.unwrap());
        protected = true;
    }
    assert!(protected, "the bot never entered");
    assert!(exited, "the bot never left");
    assert_eq!(rig.core.health_json()["pumpErrors"], 0);
}

/// Creates a crossover bot on BTC minutes and starts it.
fn running_bot(core: &Core) -> BotId {
    let created = core.bots_create(&json!({
        "name": "trend", "symbol": "BTC/USD", "timeframe": "1m",
        "strategy": "ema_crossover", "qty": "0.01",
    }));
    let id = created["data"]["bot"]["id"].as_str().unwrap().to_owned();
    let started = core.bots_control(&json!({ "id": id, "control": "start" }));
    assert_eq!(started["outcome"], "done", "{started}");
    id.parse().unwrap()
}

/// Restarts a daemon with a crossover bot, after a market that fell for hours has
/// turned, and returns the minute in which the bot buys. With `asleep_before`, the
/// computer sleeps for three hours right before that minute, which is then the
/// last one.
async fn minute_of_entry(tag: &str, asleep_before: Option<i64>) -> Option<i64> {
    let first = Rig::with_feed(tag, true);
    let bot = running_bot(&first.core);
    let venue = super::super::windows::tests::falling_market().await;
    let windows = super::super::windows::tests::windows(&venue, &first.root);
    let core = open_core(&first.root, true);
    let start = now_ms();
    for minute in 0..40 {
        let woken = asleep_before == Some(minute);
        let slept = if woken { 3 * 3_600_000 } else { 0 };
        let at = later(start, minute * 60_000 + slept);
        let price = (53_000 + 100 * minute).to_string().parse().unwrap();
        core.ingest_trade("BTC/USD", price, "1".parse().unwrap(), at);
        if core.lock_engine().unwrap().needs_history() {
            assert!(core.fill_windows(&windows).await);
            assert!(!core.lock_engine().unwrap().needs_history());
        }
        for millis in [250, 500] {
            core.tick_once(later(at, millis));
        }
        assert_eq!(core.health_json()["pumpErrors"], 0);
        if bot_book(&core, bot).held != "0" {
            return Some(minute);
        }
        if woken {
            break;
        }
    }
    None
}

#[tokio::test]
async fn a_restarted_bot_trades_before_fifty_new_bars_have_closed() {
    let entered = minute_of_entry("bot-restart", None)
        .await
        .expect("forty bars of a rising market, no entry");
    assert!(entered > 1, "the past itself must not cause an order");
}

#[tokio::test]
async fn a_signal_from_before_the_computer_slept_is_not_acted_on() {
    // Awake, the bot buys when this minute's first trade closes the bar before it.
    let minute = minute_of_entry("bot-awake", None).await;
    assert!(minute.is_some());
    // The same trade three hours later closes the same bar, with a fresh price.
    assert_eq!(minute_of_entry("bot-asleep", minute).await, None);
}

#[tokio::test]
async fn a_gap_while_the_daemon_runs_is_loaded_from_the_venue() {
    let rig = Rig::with_feed("bot-gap", true);
    running_bot(&rig.core);
    let venue = super::super::windows::tests::falling_market().await;
    let windows = super::super::windows::tests::windows(&venue, &rig.root);
    let needs_history = || rig.core.lock_engine().unwrap().needs_history();
    let price: Price = "53000".parse().unwrap();
    // Three hours ago, so that the venue has closed every bar of this test.
    let start = ap_engine::bars::bucket_start(later(now_ms(), -3 * 3_600_000), 60_000);
    let see = |minute: i64| {
        let at = later(start, minute * 60_000 + 5_000);
        rig.core
            .ingest_trade("BTC/USD", price, "1".parse().unwrap(), at);
    };

    see(0);
    assert!(rig.core.fill_windows(&windows).await);
    see(1);
    assert!(!needs_history(), "minute 0 was seen live");

    see(121);
    assert!(needs_history(), "two hours are missing");
    assert!(rig.core.fill_windows(&windows).await);
    assert!(!needs_history());
    let until = later(start, 121 * 60_000);
    let asked = super::super::windows::tests::asked(&venue, until).await;
    assert_eq!(asked.last(), Some(&(121, 0)), "{asked:?}");
}

#[tokio::test]
async fn a_past_that_cannot_be_loaded_is_reported_and_asked_for_again() {
    let rig = Rig::with_feed("bot-no-past", true);
    running_bot(&rig.core);
    let down = wiremock::MockServer::start().await;
    let windows = super::super::windows::tests::windows(&down, &rig.root);
    let problem = || rig.core.health_json()["history"].clone();
    assert!(rig.core.fill_windows(&windows).await, "no price yet");
    assert!(problem().is_null());

    let start = now_ms();
    let price: Price = "53000".parse().unwrap();
    rig.core
        .ingest_trade("BTC/USD", price, "1".parse().unwrap(), start);
    assert!(!rig.core.fill_windows(&windows).await);
    // It stays until the bot has its bars: a good tick does not settle it, and
    // neither does a pass between two bars, when there is nothing to ask for.
    rig.core.tick_once(later(start, 60_000));
    assert!(rig.core.fill_windows(&windows).await);
    assert!(
        problem()
            .as_str()
            .is_some_and(|text| text.contains("BTC/USD 1m")),
        "{}",
        problem()
    );

    let venue = super::super::windows::tests::falling_market().await;
    let windows = super::super::windows::tests::windows(&venue, &rig.root);
    rig.core
        .ingest_trade("BTC/USD", price, "1".parse().unwrap(), later(start, 60_000));
    assert!(rig.core.fill_windows(&windows).await);
    assert!(!rig.core.lock_engine().unwrap().needs_history());
    assert!(problem().is_null(), "{}", problem());
}

/// Minutes of the past that the venue has before a [`PaperRun`] starts.
const PAST: i64 = 2_100;

/// The price in a minute of a market that swings by two percent and back every
/// 160 minutes.
fn swing(minute: i64) -> Price {
    let turns = f64::from(i32::try_from(minute).unwrap()) / 160.0;
    let price = 50_000.0 + 1_000.0 * (turns * std::f64::consts::TAU).sin();
    format!("{price:.0}").parse().unwrap()
}

#[test]
fn shadow_arena_reports_candidate_fills_without_submitting_them() {
    let start = later(ap_engine::bars::bucket_start(now_ms(), 60_000), 60_000);
    let run = |tag, shadow: &Value| {
        let rig = Rig::with_feed(tag, true);
        let created = rig.core.bots_create(&json!({
            "name": "trend", "symbol": "BTC/USD", "timeframe": "1m",
            "strategy": "ema_crossover", "qty": "0.01", "shadow": shadow,
        }));
        let id = created["data"]["bot"]["id"].as_str().unwrap();
        let started = rig
            .core
            .bots_control(&json!({ "id": id, "control": "start" }));
        assert_eq!(started["outcome"], "done", "{started}");
        let bot: BotId = id.parse().unwrap();
        for minute in 0..200 {
            let at = later(start, minute * 60_000);
            rig.core
                .ingest_trade("BTC/USD", swing(minute), "1".parse().unwrap(), at);
            rig.core.tick_once(later(at, 500));
        }
        let info = rig.core.bots_info(&json!({ "id": id }));
        let service = rig.core.lock_service().unwrap();
        let orders: Vec<_> = service
            .store()
            .read_range(1, 2_000)
            .unwrap()
            .into_iter()
            .filter_map(|row| {
                let ap_core::LedgerEvent::OrderSubmitted { book, order } = row.entry.event else {
                    return None;
                };
                assert_eq!(book, ap_core::BookId::Bot(bot));
                assert_eq!(row.entry.actor, ap_core::enums::Actor::Bot(bot));
                Some((order.side, order.order_type, order.qty))
            })
            .collect();
        assert!(service.store().verify().unwrap().is_intact());
        drop(service);
        if !shadow.as_array().unwrap().is_empty() {
            assert_ne!(bot_book(&rig.core, bot).held, "0");
            let newer = later(start, 200 * 60_000 + 1_000);
            rig.core
                .lock_service()
                .unwrap()
                .update_mark(
                    ap_core::enums::Actor::System,
                    "BTC/USD",
                    "51000".parse().unwrap(),
                    newer,
                    newer,
                )
                .unwrap();
            rig.core.tick_once(newer);
            let marked = rig.core.bots_info(&json!({ "id": id }));
            let scoreboard = &marked["data"]["shadow"];
            assert_eq!(scoreboard["barsCompared"], 200);
            assert!(scoreboard["liveEquityUsd"].is_null());
            assert!(scoreboard["candidates"][0]["divergenceBps"].is_null());
        }
        (info, orders)
    };

    let (baseline, baseline_orders) = run("shadow-arena-off", &json!([]));
    let (info, orders) = run(
        "shadow-arena-on",
        &json!(["ema_crossover", "macd_momentum"]),
    );
    let report = &info["data"]["shadow"];
    let candidates = report["candidates"]
        .as_array()
        .expect("the bot should report its shadow scoreboard");
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0]["matchingSignals"], report["barsCompared"]);
    assert!(candidates[0]["slippage"]["fills"].as_u64().unwrap() > 0);
    assert!(report["liveEquityUsd"].is_string());
    assert!(baseline["data"].get("shadow").is_none());
    assert!(
        !baseline_orders.is_empty(),
        "the paper control should trade"
    );
    assert_eq!(
        orders, baseline_orders,
        "shadow candidates must add zero OMS orders"
    );
    eprintln!("shadow scoreboard {report}");
}

/// One bot that traded on [`swing`], and the venue's candles of it.
struct PaperRun {
    rig: Rig,
    venue: wiremock::MockServer,
    /// When minute zero starts.
    start: Timestamp,
    /// When the run ended.
    end: Timestamp,
}

impl PaperRun {
    /// Trades `capital` for `minutes`; the computer sleeps in those of `asleep`.
    async fn new(tag: &str, capital: &str, minutes: i64, asleep: std::ops::Range<i64>) -> Self {
        let rig = Rig::with_feed(tag, true);
        let created = rig.core.bots_create(&json!({
            "name": "swinger", "symbol": "BTC/USD", "timeframe": "1m",
            "strategy": "ema_crossover", "capitalUsd": capital,
        }));
        let id = created["data"]["bot"]["id"].as_str().unwrap();
        let started = rig
            .core
            .bots_control(&json!({ "id": id, "control": "start" }));
        assert_eq!(started["outcome"], "done", "{started}");

        // Nobody asks this venue: the store has every bar.
        let venue = wiremock::MockServer::start().await;
        let start = later(ap_engine::bars::bucket_start(now_ms(), 60_000), 60_000);
        let run = Self {
            end: later(start, minutes * 60_000 + 500),
            rig,
            venue,
            start,
        };
        run.store_candles("history", minutes, swing);
        let windows = run.windows("");
        for minute in 0..minutes {
            if asleep.contains(&minute) {
                continue;
            }
            let at = later(start, minute * 60_000 + 1_000);
            let core = &run.rig.core;
            core.ingest_trade("BTC/USD", swing(minute), "1".parse().unwrap(), at);
            if core.lock_engine().unwrap().needs_history() {
                assert!(core.fill_windows(&windows).await);
            }
            for millis in [250, 500, 750] {
                core.tick_once(later(at, millis));
            }
        }
        run.rig.core.tick_once(run.end);
        assert_eq!(run.rig.core.health_json()["pumpErrors"], 0);
        run
    }

    /// Writes the venue's candles for `minutes` and [`PAST`] into `folder`.
    fn store_candles(&self, folder: &str, minutes: i64, price: impl Fn(i64) -> Price) {
        let bars: Vec<ap_data::Bar> = (-PAST..minutes)
            .map(|minute| {
                let (open_time, price) = (later(self.start, minute * 60_000), price(minute));
                ap_data::Bar {
                    symbol: "BTC/USD".to_owned(),
                    venue: ProviderId::Hyperliquid,
                    timeframe: ap_core::enums::Timeframe::M1,
                    open_time,
                    open: price,
                    high: price,
                    low: price,
                    close: price,
                    volume: "1".parse().unwrap(),
                    trades: Some(1),
                    received_at: later(open_time, 60_000),
                }
            })
            .collect();
        ap_data::HistoryStore::new(self.rig.root.join(folder))
            .append(&bars)
            .unwrap();
    }

    /// The history under `folder` of the run's own directory.
    fn windows(&self, folder: &str) -> Windows {
        super::super::windows::tests::windows(&self.venue, &self.rig.root.join(folder))
    }

    /// Runs `bots compare`, and returns its exit status, lines and data.
    async fn compare(&self, windows: &Windows) -> (u8, String, Value) {
        self.compare_at(windows, self.end).await
    }

    /// [`compare`](Self::compare), at another time than the end of the run.
    async fn compare_at(&self, windows: &Windows, now: Timestamp) -> (u8, String, Value) {
        let capture = Capture::default();
        let mut out = capture.output();
        let context = &self.rig.core.context;
        let done = super::super::compare::compare_bots(context, &[], windows, now, &mut out)
            .await
            .unwrap();
        let Outcome::Done { data } = done.outcome else {
            panic!("{:?}", done.outcome);
        };
        (done.exit, capture.lines().join("\n"), data)
    }
}

#[tokio::test]
async fn a_paper_run_is_the_same_as_its_backtest() {
    let run = PaperRun::new("compare-same", "5000", 400, 0..0).await;
    let (exit, text, data) = run.compare(&run.windows("")).await;
    let bot = &data["bots"][0];
    assert_eq!(exit, 0, "{text}");
    assert_eq!(data["withinCosts"], true, "{text}");
    let trades = &bot["trades"];
    assert!(trades["same"].as_u64().unwrap() >= 2, "{text}");
    for other in ["different", "paperOnly", "backtestOnly"] {
        assert_eq!(trades[other], 0, "{other}: {text}");
    }
    // The bar in which the bot was created closed before the first price.
    assert_eq!(
        bot["bars"],
        json!({ "closed": 401, "seen": 400, "missing": 0 })
    );
    assert_eq!(bot["closesApartBps"]["max"], 0.0);
    assert!(bot["worstPriceGapBps"].as_f64().unwrap() < 1.0, "{text}");
    assert!(text.contains("within the cost model"), "{text}");
    assert!(run.venue.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_trade_in_the_bar_that_is_not_over_does_not_count_yet() {
    let run = PaperRun::new("compare-now", "5000", 400, 0..0).await;
    let windows = run.windows("");
    let (_, _, data) = run.compare(&windows).await;
    let trade = data["bots"][0]["pairs"][0]["paper"].clone();
    // The minute in which the bot sold, and then the one in which it bought. The
    // backtest cannot have traded in either.
    for (bar, open) in [(&trade["exit"]["time"], 1), (&trade["entryTime"], 0)] {
        let bar = Timestamp::from_millisecond(bar.as_i64().unwrap()).unwrap();
        let (exit, text, data) = run.compare_at(&windows, later(bar, 30_000)).await;
        let trades = &data["bots"][0]["trades"];
        assert_eq!((exit, &trades["open"]), (0, &json!(open)), "{text}");
        assert!(!text.contains("different:"), "{text}");
        assert!(!text.contains("only in paper:"), "{text}");
    }
}

#[tokio::test]
async fn a_backtest_does_not_trade_while_the_computer_sleeps_either() {
    let awake = PaperRun::new("compare-awake", "5000", 400, 0..0).await;
    let (_, _, data) = awake.compare(&awake.windows("")).await;
    let first = data["bots"][0]["pairs"][0]["paper"]["entryTime"]
        .as_i64()
        .unwrap();
    let entry = (first - awake.start.as_millisecond()) / 60_000;

    // Asleep from before the signal of the first trade until well after it.
    let asleep = entry - 5..entry + 20;
    let run = PaperRun::new("compare-asleep", "5000", 400, asleep).await;
    let (exit, text, data) = run.compare(&run.windows("")).await;
    let bot = &data["bots"][0];
    assert_eq!(exit, 0, "{text}");
    // The bar before it was being built when the computer fell asleep.
    assert_eq!(bot["bars"]["seen"], 400 - 25 - 1, "{text}");
    let entries: Vec<i64> = bot["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| pair["paper"]["entryTime"].as_i64().unwrap())
        .map(|at| (at - run.start.as_millisecond()) / 60_000)
        .collect();
    assert!(!entries.contains(&entry), "{text}");
    for other in ["different", "paperOnly", "backtestOnly"] {
        assert_eq!(bot["trades"][other], 0, "{other}: {text}");
    }
}

#[tokio::test]
async fn trades_the_backtest_does_not_make_are_named_and_fail_the_comparison() {
    let run = PaperRun::new("compare-other", "5000", 400, 0..0).await;
    // A venue whose market stood still from the start of the run on.
    run.store_candles("other/history", 400, |minute| swing(minute.min(0)));
    let (exit, text, data) = run.compare(&run.windows("other")).await;
    assert_eq!(exit, 2, "{text}");
    assert_eq!(data["withinCosts"], false);
    assert_eq!(data["bots"][0]["trades"]["same"], 0, "{text}");
    assert!(text.contains("only in paper"), "{text}");
    assert!(text.contains("bps apart"), "the bars are to blame: {text}");
    assert!(text.contains("outside the cost model: swinger"), "{text}");
}

#[tokio::test]
async fn an_order_that_was_refused_explains_the_missing_trade() {
    // Nineteen thousand dollars is more than the five thousand one order may be.
    let run = PaperRun::new("compare-refused", "20000", 400, 0..0).await;
    let (exit, text, data) = run.compare(&run.windows("")).await;
    let pair = &data["bots"][0]["pairs"][0];
    assert_eq!(pair["agreement"], "BACKTEST_ONLY", "{text}");
    assert!(
        pair["reason"].as_str().unwrap().contains("refused"),
        "{pair}"
    );
    assert_eq!(exit, 2, "{text}");
}

#[test]
fn a_bot_is_sized_by_quantity_or_by_risk() {
    let rig = Rig::new("bot-size");
    let create = |extra: Value| {
        let mut params = json!({
            "name": "sized", "symbol": "BTC/USD", "timeframe": "1h",
            "strategy": "ema_crossover",
        });
        for (key, value) in extra.as_object().unwrap() {
            params[key] = value.clone();
        }
        rig.core.bots_create(&params)
    };

    let fixed = &create(json!({}))["data"]["bot"];
    assert_eq!(fixed["qty"], "0.01", "the size of a bot that names none");
    assert_eq!(fixed["stopAtr"], "2", "every bot has a stop");
    assert!(fixed["capitalUsd"].is_null(), "{fixed}");

    let by_risk = create(json!({ "capitalUsd": "5000", "riskPct": "0.5", "stopAtr": "1.8" }));
    let bot = &by_risk["data"]["bot"];
    assert_eq!(
        (&bot["capitalUsd"], &bot["riskPct"], &bot["stopAtr"]),
        (&json!("5000"), &json!("0.5"), &json!("1.8"))
    );
    assert!(bot["qty"].is_null(), "{bot}");
    assert!(
        by_risk["text"].to_string().contains("risk 0.5% of $5000"),
        "{by_risk}"
    );
    let defaults = &create(json!({ "capitalUsd": "5000" }))["data"]["bot"];
    assert_eq!(defaults["riskPct"], "1", "{defaults}");

    for (bad, why) in [
        (json!({ "capitalUsd": "0" }), "capital must be positive"),
        (
            json!({ "capitalUsd": "5000", "riskPct": "50" }),
            "risk per trade",
        ),
        (json!({ "stopAtr": "0" }), "stop distance"),
        (json!({ "capitalUsd": "lots" }), "capital"),
    ] {
        let reply = create(bad);
        assert_ne!(reply["outcome"], "done", "{reply}");
        assert!(reply.to_string().contains(why), "{why}: {reply}");
    }
}

/// Looks `times` times, one second apart, and returns the titles of what was told.
fn titles_after(core: &Core, times: i64) -> Vec<String> {
    let start = now_ms();
    (0..times)
        .flat_map(|second| core.look(later(start, second * 1_000)).told)
        .map(|alert| alert.title)
        .collect()
}

/// The titles of the alerts in the health reply.
fn listed(core: &Core) -> Vec<String> {
    let health = core.health_json();
    let alerts = health["alerts"].as_array().unwrap().iter();
    alerts
        .map(|alert| alert["title"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_bot_that_halts_is_an_alert_until_somebody_clears_it() {
    let rig = Rig::new("alert-bot");
    let bot = running_bot(&rig.core).to_string();
    assert!(titles_after(&rig.core, 3).is_empty());

    let control = |control: &str| {
        let reply = rig.core.bots_control(&json!({
            "id": bot, "control": control, "reason": "risk gate refused the order",
        }));
        assert_eq!(reply["outcome"], "done", "{reply}");
    };
    control("halt");
    let news = rig.core.look(now_ms());
    let [alert] = &news.told[..] else {
        panic!("{news:?}");
    };
    assert!(alert.critical);
    for part in ["trend", "BTC/USD", "1m", "risk gate refused the order"] {
        assert!(alert.message.contains(part), "{part}: {alert:?}");
    }
    assert!(titles_after(&rig.core, 3).is_empty(), "once is enough");
    assert_eq!(listed(&rig.core), ["Bot halted"]);

    // The bot remembers why it halted after the halt is cleared.
    control("clear_halt");
    assert_eq!(rig.core.look(now_ms()).ended.len(), 1);
    assert!(listed(&rig.core).is_empty());

    // A daemon that starts with a halted bot says so too.
    control("halt");
    let next = open_core(&rig.root, false);
    assert_eq!(titles_after(&next, 2), ["Bot halted"]);
}

#[test]
fn bots_info_tells_a_halt_from_one_that_was_cleared() {
    let rig = Rig::new("info-halt");
    let bot = running_bot(&rig.core).to_string();
    let said = |control: &str| {
        let params = json!({ "id": bot, "control": control, "reason": "a drill" });
        assert_eq!(rig.core.bots_control(&params)["outcome"], "done");
        rig.core.bots_info(&json!({ "id": bot }))["text"].to_string()
    };
    assert!(said("halt").contains("halted: a drill"));
    let cleared = said("clear_halt");
    assert!(!cleared.contains("halted: "), "{cleared}");
    // What stopped it once is still worth knowing.
    assert!(cleared.contains("last halt: a drill"), "{cleared}");
    let running = said("resume");
    assert!(!running.contains("halted: "), "{running}");
}

#[test]
fn a_loss_near_its_limit_is_an_alert_while_orders_are_still_taken() {
    let rig = Rig::new("alert-loss");
    rig.mark("60000");
    rig.trade("buy", "market", "0.05", None);
    rig.core.tick_once(later(now_ms(), 1_000));
    assert_eq!(btc(&rig.core), "0.05");
    assert!(titles_after(&rig.core, 2).is_empty());

    // Of $100,000, 1.6% is 80% of what one day may lose.
    let preview = || {
        rig.core
            .order_preview(
                &json!({
                    "book": "MANUAL", "symbol": "BTC/USD", "side": "buy",
                    "orderType": "market", "qty": "0.01", "reduceOnly": false,
                }),
                "app",
            )
            .unwrap()
    };
    rig.mark("27900");
    assert_eq!(titles_after(&rig.core, 2), ["Daily loss near its limit"]);
    assert_eq!(preview()["outcome"], "done");

    rig.mark("19000");
    assert_eq!(titles_after(&rig.core, 2), ["Daily loss limit reached"]);
    assert_eq!(listed(&rig.core), ["Daily loss limit reached"]);
    // And that is what the alert says: more risk is refused, an exit is not.
    assert_eq!(preview()["outcome"], "blocked");
    rig.trade("sell", "market", "0.05", None);
}

/// F03: a window that was switched on before F03, with no calendar to check it.
#[test]
fn a_blackout_window_without_a_calendar_is_an_alert_until_it_is_switched_off() {
    let rig = Rig::new("alert-blackout");
    let problem = |core: &Core| core.risk_status().unwrap()["blackoutProblem"].clone();
    assert!(titles_after(&rig.core, 2).is_empty());
    assert!(problem(&rig.core).is_null());

    let policy = |on: bool| ap_core::LedgerEvent::RiskPolicySet {
        policy: Box::new(ap_core::types::RiskPolicy {
            blackout_window_enabled: on,
            ..ap_core::types::RiskPolicy::default()
        }),
    };
    let record = |event| {
        ap_store::EventStore::open(rig.store())
            .unwrap()
            .append(&ap_core::LedgerEntry {
                at: now_ms(),
                actor: ap_core::enums::Actor::Operator,
                caller_client: None,
                account: manual_account().unwrap(),
                epoch: ap_core::Epoch::FIRST,
                correlation: None,
                causation_seq: None,
                event,
            })
            .unwrap();
    };
    record(policy(true));
    let core = open_core(&rig.root, false);
    let news = core.look(now_ms());
    let [alert] = &news.told[..] else {
        panic!("{news:?}");
    };
    assert!(alert.critical, "orders are refused now");
    assert_eq!(alert.title, "News blackout without a calendar");
    for part in ["no economic calendar is configured", "refused", "close"] {
        assert!(alert.message.contains(part), "{part}: {alert:?}");
    }
    assert_eq!(listed(&core), ["News blackout without a calendar"]);
    let said = problem(&core);
    assert!(said.to_string().contains("no economic calendar"), "{said}");

    record(policy(false));
    let core = open_core(&rig.root, false);
    assert!(titles_after(&core, 2).is_empty());
    assert!(problem(&core).is_null());
}

#[test]
fn a_daemon_that_cannot_use_its_ledger_says_so() {
    let rig = Rig::new("alert-loop");
    std::thread::scope(|scope| {
        let panicked = scope.spawn(|| {
            let _held = rig.core.service.lock().unwrap();
            panic!("a test poisons the ledger lock");
        });
        assert!(panicked.join().is_err());
    });
    let start = now_ms();
    let mut told = Vec::new();
    for second in 0..12 {
        let at = later(start, second * 1_000);
        rig.core.tick_once(at);
        told.extend(rig.core.look(at).told);
    }
    let [alert] = &told[..] else {
        panic!("{told:?}");
    };
    assert_eq!(alert.title, "Trading loop failing");
    assert!(alert.message.contains("poisoned"), "{alert:?}");
}

#[test]
fn a_trading_loop_that_hangs_with_the_ledger_is_noticed() {
    let rig = Rig::new("alert-hang");
    rig.core.tick_once(now_ms());
    // Whatever holds these never lets go, and a look must not wait for it.
    let _engine = rig.core.engine.lock().unwrap();
    let _ledger = rig.core.service.lock().unwrap();
    assert_eq!(titles_after(&rig.core, 40), ["Trading loop stopped"]);
}

#[test]
fn a_live_feed_that_brings_nothing_is_an_alert() {
    let rig = Rig::with_feed("alert-feed", true);
    let feed: &dyn feed::Ingest = &rig.core;
    feed.status("live on Hyperliquid (3 symbols)".to_owned());
    let start = now_ms();
    let mut told = Vec::new();
    for second in 0..130 {
        let at = later(start, second * 1_000);
        rig.core.tick_once(at);
        told.extend(rig.core.look(at).told);
    }
    let titles: Vec<&str> = told.iter().map(|alert| alert.title.as_str()).collect();
    assert_eq!(titles, ["Market feed silent"]);

    feed.mark("BTC/USD", "60000".parse().unwrap(), now_ms());
    assert_eq!(rig.core.look(now_ms()).ended.len(), 1);
}

#[tokio::test]
async fn bar_fidelity_live_trades_ignore_noisy_mids_skip_partial_first_bar_and_compare_within_1bp()
{
    let rig = Rig::with_feed("bar-fidelity-compare", true);
    let created = rig.core.bots_create(&json!({
        "name": "fidelity", "symbol": "BTC/USD", "timeframe": "1m",
        "strategy": "ema_crossover", "capitalUsd": "5000",
    }));
    let id = created["data"]["bot"]["id"].as_str().unwrap();
    let started = rig
        .core
        .bots_control(&json!({ "id": id, "control": "start" }));
    assert_eq!(started["outcome"], "done", "{started}");

    // Default BarSource::Trades is reported in health.
    assert_eq!(rig.core.health_json()["barSource"], "trades");

    let venue = wiremock::MockServer::start().await;
    let start = later(ap_engine::bars::bucket_start(now_ms(), 60_000), 60_000);
    let minutes: i64 = 120;
    let run = PaperRun {
        end: later(start, minutes * 60_000 + 500),
        rig,
        venue,
        start,
    };
    run.store_candles("history", minutes, swing);
    let windows = run.windows("");

    // Anchor live start mid-bucket (+37s into minute 0) so minute 0 is partial.
    run.rig
        .core
        .lock_engine()
        .unwrap()
        .set_started_at(later(start, 37_000));

    for minute in 0..minutes {
        let trade_at = if minute == 0 {
            later(start, 40_000)
        } else {
            later(start, minute * 60_000 + 10_000)
        };
        let core = &run.rig.core;
        let trade_px = swing(minute);
        core.ingest_trade("BTC/USD", trade_px, "1".parse().unwrap(), trade_at);
        // Push a noisy mid quote (+25 bps off-market) AFTER the last trade of the
        // minute: under BarSource::Trades this updates live quotes for
        // mark-to-market, NOT the forming bar's close.
        let noisy_mid = Price::try_from(
            (trade_px.amount() * rust_decimal::Decimal::from(10_025))
                / rust_decimal::Decimal::from(10_000),
        )
        .unwrap();
        core.ingest_mark("BTC/USD", noisy_mid, later(trade_at, 15_000));
        if core.lock_engine().unwrap().needs_history() {
            assert!(core.fill_windows(&windows).await);
        }
        for millis in [250, 500, 750] {
            core.tick_once(later(trade_at, millis));
        }
    }
    run.rig.core.tick_once(run.end);
    assert_eq!(run.rig.core.health_json()["pumpErrors"], 0);

    let (exit, text, data) = run.compare(&windows).await;
    assert_eq!(exit, 0, "{text}");
    let bot = &data["bots"][0];
    // Partial minute 0 was skipped (not counted in live seen bars) and backfilled
    // from venue candles before minute 1 closed.
    assert_eq!(bot["bars"]["seen"], minutes - 1, "{text}");
    // Close drift against venue candles must be 0.00 bps (<= 1 bp) despite +25 bps mids!
    assert!(
        text.contains("closes 0.00 bps from the venue's at the median, 0.00 at most"),
        "expected <= 1 bp (0.00 bps) close drift despite noisy mids, got:\n{text}"
    );
}

#[test]
fn bar_fidelity_mid_config_flag_restores_legacy_mid_bar_building() {
    let dir = TempDir::new("bar-fidelity-mid-rollback");
    let mut cfg = AppConfig::default();
    cfg.data.bar_source = ap_config::BarSource::Mid;
    let core = open_core_with_config(&dir.0, true, cfg);
    assert_eq!(core.health_json()["barSource"], "mid");
    running_bot(&core);

    let t0 = later(ap_engine::bars::bucket_start(now_ms(), 60_000), 60_000);
    core.ingest_mark("BTC/USD", "60000".parse().unwrap(), t0);
    // In Mid rollback mode, a mid quote alone opens a forming bar.
    assert!(
        core.lock_engine().unwrap().needs_history(),
        "mid rollback mode must fold ingest_mark into forming bars"
    );
}

fn mcp_caller(name: &str) -> Client {
    Client::Mcp(ap_api::ipc::McpClient {
        name: name.parse().unwrap(),
        id: ap_core::ClientId::from_bytes([9; 16]),
    })
}

/// M-03: the daemon keeps a light bucket per MCP client (Plan §9.4). The 16th read
/// inside the burst is refused with `RATE_LIMITED` and a wait, and another client
/// is not affected.
#[test]
fn rate_limit_mcp_reads_are_refused_per_client_with_retry_after_ms() {
    let rig = Rig::new("mcp-light-limit");
    let cancelled = Arc::new(AtomicBool::new(false));
    let hermes = mcp_caller("hermes");
    for call in 0..ap_api::limit::LIGHT_BURST {
        rig.core
            .handle_cancellable(hermes, "system.health", json!({}), &cancelled)
            .unwrap_or_else(|error| panic!("call {call} inside the burst: {error:?}"));
    }
    let refused = rig
        .core
        .handle_cancellable(hermes, "system.health", json!({}), &cancelled)
        .unwrap_err();
    assert_eq!(refused.code, ipc::RATE_LIMITED, "{refused:?}");
    let retry = refused.retry_after_ms().expect("retry_after_ms in data");
    assert!(retry > 0 && retry <= 1_000, "{retry}");

    let other = mcp_caller("claude-code");
    rig.core
        .handle_cancellable(other, "system.health", json!({}), &cancelled)
        .expect("another client has its own bucket");
}

/// M-03: heavy T0 compute has its own bucket per client. After the burst of two,
/// a third heavy request is refused, while light reads and other clients go on.
#[test]
fn rate_limit_mcp_heavy_compute_has_a_separate_bucket() {
    let rig = Rig::new("mcp-heavy-limit");
    let cancelled = Arc::new(AtomicBool::new(false));
    let hermes = mcp_caller("hermes");
    for call in 0..ap_api::limit::HEAVY_BURST {
        let error = rig
            .core
            .handle_cancellable(hermes, "research.backtest", json!({}), &cancelled)
            .unwrap_err();
        assert_ne!(error.code, ipc::RATE_LIMITED, "call {call}: {error:?}");
    }
    let refused = rig
        .core
        .handle_cancellable(hermes, "research.backtest", json!({}), &cancelled)
        .unwrap_err();
    assert_eq!(refused.code, ipc::RATE_LIMITED, "{refused:?}");
    let retry = refused.retry_after_ms().expect("retry_after_ms in data");
    assert!(retry > 1_000, "heavy refill is slower: {retry}");

    rig.core
        .handle_cancellable(hermes, "system.health", json!({}), &cancelled)
        .expect("light reads keep their bucket");
    let other = mcp_caller("claude-code");
    let other_error = rig
        .core
        .handle_cancellable(other, "research.backtest", json!({}), &cancelled)
        .unwrap_err();
    assert_ne!(other_error.code, ipc::RATE_LIMITED, "{other_error:?}");
}
