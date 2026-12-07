//! Frame-budget probe for the Phase 4 gate.
//!
//! Run with `cargo run -p ap-tui --example render_budget`. It renders 1,000
//! frames at 200×60 through `TestBackend`, which is slower than a real
//! terminal backend, and prints the p99 so the result is conservative.
//!
//! The state is deliberately the empty default: the gate measures the render
//! path and layout solver, not a live data feed. Populated-workspace snapshots
//! and parity tests cover content correctness separately.

use std::hint::black_box;
use std::io::Write as _;
use std::time::Instant;

use ap_tui::{AppState, Viewport, draw_frame};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

const WIDTH: u16 = 200;
const HEIGHT: u16 = 60;
const SAMPLES: usize = 1_000;

#[allow(clippy::cast_precision_loss)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let started = Instant::now();
    let mut state = AppState::new();
    state.set_viewport(Viewport::new(WIDTH, HEIGHT));
    let init = started.elapsed();

    let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT))?;
    let mut samples = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        state.mark_dirty();
        let frame_started = Instant::now();
        draw_frame(&mut terminal, black_box(&state))?;
        samples.push(frame_started.elapsed());
    }
    samples.sort_unstable();
    let p50 = samples[SAMPLES / 2];
    let p99 = samples[(SAMPLES * 99) / 100];
    let max = samples[SAMPLES - 1];
    let mean = samples
        .iter()
        .map(std::time::Duration::as_secs_f64)
        .sum::<f64>()
        / SAMPLES as f64;

    writeln!(
        std::io::stdout(),
        "init_ms={:.3} p50_ms={:.3} p99_ms={:.3} max_ms={:.3} mean_ms={:.3}",
        init.as_secs_f64() * 1_000.0,
        p50.as_secs_f64() * 1_000.0,
        p99.as_secs_f64() * 1_000.0,
        max.as_secs_f64() * 1_000.0,
        mean * 1_000.0,
    )?;
    Ok(())
}
