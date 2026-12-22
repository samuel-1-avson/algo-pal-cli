//! F11: a limit counts the bars a series has, not the rows the store holds.
//!
//! One bar can be stored more than once: by several venues, and again each time
//! a venue corrects it. Only one venue's newest copy is ever shown, so nothing
//! else may use up the limit, and a series that has fewer bars than were asked
//! for says so.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use ap_api::{ApiClient, BacktestRunRequest, CandlesQuery};
use ap_backtest::BacktestRequest;
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Price, Qty};
use ap_data::{Bar, HistoryStore};
use ap_strategy::StrategyId;
use ap_tui::{
    Action, AppState, Effect, InProcessClient, ResolveOptions, Theme, ThemeName, execute_effect,
    reduce, render_with_theme, resolve as resolve_theme, run_tearsheet_export,
};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

/// `2026-01-01T00:00:00Z`, the workspace's frozen test epoch.
const OPEN_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;

/// A unique, self-deleting directory for one test's history store.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "ap-tui-history-limit-{}-{label}",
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

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("valid instant")
}

/// One hourly BTC/USD bar, received `late_ms` after it closed.
fn hourly_bar(venue: ProviderId, hour: i64, close: &str, late_ms: i64) -> Bar {
    let open_ms = OPEN_MS + hour * HOUR_MS;
    let price = Price::try_from(close).unwrap();
    Bar {
        symbol: "BTC/USD".to_owned(),
        venue,
        timeframe: Timeframe::H1,
        open_time: instant(open_ms),
        open: price,
        high: price,
        low: price,
        close: price,
        volume: Qty::try_from("1").unwrap(),
        trades: Some(1),
        received_at: instant(open_ms + HOUR_MS + late_ms),
    }
}

fn chart(end_ms: i64) -> CandlesQuery {
    CandlesQuery::new("BTC/USD", Timeframe::H1, instant(OPEN_MS), instant(end_ms))
}

fn closes(client: &InProcessClient, query: &CandlesQuery) -> Vec<String> {
    client
        .candles(query)
        .expect("the window has closed bars")
        .candles
        .iter()
        .map(|candle| candle.close.to_string())
        .collect()
}

#[test]
fn a_limit_counts_only_the_bars_of_the_venue_that_is_shown() {
    let dir = TempDir::new("venues");
    let store = HistoryStore::new(dir.path());
    for (venue, close) in [
        (ProviderId::Hyperliquid, "100"),
        (ProviderId::Kraken, "150"),
        (ProviderId::Coinbase, "200"),
    ] {
        let bars: Vec<Bar> = (0..6)
            .map(|hour| hourly_bar(venue, hour, close, 0))
            .collect();
        store.append(&bars).unwrap();
    }
    let client = InProcessClient::with_store(store);

    assert_eq!(
        closes(&client, &chart(OPEN_MS + 6 * HOUR_MS).with_limit(4)),
        ["200"; 4],
        "bars of the other two venues used up the limit"
    );
}

#[test]
fn a_limit_counts_a_corrected_bar_once_and_keeps_the_correction() {
    let dir = TempDir::new("receipts");
    let store = HistoryStore::new(dir.path());
    let bars: Vec<Bar> = (0..4)
        .map(|hour| hourly_bar(ProviderId::Kraken, hour, "100", 0))
        .collect();
    store.append(&bars).unwrap();
    // The first hour was corrected twice.
    for (close, late_ms) in [("101", 60_000), ("102", 120_000)] {
        store
            .append(&[hourly_bar(ProviderId::Kraken, 0, close, late_ms)])
            .unwrap();
    }
    let client = InProcessClient::with_store(store);
    let window = chart(OPEN_MS + 4 * HOUR_MS);

    assert_eq!(
        closes(&client, &window.clone().with_limit(4)),
        ["102", "100", "100", "100"],
        "copies of the first bar used up the limit"
    );
    assert_eq!(
        closes(&client, &window.with_limit(1)),
        ["102"],
        "the limit cut the correction off and kept an older copy"
    );
}

#[test]
fn a_venue_with_only_a_forming_bar_does_not_hide_one_with_closed_bars() {
    let dir = TempDir::new("forming");
    let store = HistoryStore::new(dir.path());
    let mut bars: Vec<Bar> = (0..5)
        .map(|hour| hourly_bar(ProviderId::Kraken, hour, "100", 0))
        .collect();
    bars.push(hourly_bar(ProviderId::Coinbase, 5, "200", 0));
    store.append(&bars).unwrap();
    let client = InProcessClient::with_store(store);

    // The window ends half-way through hour 5.
    assert_eq!(
        closes(&client, &chart(OPEN_MS + 5 * HOUR_MS + HOUR_MS / 2)),
        ["100"; 5],
        "Coinbase has no closed bar here, so it has no series to prefer"
    );
}

/// The app after a backtest over `[0, hours)` of `store`.
fn report(store: HistoryStore, hours: i64) -> AppState {
    let client = InProcessClient::with_store(store);
    let end = instant(OPEN_MS + hours * HOUR_MS);
    let run = BacktestRunRequest::new(
        BacktestRequest {
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::H1,
            strategy_id: StrategyId::EmaCrossover,
            initial_capital: 100_000.0,
            fee_bps: 4.0,
            slippage_bps: 3.0,
            risk_per_trade_pct: 1.0,
            stop_loss_atr_mult: 2.0,
        },
        instant(OPEN_MS),
        end,
        end,
    );
    let mut state = AppState::new();
    for call in reduce(&mut state, Action::RunBacktest(Box::new(run))) {
        let answer = execute_effect(&client, &call).expect("a backtest answers");
        let _ = reduce(&mut state, answer);
    }
    assert!(
        state.data().backtest.is_some(),
        "{:?}",
        state.data().last_error
    );
    state
}

/// The text of a drawn frame.
fn screen(state: &mut AppState) -> String {
    const WIDTH: u16 = 200;
    const HEIGHT: u16 = 60;
    let _ = reduce(
        state,
        Action::ResizeTo {
            width: WIDTH,
            height: HEIGHT,
        },
    );
    let theme = resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::default(),
    );
    let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT)).expect("test backend");
    terminal
        .draw(|frame| render_with_theme(frame, state, &theme))
        .expect("the frame draws");
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

/// A report asked for over hours 0 to 120 of a store that holds 10 to 110,
/// without 50 to 60.
fn incomplete_report(dir: &TempDir) -> AppState {
    let store = HistoryStore::new(dir.path().join("history"));
    let bars: Vec<Bar> = (10..110)
        .filter(|hour| !(50..60).contains(hour))
        .map(|hour| hourly_bar(ProviderId::Kraken, hour, "100", 0))
        .collect();
    store.append(&bars).unwrap();
    report(store, 120)
}

#[test]
fn a_report_over_an_incomplete_history_says_what_is_missing() {
    let dir = TempDir::new("incomplete");
    let shown = screen(&mut incomplete_report(&dir));

    assert!(
        shown.contains("2026-01-01 → 2026-01-06"),
        "the window that was asked for is not on the screen:\n{shown}"
    );
    assert!(
        shown.contains("01/01 10:00 → 01/05 13:00"),
        "the window that was used is not on the screen:\n{shown}"
    );
    assert!(
        shown.contains("90 of 120 (30 missing)"),
        "the report hides that it had 90 of 120 bars:\n{shown}"
    );
}

#[test]
fn an_exported_report_says_what_is_missing_too() {
    let dir = TempDir::new("export");
    let mut state = incomplete_report(&dir);

    let effects = reduce(&mut state, Action::ExportTearsheet);
    let [Effect::ExportTearsheet(job)] = effects.as_slice() else {
        panic!("expected one export, got {effects:?}");
    };
    let mut job = job.clone();
    job.destination = dir.path().join("report.html");
    let written = run_tearsheet_export(&job);

    assert!(
        matches!(written, Action::TearsheetExported { .. }),
        "{written:?}"
    );
    let page = fs::read_to_string(&job.destination).unwrap();
    assert!(
        page.contains("90 of 120 (30 missing) bars held"),
        "the page hides that the report had 90 of 120 bars"
    );
    assert!(
        page.contains("requested 2026-01-01 00:00 UTC → 2026-01-06 00:00 UTC"),
        "the page does not name the window that was asked for"
    );
}

#[test]
fn a_report_over_a_complete_history_reports_nothing_missing() {
    let dir = TempDir::new("complete");
    let store = HistoryStore::new(dir.path());
    let bars: Vec<Bar> = (0..120)
        .map(|hour| hourly_bar(ProviderId::Kraken, hour, "100", 0))
        .collect();
    store.append(&bars).unwrap();

    let shown = screen(&mut report(store, 120));

    assert!(shown.contains("120 of 120"), "{shown}");
    assert!(!shown.contains("missing"), "{shown}");
}
