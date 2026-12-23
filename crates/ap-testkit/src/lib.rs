//! Test-only fixture loaders and comparison helpers for Algo Pal.
//!
//! The loader is hermetic: it resolves the repository's frozen fixtures through
//! a path derived from `CARGO_MANIFEST_DIR`, never from the process working
//! directory, and it never writes.
//!
//! Phase 1 coverage is deliberately split:
//!
//! - every golden `.json`/`.json.gz` file is parsed into [`serde_json::Value`];
//! - the risk cases are deserialized into `ap_core` portfolio, policy, quote,
//!   and evaluation types;
//! - the frozen candle datasets are deserialized into `ap_core::types::Candle`.
//!
//! Indicator, strategy, backtest, DSL, research, render, snapshot, and CLI
//! golden files keep their typed Rust models for Phase 3, so Phase 1 parses
//! them as JSON only.

mod fixtures;
mod ownership;
mod series;

pub use fixtures::{
    CandleDataset, DATASET_IDS, DatasetFixtures, DatasetManifest, DatasetManifestEntry,
    FixtureError, FixtureKind, GOLDEN_FILE_COUNT, GOLDEN_JSON_FILE_COUNT, GOLDEN_SCHEMA,
    GOLDEN_SOURCE_COMMIT, GOLDEN_SOURCE_TAG, GoldenFixtures, ParsedFixture, deserialize_value,
};
pub use ownership::{FixtureProducer, GoldenManifest};
pub use series::mirrored;
