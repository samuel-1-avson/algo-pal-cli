//! Hyperliquid venue adapter.
//!
//! Phase 2 splits the venue in two. [`rest`] implements the public
//! `POST /info` request/response surface — candle backfills, level-2 book
//! snapshots, and perpetual asset contexts (funding, open interest, mark/oracle/
//! mid prices). The WebSocket streaming adapter lands in P2-T03; until then the
//! REST adapter reports [`crate::Capability::Streaming`] as unsupported rather
//! than pretending to stream.
//!
//! Both halves normalize into [`crate::types`] at this boundary, so no Hyperliquid
//! field name or string-encoded price escapes the crate.

pub mod rest;

pub use rest::{
    AssetContext, HYPERLIQUID_MAINNET, HYPERLIQUID_TESTNET, HyperliquidRest, MIN_VENUE_MILLIS,
    SYMBOL_COINS,
};
