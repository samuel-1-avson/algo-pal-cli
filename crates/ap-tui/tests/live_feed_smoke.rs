//! Live WebSocket smoke test: drives the real `--live` feed into the reducer and
//! checks that closed bars reach the chart series.
//!
//! Ignored by default because it needs the network and runs for
//! [`DEFAULT_WAIT_SECS`] seconds. Run it with:
//!
//! ```text
//! cargo nextest run -p ap-tui --test live_feed_smoke --run-ignored only
//! ```
//!
//! `LIVE_PROBE_SECS` overrides the wait; a run shorter than one full minute of
//! the feed's interval cannot see a bar close.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::print_stdout)]

mod common;

use std::time::Duration;

use ap_api::CandlesResponse;
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use ap_tui::{Action, AppState, LiveFeedConfig, LiveVenue, Workspace, reduce, spawn_live_feed};
use jiff::Timestamp;
use tokio::sync::{mpsc, watch};

/// How long the feed runs: long enough for two closed 1m bars plus connect time.
const DEFAULT_WAIT_SECS: u64 = 150;

fn price(value: f64) -> Price {
    Price::try_from(format!("{value:.2}").as_str()).expect("test price")
}

/// Three closed minutes of history, the series the chart opens on.
fn seed() -> CandlesResponse {
    let now = Timestamp::now();
    let mut candles = Vec::new();
    for step in 0..3_i64 {
        let open = 47_800.0 + f64::from(u8::try_from(step).unwrap()) * 4.0;
        candles.push(Candle {
            time: now
                .checked_sub(jiff::SignedDuration::from_secs((3 - step) * 60))
                .unwrap(),
            open: price(open),
            high: price(open + 9.0),
            low: price(open - 7.0),
            close: price(open + 3.0),
            volume: Qty::try_from("1.25").unwrap(),
            trades: Some(4),
        });
    }
    CandlesResponse {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::M1,
        venue: Some(ProviderId::Hyperliquid),
        candles,
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "hits the Hyperliquid WebSocket and runs for 150s"]
async fn the_live_feed_closes_bars_into_the_chart() {
    let wait_secs: u64 = std::env::var("LIVE_PROBE_SECS")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(DEFAULT_WAIT_SECS);

    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    common::load_candles(&mut state, seed());

    let (tx, mut rx) = mpsc::channel(256);
    let (stop_tx, stop_rx) = watch::channel(false);
    let _feed = spawn_live_feed(
        LiveFeedConfig::for_venue(LiveVenue::Hyperliquid, vec!["BTC/USD".to_owned()]),
        tx,
        stop_rx,
    );

    let before = state
        .data()
        .candles
        .as_ref()
        .map_or(0, CandlesResponse::len);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs);
    let mut ticks = 0_usize;
    let mut trades = 0_usize;
    let mut bars = 0_usize;
    let mut others = 0_usize;
    while tokio::time::Instant::now() < deadline {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Some(action)) => {
                let label = format!("{action:?}");
                let effects = reduce(&mut state, action);
                for effect in &effects {
                    common::settle(&mut state, effect);
                }
                if label.starts_with("LiveMarketEvent") {
                    if label.contains("Bar") {
                        bars += 1;
                    } else if label.contains("Tick") {
                        ticks += 1;
                    } else if label.contains("Trade") {
                        trades += 1;
                    } else {
                        others += 1;
                    }
                }
                if label.starts_with("Notify") || label.starts_with("SetFeedHealth") {
                    println!("  action: {}", label.chars().take(160).collect::<String>());
                }
            }
            Ok(None) => {
                println!("  action channel closed");
                break;
            }
            Err(_) => break,
        }
    }
    let _ = stop_tx.send(true);

    let response = state.data().candles.as_ref().expect("series");
    println!("  events: ticks={ticks} trades={trades} bars={bars} other={others}");
    println!(
        "  series: {} bars before -> {} after, venue field {:?}, tf {:?}",
        before,
        response.candles.len(),
        response.venue,
        response.timeframe
    );
    if let (Some(first), Some(last)) = (response.candles.first(), response.candles.last()) {
        println!("  first bar {:?} close {:?}", first.time, first.close);
        println!("  last  bar {:?} close {:?}", last.time, last.close);
    }
    assert!(
        bars > 0,
        "the live feed closed no bar in {wait_secs}s: the chart cannot advance"
    );
    assert!(
        response.candles.len() > before,
        "no closed bar reached the chart series"
    );
}
