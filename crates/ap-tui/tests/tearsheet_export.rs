//! TUI tearsheet export: one F7 keypress writes the last backtest report as a
//! self-contained HTML file and reports its path and size in a toast.

#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    clippy::too_many_lines
)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use ap_api::{
    ApiClient, ApiError, BacktestRunRequest, CandlesQuery, CandlesResponse, HealthResponse,
    StrategyDetail, StrategySummary,
};
use ap_backtest::{
    BacktestAssumptions, BacktestMetrics, BacktestRequest, BacktestResult, BacktestTrade,
    EquityPoint, ExitReason, TradeSide,
};
use ap_core::enums::{ProviderId, Timeframe};
use ap_strategy::StrategyId;
use ap_tui::keymap::action_for_key;
use ap_tui::widgets::toast::ToastSeverity;
use ap_tui::{
    Action, AppState, Effect, TearsheetJob, execute_effect, reduce, run_tearsheet_export,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jiff::Timestamp;

const OPEN_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("valid instant")
}

fn temp_destination() -> PathBuf {
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "algopal-tui-tearsheet-{}-{id}.html",
        std::process::id()
    ))
}

fn fixture_result() -> BacktestResult {
    let equity = |time: i64, value: f64, drawdown_pct: f64| EquityPoint {
        time: instant(time),
        equity: value,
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
        metrics: BacktestMetrics {
            total_return_pct: 2.5,
            net_pnl: 2_500.0,
            cagr_pct: 12.0,
            benchmark_buy_hold_pct: 1.0,
            excess_return_pct: 1.5,
            sharpe_ratio: 1.42,
            sortino_ratio: 2.1,
            calmar_ratio: 0.88,
            // The deepest and the average loss of the curve below.
            max_drawdown_pct: 1.49,
            avg_drawdown_pct: 0.396,
            profit_factor: 1.85,
            win_rate_pct: 60.0,
            total_trades: 5,
            avg_win: 900.0,
            avg_loss: -350.0,
            expectancy: 500.0,
            exposure_pct: 42.0,
            var95_pct: 1.2,
            expected_shortfall95_pct: 1.8,
        },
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

#[test]
fn f7_maps_to_export_tearsheet_in_one_keypress() {
    let key = KeyEvent::new(KeyCode::F(7), KeyModifiers::NONE);
    assert_eq!(action_for_key(key), Some(Action::ExportTearsheet));
    assert_eq!(
        Action::from_name("export_tearsheet"),
        Some(Action::ExportTearsheet)
    );
}

#[test]
fn export_without_a_backtest_warns_and_does_nothing() {
    let mut state = AppState::new();
    let effects = reduce(&mut state, Action::ExportTearsheet);
    assert!(effects.is_empty(), "no backtest must not write a file");
    let toast = state.toasts().visible().last().expect("warning toast");
    assert_eq!(toast.severity(), ToastSeverity::Warning);
    assert!(toast.message().contains("run :backtest first"));
}

#[test]
fn export_with_a_backtest_targets_config_tearsheets_with_a_safe_name() {
    let mut state = AppState::new();
    let _ = reduce(
        &mut state,
        Action::BacktestFinished {
            result: Box::new(fixture_result()),
            candles: [].into(),
        },
    );
    let effects = reduce(&mut state, Action::ExportTearsheet);
    assert_eq!(effects.len(), 1, "one export effect");
    let Effect::ExportTearsheet(job) = &effects[0] else {
        panic!("expected Effect::ExportTearsheet, got {:?}", effects[0]);
    };
    assert_eq!(
        job.destination.file_name().and_then(|name| name.to_str()),
        Some("tearsheet-btc-usd-1h-ema-crossover-bt-test.html")
    );
    assert!(
        job.destination
            .parent()
            .and_then(|parent| parent.file_name())
            .and_then(|name| name.to_str())
            == Some("tearsheets"),
        "destination {} must sit under tearsheets/",
        job.destination.display()
    );
    assert_eq!(job.result.id, "BT-TEST");
}

#[test]
fn exporting_writes_a_self_contained_escaped_tearsheet_and_reports_path_and_size() {
    let mut state = AppState::new();
    let mut result = fixture_result();
    result.symbol = "../../<script>alert('x')</script>".to_owned();
    let destination = temp_destination();
    let job = TearsheetJob {
        result,
        candles: [].into(),
        coverage: None,
        destination: destination.clone(),
    };

    let action = run_tearsheet_export(&job);
    let Action::TearsheetExported { path, size_bytes } = action else {
        panic!("expected TEARSHEET_EXPORTED, got {action:?}");
    };
    assert_eq!(PathBuf::from(&path), destination);
    let html = std::fs::read_to_string(&destination).expect("tearsheet file written");
    assert_eq!(size_bytes, html.len() as u64);
    assert!(size_bytes < 500 * 1024, "tearsheet must stay under 500 KB");
    assert!(html.contains("id=\"reality-check\""));
    assert!(html.contains("NOT RUN"), "Reality Check must say NOT RUN");
    assert!(
        html.contains("Max drawdown 1.49%") && html.contains("worst point 2026-01-01 02:00 UTC"),
        "the drawdown caption must name the third bar, where the fixture loses most"
    );
    assert!(!html.contains("<script>alert"), "symbol markup escaped");
    assert!(html.contains("&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;"));
    assert!(!html.contains("http://") && !html.contains("https://"));
    assert!(!html.contains("<script"));
    let _ = std::fs::remove_file(&destination);

    let effects = reduce(
        &mut state,
        Action::TearsheetExported {
            path: path.clone(),
            size_bytes,
        },
    );
    assert!(effects.is_empty());
    let toast = state.toasts().visible().last().expect("success toast");
    assert_eq!(toast.severity(), ToastSeverity::Success);
    assert!(
        toast.message().contains(&path),
        "toast must show path: {}",
        toast.message()
    );
    assert!(
        toast.message().contains(&format!("{size_bytes} bytes")),
        "toast must show size: {}",
        toast.message()
    );
}

/// An endpoint that answers a backtest with the report alone.
struct ReportOnly;

impl ApiClient for ReportOnly {
    fn health(&self) -> Result<HealthResponse, ApiError> {
        unreachable!("only the backtest is asked for")
    }

    fn candles(&self, _query: &CandlesQuery) -> Result<CandlesResponse, ApiError> {
        unreachable!("only the backtest is asked for")
    }

    fn strategies(&self) -> Result<Vec<StrategySummary>, ApiError> {
        unreachable!("only the backtest is asked for")
    }

    fn strategy(&self, _id: StrategyId) -> Result<StrategyDetail, ApiError> {
        unreachable!("only the backtest is asked for")
    }

    fn run_backtest(&self, _request: &BacktestRunRequest) -> Result<BacktestResult, ApiError> {
        let mut result = fixture_result();
        result.trades.push(BacktestTrade {
            id: "BT-1".to_owned(),
            entry_time: instant(OPEN_MS + HOUR_MS),
            exit_time: instant(OPEN_MS + 3 * HOUR_MS),
            side: TradeSide::Long,
            entry_price: 100.0,
            exit_price: 110.0,
            qty: 1.0,
            gross_pnl: 10.0,
            fees: 0.0,
            slippage_cost: 0.0,
            net_pnl: 10.0,
            return_pct: 10.0,
            exit_reason: ExitReason::Signal,
        });
        Ok(result)
    }
}

#[test]
fn a_report_without_its_bars_exports_excursions_as_unavailable() {
    let request = BacktestRunRequest::new(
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
        instant(OPEN_MS + 5 * HOUR_MS),
        instant(OPEN_MS + 5 * HOUR_MS),
    );
    let answer = execute_effect(&ReportOnly, &Effect::Backtest(Box::new(request)))
        .expect("a backtest answers");
    let mut state = AppState::new();
    let _ = reduce(&mut state, answer);
    let effects = reduce(&mut state, Action::ExportTearsheet);
    let [Effect::ExportTearsheet(job)] = effects.as_slice() else {
        panic!("expected one export, got {effects:?}");
    };
    let mut job = job.clone();
    job.destination = temp_destination();
    let action = run_tearsheet_export(&job);
    assert!(
        matches!(action, Action::TearsheetExported { .. }),
        "{action:?}"
    );

    let html = std::fs::read_to_string(&job.destination).expect("tearsheet file written");
    let _ = std::fs::remove_file(&job.destination);
    let section = html
        .split("<section id=\"mae-mfe\"")
        .nth(1)
        .and_then(|rest| rest.split("</section>").next())
        .expect("the MAE/MFE section");
    assert!(
        section.contains("UNAVAILABLE") && !section.contains("<circle"),
        "a 10% gain says nothing about the losses before it: {section}"
    );
}

#[test]
fn unwritable_destination_reports_a_failure_toast() {
    let mut state = AppState::new();
    let destination = std::env::temp_dir();
    let job = TearsheetJob {
        result: fixture_result(),
        candles: [].into(),
        coverage: None,
        destination,
    };
    let action = run_tearsheet_export(&job);
    let Action::TearsheetExportFailed(reason) = action else {
        panic!("expected TEARSHEET_EXPORT_FAILED, got {action:?}");
    };
    assert!(!reason.is_empty());
    let _ = reduce(&mut state, Action::TearsheetExportFailed(reason));
    let toast = state.toasts().visible().last().expect("error toast");
    assert_eq!(toast.severity(), ToastSeverity::Error);
    assert!(toast.message().contains("Could not export tearsheet"));
}
