//! Reducer/effect mapping for every `ApiClient` call.
//!
//! The fake client is synchronous and canned: no network, no history store,
//! and no wall clock. Each test drives `reduce` or `execute_effect` directly,
//! which is the exact seam the async shell uses.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_api::{
    ApiClient, ApiError, BacktestRunRequest, CandlesQuery, CandlesResponse, HealthResponse,
    HealthStatus, StrategyDetail, StrategySummary,
};
use ap_backtest::{
    BacktestAssumptions, BacktestMetrics, BacktestRequest, BacktestResult, EquityPoint,
};
use ap_core::enums::{OperationalMode, ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_core::{Price, Qty};
use ap_strategy::StrategyId;
use ap_tui::{Action, AppState, Effect, RequestKind, RequestTarget, execute_effect, reduce};
use jiff::Timestamp;

/// `2026-01-01T00:00:00Z`, the workspace's frozen test epoch.
const OPEN_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("valid instant")
}

fn price(raw: &str) -> Price {
    raw.parse().expect("valid price")
}

fn qty(raw: &str) -> Qty {
    raw.parse().expect("valid quantity")
}

fn health() -> HealthResponse {
    HealthResponse::ready("algopal", OperationalMode::Paper)
}

fn summary() -> StrategySummary {
    StrategySummary {
        id: StrategyId::EmaCrossover,
        name: "EMA 20/50 Trend Crossover".to_owned(),
        category: "TREND".to_owned(),
        description: "test definition".to_owned(),
    }
}

fn detail() -> StrategyDetail {
    StrategyDetail {
        summary: summary(),
        entry_rules: vec!["fast crosses above slow".to_owned()],
        exit_rules: vec!["fast crosses below slow".to_owned()],
        assumptions: vec!["next bar open".to_owned()],
        parameters: Vec::new(),
    }
}

fn candles() -> CandlesResponse {
    CandlesResponse {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        venue: Some(ProviderId::Kraken),
        candles: vec![Candle {
            time: instant(OPEN_MS),
            open: price("100"),
            high: price("101"),
            low: price("99"),
            close: price("100.5"),
            volume: qty("10"),
            trades: Some(3),
        }],
    }
}

fn metrics() -> BacktestMetrics {
    BacktestMetrics {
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
        candle_count: 1,
        start_time: instant(OPEN_MS),
        end_time: instant(OPEN_MS + HOUR_MS),
        initial_capital: 100_000.0,
        final_equity: 100_000.0,
        assumptions: BacktestAssumptions {
            fee_bps: 4.0,
            slippage_bps: 3.0,
            execution_model: "next bar open".to_owned(),
            annualization_basis: "8760 periods/yr (1h)".to_owned(),
            disclaimer: "research only".to_owned(),
        },
        metrics: metrics(),
        equity_curve: vec![EquityPoint {
            time: instant(OPEN_MS),
            equity: 100_000.0,
            drawdown_pct: 0.0,
            benchmark: 100_000.0,
        }],
        trades: Vec::new(),
        generated_at: instant(OPEN_MS + HOUR_MS),
    }
}

fn query() -> CandlesQuery {
    CandlesQuery::new(
        "BTC/USD",
        Timeframe::H1,
        instant(OPEN_MS),
        instant(OPEN_MS + HOUR_MS),
    )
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
        instant(OPEN_MS + 86_400_000),
        instant(OPEN_MS + 86_400_000),
    )
}

/// A client that either answers every call from the canned fixtures or fails
/// every call with a typed error.
struct FakeClient {
    fail: bool,
    empty: bool,
}

impl FakeClient {
    const fn healthy() -> Self {
        Self {
            fail: false,
            empty: false,
        }
    }

    const fn failing() -> Self {
        Self {
            fail: true,
            empty: false,
        }
    }

    /// A store that holds no bars for the requested window.
    const fn empty_store() -> Self {
        Self {
            fail: false,
            empty: true,
        }
    }

    fn error(method: &str) -> ApiError {
        ApiError::invalid_request(method, "fake client is failing")
    }
}

impl ApiClient for FakeClient {
    fn health(&self) -> Result<HealthResponse, ApiError> {
        if self.fail {
            Err(Self::error("health"))
        } else {
            Ok(health())
        }
    }

    fn candles(&self, request: &CandlesQuery) -> Result<CandlesResponse, ApiError> {
        if self.fail {
            Err(Self::error("candles"))
        } else if self.empty {
            Err(ApiError::no_data(request.symbol.clone(), request.timeframe))
        } else {
            let mut response = candles();
            response.symbol.clone_from(&request.symbol);
            Ok(response)
        }
    }

    fn strategies(&self) -> Result<Vec<StrategySummary>, ApiError> {
        if self.fail {
            Err(Self::error("strategies"))
        } else {
            Ok(vec![summary()])
        }
    }

    fn strategy(&self, _id: StrategyId) -> Result<StrategyDetail, ApiError> {
        if self.fail {
            Err(Self::error("strategy"))
        } else {
            Ok(detail())
        }
    }

    fn run_backtest(&self, _request: &BacktestRunRequest) -> Result<BacktestResult, ApiError> {
        if self.fail {
            Err(Self::error("backtest"))
        } else {
            Ok(backtest())
        }
    }
}

#[test]
fn every_request_action_returns_exactly_one_effect() {
    let mut state = AppState::new();
    let cases = [
        (Action::RefreshHealth, RequestTarget::Health, Effect::Health),
        (
            Action::LoadStrategies,
            RequestTarget::Strategies,
            Effect::Strategies,
        ),
        (
            Action::LoadStrategy(StrategyId::EmaCrossover),
            RequestTarget::Strategy,
            Effect::Strategy(StrategyId::EmaCrossover),
        ),
        (
            Action::LoadCandles(Box::new(query())),
            RequestTarget::Candles,
            Effect::Candles(Box::new(query())),
        ),
        (
            Action::RunBacktest(Box::new(run_request())),
            RequestTarget::Backtest,
            Effect::Backtest(Box::new(run_request())),
        ),
    ];

    let mut generations = Vec::new();
    for (action, target, call) in cases {
        let effects = reduce(&mut state, action);
        let [Effect::Request { id, call: actual }] = effects.as_slice() else {
            panic!("expected exactly one request for {target:?}, got {effects:?}");
        };
        assert_eq!(id.target, target);
        assert_eq!(actual.as_ref(), &call);
        generations.push(id.generation);
    }
    assert!(
        generations.windows(2).all(|pair| pair[0] < pair[1]),
        "every request has a name of its own: {generations:?}"
    );
    assert_eq!(state.data().pending_requests, 5);
}

#[test]
fn every_effect_maps_a_successful_call_to_its_result_action() {
    let client = FakeClient::healthy();

    match execute_effect(&client, &Effect::Health) {
        Some(Action::HealthLoaded(health)) => {
            assert_eq!(health.service, "algopal");
            assert_eq!(health.status, HealthStatus::Ok);
        }
        other => panic!("health mapped to {other:?}"),
    }

    match execute_effect(&client, &Effect::Strategies) {
        Some(Action::StrategiesLoaded(strategies)) => {
            assert_eq!(strategies.len(), 1);
            assert_eq!(strategies[0].id, StrategyId::EmaCrossover);
        }
        other => panic!("strategies mapped to {other:?}"),
    }

    match execute_effect(&client, &Effect::Strategy(StrategyId::EmaCrossover)) {
        Some(Action::StrategyLoaded(detail)) => {
            assert_eq!(detail.summary.id, StrategyId::EmaCrossover);
        }
        other => panic!("strategy mapped to {other:?}"),
    }

    match execute_effect(&client, &Effect::Candles(Box::new(query()))) {
        Some(Action::CandlesLoaded(candles)) => {
            assert_eq!(candles.symbol, "BTC/USD");
            assert_eq!(candles.len(), 1);
        }
        other => panic!("candles mapped to {other:?}"),
    }

    match execute_effect(&client, &Effect::Backtest(Box::new(run_request()))) {
        Some(Action::BacktestFinished { result, candles }) => {
            assert_eq!(result.id, "BT-TEST");
            assert!(candles.is_empty(), "this endpoint hands over no bars");
        }
        other => panic!("backtest mapped to {other:?}"),
    }
}

#[test]
fn every_failed_call_maps_to_a_typed_failure_naming_the_request() {
    let client = FakeClient::failing();
    let cases = [
        (Effect::Health, RequestKind::Health),
        (Effect::Strategies, RequestKind::Strategies),
        (
            Effect::Strategy(StrategyId::EmaCrossover),
            RequestKind::Strategy,
        ),
        (Effect::Candles(Box::new(query())), RequestKind::Candles),
        (
            Effect::Backtest(Box::new(run_request())),
            RequestKind::Backtest,
        ),
    ];

    for (effect, expected) in cases {
        match execute_effect(&client, &effect) {
            Some(Action::RequestFailed { request, reason }) => {
                assert_eq!(request, expected);
                assert!(!reason.is_empty(), "{request:?} must explain itself");
            }
            other => panic!("{effect:?} mapped to {other:?}"),
        }
    }
}

#[test]
fn quit_has_no_api_call() {
    assert!(execute_effect(&FakeClient::healthy(), &Effect::Quit).is_none());
}

#[test]
fn loaded_results_are_stored_and_mark_the_state_dirty() {
    let mut state = AppState::new();

    let _ = reduce(&mut state, Action::RefreshHealth);
    let _ = reduce(&mut state, Action::HealthLoaded(Box::new(health())));
    assert_eq!(state.status().connection, ap_tui::ConnectionState::Online);
    assert_eq!(state.data().pending_requests, 0);

    state.mark_clean();
    let _ = reduce(
        &mut state,
        Action::StrategiesLoaded(Box::new(vec![summary()])),
    );
    assert!(state.data().strategies_loaded);
    assert_eq!(state.data().strategies.len(), 1);
    assert!(state.is_dirty());

    state.mark_clean();
    let _ = reduce(&mut state, Action::StrategyLoaded(Box::new(detail())));
    assert_eq!(
        state
            .data()
            .strategy_detail
            .as_ref()
            .map(|row| row.summary.id),
        Some(StrategyId::EmaCrossover)
    );
    assert!(state.is_dirty());

    state.mark_clean();
    let _ = reduce(&mut state, Action::CandlesLoaded(Box::new(candles())));
    assert_eq!(
        state.data().candles.as_ref().map(CandlesResponse::len),
        Some(1)
    );
    assert!(state.is_dirty());

    state.mark_clean();
    let _ = reduce(
        &mut state,
        Action::BacktestFinished {
            result: Box::new(backtest()),
            candles: [].into(),
        },
    );
    assert_eq!(
        state.data().backtest.as_ref().map(|row| row.id.as_str()),
        Some("BT-TEST")
    );
    assert!(state.is_dirty());
}

#[test]
fn a_failure_updates_the_status_line_and_clears_the_pending_count() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::LoadStrategies);

    let _ = reduce(
        &mut state,
        Action::RequestFailed {
            request: RequestKind::Strategies,
            reason: "store unavailable".into(),
        },
    );

    assert_eq!(state.data().pending_requests, 0);
    assert_eq!(
        state.data().last_error.as_deref(),
        Some("store unavailable")
    );
    assert!(
        state.status().message.contains("strategies failed"),
        "status was {:?}",
        state.status().message
    );
    assert!(state.is_dirty());
}

#[test]
fn a_health_failure_reports_the_endpoint_offline() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::RefreshHealth);

    let _ = reduce(
        &mut state,
        Action::RequestFailed {
            request: RequestKind::Health,
            reason: "connection refused".into(),
        },
    );

    assert_eq!(state.status().connection, ap_tui::ConnectionState::Offline);
    assert!(state.status().message.contains("connection refused"));
    assert_eq!(state.data().pending_requests, 0);
}

#[test]
fn a_successful_call_clears_the_previous_error() {
    let mut state = AppState::new();
    let _ = reduce(
        &mut state,
        Action::RequestFailed {
            request: RequestKind::Strategies,
            reason: "temporary".into(),
        },
    );
    assert!(state.data().last_error.is_some());

    let _ = reduce(
        &mut state,
        Action::StrategiesLoaded(Box::new(vec![summary()])),
    );
    assert!(state.data().last_error.is_none());
}

#[test]
fn a_window_with_no_stored_bars_loads_as_an_empty_series_not_a_failure() {
    // A live startup asks for a window of stored bars the instant the feed
    // opens, and the venue's series in the store may hold nothing there yet.
    // The pane must take that as "empty chart that fills from the feed", not as
    // a failed load: no error, no pending request left behind.
    let mut state = AppState::new();
    let query = query();
    let action = execute_effect(
        &FakeClient::empty_store(),
        &Effect::Candles(Box::new(query.clone())),
    )
    .expect("a candles effect answers with one action");

    match &action {
        Action::CandlesLoaded(response) => {
            assert!(response.is_empty(), "the series is empty, not stale");
            assert_eq!(response.symbol, query.symbol);
            assert_eq!(response.timeframe, query.timeframe);
            assert_eq!(response.venue, query.venue);
        }
        other => panic!("expected CandlesLoaded, got {other:?}"),
    }

    let _ = reduce(&mut state, Action::LoadCandles(Box::new(query.clone())));
    assert_eq!(state.data().pending_requests, 1, "the load is in flight");

    let _ = reduce(&mut state, action);
    assert!(state.data().last_error.is_none(), "no error is recorded");
    assert_eq!(
        state.data().candles.as_ref().map(CandlesResponse::len),
        Some(0),
        "the pane holds the empty window"
    );
    assert_eq!(
        state.data().pending_requests,
        0,
        "the in-flight chip clears, so the header shows no request"
    );
}
