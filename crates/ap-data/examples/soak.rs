//! 24-hour market-data soak harness.
//!
//! This example subscribes to Hyperliquid's public `allMids`, `trades`, and
//! `l2Book` channels for BTC and ETH, counts normalized events for a configured
//! duration (24 hours by default), and writes a JSON summary. It uses no
//! credentials and places no orders.
//!
//! Run:
//! `ALGOPAL_SOAK_SECONDS=86400 cargo run -p ap-data --example soak`
//!
//! The default output is `%LOCALAPPDATA%\algopal\soak\soak-summary.json` on
//! Windows, or the system temp directory elsewhere. Override it with
//! `ALGOPAL_SOAK_OUT`.

// A manual harness: it prints by design, and a few pedantic style lints are
// noise in an example whose only job is to observe events for 24 hours.
#![allow(
    clippy::ignored_unit_patterns,
    clippy::map_unwrap_or,
    clippy::print_stdout,
    clippy::unnested_or_patterns
)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ap_data::hyperliquid::{HyperliquidWs, WsChannels};
use ap_data::{MarketDataSource, MarketEvent};
use serde_json::json;
use tokio::sync::{mpsc, watch};

/// Default soak duration: 24 hours.
const DEFAULT_DURATION_SECONDS: u64 = 86_400;

/// Summary log interval.
const LOG_INTERVAL: Duration = Duration::from_secs(60);

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let duration_seconds = std::env::var("ALGOPAL_SOAK_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_DURATION_SECONDS);
    let duration = Duration::from_secs(duration_seconds);
    let started_at = jiff::Timestamp::now();
    let started = Instant::now();

    let (sink, mut events) = mpsc::channel(8_192);
    let (stop, stop_rx) = watch::channel(false);
    let symbols = vec!["BTC/USD".to_owned(), "ETH/USD".to_owned()];
    let ws = HyperliquidWs::new().with_channels(WsChannels::defaults());
    let mut task = tokio::spawn(async move {
        ws.subscribe(&symbols, sink, stop_rx)
            .await
            .map_err(|error| error.to_string())
    });

    let mut ticks: u64 = 0;
    let mut trades: u64 = 0;
    let mut books: u64 = 0;
    let mut bars: u64 = 0;
    let mut health: u64 = 0;
    let mut other: u64 = 0;
    let mut ended_early: Option<String> = None;
    let mut log = tokio::time::interval(LOG_INTERVAL);

    loop {
        tokio::select! {
            _ = tokio::time::sleep(duration.saturating_sub(started.elapsed())) => break,
            _ = log.tick() => {
                let elapsed = started.elapsed().as_secs();
                eprintln!(
                    "soak {elapsed}s: ticks={ticks} trades={trades} books={books} bars={bars} health={health} other={other}"
                );
            }
            result = &mut task => {
                ended_early = Some(match result {
                    Ok(Ok(())) => "subscription returned".to_owned(),
                    Ok(Err(error)) => format!("subscription error: {error}"),
                    Err(error) => format!("task join error: {error}"),
                });
                break;
            }
            event = events.recv() => {
                match event {
                    Some(MarketEvent::Tick(_)) => ticks += 1,
                    Some(MarketEvent::Trade(_)) => trades += 1,
                    Some(MarketEvent::BookSnapshot(_)) | Some(MarketEvent::BookDelta(_)) => books += 1,
                    Some(MarketEvent::Bar(_)) => bars += 1,
                    Some(MarketEvent::FeedHealth(_)) => health += 1,
                    Some(_) => other += 1,
                    None => {
                        ended_early = Some("event channel closed".to_owned());
                        break;
                    }
                }
            }
        }
    }

    let _ = stop.send(true);
    if !task.is_finished() {
        let _ = task.await;
    }

    let elapsed_seconds = started.elapsed().as_secs();
    let summary = json!({
        "schema": "algopal.soak.v1",
        "startedAt": started_at.to_string(),
        "durationSecondsRequested": duration_seconds,
        "durationSecondsActual": elapsed_seconds,
        "symbols": ["BTC/USD", "ETH/USD"],
        "channels": ["allMids", "trades", "l2Book"],
        "events": {
            "ticks": ticks,
            "trades": trades,
            "bookEvents": books,
            "bars": bars,
            "feedHealth": health,
            "other": other
        },
        "completed": ended_early.is_none() && elapsed_seconds >= duration_seconds.saturating_sub(5),
        "endedEarly": ended_early
    });

    let output = std::env::var_os("ALGOPAL_SOAK_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(default_output_path);
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&output, serde_json::to_vec_pretty(&summary)?)?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    eprintln!("soak summary written to {}", output.display());
    Ok(())
}

/// Default summary path.
fn default_output_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("algopal")
        .join("soak")
        .join("soak-summary.json")
}
