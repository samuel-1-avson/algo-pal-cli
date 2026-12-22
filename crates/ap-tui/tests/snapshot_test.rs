//! Full-frame `TestBackend`/`insta` snapshots and reducer coverage for the
//! workspace surfaces.
//!
//! Every snapshot is drawn through the same pure frame pass the real shell
//! uses: `Terminal::draw` calls [`ap_tui::render_with_theme`], which is the
//! body of `render` with the resolved theme injected. The theme is pinned to
//! Obsidian truecolor and each state's viewport is set to the backend size, so
//! a snapshot never depends on the host terminal, `ALGO_PAL_THEME`, or
//! `NO_COLOR`.
//!
//! The reference sizes are 80×24 and 200×60. Snapshots live in
//! `crates/ap-tui/snapshots/`; regenerate pending files with `cargo insta test`
//! and inspect every frame before accepting it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use std::path::PathBuf;

use ap_api::{
    BacktestRunRequest, CandlesQuery, CandlesResponse, HealthResponse, StrategyDetail,
    StrategySummary,
};
use ap_backtest::{
    BacktestAssumptions, BacktestMetrics, BacktestRequest, BacktestResult, CpcvResult, EquityPoint,
    WalkForwardResult,
};
use ap_core::enums::{OperationalMode, ProviderId, Timeframe};
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use ap_strategy::StrategyId;
use ap_testkit::GoldenFixtures;
use ap_tui::{
    Action, AppState, ColorCapability, Effect, FeedHealth, FeedProvider, PaneId, RequestKind,
    ResearchResult, ResearchStudy, ResolveOptions, ResolvedTheme, Theme, ThemeName, ToastSeverity,
    UtcClock, Viewport, Workspace, draw_frame, reduce, render_with_theme, resolve as resolve_theme,
};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde::Deserialize;

mod common;

/// `2026-01-01T00:00:00Z`, the frozen test epoch.
const OPEN_MS: i64 = 1_767_225_600_000;
/// One hour in milliseconds.
const HOUR_MS: i64 = 3_600_000;
/// The two reference terminal sizes.
const SIZES: [(u16, u16); 2] = [(80, 24), (200, 60)];

/// Builds a frozen instant.
fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("valid instant")
}

/// Builds an exact price from a display double used only as test input.
fn price(value: f64) -> Price {
    let text = format!("{value:.2}");
    Price::try_from(text.as_str()).expect("test price")
}

/// Builds an exact quantity from a display double used only as test input.
fn qty(value: f64) -> Qty {
    let text = format!("{value:.2}");
    Qty::try_from(text.as_str()).expect("test quantity")
}

/// A deterministic 48-bar BTC/USD window. The last close is `115.25`.
fn candles_response() -> CandlesResponse {
    let mut last_close = 100.0;
    let mut candles = Vec::with_capacity(48);
    for step in 0..48_u32 {
        let swing = f64::from(step % 11) - 5.0;
        let close = 100.0 + f64::from(step) * 0.35 + swing * 0.6;
        let open = last_close;
        candles.push(Candle {
            time: instant(OPEN_MS + i64::from(step) * HOUR_MS),
            open: price(open),
            high: price(close.max(open) + 0.9),
            low: price(close.min(open) - 0.9),
            close: price(close),
            volume: qty(120.0 + f64::from((step * 7) % 40)),
            trades: Some(step + 10),
        });
        last_close = close;
    }
    CandlesResponse {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        venue: Some(ProviderId::Kraken),
        candles,
    }
}

/// The strategy metadata shown by the Research workspace's Strategy Lab.
fn strategy_detail() -> StrategyDetail {
    StrategyDetail {
        summary: StrategySummary {
            id: StrategyId::EmaCrossover,
            name: "EMA 20/50 Trend Crossover".to_owned(),
            category: "TREND".to_owned(),
            description: "fast EMA crosses the slow EMA".to_owned(),
        },
        entry_rules: vec!["fast EMA crosses above slow EMA".to_owned()],
        exit_rules: vec!["fast EMA crosses below slow EMA".to_owned()],
        assumptions: vec!["fills at the next bar open".to_owned()],
        parameters: Vec::new(),
    }
}

/// Headline metrics for the frozen report.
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

/// One point on the frozen equity curve.
fn equity(time: i64, equity: f64, drawdown_pct: f64) -> EquityPoint {
    EquityPoint {
        time: instant(time),
        equity,
        drawdown_pct,
        benchmark: 100_000.0,
    }
}

/// A report with a fixed id and a deterministic equity curve.
fn backtest() -> BacktestResult {
    BacktestResult {
        id: "BT-SNAPSHOT".to_owned(),
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::EmaCrossover,
        strategy_name: "EMA 20/50 Trend Crossover".to_owned(),
        provider: ProviderId::Kraken,
        candle_count: 48,
        start_time: instant(OPEN_MS),
        end_time: instant(OPEN_MS + 47 * HOUR_MS),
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
            equity(OPEN_MS + 6 * HOUR_MS, 100_800.0, 0.0),
            equity(OPEN_MS + 12 * HOUR_MS, 99_600.0, 1.19),
            equity(OPEN_MS + 18 * HOUR_MS, 101_400.0, 0.0),
            equity(OPEN_MS + 24 * HOUR_MS, 100_900.0, 0.49),
            equity(OPEN_MS + 30 * HOUR_MS, 102_100.0, 0.0),
            equity(OPEN_MS + 36 * HOUR_MS, 101_700.0, 0.39),
            equity(OPEN_MS + 42 * HOUR_MS, 102_900.0, 0.0),
            equity(OPEN_MS + 47 * HOUR_MS, 102_500.0, 0.39),
        ],
        trades: Vec::new(),
        generated_at: instant(OPEN_MS + 47 * HOUR_MS),
    }
}

/// The query the reducer test dispatches before the canned window arrives.
fn candles_query() -> CandlesQuery {
    CandlesQuery::new(
        "BTC/USD",
        Timeframe::H1,
        instant(OPEN_MS),
        instant(OPEN_MS + 47 * HOUR_MS),
    )
}

/// The request the reducer test dispatches before the canned failure arrives.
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
        instant(OPEN_MS + 47 * HOUR_MS),
        instant(OPEN_MS + 47 * HOUR_MS),
    )
}

/// A state on one workspace with no data loaded.
fn state_for(workspace: Workspace) -> AppState {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(workspace));
    state
}

/// A state with a healthy endpoint, a fixed clock, and every feed state.
fn connected_state(workspace: Workspace) -> AppState {
    let mut state = state_for(workspace);
    state.apply_health(&HealthResponse::ready("algopal", OperationalMode::Paper));
    let _ = reduce(
        &mut state,
        Action::SetClock(UtcClock::new(14, 32, 7).expect("valid clock")),
    );
    for (provider, health) in [
        (FeedProvider::Hyperliquid, FeedHealth::Live),
        (FeedProvider::Kraken, FeedHealth::Stale),
        (FeedProvider::Oanda, FeedHealth::Down),
        (FeedProvider::Yahoo, FeedHealth::Unknown),
    ] {
        let _ = reduce(&mut state, Action::SetFeedHealth { provider, health });
    }
    state
}

/// A state with the strategy metadata, candle window, and report loaded.
fn loaded_state(workspace: Workspace) -> AppState {
    let mut state = connected_state(workspace);
    let _ = reduce(
        &mut state,
        Action::StrategyLoaded(Box::new(strategy_detail())),
    );
    common::load_candles(&mut state, candles_response());
    let _ = reduce(
        &mut state,
        Action::BacktestFinished {
            result: Box::new(backtest()),
            candles: [].into(),
        },
    );
    state
}

/// The `output` envelope of one frozen research fixture.
#[derive(Deserialize)]
struct GoldenResearch<T> {
    output: T,
}

/// Loads the frozen `output` document of one research fixture.
fn golden_research<T: for<'de> Deserialize<'de>>(file: &str) -> T {
    let relative = PathBuf::from(format!("research/{file}"));
    let fixture: GoldenResearch<T> = GoldenFixtures::new()
        .read_typed(&relative)
        .unwrap_or_else(|error| panic!("{}: {error}", relative.display()));
    fixture.output
}

/// A loaded Research workspace with one golden study result installed.
fn research_study_state(study: ResearchStudy, result: ResearchResult) -> AppState {
    let mut state = loaded_state(Workspace::Research);
    let _ = reduce(&mut state, Action::SetResearchTab(study.tab()));
    let _ = reduce(
        &mut state,
        Action::ResearchFinished {
            study,
            result: Box::new(result),
        },
    );
    state
}

/// A state whose status bar, feed chips, clock, and toast stack are all full.
fn fully_featured_state() -> AppState {
    let mut state = loaded_state(Workspace::Research);
    for (severity, message) in [
        (ToastSeverity::Success, "Backtest complete: BT-SNAPSHOT"),
        (ToastSeverity::Warning, "Kraken feed is stale"),
        (ToastSeverity::Info, "Paper mode: no live orders"),
    ] {
        let _ = reduce(
            &mut state,
            Action::Notify {
                severity,
                message: message.to_owned(),
            },
        );
    }
    state
}

/// The pinned theme: Obsidian, colour on, truecolor.
fn theme() -> ResolvedTheme {
    resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(false, ColorCapability::TrueColor),
    )
}

/// Draws one frame with the injected theme, exactly as `draw_frame` does after
/// resolving the active theme.
fn snapshot_terminal(state: &AppState, width: u16, height: u16) -> Terminal<TestBackend> {
    let mut state = state.clone();
    state.set_viewport(Viewport::new(width, height));
    let theme = theme();
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| render_with_theme(frame, &state, &theme))
        .expect("frame renders");
    terminal
}

/// Asserts one full-frame snapshot under `crates/ap-tui/snapshots/`.
fn assert_frame_snapshot(name: &str, state: &AppState, width: u16, height: u16) {
    let terminal = snapshot_terminal(state, width, height);
    insta::with_settings!(
        { snapshot_path => "../snapshots", prepend_module_to_snapshot => false },
        {
            insta::assert_snapshot!(name, terminal.backend());
        }
    );
}

/// Reads a rendered frame back as plain text for reducer assertions.
fn frame_text(state: &AppState, width: u16, height: u16) -> String {
    let terminal = snapshot_terminal(state, width, height);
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

#[test]
fn research_empty_renders_at_both_reference_sizes() {
    for (width, height) in SIZES {
        let state = connected_state(Workspace::Research);
        assert_frame_snapshot(
            &format!("research_empty_{width}x{height}"),
            &state,
            width,
            height,
        );
    }
}

#[test]
fn research_loaded_renders_at_both_reference_sizes() {
    for (width, height) in SIZES {
        let state = loaded_state(Workspace::Research);
        assert_frame_snapshot(
            &format!("research_loaded_{width}x{height}"),
            &state,
            width,
            height,
        );
    }
}

#[test]
fn research_walk_forward_renders_at_both_reference_sizes() {
    let result: WalkForwardResult = golden_research("btc_1h__walk_forward.json");
    let state = research_study_state(
        ResearchStudy::WalkForward,
        ResearchResult::WalkForward(Box::new(result)),
    );
    for (width, height) in SIZES {
        assert_frame_snapshot(
            &format!("research_walk_forward_{width}x{height}"),
            &state,
            width,
            height,
        );
    }
}

#[test]
fn research_cpcv_renders_at_both_reference_sizes() {
    let result: CpcvResult = golden_research("btc_1h__cpcv.json");
    let state = research_study_state(ResearchStudy::Cpcv, ResearchResult::Cpcv(Box::new(result)));
    for (width, height) in SIZES {
        assert_frame_snapshot(
            &format!("research_cpcv_{width}x{height}"),
            &state,
            width,
            height,
        );
    }
}

#[test]
fn markets_empty_renders_at_both_reference_sizes() {
    for (width, height) in SIZES {
        let state = connected_state(Workspace::Markets);
        assert_frame_snapshot(
            &format!("markets_empty_{width}x{height}"),
            &state,
            width,
            height,
        );
    }
}

#[test]
fn markets_loaded_renders_at_both_reference_sizes() {
    for (width, height) in SIZES {
        let state = loaded_state(Workspace::Markets);
        assert_frame_snapshot(
            &format!("markets_loaded_{width}x{height}"),
            &state,
            width,
            height,
        );
    }
}

#[test]
fn execution_renders_at_both_reference_sizes() {
    for (width, height) in SIZES {
        let state = connected_state(Workspace::Execution);
        assert_frame_snapshot(
            &format!("execution_{width}x{height}"),
            &state,
            width,
            height,
        );
    }
}

#[test]
fn intelligence_renders_at_both_reference_sizes() {
    for (width, height) in SIZES {
        let state = connected_state(Workspace::Intelligence);
        assert_frame_snapshot(
            &format!("intelligence_{width}x{height}"),
            &state,
            width,
            height,
        );
    }
}

#[test]
fn governance_renders_at_both_reference_sizes() {
    for (width, height) in SIZES {
        let state = connected_state(Workspace::Governance);
        assert_frame_snapshot(
            &format!("governance_{width}x{height}"),
            &state,
            width,
            height,
        );
    }
}

#[test]
fn the_command_palette_renders_at_both_reference_sizes() {
    let mut state = loaded_state(Workspace::Research);
    let _ = reduce(&mut state, Action::OpenPalette);
    for (width, height) in SIZES {
        assert_frame_snapshot(&format!("palette_{width}x{height}"), &state, width, height);
    }
}

#[test]
fn the_command_line_renders_at_both_reference_sizes() {
    let mut state = connected_state(Workspace::Research);
    let _ = reduce(&mut state, Action::OpenCommandLine);
    for character in "backtest --strategy ema_crossover".chars() {
        let _ = reduce(&mut state, Action::CommandLineInput(character));
    }
    for (width, height) in SIZES {
        assert_frame_snapshot(
            &format!("command_line_{width}x{height}"),
            &state,
            width,
            height,
        );
    }
}

#[test]
fn the_help_overlay_renders_at_both_reference_sizes() {
    let mut state = connected_state(Workspace::Research);
    let _ = reduce(&mut state, Action::ToggleHelp);
    for (width, height) in SIZES {
        assert_frame_snapshot(&format!("help_{width}x{height}"), &state, width, height);
    }
}

#[test]
fn the_status_bar_and_toast_stack_render_at_both_reference_sizes() {
    let state = fully_featured_state();
    for (width, height) in SIZES {
        assert_frame_snapshot(
            &format!("status_bar_toasts_{width}x{height}"),
            &state,
            width,
            height,
        );
    }
}

#[test]
fn workspace_snapshots_cover_every_workspace_at_80x24_and_200x60() {
    let mut views = 0_usize;
    for workspace in Workspace::ALL {
        let empty = connected_state(workspace);
        let loaded = loaded_state(workspace);
        for (width, height) in SIZES {
            let id = workspace.as_str();
            assert_frame_snapshot(
                &format!("{id}_empty_{width}x{height}"),
                &empty,
                width,
                height,
            );
            assert_frame_snapshot(
                &format!("{id}_loaded_{width}x{height}"),
                &loaded,
                width,
                height,
            );
            views += 2;
        }
    }
    assert!(
        views >= 16,
        "the golden corpus needs at least 16 workspace views, got {views}"
    );
}

#[test]
fn draw_frame_matches_the_injected_theme_frame() {
    let mut state = connected_state(Workspace::Markets);
    state.set_viewport(Viewport::new(80, 24));
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("test terminal");
    draw_frame(&mut terminal, &state).expect("frame renders");
    let reference = snapshot_terminal(&state, 80, 24);
    assert_eq!(
        format!("{}", terminal.backend()),
        format!("{}", reference.backend()),
        "the snapshot helper must draw the same cells as draw_frame"
    );
}

// ---------------------------------------------------------------------------
// Reducer coverage for the data-backed workspaces
// ---------------------------------------------------------------------------

#[test]
fn loaded_market_data_flows_through_the_reducer_into_both_workspaces() {
    let mut state = AppState::new();
    let effects = reduce(&mut state, Action::LoadCandles(Box::new(candles_query())));
    assert_eq!(effects.len(), 1, "the request must produce one effect");
    assert_eq!(state.data().pending_requests, 1);

    let _ = reduce(
        &mut state,
        Action::CandlesLoaded(Box::new(candles_response())),
    );
    assert_eq!(state.data().pending_requests, 0);
    assert!(state.data().last_error.is_none());
    assert_eq!(
        state.data().candles.as_ref().map(CandlesResponse::len),
        Some(48)
    );

    let _ = reduce(
        &mut state,
        Action::BacktestFinished {
            result: Box::new(backtest()),
            candles: [].into(),
        },
    );
    assert_eq!(
        state
            .data()
            .backtest
            .as_ref()
            .map(|result| result.id.as_str()),
        Some("BT-SNAPSHOT")
    );

    let mut markets = state.clone();
    let _ = reduce(&mut markets, Action::SelectWorkspace(Workspace::Markets));
    let markets_text = frame_text(&markets, 80, 24);
    assert!(
        markets_text.contains("BTC/USD")
            && markets_text.contains("+0.83%")
            && markets_text.contains("115.25"),
        "the loaded close and change must reach the 80x24 Markets frame:\n{markets_text}"
    );
    let markets_wide = frame_text(&markets, 200, 60);
    assert!(
        markets_wide.contains("115.2500"),
        "the loaded last close must reach the 200x60 watchlist:\n{markets_wide}"
    );

    let research_text = frame_text(&state, 200, 60);
    assert!(
        research_text.contains("BT-SNAPSHOT"),
        "the loaded report must reach the Report pane:\n{research_text}"
    );
}

#[test]
fn a_failed_backtest_request_is_rendered_by_the_research_runner() {
    let mut state = state_for(Workspace::Research);
    let effects = reduce(&mut state, Action::RunBacktest(Box::new(run_request())));
    assert_eq!(effects.len(), 1, "the request must produce one effect");
    assert_eq!(state.data().pending_requests, 1);

    let _ = reduce(
        &mut state,
        Action::RequestFailed {
            request: RequestKind::Backtest,
            reason: "no closed candles".into(),
        },
    );

    assert_eq!(state.data().pending_requests, 0);
    assert_eq!(
        state.data().last_error.as_deref(),
        Some("no closed candles")
    );
    assert!(
        state.status().message.contains("backtest failed"),
        "status was {:?}",
        state.status().message
    );
    assert_eq!(state.toasts().len(), 1, "a failure must raise one toast");

    let text = frame_text(&state, 80, 24);
    assert!(text.contains("failed"), "runner state missing:\n{text}");
    assert!(text.contains("Last error"), "error row missing:\n{text}");
    assert!(
        text.contains("no closed candles"),
        "failure reason missing:\n{text}"
    );
}

#[test]
fn opening_a_strategy_targets_research_and_requests_metadata() {
    let mut state = state_for(Workspace::Markets);

    let effects = reduce(&mut state, Action::OpenStrategy(StrategyId::EmaCrossover));
    assert_eq!(
        effects.iter().map(Effect::call).collect::<Vec<_>>(),
        vec![&Effect::Strategy(StrategyId::EmaCrossover)],
        "opening a strategy must request its metadata"
    );
    assert_eq!(state.workspace(), Workspace::Research);
    assert_eq!(state.data().pending_requests, 1);

    let _ = reduce(
        &mut state,
        Action::StrategyLoaded(Box::new(strategy_detail())),
    );
    assert_eq!(state.data().pending_requests, 0);
    assert_eq!(
        state
            .data()
            .strategy_detail
            .as_ref()
            .map(|detail| detail.summary.id),
        Some(StrategyId::EmaCrossover)
    );

    let text = frame_text(&state, 200, 60);
    assert!(
        text.contains("ema_crossover"),
        "the opened strategy must reach the Strategy Lab:\n{text}"
    );
    assert!(
        text.contains("Entry rules"),
        "the strategy preview must list its rules:\n{text}"
    );
}

#[test]
fn focus_pane_named_targets_workspace_panes_and_warns_when_missing() {
    let mut state = state_for(Workspace::Markets);
    let _ = reduce(&mut state, Action::FocusPaneNamed("Chart".to_owned()));
    assert_eq!(state.focus(), PaneId::new(1), "Chart is the second pane");

    let before = state.focus();
    let _ = reduce(
        &mut state,
        Action::FocusPaneNamed("Time & Sales".to_owned()),
    );
    assert_eq!(state.focus(), before, "a missing pane must not move focus");
    assert_eq!(state.toasts().len(), 1);
    let toast = &state.toasts().visible()[0];
    assert_eq!(toast.severity(), ToastSeverity::Warning);
    assert!(
        toast.message().contains("no pane named"),
        "warning was {:?}",
        toast.message()
    );

    let mut research = state_for(Workspace::Research);
    let _ = reduce(&mut research, Action::FocusPaneNamed("Report".to_owned()));
    assert_eq!(research.focus(), PaneId::new(2), "Report is the third pane");
}

#[test]
fn workspace_focus_scroll_and_data_survive_workspace_switches() {
    let mut state = state_for(Workspace::Markets);
    let _ = reduce(&mut state, Action::FocusNextPane);
    let _ = reduce(&mut state, Action::ScrollFocused(2));
    assert_eq!(state.focus(), PaneId::new(1));
    assert_eq!(state.pane(PaneId::new(1)).map(|pane| pane.scroll), Some(2));

    let _ = reduce(
        &mut state,
        Action::CandlesLoaded(Box::new(candles_response())),
    );

    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Research));
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));

    assert_eq!(state.focus(), PaneId::new(1), "focus is per workspace");
    assert_eq!(
        state.pane(PaneId::new(1)).map(|pane| pane.scroll),
        Some(2),
        "scroll offset is per workspace"
    );
    assert!(
        state.data().candles.is_some(),
        "loaded data is session-wide and must survive the switch"
    );
}
