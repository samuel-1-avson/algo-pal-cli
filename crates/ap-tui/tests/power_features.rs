//! Integration tests for MTF 2×2 synchronized charts (#1), `DuckDB` `:sql` console (#4),
//! and live WS preview state + L2 order book rendering (#8).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use ap_core::enums::{OrderSide, ProviderId, Timeframe};
use ap_core::{Price, Qty};
use ap_data::{Bar, BookDelta, BookLevel, BookSnapshot, HistoryStore, MarketEvent, Tick};
use ap_tui::cmdline::parse as parse_cmdline;
use ap_tui::keymap::action_for_key;
use ap_tui::{
    Action, AppState, ColorCapability, InProcessClient, ResolveOptions, Theme, ThemeName,
    Workspace, execute_effect, reduce, render_with_theme, resolve as resolve_theme,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

struct TempHistoryDir {
    path: PathBuf,
}

impl TempHistoryDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("ap_tui_power_{prefix}_{pid}_{id}"));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp history dir");
        Self { path }
    }
}

impl Drop for TempHistoryDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn buffer_text(state: &mut AppState, width: u16, height: u16, no_color: bool) -> String {
    let _ = reduce(state, Action::ResizeTo { width, height });
    let theme = resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(no_color, ColorCapability::TrueColor),
    );
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test backend");
    terminal
        .draw(|frame| render_with_theme(frame, state, &theme))
        .expect("draw frame");
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn seed_store(store: &HistoryStore, anchor_ms: i64) {
    let mut bars = Vec::new();
    for (tf, step_ms, count) in [
        (Timeframe::M1, 60_000_i64, 40),
        (Timeframe::M15, 900_000_i64, 40),
        (Timeframe::H1, 3_600_000_i64, 40),
        (Timeframe::H4, 14_400_000_i64, 20),
    ] {
        let start_ms = anchor_ms - count * step_ms;
        for i in 0..count {
            let open_ms = start_ms + i * step_ms;
            let base = 90_000 + i * 25;
            bars.push(Bar {
                symbol: "BTC/USD".to_owned(),
                venue: ProviderId::Hyperliquid,
                timeframe: tf,
                open_time: Timestamp::from_millisecond(open_ms).expect("open ts"),
                open: Price::from_str(&format!("{base}.0")).expect("open"),
                high: Price::from_str(&format!("{}.5", base + 40)).expect("high"),
                low: Price::from_str(&format!("{}.0", base - 30)).expect("low"),
                close: Price::from_str(&format!("{}.25", base + 15)).expect("close"),
                volume: Qty::from_str("12.5").expect("vol"),
                trades: Some(50),
                received_at: Timestamp::from_millisecond(open_ms + step_ms).expect("recv ts"),
            });
        }
    }
    store.append(&bars).expect("append bars");
}

#[test]
fn mtf_grid_loads_all_four_timeframes_and_syncs_crosshair() {
    let dir = TempHistoryDir::new("mtf");
    let store = HistoryStore::new(&dir.path);
    let anchor_ms: i64 = 1_767_520_000_000;
    seed_store(&store, anchor_ms);
    let client = InProcessClient::with_store(store);

    let mut state = AppState::new();
    let now = Timestamp::from_millisecond(anchor_ms).expect("anchor ts");
    let cmd = parse_cmdline(":mtf BTC/USD 1m,15m,1h,4h").expect("parse :mtf");
    let actions = cmd.into_actions(now).expect("actions");
    for action in actions {
        for effect in reduce(&mut state, action) {
            if let Some(reply) = execute_effect(&client, &effect) {
                let _ = reduce(&mut state, reply);
            }
        }
    }

    assert!(state.data().mtf.enabled);
    assert_eq!(state.workspace(), Workspace::Markets);
    assert_eq!(state.data().mtf.panes.len(), 4);
    let initial_cross = state
        .data()
        .mtf
        .crosshair_time_ms
        .expect("initial crosshair");

    // Step synchronized crosshair left with `,` keybinding
    let comma = KeyEvent::new(KeyCode::Char(','), KeyModifiers::NONE);
    let step_action = action_for_key(comma).expect("comma bound to step crosshair left");
    let _ = reduce(&mut state, step_action);
    let moved_cross = state.data().mtf.crosshair_time_ms.expect("moved crosshair");
    assert!(moved_cross < initial_cross, "crosshair should move earlier");

    // Step back right with `.`
    let dot = KeyEvent::new(KeyCode::Char('.'), KeyModifiers::NONE);
    let step_right = action_for_key(dot).expect("dot bound to step crosshair right");
    let _ = reduce(&mut state, step_right);
    assert_eq!(state.data().mtf.crosshair_time_ms, Some(initial_cross));

    let screen = buffer_text(&mut state, 200, 60, false);
    assert!(screen.contains("MTF 2×2"), "MTF header missing:\n{screen}");
    assert!(screen.contains("[1M]"), "1M tile missing:\n{screen}");
    assert!(screen.contains("[15M]"), "15M tile missing:\n{screen}");
    assert!(screen.contains("[1H]"), "1H tile missing:\n{screen}");
    assert!(screen.contains("[4H]"), "4H tile missing:\n{screen}");

    // Ensure NO_COLOR renders cleanly too
    let plain_screen = buffer_text(&mut state, 200, 60, true);
    assert!(plain_screen.contains("MTF 2×2"));

    // Toggle off via `f`
    let f_key = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);
    let toggle_action = action_for_key(f_key).expect("f bound to toggle MTF");
    let _ = reduce(&mut state, toggle_action);
    assert!(!state.data().mtf.enabled);
}

#[test]
fn duckdb_sql_console_queries_history_and_clears_cleanly() {
    let dir = TempHistoryDir::new("sql");
    let store = HistoryStore::new(&dir.path);
    let anchor_ms: i64 = 1_767_520_000_000;
    seed_store(&store, anchor_ms);
    let client = InProcessClient::with_store(store);

    let mut state = AppState::new();
    let now = Timestamp::from_millisecond(anchor_ms).expect("ts");
    let cmd =
        parse_cmdline(":sql SELECT timeframe, COUNT(*) AS bars FROM candles GROUP BY 1 ORDER BY 1")
            .expect("parse :sql");
    for action in cmd.into_actions(now).expect("actions") {
        for effect in reduce(&mut state, action) {
            if let Some(reply) = execute_effect(&client, &effect) {
                let _ = reduce(&mut state, reply);
            }
        }
    }

    assert_eq!(state.workspace(), Workspace::Research);
    let result = state.data().sql_result.as_ref().expect("sql result stored");
    assert_eq!(result.response.rows.len(), 4);

    let screen = buffer_text(&mut state, 160, 48, false);
    assert!(
        screen.contains("DUCKDB SQL CONSOLE"),
        "SQL title missing:\n{screen}"
    );
    assert!(screen.contains("4h"), "row content missing:\n{screen}");

    // Mutating SQL must fail cleanly and never crash the state tree
    let drop_cmd = parse_cmdline(":sql DROP TABLE candles").expect("parse drop");
    for action in drop_cmd.into_actions(now).expect("actions") {
        for effect in reduce(&mut state, action) {
            if let Some(reply) = execute_effect(&client, &effect) {
                let Action::Answered { answer, .. } = &reply else {
                    panic!("expected a named answer, got {reply:?}");
                };
                assert!(matches!(answer.as_ref(), Action::RequestFailed { .. }));
                let _ = reduce(&mut state, reply);
            }
        }
    }
    assert!(state.data().last_error.is_some());

    // `:sql clear` returns Report to empty/backtest mode
    let clear_cmd = parse_cmdline(":sql clear").expect("parse :sql clear");
    for action in clear_cmd.into_actions(now).expect("actions") {
        let _ = reduce(&mut state, action);
    }
    assert!(state.data().sql_result.is_none());
}

#[test]
#[allow(clippy::too_many_lines)]
fn live_ws_events_update_watchlist_order_book_and_bars_without_fabricating() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    let _ = reduce(&mut state, Action::EnableLiveFeed(ProviderId::Hyperliquid));

    let recv = Timestamp::from_millisecond(1_767_225_660_000).expect("ts");
    let tick = MarketEvent::Tick(Tick {
        symbol: "BTC/USD".to_owned(),
        venue: ProviderId::Hyperliquid,
        last: Some(Price::from_str("96500.5").expect("px")),
        bid: Some(Price::from_str("96500.0").expect("bid")),
        ask: Some(Price::from_str("96501.0").expect("ask")),
        bid_qty: None,
        ask_qty: None,
        open_24h: None,
        venue_time: Some(recv),
        received_at: recv,
        sequence: Some(1),
    });
    let _ = reduce(&mut state, Action::LiveMarketEvent(Box::new(tick)));

    let snapshot = MarketEvent::BookSnapshot(BookSnapshot::new(
        "BTC/USD",
        ProviderId::Hyperliquid,
        vec![
            BookLevel::new(
                Price::from_str("96500").expect("b1"),
                Qty::from_str("2.5").expect("q1"),
            ),
            BookLevel::new(
                Price::from_str("96490").expect("b2"),
                Qty::from_str("5.0").expect("q2"),
            ),
        ],
        vec![
            BookLevel::new(
                Price::from_str("96502").expect("a1"),
                Qty::from_str("1.5").expect("q3"),
            ),
            BookLevel::new(
                Price::from_str("96510").expect("a2"),
                Qty::from_str("4.0").expect("q4"),
            ),
        ],
        Some(recv),
        recv,
        Some(10),
    ));
    let _ = reduce(&mut state, Action::LiveMarketEvent(Box::new(snapshot)));

    // Delta removes 96502 and adds tighter 96501.5 ask
    let delta = MarketEvent::BookDelta(BookDelta {
        symbol: "BTC/USD".to_owned(),
        venue: ProviderId::Hyperliquid,
        bids: Vec::new(),
        asks: vec![
            BookLevel::new(Price::from_str("96502").expect("rm"), Qty::ZERO),
            BookLevel::new(
                Price::from_str("96501.5").expect("add"),
                Qty::from_str("3.2").expect("q"),
            ),
        ],
        venue_time: Some(recv),
        received_at: recv,
        sequence: Some(11),
    });
    let _ = reduce(&mut state, Action::LiveMarketEvent(Box::new(delta)));

    // Closed live bar populates active chart
    let bar = MarketEvent::Bar(Bar {
        symbol: "BTC/USD".to_owned(),
        venue: ProviderId::Hyperliquid,
        timeframe: Timeframe::M1,
        open_time: Timestamp::from_millisecond(1_767_225_600_000).expect("open"),
        open: Price::from_str("96400").expect("o"),
        high: Price::from_str("96550").expect("h"),
        low: Price::from_str("96380").expect("l"),
        close: Price::from_str("96500.5").expect("c"),
        volume: Qty::from_str("18.4").expect("v"),
        trades: Some(25),
        received_at: recv,
    });
    let _ = reduce(&mut state, Action::LiveMarketEvent(Box::new(bar)));

    let book = state
        .data()
        .live
        .book_for("BTC/USD")
        .expect("live book exists");
    assert_eq!(
        book.asks[0].price,
        Price::from_str("96501.5").expect("new best ask")
    );
    assert!(
        !book
            .asks
            .iter()
            .any(|l| l.price == Price::from_str("96502").expect("removed")),
        "zero-qty ask delta should remove level"
    );

    // Other unreceived watchlist symbols stay unpopulated (no fabricated quotes)
    let _unused: BTreeMap<String, _> = state.data().live.quotes.clone();
    assert!(state.data().live.quote_for("SOL/USD").is_none());

    let screen = buffer_text(&mut state, 200, 60, false);
    assert!(
        screen.contains("LIVE L2"),
        "live book badge missing:\n{screen}"
    );
    assert!(
        screen.contains("96501.5"),
        "live ask price missing:\n{screen}"
    );
    assert!(
        screen.contains("● LIVE"),
        "live watchlist badge missing:\n{screen}"
    );
    assert!(!matches!(OrderSide::Buy, OrderSide::Sell));
}
