//! `y` copies the focused view as plain ASCII over OSC 52, and `:theme save` asks
//! the shell to write the theme. The escape itself is written by the shell, so
//! these tests check the effects the reducer returns.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_api::CandlesResponse;
use ap_backtest::{BacktestAssumptions, BacktestMetrics, BacktestResult, EquityPoint};
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use ap_strategy::StrategyId;
use ap_tui::keymap::Keymap;
use ap_tui::{
    Action, AppState, ChartStyle, Effect, ThemeName, ToastSeverity, Workspace, active_theme, reduce,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jiff::Timestamp;

/// The theme the process renders with, which an unset override resolves to.
fn process_theme() -> ThemeName {
    active_theme().theme().name()
}

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("valid instant")
}

fn price(value: f64) -> Price {
    let text = format!("{value:.4}");
    Price::try_from(text.as_str()).expect("test price")
}

fn qty(value: f64) -> Qty {
    let text = format!("{value:.4}");
    Qty::try_from(text.as_str()).expect("test quantity")
}

/// A closed hourly window whose closes are `closes`.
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
                    time: instant(
                        1_767_225_600_000 + i64::try_from(index).unwrap_or(0) * 3_600_000,
                    ),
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

const OPEN_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;

fn metrics() -> BacktestMetrics {
    BacktestMetrics {
        total_return_pct: 2.5,
        net_pnl: 2_500.0,
        cagr_pct: 12.0,
        benchmark_buy_hold_pct: 1.0,
        excess_return_pct: 1.5,
        sharpe_ratio: 1.42,
        sortino_ratio: 2.1,
        calmar_ratio: 0.88,
        max_drawdown_pct: 3.2,
        avg_drawdown_pct: 1.1,
        profit_factor: 1.85,
        win_rate_pct: 60.0,
        total_trades: 5,
        avg_win: 900.0,
        avg_loss: -350.0,
        expectancy: 500.0,
        exposure_pct: 42.0,
        var95_pct: 1.2,
        expected_shortfall95_pct: 1.8,
    }
}

fn backtest() -> BacktestResult {
    let point = |time: i64, equity: f64, drawdown_pct: f64| EquityPoint {
        time: instant(time),
        equity,
        drawdown_pct,
        benchmark: 100_000.0,
    };
    BacktestResult {
        id: "BT-TEST".to_owned(),
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::EmaCrossover,
        strategy_name: "EMA 20/50 Trend Crossover".to_owned(),
        provider: ProviderId::Kraken,
        candle_count: 5,
        start_time: instant(OPEN_MS),
        end_time: instant(OPEN_MS + 4 * HOUR_MS),
        initial_capital: 100_000.0,
        final_equity: 102_500.0,
        assumptions: BacktestAssumptions {
            fee_bps: 4.0,
            slippage_bps: 3.0,
            execution_model: "next bar open".to_owned(),
            annualization_basis: "8760 periods/yr (1h)".to_owned(),
            disclaimer: "research only".to_owned(),
        },
        metrics: metrics(),
        equity_curve: vec![
            point(OPEN_MS, 100_000.0, 0.0),
            point(OPEN_MS + HOUR_MS, 101_000.0, 0.0),
            point(OPEN_MS + 2 * HOUR_MS, 99_500.0, 1.49),
            point(OPEN_MS + 3 * HOUR_MS, 103_000.0, 0.0),
            point(OPEN_MS + 4 * HOUR_MS, 102_500.0, 0.49),
        ],
        trades: Vec::new(),
        generated_at: instant(OPEN_MS + 4 * HOUR_MS),
    }
}

/// The clipboard text from `effects`, which must hold exactly one copy.
fn clipboard_text(effects: &[Effect]) -> &str {
    match effects {
        [Effect::Clipboard(text)] => text.as_str(),
        other => panic!("expected one clipboard effect, got {other:?}"),
    }
}

fn logged(state: &AppState, severity: ToastSeverity, needle: &str) -> bool {
    state.chrome().log.iter().any(|entry| {
        entry.text.contains(needle) && matches!(entry.severity, Some(found) if found == severity)
    })
}

#[test]
fn y_with_nothing_to_copy_warns_and_emits_no_effect() {
    let mut state = AppState::new();
    let effects = reduce(&mut state, Action::CopyFocused);
    assert!(effects.is_empty(), "no copy, no escape: {effects:?}");
    assert!(logged(&state, ToastSeverity::Warning, "Nothing to copy"));
}

#[test]
fn y_copies_the_open_exec_log_as_seven_bit_text() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::ToggleExecLog);
    let _ = reduce(
        &mut state,
        Action::Notify {
            severity: ToastSeverity::Info,
            message: "saved ▲ ok".to_owned(),
        },
    );
    let effects = reduce(&mut state, Action::CopyFocused);
    let text = clipboard_text(&effects);
    assert!(text.is_ascii(), "plain ASCII: {text:?}");
    assert!(text.contains("saved ^ ok"), "glyph stand-in kept: {text:?}");
    assert!(text.ends_with('\n'), "whole lines: {text:?}");
    assert!(logged(&state, ToastSeverity::Success, "Copied exec log"));
}

#[test]
fn y_on_the_matrix_chart_copies_a_named_seven_bit_export() {
    let closes = [
        100.0, 101.0, 103.0, 102.0, 105.0, 108.0, 107.0, 111.0, 115.0, 114.0, 118.0, 120.0,
    ];
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    let _ = reduce(&mut state, Action::SetChartStyle(ChartStyle::PriceMatrix));
    let _ = reduce(
        &mut state,
        Action::CandlesLoaded(Box::new(candles_response("BTC/USD", &closes))),
    );
    let _ = reduce(&mut state, Action::FocusPaneNamed("Chart".to_owned()));

    let effects = reduce(&mut state, Action::CopyFocused);
    let text = clipboard_text(&effects);
    assert!(text.is_ascii(), "strict ASCII export: {text:?}");
    assert!(
        text.lines().count() >= 6,
        "rows plus axis and summary lines: {text:?}"
    );
    assert!(
        logged(&state, ToastSeverity::Success, "BTC/USD ASCII chart"),
        "the toast names the chart"
    );
}

#[test]
fn y_on_the_research_report_copies_the_metrics_once_a_run_has_finished() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Research));
    let _ = reduce(&mut state, Action::FocusPaneNamed("Report".to_owned()));

    let before = reduce(&mut state, Action::CopyFocused);
    assert!(before.is_empty(), "no report yet: {before:?}");

    let _ = reduce(
        &mut state,
        Action::BacktestFinished {
            result: Box::new(backtest()),
            candles: [].into(),
        },
    );
    let effects = reduce(&mut state, Action::CopyFocused);
    let text = clipboard_text(&effects);
    assert!(text.starts_with("Backtest report\n"), "{text:?}");
    assert!(text.contains("Return"), "headline metric: {text:?}");
    assert!(text.is_ascii(), "{text:?}");
}

#[test]
fn y_is_bound_to_copy_focused() {
    let keymap = Keymap::default();
    assert_eq!(
        keymap.action_for(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
        Some(Action::CopyFocused)
    );
}

#[test]
fn colon_theme_save_asks_the_shell_to_write_the_current_theme() {
    let mut state = AppState::new();
    let effects = reduce(
        &mut state,
        Action::CommandLineSubmit {
            input: "theme save".to_owned(),
            now: instant(1_800_000_000_000),
        },
    );
    assert_eq!(effects, vec![Effect::SaveTheme(process_theme())]);
}

#[test]
fn a_saved_theme_reports_its_path_and_a_failure_reports_its_reason() {
    let mut state = AppState::new();
    let _ = reduce(
        &mut state,
        Action::ThemeSaved("/config/algopal/tui.toml".to_owned()),
    );
    assert!(logged(
        &state,
        ToastSeverity::Success,
        "/config/algopal/tui.toml"
    ));

    let _ = reduce(&mut state, Action::ThemeSaveFailed("disk full".to_owned()));
    assert!(logged(&state, ToastSeverity::Error, "disk full"));
}
