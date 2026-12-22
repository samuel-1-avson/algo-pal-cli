//! Frame-budget probe for the Phase 4 gate.
//!
//! Run with `cargo run --release -p ap-tui --example render_budget`. It renders
//! 1,000 frames at 200×60 through `TestBackend`, which is slower than a real
//! terminal backend, for each of three frames, and prints one line per frame:
//!
//! - `default`: `AppState::new()`, the start screen (Research, three empty
//!   panes). This is the frame the first Phase 4 measurement used.
//! - `markets_loaded`: the five-pane Markets layout with the last 500 bars of
//!   the frozen `btc_1h` dataset (real Hyperliquid candles) in the watchlist
//!   and the full candle chart.
//! - `research_loaded`: Research with a real `ap_backtest` replay of
//!   `ema_crossover` over all 3,000 `btc_1h` bars in the report and the
//!   strategy definition in the lab.
//!
//! The data comes from `fixtures/datasets`, so the probe is reproducible on
//! any host; nothing is synthesized.

use std::hint::black_box;
use std::io::Write as _;
use std::time::Instant;

use ap_api::{ApiClient, CandlesResponse};
use ap_backtest::{BacktestRequest, run_historical_backtest};
use ap_core::enums::{ProviderId, Timeframe};
use ap_strategy::StrategyId;
use ap_testkit::DatasetFixtures;
use ap_tui::{Action, AppState, InProcessClient, Viewport, Workspace, draw_frame, reduce};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

const WIDTH: u16 = 200;
const HEIGHT: u16 = 60;
const SAMPLES: usize = 1_000;
/// Bars a watchlist `Enter` loads (`DEFAULT_CANDLE_LIMIT`).
const MARKET_BARS: usize = 500;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dataset = DatasetFixtures::new().load("btc_1h")?;
    let generated_at = dataset
        .candles
        .last()
        .map_or(Timestamp::UNIX_EPOCH, |candle| candle.time);

    let started = Instant::now();
    let default = fresh_state();
    let init_ms = started.elapsed().as_secs_f64() * 1_000.0;

    let mut markets = fresh_state();
    let _ = reduce(&mut markets, Action::SelectWorkspace(Workspace::Markets));
    let tail = dataset.candles.len().saturating_sub(MARKET_BARS);
    let _ = reduce(
        &mut markets,
        Action::CandlesLoaded(Box::new(CandlesResponse {
            symbol: dataset.symbol.clone(),
            timeframe: Timeframe::H1,
            venue: Some(ProviderId::Hyperliquid),
            candles: dataset.candles[tail..].to_vec(),
        })),
    );

    let mut research = fresh_state();
    let request = BacktestRequest {
        symbol: dataset.symbol.clone(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: 4.0,
        slippage_bps: 3.0,
        risk_per_trade_pct: 1.0,
        stop_loss_atr_mult: 2.0,
    };
    let result = run_historical_backtest(
        &request,
        &dataset.candles,
        ProviderId::Hyperliquid,
        generated_at,
    )?;
    let detail = InProcessClient::new(std::env::temp_dir().join("ap-tui-render-budget-none"))
        .strategy(StrategyId::EmaCrossover)?;
    let _ = reduce(&mut research, Action::StrategyLoaded(Box::new(detail)));
    let _ = reduce(
        &mut research,
        Action::BacktestFinished {
            result: Box::new(result),
            candles: [].into(),
        },
    );

    // Worst-case chrome: the loaded Markets frame plus the venue clock, the
    // three-row block-clock header, a full telemetry tape, and the labelled
    // rail (auto-expanded at 200 columns).
    let mut chrome = markets.clone();
    let _ = reduce(&mut chrome, Action::SetMarketClock(generated_at));
    let _ = reduce(&mut chrome, Action::SetHeaderClock(true));
    for micros in 0..120_u64 {
        let _ = reduce(
            &mut chrome,
            Action::FrameRendered(std::time::Duration::from_micros(600 + micros * 7)),
        );
    }
    let _ = reduce(&mut chrome, Action::Tick);

    let mut out = std::io::stdout();
    writeln!(out, "init_ms={init_ms:.3}")?;
    for (name, state) in [
        ("default", Box::new(default)),
        ("markets_loaded", Box::new(markets)),
        ("research_loaded", Box::new(research)),
        ("chrome_full", Box::new(chrome)),
    ] {
        let line = measure(name, *state)?;
        writeln!(out, "{line}")?;
    }
    Ok(())
}

/// A state sized to the reference 200×60 terminal.
fn fresh_state() -> AppState {
    let mut state = AppState::new();
    state.set_viewport(Viewport::new(WIDTH, HEIGHT));
    state
}

/// Renders `SAMPLES` frames of `state` and returns the timing summary.
#[allow(clippy::cast_precision_loss)]
fn measure(name: &str, mut state: AppState) -> Result<String, Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT))?;
    let panes = state.panes().len();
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

    Ok(format!(
        "frame={name} panes={panes} p50_ms={:.3} p99_ms={:.3} max_ms={:.3} mean_ms={:.3}",
        p50.as_secs_f64() * 1_000.0,
        p99.as_secs_f64() * 1_000.0,
        max.as_secs_f64() * 1_000.0,
        mean * 1_000.0,
    ))
}
