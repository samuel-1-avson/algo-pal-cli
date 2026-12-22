//! B-18: the shipped TUI can load market data into Markets.
//!
//! Covers the whole keyboard path without a terminal: `Enter` on a watchlist
//! row and `:candles` both become one `LoadCandles` effect with a window that
//! ends at the shell-supplied instant; the once-per-second clock and toast
//! ticks; and the in-process client's single-venue rule over a real on-disk
//! history store with two venues for the same symbol.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp,
    clippy::print_stderr
)]

use std::fs;
use std::path::{Path, PathBuf};

use ap_api::{ApiClient, ApiError, BacktestRunRequest, CandlesQuery, CandlesResponse};
use ap_backtest::BacktestRequest;
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_core::{Price, Qty};
use ap_data::{Bar, HistoryStore, MarketEvent};
use ap_strategy::StrategyId;
use ap_tui::workspaces::markets;
use ap_tui::{
    Action, AppState, Effect, InProcessClient, Keymap, UtcClock, Workspace, clock_actions,
    execute_effect, normal_mode_action, reduce,
};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use jiff::Timestamp;

/// `2026-01-01T00:00:00Z`, the workspace's frozen test epoch.
const OPEN_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("valid instant")
}

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

/// Feeds one terminal event through the shell's normal-mode translation and
/// the reducer, exactly as the event loop does.
fn press(state: &mut AppState, code: KeyCode, now: Timestamp) -> Vec<Effect> {
    let keymap = Keymap::default();
    normal_mode_action(&key(code), &keymap, now)
        .map_or_else(Vec::new, |action| reduce(state, action))
}

fn markets_state() -> AppState {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    let _ = reduce(
        &mut state,
        Action::ResizeTo {
            width: 200,
            height: 60,
        },
    );
    state
}

fn only_candles_query(effects: &[Effect]) -> &CandlesQuery {
    match effects {
        [effect] => match effect.call() {
            Effect::Candles(query) => query,
            other => panic!("expected a candle effect, got {other:?}"),
        },
        other => panic!("expected exactly one candle effect, got {other:?}"),
    }
}

#[test]
fn enter_on_the_focused_watchlist_loads_the_selected_symbol() {
    let mut state = markets_state();
    assert_eq!(
        state
            .panes()
            .iter()
            .find(|pane| pane.id == state.focus())
            .map(|pane| pane.title),
        Some("Watchlist"),
        "Markets opens with the watchlist focused"
    );
    let now = instant(OPEN_MS);

    let effects = press(&mut state, KeyCode::Enter, now);
    let query = only_candles_query(&effects);
    assert_eq!(
        query.symbol, "BTC/USD",
        "row 0 is the first watchlist symbol"
    );
    assert_eq!(query.timeframe, Timeframe::H1);
    assert_eq!(query.end, now);
    assert_eq!(query.start, instant(OPEN_MS - 500 * HOUR_MS));
    assert_eq!(query.venue, None, "the client picks one stored venue");
    assert_eq!(query.limit, None);

    // `Down` selects the next row; `Enter` then loads that symbol.
    assert!(press(&mut state, KeyCode::Down, now).is_empty());
    let effects = press(&mut state, KeyCode::Enter, now);
    assert_eq!(only_candles_query(&effects).symbol, "ETH/USD");
}

#[test]
fn enter_opens_only_a_selected_watchlist_row() {
    // Research is the start workspace; Enter has no open action there.
    let mut state = AppState::new();
    assert!(press(&mut state, KeyCode::Enter, instant(OPEN_MS)).is_empty());

    // In Markets, but focused on the chart.
    let mut state = markets_state();
    let _ = reduce(&mut state, Action::FocusPaneNamed("Chart".into()));
    assert!(press(&mut state, KeyCode::Enter, instant(OPEN_MS)).is_empty());

    // The selection clamps at the last symbol instead of walking past it, so
    // Enter always resolves the row the highlight sits on.
    let mut state = markets_state();
    for _ in 0..5_000 {
        let _ = reduce(&mut state, Action::SelectRow(1));
    }
    let selected = state
        .selected_watch_symbol()
        .expect("the last watchlist row stays selectable");
    let effects = press(&mut state, KeyCode::Enter, instant(OPEN_MS));
    assert_eq!(only_candles_query(&effects).symbol, selected);
}

#[test]
fn the_candles_command_switches_to_markets_and_loads_history() {
    let mut state = AppState::new();
    let effects = reduce(
        &mut state,
        Action::CommandLineSubmit {
            input: ":candles ETH/USD --tf 15m --limit 96".into(),
            now: instant(OPEN_MS),
        },
    );
    assert_eq!(state.workspace(), Workspace::Markets);
    let query = only_candles_query(&effects);
    assert_eq!(query.symbol, "ETH/USD");
    assert_eq!(query.timeframe, Timeframe::M15);
    assert_eq!(query.start, instant(OPEN_MS - 96 * 15 * 60_000));
    assert_eq!(query.end, instant(OPEN_MS));
}

#[test]
fn the_clock_and_toast_ticks_advance_once_per_second() {
    let mut last = None;
    // 14:32:07.250 UTC on the frozen test day.
    let first = instant(OPEN_MS + ((14 * 60 + 32) * 60 + 7) * 1_000 + 250);

    let actions = clock_actions(&mut last, first);
    let floored = |millis: i64| instant(millis - millis.rem_euclid(1_000));
    assert_eq!(
        actions,
        vec![
            Action::SetClock(UtcClock::new(14, 32, 7).unwrap()),
            Action::SetMarketClock(floored(first.as_millisecond())),
            Action::Tick
        ]
    );
    // Further wake-ups inside the same second do nothing.
    assert!(clock_actions(&mut last, instant(first.as_millisecond() + 700)).is_empty());
    // The next second ticks again.
    let next = clock_actions(&mut last, instant(first.as_millisecond() + 750));
    assert_eq!(
        next,
        vec![
            Action::SetClock(UtcClock::new(14, 32, 8).unwrap()),
            Action::SetMarketClock(floored(first.as_millisecond() + 750)),
            Action::Tick
        ]
    );
}

#[test]
fn ticks_expire_a_toast_and_the_clock_reaches_the_status_bar() {
    let mut state = AppState::new();
    let _ = reduce(
        &mut state,
        Action::Notify {
            severity: ap_tui::ToastSeverity::Info,
            message: "hello".into(),
        },
    );
    assert_eq!(state.toasts().len(), 1);

    let mut last = None;
    let ttl = ap_tui::ToastSeverity::Info.ttl_ticks();
    for second in 0..=i64::try_from(ttl).unwrap() {
        for action in clock_actions(&mut last, instant(OPEN_MS + second * 1_000)) {
            let _ = reduce(&mut state, action);
        }
    }
    assert_eq!(
        state.toasts().len(),
        0,
        "the info toast expired after its ttl"
    );
    assert_eq!(
        state.status().clock,
        UtcClock::new(0, 0, u8::try_from(ttl).unwrap()),
        "the status bar shows the injected wall clock"
    );
}

// ---------------------------------------------------------------------------
// Timeframe shortcuts: `1`–`5` and `Shift+↑/↓`
// ---------------------------------------------------------------------------

/// Feeds one key with explicit modifiers, the way [`press`] does for plain
/// keys.
fn press_with(
    state: &mut AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
    now: Timestamp,
) -> Vec<Effect> {
    let keymap = Keymap::default();
    normal_mode_action(&Event::Key(KeyEvent::new(code, modifiers)), &keymap, now)
        .map_or_else(Vec::new, |action| reduce(state, action))
}

/// Stores an empty window so the next timeframe key has a series to keep.
fn store_window(state: &mut AppState, symbol: &str, timeframe: Timeframe) {
    let _ = reduce(
        state,
        Action::CandlesLoaded(Box::new(CandlesResponse {
            symbol: symbol.to_owned(),
            timeframe,
            venue: None,
            candles: Vec::new(),
        })),
    );
}

#[test]
fn a_live_bar_only_lands_in_a_series_from_its_own_venue() {
    /// The chart-side shape of a closed venue bar.
    fn candle(bar: &Bar) -> Candle {
        Candle {
            time: bar.open_time,
            open: bar.open,
            high: bar.high,
            low: bar.low,
            close: bar.close,
            volume: bar.volume,
            trades: bar.trades,
        }
    }

    let mut state = markets_state();
    // The chart is showing Hyperliquid's hourly history with a live feed on.
    let _ = reduce(&mut state, Action::EnableLiveFeed(ProviderId::Hyperliquid));
    let _ = reduce(
        &mut state,
        Action::CandlesLoaded(Box::new(CandlesResponse {
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::H1,
            venue: Some(ProviderId::Hyperliquid),
            candles: vec![candle(&hourly_bar(ProviderId::Hyperliquid, 0, "100", 0))],
        })),
    );

    // A Coinbase bar would draw a move Hyperliquid never printed.
    let _ = reduce(
        &mut state,
        Action::LiveMarketEvent(Box::new(MarketEvent::Bar(hourly_bar(
            ProviderId::Coinbase,
            1,
            "200",
            0,
        )))),
    );
    let series = state.data().candles.as_ref().expect("chart loaded");
    assert_eq!(series.candles.len(), 1, "another venue's bar is ignored");
    assert_eq!(series.venue, Some(ProviderId::Hyperliquid));

    // The feed's own venue appends.
    let _ = reduce(
        &mut state,
        Action::LiveMarketEvent(Box::new(MarketEvent::Bar(hourly_bar(
            ProviderId::Hyperliquid,
            1,
            "101",
            0,
        )))),
    );
    let series = state.data().candles.as_ref().expect("chart loaded");
    assert_eq!(series.candles.len(), 2, "the streaming venue's bar appends");
    assert_eq!(
        series.candles.last().map(|bar| bar.close),
        Some(Price::try_from("101").unwrap())
    );
}

#[test]
fn a_live_bar_keeps_an_explicitly_loaded_720_bar_window() {
    fn flat_candle(open_ms: i64) -> Candle {
        Candle {
            time: instant(open_ms),
            open: Price::try_from("100").unwrap(),
            high: Price::try_from("100").unwrap(),
            low: Price::try_from("100").unwrap(),
            close: Price::try_from("100").unwrap(),
            volume: Qty::try_from("1").unwrap(),
            trades: Some(1),
        }
    }

    let mut state = markets_state();
    let _ = reduce(&mut state, Action::EnableLiveFeed(ProviderId::Hyperliquid));
    // A 30-day `:candles --limit 720` (or `:backtest --from` window) window.
    let candles = (0..720_i64)
        .map(|hour| flat_candle(OPEN_MS + hour * HOUR_MS))
        .collect();
    let _ = reduce(
        &mut state,
        Action::CandlesLoaded(Box::new(CandlesResponse {
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::H1,
            venue: Some(ProviderId::Hyperliquid),
            candles,
        })),
    );

    let _ = reduce(
        &mut state,
        Action::LiveMarketEvent(Box::new(MarketEvent::Bar(hourly_bar(
            ProviderId::Hyperliquid,
            720,
            "101",
            0,
        )))),
    );
    let series = state.data().candles.as_ref().expect("chart loaded");
    assert_eq!(
        series.candles.len(),
        721,
        "the live bar must not trim an explicitly loaded 720-bar series to 500"
    );
    assert_eq!(
        series.candles.first().map(|candle| candle.time),
        Some(instant(OPEN_MS)),
        "the oldest loaded bar is still the first bar"
    );
    assert_eq!(
        series.candles.last().map(|candle| candle.time),
        Some(instant(OPEN_MS + 720 * HOUR_MS)),
        "the live bar landed at the end"
    );
}

#[test]
fn the_app_backtest_command_uses_every_bar_in_the_from_window() {
    let dir = TempDir::new("backtest-720");
    let client = InProcessClient::with_store(two_venue_store(&dir, 720));
    let now = instant(OPEN_MS + 720 * HOUR_MS);
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenCommandLine);
    let effects = reduce(
        &mut state,
        Action::CommandLineSubmit {
            input: "backtest --strategy ema_crossover --symbol BTC/USD --tf 1h --from 2026-01-01"
                .to_owned(),
            now,
        },
    );
    let effect = effects
        .into_iter()
        .next()
        .expect("the command emits an effect");
    assert!(
        matches!(effect.call(), Effect::Backtest(_)),
        "expected one backtest effect, got {effect:?}"
    );
    let action = execute_effect(&client, &effect).expect("the client answers the backtest");
    let _ = reduce(&mut state, action);
    let result = state.data().backtest.as_ref().expect("backtest report");
    assert_eq!(
        result.candle_count, 720,
        "the app's :backtest must use all 720 bars in the --from window"
    );
}

#[test]
fn a_typed_candles_load_follows_the_tape_venue() {
    let mut state = markets_state();
    let _ = reduce(&mut state, Action::EnableTapeFeed);
    let query = markets::latest_candles_query(
        "A8/USD",
        Timeframe::M1,
        markets::DEFAULT_CANDLE_LIMIT,
        None,
        instant(OPEN_MS),
    )
    .unwrap();
    let effects = reduce(&mut state, Action::LoadCandles(Box::new(query)));
    let sent = only_candles_query(&effects);
    assert_eq!(sent.symbol, "A8/USD");
    assert_eq!(
        sent.venue,
        Some(ProviderId::Coinbase),
        "a typed load reads the venue the tape quotes the symbol from"
    );
}

#[test]
fn a_tape_bar_backfills_a_short_chart_at_the_symbols_own_venue() {
    /// One closed minute bar for a singular tape symbol.
    fn minute_bar(symbol: &str, minute: i64, close: &str) -> Bar {
        let open_ms = OPEN_MS + minute * 60_000;
        Bar {
            symbol: symbol.to_owned(),
            venue: ProviderId::Coinbase,
            timeframe: Timeframe::M1,
            open_time: instant(open_ms),
            open: Price::try_from(close).unwrap(),
            high: Price::try_from(close).unwrap(),
            low: Price::try_from(close).unwrap(),
            close: Price::try_from(close).unwrap(),
            volume: Qty::try_from("1").unwrap(),
            trades: Some(1),
            received_at: instant(open_ms + 60_000),
        }
    }

    let mut state = markets_state();
    // The tape carries a symbol only Coinbase serves, and the chart opened with
    // a single stored minute: the rest of the window is still missing.
    let _ = reduce(&mut state, Action::EnableTapeFeed);
    let _ = reduce(
        &mut state,
        Action::CandlesLoaded(Box::new(CandlesResponse {
            symbol: "A8/USD".to_owned(),
            timeframe: Timeframe::M1,
            venue: Some(ProviderId::Coinbase),
            candles: vec![Candle {
                time: instant(OPEN_MS),
                open: Price::try_from("1").unwrap(),
                high: Price::try_from("1").unwrap(),
                low: Price::try_from("1").unwrap(),
                close: Price::try_from("1").unwrap(),
                volume: Qty::try_from("1").unwrap(),
                trades: Some(1),
            }],
        })),
    );

    // The next closed tape minute asks the store to fill the window, at the
    // venue that actually carries the symbol.
    let bar = minute_bar("A8/USD", 1, "1.1");
    let effects = reduce(
        &mut state,
        Action::LiveMarketEvent(Box::new(MarketEvent::Bar(bar))),
    );
    let query = only_candles_query(&effects);
    assert_eq!(query.symbol, "A8/USD");
    assert_eq!(query.timeframe, Timeframe::M1);
    assert_eq!(query.venue, Some(ProviderId::Coinbase));
    assert_eq!(
        query.end,
        instant(OPEN_MS + 2 * 60_000),
        "the window ends at the bar's close"
    );
    let window = markets::timeframe_bars(Timeframe::M1);
    assert_eq!(
        query.start,
        instant(OPEN_MS + 2 * 60_000 - i64::from(window) * 60_000),
        "the reload asks for the whole window"
    );

    // A chart that already holds the full window is left alone.
    let full = (0..i64::from(window))
        .map(|minute| Candle {
            time: instant(OPEN_MS + minute * 60_000),
            open: Price::try_from("1").unwrap(),
            high: Price::try_from("1").unwrap(),
            low: Price::try_from("1").unwrap(),
            close: Price::try_from("1").unwrap(),
            volume: Qty::try_from("1").unwrap(),
            trades: Some(1),
        })
        .collect();
    let _ = reduce(
        &mut state,
        Action::CandlesLoaded(Box::new(CandlesResponse {
            symbol: "A8/USD".to_owned(),
            timeframe: Timeframe::M1,
            venue: Some(ProviderId::Coinbase),
            candles: full,
        })),
    );
    let effects = reduce(
        &mut state,
        Action::LiveMarketEvent(Box::new(MarketEvent::Bar(minute_bar("A8/USD", 2, "1.2")))),
    );
    assert!(
        effects
            .iter()
            .all(|effect| !matches!(effect.call(), Effect::Candles(_))),
        "a full window is not reloaded"
    );
}

#[test]
fn digits_reload_the_chart_at_their_timeframe() {
    let mut state = markets_state();
    let now = instant(OPEN_MS);

    // No series loaded yet: the focused watchlist row names the symbol.
    let effects = press(&mut state, KeyCode::Char('1'), now);
    let query = only_candles_query(&effects);
    assert_eq!(query.symbol, "BTC/USD");
    assert_eq!(query.timeframe, Timeframe::M1);
    assert_eq!(query.end, now);
    assert_eq!(query.start, instant(OPEN_MS - 1_440 * 60_000));

    let effects = press(&mut state, KeyCode::Char('3'), now);
    let query = only_candles_query(&effects);
    assert_eq!(query.timeframe, Timeframe::M15);
    assert_eq!(query.start, instant(OPEN_MS - 960 * 15 * 60_000));

    let effects = press(&mut state, KeyCode::Char('4'), now);
    let query = only_candles_query(&effects);
    assert_eq!(query.timeframe, Timeframe::H1);

    let effects = press(&mut state, KeyCode::Char('5'), now);
    let query = only_candles_query(&effects);
    assert_eq!(query.timeframe, Timeframe::D1);
    assert_eq!(query.start, instant(OPEN_MS - 365 * 24 * HOUR_MS));
}

#[test]
fn timeframe_shortcuts_keep_the_chart_symbol() {
    let mut state = markets_state();
    let now = instant(OPEN_MS);
    store_window(&mut state, "ETH/USD", Timeframe::M15);

    // A digit replaces the interval, not the symbol.
    let effects = press(&mut state, KeyCode::Char('2'), now);
    let query = only_candles_query(&effects);
    assert_eq!(query.symbol, "ETH/USD");
    assert_eq!(query.timeframe, Timeframe::M5);

    // `Shift+↑` steps M15 up to H1; `Shift+↓` steps the stored M15 down to M5.
    let effects = press_with(&mut state, KeyCode::Up, KeyModifiers::SHIFT, now);
    let query = only_candles_query(&effects);
    assert_eq!(query.symbol, "ETH/USD");
    assert_eq!(query.timeframe, Timeframe::H1);

    let effects = press_with(&mut state, KeyCode::Down, KeyModifiers::SHIFT, now);
    let query = only_candles_query(&effects);
    assert_eq!(query.timeframe, Timeframe::M5);

    // The ladder wraps at both ends.
    store_window(&mut state, "ETH/USD", Timeframe::D1);
    let effects = press_with(&mut state, KeyCode::Up, KeyModifiers::SHIFT, now);
    let query = only_candles_query(&effects);
    assert_eq!(query.timeframe, Timeframe::M1);

    store_window(&mut state, "ETH/USD", Timeframe::M1);
    let effects = press_with(&mut state, KeyCode::Down, KeyModifiers::SHIFT, now);
    let query = only_candles_query(&effects);
    assert_eq!(query.timeframe, Timeframe::D1);
}

#[test]
fn a_timeframe_key_brings_the_chart_back_into_view() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Research));
    let effects = press(&mut state, KeyCode::Char('4'), instant(OPEN_MS));
    assert_eq!(state.workspace(), Workspace::Markets);
    assert_eq!(only_candles_query(&effects).timeframe, Timeframe::H1);
}

// ---------------------------------------------------------------------------
// In-process client: one venue per series over a real on-disk store
// ---------------------------------------------------------------------------

/// A unique, self-deleting directory for one test's history store.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "ap-tui-candles-flow-{}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn hourly_bar(venue: ProviderId, hour: i64, close: &str, received_offset_ms: i64) -> Bar {
    let open_ms = OPEN_MS + hour * HOUR_MS;
    Bar {
        symbol: "BTC/USD".to_owned(),
        venue,
        timeframe: Timeframe::H1,
        open_time: instant(open_ms),
        open: Price::try_from(close).unwrap(),
        high: Price::try_from(close).unwrap(),
        low: Price::try_from(close).unwrap(),
        close: Price::try_from(close).unwrap(),
        volume: Qty::try_from("1").unwrap(),
        trades: Some(1),
        received_at: instant(open_ms + HOUR_MS + received_offset_ms),
    }
}

/// Stores `hours` hourly BTC/USD bars from Hyperliquid (close 100) and from
/// Coinbase (close 200), so an interleaved series would be visible at once.
fn two_venue_store(dir: &TempDir, hours: i64) -> HistoryStore {
    let store = HistoryStore::new(dir.path());
    let hyperliquid: Vec<Bar> = (0..hours)
        .map(|hour| hourly_bar(ProviderId::Hyperliquid, hour, "100", 0))
        .collect();
    let coinbase: Vec<Bar> = (0..hours)
        .map(|hour| hourly_bar(ProviderId::Coinbase, hour, "200", 0))
        .collect();
    store.append(&hyperliquid).unwrap();
    store.append(&coinbase).unwrap();
    store
}

#[test]
fn candles_never_interleave_two_stored_venues() {
    let dir = TempDir::new("venues");
    let client = InProcessClient::with_store(two_venue_store(&dir, 6));
    let window = CandlesQuery::new(
        "BTC/USD",
        Timeframe::H1,
        instant(OPEN_MS),
        instant(OPEN_MS + 6 * HOUR_MS),
    );

    // No venue: Coinbase, the documented history seeder, wins.
    let response = client.candles(&window).unwrap();
    assert_eq!(response.venue, Some(ProviderId::Coinbase));
    assert_eq!(response.candles.len(), 6);
    assert!(
        response
            .candles
            .iter()
            .all(|candle| candle.close == Price::try_from("200").unwrap()),
        "every bar comes from the selected venue"
    );

    // An explicit venue reads only that venue.
    let response = client
        .candles(&window.clone().with_venue(ProviderId::Hyperliquid))
        .unwrap();
    assert_eq!(response.venue, Some(ProviderId::Hyperliquid));
    assert!(
        response
            .candles
            .iter()
            .all(|candle| candle.close == Price::try_from("100").unwrap())
    );
}

#[test]
fn candles_drop_forming_bars_and_keep_the_latest_duplicate() {
    let dir = TempDir::new("dedupe");
    let store = HistoryStore::new(dir.path());
    store
        .append(&[
            hourly_bar(ProviderId::Kraken, 0, "100", 0),
            hourly_bar(ProviderId::Kraken, 1, "101", 0),
        ])
        .unwrap();
    // A corrected copy of hour 1, received later.
    store
        .append(&[hourly_bar(ProviderId::Kraken, 1, "105", 60_000)])
        .unwrap();
    let client = InProcessClient::with_store(store);

    // The window ends half-way through hour 1, so hour 1 is still forming.
    let forming = CandlesQuery::new(
        "BTC/USD",
        Timeframe::H1,
        instant(OPEN_MS),
        instant(OPEN_MS + HOUR_MS + HOUR_MS / 2),
    );
    let response = client.candles(&forming).unwrap();
    assert_eq!(response.candles.len(), 1, "the forming bar is dropped");

    let closed = CandlesQuery::new(
        "BTC/USD",
        Timeframe::H1,
        instant(OPEN_MS),
        instant(OPEN_MS + 2 * HOUR_MS),
    );
    let response = client.candles(&closed).unwrap();
    assert_eq!(response.candles.len(), 2, "duplicates collapse to one bar");
    assert_eq!(
        response.candles[1].close,
        Price::try_from("105").unwrap(),
        "the copy received last wins"
    );
}

#[test]
fn a_backtest_over_two_stored_venues_replays_one() {
    let dir = TempDir::new("backtest");
    let client = InProcessClient::with_store(two_venue_store(&dir, 120));
    let request = BacktestRequest {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: 4.0,
        slippage_bps: 3.0,
        risk_per_trade_pct: 1.0,
        stop_loss_atr_mult: 2.0,
    };
    let end = instant(OPEN_MS + 120 * HOUR_MS);
    let run = BacktestRunRequest::new(request, instant(OPEN_MS), end, end);

    let result = client
        .run_backtest(&run)
        .expect("two stored venues no longer reject the run");
    assert_eq!(
        result.provider,
        ProviderId::Coinbase,
        "the replay used the seeder venue"
    );
    assert_eq!(result.candle_count, 120, "one venue's bars, not both");
}

#[test]
fn an_empty_window_still_reports_no_data() {
    let dir = TempDir::new("empty");
    let client = InProcessClient::with_store(two_venue_store(&dir, 2));
    let later = CandlesQuery::new(
        "BTC/USD",
        Timeframe::H1,
        instant(OPEN_MS + 10 * HOUR_MS),
        instant(OPEN_MS + 20 * HOUR_MS),
    );
    let error = client.candles(&later).expect_err("nothing stored there");
    assert!(matches!(error, ApiError::NoData { .. }), "{error}");
}

/// End to end against this machine's real history store: `Enter` on the
/// first watchlist row, then the in-process client reads the window it built.
///
/// Run on demand, because it reads machine state and the wall clock:
/// `ALGOPAL_SMOKE_HISTORY_DIR=<data dir>/history cargo nextest run -p ap-tui
/// --run-ignored only -E "test(local_history)" --no-capture`.
#[test]
#[ignore = "reads the local history store named by ALGOPAL_SMOKE_HISTORY_DIR"]
fn local_history_store_loads_the_first_watchlist_symbol() {
    let root = std::env::var_os("ALGOPAL_SMOKE_HISTORY_DIR")
        .expect("set ALGOPAL_SMOKE_HISTORY_DIR to the history store root");
    let client = InProcessClient::new(PathBuf::from(root));
    let now = Timestamp::now();

    let mut state = markets_state();
    let effects = press(&mut state, KeyCode::Enter, now);
    let query = only_candles_query(&effects).clone();
    let response = client
        .candles(&query)
        .expect("stored BTC/USD 1h history inside the last 500 hours");

    assert!(!response.candles.is_empty());
    assert!(response.venue.is_some(), "one venue per series");
    assert!(
        response
            .candles
            .windows(2)
            .all(|pair| pair[0].time < pair[1].time),
        "strictly increasing open times: no interleaved venues, no duplicates"
    );
    let last = response.candles.last().expect("non-empty").time;
    assert!(
        last.as_millisecond() + HOUR_MS <= now.as_millisecond(),
        "only closed bars"
    );
    eprintln!(
        "local history: {} {} bars from {:?}, {} .. {}",
        response.candles.len(),
        response.symbol,
        response.venue,
        response.candles[0].time,
        last
    );

    let _ = reduce(&mut state, Action::CandlesLoaded(Box::new(response)));
    assert!(state.data().candles.is_some());
}
