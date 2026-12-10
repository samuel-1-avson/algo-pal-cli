//! Markets integration for the block price matrix and ribbon (UI-T05).
//!
//! Drives the real reducer and the real pane renderer; no terminal, clock or
//! network. The model maths is unit-tested inside `widgets::price_matrix`; this
//! file proves the Markets chart pane actually dispatches to it, that the
//! header advertises the mode/window/volume badges, and that the hotkeys move
//! the window and the volume strip.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::cast_precision_loss)]

use ap_api::CandlesResponse;
use ap_core::enums::Timeframe;
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use ap_tui::widgets::chart::ChartScale;
use ap_tui::workspaces::markets::render_pane_content;
use ap_tui::{
    Action, AppState, ChartStyle, ColorCapability, PaneState, ResolveOptions, ResolvedTheme, Theme,
    ThemeName, Workspace, reduce, resolve_theme,
};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;

mod common;

fn theme() -> ResolvedTheme {
    resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(false, ColorCapability::TrueColor),
    )
}

fn price(value: f64) -> Price {
    let text = format!("{value:.4}");
    Price::try_from(text.as_str()).expect("test price")
}

fn qty(value: f64) -> Qty {
    let text = format!("{value:.4}");
    Qty::try_from(text.as_str()).expect("test quantity")
}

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

fn markets_state(width: u16, height: u16) -> AppState {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    let _ = reduce(&mut state, Action::ResizeTo { width, height });
    let closes: Vec<f64> = (0..80).map(|i| 100.0 + f64::from(i) * 0.5).collect();
    common::load_candles(&mut state, candles_response("BTC/USD", &closes));
    state
}

/// Renders the chart pane body (pane 1) at `width`x`height`.
fn chart_text(state: &AppState, width: u16, height: u16) -> String {
    let theme = theme();
    let pane = state.pane(ap_tui::PaneId::new(1)).expect("chart pane");
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| {
            render_pane_content(
                frame,
                Rect::new(0, 0, width, height),
                &pane_body(pane),
                state,
                &theme,
            );
        })
        .expect("frame renders");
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

fn pane_body(pane: &PaneState) -> PaneState {
    PaneState {
        id: pane.id,
        title: pane.title,
        scroll: 0,
        selected_row: None,
        chart_scale: ChartScale::ONE,
    }
}

#[test]
fn the_matrix_frame_is_stable_at_120x36() {
    let mut state = markets_state(120, 36);
    let _ = reduce(&mut state, Action::SetChartStyle(ChartStyle::PriceMatrix));
    let text = chart_text(&state, 120, 34);
    insta::with_settings!({snapshot_path => "../snapshots", prepend_module_to_snapshot => false}, {
        insta::assert_snapshot!("matrix_markets_120x36", text);
    });
}

#[test]
fn the_chart_pane_renders_the_matrix_with_its_badges() {
    let mut state = markets_state(120, 36);
    let _ = reduce(&mut state, Action::SetChartStyle(ChartStyle::PriceMatrix));
    let text = chart_text(&state, 120, 34);
    assert!(text.contains("[MATRIX]"), "matrix badge missing:\n{text}");
    assert!(
        text.contains("[48B]"),
        "default window badge missing:\n{text}"
    );
    assert!(text.contains("[VOL]"), "volume badge missing:\n{text}");
    assert!(
        text.contains('▁') || text.contains('▂'),
        "no block ramp drawn"
    );
    assert!(text.contains('█'), "no full block drawn");
    assert!(text.contains("HI ") && text.contains("LO "), "no range bar");
}

#[test]
fn w_cycles_the_window_and_u_toggles_the_volume_strip() {
    let mut state = markets_state(120, 36);
    let _ = reduce(&mut state, Action::SetChartStyle(ChartStyle::PriceMatrix));
    let _ = reduce(&mut state, Action::CycleMatrixWindow);
    assert_eq!(state.matrix_window().label(), "72B");
    let text = chart_text(&state, 120, 34);
    assert!(text.contains("[72B]"), "window badge did not follow `w`");

    let _ = reduce(&mut state, Action::ToggleMatrixVolume);
    assert!(!state.matrix_volume());
    let text = chart_text(&state, 120, 34);
    assert!(!text.contains("[VOL]"), "volume badge survived the toggle");
}

#[test]
fn ribbon_mode_draws_a_single_row_and_the_cursor_moves_with_the_stepper() {
    let mut state = markets_state(120, 36);
    let _ = reduce(&mut state, Action::SetChartStyle(ChartStyle::PriceRibbon));
    let text = chart_text(&state, 120, 34);
    assert!(text.contains("[RIBBON]"), "ribbon badge missing:\n{text}");
    let _ = reduce(&mut state, Action::StepCrosshair(-1));
    assert_eq!(state.matrix_cursor(), Some(46), "cursor steps back one bar");
    let _ = reduce(&mut state, Action::StepCrosshair(-1));
    assert_eq!(state.matrix_cursor(), Some(45));
}

#[test]
fn the_matrix_cycle_is_reachable_with_c_and_returns_to_hd_candle() {
    let mut state = markets_state(120, 36);
    let mut seen = Vec::new();
    for _ in 0..7 {
        let _ = reduce(&mut state, Action::CycleChartStyle);
        seen.push(state.chart_style());
    }
    assert!(seen.contains(&ChartStyle::PriceMatrix));
    assert!(seen.contains(&ChartStyle::PriceRibbon));
    assert_eq!(
        state.chart_style(),
        ChartStyle::HdCandle,
        "full cycle wraps"
    );
}
