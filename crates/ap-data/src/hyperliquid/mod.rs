//! Hyperliquid venue adapter.
//!
//! Phase 2 splits the venue in two. [`rest`] implements the public `POST /info`
//! request/response surface — candle backfills, level-2 book snapshots, and
//! perpetual asset contexts (funding, open interest, mark/oracle/mid prices).
//! [`ws`] implements the public streaming surface — `fastAssetCtxs` mid prices
//! (`allMids` as an opt-in), `trades` prints, the order book from `l2` and
//! `l2Book`, and `candle` bars — with reconnects, jittered backoff, and a REST
//! book resync after every reconnect.
//!
//! Both halves normalize into [`crate::types`] at this boundary, so no Hyperliquid
//! field name or string-encoded price escapes the crate. Neither carries
//! credentials: market data is public and no auth header is ever attached.

mod book;
pub mod rest;
pub mod ws;

pub use rest::{
    AssetContext, HYPERLIQUID_MAINNET, HYPERLIQUID_TESTNET, HyperliquidRest, MIN_VENUE_MILLIS,
    SYMBOL_COINS,
};
pub use ws::{
    Backoff, HYPERLIQUID_WS_MAINNET, HYPERLIQUID_WS_TESTNET, HyperliquidWs, ReconnectPolicy,
    WS_BOOK_DEPTH, WsChannel, WsChannels, WsMessageParser,
};
