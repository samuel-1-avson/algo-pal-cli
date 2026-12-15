//! Markets workspace content: watchlist, chart, order book, news, calendar.
//!
//! Every test drives the module through its public rendering seam and a
//! `TestBackend`. No terminal, clock, network, or daemon is involved.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use ap_api::CandlesResponse;
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use ap_data::{BookLevel, BookSnapshot, MarketEvent, Tick};
use ap_tui::widgets::chart::ChartScale;
use ap_tui::workspaces::markets::render_pane_content;
use ap_tui::{
    Action, AppState, ChartStyle, ColorCapability, OverlayPreset, PaneId, PaneState,
    ResolveOptions, ResolvedTheme, Theme, ThemeName, Workspace, reduce, resolve_theme,
};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;

mod common;

const SYMBOLS: [&str; 5] = ["BTC/USD", "ETH/USD", "SOL/USD", "XAU/USD", "PAXG/USD"];

/// A deterministic truecolor theme, independent of the host environment.
fn theme() -> ResolvedTheme {
    resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(false, ColorCapability::TrueColor),
    )
}

/// A Markets workspace resized to the terminal the test draws.
fn markets_state(width: u16, height: u16) -> AppState {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    let _ = reduce(&mut state, Action::ResizeTo { width, height });
    state
}

/// Reads a terminal buffer row by row.
fn text_of(terminal: &Terminal<TestBackend>) -> String {
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

/// Renders one pane body into a rectangle of its own size.
fn render_content(state: &AppState, pane: &PaneState, width: u16, height: u16) -> String {
    let theme = theme();
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| {
            render_pane_content(frame, Rect::new(0, 0, width, height), pane, state, &theme);
        })
        .expect("frame renders");
    text_of(&terminal)
}

/// Renders every visible Markets pane into its inner rectangle at one size.
///
/// The generic tiling renderer owns the one-cell border, so this mirrors what
/// integration does: solve the real layout, shrink each pane by its border,
/// then call the workspace module for the body.
fn render_layout(state: &AppState, width: u16, height: u16) -> String {
    let theme = theme();
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| {
            for rect in &state.geometry().panes {
                let Some(pane) = state.pane(rect.pane) else {
                    continue;
                };
                if rect.area.width <= 2 || rect.area.height <= 2 {
                    continue;
                }
                let inner = Rect::new(
                    rect.area.x + 1,
                    rect.area.y + 1,
                    rect.area.width - 2,
                    rect.area.height - 2,
                );
                render_pane_content(frame, inner, pane, state, &theme);
            }
        })
        .expect("frame renders");
    text_of(&terminal)
}

/// Builds an exact price from a display double used only as test input.
fn price(value: f64) -> Price {
    let text = format!("{value:.4}");
    Price::try_from(text.as_str()).expect("test price")
}

/// Builds an exact quantity from a display double used only as test input.
fn qty(value: f64) -> Qty {
    let text = format!("{value:.4}");
    Qty::try_from(text.as_str()).expect("test quantity")
}

/// Builds a closed candle window whose closes are `closes`, oldest first.
fn candles_response(symbol: &str, closes: &[f64]) -> CandlesResponse {
    CandlesResponse {
        symbol: symbol.to_owned(),
        timeframe: Timeframe::H1,
        venue: None,
        candles: closes
            .iter()
            .enumerate()
            .map(|(index, close)| {
                let previous = if index == 0 {
                    *close
                } else {
                    closes[index - 1]
                };
                Candle {
                    time: Timestamp::from_millisecond(
                        1_767_225_600_000 + i64::try_from(index).unwrap_or(0) * 3_600_000,
                    )
                    .expect("test timestamp"),
                    open: price(previous),
                    high: price(close.max(previous) + 1.0),
                    low: price(close.min(previous) - 1.0),
                    close: price(*close),
                    volume: qty(100.0 + f64::from(u32::try_from(index).unwrap_or(0))),
                    trades: None,
                }
            })
            .collect(),
    }
}

/// Stores a candle window through the public reducer action and settles the
/// indicator job it dispatches.
fn load_candles(state: &mut AppState, symbol: &str, closes: &[f64]) {
    common::load_candles(state, candles_response(symbol, closes));
}

/// A pane with a title that is not necessarily in the default workspace model.
fn custom_pane(id: usize, title: &'static str) -> PaneState {
    PaneState {
        id: PaneId::new(id),
        title,
        scroll: 0,
        selected_row: None,
        chart_scale: ChartScale::ONE,
    }
}

/// True when `text` contains a block-ramp glyph from the P4-T05 sparkline.
fn has_spark_glyph(text: &str) -> bool {
    text.chars()
        .any(|character| ('\u{2581}'..='\u{2588}').contains(&character))
}

/// True when `text` contains a depth-bar glyph from the P4-T05 gauge.
fn has_depth_glyph(text: &str) -> bool {
    text.chars()
        .any(|character| matches!(character, '░' | '▒' | '▓' | '█'))
}

#[test]
fn the_watchlist_lists_the_headline_symbols_at_both_terminal_sizes() {
    for (width, height) in [(80_u16, 24_u16), (200, 60)] {
        let state = markets_state(width, height);
        let text = render_layout(&state, width, height);

        assert!(
            text.contains("WATCHLIST"),
            "watchlist heading missing at {width}x{height}:\n{text}"
        );
        for symbol in SYMBOLS {
            assert!(
                text.contains(symbol),
                "{symbol} missing at {width}x{height}:\n{text}"
            );
        }
        assert!(text.contains("no quote feed"));
        assert!(
            text.contains("▲ up") && text.contains("▼ down"),
            "the movement legend must carry both signs:\n{text}"
        );
        assert!(
            text.contains("CHG"),
            "the watchlist column header must name the change it shows:\n{text}"
        );
    }
}

#[test]
fn the_watchlist_keeps_symbols_change_and_both_signs_in_a_twenty_column_pane() {
    // 80x24 gives the five-pane Markets watchlist a 20-cell inner width; the
    // column and both legend signs must survive there without a wider frame.
    let state = markets_state(80, 24);
    let watchlist = state.panes()[0];
    let text = render_content(&state, &watchlist, 20, 11);

    assert!(text.contains("SYMBOL"), "symbol column missing:\n{text}");
    assert!(
        text.contains("CHG"),
        "the change column must survive a narrow pane:\n{text}"
    );
    assert!(
        text.contains("▲ up") && text.contains("▼ down"),
        "both movement signs must stay readable:\n{text}"
    );
    for symbol in SYMBOLS {
        assert!(text.contains(symbol), "{symbol} missing:\n{text}");
    }
    assert!(
        !text.contains("……"),
        "truncation must not double its ellipsis:\n{text}"
    );
}

#[test]
fn watchlist_direction_and_change_come_from_the_loaded_candle_window() {
    let mut up = markets_state(80, 24);
    load_candles(&mut up, "BTC/USD", &[100.0, 100.0, 110.0]);
    let watchlist = up.panes()[0];
    let text = render_content(&up, &watchlist, 44, 20);

    assert!(text.contains('▲'), "up sign missing:\n{text}");
    assert!(text.contains("+10.00%"), "up change missing:\n{text}");
    assert!(
        text.contains("110.0000"),
        "loaded last price missing:\n{text}"
    );
    let sol = text
        .lines()
        .find(|line| line.contains("SOL/USD"))
        .expect("SOL/USD row");
    assert!(
        sol.contains('·'),
        "an unloaded row must show the no-feed marker: {sol}"
    );

    let mut down = markets_state(80, 24);
    load_candles(&mut down, "ETH/USD", &[110.0, 110.0, 100.0]);
    let watchlist = down.panes()[0];
    let text = render_content(&down, &watchlist, 44, 20);

    assert!(text.contains('▼'), "down sign missing:\n{text}");
    assert!(text.contains("-9.09%"), "down change missing:\n{text}");

    let mut flat = markets_state(80, 24);
    load_candles(&mut flat, "BTC/USD", &[100.0, 100.0, 100.0]);
    let watchlist = flat.panes()[0];
    let text = render_content(&flat, &watchlist, 44, 20);
    let btc = text
        .lines()
        .find(|line| line.contains("BTC/USD"))
        .expect("BTC/USD row");
    assert!(
        btc.contains('='),
        "a loaded flat row must use the flat marker: {btc}"
    );
}

#[test]
fn a_loaded_window_adds_a_sparkline_to_its_watchlist_row() {
    let mut state = markets_state(200, 60);
    let closes: Vec<f64> = (0..30_u32)
        .map(|index| 100.0 + f64::from(index % 7))
        .collect();
    load_candles(&mut state, "BTC/USD", &closes);

    let watchlist = state.panes()[0];
    let text = render_content(&state, &watchlist, 100, 40);

    assert!(text.contains("SPARK"), "spark column missing:\n{text}");
    assert!(
        has_spark_glyph(&text),
        "sparkline glyphs missing from the loaded row:\n{text}"
    );
}

#[test]
fn chart_without_candles_renders_a_deterministic_placeholder() {
    let state = markets_state(80, 24);
    let chart = state.panes()[1];

    let first = render_content(&state, &chart, 32, 9);
    let second = render_content(&state, &chart, 32, 9);

    assert_eq!(first, second, "the placeholder must be deterministic");
    assert!(first.contains("CHART"), "chart heading missing:\n{first}");
    assert!(
        first.contains("No closed candles loaded."),
        "placeholder message missing:\n{first}"
    );
    assert!(first.contains("Feed: offline"));
    assert!(!first.contains("VOL"), "no volume strip without candles");
}

#[test]
fn chart_uses_the_full_t05_primitive_when_the_pane_has_room() {
    let mut state = markets_state(200, 60);
    let closes: Vec<f64> = (0..60_u32)
        .map(|index| 100.0 + f64::from(index % 11) * 2.0)
        .collect();
    load_candles(&mut state, "BTC/USD", &closes);

    let chart = state.panes()[1];
    let text = render_content(&state, &chart, 72, 30);

    assert!(
        text.contains("CHART · BTC/USD · 1h · 60 bars"),
        "chart heading missing:\n{text}"
    );
    assert!(
        text.contains("[HD CANDLE]") && text.contains("[EMA 20/50]"),
        "chart style / overlay HUD missing:\n{text}"
    );
    assert!(
        text.contains("O ") && text.contains(" C "),
        "OHLC HUD missing:\n{text}"
    );
    assert!(text.contains("VOL"), "volume strip missing:\n{text}");
    assert!(text.contains("UTC"), "time axis missing:\n{text}");
    assert!(text.contains("RSI(14)"), "RSI sub-panel missing:\n{text}");
    assert!(
        text.chars()
            .any(|character| matches!(character, '█' | '▀' | '▄' | '│')),
        "half-block candle geometry missing:\n{text}"
    );
    assert!(
        has_spark_glyph(&text),
        "volume glyphs missing from the chart:\n{text}"
    );
    assert_eq!(text, render_content(&state, &chart, 72, 30));

    // Explicit P4-T05 classic ASCII mode remains intact with its range summary.
    let _ = reduce(&mut state, Action::SetChartStyle(ChartStyle::ClassicAscii));
    let classic = render_content(&state, &chart, 72, 30);
    assert!(
        classic.contains("range"),
        "classic range missing:\n{classic}"
    );
    assert!(
        classic.contains("VOL"),
        "classic volume missing:\n{classic}"
    );
    assert!(classic.contains("UTC"), "classic axis missing:\n{classic}");
}

#[test]
fn chart_falls_back_to_a_sparkline_in_the_eighty_by_twenty_four_layout() {
    let mut state = markets_state(80, 24);
    let closes: Vec<f64> = (0..40_u32)
        .map(|index| 100.0 + f64::from(index % 9))
        .collect();
    load_candles(&mut state, "BTC/USD", &closes);

    let chart = state.panes()[1];
    let rect = state
        .geometry()
        .pane(chart.id)
        .expect("chart rectangle")
        .area;
    assert!(
        rect.height >= 14,
        "hero Markets layout gives the chart room even at 80x24, got {rect:?}"
    );

    let hero_text = render_content(&state, &chart, rect.width - 2, rect.height - 2);
    assert!(
        hero_text.contains("CHART") && hero_text.contains("VOL"),
        "full HD chart should fit at 80x24:\n{hero_text}"
    );

    // Constrained pane still falls back cleanly to a compact sparkline.
    let compact = render_content(&state, &chart, 24, 6);
    assert!(
        compact.contains("CHART"),
        "chart heading missing:\n{compact}"
    );
    assert!(
        compact.contains("last"),
        "last-price line missing:\n{compact}"
    );
    assert!(
        has_spark_glyph(&compact),
        "compact sparkline missing:\n{compact}"
    );
    assert_eq!(compact, render_content(&state, &chart, 24, 6));
}

#[test]
fn cycling_chart_style_and_overlays_updates_rendered_chart_output() {
    let mut state = markets_state(200, 60);
    let closes: Vec<f64> = (0..60_u32)
        .map(|index| 100.0 + f64::from(index % 11) * 1.5)
        .collect();
    load_candles(&mut state, "BTC/USD", &closes);
    let chart = state.panes()[1];

    assert_eq!(state.chart_style(), ChartStyle::HdCandle);
    let _ = reduce(&mut state, Action::CycleChartStyle);
    assert_eq!(state.chart_style(), ChartStyle::HdHeikinAshi);
    let _ = reduce(&mut state, Action::CycleChartStyle);
    assert_eq!(state.chart_style(), ChartStyle::BrailleLine);
    let braille_line = render_content(&state, &chart, 72, 28);
    assert!(
        braille_line.contains("[BRAILLE LINE]")
            && braille_line
                .chars()
                .any(|c| ('\u{2800}'..='\u{28FF}').contains(&c)),
        "braille glyphs missing:\n{braille_line}"
    );

    let _ = reduce(&mut state, Action::CycleChartStyle);
    assert_eq!(state.chart_style(), ChartStyle::BrailleArea);
    let _ = reduce(&mut state, Action::CycleChartStyle);
    assert_eq!(state.chart_style(), ChartStyle::PriceMatrix);
    let matrix = render_content(&state, &chart, 72, 28);
    assert!(
        matrix.contains("[MATRIX]")
            && matrix
                .chars()
                .any(|c| ('\u{2581}'..='\u{2588}').contains(&c)),
        "matrix block glyphs missing:\n{matrix}"
    );
    let _ = reduce(&mut state, Action::CycleChartStyle);
    assert_eq!(state.chart_style(), ChartStyle::PriceRibbon);
    let ribbon = render_content(&state, &chart, 72, 28);
    assert!(
        ribbon.contains("[RIBBON]"),
        "ribbon badge missing:\n{ribbon}"
    );
    let _ = reduce(&mut state, Action::CycleChartStyle);
    assert_eq!(state.chart_style(), ChartStyle::ClassicAscii);
    let _ = reduce(&mut state, Action::CycleChartStyle);
    assert_eq!(state.chart_style(), ChartStyle::HdCandle);

    assert_eq!(state.overlay_preset(), OverlayPreset::TrendEma);
    let _ = reduce(&mut state, Action::CycleOverlays);
    assert_eq!(state.overlay_preset(), OverlayPreset::BandsVwap);
    let _ = reduce(&mut state, Action::CycleOverlays);
    assert_eq!(state.overlay_preset(), OverlayPreset::FullSuite);
    let _ = reduce(&mut state, Action::CycleOverlays);
    assert_eq!(state.overlay_preset(), OverlayPreset::Clean);
    let _ = reduce(&mut state, Action::CycleOverlays);
    assert_eq!(state.overlay_preset(), OverlayPreset::TrendEma);
}

#[test]
fn order_book_placeholder_has_sides_depth_bars_and_explicit_empties() {
    let mut state = markets_state(200, 60);
    load_candles(&mut state, "BTC/USD", &[100.0, 101.0]);

    let book = state.panes()[2];
    for (width, height) in [(32_u16, 9_u16), (72, 27)] {
        let text = render_content(&state, &book, width, height);

        assert!(
            text.contains("ORDER BOOK") && text.contains("BTC/USD"),
            "book heading missing at {width}x{height}:\n{text}"
        );
        assert!(text.contains("ASKS"), "ask side label missing:\n{text}");
        assert!(text.contains("BIDS"), "bid side label missing:\n{text}");
        assert!(text.contains("SPREAD"), "spread divider missing:\n{text}");
        assert!(text.contains("a1") && text.contains("b1"));
        assert!(
            text.contains("no depth feed") && text.contains("schematic"),
            "placeholder disclosure missing:\n{text}"
        );
        assert!(has_depth_glyph(&text), "graded depth bars missing:\n{text}");
        assert!(
            text.chars().any(|character| character == '░'),
            "empty gauge cells missing:\n{text}"
        );
        assert!(
            text.contains("--"),
            "unknown price and size must render as `--`:\n{text}"
        );
        assert_eq!(text, render_content(&state, &book, width, height));
    }
}

/// A Markets workspace with a live BTC/USD book of eight levels a side.
fn with_live_book(width: u16, height: u16) -> AppState {
    let mut state = markets_state(width, height);
    load_candles(&mut state, "BTC/USD", &[46_800.0, 46_810.0]);
    let side = |best: u32, away: i64| -> Vec<BookLevel> {
        (0..8)
            .map(|step| {
                let price = i64::from(best) + away * step;
                BookLevel::new(
                    Price::try_from(format!("{price}.5").as_str()).expect("test price"),
                    Qty::try_from(format!("{}.25", step + 1).as_str()).expect("test quantity"),
                )
            })
            .collect()
    };
    let at = Timestamp::from_millisecond(1_767_225_660_000).expect("test timestamp");
    let book = BookSnapshot::new(
        "BTC/USD",
        ProviderId::Hyperliquid,
        side(46_827, -1),
        side(46_828, 1),
        Some(at),
        at,
        Some(1),
    );
    let _ = reduce(&mut state, Action::EnableLiveFeed(ProviderId::Hyperliquid));
    let event = Box::new(MarketEvent::BookSnapshot(book));
    let _ = reduce(&mut state, Action::LiveMarketEvent(event));
    state
}

#[test]
fn the_order_book_shows_its_prices_at_every_pane_width() {
    let state = with_live_book(200, 60);
    let book = state.panes()[2];
    // 18 and 26 columns are what an 80- and a 120-column terminal leave it.
    for width in [18_u16, 26, 28, 34, 40, 72] {
        let text = render_content(&state, &book, width, 22);
        for price in ["46827.5", "46828.5", "46835.5", "46820.5"] {
            assert!(text.contains(price), "{price} missing at {width}:\n{text}");
        }
        assert!(has_depth_glyph(&text), "depth missing at {width}:\n{text}");
        // The size comes second, once there is room for it.
        assert_eq!(text.contains("8.25"), width >= 28, "{width}:\n{text}");
    }
    // Too narrow for anything else, a price is still a price.
    let text = render_content(&state, &book, 14, 22);
    assert!(text.contains("46828.5"), "{text}");
}

#[test]
fn the_order_book_shows_its_prices_in_every_common_terminal() {
    for (width, height) in [(80_u16, 24_u16), (120, 36), (170, 48), (200, 60)] {
        let state = with_live_book(width, height);
        let text = render_layout(&state, width, height);
        for price in ["46827.5", "46828.5"] {
            assert!(
                text.contains(price),
                "{price} missing at {width}x{height}:\n{text}"
            );
        }
    }
}

#[test]
fn news_and_calendar_render_deterministic_empty_states() {
    let state = markets_state(80, 24);
    let news = custom_pane(3, "News");
    let calendar = custom_pane(4, "Calendar");

    for (width, height) in [(80_u16, 24_u16), (200, 60)] {
        let news_text = render_content(&state, &news, width, height);
        assert!(
            news_text.contains("NEWS"),
            "news heading missing at {width}x{height}:\n{news_text}"
        );
        assert!(
            news_text.contains("News feed unconfigured."),
            "news empty state missing at {width}x{height}:\n{news_text}"
        );
        assert!(news_text.contains("Feed: not configured"));
        assert_eq!(news_text, render_content(&state, &news, width, height));

        let calendar_text = render_content(&state, &calendar, width, height);
        assert!(
            calendar_text.contains("CALENDAR") && calendar_text.contains("ECONOMIC EVENTS"),
            "calendar heading missing at {width}x{height}:\n{calendar_text}"
        );
        assert!(
            calendar_text.contains("Feed unconfigured."),
            "calendar empty state missing at {width}x{height}:\n{calendar_text}"
        );
        assert!(calendar_text.contains("Feed: not configured"));
        assert!(calendar_text.contains("UTC"));
        assert_eq!(
            calendar_text,
            render_content(&state, &calendar, width, height)
        );
    }
}

#[test]
fn focus_actions_move_the_focus_hint_between_panes() {
    let mut state = markets_state(80, 24);
    let watchlist = state.panes()[0];
    let chart = state.panes()[1];
    let book = state.panes()[2];

    let text = render_content(&state, &watchlist, 44, 20);
    assert!(
        text.contains("focused"),
        "focused watchlist hint missing:\n{text}"
    );

    let _ = reduce(&mut state, Action::FocusNextPane);
    assert_eq!(state.focus(), PaneId::new(1));

    let text = render_content(&state, &watchlist, 44, 20);
    assert!(
        !text.contains("focused"),
        "unfocused watchlist still claims focus:\n{text}"
    );
    let text = render_content(&state, &chart, 40, 16);
    assert!(
        text.contains("focused"),
        "focused chart hint missing:\n{text}"
    );

    let _ = reduce(&mut state, Action::FocusNextPane);
    assert_eq!(state.focus(), PaneId::new(2));
    let text = render_content(&state, &book, 32, 9);
    assert!(
        text.contains("focused"),
        "focused book hint missing:\n{text}"
    );

    let _ = reduce(&mut state, Action::FocusPrevPane);
    assert_eq!(state.focus(), PaneId::new(1));
}

#[test]
fn scroll_actions_scroll_the_watchlist_and_pan_the_chart() {
    let mut state = markets_state(80, 24);
    let _ = reduce(&mut state, Action::ScrollFocused(3));
    let watchlist = state.panes()[0];
    assert_eq!(state.pane(watchlist.id).expect("watchlist pane").scroll, 3);
    let text = render_content(&state, &watchlist, 44, 20);
    assert!(text.contains("scroll 3"), "scroll marker missing:\n{text}");
    assert!(
        !text.contains("BTC/USD"),
        "the first watchlist row should have scrolled off:\n{text}"
    );
    assert!(text.contains("XAU/USD"));

    let _ = reduce(&mut state, Action::ScrollFocused(-10));
    let watchlist = state.panes()[0];
    let text = render_content(&state, &watchlist, 44, 20);
    assert!(text.contains("BTC/USD"), "scroll clamp failed:\n{text}");

    let closes: Vec<f64> = (0..80_u32)
        .map(|index| 100.0 + f64::from(index % 13))
        .collect();
    load_candles(&mut state, "BTC/USD", &closes);

    let _ = reduce(&mut state, Action::FocusNextPane);
    assert_eq!(state.focus(), PaneId::new(1));
    let _ = reduce(&mut state, Action::ScrollFocused(4));
    let chart = state.panes()[1];
    let text = render_content(&state, &chart, 72, 30);
    assert!(text.contains("pan 4"), "chart pan marker missing:\n{text}");

    // Mouse wheel scrolling reaches the pane under the cursor without
    // changing keyboard focus.
    let watch_rect = state
        .geometry()
        .pane(watchlist.id)
        .expect("watchlist rectangle")
        .area;
    let _ = reduce(
        &mut state,
        Action::ScrollAt {
            column: watch_rect.x + 2,
            row: watch_rect.y + 2,
            delta: 2,
        },
    );
    assert_eq!(state.pane(watchlist.id).expect("watchlist pane").scroll, 2);
    let watchlist = state.panes()[0];
    let text = render_content(&state, &watchlist, 44, 20);
    assert!(
        text.contains("scroll 2"),
        "wheel scroll not visible:\n{text}"
    );
}

#[test]
fn select_row_marks_the_chosen_watchlist_row() {
    let mut state = markets_state(80, 24);

    let _ = reduce(&mut state, Action::SelectRow(1));
    let watchlist = state.panes()[0];
    assert_eq!(
        state
            .pane(watchlist.id)
            .expect("watchlist pane")
            .selected_row,
        Some(1)
    );

    let text = render_content(&state, &watchlist, 44, 20);
    let eth = text
        .lines()
        .find(|line| line.contains("ETH/USD"))
        .expect("ETH/USD row");
    assert!(eth.contains('▸'), "selected-row marker missing: {eth}");
    let btc = text
        .lines()
        .find(|line| line.contains("BTC/USD"))
        .expect("BTC/USD row");
    assert!(!btc.contains('▸'), "unselected row marked: {btc}");
}

#[test]
fn every_markets_pane_is_deterministic_and_fits_both_terminal_sizes() {
    for (width, height) in [(80_u16, 24_u16), (200, 60)] {
        let mut state = markets_state(width, height);
        let closes: Vec<f64> = (0..70_u32)
            .map(|index| 100.0 + f64::from(index % 17))
            .collect();
        load_candles(&mut state, "BTC/USD", &closes);

        let first = render_layout(&state, width, height);
        let second = render_layout(&state, width, height);

        assert_eq!(first, second, "render must be pure at {width}x{height}");
        assert_eq!(first.lines().count(), usize::from(height));
        assert!(first.contains("WATCHLIST"));
        assert!(first.contains("CHART"));
        assert!(first.contains("ORDER BOOK"));
        for line in first.lines() {
            assert!(
                line.chars().count() <= usize::from(width),
                "line overflows {width} columns: {line:?}"
            );
        }
    }
}

#[test]
fn tiny_pane_bodies_do_not_panic() {
    let mut state = markets_state(80, 24);
    load_candles(&mut state, "BTC/USD", &[100.0, 101.0]);

    for pane in state.panes() {
        for (width, height) in [(1_u16, 1_u16), (2, 2), (4, 3)] {
            let text = render_content(&state, pane, width, height);
            assert_eq!(
                text.lines().count(),
                usize::from(height),
                "a {width}x{height} body must still own exactly {height} rows"
            );
        }
    }
}

#[test]
fn an_unknown_pane_title_renders_a_stable_fallback() {
    let state = markets_state(80, 24);
    let pane = custom_pane(9, "Time & Sales");
    let text = render_content(&state, &pane, 44, 12);

    assert!(text.contains("TIME & SALES"));
    assert!(text.contains("No Markets view is implemented"));
    assert_eq!(text, render_content(&state, &pane, 44, 12));
}

#[test]
fn the_watchlist_filter_pills_and_stars_work() {
    let mut state = markets_state(120, 36);
    let watch = custom_pane(0, "Watchlist");
    let all = render_content(&state, &watch, 46, 20);
    assert!(all.contains("[ALL]") && all.contains("[CRYPTO]") && all.contains("[CMD]"));
    assert!(all.contains("BTC/USD") && all.contains("XAU/USD"));

    let _ = reduce(&mut state, Action::CycleWatchFilter);
    assert_eq!(state.watch_filter().label(), "CRYPTO");
    let crypto = render_content(&state, &watch, 46, 20);
    assert!(crypto.contains("[CRYPTO]"));
    assert!(crypto.contains("BTC/USD"));
    assert!(
        !crypto.contains("XAU/USD"),
        "commodities must leave the crypto filter:\n{crypto}"
    );

    let _ = reduce(&mut state, Action::ToggleWatchStar);
    assert!(state.is_starred("BTC/USD"), "row 0 stars on `n`");
    let starred = render_content(&state, &watch, 46, 20);
    assert!(starred.contains('★'), "star glyph missing:\n{starred}");

    let _ = reduce(&mut state, Action::ToggleWatchStarsOnly);
    let only = render_content(&state, &watch, 46, 20);
    assert!(only.contains("BTC/USD"));
    assert!(
        !only.contains("ETH/USD"),
        "starred-only hides unstarred rows"
    );
}

#[test]
fn the_watch_filter_is_on_alt_g_so_plain_g_still_opens_governance() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let keymap = ap_tui::Keymap::default();
    assert_eq!(
        keymap.action_for(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::ALT)),
        Some(Action::CycleWatchFilter)
    );
    assert_eq!(
        keymap.action_for(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE)),
        Some(Action::SelectWorkspace(Workspace::Governance))
    );
}

#[test]
fn the_header_reports_the_columns_the_scaled_chart_draws() {
    // 1_440 one-minute bars, viewed at five bars per column, in a 110-column
    // pane whose price axis takes 11 columns: the header must say 288 columns
    // exist and 99 are drawn, which is 99 * 5 minutes of wall clock — the
    // ADR-015 "seen" figure.
    let mut state = markets_state(160, 44);
    let mut response = candles_response("BTC/USD", &vec![100.0; 1_440]);
    response.timeframe = Timeframe::M1;
    common::load_candles(&mut state, response);

    let _ = reduce(&mut state, Action::FocusPane(PaneId::new(1)));
    assert!(state.set_chart_scale(ChartScale::snap(5)));

    let chart = state.pane(PaneId::new(1)).expect("chart pane");
    assert_eq!(chart.title, "Chart");
    let text = render_content(&state, chart, 110, 30);

    assert!(
        text.contains("1m ×5"),
        "the header must name the timeframe and the scale:\n{text}"
    );
    assert!(
        text.contains("1440 bars"),
        "the header keeps reporting source bars:\n{text}"
    );
    assert!(
        text.contains("99 of 288 cols · 8h15m seen"),
        "the header must describe the columns that are actually drawn:\n{text}"
    );
}

/// A live tick with a venue-reported 24h open: the CHG column reads the
/// change over the day, not the change since the feed connected.
#[test]
fn a_venue_reported_24h_open_drives_the_watchlist_change() {
    let mut state = markets_state(80, 24);
    let _ = reduce(&mut state, Action::EnableLiveFeed(ProviderId::Kraken));
    let recv = Timestamp::from_millisecond(1_767_225_660_000).expect("ts");
    let tick = MarketEvent::Tick(Tick {
        symbol: "BTC/USD".to_owned(),
        venue: ProviderId::Kraken,
        last: Some(Price::try_from("110").expect("px")),
        bid: Some(Price::try_from("109.9").expect("bid")),
        ask: Some(Price::try_from("110.1").expect("ask")),
        bid_qty: None,
        ask_qty: None,
        open_24h: Some(Price::try_from("100").expect("open")),
        venue_time: Some(recv),
        received_at: recv,
        sequence: None,
    });
    let _ = reduce(&mut state, Action::LiveMarketEvent(Box::new(tick)));

    let watchlist = state.panes()[0];
    let text = render_content(&state, &watchlist, 60, 20);
    let btc = text
        .lines()
        .find(|line| line.contains("BTC/USD"))
        .expect("BTC/USD row");
    assert!(
        btc.contains("+10.00%"),
        "the 24h change must come from open_24h: {btc}"
    );
    assert!(btc.contains('▲'), "up sign missing: {btc}");
}

/// Quotes from several venues are the universal tape, not whichever venue
/// happened to tick last.
#[test]
fn a_multi_venue_tape_names_itself_in_the_watchlist_header() {
    let mut state = markets_state(80, 24);
    let _ = reduce(&mut state, Action::EnableLiveFeed(ProviderId::Kraken));
    let recv = Timestamp::from_millisecond(1_767_225_660_000).expect("ts");
    for (symbol, venue) in [
        ("BTC/USD", ProviderId::Kraken),
        ("ETH/USD", ProviderId::Coinbase),
    ] {
        let tick = MarketEvent::Tick(Tick {
            symbol: symbol.to_owned(),
            venue,
            last: Some(Price::try_from("100").expect("px")),
            bid: None,
            ask: None,
            bid_qty: None,
            ask_qty: None,
            open_24h: None,
            venue_time: Some(recv),
            received_at: recv,
            sequence: None,
        });
        let _ = reduce(&mut state, Action::LiveMarketEvent(Box::new(tick)));
    }

    let watchlist = state.panes()[0];
    let text = render_content(&state, &watchlist, 60, 20);
    assert!(text.contains("TAPE"), "multi-venue tag missing:\n{text}");
    assert!(
        !text.contains("LIVE KRAKEN") && !text.contains("LIVE COINBASE"),
        "one venue must not speak for the tape:\n{text}"
    );
}
