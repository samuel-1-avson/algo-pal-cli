//! Combinatorial purged cross-validation and backtest-overfitting statistics.
//!
//! This module is additive to the frozen walk-forward implementation in
//! [`crate::research`]. It provides:
//!
//! - [`cpcv_splits`]: combinatorial train/test group splits with per-boundary
//!   purge and post-test embargo bars;
//! - [`run_cpcv_validation_with`]: a deterministic CPCV study over the same
//!   `StudyRequest` and 3x3 parameter grid as walk-forward;
//! - [`cscv_pbo`]: the Probability of Backtest Overfitting via combinatorially
//!   symmetric cross-validation;
//! - [`probabilistic_sharpe_ratio`], [`deflated_sharpe_ratio`] and
//!   [`minimum_track_record_length`]: the Bailey/López de Prado statistics.
//!
//! Statistical arithmetic is deterministic `f64`, matching the rest of the
//! research report layer; accounting inside the simulator remains
//! `rust_decimal`. All formulas and tie-breaking rules are documented on the
//! public functions so a golden fixture is reproducible on every platform.

// The statistics layer is deterministic f64 by design (D-020); sample counts
// and grind indices are bounded far below 2^53, so the pedantic cast lints do
// not identify a reachable precision loss here.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::needless_range_loop,
    clippy::too_many_lines
)]

use std::cmp::Ordering;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::error::{BacktestError, MINIMUM_CANDLES};
use crate::metrics::Annualization;
use crate::model::{BacktestRequest, BacktestResult};
use crate::research::{
    GridParameters, StudyRequest, WALK_FORWARD_RISK_PER_TRADE_PCT, WALK_FORWARD_STOP_LOSS_ATR_MULT,
    robust_score,
};
use crate::sim::run_historical_backtest_cancellable;

/// Default number of contiguous groups in CPCV.
pub const DEFAULT_CPCV_GROUPS: usize = 6;
/// Default number of test groups drawn per CPCV split.
pub const DEFAULT_CPCV_TEST_GROUPS: usize = 2;
/// Default purge bars removed on each side of a test group.
pub const DEFAULT_CPCV_PURGE_BARS: usize = 1;
/// Default embargo bars removed after the purge window.
pub const DEFAULT_CPCV_EMBARGO_BARS: usize = 1;
/// Most folds one study may have: 16 groups with 8 held out. Every fold replays
/// the whole parameter grid over its training bars.
pub const MAX_CPCV_FOLDS: usize = 12_870;
/// Most ways PBO may split its slices into two halves: 20 slices. All of them
/// are held in memory together, and 22 slices already have 705,432.
pub const MAX_PBO_COMBINATIONS: usize = 184_756;
/// Confidence level used for PSR and minimum track record length.
pub const DEFAULT_PSR_CONFIDENCE: f64 = 0.95;

/// Euler-Mascheroni constant used by the expected maximum Sharpe approximation.
const EULER_MASCHERONI: f64 = 0.577_215_664_901_532_9;

/// Failure modes of the CPCV and statistical-overfitting layer.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum CpcvError {
    /// A configuration value cannot describe a valid study.
    #[error("Invalid CPCV configuration ({field}): {message}")]
    InvalidConfig {
        /// Offending configuration field.
        field: &'static str,
        /// Why the value is invalid.
        message: String,
    },
    /// The candle series is too short for the requested splits.
    #[error("CPCV validation requires at least {minimum} candles (got {received}).")]
    InsufficientCandles {
        /// Number of candles supplied.
        received: usize,
        /// Minimum required for this configuration.
        minimum: usize,
    },
    /// Purge and embargo leave a fold too few bars to choose parameters from.
    #[error(
        "CPCV fold {path_index} ({}) has {} after a purge of {purge_bars} and an embargo of {embargo_bars} bars; every training range needs at least {minimum}. Use a smaller purge or embargo, fewer groups, or more history.",
        held_out(.test_groups),
        bars_left(*.training_bars)
    )]
    UnusableFold {
        /// One-based number of the first fold that cannot be trained.
        path_index: usize,
        /// One-based groups that fold holds out.
        test_groups: Vec<usize>,
        /// Bars in its shortest training range; zero when it has none.
        training_bars: usize,
        /// Bars every training range needs, warmup included.
        minimum: usize,
        /// Purge of the refused study.
        purge_bars: usize,
        /// Embargo of the refused study.
        embargo_bars: usize,
    },
    /// A performance matrix or return sample cannot be used.
    #[error("Invalid research statistic input ({context}): {reason}")]
    InvalidStatisticInput {
        /// Which input was rejected.
        context: &'static str,
        /// Why it was rejected.
        reason: String,
    },
    /// The underlying historical backtest rejected a request.
    #[error(transparent)]
    Backtest(#[from] BacktestError),
}

/// "group 3 held out" or "groups 2, 4 and 5 held out".
fn held_out(groups: &[usize]) -> String {
    let names: Vec<String> = groups.iter().map(ToString::to_string).collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => {
            format!("groups {} and {last} held out", rest.join(", "))
        }
        _ => format!("group {} held out", names.concat()),
    }
}

/// What is left to train on, in words.
fn bars_left(training_bars: usize) -> String {
    if training_bars == 0 {
        "0 training bars left".to_owned()
    } else {
        format!("a training range of only {training_bars} bars left")
    }
}

/// Configuration of a combinatorial purged cross-validation study.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpcvConfig {
    /// Number of contiguous base groups.
    pub groups: usize,
    /// Number of base groups placed in the test set per split.
    pub test_groups: usize,
    /// Bars excluded on both sides of every test group.
    pub purge_bars: usize,
    /// Additional bars excluded after each test group and its purge window.
    pub embargo_bars: usize,
}

impl Default for CpcvConfig {
    fn default() -> Self {
        Self {
            groups: DEFAULT_CPCV_GROUPS,
            test_groups: DEFAULT_CPCV_TEST_GROUPS,
            purge_bars: DEFAULT_CPCV_PURGE_BARS,
            embargo_bars: DEFAULT_CPCV_EMBARGO_BARS,
        }
    }
}

/// Half-open candle range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpcvRange {
    /// First bar index.
    pub start: usize,
    /// One past the last bar index.
    pub end: usize,
}

impl CpcvRange {
    /// Number of bars in the range.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Whether the range contains no bars.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.start >= self.end
    }
}

/// One CPCV split: which base groups are out of sample and which candle ranges
/// parameter selection may read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpcvSplit {
    /// One-based split number, in lexicographic test-group order.
    pub path_index: usize,
    /// One-based base group numbers in the test set.
    pub test_groups: Vec<usize>,
    /// Contiguous in-sample ranges after purging and embargoing.
    pub train_ranges: Vec<CpcvRange>,
    /// One range per test group.
    pub test_ranges: Vec<CpcvRange>,
}

/// Result of one out-of-sample test segment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpcvSegmentResult {
    /// Range replayed.
    pub range: CpcvRange,
    /// Return over the segment, in percent.
    pub total_return_pct: f64,
    /// Annualized Sharpe ratio.
    pub sharpe_ratio: f64,
    /// Maximum drawdown, in percent.
    pub max_drawdown_pct: f64,
    /// Closed trades in the segment.
    pub total_trades: usize,
}

/// One completed CPCV split.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpcvFold {
    /// One-based split number.
    pub path_index: usize,
    /// Base groups held out.
    pub test_groups: Vec<usize>,
    /// Ranges parameter selection was allowed to read.
    pub train_ranges: Vec<CpcvRange>,
    /// Ranges replayed out of sample.
    pub test_ranges: Vec<CpcvRange>,
    /// Parameters selected by the in-sample robust score.
    pub selected_params: GridParameters,
    /// Mean segment robust score on the training ranges.
    pub in_sample_score: f64,
    /// Bar-weighted mean in-sample Sharpe ratio.
    pub in_sample_sharpe: f64,
    /// Compounded out-of-sample return, in percent.
    pub out_of_sample_return_pct: f64,
    /// Bar-weighted mean out-of-sample Sharpe ratio.
    pub out_of_sample_sharpe: f64,
    /// Worst out-of-sample segment drawdown, in percent.
    pub out_of_sample_max_drawdown_pct: f64,
    /// Total out-of-sample trades.
    pub out_of_sample_trades: usize,
    /// Per-segment details.
    pub test_segments: Vec<CpcvSegmentResult>,
}

/// Probability of backtest overfitting from a trial x slice matrix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PboResult {
    /// Fraction of symmetric splits where the in-sample winner ranks at or
    /// below the out-of-sample median.
    pub pbo: f64,
    /// Number of in-sample/out-of-sample combinations evaluated.
    pub combinations: usize,
    /// Number of candidate trials (rows).
    pub trial_count: usize,
    /// Number of time slices (columns); always even for CSCV.
    pub slice_count: usize,
}

/// Sharpe-ratio overfitting statistics for one observed return path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DsrResult {
    /// Deflated Sharpe ratio: PSR against the expected maximum of all trials.
    pub dsr: f64,
    /// Unadjusted probabilistic Sharpe ratio against zero.
    pub psr: f64,
    /// Expected maximum per-period Sharpe ratio across the trial count.
    pub expected_max_sharpe: f64,
    /// Minimum track record length, in bars, or `None` when the observed
    /// Sharpe ratio does not exceed the deflated benchmark.
    pub min_track_record_length: Option<f64>,
    /// Number of return observations.
    pub observations: usize,
    /// Number of trials used for the deflation.
    pub trial_count: usize,
}

/// Complete combinatorial purged cross-validation report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpcvResult {
    /// Instrument symbol.
    pub symbol: String,
    /// Bar interval.
    pub timeframe: Timeframe,
    /// Strategy replayed.
    pub strategy_id: ap_strategy::StrategyId,
    /// Configuration used.
    pub config: CpcvConfig,
    /// Every combinatorial split, in lexicographic test-group order.
    pub folds: Vec<CpcvFold>,
    /// Number of candidate parameter combinations.
    pub trial_count: usize,
    /// Probability of backtest overfitting from the trial x group matrix.
    pub pbo: f64,
    /// Probabilistic Sharpe ratio of the out-of-sample path against zero.
    pub psr: f64,
    /// Deflated Sharpe ratio of the out-of-sample path.
    pub dsr: f64,
    /// Expected maximum per-period Sharpe across the candidate trials.
    pub expected_max_sharpe: f64,
    /// Minimum track record length in bars, if the observed Sharpe exceeds the
    /// deflated benchmark.
    pub min_track_record_length: Option<f64>,
    /// Bar-weighted mean in-sample Sharpe across folds.
    pub avg_in_sample_sharpe: f64,
    /// Bar-weighted mean out-of-sample Sharpe across folds.
    pub avg_out_of_sample_sharpe: f64,
    /// Compounded return of the concatenated out-of-sample path, in percent.
    pub combined_oos_return_pct: f64,
    /// Generation instant in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub generated_at: Timestamp,
}

/// Enumerates CPCV splits for `candle_count` bars.
///
/// Groups are contiguous and nearly equal (`i*n/groups .. (i+1)*n/groups`).
/// Every combination of `config.test_groups` groups is one split. For each test
/// group `[s, e)`, parameter selection may not read
/// `[s - purge, e + purge + embargo)`. Remaining bars form contiguous training
/// ranges. Every split has at least one, and each is at least
/// [`MINIMUM_CANDLES`] long because it is replayed from a cold start.
///
/// # Errors
///
/// Returns [`CpcvError::InvalidConfig`] for impossible group counts or more
/// than [`MAX_CPCV_FOLDS`] splits, [`CpcvError::InsufficientCandles`] when the
/// series cannot supply that many valid groups, and [`CpcvError::UnusableFold`]
/// when purge and embargo leave a split without a training range or with one
/// that is too short.
pub fn cpcv_splits(candle_count: usize, config: &CpcvConfig) -> Result<Vec<CpcvSplit>, CpcvError> {
    if config.groups < 2 {
        return Err(CpcvError::InvalidConfig {
            field: "groups",
            message: "at least two groups are required".to_owned(),
        });
    }
    if config.test_groups == 0 || config.test_groups >= config.groups {
        return Err(CpcvError::InvalidConfig {
            field: "testGroups",
            message: format!(
                "test groups must be between 1 and {} (got {})",
                config.groups - 1,
                config.test_groups
            ),
        });
    }
    let minimum = config.groups.saturating_mul(MINIMUM_CANDLES);
    if candle_count < minimum {
        return Err(CpcvError::InsufficientCandles {
            received: candle_count,
            minimum,
        });
    }
    let Some(fold_count) = combination_count(config.groups, config.test_groups, MAX_CPCV_FOLDS)
    else {
        return Err(CpcvError::InvalidConfig {
            field: "testGroups",
            message: format!(
                "holding out {} of {} groups makes more than {MAX_CPCV_FOLDS} folds",
                config.test_groups, config.groups
            ),
        });
    };

    let boundaries: Vec<usize> = (0..=config.groups)
        .map(|index| index * candle_count / config.groups)
        .collect();
    let groups: Vec<CpcvRange> = boundaries
        .windows(2)
        .map(|pair| CpcvRange {
            start: pair[0],
            end: pair[1],
        })
        .collect();

    let mut combinations_out = Vec::with_capacity(fold_count);
    let mut current = Vec::new();
    combinations(
        config.groups,
        config.test_groups,
        0,
        &mut current,
        &mut combinations_out,
    );

    let mut splits = Vec::with_capacity(combinations_out.len());
    for (offset, combination) in combinations_out.into_iter().enumerate() {
        let mut blocked = vec![false; candle_count];
        let mut test_ranges = Vec::with_capacity(combination.len());
        for &group_index in &combination {
            let group = groups[group_index];
            test_ranges.push(group);
            let blocked_start = group.start.saturating_sub(config.purge_bars);
            let blocked_end = group
                .end
                .saturating_add(config.purge_bars)
                .saturating_add(config.embargo_bars)
                .min(candle_count);
            for value in &mut blocked[blocked_start..blocked_end] {
                *value = true;
            }
        }
        let path_index = offset + 1;
        let test_groups: Vec<usize> = combination.into_iter().map(|index| index + 1).collect();
        let train_ranges = unblocked_ranges(&blocked);
        // A split without any range counts as zero bars, not as "no short range".
        let training_bars = train_ranges.iter().map(CpcvRange::len).min().unwrap_or(0);
        if training_bars < MINIMUM_CANDLES {
            return Err(CpcvError::UnusableFold {
                path_index,
                test_groups,
                training_bars,
                minimum: MINIMUM_CANDLES,
                purge_bars: config.purge_bars,
                embargo_bars: config.embargo_bars,
            });
        }
        splits.push(CpcvSplit {
            path_index,
            test_groups,
            train_ranges,
            test_ranges,
        });
    }
    Ok(splits)
}

/// How many ways there are to choose `choose` of `total`, or `None` when that
/// is more than `limit`.
///
/// Every step holds the exact count for one more chosen item, and those only
/// grow up to half of `total`, so the first one over the limit settles it.
fn combination_count(total: usize, choose: usize, limit: usize) -> Option<usize> {
    let choose = choose.min(total.checked_sub(choose)?);
    let mut count = 1_usize;
    for step in 0..choose {
        count = count.checked_mul(total - step)? / (step + 1);
        if count > limit {
            return None;
        }
    }
    Some(count)
}

fn combinations(
    total: usize,
    choose: usize,
    start: usize,
    current: &mut Vec<usize>,
    output: &mut Vec<Vec<usize>>,
) {
    if current.len() == choose {
        output.push(current.clone());
        return;
    }
    let remaining = choose - current.len();
    for index in start..=(total - remaining) {
        current.push(index);
        combinations(total, choose, index + 1, current, output);
        current.pop();
    }
}

fn unblocked_ranges(blocked: &[bool]) -> Vec<CpcvRange> {
    let mut ranges = Vec::new();
    let mut cursor = 0;
    while cursor < blocked.len() {
        if blocked[cursor] {
            cursor += 1;
            continue;
        }
        let start = cursor;
        while cursor < blocked.len() && !blocked[cursor] {
            cursor += 1;
        }
        ranges.push(CpcvRange { start, end: cursor });
    }
    ranges
}

/// Computes the Probability of Backtest Overfitting with CSCV.
///
/// `performance[trial][slice]` is the performance of one candidate on one time
/// slice. Rows must share an even number of slices (at least 2), and at least
/// one trial is required. For every combination of half the slices used as
/// in-sample, the trial with the greatest in-sample mean wins; its out-of-sample
/// rank is computed from ascending means (ties share their average rank). PBO
/// counts combinations where `rank / (trials + 1) <= 0.5`.
///
/// # Errors
///
/// Returns [`CpcvError::InvalidStatisticInput`] for a ragged, empty, odd-slice,
/// non-finite, or single-trial matrix, and for one whose slices have more than
/// [`MAX_PBO_COMBINATIONS`] halves.
pub fn cscv_pbo(performance: &[Vec<f64>]) -> Result<PboResult, CpcvError> {
    let trial_count = performance.len();
    if trial_count < 2 {
        return Err(CpcvError::InvalidStatisticInput {
            context: "performance matrix",
            reason: "at least two trials are required".to_owned(),
        });
    }
    let slice_count = performance[0].len();
    if slice_count < 2 || !slice_count.is_multiple_of(2) {
        return Err(CpcvError::InvalidStatisticInput {
            context: "performance matrix",
            reason: "slice count must be even and at least 2".to_owned(),
        });
    }
    let half = slice_count / 2;
    let Some(half_count) = combination_count(slice_count, half, MAX_PBO_COMBINATIONS) else {
        return Err(CpcvError::InvalidStatisticInput {
            context: "performance matrix",
            reason: format!(
                "{slice_count} slices have more than {MAX_PBO_COMBINATIONS} halves to compare"
            ),
        });
    };
    for row in performance {
        if row.len() != slice_count {
            return Err(CpcvError::InvalidStatisticInput {
                context: "performance matrix",
                reason: "all trial rows must have the same length".to_owned(),
            });
        }
        if row.iter().any(|value| !value.is_finite()) {
            return Err(CpcvError::InvalidStatisticInput {
                context: "performance matrix",
                reason: "performance values must be finite".to_owned(),
            });
        }
    }

    let mut in_sample_combinations = Vec::with_capacity(half_count);
    let mut current = Vec::new();
    combinations(
        slice_count,
        half,
        0,
        &mut current,
        &mut in_sample_combinations,
    );

    let mut overfit = 0_usize;
    for in_sample in &in_sample_combinations {
        let mut is_flag = vec![false; slice_count];
        for &index in in_sample {
            is_flag[index] = true;
        }
        let mut best_trial = 0_usize;
        let mut best_score = f64::NEG_INFINITY;
        for (trial, row) in performance.iter().enumerate() {
            let score = mean_selected(row, &is_flag, true);
            if score > best_score {
                best_score = score;
                best_trial = trial;
            }
        }

        let oos_scores: Vec<f64> = performance
            .iter()
            .map(|row| mean_selected(row, &is_flag, false))
            .collect();
        let chosen = oos_scores[best_trial];
        let mut lower = 0_usize;
        let mut equal_others = 0_usize;
        for (trial, &score) in oos_scores.iter().enumerate() {
            if trial == best_trial {
                continue;
            }
            match score.partial_cmp(&chosen).unwrap_or(Ordering::Equal) {
                Ordering::Less => lower += 1,
                Ordering::Equal => equal_others += 1,
                Ordering::Greater => {}
            }
        }
        let rank = 1.0 + lower as f64 + 0.5 * equal_others as f64;
        let relative = rank / (trial_count + 1) as f64;
        if relative <= 0.5 {
            overfit += 1;
        }
    }

    Ok(PboResult {
        pbo: overfit as f64 / in_sample_combinations.len() as f64,
        combinations: in_sample_combinations.len(),
        trial_count,
        slice_count,
    })
}

fn mean_selected(row: &[f64], is_in_sample: &[bool], invert: bool) -> f64 {
    let mut sum = 0.0;
    let mut count = 0_usize;
    for (index, &value) in row.iter().enumerate() {
        if is_in_sample[index] == invert {
            sum += value;
            count += 1;
        }
    }
    sum / count.max(1) as f64
}

/// Probabilistic Sharpe Ratio against `benchmark`.
///
/// Uses the Bailey/López de Prado normal approximation with raw kurtosis
/// (normal = 3):
///
/// `Phi((SR - SR*) * sqrt(N - 1) / sqrt(1 - skew*SR + (kurt-1)/4 * SR^2))`.
///
/// `sharpe` and `benchmark` are per-observation (not annualized), `observations`
/// is at least 2, and the denominator must be positive.
///
/// # Errors
///
/// Returns [`CpcvError::InvalidStatisticInput`] for non-finite inputs, fewer
/// than two observations, or a non-positive variance adjustment.
pub fn probabilistic_sharpe_ratio(
    sharpe: f64,
    benchmark: f64,
    observations: usize,
    skewness: f64,
    kurtosis: f64,
) -> Result<f64, CpcvError> {
    if observations < 2 {
        return Err(CpcvError::InvalidStatisticInput {
            context: "PSR",
            reason: "at least two observations are required".to_owned(),
        });
    }
    if ![sharpe, benchmark, skewness, kurtosis]
        .into_iter()
        .all(f64::is_finite)
    {
        return Err(CpcvError::InvalidStatisticInput {
            context: "PSR",
            reason: "Sharpe, benchmark, skewness and kurtosis must be finite".to_owned(),
        });
    }
    let variance_adjustment = 1.0 - skewness * sharpe + (kurtosis - 1.0) / 4.0 * sharpe * sharpe;
    if !variance_adjustment.is_finite() || variance_adjustment <= 0.0 {
        return Err(CpcvError::InvalidStatisticInput {
            context: "PSR",
            reason: "variance adjustment must be positive and finite".to_owned(),
        });
    }
    let z = (sharpe - benchmark) * ((observations - 1) as f64).sqrt() / variance_adjustment.sqrt();
    if z == 0.0 {
        return Ok(0.5);
    }
    Ok(normal_cdf(z))
}

/// Computes PSR, DSR, expected maximum Sharpe and minimum track record length
/// from one return series and the per-period Sharpe ratios of all trials.
///
/// Sharpe ratios are per-period (`mean / sample std`), skewness and kurtosis
/// are population central moments of the returns, and the trial variance is
/// the sample variance (`n - 1`) of `trial_sharpes`. The expected maximum uses
/// the Bailey/López de Prado approximation
/// `sqrt(var) * ((1-gamma)*Z^-1(1-1/N) + gamma*Z^-1(1-1/(N*e)))`.
///
/// # Errors
///
/// Returns [`CpcvError::InvalidStatisticInput`] when the return series has
/// fewer than two finite values or the trial-Sharpe list is empty or contains a
/// non-finite value.
pub fn deflated_sharpe_ratio(
    returns: &[f64],
    trial_sharpes: &[f64],
) -> Result<DsrResult, CpcvError> {
    if returns.len() < 2 {
        return Err(CpcvError::InvalidStatisticInput {
            context: "DSR returns",
            reason: "at least two returns are required".to_owned(),
        });
    }
    if returns.iter().any(|value| !value.is_finite()) {
        return Err(CpcvError::InvalidStatisticInput {
            context: "DSR returns",
            reason: "returns must be finite".to_owned(),
        });
    }
    if trial_sharpes.is_empty() {
        return Err(CpcvError::InvalidStatisticInput {
            context: "DSR trials",
            reason: "at least one trial Sharpe is required".to_owned(),
        });
    }
    if trial_sharpes.iter().any(|value| !value.is_finite()) {
        return Err(CpcvError::InvalidStatisticInput {
            context: "DSR trials",
            reason: "trial Sharpes must be finite".to_owned(),
        });
    }

    let (sharpe, skewness, kurtosis) = return_moments(returns);
    deflated_sharpe_ratio_core(
        returns.len(),
        sharpe,
        skewness,
        kurtosis,
        trial_sharpes,
        trial_sharpes.len(),
    )
}

/// [`deflated_sharpe_ratio`] with an explicit session-wide trial count (`D-204`).
///
/// The effective trial count is `max(trial_sharpes.len(), effective_trials)` so
/// callers can report a wider research session without deflating below the
/// empirical candidate grid evaluated inside CPCV. `effective_trials` must lie
/// in `1..=1_000_000` so `1 - 1 / (N * e)` stays well within IEEE-754 precision.
///
/// # Errors
///
/// Returns [`CpcvError::InvalidStatisticInput`] when the returns, trial
/// Sharpes, or `effective_trials` are invalid.
pub fn deflated_sharpe_ratio_with_trials(
    returns: &[f64],
    trial_sharpes: &[f64],
    effective_trials: usize,
) -> Result<DsrResult, CpcvError> {
    if effective_trials == 0 || effective_trials > 1_000_000 {
        return Err(CpcvError::InvalidStatisticInput {
            context: "DSR trials",
            reason: "effective trial count must be between 1 and 1_000_000".to_owned(),
        });
    }
    if returns.len() < 3 {
        return Err(CpcvError::InvalidStatisticInput {
            context: "DSR returns",
            reason: "at least three return observations are required".to_owned(),
        });
    }
    if returns.iter().any(|value| !value.is_finite()) {
        return Err(CpcvError::InvalidStatisticInput {
            context: "DSR returns",
            reason: "returns must be finite".to_owned(),
        });
    }
    if trial_sharpes.is_empty() {
        return Err(CpcvError::InvalidStatisticInput {
            context: "DSR trials",
            reason: "at least one trial Sharpe is required".to_owned(),
        });
    }
    if trial_sharpes.iter().any(|value| !value.is_finite()) {
        return Err(CpcvError::InvalidStatisticInput {
            context: "DSR trials",
            reason: "trial Sharpes must be finite".to_owned(),
        });
    }

    let (sharpe, skewness, kurtosis) = return_moments(returns);
    let effective = trial_sharpes.len().max(effective_trials);
    deflated_sharpe_ratio_core(
        returns.len(),
        sharpe,
        skewness,
        kurtosis,
        trial_sharpes,
        effective,
    )
}

fn deflated_sharpe_ratio_core(
    observations: usize,
    sharpe: f64,
    skewness: f64,
    kurtosis: f64,
    trial_sharpes: &[f64],
    trial_count: usize,
) -> Result<DsrResult, CpcvError> {
    let sample_count = trial_sharpes.len();
    let expected_max_sharpe = if sample_count > 1 && trial_count > 1 {
        let mean = trial_sharpes.iter().sum::<f64>() / sample_count as f64;
        let variance = trial_sharpes
            .iter()
            .map(|value| (value - mean).powi(2))
            .sum::<f64>()
            / (sample_count - 1) as f64;
        let standard_deviation = variance.max(0.0).sqrt();
        let gamma = EULER_MASCHERONI;
        let z_one = inverse_normal_cdf(1.0 - 1.0 / trial_count as f64);
        let z_two = inverse_normal_cdf(1.0 - 1.0 / (trial_count as f64 * std::f64::consts::E));
        standard_deviation * ((1.0 - gamma) * z_one + gamma * z_two)
    } else {
        0.0
    };

    let psr = probabilistic_sharpe_ratio(sharpe, 0.0, observations, skewness, kurtosis)?;
    let dsr = probabilistic_sharpe_ratio(
        sharpe,
        expected_max_sharpe,
        observations,
        skewness,
        kurtosis,
    )?;
    let min_track_record_length = minimum_track_record_length(
        sharpe,
        expected_max_sharpe,
        skewness,
        kurtosis,
        DEFAULT_PSR_CONFIDENCE,
    )?;

    Ok(DsrResult {
        dsr,
        psr,
        expected_max_sharpe,
        min_track_record_length,
        observations,
        trial_count,
    })
}

/// Per-period Sharpe ratio, population skewness and raw kurtosis (normal = 3).
fn return_moments(returns: &[f64]) -> (f64, f64, f64) {
    let count = returns.len() as f64;
    let mean = returns.iter().sum::<f64>() / count;
    let centered: Vec<f64> = returns.iter().map(|value| value - mean).collect();
    let m2 = centered.iter().map(|value| value * value).sum::<f64>() / count;
    let sample_variance = centered.iter().map(|value| value * value).sum::<f64>() / (count - 1.0);
    let standard_deviation = sample_variance.max(0.0).sqrt();
    let sharpe = if standard_deviation > 0.0 {
        mean / standard_deviation
    } else {
        0.0
    };
    let (skewness, kurtosis) = if m2 > 0.0 {
        let m3 = centered.iter().map(|value| value.powi(3)).sum::<f64>() / count;
        let m4 = centered.iter().map(|value| value.powi(4)).sum::<f64>() / count;
        (m3 / m2.powf(1.5), m4 / (m2 * m2))
    } else {
        (0.0, 3.0)
    };
    (sharpe, skewness, kurtosis)
}

fn normal_cdf(x: f64) -> f64 {
    0.5 * erfc(-x / std::f64::consts::SQRT_2)
}

fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let polynomial = 1.000_023_68
        + t * (0.374_091_96
            + t * (0.096_784_18
                + t * (-0.186_288_06
                    + t * (0.278_868_07
                        + t * (-1.135_203_98
                            + t * (1.488_515_87 + t * (-0.822_152_23 + t * 0.170_872_77)))))));
    let result = t * (-z * z - 1.265_512_23 + t * polynomial).exp();
    if x >= 0.0 { result } else { 2.0 - result }
}

fn inverse_normal_cdf(probability: f64) -> f64 {
    const A: [f64; 6] = [
        -3.969_683_028_665_376e1,
        2.209_460_984_245_205e2,
        -2.759_285_104_469_687e2,
        1.383_577_518_672_69e2,
        -3.066_479_806_614_716e1,
        2.506_628_277_459_239,
    ];
    const B: [f64; 5] = [
        -5.447_609_879_822_406e1,
        1.615_858_368_580_409e2,
        -1.556_989_798_598_866e2,
        6.680_131_188_771_972e1,
        -1.328_068_155_288_572e1,
    ];
    const C: [f64; 6] = [
        -7.784_894_002_430_293e-3,
        -3.223_964_580_411_365e-1,
        -2.400_758_277_161_838,
        -2.549_732_539_343_734,
        4.374_664_141_464_968,
        2.938_163_982_698_783,
    ];
    const D: [f64; 4] = [
        7.784_695_709_041_462e-3,
        3.224_671_290_700_398e-1,
        2.445_134_137_142_996,
        3.754_408_661_907_416,
    ];
    const LOW: f64 = 0.024_25;
    const HIGH: f64 = 1.0 - LOW;

    let mut x = if probability <= LOW {
        let q = (-2.0 * probability.ln()).sqrt();
        (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    } else if probability < HIGH {
        let q = probability - 0.5;
        let r = q * q;
        (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q
            / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
    } else {
        let q = (-2.0 * (1.0 - probability).ln()).sqrt();
        -(((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    };

    // One Halley refinement to bring the rational approximation to full f64
    // accuracy against our normal CDF.
    let error = normal_cdf(x) - probability;
    let u = error * (2.0 * std::f64::consts::PI).sqrt() * (0.5 * x * x).exp();
    x -= u / (1.0 + 0.5 * x * u);
    x
}

/// Minimum Track Record Length (`MinTRL`) in observations for a per-period
/// Sharpe ratio to exceed `benchmark` at one-sided `confidence`.
///
/// `MinTRL = 1 + (1 - skew*SR + (kurt-1)/4 * SR^2) * (Z^-1(confidence)/(SR-SR*))^2`.
/// Returns `None` when `sharpe <= benchmark`.
///
/// # Errors
///
/// Returns [`CpcvError::InvalidStatisticInput`] for invalid inputs.
pub fn minimum_track_record_length(
    sharpe: f64,
    benchmark: f64,
    skewness: f64,
    kurtosis: f64,
    confidence: f64,
) -> Result<Option<f64>, CpcvError> {
    if [sharpe, benchmark, skewness, kurtosis, confidence]
        .into_iter()
        .any(|value| !value.is_finite())
        || !(0.0 < confidence && confidence < 1.0)
    {
        return Err(CpcvError::InvalidStatisticInput {
            context: "MinTRL",
            reason: "inputs must be finite and confidence must lie in (0, 1)".to_owned(),
        });
    }
    if sharpe <= benchmark {
        return Ok(None);
    }
    let factor = 1.0 - skewness * sharpe + (kurtosis - 1.0) / 4.0 * sharpe * sharpe;
    if !factor.is_finite() || factor <= 0.0 {
        return Err(CpcvError::InvalidStatisticInput {
            context: "MinTRL",
            reason: "variance adjustment must be positive and finite".to_owned(),
        });
    }
    let z = inverse_normal_cdf(confidence);
    let delta = sharpe - benchmark;
    Ok(Some(1.0 + factor * (z / delta).powi(2)))
}

/// Runs a CPCV study using the reference's always-open annualization.
///
/// # Errors
///
/// Returns [`CpcvError`] for an invalid configuration, too little history, or a
/// backtest failure.
pub fn run_cpcv_validation(
    request: &StudyRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    config: &CpcvConfig,
) -> Result<CpcvResult, CpcvError> {
    let annualization = Annualization::reference(request.timeframe);
    run_cpcv_validation_with(
        request,
        candles,
        provider,
        generated_at,
        config,
        &annualization,
    )
}

/// Runs a CPCV study with an explicit annualization calendar.
///
/// Parameter selection uses the existing `robust_score` on each training range
/// (mean weighted by bars) over the same 3x3 grid as walk-forward. The returned
/// out-of-sample path selects, for each base group in chronological order, the
/// parameters chosen by the first split that held that group out. PBO is
/// computed from the full candidate x group Sharpe matrix; DSR is computed on
/// the concatenated out-of-sample path against the per-period Sharpe ratios of
/// every candidate over the full series.
///
/// # Errors
///
/// Returns [`CpcvError`] for an invalid configuration, too little history, or a
/// backtest failure.
pub fn run_cpcv_validation_with(
    request: &StudyRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    config: &CpcvConfig,
    annualization: &Annualization,
) -> Result<CpcvResult, CpcvError> {
    let never = AtomicBool::new(false);
    run_cpcv_validation_cancellable(
        request,
        candles,
        provider,
        generated_at,
        config,
        annualization,
        None,
        &never,
        None,
    )
}

/// [`run_cpcv_validation_with`] with optional session-wide trial count for DSR,
/// cooperative cancellation, and wall-clock deadline (`D-204`).
///
/// When `reported_trials` is `Some(n)`, DSR uses `max(grid.len(), n)` trials
/// (never deflating below the internal 9-candidate grid).
///
/// # Errors
///
/// Returns [`CpcvError`] for an invalid configuration, too little history,
/// invalid `reported_trials`, or a backtest failure (including
/// [`BacktestError::Cancelled`] and [`BacktestError::TimedOut`]).
#[allow(clippy::too_many_arguments)]
pub fn run_cpcv_validation_cancellable(
    request: &StudyRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    config: &CpcvConfig,
    annualization: &Annualization,
    reported_trials: Option<usize>,
    cancel: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<CpcvResult, CpcvError> {
    if !config.groups.is_multiple_of(2) {
        return Err(CpcvError::InvalidConfig {
            field: "groups",
            message: "PBO's CSCV requires an even number of groups".to_owned(),
        });
    }
    if let Some(n) = reported_trials
        && (n == 0 || n > 1_000_000)
    {
        return Err(CpcvError::InvalidStatisticInput {
            context: "DSR trials",
            reason: "reported trial count must be between 1 and 1_000_000".to_owned(),
        });
    }
    // PBO comes after the replays, so its limit is checked before them.
    if combination_count(config.groups, config.groups / 2, MAX_PBO_COMBINATIONS).is_none() {
        return Err(CpcvError::InvalidConfig {
            field: "groups",
            message: format!(
                "{} groups have more than {MAX_PBO_COMBINATIONS} halves for PBO to compare; use 20 or fewer",
                config.groups
            ),
        });
    }
    let splits = cpcv_splits(candles.len(), config)?;
    let grid = candidate_grid();
    let grid_trial_count = grid.len();
    let group_ranges: Vec<CpcvRange> = (0..config.groups)
        .map(|index| CpcvRange {
            start: index * candles.len() / config.groups,
            end: (index + 1) * candles.len() / config.groups,
        })
        .collect();

    // Precompute every candidate on every base group. These results are both
    // the PBO performance matrix and every fold's out-of-sample answer.
    let mut group_results: Vec<Vec<BacktestResult>> = Vec::with_capacity(grid_trial_count);
    for params in &grid {
        let mut row = Vec::with_capacity(config.groups);
        for range in &group_ranges {
            row.push(run_historical_backtest_cancellable(
                &trial_request(request, *params),
                &candles[range.start..range.end],
                provider,
                generated_at,
                annualization,
                cancel,
                deadline,
            )?);
        }
        group_results.push(row);
    }

    let performance: Vec<Vec<f64>> = group_results
        .iter()
        .map(|row| {
            row.iter()
                .map(|result| result.metrics.sharpe_ratio)
                .collect()
        })
        .collect();
    let pbo = cscv_pbo(&performance)?.pbo;

    let trial_sharpes: Vec<f64> = group_results
        .iter()
        .map(|row| sharpe_ratio(&concatenated_returns(row.iter())))
        .collect();

    let mut folds = Vec::with_capacity(splits.len());
    let mut in_sample_sharpe_sum = 0.0;
    let mut in_sample_weight = 0.0;
    let mut out_of_sample_sharpe_sum = 0.0;
    let mut out_of_sample_weight = 0.0;

    for split in &splits {
        let (selected_params, in_sample_score, in_sample_sharpe, selected_trial) =
            select_cpcv_parameters(
                request,
                candles,
                &split.train_ranges,
                provider,
                generated_at,
                annualization,
                &grid,
                cancel,
                deadline,
            )?;

        let mut compounded = 1.0;
        let mut test_sharpe_sum = 0.0;
        let mut test_weight = 0_usize;
        let mut max_drawdown_pct = 0.0_f64;
        let mut total_trades = 0_usize;
        let mut test_segments = Vec::with_capacity(split.test_ranges.len());
        for (position, range) in split.test_ranges.iter().enumerate() {
            let group_index = split.test_groups[position] - 1;
            let out_of_sample = &group_results[selected_trial][group_index];
            let metrics = &out_of_sample.metrics;
            compounded *= 1.0 + metrics.total_return_pct / 100.0;
            test_sharpe_sum += metrics.sharpe_ratio * range.len() as f64;
            test_weight += range.len();
            max_drawdown_pct = max_drawdown_pct.max(metrics.max_drawdown_pct);
            total_trades += metrics.total_trades;
            test_segments.push(CpcvSegmentResult {
                range: *range,
                total_return_pct: metrics.total_return_pct,
                sharpe_ratio: metrics.sharpe_ratio,
                max_drawdown_pct: metrics.max_drawdown_pct,
                total_trades: metrics.total_trades,
            });
        }

        let train_weight = split.train_ranges.iter().map(CpcvRange::len).sum::<usize>();
        let out_of_sample_sharpe = if test_weight > 0 {
            test_sharpe_sum / test_weight as f64
        } else {
            0.0
        };
        in_sample_sharpe_sum += in_sample_sharpe * train_weight as f64;
        in_sample_weight += train_weight as f64;
        out_of_sample_sharpe_sum += out_of_sample_sharpe * test_weight as f64;
        out_of_sample_weight += test_weight as f64;

        folds.push(CpcvFold {
            path_index: split.path_index,
            test_groups: split.test_groups.clone(),
            train_ranges: split.train_ranges.clone(),
            test_ranges: split.test_ranges.clone(),
            selected_params,
            in_sample_score,
            in_sample_sharpe,
            out_of_sample_return_pct: (compounded - 1.0) * 100.0,
            out_of_sample_sharpe,
            out_of_sample_max_drawdown_pct: max_drawdown_pct,
            out_of_sample_trades: total_trades,
            test_segments,
        });
    }

    // One non-overlapping chronological out-of-sample path: each base group is
    // replayed with the parameters selected by the first fold that held it out.
    let mut oos_returns = Vec::new();
    let mut combined_oos = 1.0;
    for group_index in 0..config.groups {
        let fold = folds
            .iter()
            .find(|fold| fold.test_groups.contains(&(group_index + 1)))
            .ok_or_else(|| CpcvError::InvalidStatisticInput {
                context: "CPCV path",
                reason: format!("no fold holds out group {}", group_index + 1),
            })?;
        let selected_trial = trial_index(&grid, fold.selected_params);
        let result = &group_results[selected_trial][group_index];
        combined_oos *= 1.0 + result.metrics.total_return_pct / 100.0;
        oos_returns.extend(bar_returns(result));
    }

    let stats = match reported_trials {
        Some(n) => deflated_sharpe_ratio_with_trials(&oos_returns, &trial_sharpes, n)?,
        None => deflated_sharpe_ratio(&oos_returns, &trial_sharpes)?,
    };
    Ok(CpcvResult {
        symbol: request.symbol.clone(),
        timeframe: request.timeframe,
        strategy_id: request.strategy_id,
        config: config.clone(),
        folds,
        trial_count: stats.trial_count,
        pbo,
        psr: stats.psr,
        dsr: stats.dsr,
        expected_max_sharpe: stats.expected_max_sharpe,
        min_track_record_length: stats.min_track_record_length,
        avg_in_sample_sharpe: if in_sample_weight > 0.0 {
            in_sample_sharpe_sum / in_sample_weight
        } else {
            0.0
        },
        avg_out_of_sample_sharpe: if out_of_sample_weight > 0.0 {
            out_of_sample_sharpe_sum / out_of_sample_weight
        } else {
            0.0
        },
        combined_oos_return_pct: (combined_oos - 1.0) * 100.0,
        generated_at,
    })
}

fn candidate_grid() -> Vec<GridParameters> {
    let mut grid = Vec::with_capacity(
        WALK_FORWARD_RISK_PER_TRADE_PCT.len() * WALK_FORWARD_STOP_LOSS_ATR_MULT.len(),
    );
    for risk_per_trade_pct in WALK_FORWARD_RISK_PER_TRADE_PCT {
        for stop_loss_atr_mult in WALK_FORWARD_STOP_LOSS_ATR_MULT {
            grid.push(GridParameters {
                risk_per_trade_pct,
                stop_loss_atr_mult,
            });
        }
    }
    grid
}

fn trial_index(grid: &[GridParameters], params: GridParameters) -> usize {
    grid.iter()
        .position(|candidate| *candidate == params)
        .unwrap_or(0)
}

#[allow(clippy::too_many_arguments)]
fn select_cpcv_parameters(
    request: &StudyRequest,
    candles: &[Candle],
    train_ranges: &[CpcvRange],
    provider: ProviderId,
    generated_at: Timestamp,
    annualization: &Annualization,
    grid: &[GridParameters],
    cancel: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<(GridParameters, f64, f64, usize), CpcvError> {
    let mut best: Option<(f64, GridParameters, f64, usize)> = None;
    for (index, params) in grid.iter().copied().enumerate() {
        let mut score_sum = 0.0;
        let mut sharpe_sum = 0.0;
        let mut weight = 0.0;
        for range in train_ranges {
            let result = run_historical_backtest_cancellable(
                &trial_request(request, params),
                &candles[range.start..range.end],
                provider,
                generated_at,
                annualization,
                cancel,
                deadline,
            )?;
            let range_weight = range.len() as f64;
            score_sum += robust_score(&result.metrics) * range_weight;
            sharpe_sum += result.metrics.sharpe_ratio * range_weight;
            weight += range_weight;
        }
        // Without training bars this is not a number, and nothing is chosen.
        let score = score_sum / weight;
        let sharpe = sharpe_sum / weight;
        if score.is_finite() && best.as_ref().is_none_or(|current| score > current.0) {
            best = Some((score, params, sharpe, index));
        }
    }
    best.map(|(score, params, sharpe, index)| (params, score, sharpe, index))
        .ok_or_else(|| CpcvError::InvalidStatisticInput {
            context: "CPCV training score",
            reason: "no candidate has a finite score on the training ranges".to_owned(),
        })
}

fn concatenated_returns<'a>(results: impl Iterator<Item = &'a BacktestResult>) -> Vec<f64> {
    results.flat_map(bar_returns).collect()
}

fn bar_returns(result: &BacktestResult) -> Vec<f64> {
    result
        .equity_curve
        .windows(2)
        .filter_map(|pair| {
            let previous = pair[0].equity;
            if previous > 0.0 && previous.is_finite() && pair[1].equity.is_finite() {
                Some((pair[1].equity - previous) / previous)
            } else {
                None
            }
        })
        .collect()
}

fn sharpe_ratio(returns: &[f64]) -> f64 {
    if returns.len() < 2 {
        return 0.0;
    }
    let count = returns.len() as f64;
    let mean = returns.iter().sum::<f64>() / count;
    let variance = returns
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / (count - 1.0);
    let standard_deviation = variance.max(0.0).sqrt();
    if standard_deviation > 0.0 {
        mean / standard_deviation
    } else {
        0.0
    }
}

fn trial_request(request: &StudyRequest, params: GridParameters) -> BacktestRequest {
    BacktestRequest {
        symbol: request.symbol.clone(),
        timeframe: request.timeframe,
        strategy_id: request.strategy_id,
        initial_capital: request.initial_capital,
        fee_bps: request.fee_bps,
        slippage_bps: request.slippage_bps,
        risk_per_trade_pct: params.risk_per_trade_pct,
        stop_loss_atr_mult: params.stop_loss_atr_mult,
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::float_cmp
    )]

    use super::*;
    use ap_core::{Price, Qty};

    #[test]
    fn shifted_test_purge_and_embargo_bars_do_not_change_selection() {
        let config = CpcvConfig {
            groups: 6,
            test_groups: 2,
            purge_bars: 2,
            embargo_bars: 1,
        };
        let candles = synthetic_candles(480);
        let split = cpcv_splits(candles.len(), &config).unwrap().remove(0);
        let request = StudyRequest {
            symbol: "TEST/USD".to_owned(),
            timeframe: Timeframe::H1,
            strategy_id: ap_strategy::StrategyId::EmaCrossover,
            initial_capital: 100_000.0,
            fee_bps: 4.0,
            slippage_bps: 3.0,
        };
        let annualization = Annualization::reference(Timeframe::H1);
        let grid = candidate_grid();
        let generated_at = Timestamp::from_millisecond(1_767_225_600_000).unwrap();
        let never = AtomicBool::new(false);
        let baseline = select_cpcv_parameters(
            &request,
            &candles,
            &split.train_ranges,
            ProviderId::Hyperliquid,
            generated_at,
            &annualization,
            &grid,
            &never,
            None,
        )
        .unwrap();

        let mut shifted = candles.clone();
        for test in &split.test_ranges {
            let blocked_start = test.start.saturating_sub(config.purge_bars);
            let blocked_end = test
                .end
                .saturating_add(config.purge_bars)
                .saturating_add(config.embargo_bars)
                .min(shifted.len());
            for (offset, candle) in shifted[blocked_start..blocked_end].iter_mut().enumerate() {
                let spike = 900.0 + offset as f64;
                candle.open = price(spike);
                candle.high = price(spike + 5.0);
                candle.low = price((spike - 5.0).max(1.0));
                candle.close = price(spike - 1.0);
            }
        }
        let changed = select_cpcv_parameters(
            &request,
            &shifted,
            &split.train_ranges,
            ProviderId::Hyperliquid,
            generated_at,
            &annualization,
            &grid,
            &never,
            None,
        )
        .unwrap();
        assert_eq!(baseline.0, changed.0);
        assert_eq!(baseline.1.to_bits(), changed.1.to_bits());
        assert_eq!(baseline.2.to_bits(), changed.2.to_bits());
    }

    #[test]
    fn no_parameters_are_chosen_without_training_bars() {
        let request = StudyRequest {
            symbol: "TEST/USD".to_owned(),
            timeframe: Timeframe::H1,
            strategy_id: ap_strategy::StrategyId::EmaCrossover,
            initial_capital: 100_000.0,
            fee_bps: 4.0,
            slippage_bps: 3.0,
        };
        let never = AtomicBool::new(false);
        let chosen = select_cpcv_parameters(
            &request,
            &synthetic_candles(480),
            &[],
            ProviderId::Hyperliquid,
            Timestamp::from_millisecond(1_767_225_600_000).unwrap(),
            &Annualization::reference(Timeframe::H1),
            &candidate_grid(),
            &never,
            None,
        );
        assert!(
            matches!(chosen, Err(CpcvError::InvalidStatisticInput { .. })),
            "chose {chosen:?} from nothing"
        );
    }

    fn synthetic_candles(count: usize) -> Vec<Candle> {
        let base_ms: i64 = 1_767_225_600_000;
        let mut candles = Vec::with_capacity(count);
        let mut previous = 100.0_f64;
        for index in 0..count {
            let wave = ((index % 37) as f64 - 18.0) * 0.35;
            let drift = index as f64 * 0.015;
            let close = 100.0 + drift + wave;
            let open = previous;
            let high = open.max(close) + 0.4;
            let low = (open.min(close) - 0.4).max(1.0);
            candles.push(Candle {
                time: Timestamp::from_millisecond(base_ms + index as i64 * 3_600_000).unwrap(),
                open: price(open),
                high: price(high),
                low: price(low),
                close: price(close),
                volume: "10".parse::<Qty>().unwrap(),
                trades: Some(1),
            });
            previous = close;
        }
        candles
    }

    fn price(value: f64) -> Price {
        format!("{value:.2}").parse().unwrap()
    }

    #[test]
    fn splits_enumerate_combinations_and_respect_purge_and_embargo() {
        let config = CpcvConfig {
            groups: 6,
            test_groups: 2,
            purge_bars: 2,
            embargo_bars: 1,
        };
        let splits = cpcv_splits(600, &config).unwrap();
        assert_eq!(splits.len(), 15);
        assert_eq!(splits[0].path_index, 1);
        assert_eq!(splits[0].test_groups, vec![1, 2]);
        assert_eq!(splits[14].test_groups, vec![5, 6]);

        for split in &splits {
            assert_eq!(split.test_ranges.len(), 2);
            for test in &split.test_ranges {
                let forbidden_start = test.start.saturating_sub(config.purge_bars);
                let forbidden_end = test.end + config.purge_bars + config.embargo_bars;
                for train in &split.train_ranges {
                    assert!(
                        train.end <= forbidden_start || train.start >= forbidden_end,
                        "training {train:?} leaks into forbidden band around test {test:?}"
                    );
                }
            }
            for train in &split.train_ranges {
                assert!(train.len() >= MINIMUM_CANDLES);
                assert!(!train.is_empty());
            }
        }
    }

    #[test]
    fn splits_reject_impossible_configs_and_short_history() {
        let mut config = CpcvConfig::default();
        config.test_groups = config.groups;
        assert!(matches!(
            cpcv_splits(600, &config),
            Err(CpcvError::InvalidConfig { .. })
        ));
        assert!(matches!(
            cpcv_splits(100, &CpcvConfig::default()),
            Err(CpcvError::InsufficientCandles { .. })
        ));
    }

    #[test]
    fn psr_is_half_at_zero_and_matches_normal_approximation() {
        let half = probabilistic_sharpe_ratio(0.0, 0.0, 100, 0.0, 3.0).unwrap();
        assert!((half - 0.5).abs() < 1e-12);
        let value = probabilistic_sharpe_ratio(0.2, 0.0, 100, 0.0, 3.0).unwrap();
        let z = 0.2 * 99.0_f64.sqrt() / (1.02_f64 * 2.0).sqrt();
        let expected = f64::midpoint(1.0, erf_approx(z));
        assert!((value - expected).abs() < 1e-6);
        assert!(value > 0.95);
    }

    #[test]
    fn dsr_penalizes_multiple_trials_and_reports_mintrl() {
        let returns: Vec<f64> = (0..240)
            .map(|index| 0.001 + if index % 2 == 0 { 0.004 } else { -0.004 })
            .collect();
        let trial_sharpes = [0.02, 0.04, 0.07, 0.09, 0.12, 0.15, 0.18, 0.21, 0.25];
        let result = deflated_sharpe_ratio(&returns, &trial_sharpes).unwrap();
        assert_eq!(result.observations, 240);
        assert_eq!(result.trial_count, 9);
        assert!(result.expected_max_sharpe > 0.0);
        assert!(result.psr > result.dsr);
        assert!(result.dsr > 0.0 && result.dsr < 1.0);
        assert!(
            result
                .min_track_record_length
                .is_some_and(|value| value > 1.0)
        );
    }

    #[test]
    fn pbo_of_dominant_trial_is_zero() {
        let matrix = vec![
            vec![1.0, 1.1, 1.2, 1.3, 1.4, 1.5],
            vec![0.1, 0.2, 0.1, 0.2, 0.1, 0.2],
            vec![0.0, 0.1, 0.0, 0.1, 0.0, 0.1],
        ];
        let result = cscv_pbo(&matrix).unwrap();
        assert!((result.pbo - 0.0).abs() < 1e-12);
        assert_eq!(result.combinations, 20);
        assert_eq!(result.slice_count, 6);
    }

    #[test]
    fn pbo_of_deterministic_noise_exceeds_half() {
        let matrix = deterministic_noise(24, 8, 1);
        let result = cscv_pbo(&matrix).unwrap();
        assert_eq!(result.trial_count, 24);
        assert_eq!(result.slice_count, 8);
        assert_eq!(result.combinations, 70);
        assert!(result.pbo > 0.5, "noise PBO was {}", result.pbo);
    }

    fn deterministic_noise(trials: usize, slices: usize, seed: u64) -> Vec<Vec<f64>> {
        let mut state = seed;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let bits = (state >> 11) as f64 / (1_u64 << 53) as f64;
            bits * 2.0 - 1.0
        };
        let mut matrix = vec![vec![0.0; slices]; trials];
        for row in &mut matrix {
            for cell in row {
                *cell = next();
            }
        }
        matrix
    }

    fn erf_approx(x: f64) -> f64 {
        let sign = if x < 0.0 { -1.0 } else { 1.0 };
        let x = x.abs();
        let t = 1.0 / (1.0 + 0.327_591_1 * x);
        let y = 1.0
            - (((((1.061_405_429 * t - 1.453_152_027) * t) + 1.421_413_741) * t - 0.284_496_736)
                * t
                + 0.254_829_592)
                * t
                * (-x * x).exp();
        sign * y
    }
}
