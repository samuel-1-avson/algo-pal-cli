//! Research workspace rendering: empty and loaded states, the runner's
//! run/awaiting state, and the reducer's focus/scroll path.
//!
//! Every frame is drawn through the public `render_pane_content` seam into a
//! `TestBackend` at the reference 80×24 size and at 200×60, with the same pane
//! rectangles the tiling renderer solves. Assertions are on visible text, so a
//! theme or colour change cannot silently break the workspace.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_api::{BacktestRunRequest, StrategyDetail, StrategySummary};
use ap_backtest::{
    BacktestAssumptions, BacktestMetrics, BacktestRequest, BacktestResult, EquityPoint,
};
use ap_core::enums::{ProviderId, Timeframe};
use ap_strategy::StrategyId;
use ap_tui::workspaces::research::render_pane_content;
use ap_tui::{
    Action, AppState, ResolveOptions, ResolvedTheme, Theme, ThemeName, Viewport, reduce,
    resolve as resolve_theme,
};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;

/// `2026-01-01T00:00:00Z`, the workspace's frozen test epoch.
const OPEN_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("valid instant")
}

/// The theme every test renders with: colour on, truecolor.
fn theme() -> ResolvedTheme {
    resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::default(),
    )
}

/// Reads the rendered cells back as plain text, one line per row.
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

/// The content rectangle a bordered pane would give its body.
fn inner(area: Rect) -> Rect {
    Rect::new(
        area.x.saturating_add(1),
        area.y.saturating_add(1),
        area.width.saturating_sub(2),
        area.height.saturating_sub(2),
    )
}

/// Draws every Research pane through the workspace seam and returns the frame.
fn render_research(state: &AppState) -> String {
    let viewport = state.viewport();
    let mut terminal =
        Terminal::new(TestBackend::new(viewport.width, viewport.height)).expect("test terminal");
    let theme = theme();
    let geometry = state.geometry();
    terminal
        .draw(|frame| {
            for rect in &geometry.panes {
                let Some(pane) = state.pane(rect.pane) else {
                    continue;
                };
                render_pane_content(frame, inner(rect.area), pane, state, &theme);
            }
        })
        .expect("frame renders");
    text_of(&terminal)
}

fn summary() -> StrategySummary {
    StrategySummary {
        id: StrategyId::EmaCrossover,
        name: "EMA 20/50 Trend Crossover".to_owned(),
        category: "TREND".to_owned(),
        description: "fast EMA crosses the slow EMA".to_owned(),
    }
}

fn detail() -> StrategyDetail {
    StrategyDetail {
        summary: summary(),
        entry_rules: vec!["fast crosses above slow".to_owned()],
        exit_rules: vec!["fast crosses below slow".to_owned()],
        assumptions: vec!["fills at the next bar open".to_owned()],
        parameters: Vec::new(),
    }
}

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

fn equity(time: i64, equity: f64, drawdown_pct: f64) -> EquityPoint {
    EquityPoint {
        time: instant(time),
        equity,
        drawdown_pct,
        benchmark: 100_000.0,
    }
}

fn backtest() -> BacktestResult {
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
            equity(OPEN_MS, 100_000.0, 0.0),
            equity(OPEN_MS + HOUR_MS, 101_000.0, 0.0),
            equity(OPEN_MS + 2 * HOUR_MS, 99_500.0, 1.49),
            equity(OPEN_MS + 3 * HOUR_MS, 103_000.0, 0.0),
            equity(OPEN_MS + 4 * HOUR_MS, 102_500.0, 0.49),
        ],
        trades: Vec::new(),
        generated_at: instant(OPEN_MS + 4 * HOUR_MS),
    }
}

fn run_request() -> BacktestRunRequest {
    BacktestRunRequest::new(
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
        instant(OPEN_MS + 4 * HOUR_MS),
        instant(OPEN_MS + 4 * HOUR_MS),
    )
}

/// A state at the Research workspace with a fixed viewport.
fn state_at(width: u16, height: u16) -> AppState {
    let mut state = AppState::new();
    state.set_viewport(Viewport::new(width, height));
    state
}

#[test]
fn empty_research_panes_render_at_80x24() {
    let state = state_at(80, 24);
    let text = render_research(&state);

    assert!(text.contains("Backtest runner"), "runner heading:\n{text}");
    assert!(text.contains("awaiting run"), "run state:\n{text}");
    assert!(text.contains("Strategy"), "strategy field:\n{text}");
    assert!(text.contains("Symbol"), "symbol field:\n{text}");
    assert!(text.contains("Timeframe"), "timeframe field:\n{text}");
    assert!(text.contains("No strategy open."), "DSL state:\n{text}");
    assert!(text.contains("Validation"), "validation slot:\n{text}");
    assert!(
        text.contains("No backtest report yet."),
        "report empty state:\n{text}"
    );
    assert_eq!(text.lines().count(), 24, "frame must fill the backend");
    assert_eq!(text, render_research(&state), "rendering is deterministic");
}

#[test]
fn empty_research_panes_render_at_200x60() {
    let state = state_at(200, 60);
    let text = render_research(&state);

    assert!(text.contains("Optimizer"), "optimizer state:\n{text}");
    assert!(text.contains("Walk-forward"), "walk-forward state:\n{text}");
    assert!(
        text.contains("Metrics, equity and drawdown appear here."),
        "report guidance:\n{text}"
    );
    assert!(text.contains(":strategy <id>"), "DSL hint:\n{text}");
    assert!(text.contains("Ctrl+K"), "palette hint:\n{text}");
    assert_eq!(text.lines().count(), 60, "frame must fill the backend");
}

#[test]
fn narrow_research_lines_are_elided_instead_of_cut_mid_word() {
    let state = state_at(80, 24);
    let text = render_research(&state);

    for label in ["Validation", ":strategy <id>"] {
        let line = text
            .lines()
            .find(|line| line.contains(label))
            .unwrap_or_else(|| panic!("{label} line missing:\n{text}"));
        assert!(
            line.contains('…'),
            "narrow line `{line}` must carry an ellipsis"
        );
        assert_eq!(
            line.matches('…').count(),
            1,
            "narrow line `{line}` must carry exactly one ellipsis"
        );
    }
    assert!(
        text.contains("Metrics, equity and drawdown appear here."),
        "hero Report column is wide enough at 80x24 without truncation:\n{text}"
    );
}

#[test]
fn loaded_backtest_fills_the_runner_and_report_at_80x24() {
    let mut state = state_at(80, 24);
    let _ = reduce(&mut state, Action::BacktestFinished(Box::new(backtest())));
    let text = render_research(&state);

    assert!(text.contains("complete"), "runner status:\n{text}");
    assert!(text.contains("BT-TEST"), "report id:\n{text}");
    assert!(
        text.contains("EMA 20/50 Trend Crossover"),
        "strategy name:\n{text}"
    );
    assert!(text.contains("BTC/USD"), "symbol:\n{text}");
    assert!(text.contains("1h"), "timeframe:\n{text}");
    assert!(text.contains("Net PnL"), "metric label:\n{text}");
    assert!(text.contains("+$2,500.00"), "net PnL value:\n{text}");
    assert!(text.contains("Max DD"), "drawdown label:\n{text}");
    assert!(text.contains("-3.20%"), "drawdown value:\n{text}");
    assert!(
        text.contains("kraken"),
        "venue from the loaded result:\n{text}"
    );
    assert!(text.contains("next bar open"), "assumptions:\n{text}");
}

#[test]
fn loaded_backtest_shows_equity_and_drawdown_at_200x60() {
    let mut state = state_at(200, 60);
    let _ = reduce(&mut state, Action::BacktestFinished(Box::new(backtest())));
    let text = render_research(&state);

    assert!(text.contains("Metrics"), "metrics section:\n{text}");
    assert!(text.contains("Equity"), "equity section:\n{text}");
    assert!(text.contains("Drawdown"), "drawdown section:\n{text}");
    assert!(text.contains("Optimizer"), "optimizer state:\n{text}");
    assert!(text.contains("Walk-forward"), "walk-forward state:\n{text}");
    assert!(
        text.contains('█') && text.contains('░'),
        "equity curve glyphs:\n{text}"
    );
    assert!(
        text.contains('▓') || text.chars().any(|c| ('\u{2800}'..='\u{28FF}').contains(&c)),
        "underwater drawdown glyph:\n{text}"
    );
    assert_eq!(text.lines().count(), 60, "frame must fill the backend");
}

#[test]
fn a_run_in_flight_reports_running_and_then_complete() {
    let mut state = state_at(80, 24);
    let _ = reduce(&mut state, Action::RunBacktest(Box::new(run_request())));
    assert_eq!(state.data().pending_requests, 1);

    let running = render_research(&state);
    assert!(running.contains("running"), "in-flight state:\n{running}");
    assert!(running.contains("1 request"), "in-flight count:\n{running}");

    let _ = reduce(&mut state, Action::BacktestFinished(Box::new(backtest())));
    assert_eq!(state.data().pending_requests, 0);
    let complete = render_research(&state);
    assert!(
        complete.contains("complete"),
        "completed state:\n{complete}"
    );
}

#[test]
fn reducer_focus_and_scroll_move_the_report_view() {
    let mut state = state_at(200, 60);
    let _ = reduce(&mut state, Action::BacktestFinished(Box::new(backtest())));
    let before = render_research(&state);
    assert!(
        before.contains("BT-TEST · complete"),
        "header before scroll:\n{before}"
    );

    let _ = reduce(&mut state, Action::FocusPaneNamed("Report".to_owned()));
    assert_eq!(state.focus().index(), 2, "Report is the third pane");
    let _ = reduce(&mut state, Action::ScrollFocused(6));
    let pane = state.pane(state.focus()).expect("focused pane exists");
    assert_eq!(pane.scroll, 6);

    let after = render_research(&state);
    assert!(
        !after.contains("BT-TEST · complete"),
        "scrolling must move the report header off screen:\n{after}"
    );
    assert!(
        after.contains("Sharpe") && after.contains("Equity"),
        "metrics and equity must stay visible after the scroll:\n{after}"
    );
}

#[test]
fn an_opened_strategy_previews_its_rules_in_the_strategy_lab() {
    let mut state = state_at(200, 60);
    let _ = reduce(&mut state, Action::StrategyLoaded(Box::new(detail())));
    let text = render_research(&state);

    assert!(text.contains("ema_crossover"), "strategy id:\n{text}");
    assert!(text.contains("Entry rules"), "entry section:\n{text}");
    assert!(
        text.contains("fast crosses above slow"),
        "entry rule:\n{text}"
    );
    assert!(text.contains("Exit rules"), "exit section:\n{text}");
    assert!(
        text.contains("not run · preview only"),
        "validation placeholder:\n{text}"
    );
    assert!(
        text.contains("EMA 20/50 Trend Crossover"),
        "runner defaults to the opened strategy:\n{text}"
    );
}
