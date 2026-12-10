//! Shared helpers for the `ap-tui` integration tests.
//!
//! Files that need them declare `mod common;`; unused helpers are allowed so
//! one module can serve every test binary.

#![allow(dead_code)]

use ap_api::CandlesResponse;
use ap_tui::reduce::run_indicators_job;
use ap_tui::{Action, AppState, Effect, reduce};

/// Reduces a candle load and settles the indicator job it dispatches.
///
/// Production runs [`Effect::Indicators`] on a `spawn_blocking` worker and
/// feeds the answer back through the result channel. Here the very same job
/// runs inline and its real action goes through `reduce`, so the test exercises
/// the single dispatch path without a thread and without a sleep.
pub fn load_candles(state: &mut AppState, candles: CandlesResponse) {
    for effect in reduce(state, Action::CandlesLoaded(Box::new(candles))) {
        settle(state, &effect);
    }
}

/// Runs one effect to completion the way the shell's blocking worker does.
///
/// Returns `false` for effects this helper does not settle: API calls belong to
/// `effects.rs`, which drives them through a fake client.
pub fn settle(state: &mut AppState, effect: &Effect) -> bool {
    match effect {
        Effect::Indicators(job) => {
            let _ = reduce(state, run_indicators_job(job));
            true
        }
        _ => false,
    }
}
