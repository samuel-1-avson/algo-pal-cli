//! Reality-Check verdict engine.
//!
//! Combines the CPCV/DSR research statistics with out-of-sample decay, the
//! minimum track record length, and a deterministic transaction-cost/slippage
//! stress sweep at 1x, 2x, and 3x the base cost model. The report records its
//! assumptions verbatim (trial count, CPCV configuration, base costs, and fee
//! multipliers) and emits a structured `PASS` / `WARN` / `FAIL` verdict with
//! reason codes for every criterion that did not pass.
//!
//! The engine is additive: it calls the frozen CPCV and historical backtest
//! entry points and never changes the backtest core. Statistical arithmetic is
//! deterministic `f64` (D-020).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::needless_range_loop,
    clippy::too_many_lines
)]

use std::sync::atomic::AtomicBool;
use std::time::Instant;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cpcv::{CpcvConfig, CpcvError, CpcvResult, run_cpcv_validation_cancellable};
use crate::error::BacktestError;
use crate::metrics::Annualization;
use crate::model::{BacktestRequest, BacktestResult};
use crate::research::{
    StudyRequest, WALK_FORWARD_RISK_PER_TRADE_PCT, WALK_FORWARD_STOP_LOSS_ATR_MULT,
};
use crate::sim::run_historical_backtest_cancellable;

/// Fee and slippage multipliers that every reality check must sweep.
pub const REALITY_CHECK_FEE_MULTIPLIERS: [f64; 3] = [1.0, 2.0, 3.0];

/// PBO at or below this value passes the overfitting check.
pub const REALITY_CHECK_PBO_PASS_MAX: f64 = 0.10;
/// PBO at or above this value fails the overfitting check.
pub const REALITY_CHECK_PBO_FAIL_MIN: f64 = 0.50;
/// Deflated/probabilistic Sharpe at or above this probability passes.
pub const REALITY_CHECK_SIGNIFICANCE_PASS_MIN: f64 = 0.95;
/// Significance probability below this value fails.
pub const REALITY_CHECK_SIGNIFICANCE_FAIL_BELOW: f64 = 0.90;
/// Out-of-sample/in-sample Sharpe decay at or above this ratio passes.
pub const REALITY_CHECK_DECAY_PASS_MIN: f64 = 0.50;
/// Decay below this ratio (with positive in-sample Sharpe) fails.
pub const REALITY_CHECK_DECAY_FAIL_BELOW: f64 = 0.25;
/// In-sample Sharpe at or below this value is too small to measure decay.
pub const REALITY_CHECK_DECAY_MEASURABLE_ABOVE: f64 = 0.05;

/// Failure modes of the reality-check layer.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum RealityCheckError {
    /// An explicit assumption or evidence field is missing or inconsistent.
    #[error("Invalid reality-check input ({field}): {message}")]
    InvalidInput {
        /// Offending field.
        field: &'static str,
        /// Why the value was rejected.
        message: String,
    },
    /// The underlying CPCV study rejected its configuration or data.
    #[error(transparent)]
    Cpcv(#[from] CpcvError),
    /// A historical replay failed while computing the cost stress sweep.
    #[error(transparent)]
    Backtest(#[from] BacktestError),
}

/// Structured verdict of a reality check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RealityCheckVerdict {
    /// Every criterion passed.
    Pass,
    /// No criterion failed, but at least one needs review.
    Warn,
    /// At least one core criterion failed; the strategy is rejected.
    Fail,
}

/// Suggested next step derived from the verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RealityCheckAction {
    /// Verdict was `PASS`.
    ProceedToPaper,
    /// Verdict was `WARN`; paper-only review is required.
    Review,
    /// Verdict was `FAIL`; do not advance the strategy.
    Reject,
}

/// One named criterion of the reality check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RealityCheckCheckCode {
    /// Probability of backtest overfitting.
    OverfittingPbo,
    /// Deflated Sharpe ratio against the trial count.
    DeflatedSharpe,
    /// Unadjusted probabilistic Sharpe ratio.
    ProbabilisticSharpe,
    /// Out-of-sample Sharpe retention relative to in-sample.
    OutOfSampleDecay,
    /// Observations against the minimum track record length.
    MinimumTrackRecordLength,
    /// Compounded out-of-sample return at base costs.
    CombinedOutOfSampleReturn,
    /// Return and Sharpe after doubling fees and slippage.
    CostStressDouble,
    /// Return and Sharpe after tripling fees and slippage.
    CostStressTriple,
}

/// Outcome of one criterion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RealityCheckCheckStatus {
    /// Criterion met.
    Pass,
    /// Criterion not met, but not a hard rejection.
    Warn,
    /// Core criterion failed; the verdict is `FAIL`.
    Fail,
}

/// One evaluated criterion with its measured value and threshold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealityCheckCheck {
    /// Stable reason code for this criterion.
    pub code: RealityCheckCheckCode,
    /// Criterion outcome.
    pub status: RealityCheckCheckStatus,
    /// Measured value. For the track-record check this is required bars, or
    /// `0` when the observed Sharpe did not exceed the deflated benchmark.
    pub value: f64,
    /// Threshold the measured value was compared with.
    pub threshold: f64,
    /// Deterministic human-readable explanation.
    pub message: String,
}

/// One point of the cost stress sweep.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostStressResult {
    /// Fee and slippage multiplier applied to the base cost model.
    pub multiplier: f64,
    /// Taker fee in basis points after multiplication.
    pub fee_bps: f64,
    /// Slippage in basis points after multiplication.
    pub slippage_bps: f64,
    /// Compounded out-of-sample return, in percent.
    pub total_return_pct: f64,
    /// Bar-weighted mean annualized out-of-sample Sharpe ratio.
    pub sharpe_ratio: f64,
    /// Worst out-of-sample segment drawdown, in percent.
    pub max_drawdown_pct: f64,
    /// Closed out-of-sample trades.
    pub total_trades: usize,
}

/// Mandatory statement of every assumption needed to reproduce the verdict.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealityCheckAssumptions {
    /// Number of candidate trials searched. Must equal the evidence's count.
    pub trial_count: usize,
    /// Fee and slippage multipliers actually swept; must be `[1.0, 2.0, 3.0]`.
    pub fee_multipliers: [f64; 3],
    /// CPCV configuration used for the out-of-sample path.
    pub cpcv: CpcvConfig,
    /// Base taker fee in basis points, before stress multipliers.
    pub base_fee_bps: f64,
    /// Base slippage in basis points, before stress multipliers.
    pub base_slippage_bps: f64,
}

/// Research statistics and stress results examined by the verdict engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealityCheckEvidence {
    /// Number of candidate trials searched.
    pub trial_count: usize,
    /// Probability of backtest overfitting, in `0..=1`.
    pub pbo: f64,
    /// Probabilistic Sharpe ratio, in `0..=1`.
    pub psr: f64,
    /// Deflated Sharpe ratio, in `0..=1`.
    pub dsr: f64,
    /// Bar-weighted mean in-sample Sharpe.
    pub avg_in_sample_sharpe: f64,
    /// Bar-weighted mean out-of-sample Sharpe.
    pub avg_out_of_sample_sharpe: f64,
    /// Compounded out-of-sample return at base costs, in percent.
    pub combined_oos_return_pct: f64,
    /// Number of out-of-sample return observations in the path.
    pub oos_observations: usize,
    /// Required track record length in bars, or `None` when the observed
    /// Sharpe does not exceed the deflated benchmark.
    pub min_track_record_length: Option<f64>,
    /// Cost stress sweep; must contain exactly 1x, 2x, and 3x entries.
    pub cost_stress: Vec<CostStressResult>,
}

/// Complete input of [`evaluate_reality_check`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealityCheckInput {
    /// Instrument symbol.
    pub symbol: String,
    /// Bar interval.
    pub timeframe: Timeframe,
    /// Strategy evaluated.
    pub strategy_id: ap_strategy::StrategyId,
    /// Explicit assumptions; none has a serde default.
    pub assumptions: RealityCheckAssumptions,
    /// Measured evidence.
    pub evidence: RealityCheckEvidence,
    /// Generation instant in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub generated_at: Timestamp,
}

/// Deterministic Reality-Check report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealityCheckReport {
    /// Instrument symbol.
    pub symbol: String,
    /// Bar interval.
    pub timeframe: Timeframe,
    /// Strategy evaluated.
    pub strategy_id: ap_strategy::StrategyId,
    /// Assumptions used, recorded verbatim.
    pub assumptions: RealityCheckAssumptions,
    /// Aggregate verdict.
    pub verdict: RealityCheckVerdict,
    /// Action derived from the verdict.
    pub suggested_action: RealityCheckAction,
    /// Deflated Sharpe ratio evidenced.
    pub dsr: f64,
    /// Probabilistic Sharpe ratio evidenced.
    pub psr: f64,
    /// Probability of backtest overfitting evidenced.
    pub pbo: f64,
    /// Bar-weighted mean in-sample Sharpe.
    pub avg_in_sample_sharpe: f64,
    /// Bar-weighted mean out-of-sample Sharpe.
    pub avg_out_of_sample_sharpe: f64,
    /// Out-of-sample/in-sample Sharpe ratio; zero when in-sample Sharpe is not
    /// measurable above [`REALITY_CHECK_DECAY_MEASURABLE_ABOVE`].
    pub oos_decay: f64,
    /// Compounded out-of-sample return at base costs, in percent.
    pub combined_oos_return_pct: f64,
    /// Number of out-of-sample return observations.
    pub oos_observations: usize,
    /// Required track record length in bars, if defined.
    pub min_track_record_length: Option<f64>,
    /// Full cost stress sweep, in multiplier order.
    pub cost_stress: Vec<CostStressResult>,
    /// Every evaluated criterion, in deterministic order.
    pub checks: Vec<RealityCheckCheck>,
    /// Codes of every criterion that warned or failed, in check order.
    pub reason_codes: Vec<RealityCheckCheckCode>,
    /// Generation instant in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub generated_at: Timestamp,
}

/// Evaluates a reality check from explicit assumptions and evidence.
///
/// # Errors
///
/// Returns [`RealityCheckError::InvalidInput`] when an assumption is missing or
/// inconsistent with the evidence, including a mismatched trial count, wrong
/// fee multipliers, negative costs, non-finite statistics, probabilities outside
/// `0..=1`, or an incomplete cost stress sweep.
pub fn evaluate_reality_check(
    input: &RealityCheckInput,
) -> Result<RealityCheckReport, RealityCheckError> {
    validate_reality_check(input)?;
    let evidence = &input.evidence;
    let oos_decay = decay_ratio(
        evidence.avg_in_sample_sharpe,
        evidence.avg_out_of_sample_sharpe,
    );
    let checks = vec![
        pbo_check(evidence.pbo),
        dsr_check(evidence.dsr, evidence.trial_count),
        psr_check(evidence.psr),
        decay_check(
            evidence.avg_in_sample_sharpe,
            evidence.avg_out_of_sample_sharpe,
            oos_decay,
        ),
        track_record_check(evidence.min_track_record_length, evidence.oos_observations),
        return_check(evidence.combined_oos_return_pct),
        cost_stress_check(
            &evidence.cost_stress[1],
            RealityCheckCheckCode::CostStressDouble,
            false,
        ),
        cost_stress_check(
            &evidence.cost_stress[2],
            RealityCheckCheckCode::CostStressTriple,
            true,
        ),
    ];

    let verdict = if checks
        .iter()
        .any(|check| check.status == RealityCheckCheckStatus::Fail)
    {
        RealityCheckVerdict::Fail
    } else if checks
        .iter()
        .any(|check| check.status == RealityCheckCheckStatus::Warn)
    {
        RealityCheckVerdict::Warn
    } else {
        RealityCheckVerdict::Pass
    };
    let suggested_action = match verdict {
        RealityCheckVerdict::Pass => RealityCheckAction::ProceedToPaper,
        RealityCheckVerdict::Warn => RealityCheckAction::Review,
        RealityCheckVerdict::Fail => RealityCheckAction::Reject,
    };
    let reason_codes = checks
        .iter()
        .filter(|check| check.status != RealityCheckCheckStatus::Pass)
        .map(|check| check.code)
        .collect();

    Ok(RealityCheckReport {
        symbol: input.symbol.clone(),
        timeframe: input.timeframe,
        strategy_id: input.strategy_id,
        assumptions: input.assumptions.clone(),
        verdict,
        suggested_action,
        dsr: evidence.dsr,
        psr: evidence.psr,
        pbo: evidence.pbo,
        avg_in_sample_sharpe: evidence.avg_in_sample_sharpe,
        avg_out_of_sample_sharpe: evidence.avg_out_of_sample_sharpe,
        oos_decay,
        combined_oos_return_pct: evidence.combined_oos_return_pct,
        oos_observations: evidence.oos_observations,
        min_track_record_length: evidence.min_track_record_length,
        cost_stress: evidence.cost_stress.clone(),
        checks,
        reason_codes,
        generated_at: input.generated_at,
    })
}

/// Runs the reference always-open annualization CPCV study and the reality
/// check cost stress sweep.
///
/// # Errors
///
/// Returns [`RealityCheckError`] for an invalid configuration, invalid base
/// costs, insufficient history, or any backtest failure.
pub fn run_reality_check(
    request: &StudyRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    config: &CpcvConfig,
) -> Result<RealityCheckReport, RealityCheckError> {
    let annualization = Annualization::reference(request.timeframe);
    run_reality_check_with(
        request,
        candles,
        provider,
        generated_at,
        config,
        &annualization,
    )
}

/// Output of [`run_reality_check_cancellable`]: the canonical verdict report
/// alongside the caller-requested cost-stress sweep and CPCV context (`D-204`).
#[derive(Debug, Clone, PartialEq)]
pub struct RealityCheckRun {
    /// Canonical reality-check verdict report (always evaluated against the
    /// canonical `[1.0, 2.0, 3.0]` fee/slippage gates).
    pub report: RealityCheckReport,
    /// Number of CPCV folds evaluated.
    pub cpcv_folds: usize,
    /// Size of the internal candidate grid evaluated during CPCV (`9`).
    pub grid_trial_count: usize,
    /// Bailey/López de Prado expected maximum Sharpe under the effective trial count.
    pub expected_max_sharpe: f64,
    /// Cost-stress results for the exact multipliers requested by the caller,
    /// in caller order.
    pub requested_cost_stress: Vec<CostStressResult>,
    /// True when the caller omitted one or more of `[1.0, 2.0, 3.0]` and the
    /// engine added them to enforce the canonical verdict gates.
    pub canonical_multipliers_added: bool,
}

/// [`run_reality_check`] with the market's own number of bars in a year.
///
/// # Errors
///
/// The same as [`run_reality_check`].
pub fn run_reality_check_with(
    request: &StudyRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    config: &CpcvConfig,
    annualization: &Annualization,
) -> Result<RealityCheckReport, RealityCheckError> {
    let never = AtomicBool::new(false);
    let run = run_reality_check_cancellable(
        request,
        candles,
        provider,
        generated_at,
        config,
        annualization,
        WALK_FORWARD_RISK_PER_TRADE_PCT.len() * WALK_FORWARD_STOP_LOSS_ATR_MULT.len(),
        &REALITY_CHECK_FEE_MULTIPLIERS,
        &never,
        None,
    )?;
    Ok(run.report)
}

/// [`run_reality_check_with`] with an explicit session-wide `n_trials` count
/// for DSR, custom `cost_multipliers`, cooperative cancellation, and a
/// wall-clock deadline (`D-204`).
///
/// Canonical `[1.0, 2.0, 3.0]` cost stress is always evaluated for the
/// eight-check verdict so omitting `2.0` or `3.0` cannot bypass the cost
/// survival gates. Any additional multipliers in `cost_multipliers` are
/// replayed over the same out-of-sample CPCV path and returned in
/// [`RealityCheckRun::requested_cost_stress`].
///
/// # Errors
///
/// Returns [`RealityCheckError`] when `n_trials` is outside `1..=1_000_000`,
/// `cost_multipliers` is empty, has more than 5 entries, or contains a
/// non-finite value outside `0.5..=10.0`, or when CPCV / a stressed replay /
/// cancellation / deadline triggers.
#[allow(clippy::too_many_arguments)]
pub fn run_reality_check_cancellable(
    request: &StudyRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    config: &CpcvConfig,
    annualization: &Annualization,
    n_trials: usize,
    cost_multipliers: &[f64],
    cancel: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<RealityCheckRun, RealityCheckError> {
    if !request.fee_bps.is_finite() || request.fee_bps < 0.0 {
        return Err(invalid(
            "baseFeeBps",
            "base fee must be finite and non-negative".to_owned(),
        ));
    }
    if !request.slippage_bps.is_finite() || request.slippage_bps < 0.0 {
        return Err(invalid(
            "baseSlippageBps",
            "base slippage must be finite and non-negative".to_owned(),
        ));
    }
    if n_trials == 0 || n_trials > 1_000_000 {
        return Err(invalid(
            "nTrials",
            "nTrials must be between 1 and 1_000_000".to_owned(),
        ));
    }
    if cost_multipliers.is_empty() || cost_multipliers.len() > 5 {
        return Err(invalid(
            "costMultipliers",
            "costMultipliers must contain between 1 and 5 multipliers".to_owned(),
        ));
    }
    if cost_multipliers
        .iter()
        .any(|multiplier| !multiplier.is_finite() || !(0.5..=10.0).contains(multiplier))
    {
        return Err(invalid(
            "costMultipliers",
            "each cost multiplier must be finite and between 0.5 and 10.0".to_owned(),
        ));
    }

    let cpcv = run_cpcv_validation_cancellable(
        request,
        candles,
        provider,
        generated_at,
        config,
        annualization,
        Some(n_trials),
        cancel,
        deadline,
    )?;

    let mut unique_multipliers: Vec<f64> = REALITY_CHECK_FEE_MULTIPLIERS.to_vec();
    for &multiplier in cost_multipliers {
        if !unique_multipliers
            .iter()
            .any(|existing| (*existing - multiplier).abs() <= 1e-9)
        {
            unique_multipliers.push(multiplier);
        }
    }
    let canonical_multipliers_added = REALITY_CHECK_FEE_MULTIPLIERS.iter().any(|canonical| {
        !cost_multipliers
            .iter()
            .any(|requested| (*requested - *canonical).abs() <= 1e-9)
    });

    let all_stress = run_cost_stress_multipliers(
        request,
        candles,
        provider,
        generated_at,
        &cpcv,
        annualization,
        &unique_multipliers,
        cancel,
        deadline,
    )?;
    let canonical_stress: Vec<CostStressResult> = REALITY_CHECK_FEE_MULTIPLIERS
        .iter()
        .filter_map(|canonical| {
            all_stress
                .iter()
                .find(|entry| (entry.multiplier - *canonical).abs() <= 1e-9)
                .cloned()
        })
        .collect();
    let requested_cost_stress: Vec<CostStressResult> = cost_multipliers
        .iter()
        .filter_map(|requested| {
            all_stress
                .iter()
                .find(|entry| (entry.multiplier - *requested).abs() <= 1e-9)
                .cloned()
        })
        .collect();

    let assumptions = RealityCheckAssumptions {
        trial_count: cpcv.trial_count,
        fee_multipliers: REALITY_CHECK_FEE_MULTIPLIERS,
        cpcv: cpcv.config.clone(),
        base_fee_bps: request.fee_bps,
        base_slippage_bps: request.slippage_bps,
    };
    let evidence = RealityCheckEvidence {
        trial_count: cpcv.trial_count,
        pbo: cpcv.pbo,
        psr: cpcv.psr,
        dsr: cpcv.dsr,
        avg_in_sample_sharpe: cpcv.avg_in_sample_sharpe,
        avg_out_of_sample_sharpe: cpcv.avg_out_of_sample_sharpe,
        combined_oos_return_pct: cpcv.combined_oos_return_pct,
        oos_observations: candles.len().saturating_sub(config.groups),
        min_track_record_length: cpcv.min_track_record_length,
        cost_stress: canonical_stress,
    };
    let input = RealityCheckInput {
        symbol: cpcv.symbol.clone(),
        timeframe: cpcv.timeframe,
        strategy_id: cpcv.strategy_id,
        assumptions,
        evidence,
        generated_at,
    };
    let report = evaluate_reality_check(&input)?;
    Ok(RealityCheckRun {
        report,
        cpcv_folds: cpcv.folds.len(),
        grid_trial_count: WALK_FORWARD_RISK_PER_TRADE_PCT.len()
            * WALK_FORWARD_STOP_LOSS_ATR_MULT.len(),
        expected_max_sharpe: cpcv.expected_max_sharpe,
        requested_cost_stress,
        canonical_multipliers_added,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_cost_stress_multipliers(
    request: &StudyRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    cpcv: &CpcvResult,
    annualization: &Annualization,
    multipliers: &[f64],
    cancel: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<Vec<CostStressResult>, RealityCheckError> {
    let groups = cpcv.config.groups;
    let mut results = Vec::with_capacity(multipliers.len());
    for &multiplier in multipliers {
        let fee_bps = request.fee_bps * multiplier;
        let slippage_bps = request.slippage_bps * multiplier;
        let mut compounded = 1.0_f64;
        let mut sharpe_sum = 0.0_f64;
        let mut weight = 0_usize;
        let mut max_drawdown_pct = 0.0_f64;
        let mut total_trades = 0_usize;
        for group_index in 0..groups {
            let fold = cpcv
                .folds
                .iter()
                .find(|fold| fold.test_groups.contains(&(group_index + 1)))
                .ok_or_else(|| {
                    invalid(
                        "folds",
                        "no CPCV fold holds out one of the base groups".to_owned(),
                    )
                })?;
            let params = fold.selected_params;
            let start = group_index * candles.len() / groups;
            let end = (group_index + 1) * candles.len() / groups;
            let trial = BacktestRequest {
                symbol: request.symbol.clone(),
                timeframe: request.timeframe,
                strategy_id: request.strategy_id,
                initial_capital: request.initial_capital,
                fee_bps,
                slippage_bps,
                risk_per_trade_pct: params.risk_per_trade_pct,
                stop_loss_atr_mult: params.stop_loss_atr_mult,
            };
            let result: BacktestResult = run_historical_backtest_cancellable(
                &trial,
                &candles[start..end],
                provider,
                generated_at,
                annualization,
                cancel,
                deadline,
            )?;
            let metrics = &result.metrics;
            compounded *= 1.0 + metrics.total_return_pct / 100.0;
            sharpe_sum += metrics.sharpe_ratio * (end - start) as f64;
            weight += end - start;
            max_drawdown_pct = max_drawdown_pct.max(metrics.max_drawdown_pct);
            total_trades += metrics.total_trades;
        }
        results.push(CostStressResult {
            multiplier,
            fee_bps,
            slippage_bps,
            total_return_pct: (compounded - 1.0) * 100.0,
            sharpe_ratio: if weight > 0 {
                sharpe_sum / weight as f64
            } else {
                0.0
            },
            max_drawdown_pct,
            total_trades,
        });
    }
    Ok(results)
}

fn validate_reality_check(input: &RealityCheckInput) -> Result<(), RealityCheckError> {
    let assumptions = &input.assumptions;
    let evidence = &input.evidence;
    if assumptions.trial_count == 0 {
        return Err(invalid(
            "trialCount",
            "trial count must be positive".to_owned(),
        ));
    }
    if evidence.trial_count != assumptions.trial_count {
        return Err(invalid(
            "trialCount",
            format!(
                "assumption trial count {} does not match evidence {}",
                assumptions.trial_count, evidence.trial_count
            ),
        ));
    }
    if !same_multipliers(assumptions.fee_multipliers, REALITY_CHECK_FEE_MULTIPLIERS) {
        return Err(invalid(
            "feeMultipliers",
            "fee multipliers must be exactly [1.0, 2.0, 3.0]".to_owned(),
        ));
    }
    if !assumptions.base_fee_bps.is_finite() || assumptions.base_fee_bps < 0.0 {
        return Err(invalid(
            "baseFeeBps",
            "base fee must be finite and non-negative".to_owned(),
        ));
    }
    if !assumptions.base_slippage_bps.is_finite() || assumptions.base_slippage_bps < 0.0 {
        return Err(invalid(
            "baseSlippageBps",
            "base slippage must be finite and non-negative".to_owned(),
        ));
    }
    if !evidence.pbo.is_finite() || !(0.0..=1.0).contains(&evidence.pbo) {
        return Err(invalid(
            "pbo",
            "PBO must be a finite probability".to_owned(),
        ));
    }
    if !evidence.psr.is_finite() || !(0.0..=1.0).contains(&evidence.psr) {
        return Err(invalid(
            "psr",
            "PSR must be a finite probability".to_owned(),
        ));
    }
    if !evidence.dsr.is_finite() || !(0.0..=1.0).contains(&evidence.dsr) {
        return Err(invalid(
            "dsr",
            "DSR must be a finite probability".to_owned(),
        ));
    }
    for (field, value) in [
        ("avgInSampleSharpe", evidence.avg_in_sample_sharpe),
        ("avgOutOfSampleSharpe", evidence.avg_out_of_sample_sharpe),
        ("combinedOosReturnPct", evidence.combined_oos_return_pct),
    ] {
        if !value.is_finite() {
            return Err(invalid(field, "value must be finite".to_owned()));
        }
    }
    if evidence.oos_observations == 0 {
        return Err(invalid(
            "oosObservations",
            "at least one out-of-sample observation is required".to_owned(),
        ));
    }
    if let Some(length) = evidence.min_track_record_length
        && (!length.is_finite() || length < 1.0)
    {
        return Err(invalid(
            "minTrackRecordLength",
            "minimum track record length must be finite and at least one bar".to_owned(),
        ));
    }
    if evidence.cost_stress.len() != REALITY_CHECK_FEE_MULTIPLIERS.len() {
        return Err(invalid(
            "costStress",
            "cost stress must contain exactly 1x, 2x, and 3x results".to_owned(),
        ));
    }
    for (index, stress) in evidence.cost_stress.iter().enumerate() {
        let multiplier = REALITY_CHECK_FEE_MULTIPLIERS[index];
        if !same_value(stress.multiplier, multiplier) {
            return Err(invalid(
                "costStress",
                format!(
                    "entry {index} multiplier {} must be {multiplier}",
                    stress.multiplier
                ),
            ));
        }
        let expected_fee = assumptions.base_fee_bps * multiplier;
        let expected_slippage = assumptions.base_slippage_bps * multiplier;
        if !same_value(stress.fee_bps, expected_fee) {
            return Err(invalid(
                "costStress",
                format!(
                    "entry {index} fee {} must equal base fee times multiplier ({expected_fee})",
                    stress.fee_bps
                ),
            ));
        }
        if !same_value(stress.slippage_bps, expected_slippage) {
            return Err(invalid(
                "costStress",
                format!(
                    "entry {index} slippage {} must equal base slippage times multiplier ({expected_slippage})",
                    stress.slippage_bps
                ),
            ));
        }
        if !stress.total_return_pct.is_finite()
            || !stress.sharpe_ratio.is_finite()
            || !stress.max_drawdown_pct.is_finite()
        {
            return Err(invalid(
                "costStress",
                format!("entry {index} contains a non-finite statistic"),
            ));
        }
    }
    Ok(())
}

fn pbo_check(pbo: f64) -> RealityCheckCheck {
    let (status, threshold, message) = if pbo <= REALITY_CHECK_PBO_PASS_MAX {
        (
            RealityCheckCheckStatus::Pass,
            REALITY_CHECK_PBO_PASS_MAX,
            format!("PBO {pbo:.4} is at or below {REALITY_CHECK_PBO_PASS_MAX:.2}"),
        )
    } else if pbo >= REALITY_CHECK_PBO_FAIL_MIN {
        (
            RealityCheckCheckStatus::Fail,
            REALITY_CHECK_PBO_FAIL_MIN,
            format!(
                "PBO {pbo:.4} is at or above the chance ceiling {REALITY_CHECK_PBO_FAIL_MIN:.2}"
            ),
        )
    } else {
        (
            RealityCheckCheckStatus::Warn,
            REALITY_CHECK_PBO_PASS_MAX,
            format!("PBO {pbo:.4} exceeds {REALITY_CHECK_PBO_PASS_MAX:.2}"),
        )
    };
    check(
        RealityCheckCheckCode::OverfittingPbo,
        status,
        pbo,
        threshold,
        message,
    )
}

fn dsr_check(dsr: f64, trial_count: usize) -> RealityCheckCheck {
    let (status, threshold, message) = if dsr >= REALITY_CHECK_SIGNIFICANCE_PASS_MIN {
        (
            RealityCheckCheckStatus::Pass,
            REALITY_CHECK_SIGNIFICANCE_PASS_MIN,
            format!(
                "DSR {dsr:.4} clears the {REALITY_CHECK_SIGNIFICANCE_PASS_MIN:.2} confidence bar"
            ),
        )
    } else if dsr < REALITY_CHECK_SIGNIFICANCE_FAIL_BELOW {
        (
            RealityCheckCheckStatus::Fail,
            REALITY_CHECK_SIGNIFICANCE_FAIL_BELOW,
            format!(
                "DSR {dsr:.4} is below {REALITY_CHECK_SIGNIFICANCE_FAIL_BELOW:.2} after deflating for {trial_count} trials"
            ),
        )
    } else {
        (
            RealityCheckCheckStatus::Warn,
            REALITY_CHECK_SIGNIFICANCE_PASS_MIN,
            format!(
                "DSR {dsr:.4} is below the {REALITY_CHECK_SIGNIFICANCE_PASS_MIN:.2} confidence bar"
            ),
        )
    };
    check(
        RealityCheckCheckCode::DeflatedSharpe,
        status,
        dsr,
        threshold,
        message,
    )
}

fn psr_check(psr: f64) -> RealityCheckCheck {
    if psr >= REALITY_CHECK_SIGNIFICANCE_PASS_MIN {
        check(
            RealityCheckCheckCode::ProbabilisticSharpe,
            RealityCheckCheckStatus::Pass,
            psr,
            REALITY_CHECK_SIGNIFICANCE_PASS_MIN,
            format!(
                "PSR {psr:.4} clears the {REALITY_CHECK_SIGNIFICANCE_PASS_MIN:.2} confidence bar"
            ),
        )
    } else {
        check(
            RealityCheckCheckCode::ProbabilisticSharpe,
            RealityCheckCheckStatus::Warn,
            psr,
            REALITY_CHECK_SIGNIFICANCE_PASS_MIN,
            format!(
                "unadjusted PSR {psr:.4} is below the {REALITY_CHECK_SIGNIFICANCE_PASS_MIN:.2} confidence bar"
            ),
        )
    }
}

fn decay_check(
    avg_in_sample_sharpe: f64,
    avg_out_of_sample_sharpe: f64,
    oos_decay: f64,
) -> RealityCheckCheck {
    let (status, threshold, message) = if avg_out_of_sample_sharpe <= 0.0 {
        (
            RealityCheckCheckStatus::Fail,
            0.0,
            format!(
                "out-of-sample Sharpe {avg_out_of_sample_sharpe:.4} is not positive after selection"
            ),
        )
    } else if avg_in_sample_sharpe <= REALITY_CHECK_DECAY_MEASURABLE_ABOVE {
        (
            RealityCheckCheckStatus::Warn,
            REALITY_CHECK_DECAY_MEASURABLE_ABOVE,
            format!(
                "in-sample Sharpe {avg_in_sample_sharpe:.4} is too small to measure out-of-sample decay"
            ),
        )
    } else if oos_decay < REALITY_CHECK_DECAY_FAIL_BELOW {
        (
            RealityCheckCheckStatus::Fail,
            REALITY_CHECK_DECAY_FAIL_BELOW,
            format!(
                "only {:.1}% of the in-sample Sharpe survives out of sample (below {:.0}%)",
                oos_decay * 100.0,
                REALITY_CHECK_DECAY_FAIL_BELOW * 100.0
            ),
        )
    } else if oos_decay < REALITY_CHECK_DECAY_PASS_MIN {
        (
            RealityCheckCheckStatus::Warn,
            REALITY_CHECK_DECAY_PASS_MIN,
            format!(
                "{:.1}% of the in-sample Sharpe survives out of sample (below {:.0}%)",
                oos_decay * 100.0,
                REALITY_CHECK_DECAY_PASS_MIN * 100.0
            ),
        )
    } else {
        (
            RealityCheckCheckStatus::Pass,
            REALITY_CHECK_DECAY_PASS_MIN,
            format!(
                "{:.1}% of the in-sample Sharpe survives out of sample",
                oos_decay * 100.0
            ),
        )
    };
    check(
        RealityCheckCheckCode::OutOfSampleDecay,
        status,
        oos_decay,
        threshold,
        message,
    )
}

fn track_record_check(
    min_track_record_length: Option<f64>,
    oos_observations: usize,
) -> RealityCheckCheck {
    let observations = oos_observations as f64;
    match min_track_record_length {
        Some(required) if required <= observations => check(
            RealityCheckCheckCode::MinimumTrackRecordLength,
            RealityCheckCheckStatus::Pass,
            required,
            observations,
            format!(
                "required track record {required:.1} bars fits within {oos_observations} out-of-sample observations"
            ),
        ),
        Some(required) => check(
            RealityCheckCheckCode::MinimumTrackRecordLength,
            RealityCheckCheckStatus::Warn,
            required,
            observations,
            format!(
                "required track record {required:.1} bars exceeds {oos_observations} out-of-sample observations"
            ),
        ),
        None => check(
            RealityCheckCheckCode::MinimumTrackRecordLength,
            RealityCheckCheckStatus::Warn,
            0.0,
            observations,
            format!(
                "observed Sharpe does not exceed the deflated benchmark within {oos_observations} observations"
            ),
        ),
    }
}

fn return_check(combined_oos_return_pct: f64) -> RealityCheckCheck {
    if combined_oos_return_pct > 0.0 {
        check(
            RealityCheckCheckCode::CombinedOutOfSampleReturn,
            RealityCheckCheckStatus::Pass,
            combined_oos_return_pct,
            0.0,
            format!(
                "compounded out-of-sample return {combined_oos_return_pct:.2}% is positive at base costs"
            ),
        )
    } else {
        check(
            RealityCheckCheckCode::CombinedOutOfSampleReturn,
            RealityCheckCheckStatus::Fail,
            combined_oos_return_pct,
            0.0,
            format!(
                "compounded out-of-sample return {combined_oos_return_pct:.2}% is not positive at base costs"
            ),
        )
    }
}

fn cost_stress_check(
    stress: &CostStressResult,
    code: RealityCheckCheckCode,
    triple: bool,
) -> RealityCheckCheck {
    let survives = stress.total_return_pct > 0.0 && stress.sharpe_ratio > 0.0;
    let label = if triple { "3x" } else { "2x" };
    if survives {
        check(
            code,
            RealityCheckCheckStatus::Pass,
            stress.total_return_pct,
            0.0,
            format!(
                "out-of-sample return {:+.2}% and Sharpe {:.3} stay positive at {label} fees+slippage",
                stress.total_return_pct, stress.sharpe_ratio
            ),
        )
    } else if triple {
        check(
            code,
            RealityCheckCheckStatus::Warn,
            stress.total_return_pct,
            0.0,
            format!(
                "edge breaks at {label} fees+slippage (return {:+.2}%, Sharpe {:.3})",
                stress.total_return_pct, stress.sharpe_ratio
            ),
        )
    } else {
        check(
            code,
            RealityCheckCheckStatus::Fail,
            stress.total_return_pct,
            0.0,
            format!(
                "edge breaks at {label} fees+slippage (return {:+.2}%, Sharpe {:.3})",
                stress.total_return_pct, stress.sharpe_ratio
            ),
        )
    }
}

fn check(
    code: RealityCheckCheckCode,
    status: RealityCheckCheckStatus,
    value: f64,
    threshold: f64,
    message: String,
) -> RealityCheckCheck {
    RealityCheckCheck {
        code,
        status,
        value,
        threshold,
        message,
    }
}

fn decay_ratio(avg_in_sample_sharpe: f64, avg_out_of_sample_sharpe: f64) -> f64 {
    if avg_in_sample_sharpe > REALITY_CHECK_DECAY_MEASURABLE_ABOVE {
        avg_out_of_sample_sharpe / avg_in_sample_sharpe
    } else {
        0.0
    }
}

fn same_multipliers(actual: [f64; 3], expected: [f64; 3]) -> bool {
    actual
        .iter()
        .zip(expected)
        .all(|(left, right)| same_value(*left, right))
}

fn same_value(left: f64, right: f64) -> bool {
    (left - right).abs() <= 1.0e-12 * left.abs().max(right.abs()).max(1.0)
}

fn invalid(field: &'static str, message: String) -> RealityCheckError {
    RealityCheckError::InvalidInput { field, message }
}
