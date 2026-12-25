//! Deterministic portfolio research analytics: `RESEARCH_ONLY`.
//!
//! This module is the port of `lib/quant/research.ts`. It exposes three
//! studies over a frozen candle series and the simulator in [`crate::sim`]:
//!
//! - [`run_parameter_grid`]: a 4 x 4 risk/stop grid, replayed in the
//!   reference's nested-loop order and ranked by [`robust_score`], never by raw
//!   profit.
//! - [`run_walk_forward_validation`]: three chronological train/test windows,
//!   parameters chosen strictly in-sample and evaluated strictly out-of-sample.
//! - [`run_block_bootstrap_monte_carlo`]: a seeded circular block bootstrap of
//!   the realized per-bar returns of one backtest result.
//!
//! # `RESEARCH_ONLY`
//!
//! Everything here produces a report. The module's only dependency on the rest
//! of the crate is [`crate::run_historical_backtest`]; it never builds an order
//! intent, never touches an OMS, ledger, or venue, and cannot place or mutate
//! anything. Arithmetic is `f64` because the frozen fixtures are IEEE-754
//! doubles and the parity contract compares those values (decision D-020).
//!
//! # Determinism
//!
//! There is no wall clock, no I/O, and no ambient randomness. The generation
//! instant is a parameter, and the Monte Carlo generator is a hand port of the
//! reference's `mulberry32`, seeded from the number of bar returns. Two runs on
//! the same inputs are byte-identical.
//!
//! # No look-ahead
//!
//! [`walk_forward_splits`] computes the reference's window plan. Inside one
//! window the test slice starts exactly where the train slice ends, so the
//! out-of-sample evaluation never sees a bar that parameter selection saw.

use std::cmp::Ordering;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_strategy::StrategyId;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::error::{BacktestError, MINIMUM_CANDLES};
use crate::metrics::Annualization;
use crate::model::{BacktestMetrics, BacktestRequest, BacktestResult};
use crate::sim::{run_historical_backtest, run_historical_backtest_cancellable};

/// Risk-per-trade grid of the optimizer, in percent of cash.
pub const GRID_RISK_PER_TRADE_PCT: [f64; 4] = [0.5, 1.0, 1.5, 2.0];

/// ATR stop-multiple grid of the optimizer.
pub const GRID_STOP_LOSS_ATR_MULT: [f64; 4] = [1.2, 1.8, 2.5, 3.2];

/// Risk-per-trade grid of the walk-forward in-sample selection.
pub const WALK_FORWARD_RISK_PER_TRADE_PCT: [f64; 3] = [0.5, 1.0, 1.5];

/// ATR stop-multiple grid of the walk-forward in-sample selection.
pub const WALK_FORWARD_STOP_LOSS_ATR_MULT: [f64; 3] = [1.5, 2.2, 3.0];

/// Number of walk-forward windows.
pub const WALK_FORWARD_WINDOWS: usize = 3;

/// Minimum closed candles a walk-forward study accepts.
pub const WALK_FORWARD_MINIMUM_CANDLES: usize = 110;

/// Reference default for the Monte Carlo path count.
pub const DEFAULT_MONTE_CARLO_ITERATIONS: usize = 400;

/// Reference default for the Monte Carlo block length, in bars.
pub const DEFAULT_MONTE_CARLO_BLOCK_SIZE: usize = 5;

/// The reference's fixed objective sentence, emitted on every grid result.
pub const OBJECTIVE_NOTE: &str = "Ranked by risk-adjusted Robust Score = clipped Sharpe - 0.15*MaxDD% - turnover penalty (never raw profit alone).";

/// Fixed methodology sentence used when the equity curve is too short to
/// resample.
const INSUFFICIENT_METHODOLOGY: &str = "Insufficient bars for block-bootstrap resampling.";

/// Base seed of the reference's Monte Carlo generator.
const MONTE_CARLO_SEED_BASE: usize = 133_742;

/// Failure modes of the research studies.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum AnalysisError {
    /// A walk-forward study was asked for a sample shorter than
    /// [`WALK_FORWARD_MINIMUM_CANDLES`].
    ///
    /// The message is the reference's thrown `Error` text.
    #[error("Walk-forward validation requires at least {minimum} candles (got {received}).")]
    InsufficientWalkForwardCandles {
        /// Number of candles the caller supplied.
        received: usize,
        /// Minimum the study requires.
        minimum: usize,
    },
    /// The underlying historical backtest rejected the request.
    #[error(transparent)]
    Backtest(#[from] BacktestError),
    /// The Monte Carlo path count must be positive.
    ///
    /// The reference divides by `iterations` unconditionally; a typed error is
    /// the corrected behavior for a value that could only produce `NaN`.
    #[error("Monte Carlo iterations must be at least 1 (got {iterations}).")]
    InvalidIterations {
        /// Requested path count.
        iterations: usize,
    },
    /// The Monte Carlo block length must be positive.
    #[error("Monte Carlo block size must be at least 1 (got {block_size}).")]
    InvalidBlockSize {
        /// Requested block length in bars.
        block_size: usize,
    },
    /// A custom walk-forward configuration violated its parameter bounds.
    #[error("Invalid walk-forward configuration for `{field}`: {message}")]
    InvalidWalkForwardConfig {
        /// Configuration field that failed validation.
        field: &'static str,
        /// Human-readable reason.
        message: String,
    },
}

/// Minimum supported fold count for parameterized walk-forward studies.
pub const MIN_WALK_FORWARD_FOLDS: usize = 2;
/// Maximum supported fold count for parameterized walk-forward studies.
pub const MAX_WALK_FORWARD_FOLDS: usize = 12;
/// Minimum training share of each walk-forward window (`train / (train + test)`).
pub const MIN_WALK_FORWARD_TRAIN_RATIO: f64 = 0.5;
/// Maximum training share of each walk-forward window (`train / (train + test)`).
pub const MAX_WALK_FORWARD_TRAIN_RATIO: f64 = 0.85;

/// Configuration for a parameterized rolling walk-forward study (`D-204`).
///
/// Produces `folds` chronological windows with contiguous, non-overlapping
/// out-of-sample test slices and per-window training share close to
/// `train_ratio`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkForwardConfig {
    /// Number of rolling out-of-sample windows (`2..=12`).
    pub folds: usize,
    /// Fraction of each window allocated to in-sample training (`0.5..=0.85`).
    pub train_ratio: f64,
}

/// Grid-search inputs shared by the three studies.
///
/// Mirrors the `params` object of `runParameterGridOptimization`,
/// `runWalkForwardValidation`, and `runBlockBootstrapMonteCarlo`: the symbol,
/// timeframe, strategy, capital, and cost model. The candle series, the
/// provider, and the generation instant are separate parameters so the studies
/// stay pure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudyRequest {
    /// Instrument symbol, for example `BTC/USD`.
    pub symbol: String,
    /// Bar interval of the candle series.
    pub timeframe: Timeframe,
    /// Strategy to replay in every trial.
    pub strategy_id: StrategyId,
    /// Starting cash of each simulated account.
    pub initial_capital: f64,
    /// Taker fee in basis points, passed through to the simulator.
    pub fee_bps: f64,
    /// Slippage in basis points, passed through to the simulator.
    pub slippage_bps: f64,
}

impl StudyRequest {
    /// Builds the simulator request of one trial.
    fn trial(&self, risk_per_trade_pct: f64, stop_loss_atr_mult: f64) -> BacktestRequest {
        BacktestRequest {
            symbol: self.symbol.clone(),
            timeframe: self.timeframe,
            strategy_id: self.strategy_id,
            initial_capital: self.initial_capital,
            fee_bps: self.fee_bps,
            slippage_bps: self.slippage_bps,
            risk_per_trade_pct,
            stop_loss_atr_mult,
        }
    }
}

/// The two parameters a study varies.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GridParameters {
    /// Risk budget per trade, in percent of cash.
    pub risk_per_trade_pct: f64,
    /// ATR stop multiple.
    pub stop_loss_atr_mult: f64,
}

impl Default for GridParameters {
    /// The reference's fallback when no in-sample trial ever scores: 1.0% risk
    /// with a 2.0 ATR stop.
    fn default() -> Self {
        Self {
            risk_per_trade_pct: 1.0,
            stop_loss_atr_mult: 2.0,
        }
    }
}

/// One evaluated parameter combination of the grid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptimizationTrial {
    /// Combination that produced the metrics.
    pub params: GridParameters,
    /// Total return over the sample, in percent.
    pub total_return_pct: f64,
    /// Annualized Sharpe ratio.
    pub sharpe_ratio: f64,
    /// Maximum peak-to-trough drawdown, in percent.
    pub max_drawdown_pct: f64,
    /// Number of closed trades.
    pub total_trades: usize,
    /// [`robust_score`] of the run.
    pub robust_score: f64,
}

/// The grid search's report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptimizationResult {
    /// Instrument symbol.
    pub symbol: String,
    /// Bar interval.
    pub timeframe: Timeframe,
    /// Strategy that was replayed.
    pub strategy_id: StrategyId,
    /// Provider that served the candles.
    pub provider: ProviderId,
    /// Every combination, ranked by descending robust score.
    pub trials: Vec<OptimizationTrial>,
    /// The top-ranked trial, or `None` for an empty grid.
    pub best_trial: Option<OptimizationTrial>,
    /// Fixed statement of the selection objective.
    pub objective_note: String,
    /// Generation instant in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub generated_at: Timestamp,
}

/// Outcome label of a walk-forward study.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum WalkForwardVerdict {
    /// Out-of-sample Sharpe above 0.3 with at least half the in-sample edge.
    Robust,
    /// Out-of-sample Sharpe at or above -0.2 but not robust.
    Moderate,
    /// Out-of-sample Sharpe below -0.2: the in-sample edge did not survive.
    OverfitWarning,
}

/// One train/test window of the walk-forward study.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkForwardWindow {
    /// One-based window number.
    pub window_index: usize,
    /// In-sample total return of the selected parameters, in percent.
    pub in_sample_return_pct: f64,
    /// In-sample Sharpe of the selected parameters.
    pub in_sample_sharpe: f64,
    /// Out-of-sample total return of the frozen parameters, in percent.
    pub out_of_sample_return_pct: f64,
    /// Out-of-sample Sharpe of the frozen parameters.
    pub out_of_sample_sharpe: f64,
    /// Out-of-sample maximum drawdown, in percent.
    pub oos_max_drawdown_pct: f64,
    /// Out-of-sample closed trade count.
    pub oos_trades: usize,
    /// Parameters selected on the train slice and frozen for the test slice.
    pub selected_params: GridParameters,
}

/// The walk-forward study's report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkForwardResult {
    /// Instrument symbol.
    pub symbol: String,
    /// Bar interval.
    pub timeframe: Timeframe,
    /// Strategy that was replayed.
    pub strategy_id: StrategyId,
    /// Windows, in chronological order.
    pub windows: Vec<WalkForwardWindow>,
    /// Mean in-sample Sharpe across windows.
    pub avg_in_sample_sharpe: f64,
    /// Mean out-of-sample Sharpe across windows.
    pub avg_out_of_sample_sharpe: f64,
    /// `avgOutOfSampleSharpe / |avgInSampleSharpe|`, zero when the in-sample
    /// mean is within 0.05 of zero.
    pub oos_efficiency_ratio: f64,
    /// Compounded out-of-sample return across windows, in percent.
    pub combined_oos_return_pct: f64,
    /// Verdict derived from the out-of-sample Sharpe and efficiency ratio.
    pub verdict: WalkForwardVerdict,
    /// Generation instant in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub generated_at: Timestamp,
}

/// One contiguous train/test split of the walk-forward plan.
///
/// Ranges are half-open bar indices into the study's candle series. Inside a
/// split `train_end == test_start`, so the test slice is strictly after every
/// bar the selection saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkForwardSplit {
    /// One-based window number.
    pub window_index: usize,
    /// First in-sample bar.
    pub train_start: usize,
    /// One past the last in-sample bar.
    pub train_end: usize,
    /// First out-of-sample bar; equal to [`Self::train_end`].
    pub test_start: usize,
    /// One past the last out-of-sample bar.
    pub test_end: usize,
}

/// The block-bootstrap Monte Carlo report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonteCarloResult {
    /// Requested number of resampled paths.
    pub iterations: usize,
    /// Block length actually used, in bars.
    pub block_size: usize,
    /// Starting capital of the source backtest.
    pub initial_capital: f64,
    /// Fifth-percentile terminal equity.
    pub p05_equity: f64,
    /// Twenty-fifth-percentile terminal equity.
    pub p25_equity: f64,
    /// Median terminal equity.
    pub median_equity: f64,
    /// Seventy-fifth-percentile terminal equity.
    pub p75_equity: f64,
    /// Ninety-fifth-percentile terminal equity.
    pub p95_equity: f64,
    /// Ninety-fifth-percentile maximum drawdown, in percent.
    pub p95_max_drawdown_pct: f64,
    /// Share of paths that end below the starting capital, in percent.
    pub prob_loss_pct: f64,
    /// One-sentence description of the method and its parameters.
    pub methodology: String,
}

/// Scores one backtest on the reference's risk-adjusted robustness objective.
///
/// `clipped Sharpe - 0.15 * MaxDD% - turnover penalty + activity bonus`, where
/// Sharpe is clamped to `-5..=5`, the turnover penalty is `0.03` per trade
/// above 40, and the activity bonus is `+0.25` from two trades and `-0.5`
/// below that. The arithmetic is left-to-right, matching the reference.
#[must_use]
pub fn robust_score(metrics: &BacktestMetrics) -> f64 {
    let sharpe = metrics.sharpe_ratio.clamp(-5.0, 5.0);
    let drawdown_penalty = metrics.max_drawdown_pct * 0.15;
    let turnover_penalty = if metrics.total_trades > 40 {
        count(metrics.total_trades - 40) * 0.03
    } else {
        0.0
    };
    let activity_bonus = if metrics.total_trades >= 2 {
        0.25
    } else {
        -0.5
    };
    sharpe - drawdown_penalty - turnover_penalty + activity_bonus
}

/// Computes the reference's chronological walk-forward window plan.
///
/// `testSize = max(36, floor(n / 5))`, `trainSize = max(55, floor(1.6 *
/// testSize))`, three windows starting at `w * floor((n - train - test) / 2)`,
/// clamped so the last window ends at or before `n`. Both sizes are at least 55
/// and 36, so the reference's short-slice skip guard is unreachable.
///
/// # Errors
///
/// Returns [`AnalysisError::InsufficientWalkForwardCandles`] when
/// `candle_count` is below [`WALK_FORWARD_MINIMUM_CANDLES`].
pub fn walk_forward_splits(candle_count: usize) -> Result<Vec<WalkForwardSplit>, AnalysisError> {
    if candle_count < WALK_FORWARD_MINIMUM_CANDLES {
        return Err(AnalysisError::InsufficientWalkForwardCandles {
            received: candle_count,
            minimum: WALK_FORWARD_MINIMUM_CANDLES,
        });
    }
    let test_size = (candle_count / (WALK_FORWARD_WINDOWS + 2)).max(36);
    let train_size = floor_to_usize(count(test_size) * 1.6).max(55);
    let span = candle_count.saturating_sub(train_size + test_size);
    let stride = span / (WALK_FORWARD_WINDOWS - 1).max(1);

    let mut splits = Vec::with_capacity(WALK_FORWARD_WINDOWS);
    for window in 0..WALK_FORWARD_WINDOWS {
        let start = (window * stride).min(span);
        let train_end = start + train_size;
        splits.push(WalkForwardSplit {
            window_index: window + 1,
            train_start: start,
            train_end,
            test_start: train_end,
            test_end: train_end + test_size,
        });
    }
    Ok(splits)
}

/// Computes a parameterized rolling walk-forward window plan with `config.folds`
/// contiguous, non-overlapping out-of-sample test slices and per-window
/// training share `config.train_ratio` (`train / (train + test)`).
///
/// Each test slice begins immediately after its training slice (`test_start ==
/// train_end`), preserving zero look-ahead, and every training/test slice meets
/// the minimum bar thresholds (`train >= 55`, `test >= 36`).
///
/// # Errors
///
/// Returns [`AnalysisError::InvalidWalkForwardConfig`] when `folds` is outside
/// `2..=12` or `train_ratio` is non-finite or outside `0.5..=0.85`, and
/// [`AnalysisError::InsufficientWalkForwardCandles`] when `candle_count` cannot
/// fit `folds` windows meeting the minimum slice lengths.
pub fn walk_forward_splits_for(
    candle_count: usize,
    config: WalkForwardConfig,
) -> Result<Vec<WalkForwardSplit>, AnalysisError> {
    if !(MIN_WALK_FORWARD_FOLDS..=MAX_WALK_FORWARD_FOLDS).contains(&config.folds) {
        return Err(AnalysisError::InvalidWalkForwardConfig {
            field: "folds",
            message: format!(
                "folds must be between {MIN_WALK_FORWARD_FOLDS} and {MAX_WALK_FORWARD_FOLDS} (got {})",
                config.folds
            ),
        });
    }
    if !config.train_ratio.is_finite()
        || !(MIN_WALK_FORWARD_TRAIN_RATIO..=MAX_WALK_FORWARD_TRAIN_RATIO)
            .contains(&config.train_ratio)
    {
        return Err(AnalysisError::InvalidWalkForwardConfig {
            field: "trainRatio",
            message: format!(
                "trainRatio must be finite and between {MIN_WALK_FORWARD_TRAIN_RATIO} and {MAX_WALK_FORWARD_TRAIN_RATIO}"
            ),
        });
    }

    let ratio = config.train_ratio / (1.0 - config.train_ratio);
    let min_test = 36_usize;
    let min_train = 55_usize;
    let minimum = min_train.max(floor_to_usize(count(min_test) * ratio)) + config.folds * min_test;
    let test_size = floor_to_usize(count(candle_count) / (ratio + count(config.folds)));
    let train_size = floor_to_usize(count(test_size) * ratio);
    if test_size < min_test
        || train_size < min_train
        || train_size.saturating_add(config.folds.saturating_mul(test_size)) > candle_count
    {
        return Err(AnalysisError::InsufficientWalkForwardCandles {
            received: candle_count,
            minimum,
        });
    }

    let mut splits = Vec::with_capacity(config.folds);
    for window in 0..config.folds {
        let start = window * test_size;
        let train_end = start + train_size;
        splits.push(WalkForwardSplit {
            window_index: window + 1,
            train_start: start,
            train_end,
            test_start: train_end,
            test_end: train_end + test_size,
        });
    }
    Ok(splits)
}

/// Runs the 4 x 4 risk/stop grid over `candles` and ranks it.
///
/// Trials are generated with risk in the outer loop and the ATR stop in the
/// inner loop, exactly like the reference, then stably sorted by descending
/// [`robust_score`], so equal scores keep their generation order.
///
/// # Errors
///
/// Returns [`AnalysisError::Backtest`] when the series is shorter than
/// [`MINIMUM_CANDLES`] or the simulator rejects a trial.
pub fn run_parameter_grid(
    request: &StudyRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
) -> Result<OptimizationResult, AnalysisError> {
    if candles.len() < MINIMUM_CANDLES {
        return Err(BacktestError::InsufficientCandles {
            symbol: request.symbol.clone(),
            received: candles.len(),
            minimum: MINIMUM_CANDLES,
        }
        .into());
    }

    let mut trials =
        Vec::with_capacity(GRID_RISK_PER_TRADE_PCT.len() * GRID_STOP_LOSS_ATR_MULT.len());
    for risk_per_trade_pct in GRID_RISK_PER_TRADE_PCT {
        for stop_loss_atr_mult in GRID_STOP_LOSS_ATR_MULT {
            let result = run_historical_backtest(
                &request.trial(risk_per_trade_pct, stop_loss_atr_mult),
                candles,
                provider,
                generated_at,
            )?;
            trials.push(OptimizationTrial {
                params: GridParameters {
                    risk_per_trade_pct,
                    stop_loss_atr_mult,
                },
                total_return_pct: result.metrics.total_return_pct,
                sharpe_ratio: result.metrics.sharpe_ratio,
                max_drawdown_pct: result.metrics.max_drawdown_pct,
                total_trades: result.metrics.total_trades,
                robust_score: robust_score(&result.metrics),
            });
        }
    }
    trials.sort_by(|left, right| {
        right
            .robust_score
            .partial_cmp(&left.robust_score)
            .unwrap_or(Ordering::Equal)
    });
    let best_trial = trials.first().cloned();

    Ok(OptimizationResult {
        symbol: request.symbol.clone(),
        timeframe: request.timeframe,
        strategy_id: request.strategy_id,
        provider,
        trials,
        best_trial,
        objective_note: OBJECTIVE_NOTE.to_owned(),
        generated_at,
    })
}

/// Runs the chronological walk-forward study over `candles`.
///
/// Each window selects the best of nine combinations on its train slice by
/// [`robust_score`], freezes those parameters, and replays them on the test
/// slice that begins at the first unseen bar.
///
/// # Errors
///
/// Returns [`AnalysisError::InsufficientWalkForwardCandles`] below
/// [`WALK_FORWARD_MINIMUM_CANDLES`], or [`AnalysisError::Backtest`] when the
/// simulator rejects a run.
pub fn run_walk_forward_validation(
    request: &StudyRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
) -> Result<WalkForwardResult, AnalysisError> {
    let annualization = Annualization::reference(request.timeframe);
    run_walk_forward_validation_with(request, candles, provider, generated_at, &annualization)
}

/// [`run_walk_forward_validation`] with the market's own number of bars in a year
/// (AP-020).
///
/// The parameters of each window are chosen by [`robust_score`], which weighs the
/// Sharpe ratio against the drawdown, so a market that closes may select other
/// parameters than under the reference's rule, and the verdict may differ.
///
/// # Errors
///
/// The same as [`run_walk_forward_validation`].
pub fn run_walk_forward_validation_with(
    request: &StudyRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    annualization: &Annualization,
) -> Result<WalkForwardResult, AnalysisError> {
    let never = AtomicBool::new(false);
    run_walk_forward_validation_cancellable(
        request,
        candles,
        provider,
        generated_at,
        annualization,
        None,
        &never,
        None,
    )
}

/// [`run_walk_forward_validation_with`] with optional custom fold configuration,
/// cooperative cancellation, and wall-clock deadline (`D-204`).
///
/// When `config` is `None`, uses the reference three-window split plan
/// ([`walk_forward_splits`]). When `config` is `Some`, uses
/// [`walk_forward_splits_for`].
///
/// # Errors
///
/// Returns [`AnalysisError::InvalidWalkForwardConfig`],
/// [`AnalysisError::InsufficientWalkForwardCandles`], or
/// [`AnalysisError::Backtest`] (including [`BacktestError::Cancelled`] and
/// [`BacktestError::TimedOut`]).
#[allow(clippy::too_many_arguments)]
pub fn run_walk_forward_validation_cancellable(
    request: &StudyRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    annualization: &Annualization,
    config: Option<WalkForwardConfig>,
    cancel: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<WalkForwardResult, AnalysisError> {
    let splits = match config {
        Some(cfg) => walk_forward_splits_for(candles.len(), cfg)?,
        None => walk_forward_splits(candles.len())?,
    };
    let mut windows = Vec::with_capacity(splits.len());
    let mut compounded_oos = 1.0_f64;

    for split in splits {
        let train_slice = &candles[split.train_start..split.train_end];
        let test_slice = &candles[split.test_start..split.test_end];
        let (selected_params, best_train) = select_in_sample(
            request,
            train_slice,
            provider,
            generated_at,
            annualization,
            cancel,
            deadline,
        )?;

        let out_of_sample = run_historical_backtest_cancellable(
            &request.trial(
                selected_params.risk_per_trade_pct,
                selected_params.stop_loss_atr_mult,
            ),
            test_slice,
            provider,
            generated_at,
            annualization,
            cancel,
            deadline,
        )?;
        compounded_oos *= 1.0 + out_of_sample.metrics.total_return_pct / 100.0;

        windows.push(WalkForwardWindow {
            window_index: split.window_index,
            in_sample_return_pct: best_train
                .as_ref()
                .map_or(0.0, |result| result.metrics.total_return_pct),
            in_sample_sharpe: best_train
                .as_ref()
                .map_or(0.0, |result| result.metrics.sharpe_ratio),
            out_of_sample_return_pct: out_of_sample.metrics.total_return_pct,
            out_of_sample_sharpe: out_of_sample.metrics.sharpe_ratio,
            oos_max_drawdown_pct: out_of_sample.metrics.max_drawdown_pct,
            oos_trades: out_of_sample.metrics.total_trades,
            selected_params,
        });
    }

    let avg_in_sample_sharpe = mean(windows.iter().map(|window| window.in_sample_sharpe));
    let avg_out_of_sample_sharpe = mean(windows.iter().map(|window| window.out_of_sample_sharpe));
    let oos_efficiency_ratio = if avg_in_sample_sharpe.abs() > 0.05 {
        avg_out_of_sample_sharpe / avg_in_sample_sharpe.abs()
    } else {
        0.0
    };
    let verdict = if avg_out_of_sample_sharpe > 0.3 && oos_efficiency_ratio >= 0.5 {
        WalkForwardVerdict::Robust
    } else if avg_out_of_sample_sharpe >= -0.2 {
        WalkForwardVerdict::Moderate
    } else {
        WalkForwardVerdict::OverfitWarning
    };

    Ok(WalkForwardResult {
        symbol: request.symbol.clone(),
        timeframe: request.timeframe,
        strategy_id: request.strategy_id,
        windows,
        avg_in_sample_sharpe,
        avg_out_of_sample_sharpe,
        oos_efficiency_ratio,
        combined_oos_return_pct: (compounded_oos - 1.0) * 100.0,
        verdict,
        generated_at,
    })
}

/// Selects the best parameter combination on one in-sample slice.
///
/// Starts at negative infinity and replaces only on a strictly greater score,
/// exactly like the reference, so the first combination wins a tie and a
/// `NaN` score never wins.
fn select_in_sample(
    request: &StudyRequest,
    train_slice: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    annualization: &Annualization,
    cancel: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<(GridParameters, Option<BacktestResult>), AnalysisError> {
    let mut best_score = f64::NEG_INFINITY;
    let mut best_params = GridParameters::default();
    let mut best_result = None;

    for risk_per_trade_pct in WALK_FORWARD_RISK_PER_TRADE_PCT {
        for stop_loss_atr_mult in WALK_FORWARD_STOP_LOSS_ATR_MULT {
            let result = run_historical_backtest_cancellable(
                &request.trial(risk_per_trade_pct, stop_loss_atr_mult),
                train_slice,
                provider,
                generated_at,
                annualization,
                cancel,
                deadline,
            )?;
            let score = robust_score(&result.metrics);
            if score > best_score {
                best_score = score;
                best_params = GridParameters {
                    risk_per_trade_pct,
                    stop_loss_atr_mult,
                };
                best_result = Some(result);
            }
        }
    }
    Ok((best_params, best_result))
}

/// Runs the seeded circular block-bootstrap Monte Carlo.
///
/// Per-bar simple returns are taken from `backtest.equity_curve` pairs whose
/// earlier equity is positive. The generator is seeded with
/// `133_742 + return_count`, and each path draws whole blocks of `block_size`
/// bars (clamped to `2..=len / 4`) until it has consumed `return_count` bars.
///
/// The percentile index is `min(len - 1, floor(len * q))`, the reference's
/// nearest-rank selection on the sorted terminal equities.
///
/// # Errors
///
/// Returns [`AnalysisError::InvalidIterations`] when `iterations` is zero and
/// [`AnalysisError::InvalidBlockSize`] when `block_size` is zero. The reference
/// would produce `NaN` for both; a typed error is the corrected behavior.
///
/// A curve with fewer than ten bar returns is not an error: it yields the
/// reference's flat report with every percentile at the initial capital.
pub fn run_block_bootstrap_monte_carlo(
    backtest: &BacktestResult,
    iterations: usize,
    block_size: usize,
) -> Result<MonteCarloResult, AnalysisError> {
    if iterations == 0 {
        return Err(AnalysisError::InvalidIterations { iterations });
    }
    if block_size == 0 {
        return Err(AnalysisError::InvalidBlockSize { block_size });
    }

    let curve = &backtest.equity_curve;
    let mut bar_returns = Vec::with_capacity(curve.len().saturating_sub(1));
    for pair in curve.windows(2) {
        if pair[0].equity > 0.0 {
            bar_returns.push((pair[1].equity - pair[0].equity) / pair[0].equity);
        }
    }
    let initial_capital = backtest.initial_capital;

    if bar_returns.len() < 10 {
        return Ok(MonteCarloResult {
            iterations,
            block_size,
            initial_capital,
            p05_equity: initial_capital,
            p25_equity: initial_capital,
            median_equity: initial_capital,
            p75_equity: initial_capital,
            p95_equity: initial_capital,
            p95_max_drawdown_pct: 0.0,
            prob_loss_pct: 0.0,
            methodology: INSUFFICIENT_METHODOLOGY.to_owned(),
        });
    }

    let effective_block = block_size.min(bar_returns.len() / 4).max(2);
    let seed =
        u32::try_from(MONTE_CARLO_SEED_BASE.saturating_add(bar_returns.len())).unwrap_or(u32::MAX);
    let mut rng = Mulberry32::new(seed);
    let block_span = bar_returns.len() - effective_block + 1;

    let mut final_equities = Vec::with_capacity(iterations);
    let mut max_drawdowns = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let mut equity = initial_capital;
        let mut peak = initial_capital;
        let mut max_drawdown = 0.0_f64;
        let mut filled = 0_usize;
        while filled < bar_returns.len() {
            let start = floor_to_usize(rng.next_unit() * count(block_span));
            let take = effective_block.min(bar_returns.len() - filled);
            for offset in 0..take {
                equity *= 1.0 + bar_returns[start + offset];
                if equity > peak {
                    peak = equity;
                }
                let drawdown = if peak > 0.0 {
                    ((peak - equity) / peak) * 100.0
                } else {
                    0.0
                };
                if drawdown > max_drawdown {
                    max_drawdown = drawdown;
                }
            }
            filled += take;
        }
        final_equities.push(equity);
        max_drawdowns.push(max_drawdown);
    }

    sort_ascending(&mut final_equities);
    sort_ascending(&mut max_drawdowns);
    let loss_count = final_equities
        .iter()
        .filter(|equity| **equity < initial_capital)
        .count();

    Ok(MonteCarloResult {
        iterations,
        block_size: effective_block,
        initial_capital,
        p05_equity: percentile(&final_equities, 0.05),
        p25_equity: percentile(&final_equities, 0.25),
        median_equity: percentile(&final_equities, 0.5),
        p75_equity: percentile(&final_equities, 0.75),
        p95_equity: percentile(&final_equities, 0.95),
        p95_max_drawdown_pct: percentile(&max_drawdowns, 0.95),
        prob_loss_pct: count(loss_count) / count(iterations) * 100.0,
        methodology: format!(
            "Seeded circular block-bootstrap ({iterations} paths, block={effective_block} bars) \
             preserving return volatility clustering."
        ),
    })
}

/// The reference's deterministic `mulberry32` PRNG, bit-for-bit.
///
/// Every operation is 32-bit wrapping arithmetic to mirror JavaScript's
/// `Math.imul`, `| 0`, and `>>>` conversions. The state is never signed here
/// because only the low 32 bits of each intermediate matter.
#[derive(Debug, Clone)]
struct Mulberry32 {
    /// Generator state.
    state: u32,
}

impl Mulberry32 {
    /// Seeds the generator; `seed` is used as an unsigned 32-bit value.
    const fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    /// Returns the next uniform value in `[0, 1)`.
    fn next_unit(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x6d2b_79f5);
        let a = self.state;
        let mut t = (a ^ (a >> 15)).wrapping_mul(a | 1);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(0x003d | t)) ^ t;
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }
}

/// The reference's nearest-rank percentile of an ascending-sorted slice.
fn percentile(sorted: &[f64], quantile: f64) -> f64 {
    debug_assert!(!sorted.is_empty(), "percentile needs at least one value");
    let index = floor_to_usize(count(sorted.len()) * quantile).min(sorted.len().saturating_sub(1));
    sorted[index]
}

/// Sorts ascending with `NaN` treated as equal, matching a JavaScript numeric
/// sort over the finite equities and drawdowns the simulator produces.
fn sort_ascending(values: &mut [f64]) {
    values.sort_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal));
}

/// Arithmetic mean of a non-empty sequence, or zero when it is empty.
fn mean(values: impl Iterator<Item = f64>) -> f64 {
    let mut total = 0.0_f64;
    let mut length = 0_usize;
    for value in values {
        total += value;
        length += 1;
    }
    total / count(length).max(1.0)
}

/// Bar count as an `f64`. Counts stay far below `2^53`, so the cast is exact.
#[allow(clippy::cast_precision_loss)]
fn count(value: usize) -> f64 {
    value as f64
}

/// `Math.floor(value)` as an index. Every caller passes a non-negative value
/// derived from a length, so the cast is in range.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn floor_to_usize(value: f64) -> usize {
    value.floor() as usize
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp, clippy::unwrap_used)]

    use super::{Mulberry32, percentile, walk_forward_splits};

    #[test]
    fn mulberry32_matches_javascript_vectors() {
        let mut rng = Mulberry32::new(1);
        let expected = [
            0.627_073_940_588_161_3,
            0.002_735_721_180_215_478,
            0.527_447_039_959_952_2,
            0.981_050_967_471_674_1,
        ];
        for value in expected {
            assert_eq!(rng.next_unit(), value);
        }

        let mut btc = Mulberry32::new(136_741);
        assert_eq!(btc.next_unit(), 0.663_103_646_598_756_3);
        assert_eq!(btc.next_unit(), 0.955_516_824_731_603_3);

        let mut spy = Mulberry32::new(135_741);
        assert_eq!(spy.next_unit(), 0.368_428_622_838_109_73);

        let mut maximal = Mulberry32::new(u32::MAX);
        assert_eq!(maximal.next_unit(), 0.896_422_614_110_633_7);
    }

    #[test]
    fn mulberry32_seeds_produce_different_streams() {
        let mut first = Mulberry32::new(1);
        let mut second = Mulberry32::new(2);
        assert_ne!(first.next_unit(), second.next_unit());
    }

    #[test]
    fn percentile_uses_the_reference_nearest_rank() {
        let values = [1.0, 2.0, 3.0, 4.0];
        assert_eq!(percentile(&values, 0.05), 1.0);
        assert_eq!(percentile(&values, 0.25), 2.0);
        assert_eq!(percentile(&values, 0.5), 3.0);
        assert_eq!(percentile(&values, 0.95), 4.0);
        assert_eq!(percentile(&values, 1.0), 4.0);
    }

    #[test]
    fn walk_forward_plan_is_chronological_and_disjoint_per_window() {
        for candle_count in [110_usize, 111, 500, 2_000, 3_000, 10_000] {
            let splits = walk_forward_splits(candle_count).unwrap();
            assert_eq!(splits.len(), 3);
            for split in &splits {
                assert_eq!(split.train_end, split.test_start);
                assert!(split.train_start < split.train_end);
                assert!(split.test_start < split.test_end);
                assert!(split.test_end <= candle_count);
            }
        }
    }

    #[test]
    fn walk_forward_plan_matches_the_frozen_datasets() {
        let btc = walk_forward_splits(3_000).unwrap();
        assert_eq!(
            btc.iter()
                .map(|split| (split.train_start, split.train_end, split.test_end))
                .collect::<Vec<_>>(),
            vec![(0, 960, 1_560), (720, 1_680, 2_280), (1_440, 2_400, 3_000)]
        );

        let spy = walk_forward_splits(2_000).unwrap();
        assert_eq!(
            spy.iter()
                .map(|split| (split.train_start, split.train_end, split.test_end))
                .collect::<Vec<_>>(),
            vec![(0, 640, 1_040), (480, 1_120, 1_520), (960, 1_600, 2_000)]
        );
    }

    #[test]
    fn walk_forward_plan_rejects_short_samples() {
        let error = walk_forward_splits(109).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Walk-forward validation requires at least 110 candles (got 109)."
        );
    }
}
