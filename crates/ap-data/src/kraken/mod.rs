//! Kraken spot venue adapters.
//!
//! Phase 2 splits the venue in two. [`rest`] implements the public
//! `/0/public/{Ticker,Depth,OHLC}` request/response surface; the WebSocket v2
//! surface is P2-T05. Both halves normalize into [`crate::types`] at this
//! boundary, so no Kraken field name, string-encoded price, or epoch-second
//! stamp escapes the crate.
//!
//! Kraken Spot has **no public, self-service testnet** (Spot UAT is provisioned
//! on request; the beta WebSocket is production infrastructure). Market data is
//! therefore read from production, needs no credentials, and never attaches an
//! auth header. Paper execution for Kraken instruments is the local `ap-oms`
//! simulation filled against these public quotes.
//!
//! Symbol translation lives in [`crate::symbols`]: an explicit table, never a
//! fuzzy match (audit finding L3).

pub mod rest;

pub use rest::{
    KRAKEN_DEPTH_PATH, KRAKEN_OHLC_PATH, KRAKEN_PUBLIC, KRAKEN_TICKER_PATH, KrakenRest, MAX_DEPTH,
    MIN_VENUE_SECONDS,
};
