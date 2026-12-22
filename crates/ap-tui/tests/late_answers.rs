//! F11: an answer belongs to the request that asked for it.
//!
//! The shell runs every call on its own worker, so answers come back in any
//! order. Each test asks for A, then for B, and delivers B before A. Whatever A
//! brings, a result or an error, B must be what the screen, the status line and
//! the export show afterwards.
//!
//! The client echoes the request into its answer, so a mixed-up answer is
//! visible in the data itself.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use ap_api::{
    ApiClient, ApiError, BacktestRunRequest, CandlesQuery, CandlesResponse, HealthResponse,
    SqlQueryRequest, SqlQueryResponse, StrategyDetail, StrategySummary,
};
use ap_backtest::{
    BacktestAssumptions, BacktestMetrics, BacktestRequest, BacktestResult, CpcvResult, EquityPoint,
    MonteCarloResult, WalkForwardResult,
};
use ap_core::enums::{OperationalMode, ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_core::{Price, Qty};
use ap_data::{Bar, MarketEvent};
use ap_strategy::StrategyId;
use ap_testkit::GoldenFixtures;
use ap_tui::{
    Action, AppState, Effect, ResearchStudy, ResolveOptions, Theme, ThemeName, ToastSeverity,
    Workspace, execute_effect, reduce, render_with_theme, resolve as resolve_theme,
    run_tearsheet_export,
};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde::Deserialize;

/// `2026-01-01T00:00:00Z`, the workspace's frozen test epoch.
const OPEN_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;
const MINUTE_MS: i64 = 60_000;

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("valid instant")
}

fn candle(open_ms: i64, close: &str) -> Candle {
    let price: Price = close.parse().expect("valid price");
    Candle {
        time: instant(open_ms),
        open: price,
        high: price,
        low: price,
        close: price,
        volume: "1".parse::<Qty>().expect("valid quantity"),
        trades: Some(1),
    }
}

/// The frozen `output` document of one research fixture.
fn golden<T: for<'de> Deserialize<'de>>(file: &str) -> T {
    #[derive(Deserialize)]
    struct Envelope<T> {
        output: T,
    }
    let path = PathBuf::from(format!("research/{file}"));
    let fixture: Envelope<T> = GoldenFixtures::new()
        .read_typed(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    fixture.output
}

/// Answers every call with the request written into the result.
struct Echo {
    /// Whether every call fails instead, naming what was asked.
    down: bool,
}

/// The endpoint while it works.
const UP: Echo = Echo { down: false };
/// The endpoint while it does not.
const DOWN: Echo = Echo { down: true };

impl Echo {
    fn check(&self, method: &str, asked: &str) -> Result<(), ApiError> {
        if self.down {
            Err(ApiError::invalid_request(method, format!("{asked} broke")))
        } else {
            Ok(())
        }
    }
}

impl ApiClient for Echo {
    fn health(&self) -> Result<HealthResponse, ApiError> {
        self.check("health", "the probe")?;
        Ok(HealthResponse::ready("algopal", OperationalMode::Paper))
    }

    fn candles(&self, query: &CandlesQuery) -> Result<CandlesResponse, ApiError> {
        self.check("candles", &query.symbol)?;
        Ok(CandlesResponse {
            symbol: query.symbol.clone(),
            timeframe: query.timeframe,
            venue: query.venue,
            candles: vec![candle(OPEN_MS, "100")],
        })
    }

    fn strategies(&self) -> Result<Vec<StrategySummary>, ApiError> {
        self.check("strategies", "the list")?;
        Ok(Vec::new())
    }

    fn strategy(&self, id: StrategyId) -> Result<StrategyDetail, ApiError> {
        self.check("strategy", id.as_str())?;
        Ok(StrategyDetail {
            summary: StrategySummary {
                id,
                name: id.as_str().to_owned(),
                category: "TREND".to_owned(),
                description: "echo".to_owned(),
            },
            entry_rules: Vec::new(),
            exit_rules: Vec::new(),
            assumptions: Vec::new(),
            parameters: Vec::new(),
        })
    }

    fn run_backtest(&self, run: &BacktestRunRequest) -> Result<BacktestResult, ApiError> {
        self.run_backtest_with_bars(run).map(|(result, _)| result)
    }

    fn run_backtest_with_bars(
        &self,
        run: &BacktestRunRequest,
    ) -> Result<(BacktestResult, Vec<Candle>), ApiError> {
        self.check("backtest", &run.request.symbol)?;
        Ok((report(run), bars_of(run)))
    }

    fn sql_query(&self, request: &SqlQueryRequest) -> Result<SqlQueryResponse, ApiError> {
        self.check("sql", &request.sql)?;
        Ok(SqlQueryResponse {
            columns: vec!["asked".to_owned()],
            rows: vec![vec![request.sql.clone()]],
            truncated: false,
            elapsed_ms: 1,
        })
    }

    fn walk_forward(&self, run: &BacktestRunRequest) -> Result<WalkForwardResult, ApiError> {
        self.check("walk-forward", &run.request.symbol)?;
        let mut result: WalkForwardResult = golden("btc_1h__walk_forward.json");
        result.symbol.clone_from(&run.request.symbol);
        Ok(result)
    }

    fn cpcv(&self, run: &BacktestRunRequest) -> Result<CpcvResult, ApiError> {
        self.check("cpcv", &run.request.symbol)?;
        let mut result: CpcvResult = golden("btc_1h__cpcv.json");
        result.symbol.clone_from(&run.request.symbol);
        Ok(result)
    }

    fn monte_carlo(
        &self,
        run: &BacktestRunRequest,
        _iterations: usize,
        _block_size: usize,
    ) -> Result<MonteCarloResult, ApiError> {
        self.check("monte-carlo", &run.request.symbol)?;
        Ok(golden("btc_1h__monte_carlo.json"))
    }
}

/// A report that names the symbol it was asked about, in its id as well.
fn report(run: &BacktestRunRequest) -> BacktestResult {
    BacktestResult {
        id: format!("BT-{}", &run.request.symbol[..3]),
        symbol: run.request.symbol.clone(),
        timeframe: run.request.timeframe,
        strategy_id: run.request.strategy_id,
        strategy_name: run.request.strategy_id.as_str().to_owned(),
        provider: ProviderId::Kraken,
        candle_count: 1,
        start_time: run.start,
        end_time: run.end,
        initial_capital: 100_000.0,
        final_equity: 100_000.0,
        assumptions: BacktestAssumptions {
            fee_bps: 4.0,
            slippage_bps: 3.0,
            execution_model: "next bar open".to_owned(),
            annualization_basis: "8760 periods/yr (1h)".to_owned(),
            disclaimer: "research only".to_owned(),
        },
        metrics: BacktestMetrics {
            total_return_pct: 0.0,
            net_pnl: 0.0,
            cagr_pct: 0.0,
            benchmark_buy_hold_pct: 0.0,
            excess_return_pct: 0.0,
            sharpe_ratio: 0.0,
            sortino_ratio: 0.0,
            calmar_ratio: 0.0,
            max_drawdown_pct: 0.0,
            avg_drawdown_pct: 0.0,
            profit_factor: 0.0,
            win_rate_pct: 0.0,
            total_trades: 0,
            avg_win: 0.0,
            avg_loss: 0.0,
            expectancy: 0.0,
            exposure_pct: 0.0,
            var95_pct: 0.0,
            expected_shortfall95_pct: 0.0,
        },
        equity_curve: vec![EquityPoint {
            time: run.start,
            equity: 100_000.0,
            drawdown_pct: 0.0,
            benchmark: 100_000.0,
        }],
        trades: Vec::new(),
        generated_at: run.generated_at,
    }
}

/// The bars of one run; their close tells the two symbols apart.
fn bars_of(run: &BacktestRunRequest) -> Vec<Candle> {
    let close = if run.request.symbol == "BTC/USD" {
        "100"
    } else {
        "200"
    };
    vec![candle(OPEN_MS, close)]
}

fn run_of(symbol: &str) -> Action {
    Action::RunBacktest(Box::new(BacktestRunRequest::new(
        BacktestRequest {
            symbol: symbol.to_owned(),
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
    )))
}

fn chart_of(symbol: &str, timeframe: Timeframe) -> Action {
    Action::LoadCandles(Box::new(CandlesQuery::new(
        symbol,
        timeframe,
        instant(OPEN_MS),
        instant(OPEN_MS + 4 * HOUR_MS),
    )))
}

fn sql_of(query: &str) -> Action {
    Action::RunSql {
        query: query.to_owned(),
        request: Box::new(SqlQueryRequest::new(query)),
    }
}

/// Starts one request and returns the call the shell would hand to a worker.
fn ask(state: &mut AppState, action: Action) -> Effect {
    let mut effects = reduce(state, action);
    assert_eq!(effects.len(), 1, "one request, one call: {effects:?}");
    effects.remove(0)
}

/// The worker for `call` finishes now, and the shell feeds its answer back.
fn deliver(state: &mut AppState, client: &Echo, call: &Effect) -> Vec<Effect> {
    let answer = execute_effect(client, call).expect("a request answers");
    reduce(state, answer)
}

/// The text of a whole drawn frame.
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

/// What a late answer could spoil besides the data: the error line, the status
/// line, the notifications and the count of calls in flight.
fn surroundings(state: &AppState) -> (Option<String>, String, usize, u32) {
    (
        state.data().last_error.clone(),
        state.status().message.clone(),
        state.toasts().len(),
        state.data().pending_requests,
    )
}

#[test]
fn a_late_backtest_does_not_replace_the_newer_report_or_its_export() {
    let mut state = AppState::new();
    let older = ask(&mut state, run_of("BTC/USD"));
    let newer = ask(&mut state, run_of("ETH/USD"));

    let _ = deliver(&mut state, &UP, &newer);
    let _ = deliver(&mut state, &UP, &older);

    let shown = screen(&mut state);
    assert!(
        shown.contains("BT-ETH") && !shown.contains("BT-BTC"),
        "the screen must show the backtest asked for last:\n{shown}"
    );
    assert_eq!(state.data().pending_requests, 0, "both calls have ended");

    let effects = reduce(&mut state, Action::ExportTearsheet);
    let [Effect::ExportTearsheet(job)] = effects.as_slice() else {
        panic!("expected one export, got {effects:?}");
    };
    assert_eq!(job.result.symbol, "ETH/USD");
    assert_eq!(
        job.candles.as_ref(),
        [candle(OPEN_MS, "200")],
        "the export measures the bars of the report it prints"
    );
    let mut job = job.clone();
    job.destination =
        std::env::temp_dir().join(format!("algopal-late-answers-{}.html", std::process::id()));
    let written = run_tearsheet_export(&job);
    assert!(
        matches!(written, Action::TearsheetExported { .. }),
        "{written:?}"
    );
    let page = std::fs::read_to_string(&job.destination).expect("the export was written");
    let _ = std::fs::remove_file(&job.destination);
    assert!(
        page.contains("BT-ETH") && !page.contains("BT-BTC") && !page.contains("BTC/USD"),
        "the exported page must hold only the newer report"
    );
}

#[test]
fn a_late_backtest_error_is_not_reported_against_the_newer_report() {
    let mut state = AppState::new();
    let older = ask(&mut state, run_of("BTC/USD"));
    let newer = ask(&mut state, run_of("ETH/USD"));
    let _ = deliver(&mut state, &UP, &newer);
    let (error, status, toasts, _) = surroundings(&state);

    let _ = deliver(&mut state, &DOWN, &older);

    assert_eq!(
        surroundings(&state),
        (error, status, toasts, 0),
        "nobody is waiting for the older backtest any more"
    );
    let shown = screen(&mut state);
    assert!(
        shown.contains("BT-ETH") && !shown.contains("BTC/USD broke"),
        "{shown}"
    );
}

#[test]
fn an_answer_is_dropped_while_the_newer_request_is_still_running() {
    let mut state = AppState::new();
    let older = ask(&mut state, run_of("BTC/USD"));
    let newer = ask(&mut state, run_of("ETH/USD"));

    let _ = deliver(&mut state, &UP, &older);
    assert!(
        state.data().backtest.is_none(),
        "the older report would be shown as the answer to the newer request"
    );
    assert_eq!(state.data().pending_requests, 1, "the newer one still runs");

    let _ = deliver(&mut state, &UP, &newer);
    assert_eq!(
        state
            .data()
            .backtest
            .as_ref()
            .map(|row| row.symbol.as_str()),
        Some("ETH/USD")
    );
    assert_eq!(state.data().pending_requests, 0);
}

#[test]
fn asking_for_the_same_backtest_twice_shows_the_second_answer() {
    // The two requests are equal, but the store may have changed in between:
    // the query alone cannot say which answer is the current one.
    let mut state = AppState::new();
    let older = ask(&mut state, run_of("BTC/USD"));
    let newer = ask(&mut state, run_of("BTC/USD"));
    let _ = deliver(&mut state, &UP, &newer);
    let (error, status, toasts, _) = surroundings(&state);

    let _ = deliver(&mut state, &DOWN, &older);

    assert!(state.data().backtest.is_some());
    assert_eq!(surroundings(&state), (error, status, toasts, 0));
}

#[test]
fn a_study_of_the_previous_backtest_never_lands_under_the_new_one() {
    for study in ResearchStudy::ALL {
        for client in [&UP, &DOWN] {
            let mut state = AppState::new();
            let first = ask(&mut state, run_of("BTC/USD"));
            let _ = deliver(&mut state, &UP, &first);
            let late = ask(&mut state, Action::RunResearchStudy(study));
            let second = ask(&mut state, run_of("ETH/USD"));
            let _ = deliver(&mut state, &UP, &second);
            let tab = state.data().research_tab;
            let (error, status, toasts, _) = surroundings(&state);

            let _ = deliver(&mut state, client, &late);

            let data = state.data();
            assert!(
                data.walk_forward.is_none() && data.cpcv.is_none() && data.monte_carlo.is_none(),
                "{study:?} of BTC/USD was filed under the ETH/USD report"
            );
            assert_eq!(data.research_tab, tab, "the open tab must not jump");
            assert_eq!(surroundings(&state), (error, status, toasts, 0));
        }
    }
}

#[test]
fn a_failed_backtest_leaves_no_study_of_its_own_under_the_report_that_stays() {
    // Asked while the backtest runs, a study is for that backtest. When it
    // fails, the older report stays, and it must not get the study.
    for study_first in [true, false] {
        let mut state = AppState::new();
        let first = ask(&mut state, run_of("BTC/USD"));
        let _ = deliver(&mut state, &UP, &first);
        let second = ask(&mut state, run_of("ETH/USD"));
        let study = ask(&mut state, Action::RunResearchStudy(ResearchStudy::Cpcv));

        if study_first {
            let _ = deliver(&mut state, &UP, &study);
            let _ = deliver(&mut state, &DOWN, &second);
        } else {
            let _ = deliver(&mut state, &DOWN, &second);
            let _ = deliver(&mut state, &UP, &study);
        }

        let data = state.data();
        assert_eq!(
            data.backtest.as_ref().map(|row| row.symbol.as_str()),
            Some("BTC/USD")
        );
        assert!(
            data.cpcv.is_none(),
            "the CPCV of ETH/USD was filed under the BTC/USD report (study first: {study_first})"
        );
        assert_eq!(data.pending_requests, 0);
        assert!(
            data.last_error
                .as_deref()
                .is_some_and(|reason| reason.contains("ETH/USD broke")),
            "the failure itself is still reported: {:?}",
            data.last_error
        );

        // The next study is about the report on screen.
        let next = ask(&mut state, Action::RunResearchStudy(ResearchStudy::Cpcv));
        let _ = deliver(&mut state, &UP, &next);
        assert_eq!(
            state.data().cpcv.as_ref().map(|row| row.symbol.as_str()),
            Some("BTC/USD"),
            "a study must describe the report above it"
        );
    }
}

#[test]
fn different_studies_of_one_backtest_all_arrive_in_any_order() {
    let mut state = AppState::new();
    let run = ask(&mut state, run_of("BTC/USD"));
    let _ = deliver(&mut state, &UP, &run);
    let calls: Vec<Effect> = ResearchStudy::ALL
        .into_iter()
        .map(|study| ask(&mut state, Action::RunResearchStudy(study)))
        .collect();

    for call in calls.iter().rev() {
        let _ = deliver(&mut state, &UP, call);
    }

    let data = state.data();
    assert!(data.walk_forward.is_some() && data.cpcv.is_some() && data.monte_carlo.is_some());
    assert_eq!(data.pending_requests, 0);
}

#[test]
fn a_late_chart_window_does_not_replace_the_newer_one() {
    let mut state = AppState::new();
    let older = ask(&mut state, chart_of("BTC/USD", Timeframe::H1));
    let newer = ask(&mut state, chart_of("ETH/USD", Timeframe::M15));
    let _ = deliver(&mut state, &UP, &newer);
    let (error, status, toasts, _) = surroundings(&state);
    let indicators = state.data().indicators_loading;

    let follow_up = deliver(&mut state, &UP, &older);

    let chart = state.data().candles.as_ref().expect("a chart is loaded");
    assert_eq!(
        (chart.symbol.as_str(), chart.timeframe),
        ("ETH/USD", Timeframe::M15)
    );
    assert!(
        follow_up.is_empty(),
        "a dropped window starts no indicator work: {follow_up:?}"
    );
    assert_eq!(state.data().indicators_loading, indicators);
    assert_eq!(surroundings(&state), (error, status, toasts, 0));
}

#[test]
fn a_late_chart_error_is_not_reported_against_the_newer_window() {
    let mut state = AppState::new();
    let older = ask(&mut state, chart_of("BTC/USD", Timeframe::H1));
    let newer = ask(&mut state, chart_of("ETH/USD", Timeframe::H1));
    let _ = deliver(&mut state, &UP, &newer);
    let (error, status, toasts, _) = surroundings(&state);

    let _ = deliver(&mut state, &DOWN, &older);

    assert_eq!(surroundings(&state), (error, status, toasts, 0));
}

#[test]
fn a_background_chart_refill_never_takes_over_from_the_chart_the_user_asked_for() {
    /// The minute that closed on the chart that is still on screen.
    fn closed_minute() -> Action {
        let one: Price = "1".parse().expect("valid price");
        Action::LiveMarketEvent(Box::new(MarketEvent::Bar(Bar {
            symbol: "A8/USD".to_owned(),
            venue: ProviderId::Coinbase,
            timeframe: Timeframe::M1,
            open_time: instant(OPEN_MS + MINUTE_MS),
            open: one,
            high: one,
            low: one,
            close: one,
            volume: "1".parse::<Qty>().expect("valid quantity"),
            trades: Some(1),
            received_at: instant(OPEN_MS + 2 * MINUTE_MS),
        })))
    }

    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::EnableTapeFeed);
    let first = ask(&mut state, chart_of("A8/USD", Timeframe::M1));
    let _ = deliver(&mut state, &UP, &first);

    // A refill counts as a call in flight, and ends only its own count.
    let other = ask(&mut state, Action::LoadStrategies);
    let refill = ask(&mut state, closed_minute());
    assert_eq!(state.data().pending_requests, 2);
    let _ = deliver(&mut state, &UP, &refill);
    assert_eq!(state.data().pending_requests, 1, "the listing still runs");
    let _ = deliver(&mut state, &UP, &other);

    // The user opens another symbol; the old chart's next minute closes first.
    let chosen = ask(&mut state, chart_of("BTC/USD", Timeframe::M1));
    for call in reduce(&mut state, closed_minute()) {
        let _ = deliver(&mut state, &UP, &call);
    }
    let _ = deliver(&mut state, &UP, &chosen);
    assert_eq!(
        state.data().candles.as_ref().map(|row| row.symbol.as_str()),
        Some("BTC/USD"),
        "the chart the user asked for must open"
    );
    assert_eq!(state.data().pending_requests, 0);
}

#[test]
fn late_grid_tiles_of_another_symbol_are_dropped() {
    let grid = |symbol: &str| Action::ConfigureMtfGrid {
        symbol: Some(symbol.to_owned()),
        timeframes: None,
        now: instant(OPEN_MS + 24 * HOUR_MS),
    };
    let mut state = AppState::new();
    let older = reduce(&mut state, grid("BTC/USD"));
    let newer = reduce(&mut state, grid("ETH/USD"));
    assert_eq!((older.len(), newer.len()), (4, 4));

    // The four tiles of one grid are one answer in four parts: all of them
    // count, in any order.
    for call in newer.iter().rev() {
        let _ = deliver(&mut state, &UP, call);
    }
    let (error, status, toasts, _) = surroundings(&state);
    let _ = deliver(&mut state, &DOWN, &older[0]);
    for call in &older[1..] {
        let _ = deliver(&mut state, &UP, call);
    }

    let panes = &state.data().mtf.panes;
    assert_eq!(panes.len(), 4);
    assert!(
        panes.iter().all(|pane| pane.response.symbol == "ETH/USD"),
        "the grid mixes two symbols: {:?}",
        panes
            .iter()
            .map(|pane| (pane.timeframe, pane.response.symbol.as_str()))
            .collect::<Vec<_>>()
    );
    assert_eq!(surroundings(&state), (error, status, toasts, 0));
}

#[test]
fn a_grid_with_other_timeframes_takes_no_tile_of_the_previous_grid() {
    let grid = |timeframes| Action::ConfigureMtfGrid {
        symbol: Some("ETH/USD".to_owned()),
        timeframes: Some(timeframes),
        now: instant(OPEN_MS + 24 * HOUR_MS),
    };
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    let older = reduce(
        &mut state,
        grid([Timeframe::M1, Timeframe::M5, Timeframe::M15, Timeframe::H1]),
    );
    let newer = reduce(
        &mut state,
        grid([Timeframe::M15, Timeframe::H1, Timeframe::H4, Timeframe::D1]),
    );
    for call in &newer {
        let _ = deliver(&mut state, &UP, call);
    }
    let before = surroundings(&state);

    // The one-minute tile has no place in the new grid, so its failure is not
    // the new grid's failure either.
    let _ = deliver(&mut state, &DOWN, &older[0]);

    let after = surroundings(&state);
    assert_eq!((after.0, after.1, after.2), (before.0, before.1, before.2));
    assert_eq!(after.3, 3, "three calls of the older grid still run");
}

#[test]
fn a_late_query_result_does_not_replace_the_newer_table() {
    for client in [&UP, &DOWN] {
        let mut state = AppState::new();
        let older = ask(&mut state, sql_of("SELECT 1"));
        let newer = ask(&mut state, sql_of("SELECT 2"));
        let _ = deliver(&mut state, &UP, &newer);
        let (error, status, toasts, _) = surroundings(&state);

        let _ = deliver(&mut state, client, &older);

        let table = state.data().sql_result.as_ref().expect("a table is shown");
        assert_eq!(table.query, "SELECT 2");
        assert_eq!(table.response.rows, [["SELECT 2".to_owned()]]);
        assert_eq!(surroundings(&state), (error, status, toasts, 0));
    }
}

#[test]
fn a_cleared_query_view_stays_clear() {
    let mut state = AppState::new();
    let running = ask(&mut state, sql_of("SELECT 1"));
    let _ = reduce(&mut state, Action::ClearSqlResult);

    let _ = deliver(&mut state, &UP, &running);

    assert!(
        state.data().sql_result.is_none(),
        "the view was cleared after this query was asked"
    );
    assert_eq!(state.data().pending_requests, 0);
}

#[test]
fn a_late_strategy_does_not_replace_the_one_opened_after_it() {
    for client in [&UP, &DOWN] {
        let mut state = AppState::new();
        let older = ask(&mut state, Action::LoadStrategy(StrategyId::EmaCrossover));
        let newer = ask(
            &mut state,
            Action::LoadStrategy(StrategyId::RsiMeanReversion),
        );
        let _ = deliver(&mut state, &UP, &newer);
        let (error, status, toasts, _) = surroundings(&state);

        let _ = deliver(&mut state, client, &older);

        assert_eq!(
            state
                .data()
                .strategy_detail
                .as_ref()
                .map(|row| row.summary.id),
            Some(StrategyId::RsiMeanReversion)
        );
        assert_eq!(surroundings(&state), (error, status, toasts, 0));
    }
}

#[test]
fn an_old_probe_that_fails_late_does_not_report_a_healthy_endpoint_offline() {
    let mut state = AppState::new();
    let older = ask(&mut state, Action::RefreshHealth);
    let newer = ask(&mut state, Action::RefreshHealth);
    let _ = deliver(&mut state, &UP, &newer);

    let _ = deliver(&mut state, &DOWN, &older);

    assert_eq!(state.status().connection, ap_tui::ConnectionState::Online);
    assert_eq!(state.data().pending_requests, 0);
}

#[test]
fn the_newest_request_still_reports_its_own_failure() {
    let mut state = AppState::new();
    let older = ask(&mut state, run_of("BTC/USD"));
    let _ = deliver(&mut state, &UP, &older);
    let newer = ask(&mut state, run_of("ETH/USD"));

    let _ = deliver(&mut state, &DOWN, &newer);

    assert!(
        state
            .data()
            .last_error
            .as_deref()
            .is_some_and(|reason| reason.contains("ETH/USD broke")),
        "{:?}",
        state.data().last_error
    );
    assert!(state.status().message.contains("backtest failed"));
    assert_eq!(
        state.toasts().visible().last().map(ap_tui::Toast::severity),
        Some(ToastSeverity::Error)
    );
    assert_eq!(state.data().pending_requests, 0);
}
