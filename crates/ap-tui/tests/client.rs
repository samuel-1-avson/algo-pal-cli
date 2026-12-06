//! `InProcessClient` behaviour: health, strategy metadata, and the empty-store
//! error paths. No network is contacted; the store roots are deliberately
//! missing directories, so every read returns the store's empty result.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp
)]

use std::path::PathBuf;

use ap_api::{API_VERSION, ApiClient, ApiError, BacktestRunRequest, CandlesQuery, HealthStatus};
use ap_backtest::BacktestRequest;
use ap_core::enums::{OperationalMode, Timeframe};
use ap_strategy::StrategyId;
use ap_tui::InProcessClient;
use jiff::Timestamp;

/// `2026-01-01T00:00:00Z`, the workspace's frozen test epoch.
const OPEN_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("valid instant")
}

/// A root that does not exist, so the store reports "no data" without I/O.
fn missing_root(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ap-tui-in-process-{}-{label}", std::process::id()))
}

#[test]
fn health_reports_a_local_paper_endpoint() {
    let client = InProcessClient::new(missing_root("health"));
    let health = client.health().expect("health answers");

    assert_eq!(health.service, "algopal");
    assert_eq!(health.api_version, API_VERSION);
    assert_eq!(health.status, HealthStatus::Ok);
    assert_eq!(health.mode, OperationalMode::Paper);
    assert!(health.capabilities.history);
    assert!(health.capabilities.strategies);
    assert!(health.capabilities.backtests);
    assert!(health.detail.is_none());
}

#[test]
fn strategies_lists_every_built_in_in_reference_order() {
    let client = InProcessClient::new(missing_root("strategies"));
    let strategies = client.strategies().expect("registry answers");

    assert_eq!(strategies.len(), StrategyId::COUNT);
    assert_eq!(strategies[0].id, StrategyId::EmaCrossover);
    assert_eq!(strategies[0].name, "EMA 20/50 Trend Crossover");
    assert_eq!(strategies[0].category, "TREND");
    assert_eq!(strategies[13].id, StrategyId::AiAdaptiveEnsemble);
}

#[test]
fn strategy_returns_rules_assumptions_and_parameters() {
    let client = InProcessClient::new(missing_root("detail"));
    let detail = client
        .strategy(StrategyId::EmaCrossover)
        .expect("definition answers");

    assert_eq!(detail.summary.id, StrategyId::EmaCrossover);
    assert_eq!(detail.entry_rules.len(), 2);
    assert_eq!(detail.exit_rules.len(), 2);
    assert!(!detail.assumptions.is_empty());

    assert_eq!(detail.parameters.len(), 3);
    assert_eq!(detail.parameters[0].name, "fastPeriod");
    assert_eq!(detail.parameters[0].default, 20.0);
    assert_eq!(detail.parameters[0].min, 2.0);
    assert_eq!(detail.parameters[0].max, 400.0);
}

#[test]
fn an_empty_history_store_reports_no_data() {
    let client = InProcessClient::new(missing_root("candles"));
    let query = CandlesQuery::new(
        "BTC/USD",
        Timeframe::H1,
        instant(OPEN_MS),
        instant(OPEN_MS + HOUR_MS),
    );

    let error = client.candles(&query).expect_err("no stored bars");
    assert!(matches!(error, ApiError::NoData { .. }), "{error}");
}

#[test]
fn a_backtest_over_an_empty_store_reports_no_data() {
    let client = InProcessClient::new(missing_root("backtest"));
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
    let run = BacktestRunRequest::new(
        request,
        instant(OPEN_MS),
        instant(OPEN_MS + 86_400_000),
        instant(OPEN_MS + 86_400_000),
    );

    let error = client.run_backtest(&run).expect_err("no stored bars");
    assert!(matches!(error, ApiError::NoData { .. }), "{error}");
}

#[test]
fn a_reversed_candle_range_is_an_invalid_request() {
    let client = InProcessClient::new(missing_root("reversed"));
    let query = CandlesQuery::new(
        "BTC/USD",
        Timeframe::H1,
        instant(OPEN_MS + HOUR_MS),
        instant(OPEN_MS),
    );

    let error = client.candles(&query).expect_err("reversed range");
    assert!(matches!(error, ApiError::InvalidRequest { .. }), "{error}");
}

#[test]
fn an_empty_symbol_is_an_invalid_request() {
    let client = InProcessClient::new(missing_root("symbol"));
    let query = CandlesQuery::new(
        "   ",
        Timeframe::H1,
        instant(OPEN_MS),
        instant(OPEN_MS + HOUR_MS),
    );

    let error = client.candles(&query).expect_err("blank symbol");
    assert!(matches!(error, ApiError::InvalidRequest { .. }), "{error}");
}
