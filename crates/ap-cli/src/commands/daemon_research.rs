//! `research.backtest`: bounded in-memory historical simulation over stored closed bars.
//!
//! Runs inside the daemon on a blocking worker thread, completely outside the trading
//! loop (`OmsService` and `Engine` locks are never acquired), with zero writes to the
//! ledger or disk. Admission is bounded by [`ResearchLimiter`] (at most 2 concurrent
//! runs and 10 runs per rolling 60-second window) and every stage honours cooperative
//! cancellation when a caller disconnects or the 4 s wall-clock budget expires (D-203).

use std::collections::VecDeque;
use std::fmt::Display;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ap_api::ipc::{BUSY, RpcError};
use ap_api::{ResearchBacktestAssumptions, ResearchBacktestParams, ResearchBacktestResponse};
use ap_backtest::{
    BacktestError, BacktestRequest, EquityPoint, MINIMUM_CANDLES,
    run_historical_backtest_cancellable,
};
use ap_core::types::Candle;
use ap_data::{HistoryError, HistoryQuery, HistoryStore, PageEnd, SqlLimits};
use ap_strategy::StrategyId;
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
/// Maximum wall-clock budget for one `research.backtest` run, below `ap_api::monitor::READ_LIMIT` (5 s).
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
    let series = load_closed_bars(history, limits, &validated, cancel)?;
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
    .map_err(|error| match error {
        BacktestError::Cancelled => RpcError::new(BUSY, "backtest cancelled by caller"),
        BacktestError::TimedOut => RpcError::new(
            BUSY,
            format!(
                "backtest exceeded the {} ms time budget; narrow `start`/`end`",
                WALL_BUDGET.as_millis()
            ),
        ),
        other => RpcError::domain(other.to_string()),
    })?;

    document(&build_response(result, &bt_request, &validated))
}

fn load_closed_bars(
    history: &Path,
    limits: SqlLimits,
    validated: &ValidatedRequest,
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
        // Read one bar past MAX_BARS so we refuse over-wide windows instead of silently truncating.
        .with_limit(MAX_BARS + 1);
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
            HistoryError::Cancelled => RpcError::new(BUSY, "backtest cancelled by caller"),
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
    if series.bars.len() > MAX_BARS {
        return Err(invalid(format!(
            "window contains more than {MAX_BARS} bars; narrow `start`/`end` or use a coarser `timeframe`"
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
        let strategy_ref = request.strategy_ref.trim();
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
        let trimmed_symbol = request.symbol.trim();
        if trimmed_symbol.is_empty() {
            return Err(invalid("`symbol` must not be empty"));
        }
        let symbol = canonical_symbol(trimmed_symbol);
        if request.end <= request.start {
            return Err(invalid("`end` has to be after `start`"));
        }

        let initial_cash = request.initial_cash.unwrap_or_else(default_initial_cash);
        if initial_cash <= Decimal::ZERO || initial_cash > max_initial_cash() {
            return Err(invalid(
                "`initialCash` must be greater than 0 and at most 1000000000000",
            ));
        }
        let fee_bps = request.fee_bps.unwrap_or_else(default_fee_bps);
        if fee_bps < Decimal::ZERO || fee_bps > max_bps() {
            return Err(invalid("`feeBps` must be between 0 and 10000"));
        }
        let slippage_bps = request.slippage_bps.unwrap_or_else(default_slippage_bps);
        if slippage_bps < Decimal::ZERO || slippage_bps > max_bps() {
            return Err(invalid("`slippageBps` must be between 0 and 10000"));
        }

        let initial_cash_f64 = finite_f64(initial_cash, "`initialCash`")?;
        let fee_bps_f64 = finite_f64(fee_bps, "`feeBps`")?;
        let slippage_bps_f64 = finite_f64(slippage_bps, "`slippageBps`")?;

        Ok(Self {
            strategy_id,
            symbol,
            timeframe: request.timeframe,
            start: request.start,
            end: request.end,
            initial_cash,
            initial_cash_f64,
            fee_bps,
            fee_bps_f64,
            slippage_bps,
            slippage_bps_f64,
        })
    }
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
