//! Kraken spot venue adapters.
//!
//! Phase 2 splits the venue in two. [`rest`] implements the public
//! `/0/public/{Ticker,Depth,OHLC}` request/response surface; [`ws`] implements the
//! public WebSocket v2 `ticker`, `book`, and `trade` streams, including the CRC32
//! book checksum, the 5 s heartbeat deadline, and resubscribe-on-mismatch. Both
//! halves normalize into [`crate::types`] at this boundary, so no Kraken field
//! name, string-encoded price, or RFC 3339 stamp escapes the crate.
//!
//! Kraken Spot has **no public, self-service testnet** (Spot UAT is provisioned
//! on request; the beta WebSocket is production infrastructure). Market data is
//! therefore read from production, needs no credentials, and never attaches an
//! auth header. Paper execution for Kraken instruments is the local `ap-oms`
//! simulation filled against these public quotes.
//!
//! Symbol translation lives in [`crate::symbols`]: an explicit table, never a
//! fuzzy match (audit finding L3). The WebSocket v2 symbol is the registry symbol
//! (`BTC/USD`, not `XBT/USD`), and it is still resolved through that table.

pub mod rest;
pub mod ws;

pub use rest::{
    KRAKEN_DEPTH_PATH, KRAKEN_OHLC_PATH, KRAKEN_PUBLIC, KRAKEN_TICKER_PATH, KrakenRest, MAX_DEPTH,
    MIN_VENUE_SECONDS,
};
pub use ws::{
    Backoff, ChannelKind, KRAKEN_WS_PUBLIC, KrakenWs, ParseOutcome, ReconnectPolicy, WS_BOOK_DEPTH,
    WS_HEARTBEAT_TIMEOUT, WsChannel, WsChannels, WsMessageParser, book_checksum,
};
