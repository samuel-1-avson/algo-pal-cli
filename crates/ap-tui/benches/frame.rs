//! Speed of drawing one frame at both supported terminal sizes (`V-06`).
//!
//! The frame is the fullest one the app has: the Markets workspace with 500 real
//! bars in the chart, the block clock, the market clock and a full strip of
//! frame times. One sample is one frame. `TestBackend` keeps the cells in
//! memory, so the time a terminal needs to show them is not included.
//! `examples/render_budget.rs` prints the same for four different screens.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;
use std::time::Duration;

use ap_api::CandlesResponse;
use ap_core::enums::{ProviderId, Timeframe};
use ap_testkit::DatasetFixtures;
use ap_tui::{Action, AppState, Viewport, Workspace, draw_frame, reduce};
use criterion::{Criterion, SamplingMode, Throughput, criterion_group, criterion_main};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

/// Bars the watchlist loads for a chart.
const MARKET_BARS: usize = 500;

fn full_screen(width: u16, height: u16) -> AppState {
    let dataset = DatasetFixtures::new()
        .load("btc_1h")
        .expect("the frozen BTC bars are there");
    let candles = dataset.candles[dataset.candles.len() - MARKET_BARS..].to_vec();
    let last = candles.last().unwrap().time;

    let mut state = AppState::new();
    state.set_viewport(Viewport::new(width, height));
    let mut actions = vec![
        Action::SelectWorkspace(Workspace::Markets),
        Action::CandlesLoaded(Box::new(CandlesResponse {
            symbol: dataset.symbol,
            timeframe: Timeframe::H1,
            venue: Some(ProviderId::Hyperliquid),
            candles,
        })),
        Action::SetMarketClock(last),
        Action::SetHeaderClock(true),
    ];
    actions
        .extend((0..120).map(|step| Action::FrameRendered(Duration::from_micros(600 + step * 7))));
    actions.push(Action::Tick);
    for action in actions {
        let _ = reduce(&mut state, action);
    }
    state
}

fn frames(c: &mut Criterion) {
    let mut group = c.benchmark_group("tui_frame");
    group
        .sampling_mode(SamplingMode::Flat)
        .measurement_time(Duration::from_nanos(1))
        .sample_size(3_000);
    for (width, height) in [(80, 24), (200, 60)] {
        let mut state = full_screen(width, height);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        draw_frame(&mut terminal, &state).unwrap();
        let screen = terminal.backend().to_string();
        assert!(screen.contains("BTC/USD"), "the chart is empty:\n{screen}");

        group
            .throughput(Throughput::Elements(u64::from(width) * u64::from(height)))
            .bench_function(format!("{width}x{height}"), |b| {
                b.iter(|| {
                    state.mark_dirty();
                    draw_frame(&mut terminal, black_box(&state)).unwrap();
                });
            });
    }
    group.finish();
}

criterion_group!(benches, frames);
criterion_main!(benches);
