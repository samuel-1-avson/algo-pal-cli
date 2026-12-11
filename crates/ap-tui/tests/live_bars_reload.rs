//! The venue's candle frames outlive the session that streamed them (D-088).
//!
//! The live feed subscribes a candle channel for the session's symbols only —
//! in practice BTC/USD, ETH/USD and SOL/USD — and now appends every closed bar
//! to the same history store the chart reads. This walks the writer and reads
//! the bars back through the chart's own query, and pins the other half of the
//! contract: a symbol the feed never subscribed has nothing to reload.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp
)]

use std::path::{Path, PathBuf};

use ap_api::ApiClient;
use ap_core::enums::{ProviderId, Timeframe};
use ap_data::Bar;
use ap_tui::InProcessClient;
use ap_tui::live_s1::S1Writer;
use ap_tui::workspaces::markets::latest_candles_query;
use jiff::Timestamp;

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

fn bar(symbol: &str, open_ms: i64, price: &str) -> Bar {
    Bar {
        symbol: symbol.to_owned(),
        venue: ProviderId::Hyperliquid,
        timeframe: Timeframe::M1,
        open_time: instant(open_ms),
        open: price.parse().expect("open"),
        high: price.parse().expect("high"),
        low: price.parse().expect("low"),
        close: price.parse().expect("close"),
        volume: "1".parse().expect("volume"),
        trades: None,
        received_at: instant(open_ms),
    }
}

#[test]
fn venue_bars_saved_by_the_live_feed_reload_on_the_next_session() {
    let dir = TempDir::new("live-bars-reload");
    let writer = S1Writer::spawn_for(dir.path().to_path_buf(), None, "Live venue bars");

    writer.enqueue(bar("BTC/USD", 1_766_000_000_000, "100"));
    writer.enqueue(bar("ETH/USD", 1_766_000_000_000, "10"));
    writer.finish();

    let client = InProcessClient::new(dir.path().to_path_buf());
    let now = instant(1_766_000_060_000);
    for (symbol, expected) in [("BTC/USD", "100"), ("ETH/USD", "10")] {
        let query = latest_candles_query(symbol, Timeframe::M1, 10, None, now).expect("query");
        let response = client.candles(&query).expect("stored venue bars reload");
        assert_eq!(response.len(), 1, "{symbol} lost its bar");
        assert_eq!(response.candles[0].close.to_string(), expected);
    }

    // No subscription, no bars: the tape's other symbols cannot show a live
    // chart, and must not quietly invent one from a stale store entry.
    let query = latest_candles_query("DOGE/USD", Timeframe::M1, 10, None, now).expect("query");
    let outcome = client.candles(&query);
    assert!(
        matches!(outcome, Err(ap_api::ApiError::NoData { .. })),
        "DOGE/USD was never streamed but the store answered {outcome:?}"
    );
}
