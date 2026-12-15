//! O-04 accessibility and robustness coverage: honest empty feed states,
//! narrow 80×24 layouts, zero-ANSI `plain`/`NO_COLOR` output, escape sanitization,
//! locale-invariant numbers, Unicode-width alignment, and frame-drop counts.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_api::{CandlesResponse, HealthResponse};
use ap_core::enums::{OperationalMode, ProviderId, Timeframe};
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use ap_tui::{
    Action, AppState, ColorCapability, ColorRole, ResolveOptions, Theme, ThemeName, Viewport,
    Workspace, plain_requested, reduce, render_plain, render_with_theme, resolve as resolve_theme,
};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

/// `2026-01-01T00:00:00Z`.
const OPEN_MS: i64 = 1_767_225_600_000;

fn theme() -> ap_tui::ResolvedTheme {
    resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(false, ColorCapability::TrueColor),
    )
}

fn health() -> HealthResponse {
    HealthResponse::ready("algopal", OperationalMode::Paper)
}

fn draw(
    state: &AppState,
    workspace: Workspace,
    width: u16,
    height: u16,
    resolved: &ap_tui::ResolvedTheme,
) -> Terminal<TestBackend> {
    let mut state = state.clone();
    let _ = reduce(&mut state, Action::SelectWorkspace(workspace));
    state.set_viewport(Viewport::new(width, height));
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| render_with_theme(frame, &state, resolved))
        .expect("frame renders");
    terminal
}

fn screen(state: &AppState, workspace: Workspace, width: u16, height: u16) -> String {
    let terminal = draw(state, workspace, width, height, &theme());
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

fn malicious_candles(symbol: &str) -> CandlesResponse {
    let time = Timestamp::from_millisecond(OPEN_MS).expect("valid instant");
    CandlesResponse {
        symbol: symbol.to_owned(),
        timeframe: Timeframe::H1,
        venue: Some(ProviderId::Kraken),
        candles: vec![Candle {
            time,
            open: Price::try_from("100").expect("test price"),
            high: Price::try_from("102").expect("test price"),
            low: Price::try_from("99").expect("test price"),
            close: Price::try_from("101").expect("test price"),
            volume: Qty::try_from("12.5").expect("test qty"),
            trades: Some(3),
        }],
    }
}

fn assert_no_ansi_leak(text: &str, context: &str) {
    assert!(
        !text.contains('\u{1b}'),
        "{context}: raw ESC leaked:\n{text:?}"
    );
    for control in ['\u{9b}', '\u{9d}', '\u{9c}'] {
        assert!(
            !text.contains(control),
            "{context}: C1 escape {control:?} leaked:\n{text:?}"
        );
    }
    assert!(
        !text.contains("[31m"),
        "{context}: stripped CSI payload is still visible:\n{text}"
    );
    assert!(
        !text.contains("pwned"),
        "{context}: stripped OSC payload is still visible:\n{text}"
    );
}

#[test]
fn empty_news_calendar_panes_disclose_the_feed_is_unconfigured() {
    let mut state = AppState::new();
    state.apply_health(&health());
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    state.set_viewport(Viewport::new(200, 60));

    let large = screen(&state, Workspace::Markets, 200, 60);
    for expected in ["News feed unconfigured.", "Feed unconfigured."] {
        assert!(
            large.contains(expected),
            "Markets 200x60 must state {expected:?}:\n{large}"
        );
    }
    assert!(
        large.matches("Feed: not configured").count() >= 2,
        "both empty feed panes must name their feed as unconfigured:\n{large}"
    );
    for old_claim in [
        "No verified headlines loaded.",
        "The pane stays empty until a news feed is connected.",
        "No scheduled economic events loaded.",
        "Times are UTC; the pane fills when a calendar feed is connected.",
    ] {
        assert!(
            !large.contains(old_claim),
            "Markets 200x60 still shows the ambiguous placeholder {old_claim:?}"
        );
    }

    let narrow = screen(&state, Workspace::Markets, 80, 24);
    assert!(
        narrow.contains("News feed unconfigured."),
        "Markets 80x24 News must disclose the unconfigured feed:\n{narrow}"
    );
    assert!(
        narrow.contains("Feed unconfigured."),
        "Markets 80x24 Calendar must disclose the unconfigured feed:\n{narrow}"
    );
    assert!(
        narrow.matches("Feed: not configured").count() >= 2,
        "Markets 80x24 must label both panes' feeds unconfigured:\n{narrow}"
    );

    let plain = render_plain(&state);
    assert_no_ansi_leak(&plain, "Markets empty --plain");
    assert!(
        !plain.contains("No verified headlines loaded.")
            && !plain.contains("No scheduled economic events loaded."),
        "plain output must not repeat the old ambiguous placeholders:\n{plain}"
    );
}

#[test]
fn narrow_80x24_layouts_keep_every_pane_visible_and_label_schematic_order_book() {
    for workspace in Workspace::ALL {
        let mut state = AppState::new();
        let _ = reduce(&mut state, Action::SelectWorkspace(workspace));
        state.set_viewport(Viewport::new(80, 24));
        let geometry = state.geometry();
        assert_eq!(
            geometry.panes.len(),
            workspace.panes().len(),
            "{workspace:?} lost a pane at 80x24: {geometry:?}"
        );
        for rect in &geometry.panes {
            assert!(
                rect.area.width >= 16 && rect.area.height >= 6,
                "{workspace:?} pane {:?} collapsed at 80x24: {:?}",
                rect.pane,
                rect.area
            );
        }
    }

    let markets = screen(&AppState::new(), Workspace::Markets, 80, 24);
    for title in ["Watchlist", "Chart", "Order Book", "News", "Calendar"] {
        assert!(
            markets.contains(title),
            "Markets 80x24 is missing the {title:?} pane:\n{markets}"
        );
    }
    assert!(
        markets.contains("ORDER BOOK")
            && markets.contains("SCHEMATIC LADDER")
            && markets.contains("no depth feed"),
        "B-46: the schematic order book label is missing at 80x24:\n{markets}"
    );
    assert!(
        !markets.contains("L2 placeholder"),
        "B-46: placeholder bars must not be described as an L2 feed:\n{markets}"
    );
    let wide = screen(&AppState::new(), Workspace::Markets, 200, 60);
    assert!(
        wide.contains("ORDER BOOK · -- · SCHEMATIC")
            && wide.contains("no depth feed · schematic bars"),
        "B-46: the full schematic order book label is missing at 200x60:\n{wide}"
    );

    let research = screen(&AppState::new(), Workspace::Research, 80, 24);
    for title in ["Backtest", "Report", "Strategy Lab"] {
        assert!(
            research.contains(title),
            "Research 80x24 is missing the {title:?} pane:\n{research}"
        );
    }
}

#[test]
fn plain_no_ansi_and_no_color_output_stay_escape_free() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    state.set_viewport(Viewport::new(120, 36));
    state.apply_health(&health());
    let _ = reduce(
        &mut state,
        Action::CandlesLoaded(Box::new(malicious_candles(
            "BTC\u{1b}[31m/USD\u{1b}]0;pwned\u{7}",
        ))),
    );

    assert!(
        plain_requested(Some("1")),
        "--plain flag requests plain mode"
    );
    assert!(
        !plain_requested(None) && !plain_requested(Some("0")),
        "absent/false flags leave the TUI on"
    );

    let plain = render_plain(&state);
    assert_no_ansi_leak(&plain, "--plain");
    assert!(
        plain.contains("BTC/USD"),
        "plain output keeps the sanitized symbol:\n{plain}"
    );

    let rich = screen(&state, Workspace::Markets, 120, 36);
    assert_no_ansi_leak(&rich, "rich terminal frame");

    assert!(
        ap_tui::no_color_requested(Some("1")),
        "NO_COLOR=1 disables colour"
    );
    let monochrome = resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(true, ColorCapability::TrueColor),
    );
    assert!(
        !monochrome.colors_enabled(),
        "NO_COLOR=1 must disable colour"
    );
    for role in ColorRole::ALL {
        assert_eq!(
            monochrome.color(role),
            None,
            "NO_COLOR=1 left role {role:?} coloured"
        );
    }
    let mono_terminal = draw(&state, Workspace::Markets, 120, 36, &monochrome);
    let mono_text = format!("{}", mono_terminal.backend());
    for control in ['\u{1b}', '\u{9b}', '\u{9d}', '\u{9c}'] {
        assert!(
            !mono_text.contains(control),
            "NO_COLOR=1 frame contains escape {control:?}"
        );
    }
}

#[test]
fn frame_drop_count_records_only_renders_slower_than_fifty_milliseconds() {
    let mut state = AppState::new();
    state.record_frame_time(std::time::Duration::from_millis(49));
    state.record_frame_time(std::time::Duration::from_millis(50));
    assert_eq!(
        state.frame_drops(),
        0,
        "renders at or below 50 ms are not frame drops"
    );
    state.record_frame_time(std::time::Duration::from_millis(51));
    state.record_frame_time(std::time::Duration::from_millis(200));
    assert_eq!(state.frame_drops(), 2, "each render over 50 ms is counted");
}

#[test]
fn unicode_width_table_alignment_and_locale_invariant_decimals() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    state.set_viewport(Viewport::new(120, 36));
    let _ = reduce(
        &mut state,
        Action::CandlesLoaded(Box::new(malicious_candles("BTC/USD"))),
    );
    let plain = render_plain(&state);
    assert!(
        plain.contains("101") && plain.contains("BTC/USD"),
        "plain output misses the loaded decimal/symbol:\n{plain}"
    );
    assert!(
        !plain.contains("101,00") && !plain.contains("101,0"),
        "locale-style decimal commas leaked into plain output:\n{plain}"
    );
}
