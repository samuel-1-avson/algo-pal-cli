//! Verifies persisted Coinbase history counts through `HistoryStore::count`.
//!
//! Run after the Phase 2 seeding:
//! `cargo run -p ap-data --example history_report`
//!
//! The root defaults to `%LOCALAPPDATA%\algopal\history` on Windows and can be
//! overridden with `ALGOPAL_HISTORY_DIR`.

use std::path::PathBuf;

use ap_core::enums::{ProviderId, Timeframe};
use ap_data::{HistoryQuery, HistoryStore};
use jiff::Timestamp;
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::var_os("ALGOPAL_HISTORY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("algopal")
                .join("history")
        });
    let store = HistoryStore::new(&root);

    let rows = [
        (
            "BTC/USD 1h 2y",
            verify(
                &store,
                "BTC/USD",
                Timeframe::H1,
                "2024-12-06T00:00:00Z",
                "2026-12-07T00:00:00Z",
            )?,
        ),
        (
            "ETH/USD 1h 2y",
            verify(
                &store,
                "ETH/USD",
                Timeframe::H1,
                "2024-12-06T00:00:00Z",
                "2026-12-07T00:00:00Z",
            )?,
        ),
        (
            "BTC/USD 1m 6mo",
            verify(
                &store,
                "BTC/USD",
                Timeframe::M1,
                "2026-06-06T00:00:00Z",
                "2026-12-07T00:00:00Z",
            )?,
        ),
        (
            "ETH/USD 1m 6mo",
            verify(
                &store,
                "ETH/USD",
                Timeframe::M1,
                "2026-06-06T00:00:00Z",
                "2026-12-07T00:00:00Z",
            )?,
        ),
    ];

    let output = json!({
        "schema": "algopal.history_report.v1",
        "root": root,
        "provider": "COINBASE",
        "counts": rows.iter().map(|(label, count)| json!({"label": label, "bars": count})).collect::<Vec<_>>(),
    });
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}

fn verify(
    store: &HistoryStore,
    symbol: &str,
    timeframe: Timeframe,
    start: &str,
    end: &str,
) -> Result<usize, Box<dyn std::error::Error>> {
    let start: Timestamp = start.parse()?;
    let end: Timestamp = end.parse()?;
    let query = HistoryQuery::new(symbol, timeframe, start, end).with_venue(ProviderId::Coinbase);
    Ok(store.count(&query)?)
}
