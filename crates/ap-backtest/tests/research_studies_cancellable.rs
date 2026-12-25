//! Unit and contract tests for cancellable, parameterized walk-forward, CPCV,
//! and reality-check runs used by bounded MCP/IPC research studies (`D-204`).

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::unwrap_used,
    clippy::too_many_lines
)]

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ap_backtest::{
    AnalysisError, Annualization, BacktestError, CpcvConfig, CpcvError, RealityCheckError,
    StudyRequest, WalkForwardConfig, deflated_sharpe_ratio, deflated_sharpe_ratio_with_trials,
    run_cpcv_validation_cancellable, run_cpcv_validation_with, run_reality_check_cancellable,
    run_reality_check_with, run_walk_forward_validation_cancellable,
    run_walk_forward_validation_with, walk_forward_splits_for,
};
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_strategy::StrategyId;
use ap_testkit::DatasetFixtures;
use jiff::Timestamp;

const FROZEN_NOW: i64 = 1_767_225_600_000;

fn btc_study() -> (StudyRequest, Vec<Candle>, Annualization) {
    let loaded = DatasetFixtures::new().load("btc_1h").expect("load btc_1h");
    let request = StudyRequest {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: 4.0,
        slippage_bps: 3.0,
    };
    let annualization = Annualization::reference(Timeframe::H1);
    (request, loaded.candles, annualization)
}

#[test]
fn walk_forward_splits_for_custom_folds_are_chronological_and_non_overlapping() {
    let splits = walk_forward_splits_for(
        3_000,
        WalkForwardConfig {
            folds: 5,
            train_ratio: 0.7,
        },
    )
    .expect("5 folds at 0.7 train_ratio on 3000 bars");
    assert_eq!(splits.len(), 5);
    for (index, split) in splits.iter().enumerate() {
        assert_eq!(split.window_index, index + 1);
        assert_eq!(split.train_end, split.test_start);
        assert!(split.train_end - split.train_start >= 55);
        assert!(split.test_end - split.test_start >= 36);
        assert!(split.test_end <= 3_000);
        if index > 0 {
            assert_eq!(split.test_start, splits[index - 1].test_end);
        }
    }

    assert!(matches!(
        walk_forward_splits_for(
            3_000,
            WalkForwardConfig {
                folds: 1,
                train_ratio: 0.7,
            },
        ),
        Err(AnalysisError::InvalidWalkForwardConfig { field: "folds", .. })
    ));
    assert!(matches!(
        walk_forward_splits_for(
            3_000,
            WalkForwardConfig {
                folds: 13,
                train_ratio: 0.7,
            },
        ),
        Err(AnalysisError::InvalidWalkForwardConfig { field: "folds", .. })
    ));
    assert!(matches!(
        walk_forward_splits_for(
            3_000,
            WalkForwardConfig {
                folds: 5,
                train_ratio: 0.49,
            },
        ),
        Err(AnalysisError::InvalidWalkForwardConfig {
            field: "trainRatio",
            ..
        })
    ));
    assert!(matches!(
        walk_forward_splits_for(
            3_000,
            WalkForwardConfig {
                folds: 5,
                train_ratio: 0.86,
            },
        ),
        Err(AnalysisError::InvalidWalkForwardConfig {
            field: "trainRatio",
            ..
        })
    ));
    assert!(matches!(
        walk_forward_splits_for(
            120,
            WalkForwardConfig {
                folds: 5,
                train_ratio: 0.7,
            },
        ),
        Err(AnalysisError::InsufficientWalkForwardCandles { .. })
    ));
}

#[test]
fn walk_forward_cancellable_matches_reference_and_honours_cancel_and_deadline() {
    let (request, candles, annualization) = btc_study();
    let sample = &candles[..600];
    let now = Timestamp::from_millisecond(FROZEN_NOW).expect("timestamp");
    let never = AtomicBool::new(false);

    let reference = run_walk_forward_validation_with(
        &request,
        sample,
        ProviderId::Hyperliquid,
        now,
        &annualization,
    )
    .expect("reference wf");
    let cancellable = run_walk_forward_validation_cancellable(
        &request,
        sample,
        ProviderId::Hyperliquid,
        now,
        &annualization,
        None,
        &never,
        None,
    )
    .expect("cancellable wf");
    assert_eq!(reference, cancellable);

    let custom = run_walk_forward_validation_cancellable(
        &request,
        sample,
        ProviderId::Hyperliquid,
        now,
        &annualization,
        Some(WalkForwardConfig {
            folds: 5,
            train_ratio: 0.7,
        }),
        &never,
        None,
    )
    .expect("custom 5-fold wf");
    assert_eq!(custom.windows.len(), 5);

    let cancelled = AtomicBool::new(true);
    assert!(matches!(
        run_walk_forward_validation_cancellable(
            &request,
            sample,
            ProviderId::Hyperliquid,
            now,
            &annualization,
            Some(WalkForwardConfig {
                folds: 5,
                train_ratio: 0.7,
            }),
            &cancelled,
            None,
        ),
        Err(AnalysisError::Backtest(BacktestError::Cancelled))
    ));

    let expired = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    assert!(matches!(
        run_walk_forward_validation_cancellable(
            &request,
            sample,
            ProviderId::Hyperliquid,
            now,
            &annualization,
            Some(WalkForwardConfig {
                folds: 5,
                train_ratio: 0.7,
            }),
            &never,
            Some(expired),
        ),
        Err(AnalysisError::Backtest(BacktestError::TimedOut))
    ));
}

#[test]
fn dsr_with_trials_tightens_monotonically_and_never_deflates_below_grid() {
    let returns: Vec<f64> = (0..240)
        .map(|i| if i % 4 == 0 { -0.008 } else { 0.005 })
        .collect();
    let trial_sharpes = [0.02, 0.04, 0.07, 0.09, 0.12, 0.15, 0.18, 0.21, 0.25];

    let baseline = deflated_sharpe_ratio(&returns, &trial_sharpes).expect("baseline dsr");
    let under_reported =
        deflated_sharpe_ratio_with_trials(&returns, &trial_sharpes, 1).expect("under-reported dsr");
    assert_eq!(baseline, under_reported);
    assert_eq!(under_reported.trial_count, 9);

    let fifty = deflated_sharpe_ratio_with_trials(&returns, &trial_sharpes, 50).expect("50 trials");
    let million =
        deflated_sharpe_ratio_with_trials(&returns, &trial_sharpes, 1_000_000).expect("1M trials");
    assert_eq!(fifty.trial_count, 50);
    assert_eq!(million.trial_count, 1_000_000);
    assert!(fifty.expected_max_sharpe > baseline.expected_max_sharpe);
    assert!(million.expected_max_sharpe > fifty.expected_max_sharpe);
    assert!(fifty.dsr < baseline.dsr);
    assert!(million.dsr < fifty.dsr);
    assert!(million.dsr.is_finite());
}

#[test]
fn cpcv_cancellable_matches_reference_and_honours_cancel_and_deadline() {
    let (request, candles, annualization) = btc_study();
    let sample = &candles[..600];
    let now = Timestamp::from_millisecond(FROZEN_NOW).expect("timestamp");
    let never = AtomicBool::new(false);
    let config = CpcvConfig {
        groups: 4,
        test_groups: 1,
        purge_bars: 1,
        embargo_bars: 1,
    };

    let reference = run_cpcv_validation_with(
        &request,
        sample,
        ProviderId::Hyperliquid,
        now,
        &config,
        &annualization,
    )
    .expect("reference cpcv");
    let cancellable = run_cpcv_validation_cancellable(
        &request,
        sample,
        ProviderId::Hyperliquid,
        now,
        &config,
        &annualization,
        None,
        &never,
        None,
    )
    .expect("cancellable cpcv");
    assert_eq!(reference, cancellable);

    let inflated = run_cpcv_validation_cancellable(
        &request,
        sample,
        ProviderId::Hyperliquid,
        now,
        &config,
        &annualization,
        Some(100),
        &never,
        None,
    )
    .expect("cpcv with 100 reported trials");
    assert_eq!(inflated.trial_count, 100);
    assert!(inflated.expected_max_sharpe > reference.expected_max_sharpe);
    assert!(inflated.dsr <= reference.dsr);

    let cancelled = AtomicBool::new(true);
    assert!(matches!(
        run_cpcv_validation_cancellable(
            &request,
            sample,
            ProviderId::Hyperliquid,
            now,
            &config,
            &annualization,
            None,
            &cancelled,
            None,
        ),
        Err(CpcvError::Backtest(BacktestError::Cancelled))
    ));

    let expired = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    assert!(matches!(
        run_cpcv_validation_cancellable(
            &request,
            sample,
            ProviderId::Hyperliquid,
            now,
            &config,
            &annualization,
            None,
            &never,
            Some(expired),
        ),
        Err(CpcvError::Backtest(BacktestError::TimedOut))
    ));
}

#[test]
fn reality_check_cancellable_matches_reference_tightens_dsr_and_keeps_canonical_gates() {
    let (request, candles, annualization) = btc_study();
    let sample = &candles[..600];
    let now = Timestamp::from_millisecond(FROZEN_NOW).expect("timestamp");
    let never = AtomicBool::new(false);
    let config = CpcvConfig {
        groups: 4,
        test_groups: 1,
        purge_bars: 1,
        embargo_bars: 1,
    };

    let reference = run_reality_check_with(
        &request,
        sample,
        ProviderId::Hyperliquid,
        now,
        &config,
        &annualization,
    )
    .expect("reference reality check");
    let run = run_reality_check_cancellable(
        &request,
        sample,
        ProviderId::Hyperliquid,
        now,
        &config,
        &annualization,
        9,
        &[1.0, 2.0, 3.0],
        &never,
        None,
    )
    .expect("cancellable reality check");
    assert_eq!(reference, run.report);
    assert_eq!(run.grid_trial_count, 9);
    assert_eq!(run.cpcv_folds, 4);
    assert!(!run.canonical_multipliers_added);
    assert_eq!(run.requested_cost_stress.len(), 3);

    // Omitting 2x and 3x from cost_multipliers cannot bypass the canonical 2x/3x gates.
    let single_mult = run_reality_check_cancellable(
        &request,
        sample,
        ProviderId::Hyperliquid,
        now,
        &config,
        &annualization,
        9,
        &[1.0],
        &never,
        None,
    )
    .expect("single multiplier reality check");
    assert_eq!(single_mult.report.verdict, reference.verdict);
    assert_eq!(single_mult.report.checks, reference.checks);
    assert!(single_mult.canonical_multipliers_added);
    assert_eq!(single_mult.requested_cost_stress.len(), 1);
    assert_eq!(single_mult.requested_cost_stress[0].multiplier, 1.0);

    // Passing higher n_trials deflates DSR for the full research session.
    let many_trials = run_reality_check_cancellable(
        &request,
        sample,
        ProviderId::Hyperliquid,
        now,
        &config,
        &annualization,
        500,
        &[1.0, 2.0, 3.0, 5.0],
        &never,
        None,
    )
    .expect("500-trial reality check");
    assert_eq!(many_trials.report.assumptions.trial_count, 500);
    assert_eq!(many_trials.grid_trial_count, 9);
    assert_eq!(many_trials.requested_cost_stress.len(), 4);
    assert_eq!(many_trials.requested_cost_stress[3].multiplier, 5.0);
    assert!(!many_trials.canonical_multipliers_added);
    assert!(many_trials.report.dsr <= reference.dsr);

    // Validation errors on bad n_trials / cost_multipliers.
    assert!(matches!(
        run_reality_check_cancellable(
            &request,
            sample,
            ProviderId::Hyperliquid,
            now,
            &config,
            &annualization,
            0,
            &[1.0, 2.0, 3.0],
            &never,
            None,
        ),
        Err(RealityCheckError::InvalidInput {
            field: "nTrials",
            ..
        })
    ));
    assert!(matches!(
        run_reality_check_cancellable(
            &request,
            sample,
            ProviderId::Hyperliquid,
            now,
            &config,
            &annualization,
            9,
            &[],
            &never,
            None,
        ),
        Err(RealityCheckError::InvalidInput {
            field: "costMultipliers",
            ..
        })
    ));
    assert!(matches!(
        run_reality_check_cancellable(
            &request,
            sample,
            ProviderId::Hyperliquid,
            now,
            &config,
            &annualization,
            9,
            &[0.1],
            &never,
            None,
        ),
        Err(RealityCheckError::InvalidInput {
            field: "costMultipliers",
            ..
        })
    ));

    let cancelled = AtomicBool::new(true);
    assert!(matches!(
        run_reality_check_cancellable(
            &request,
            sample,
            ProviderId::Hyperliquid,
            now,
            &config,
            &annualization,
            9,
            &[1.0, 2.0, 3.0],
            &cancelled,
            None,
        ),
        Err(RealityCheckError::Cpcv(CpcvError::Backtest(
            BacktestError::Cancelled
        )))
    ));
}
