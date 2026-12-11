//! The locally built 1 s series outlives the session that built it (P5c-T06).
//!
//! No venue serves `S1`: the preview folds its own trade prints into one-second
//! buckets and appends every closed bar to the history store. This test walks
//! that path end to end — builder, writer, store — and reads the bars back
//! through the same client the chart uses for `:candles … --tf 1s`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp
)]

use std::path::{Path, PathBuf};

use ap_api::ApiClient;
use ap_core::enums::{ProviderId, Timeframe};
use ap_data::{MarketEvent, Trade};
use ap_tui::InProcessClient;
use ap_tui::live_s1::{LocalS1, S1Writer};
use ap_tui::workspaces::markets::latest_candles_query;
use ap_tui::{LiveFeedConfig, LiveVenue, spawn_live_feed};
use jiff::Timestamp;
use tokio::sync::{mpsc, watch};

/// A unique directory under the temp root, removed when the test ends.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ap-tui-{tag}-{}", std::process::id()));
        if path.exists() {
            std::fs::remove_dir_all(&path).expect("stale temp dir");
        }
        std::fs::create_dir_all(&path).expect("temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn instant(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).expect("timestamps")
}

fn trade(at_ms: i64, price: &str) -> Trade {
    Trade {
        symbol: "BTC/USD".to_owned(),
        venue: ProviderId::Hyperliquid,
        price: price.parse().expect("price"),
        qty: "1".parse().expect("qty"),
        side: None,
        trade_id: None,
        venue_time: Some(instant(at_ms)),
        received_at: instant(at_ms),
        sequence: None,
    }
}

#[test]
fn s1_bars_saved_by_the_preview_reload_on_the_next_session() {
    let dir = TempDir::new("s1-reload");
    let mut series = LocalS1::new();
    let writer = S1Writer::spawn(dir.path().to_path_buf(), None);

    // Three prints: the first opens the 10 s bucket, the second closes it and
    // opens the 11 s bucket, the third closes 11 s. The 12 s bucket stays open
    // — an unclosed bucket must never reach the store.
    let mut closed = Vec::new();
    for (at_ms, price) in [
        (1_766_000_000_500, "100"),
        (1_766_000_001_200, "101"),
        (1_766_000_002_400, "102"),
    ] {
        if let Some(bar) = series.on_trade(&trade(at_ms, price)).expect("fold") {
            closed.push(bar.clone());
            writer.enqueue(bar);
        }
    }
    assert_eq!(closed.len(), 2, "only bars whose boundary was crossed");
    writer.finish();

    let client = InProcessClient::new(dir.path().to_path_buf());
    let query = latest_candles_query(
        "BTC/USD",
        Timeframe::S1,
        120,
        None,
        instant(1_766_000_010_000),
    )
    .expect("query");
    let response = client.candles(&query).expect("stored 1 s bars reload");

    assert_eq!(response.timeframe, Timeframe::S1);
    assert_eq!(response.len(), 2);
    assert_eq!(
        response.candles[0].time.as_millisecond(),
        1_766_000_000_000,
        "the series starts on the second boundary, not at the first print"
    );
    assert_eq!(response.candles[0].close.to_string(), "100");
    assert_eq!(response.candles[1].time.as_millisecond(), 1_766_000_001_000);
    assert_eq!(response.candles[1].open.to_string(), "101");
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "hits the public Hyperliquid WebSocket"]
async fn the_live_pump_saves_one_second_bars_for_the_next_session() {
    let dir = TempDir::new("s1-live");
    let (tx, mut rx) = mpsc::channel(1024);
    let (stop_tx, stop_rx) = watch::channel(false);
    let feed = spawn_live_feed(
        LiveFeedConfig::for_venue(LiveVenue::Hyperliquid, vec!["BTC/USD".to_owned()])
            .with_s1_history(dir.path().to_path_buf()),
        tx,
        stop_rx,
    );

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut seen = 0_usize;
    while tokio::time::Instant::now() < deadline && seen < 3 {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if let Ok(Some(ap_tui::Action::LiveMarketEvent(event))) =
            tokio::time::timeout(left, rx.recv()).await
            && matches!(event.as_ref(), MarketEvent::Bar(bar) if bar.timeframe == Timeframe::S1)
        {
            seen += 1;
        }
    }
    assert!(seen >= 3, "the pump emitted only {seen} 1 s bars in 30 s");

    drop(stop_tx);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(15), feed).await;

    let client = InProcessClient::new(dir.path().to_path_buf());
    let now = Timestamp::now();
    let query = latest_candles_query("BTC/USD", Timeframe::S1, 600, None, now).expect("query");
    let response = client
        .candles(&query)
        .expect("the saved 1 s series reloads");
    assert_eq!(response.timeframe, Timeframe::S1);
    assert!(
        response.len() >= 3,
        "only {} saved 1 s bars survived the session",
        response.len()
    );
}
