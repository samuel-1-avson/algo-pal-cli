//! REM-T17: the indicator snapshot is computed off the reducer thread.
//!
//! A candle load must return from `reduce` with the window stored and the maths
//! *not* done; the snapshot arrives later as [`Action::IndicatorsReady`], and a
//! result for a superseded request is dropped without touching the chart.
//!
//! Every completion here is driven by feeding that action back by hand — the
//! same action the shell's blocking worker sends — so staleness, ordering, and
//! the loading indicator are asserted deterministically. Nothing sleeps and
//! nothing waits on a thread.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_api::CandlesResponse;
use ap_core::enums::Timeframe;
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use ap_strategy::StrategyRegistry;
use ap_tui::reduce::{Effect, IndicatorsJob, run_indicators_job};
use ap_tui::{Action, AppState, ToastSeverity, reduce};
use jiff::Timestamp;

/// `2026-01-01T00:00:00Z`, the workspace's frozen test epoch.
const OPEN_MS: i64 = 1_767_225_600_000;
/// One hour in milliseconds.
const HOUR_MS: i64 = 3_600_000;

fn price(value: f64) -> Price {
    Price::try_from(format!("{value:.4}").as_str()).expect("test price")
}

fn qty(value: f64) -> Qty {
    Qty::try_from(format!("{value:.4}").as_str()).expect("test quantity")
}

/// An hourly BTC/USD window of `count` bars closing on a smooth wave, so every
/// indicator has something to compute and the strategies see real crossings.
fn window(count: usize) -> CandlesResponse {
    let candles = (0..count)
        .map(|index| {
            let phase = f64::from(u32::try_from(index).unwrap_or(0)) * 0.35;
            let close = 100.0 + 6.0 * phase.sin();
            let previous = 100.0 + 6.0 * (phase - 0.35).sin();
            Candle {
                time: Timestamp::from_millisecond(
                    OPEN_MS + i64::try_from(index).unwrap_or(0) * HOUR_MS,
                )
                .expect("test timestamp"),
                open: price(previous),
                high: price(close.max(previous) + 1.0),
                low: price(close.min(previous) - 1.0),
                close: price(close),
                volume: qty(100.0),
                trades: None,
            }
        })
        .collect();
    CandlesResponse {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        venue: None,
        candles,
    }
}

/// The single indicator job a candle load must dispatch.
fn dispatched(effects: &[Effect]) -> IndicatorsJob {
    assert_eq!(
        effects.len(),
        1,
        "a candle load dispatches exactly one job: {effects:?}"
    );
    match &effects[0] {
        Effect::Indicators(job) => (**job).clone(),
        other => panic!("expected an indicator job, got {other:?}"),
    }
}

/// Loads a window and returns the job the reducer dispatched for it.
fn load(state: &mut AppState, count: usize) -> IndicatorsJob {
    let effects = reduce(state, Action::CandlesLoaded(Box::new(window(count))));
    dispatched(&effects)
}

#[test]
fn the_reducer_stores_the_window_without_computing_the_snapshot() {
    let mut state = AppState::new();
    let status_before = state.status().message.clone();

    let job = load(&mut state, 4_000);

    assert_eq!(job.candles.len(), 4_000, "the job carries the whole window");
    assert_eq!(job.generation, 1, "the first request is generation 1");
    assert!(
        state.data().candles.is_some(),
        "the window is stored immediately"
    );
    assert!(
        state.data().indicators.is_none(),
        "the snapshot is not computed on the reducer thread"
    );
    assert!(
        state.data().strategy_accuracy.is_empty(),
        "the accuracy table is not computed on the reducer thread either"
    );
    assert_eq!(
        state.data().indicators_loading,
        Some(1),
        "the loading indicator names the job that owns it"
    );
    assert!(
        state.status().message.contains("computing 4000 bars"),
        "the loading indicator is visible: {:?}",
        state.status().message
    );
    assert_ne!(state.status().message, status_before);
}

#[test]
fn a_stale_completion_is_discarded_and_keeps_the_newer_loading_flag() {
    let mut state = AppState::new();

    // Generation 1 really computes — this is the answer a slow worker returns.
    let stale_job = load(&mut state, 2_000);
    let stale_answer = run_indicators_job(&stale_job);

    // Generation 2 supersedes it before that answer is delivered.
    let current_job = load(&mut state, 2_500);
    assert_eq!(current_job.generation, 2);
    assert_eq!(state.data().indicators_loading, Some(2));

    let effects = reduce(&mut state, stale_answer);
    assert!(effects.is_empty(), "a stale answer asks for no follow-up");
    assert!(
        state.data().indicators.is_none(),
        "a stale snapshot must not be installed"
    );
    assert_eq!(
        state.data().indicators_loading,
        Some(2),
        "the newer request still owns the loading indicator"
    );
    assert_eq!(
        state.toasts().len(),
        0,
        "a stale answer is dropped silently, not reported"
    );

    // The answer the chart is waiting for lands and installs.
    let _ = reduce(&mut state, run_indicators_job(&current_job));
    assert_eq!(
        state
            .data()
            .indicators
            .as_ref()
            .map(|snapshot| snapshot.rsi14.len()),
        Some(2_500),
        "the current window's snapshot is the one on screen"
    );
    assert_eq!(state.data().indicators_loading, None);
}

#[test]
fn a_current_completion_installs_the_snapshot_and_clears_the_indicator() {
    let mut state = AppState::new();
    let status_before = state.status().message.clone();

    let job = load(&mut state, 400);
    let _ = reduce(&mut state, run_indicators_job(&job));

    assert_eq!(
        state
            .data()
            .indicators
            .as_ref()
            .map(|snapshot| snapshot.rsi14.len()),
        Some(400),
        "the snapshot is aligned to the loaded window"
    );
    assert_eq!(
        state.data().strategy_accuracy.len(),
        StrategyRegistry::definitions().len(),
        "the strategies table is filled by the same answer"
    );
    assert_eq!(
        state.data().indicators_loading,
        None,
        "success clears the loading indicator"
    );
    assert_eq!(
        state.status().message,
        status_before,
        "the status line is put back, not left on 'computing'"
    );
    assert_eq!(state.toasts().len(), 0, "success is not an error");
}

#[test]
fn a_worker_failure_toasts_and_clears_the_indicator() {
    let mut state = AppState::new();
    let job = load(&mut state, 300);

    let _ = reduce(
        &mut state,
        Action::IndicatorsFailed {
            generation: job.generation,
            reason: "indicator worker stopped: task panicked".into(),
        },
    );

    assert_eq!(
        state.data().indicators_loading,
        None,
        "a dead worker must not leave the chart spinning"
    );
    assert!(
        state.data().indicators.is_none(),
        "there is no snapshot to show"
    );
    let visible = state.toasts().visible();
    assert_eq!(visible.len(), 1, "the failure is surfaced once");
    assert_eq!(visible[0].severity(), ToastSeverity::Error);
    assert!(
        visible[0].message().contains("Indicators failed"),
        "toast was {:?}",
        visible[0].message()
    );
    assert!(
        state.status().message.contains("indicators failed"),
        "the status line says so too: {:?}",
        state.status().message
    );
}

#[test]
fn a_failure_for_a_superseded_generation_is_ignored() {
    let mut state = AppState::new();
    let first = load(&mut state, 100);
    let second = load(&mut state, 120);

    let _ = reduce(
        &mut state,
        Action::IndicatorsFailed {
            generation: first.generation,
            reason: "a thread that was already replaced".into(),
        },
    );

    assert_eq!(
        state.data().indicators_loading,
        Some(second.generation),
        "the newer request still owns the loading indicator"
    );
    assert_eq!(
        state.toasts().len(),
        0,
        "a stale failure says nothing about the current window"
    );
}

#[test]
fn an_empty_window_still_clears_the_loading_indicator() {
    let mut state = AppState::new();
    let job = load(&mut state, 0);
    assert!(job.candles.is_empty());

    let _ = reduce(&mut state, run_indicators_job(&job));

    assert!(state.data().indicators.is_none(), "no bars, no snapshot");
    assert_eq!(
        state.data().indicators_loading,
        None,
        "nothing to compute is still a finished job"
    );
    assert_eq!(state.toasts().len(), 0);
}
