//! `research.*`: bounded in-memory historical simulation and validation studies over
//! stored closed bars (`research.backtest`, `research.walk_forward`, `research.cpcv`,
//! `research.reality_check`).
//!
//! Every method runs inside the daemon on a blocking worker thread, completely outside
//! the trading loop (`OmsService` and `Engine` locks are never acquired), with zero
//! writes to the ledger or disk. Admission is bounded by [`ResearchLimiter`] (at most 2
//! concurrent runs and 10 runs per rolling 60-second window across all four methods) and
//! every stage honours cooperative cancellation when a caller disconnects or the 4 s
//! wall-clock budget expires (`D-203`, `D-204`).

use std::collections::VecDeque;
use std::fmt::Display;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ap_api::ipc::{BUSY, RpcError};
use ap_api::{
    ResearchBacktestAssumptions, ResearchBacktestParams, ResearchBacktestResponse,
    ResearchCpcvParams, ResearchCpcvResponse, ResearchRealityCheckParams,
    ResearchRealityCheckResponse, ResearchStudyAssumptions, ResearchWalkForwardParams,
    ResearchWalkForwardResponse,
};
use ap_backtest::{
    AnalysisError, BacktestError, BacktestRequest, CpcvConfig, CpcvError, EquityPoint,
    MINIMUM_CANDLES, RealityCheckError, StudyRequest, WalkForwardConfig,
    run_cpcv_validation_cancellable, run_historical_backtest_cancellable,
    run_reality_check_cancellable, run_walk_forward_validation_cancellable,
};
use ap_core::types::Candle;
use ap_data::{HistoryError, HistoryQuery, HistoryStore, PageEnd, SqlLimits};
use ap_strategy::{StrategyId, StrategyRegistry};
use ap_tui::client::annualization_of;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::backtest::candle_from_bar;
use super::ledger::now_ms;
use super::{canonical_symbol, timeframe_name};

/// Maximum closed bars allowed in one `research.backtest` window (D-203).
pub(super) const MAX_BARS: usize = 20_000;
/// Maximum closed bars allowed in one multi-fold research study (`walk_forward`, `cpcv`,
/// `reality_check`) so every study finishes well within [`WALL_BUDGET`] (D-204).
pub(super) const MAX_STUDY_BARS: usize = 5_000;
/// Maximum CPCV combinations `C(groups, testGroups)` admitted by bounded daemon studies.
pub(super) const MAX_STUDY_CPCV_FOLDS: usize = 30;
/// Maximum session-wide trial count admitted by `research.cpcv` and `research.reality_check`.
const MAX_TRIALS: usize = 10_000;
/// Maximum purge or embargo bars admitted by `research.cpcv` and `research.reality_check`.
const MAX_PURGE_OR_EMBARGO: usize = 500;
/// Default CPCV purge/embargo bars for `research.cpcv` (matches `ap-backtest` defaults).
const DEFAULT_CPCV_PURGE: usize = 1;
const DEFAULT_CPCV_EMBARGO: usize = 1;
/// Default CPCV purge/embargo bars for `research.reality_check` (Plan §9.2).
const DEFAULT_REALITY_CHECK_PURGE: usize = 5;
const DEFAULT_REALITY_CHECK_EMBARGO: usize = 5;
/// Standing honesty disclaimer included in every study response.
const STUDY_DISCLAIMER: &str = "Historical simulation is not indicative of future performance. In-memory study only; no ledger or disk write.";
/// Maximum wall-clock budget for one research run, below `ap_api::monitor::READ_LIMIT` (5 s).
const WALL_BUDGET: Duration = Duration::from_millis(4_000);
/// Maximum `DuckDB` read budget inside [`WALL_BUDGET`], leaving time for simulation.
const DUCKDB_BUDGET_MS: u64 = 2_000;
/// Upper bound on `DuckDB` working memory for one research read, in MiB.
const DUCKDB_MEMORY_MB: u32 = 128;
/// Maximum concurrent heavy T0 research runs across the daemon (Plan §9.4, D-203).
pub(super) const MAX_CONCURRENT_RUNS: usize = 2;
/// Maximum heavy T0 research runs admitted in a rolling 60-second window (Plan §9.4, D-203).
pub(super) const MAX_RUNS_PER_MINUTE: usize = 10;
/// Rolling window for [`MAX_RUNS_PER_MINUTE`].
const RATE_WINDOW: Duration = Duration::from_secs(60);
/// Maximum equity-curve points serialized in one response (keeps wire payload well under 1 MiB).
const MAX_EQUITY_POINTS: usize = 500;
/// Maximum round-trip trades serialized in one response.
const MAX_TRADES: usize = 200;

/// Spot reference sizing risk per trade (matches `ap-cli backtest` defaults).
const REFERENCE_RISK_PER_TRADE_PCT: f64 = 1.0;
/// Spot reference stop-loss ATR multiple (matches `ap-cli backtest` defaults).
const REFERENCE_STOP_LOSS_ATR_MULT: f64 = 2.0;

/// Default initial capital: `100000.00` quote units.
fn default_initial_cash() -> Decimal {
    Decimal::new(10_000_000, 2)
}

/// Default taker fee: `4.0` bps.
fn default_fee_bps() -> Decimal {
    Decimal::new(40, 1)
}

/// Default adverse slippage: `3.0` bps.
fn default_slippage_bps() -> Decimal {
    Decimal::new(30, 1)
}

/// Maximum initial capital admitted (`1e12` quote units).
fn max_initial_cash() -> Decimal {
    Decimal::from(1_000_000_000_000_i64)
}

/// Maximum fee or slippage rate admitted (`10_000` bps = 100%).
fn max_bps() -> Decimal {
    Decimal::from(10_000_i64)
}

#[derive(Debug, Default)]
struct LimiterState {
    active: usize,
    recent: VecDeque<Instant>,
}

/// Bounded concurrency and rolling-minute rate limiter for heavy T0 research calls.
///
/// Uses its own tiny mutex so trading (`OmsService`, `Engine`) never contends with
/// research admission.
#[derive(Debug)]
pub(super) struct ResearchLimiter {
    max_concurrent: usize,
    max_per_minute: usize,
    state: Mutex<LimiterState>,
}

impl Default for ResearchLimiter {
    fn default() -> Self {
        Self::new(MAX_CONCURRENT_RUNS, MAX_RUNS_PER_MINUTE)
    }
}

impl ResearchLimiter {
    fn new(max_concurrent: usize, max_per_minute: usize) -> Self {
        Self {
            max_concurrent,
            max_per_minute,
            state: Mutex::new(LimiterState::default()),
        }
    }

    fn try_acquire(&self) -> Result<ResearchPermit<'_>, RpcError> {
        let now = Instant::now();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while guard
            .recent
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= RATE_WINDOW)
        {
            guard.recent.pop_front();
        }
        if guard.active >= self.max_concurrent {
            return Err(RpcError::new(
                BUSY,
                format!(
                    "at most {} research runs may execute at once; retry shortly",
                    self.max_concurrent
                ),
            ));
        }
        if guard.recent.len() >= self.max_per_minute {
            return Err(RpcError::new(
                BUSY,
                format!(
                    "research compute rate limit reached ({} runs per minute); retry shortly",
                    self.max_per_minute
                ),
            ));
        }
        guard.active += 1;
        guard.recent.push_back(now);
        drop(guard);
        Ok(ResearchPermit { limiter: self })
    }

    fn release(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.active = guard.active.saturating_sub(1);
    }
}

struct ResearchPermit<'a> {
    limiter: &'a ResearchLimiter,
}

impl Drop for ResearchPermit<'_> {
    fn drop(&mut self) {
        self.limiter.release();
    }
}

/// Runs one bounded in-memory backtest over stored closed bars in `history`.
pub(super) fn backtest(
    history: Option<&Path>,
    limits: SqlLimits,
    limiter: &ResearchLimiter,
    params: &Value,
    cancel: &Arc<AtomicBool>,
) -> Result<Value, RpcError> {
    let request: ResearchBacktestParams = parsed(params)?;
    let validated = ValidatedRequest::parse(&request)?;
    if cancel.load(Ordering::Acquire) {
        return Err(RpcError::new(BUSY, "backtest cancelled by caller"));
    }

    let Some(history) = history else {
        return Err(RpcError::domain(
            "no local candle history is configured on this daemon; run `algopal data backfill` first",
        ));
    };

    // Acquire a compute slot only after cheap parameter validation succeeds.
    let _permit = limiter.try_acquire()?;
    let deadline = Instant::now() + WALL_BUDGET;
    let series = load_closed_bars(history, limits, &validated, MAX_BARS, cancel)?;
    let venue = series.venue;
    let candles: Vec<Candle> = series.bars.iter().map(candle_from_bar).collect();
    let bt_request = BacktestRequest {
        symbol: validated.symbol.clone(),
        timeframe: validated.timeframe,
        strategy_id: validated.strategy_id,
        initial_capital: validated.initial_cash_f64,
        fee_bps: validated.fee_bps_f64,
        slippage_bps: validated.slippage_bps_f64,
        risk_per_trade_pct: REFERENCE_RISK_PER_TRADE_PCT,
        stop_loss_atr_mult: REFERENCE_STOP_LOSS_ATR_MULT,
    };
    let annualization = annualization_of(&validated.symbol, validated.timeframe, venue);
    let result = run_historical_backtest_cancellable(
        &bt_request,
        &candles,
        venue,
        now_ms(),
        &annualization,
        cancel,
        Some(deadline),
    )
    .map_err(|error| map_backtest_error("backtest", error))?;

    document(&build_response(result, &bt_request, &validated))
}

/// Runs one bounded in-memory walk-forward validation study over stored closed bars.
pub(super) fn walk_forward(
    history: Option<&Path>,
    limits: SqlLimits,
    limiter: &ResearchLimiter,
    params: &Value,
    cancel: &Arc<AtomicBool>,
) -> Result<Value, RpcError> {
    let request: ResearchWalkForwardParams = parsed(params)?;
    let validated = ValidatedRequest::parse_fields(
        &request.strategy_ref,
        &request.symbol,
        request.timeframe,
        request.start,
        request.end,
        request.initial_cash,
        request.fee_bps,
        request.slippage_bps,
    )?;
    let wf_config = parse_walk_forward_config(request.folds, request.train_ratio)?;
    if cancel.load(Ordering::Acquire) {
        return Err(RpcError::new(
            BUSY,
            "walk-forward study cancelled by caller",
        ));
    }

    let Some(history) = history else {
        return Err(RpcError::domain(
            "no local candle history is configured on this daemon; run `algopal data backfill` first",
        ));
    };

    let _permit = limiter.try_acquire()?;
    let deadline = Instant::now() + WALL_BUDGET;
    let series = load_closed_bars(history, limits, &validated, MAX_STUDY_BARS, cancel)?;
    let venue = series.venue;
    let candles: Vec<Candle> = series.bars.iter().map(candle_from_bar).collect();
    let start_time = candles[0].time;
    let end_time = candles[candles.len() - 1].time;
    let study_request = validated.study_request();
    let annualization = annualization_of(&validated.symbol, validated.timeframe, venue);

    let result = run_walk_forward_validation_cancellable(
        &study_request,
        &candles,
        venue,
        now_ms(),
        &annualization,
        wf_config,
        cancel,
        Some(deadline),
    )
    .map_err(|error| match error {
        AnalysisError::Backtest(inner) => map_backtest_error("walk-forward study", inner),
        AnalysisError::InvalidWalkForwardConfig { .. } => invalid(error),
        other => RpcError::domain(other.to_string()),
    })?;

    let definition = StrategyRegistry::definition(validated.strategy_id);
    let profitable_windows = result
        .windows
        .iter()
        .filter(|window| window.out_of_sample_return_pct > 0.0)
        .count();
    let response = ResearchWalkForwardResponse {
        strategy_id: result.strategy_id,
        strategy_name: definition.name.to_owned(),
        symbol: result.symbol,
        timeframe: result.timeframe,
        venue,
        candle_count: candles.len(),
        start_time,
        end_time,
        initial_capital: validated.initial_cash,
        folds: result.windows.len(),
        train_ratio: wf_config.map(|cfg| cfg.train_ratio),
        assumptions: study_assumptions(&validated, &annualization),
        verdict: result.verdict,
        avg_in_sample_sharpe: result.avg_in_sample_sharpe,
        avg_out_of_sample_sharpe: result.avg_out_of_sample_sharpe,
        combined_oos_return_pct: result.combined_oos_return_pct,
        degradation_ratio: result.oos_efficiency_ratio,
        profitable_windows,
        windows: result.windows,
        objective_note: ap_backtest::OBJECTIVE_NOTE.to_owned(),
        generated_at: result.generated_at,
    };
    document(&response)
}

/// Runs one bounded in-memory combinatorial purged cross-validation study over stored closed bars.
pub(super) fn cpcv(
    history: Option<&Path>,
    limits: SqlLimits,
    limiter: &ResearchLimiter,
    params: &Value,
    cancel: &Arc<AtomicBool>,
) -> Result<Value, RpcError> {
    let request: ResearchCpcvParams = parsed(params)?;
    let validated = ValidatedRequest::parse_fields(
        &request.strategy_ref,
        &request.symbol,
        request.timeframe,
        request.start,
        request.end,
        request.initial_cash,
        request.fee_bps,
        request.slippage_bps,
    )?;
    let config = parse_cpcv_config(
        request.groups,
        request.test_groups,
        request.purge_bars,
        request.embargo_bars,
        DEFAULT_CPCV_PURGE,
        DEFAULT_CPCV_EMBARGO,
    )?;
    if let Some(n_trials) = request.n_trials {
        validate_n_trials(n_trials)?;
    }
    if cancel.load(Ordering::Acquire) {
        return Err(RpcError::new(BUSY, "CPCV study cancelled by caller"));
    }

    let Some(history) = history else {
        return Err(RpcError::domain(
            "no local candle history is configured on this daemon; run `algopal data backfill` first",
        ));
    };

    let _permit = limiter.try_acquire()?;
    let deadline = Instant::now() + WALL_BUDGET;
    let series = load_closed_bars(history, limits, &validated, MAX_STUDY_BARS, cancel)?;
    let venue = series.venue;
    let candles: Vec<Candle> = series.bars.iter().map(candle_from_bar).collect();
    let start_time = candles[0].time;
    let end_time = candles[candles.len() - 1].time;
    let study_request = validated.study_request();
    let annualization = annualization_of(&validated.symbol, validated.timeframe, venue);

    let result = run_cpcv_validation_cancellable(
        &study_request,
        &candles,
        venue,
        now_ms(),
        &config,
        &annualization,
        request.n_trials,
        cancel,
        Some(deadline),
    )
    .map_err(|error| map_cpcv_error("CPCV study", error))?;

    let definition = StrategyRegistry::definition(validated.strategy_id);
    let folds_total = result.folds.len();
    let profitable_folds = result
        .folds
        .iter()
        .filter(|fold| fold.out_of_sample_return_pct > 0.0)
        .count();
    let response = ResearchCpcvResponse {
        strategy_id: result.strategy_id,
        strategy_name: definition.name.to_owned(),
        symbol: result.symbol,
        timeframe: result.timeframe,
        venue,
        candle_count: candles.len(),
        start_time,
        end_time,
        initial_capital: validated.initial_cash,
        assumptions: study_assumptions(&validated, &annualization),
        config: result.config,
        trial_count: result.trial_count,
        grid_trial_count: 9,
        pbo: result.pbo,
        psr: result.psr,
        dsr: result.dsr,
        expected_max_sharpe: result.expected_max_sharpe,
        min_track_record_length: result.min_track_record_length,
        avg_in_sample_sharpe: result.avg_in_sample_sharpe,
        avg_out_of_sample_sharpe: result.avg_out_of_sample_sharpe,
        combined_oos_return_pct: result.combined_oos_return_pct,
        profitable_folds,
        folds_total,
        folds: result.folds,
        generated_at: result.generated_at,
    };
    document(&response)
}

/// Runs one bounded in-memory eight-check reality check (CPCV + PBO + DSR + cost stress)
/// over stored closed bars.
pub(super) fn reality_check(
    history: Option<&Path>,
    limits: SqlLimits,
    limiter: &ResearchLimiter,
    params: &Value,
    cancel: &Arc<AtomicBool>,
) -> Result<Value, RpcError> {
    let request: ResearchRealityCheckParams = parsed(params)?;
    let validated = ValidatedRequest::parse_fields(
        &request.strategy_ref,
        &request.symbol,
        request.timeframe,
        request.start,
        request.end,
        request.initial_cash,
        request.fee_bps,
        request.slippage_bps,
    )?;
    validate_n_trials(request.n_trials)?;
    let config = parse_cpcv_config(
        request.cpcv_groups,
        request.cpcv_test_groups,
        request.purge_bars,
        request.embargo_bars,
        DEFAULT_REALITY_CHECK_PURGE,
        DEFAULT_REALITY_CHECK_EMBARGO,
    )?;
    let cost_multipliers = parse_cost_multipliers(request.cost_multipliers.as_deref())?;
    if cancel.load(Ordering::Acquire) {
        return Err(RpcError::new(BUSY, "reality check cancelled by caller"));
    }

    let Some(history) = history else {
        return Err(RpcError::domain(
            "no local candle history is configured on this daemon; run `algopal data backfill` first",
        ));
    };

    let _permit = limiter.try_acquire()?;
    let deadline = Instant::now() + WALL_BUDGET;
    let series = load_closed_bars(history, limits, &validated, MAX_STUDY_BARS, cancel)?;
    let venue = series.venue;
    let candles: Vec<Candle> = series.bars.iter().map(candle_from_bar).collect();
    let start_time = candles[0].time;
    let end_time = candles[candles.len() - 1].time;
    let study_request = validated.study_request();
    let annualization = annualization_of(&validated.symbol, validated.timeframe, venue);

    let run = run_reality_check_cancellable(
        &study_request,
        &candles,
        venue,
        now_ms(),
        &config,
        &annualization,
        request.n_trials,
        &cost_multipliers,
        cancel,
        Some(deadline),
    )
    .map_err(|error| match error {
        RealityCheckError::InvalidInput { .. } => invalid(error),
        RealityCheckError::Cpcv(inner) => map_cpcv_error("reality check", inner),
        other => RpcError::domain(other.to_string()),
    })?;

    let definition = StrategyRegistry::definition(validated.strategy_id);
    let report = run.report;
    let summary = reality_check_summary(&report);
    let response = ResearchRealityCheckResponse {
        strategy_id: report.strategy_id,
        strategy_name: definition.name.to_owned(),
        symbol: report.symbol,
        timeframe: report.timeframe,
        venue,
        candle_count: candles.len(),
        start_time,
        end_time,
        initial_capital: validated.initial_cash,
        assumptions: study_assumptions(&validated, &annualization),
        verdict: report.verdict,
        next_action: report.suggested_action,
        summary,
        reported_trials: request.n_trials,
        effective_trial_count: report.assumptions.trial_count,
        grid_trial_count: run.grid_trial_count,
        cpcv_config: report.assumptions.cpcv,
        cpcv_folds: run.cpcv_folds,
        pbo: report.pbo,
        psr: report.psr,
        dsr: report.dsr,
        expected_max_sharpe: run.expected_max_sharpe,
        min_track_record_length: report.min_track_record_length,
        avg_in_sample_sharpe: report.avg_in_sample_sharpe,
        avg_out_of_sample_sharpe: report.avg_out_of_sample_sharpe,
        combined_oos_return_pct: report.combined_oos_return_pct,
        oos_observations: report.oos_observations,
        checks: report.checks,
        cost_stress: run.requested_cost_stress,
        canonical_cost_stress: report.cost_stress,
        canonical_multipliers_added: run.canonical_multipliers_added,
        generated_at: report.generated_at,
    };
    document(&response)
}

fn reality_check_summary(report: &ap_backtest::RealityCheckReport) -> String {
    let count = |status| {
        report
            .checks
            .iter()
            .filter(|check| check.status == status)
            .count()
    };
    let passed = count(ap_backtest::RealityCheckCheckStatus::Pass);
    let warned = count(ap_backtest::RealityCheckCheckStatus::Warn);
    let failed = count(ap_backtest::RealityCheckCheckStatus::Fail);
    format!(
        "{passed}/{} checks passed, {warned} warned, {failed} failed (PBO {:.4}, DSR {:.4}).",
        report.checks.len(),
        report.pbo,
        report.dsr
    )
}

fn map_backtest_error(label: &str, error: BacktestError) -> RpcError {
    match error {
        BacktestError::Cancelled => RpcError::new(BUSY, format!("{label} cancelled by caller")),
        BacktestError::TimedOut => RpcError::new(
            BUSY,
            format!(
                "{label} exceeded the {} ms time budget; narrow `start`/`end`",
                WALL_BUDGET.as_millis()
            ),
        ),
        other => RpcError::domain(other.to_string()),
    }
}

fn map_cpcv_error(label: &str, error: CpcvError) -> RpcError {
    match error {
        CpcvError::Backtest(inner) => map_backtest_error(label, inner),
        CpcvError::InvalidConfig { .. } => invalid(error),
        other => RpcError::domain(other.to_string()),
    }
}

fn study_assumptions(
    validated: &ValidatedRequest,
    annualization: &ap_backtest::Annualization,
) -> ResearchStudyAssumptions {
    ResearchStudyAssumptions {
        bars: "closed_only".to_owned(),
        fill_timing: "next_bar_open".to_owned(),
        fee_bps: validated.fee_bps,
        slippage_bps: validated.slippage_bps,
        annualization_basis: annualization.basis().to_owned(),
        disclaimer: STUDY_DISCLAIMER.to_owned(),
        in_memory_only: true,
    }
}

fn load_closed_bars(
    history: &Path,
    limits: SqlLimits,
    validated: &ValidatedRequest,
    max_bars: usize,
    cancel: &Arc<AtomicBool>,
) -> Result<ap_data::HistorySeries, RpcError> {
    // Closed bars only: clamp `end` at `now` so an unclosed forming bar is never read.
    let end = validated.end.min(now_ms());
    if end <= validated.start {
        return Err(RpcError::domain(
            "requested window contains no closed bars yet (start is at or after current time)",
        ));
    }

    let query = HistoryQuery::new(&validated.symbol, validated.timeframe, validated.start, end)
        // Read one bar past max_bars so we refuse over-wide windows instead of silently truncating.
        .with_limit(max_bars + 1);
    let read_limits = SqlLimits {
        timeout_ms: limits.timeout_ms.min(DUCKDB_BUDGET_MS),
        max_memory_mb: limits.max_memory_mb.min(DUCKDB_MEMORY_MB),
        ..limits
    };
    let store = HistoryStore::new(history).with_sql_limits(read_limits);
    let series = store
        .page_cancellable(&query, PageEnd::Oldest, cancel)
        .map_err(|error| match error {
            HistoryError::InvalidQuery { .. } => invalid(error),
            HistoryError::Cancelled => RpcError::new(BUSY, "research study cancelled by caller"),
            HistoryError::SqlTimeout { timeout_ms } => RpcError::new(
                BUSY,
                format!("history read exceeded the {timeout_ms} ms budget; narrow `start`/`end`"),
            ),
            other => RpcError::domain(other.to_string()),
        })?;

    let Some(series) = series else {
        return Err(RpcError::domain(format!(
            "no stored closed bars for {} ({}) in that window; run `algopal data backfill` first",
            validated.symbol,
            timeframe_name(validated.timeframe)
        )));
    };
    if series.bars.len() > max_bars {
        return Err(invalid(format!(
            "window contains more than {max_bars} bars; narrow `start`/`end` or use a coarser `timeframe`"
        )));
    }
    if series.bars.len() < MINIMUM_CANDLES {
        return Err(RpcError::domain(format!(
            "found {} stored closed bars for {} ({}) in that window; at least {} bars are required",
            series.bars.len(),
            validated.symbol,
            timeframe_name(validated.timeframe),
            MINIMUM_CANDLES
        )));
    }
    Ok(series)
}

fn build_response(
    result: ap_backtest::BacktestResult,
    bt_request: &BacktestRequest,
    validated: &ValidatedRequest,
) -> ResearchBacktestResponse {
    let equity_points_total = result.equity_curve.len();
    let (equity_curve, equity_curve_downsampled) =
        downsample_equity_curve(&result.equity_curve, MAX_EQUITY_POINTS);
    let trades_total = result.trades.len();
    let trades_truncated = trades_total > MAX_TRADES;
    let trades = result.trades.into_iter().take(MAX_TRADES).collect();

    ResearchBacktestResponse {
        id: result.id,
        strategy_id: result.strategy_id,
        strategy_name: result.strategy_name,
        symbol: result.symbol,
        timeframe: result.timeframe,
        venue: result.provider,
        candle_count: result.candle_count,
        start_time: result.start_time,
        end_time: result.end_time,
        initial_capital: validated.initial_cash,
        final_equity: result.final_equity,
        assumptions: ResearchBacktestAssumptions {
            bars: "closed_only".to_owned(),
            fill_timing: "next_bar_open".to_owned(),
            fee_bps: validated.fee_bps,
            slippage_bps: validated.slippage_bps,
            risk_per_trade_pct: bt_request.risk_per_trade_pct,
            stop_loss_atr_mult: bt_request.stop_loss_atr_mult,
            execution_model: result.assumptions.execution_model,
            annualization_basis: result.assumptions.annualization_basis,
            disclaimer: result.assumptions.disclaimer,
            in_memory_only: true,
        },
        metrics: result.metrics,
        equity_curve,
        equity_points_total,
        equity_curve_downsampled,
        trades,
        trades_total,
        trades_truncated,
        generated_at: result.generated_at,
    }
}

struct ValidatedRequest {
    strategy_id: StrategyId,
    symbol: String,
    timeframe: ap_core::enums::Timeframe,
    start: jiff::Timestamp,
    end: jiff::Timestamp,
    initial_cash: Decimal,
    initial_cash_f64: f64,
    fee_bps: Decimal,
    fee_bps_f64: f64,
    slippage_bps: Decimal,
    slippage_bps_f64: f64,
}

impl ValidatedRequest {
    fn parse(request: &ResearchBacktestParams) -> Result<Self, RpcError> {
        Self::parse_fields(
            &request.strategy_ref,
            &request.symbol,
            request.timeframe,
            request.start,
            request.end,
            request.initial_cash,
            request.fee_bps,
            request.slippage_bps,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_fields(
        strategy_ref: &str,
        symbol: &str,
        timeframe: ap_core::enums::Timeframe,
        start: jiff::Timestamp,
        end: jiff::Timestamp,
        initial_cash: Option<Decimal>,
        fee_bps: Option<Decimal>,
        slippage_bps: Option<Decimal>,
    ) -> Result<Self, RpcError> {
        let strategy_ref = strategy_ref.trim();
        if strategy_ref.is_empty() {
            return Err(invalid("`strategyRef` must not be empty"));
        }
        if strategy_ref.starts_with("draft:") {
            return Err(invalid(
                "draft strategies (`draft:<name>`) require M-03 strategy drafts, which are not enabled yet; pass a built-in strategy id such as `ema_crossover`",
            ));
        }
        let strategy_id = strategy_ref.parse::<StrategyId>().map_err(|_| {
            let known: Vec<&str> = StrategyId::ALL
                .into_iter()
                .map(StrategyId::as_str)
                .collect();
            invalid(format!(
                "unknown `strategyRef` `{strategy_ref}`; known built-in ids: {}",
                known.join(", ")
            ))
        })?;
        let trimmed_symbol = symbol.trim();
        if trimmed_symbol.is_empty() {
            return Err(invalid("`symbol` must not be empty"));
        }
        let symbol = canonical_symbol(trimmed_symbol);
        if end <= start {
            return Err(invalid("`end` has to be after `start`"));
        }

        let initial_cash = initial_cash.unwrap_or_else(default_initial_cash);
        if initial_cash <= Decimal::ZERO || initial_cash > max_initial_cash() {
            return Err(invalid(
                "`initialCash` must be greater than 0 and at most 1000000000000",
            ));
        }
        let fee_bps = fee_bps.unwrap_or_else(default_fee_bps);
        if fee_bps < Decimal::ZERO || fee_bps > max_bps() {
            return Err(invalid("`feeBps` must be between 0 and 10000"));
        }
        let slippage_bps = slippage_bps.unwrap_or_else(default_slippage_bps);
        if slippage_bps < Decimal::ZERO || slippage_bps > max_bps() {
            return Err(invalid("`slippageBps` must be between 0 and 10000"));
        }

        let initial_cash_f64 = finite_f64(initial_cash, "`initialCash`")?;
        let fee_bps_f64 = finite_f64(fee_bps, "`feeBps`")?;
        let slippage_bps_f64 = finite_f64(slippage_bps, "`slippageBps`")?;

        Ok(Self {
            strategy_id,
            symbol,
            timeframe,
            start,
            end,
            initial_cash,
            initial_cash_f64,
            fee_bps,
            fee_bps_f64,
            slippage_bps,
            slippage_bps_f64,
        })
    }

    fn study_request(&self) -> StudyRequest {
        StudyRequest {
            symbol: self.symbol.clone(),
            timeframe: self.timeframe,
            strategy_id: self.strategy_id,
            initial_capital: self.initial_cash_f64,
            fee_bps: self.fee_bps_f64,
            slippage_bps: self.slippage_bps_f64,
        }
    }
}

fn parse_walk_forward_config(
    folds: Option<usize>,
    train_ratio: Option<f64>,
) -> Result<Option<WalkForwardConfig>, RpcError> {
    if folds.is_none() && train_ratio.is_none() {
        return Ok(None);
    }
    let folds = folds.unwrap_or(3);
    let train_ratio = train_ratio.unwrap_or(0.7);
    if !(2..=12).contains(&folds) {
        return Err(invalid("`folds` must be between 2 and 12"));
    }
    if !train_ratio.is_finite() || !(0.5..=0.85).contains(&train_ratio) {
        return Err(invalid(
            "`trainRatio` must be finite and between 0.5 and 0.85",
        ));
    }
    Ok(Some(WalkForwardConfig { folds, train_ratio }))
}

fn parse_cpcv_config(
    groups: Option<usize>,
    test_groups: Option<usize>,
    purge_bars: Option<usize>,
    embargo_bars: Option<usize>,
    default_purge: usize,
    default_embargo: usize,
) -> Result<CpcvConfig, RpcError> {
    let groups = groups.unwrap_or(6);
    let test_groups = test_groups.unwrap_or(2);
    let purge_bars = purge_bars.unwrap_or(default_purge);
    let embargo_bars = embargo_bars.unwrap_or(default_embargo);
    if !(4..=12).contains(&groups) {
        return Err(invalid("`groups` must be between 4 and 12"));
    }
    if !(1..=4).contains(&test_groups) || test_groups >= groups {
        return Err(invalid(
            "`testGroups` must be between 1 and 4 and strictly less than `groups`",
        ));
    }
    if purge_bars > MAX_PURGE_OR_EMBARGO {
        return Err(invalid(format!(
            "`purgeBars` must be between 0 and {MAX_PURGE_OR_EMBARGO}"
        )));
    }
    if embargo_bars > MAX_PURGE_OR_EMBARGO {
        return Err(invalid(format!(
            "`embargoBars` must be between 0 and {MAX_PURGE_OR_EMBARGO}"
        )));
    }
    let folds = combinations_capped(groups, test_groups, MAX_STUDY_CPCV_FOLDS);
    if folds > MAX_STUDY_CPCV_FOLDS {
        return Err(invalid(format!(
            "CPCV combination count C({groups}, {test_groups}) exceeds the daemon limit of {MAX_STUDY_CPCV_FOLDS} folds; reduce `groups` or `testGroups`"
        )));
    }
    Ok(CpcvConfig {
        groups,
        test_groups,
        purge_bars,
        embargo_bars,
    })
}

fn combinations_capped(n: usize, k: usize, cap: usize) -> usize {
    let k = k.min(n.saturating_sub(k));
    let mut acc: usize = 1;
    for i in 0..k {
        acc = acc.saturating_mul(n - i) / (i + 1);
        if acc > cap {
            return cap + 1;
        }
    }
    acc
}

fn validate_n_trials(n_trials: usize) -> Result<(), RpcError> {
    if !(1..=MAX_TRIALS).contains(&n_trials) {
        return Err(invalid(format!(
            "`nTrials` must be between 1 and {MAX_TRIALS}"
        )));
    }
    Ok(())
}

fn parse_cost_multipliers(multipliers: Option<&[Decimal]>) -> Result<Vec<f64>, RpcError> {
    let Some(values) = multipliers else {
        return Ok(vec![1.0, 2.0, 3.0]);
    };
    if values.is_empty() || values.len() > 5 {
        return Err(invalid(
            "`costMultipliers` must contain between 1 and 5 entries",
        ));
    }
    let min_mult = Decimal::new(5, 1);
    let max_mult = Decimal::from(10);
    let mut parsed = Vec::with_capacity(values.len());
    for value in values {
        if *value < min_mult || *value > max_mult {
            return Err(invalid(
                "each `costMultipliers` entry must be between 0.5 and 10.0",
            ));
        }
        parsed.push(finite_f64(*value, "`costMultipliers` entry")?);
    }
    Ok(parsed)
}

fn finite_f64(value: Decimal, field: &str) -> Result<f64, RpcError> {
    let number = value
        .to_f64()
        .filter(|n| n.is_finite())
        .ok_or_else(|| invalid(format!("{field} cannot be represented as a finite number")))?;
    Ok(number)
}

/// Downsamples an equity curve evenly to at most `max_points`, preserving the first and
/// last bars so start and ending equity are always exact.
fn downsample_equity_curve(points: &[EquityPoint], max_points: usize) -> (Vec<EquityPoint>, bool) {
    if points.len() <= max_points || max_points < 2 {
        return (points.to_vec(), false);
    }
    let last_index = points.len() - 1;
    let steps = max_points - 1;
    let mut sampled = Vec::with_capacity(max_points);
    for step in 0..max_points {
        let index = (step * last_index) / steps;
        sampled.push(points[index]);
    }
    (sampled, true)
}

fn parsed<T: DeserializeOwned>(params: &Value) -> Result<T, RpcError> {
    serde_json::from_value(params.clone()).map_err(invalid)
}

fn document<T: Serialize>(value: &T) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|error| RpcError::internal(error.to_string()))
}

fn invalid(reason: impl Display) -> RpcError {
    RpcError::invalid_params(reason.to_string())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use ap_api::ipc::BUSY;
    use ap_core::enums::{ProviderId, Timeframe};
    use ap_core::{Price, Qty};
    use ap_data::{Bar, HistoryStore};
    use jiff::Timestamp;
    use serde_json::json;

    use super::*;

    fn sample_bars(count: usize, start_ms: i64) -> Vec<Bar> {
        let mut bars = Vec::with_capacity(count);
        let mut close = 60_000_i64;
        for i in 0..count {
            let step = i64::try_from(i).unwrap();
            let drift = match i % 20 {
                0..=9 => 180,
                _ => -140,
            };
            let open = close;
            close = (close + drift).max(1_000);
            let high = open.max(close) + 120;
            let low = open.min(close) - 120;
            bars.push(Bar {
                symbol: "BTC/USD".to_owned(),
                venue: ProviderId::Kraken,
                timeframe: Timeframe::H1,
                open_time: Timestamp::from_millisecond(start_ms + step * 3_600_000).unwrap(),
                open: Price::new(Decimal::from(open)).unwrap(),
                high: Price::new(Decimal::from(high)).unwrap(),
                low: Price::new(Decimal::from(low)).unwrap(),
                close: Price::new(Decimal::from(close)).unwrap(),
                volume: Qty::new(Decimal::from(15)).unwrap(),
                trades: Some(40),
                received_at: Timestamp::from_millisecond(start_ms + (step + 1) * 3_600_000)
                    .unwrap(),
            });
        }
        bars
    }

    #[test]
    fn downsampler_keeps_endpoints_and_bounds_length() {
        let points: Vec<EquityPoint> = (0..20_000_u32)
            .map(|i| EquityPoint {
                time: Timestamp::from_millisecond(1_767_225_600_000 + i64::from(i) * 60_000)
                    .unwrap(),
                equity: 100_000.0 + f64::from(i),
                drawdown_pct: 0.0,
                benchmark: 100_000.0,
            })
            .collect();
        let (sampled, downsampled) = downsample_equity_curve(&points, MAX_EQUITY_POINTS);
        assert!(downsampled);
        assert_eq!(sampled.len(), MAX_EQUITY_POINTS);
        assert_eq!(sampled.first(), points.first());
        assert_eq!(sampled.last(), points.last());
    }

    #[test]
    fn limiter_enforces_concurrency_and_rolling_minute_cap() {
        let limiter = ResearchLimiter::new(2, 3);
        let p1 = limiter.try_acquire().unwrap();
        let p2 = limiter.try_acquire().unwrap();
        let third = limiter.try_acquire().err().expect("3rd concurrent refused");
        assert_eq!(third.code, BUSY);
        drop(p1);
        drop(p2);

        let p3 = limiter.try_acquire().unwrap();
        drop(p3);
        let fourth = limiter.try_acquire().err().expect("4th in minute refused");
        assert_eq!(fourth.code, BUSY);
    }

    #[test]
    fn backtest_runs_against_stored_closed_bars_and_states_assumptions() {
        let dir =
            std::env::temp_dir().join(format!("algopal-daemon-research-{}", ulid::Ulid::new()));
        let store = HistoryStore::new(&dir);
        let start_ms = 1_735_689_600_000_i64; // 2025-01-01T00:00:00Z
        let bars = sample_bars(80, start_ms);
        store.append(&bars).unwrap();

        let limiter = ResearchLimiter::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let params = json!({
            "strategyRef": "ema_crossover",
            "symbol": "BTC",
            "timeframe": "1h",
            "start": start_ms,
            "end": start_ms + 90 * 3_600_000,
            "initialCash": "50000.00",
            "feeBps": "5.5",
            "slippageBps": "2.25"
        });
        let value = backtest(Some(&dir), SqlLimits::default(), &limiter, &params, &cancel).unwrap();
        let response: ResearchBacktestResponse = serde_json::from_value(value).unwrap();
        assert_eq!(response.strategy_id, StrategyId::EmaCrossover);
        assert_eq!(response.symbol, "BTC/USD");
        assert_eq!(response.venue, ProviderId::Kraken);
        assert_eq!(response.candle_count, 80);
        assert_eq!(response.initial_capital, Decimal::new(5_000_000, 2));
        assert_eq!(response.assumptions.bars, "closed_only");
        assert_eq!(response.assumptions.fill_timing, "next_bar_open");
        assert_eq!(response.assumptions.fee_bps, Decimal::new(55, 1));
        assert_eq!(response.assumptions.slippage_bps, Decimal::new(225, 2));
        assert!(response.assumptions.in_memory_only);
        assert_eq!(response.equity_points_total, 80);
        assert!(!response.equity_curve_downsampled);
        assert_eq!(response.equity_curve.len(), 80);

        // Pre-set cancellation stops immediately without running.
        cancel.store(true, Ordering::Release);
        let cancelled = backtest(Some(&dir), SqlLimits::default(), &limiter, &params, &cancel)
            .expect_err("cancelled run must fail");
        assert_eq!(cancelled.code, BUSY);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validation_rejects_draft_unknown_and_bad_bounds() {
        let limiter = ResearchLimiter::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let cases = [
            json!({
                "strategyRef": "draft:momentum",
                "symbol": "BTC/USD",
                "timeframe": "1h",
                "start": 1_735_689_600_000_i64,
                "end": 1_735_776_000_000_i64,
            }),
            json!({
                "strategyRef": "no_such_strategy",
                "symbol": "BTC/USD",
                "timeframe": "1h",
                "start": 1_735_689_600_000_i64,
                "end": 1_735_776_000_000_i64,
            }),
            json!({
                "strategyRef": "ema_crossover",
                "symbol": "BTC/USD",
                "timeframe": "1h",
                "start": 1_735_776_000_000_i64,
                "end": 1_735_689_600_000_i64,
            }),
            json!({
                "strategyRef": "ema_crossover",
                "symbol": "BTC/USD",
                "timeframe": "1h",
                "start": 1_735_689_600_000_i64,
                "end": 1_735_776_000_000_i64,
                "initialCash": "0",
            }),
            json!({
                "strategyRef": "ema_crossover",
                "symbol": "BTC/USD",
                "timeframe": "1h",
                "start": 1_735_689_600_000_i64,
                "end": 1_735_776_000_000_i64,
                "feeBps": "-1",
            }),
        ];
        for params in cases {
            let err = backtest(None, SqlLimits::default(), &limiter, &params, &cancel)
                .expect_err("invalid input must fail");
            assert_eq!(err.code, ap_api::ipc::INVALID_PARAMS, "{params} -> {err:?}");
        }
    }
}
