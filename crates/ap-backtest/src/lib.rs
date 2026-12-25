//! Research-only historical backtester: the exact port of
//! `lib/quant/backtest.ts`.
//!
//! [`run_historical_backtest`] replays the frozen candle series through one of
//! the 14 built-in strategies and returns the reference's `BacktestResult`
//! document: assumptions, the per-bar equity curve, the realized trade list,
//! and the full metric block.
//!
//! # Invariants
//!
//! - **No look-ahead.** A signal is evaluated only on the closed bar `i` and
//!   is queued for execution at bar `i + 1`'s open. The final bar is never
//!   evaluated; a still-open position is closed at the last close with
//!   [`ExitReason::EndOfData`].
//! - **Stop precedence.** The conservative intra-bar stop is checked *after*
//!   the pending fill, so a bar that gaps through the stop can enter and exit
//!   in the same bar. Its fill is `min(open, stop)` with slippage applied.
//! - **Long only, 1x.** Size is `min(risk budget / stop distance, 95% of cash /
//!   (fill * (1 + fee)))`, so the simulated account can never borrow.
//! - **Deterministic.** No wall clock, no randomness, no I/O. The caller
//!   supplies the generation instant, which is also the source of the
//!   `BT-<base36>` identifier and the `generatedAt` field.
//!
//! # Parity and corrected results
//!
//! [`run_historical_backtest`] and [`run_walk_forward_validation`] reproduce the
//! reference, golden fixtures included. Their `_with` forms take the market's own
//! [`Annualization`], which is what the CLI and the TUI use by default (AP-020).
//!
//! # Comparing with a paper run
//!
//! [`run_backtest_under`] replays a bot's bars under the conditions the bot had:
//! its window, and the bars it was there for. [`divergence`] compares the trades.
//!
//! # Numeric domain
//!
//! This crate is a *research* simulator: it produces a report and has no order,
//! ledger, or OMS path. Its arithmetic therefore uses `f64`, exactly like the
//! TypeScript reference, so the golden fixtures compare the same values. Money
//! that reaches an execution path uses `ap_core::{Price, Qty, Money}` instead;
//! nothing here can place, size, or route an order.

#![allow(clippy::suboptimal_flops)] // `mul_add` rounds once; the reference does not

pub mod cpcv;
pub use cpcv::{
    CpcvConfig, CpcvError, CpcvFold, CpcvRange, CpcvResult, CpcvSegmentResult, CpcvSplit,
    DEFAULT_CPCV_EMBARGO_BARS, DEFAULT_CPCV_GROUPS, DEFAULT_CPCV_PURGE_BARS,
    DEFAULT_CPCV_TEST_GROUPS, DsrResult, MAX_CPCV_FOLDS, MAX_PBO_COMBINATIONS, PboResult,
    cpcv_splits, cscv_pbo, deflated_sharpe_ratio, deflated_sharpe_ratio_with_trials,
    minimum_track_record_length, probabilistic_sharpe_ratio, run_cpcv_validation,
    run_cpcv_validation_cancellable, run_cpcv_validation_with,
};
pub mod divergence;
pub mod error;
pub mod margin;
pub mod metrics;
pub mod model;
pub mod reality_check;
pub mod research;
pub mod sim;
pub mod tearsheet;

pub use divergence::{Agreement, Divergence, Exit, Pair, RoundTrip, compare, round_trips};
pub use error::{BacktestError, MINIMUM_CANDLES};
pub use margin::{
    AccountMode, BacktestOutput, EntryRejectionReason, FundingCharge, LiquidationEvent,
    LiquidationTrigger, RejectedEntry, run_backtest_with_mode,
};
pub use metrics::Annualization;
pub use model::{
    BacktestAssumptions, BacktestMetrics, BacktestRequest, BacktestResult, BacktestTrade,
    EquityPoint, ExitReason, TradeSide,
};
pub use reality_check::{
    CostStressResult, REALITY_CHECK_DECAY_FAIL_BELOW, REALITY_CHECK_DECAY_MEASURABLE_ABOVE,
    REALITY_CHECK_DECAY_PASS_MIN, REALITY_CHECK_FEE_MULTIPLIERS, REALITY_CHECK_PBO_FAIL_MIN,
    REALITY_CHECK_PBO_PASS_MAX, REALITY_CHECK_SIGNIFICANCE_FAIL_BELOW,
    REALITY_CHECK_SIGNIFICANCE_PASS_MIN, RealityCheckAction, RealityCheckAssumptions,
    RealityCheckCheck, RealityCheckCheckCode, RealityCheckCheckStatus, RealityCheckError,
    RealityCheckEvidence, RealityCheckInput, RealityCheckReport, RealityCheckRun,
    RealityCheckVerdict, evaluate_reality_check, run_reality_check, run_reality_check_cancellable,
    run_reality_check_with,
};
pub use research::{
    AnalysisError, DEFAULT_MONTE_CARLO_BLOCK_SIZE, DEFAULT_MONTE_CARLO_ITERATIONS, GridParameters,
    MAX_WALK_FORWARD_FOLDS, MAX_WALK_FORWARD_TRAIN_RATIO, MIN_WALK_FORWARD_FOLDS,
    MIN_WALK_FORWARD_TRAIN_RATIO, MonteCarloResult, OBJECTIVE_NOTE, OptimizationResult,
    OptimizationTrial, StudyRequest, WalkForwardConfig, WalkForwardResult, WalkForwardSplit,
    WalkForwardVerdict, WalkForwardWindow, robust_score, run_block_bootstrap_monte_carlo,
    run_parameter_grid, run_walk_forward_validation, run_walk_forward_validation_cancellable,
    run_walk_forward_validation_with, walk_forward_splits, walk_forward_splits_for,
};
pub use sim::{
    LiveConditions, run_backtest_under, run_historical_backtest,
    run_historical_backtest_cancellable, run_historical_backtest_with,
};
pub use tearsheet::{
    MAX_SCATTER_TRADES, MAX_TABLE_ROWS, MAX_TEARSHEET_BYTES, RealityCheckSection, TearsheetExport,
    TearsheetInput, render_html, suggested_file_name, write_tearsheet,
};
