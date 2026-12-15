//! Kraken WebSocket v2 adapter: public `ticker`, `book` (L2), and `trade` streams.
//!
//! Kraken's public market-data socket lives at `wss://ws.kraken.com/v2`, needs no
//! credentials, and is the only streaming surface the venue offers for Spot.
//! Every request is `{"method":"subscribe","params":{...}}`; the first reply is a
//! `{"method":"subscribe","result":...,"success":true}` acknowledgement, then the
//! venue pushes `{"channel":"<name>","type":"snapshot"|"update","data":[...]}`.
//! A `{"channel":"heartbeat"}` frame arrives about once per second.
//!
//! | Channel | Subscribe parameters | Adapter output |
//! | --- | --- | --- |
//! | `ticker` | `event_trigger:"trades"`, `snapshot:true` | [`crate::types::Tick`] (bid, ask, last, sizes) |
//! | `book` | `depth:10`, `snapshot:true` | [`crate::types::BookSnapshot`], then [`crate::types::BookDelta`] |
//! | `trade` | `snapshot:false` | [`crate::types::Trade`] (side, id, sequence) |
//!
//! # Invariants
//!
//! - **Symbols are mapped, never matched.** Every requested symbol is resolved
//!   through [`crate::symbols::kraken_pair_for_symbol`] before the socket opens;
//!   the WebSocket v2 symbol is the registry symbol (`BTC/USD`, not `XBT/USD`).
//!   An unknown or blank symbol is [`crate::source::DataError::InvalidRequest`] and no
//!   connection is attempted.
//! - **Money never passes through `f64`.** Kraken writes prices and quantities as
//!   JSON numbers, so this module decodes frames with a number-preserving reader
//!   (`RawReader`) and parses the literal digits into [`ap_core::Price`]/[`ap_core::Qty`]. A
//!   `serde_json` decode would round-trip through a binary float and destroy
//!   scale, which breaks the book checksum (see below).
//! - **The book is validated, not trusted.** Every `book` snapshot and update is
//!   applied in venue order (`qty: 0` removes a price, duplicate prices apply in
//!   order, the side is truncated to the subscribed depth), then the documented
//!   CRC32 checksum is recomputed over the top 10 bids and asks. A delta is
//!   published only after its checksum matches. On a mismatch the local book is
//!   discarded, the symbol is unsubscribed and resubscribed to force a fresh
//!   snapshot, and no bad state is ever emitted.
//! - **Timestamps are RFC 3339 text on this venue.** They are parsed with
//!   [`jiff::Timestamp`] at the boundary and normalized to Unix milliseconds;
//!   `venue_time` is always the venue's stamp, never the local clock.
//! - **Heartbeat deadline.** After the subscriptions are sent, silence for
//!   [`WS_HEARTBEAT_TIMEOUT`] (5 s) means the connection is dead: any frame,
//!   including `heartbeat`, resets the deadline. A timeout, a socket close, or a
//!   read error reconnects with capped jittered backoff
//!   ([`ReconnectPolicy`]), discards all book state, and resubscribes — Kraken
//!   does not restore subscriptions after a reconnect. The backoff resets only
//!   after a session published market data, so a socket that accepts, heartbeats,
//!   and dies still escalates instead of reconnecting twice a second.
//! - **No auth, no account channels.** This adapter subscribes only to public
//!   market-data channels and never sends a token, key, or signature.
//!
//! # Checksum
//!
//! [`book_checksum`] implements Kraken's *Book checksum (WebSocket v2)* guide: for
//! the top 10 asks (low to high) and then the top 10 bids (high to low), write the
//! price and quantity **as the venue wrote them**, remove the decimal point, strip
//! leading zeros, keep trailing zeros (`0.00100000` becomes `100000`), append
//! `price + qty` for each level, and CRC32 the concatenation. The recorded snapshot
//! and its update chain in `tests/fixtures/kraken_ws/` validate byte for byte, the
//! full capture they come from (1 snapshot + 3998 updates) validated when the
//! algorithm was pinned, and so does the guide's worked example.
//!
//! # Reconnect budget
//!
//! Cloudflare in front of the venue bans an IP after roughly 150 connection
//! attempts in a rolling 10 minutes. The default policy (500 ms base, doubling,
//! 30 s cap, 50 % jitter) yields at most ~24 attempts per 10 minutes even with no
//! successful session, so a broken venue cannot get the process banned and a
//! healthy one never hot-loops.
//!
//! # Testing
//!
//! `tests/kraken_ws.rs` drives everything here against recorded frames and a local
//! `tokio::net::TcpListener`; no test opens a socket to the venue. One `#[ignore]`d
//! smoke test can be run on demand against the public endpoint.
//!
//! # Modules
//!
//! The implementation is split into `messages` (wire vocabulary and the frame
//! reader), `parser` (frame to events), and `transport` (connection lifecycle).
//! Every public item is re-exported below, so `ap_data::kraken::ws::*` paths are
//! unchanged.

mod messages;
mod parser;
mod transport;

pub use messages::{
    Backoff, ChannelKind, KRAKEN_WS_PUBLIC, ParseOutcome, ReconnectPolicy, WS_BOOK_DEPTH,
    WS_HEARTBEAT_TIMEOUT, WsChannel, WsChannels,
};
pub use parser::{WsMessageParser, book_checksum};
pub use transport::KrakenWs;

/// Fuzz-only entrypoint for the Kraken WebSocket v2 frame parser.
///
/// Compiled only with the off-by-default `fuzz-parsers` feature. The wrapper
/// subscribes to `BTC/USD` on the default `ticker` + `book` + `trade` channels
/// and feeds one frame (`text` without newlines) or a sequence of
/// newline-separated frames through a single parser instance, so a recorded
/// book snapshot plus update chain exercises the checksum/state path.
#[cfg(feature = "fuzz-parsers")]
pub(crate) mod fuzz {
    use std::sync::Arc;

    use ap_core::Clock;
    use ap_core::clock::SimClock;
    use jiff::Timestamp;

    use super::{WsChannels, WsMessageParser};
    use crate::source::DataError;

    /// Deterministic parser clock in Unix milliseconds.
    const FIXED_NOW_MS: i64 = 1_796_511_400_000;

    /// The single symbol the wrapper subscribes to.
    const SYMBOL: &str = "BTC/USD";

    /// Builds a fresh parser over the default channels and clock.
    fn parser(clock: Arc<dyn Clock>) -> Result<WsMessageParser, DataError> {
        let symbols = [SYMBOL.to_owned()];
        WsMessageParser::new(&symbols, &WsChannels::defaults(), clock)
    }

    /// Parses one frame or a newline-separated frame sequence.
    ///
    /// A single frame propagates its parse error so error construction is part
    /// of the fuzzed surface. A multi-frame input is fed sequentially through
    /// one parser; a bad line is skipped so later lines still exercise state.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Protocol`] for a malformed single frame, as
    /// produced by [`WsMessageParser::parse`].
    pub fn parse_ws_frames(text: &str) -> Result<usize, DataError> {
        let now =
            Timestamp::from_millisecond(FIXED_NOW_MS).map_err(|error| DataError::Protocol {
                message: format!("fuzz fixed clock: {error}"),
            })?;
        let clock: Arc<dyn Clock> = Arc::new(SimClock::fixed(now));

        if !text.contains('\n') {
            let mut parser = parser(clock)?;
            let outcome = parser.parse(text)?;
            return Ok(outcome.events.len() + outcome.resubscribe.len());
        }

        let mut parser = parser(clock)?;
        let mut count = 0usize;
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            if let Ok(outcome) = parser.parse(line) {
                count += outcome.events.len() + outcome.resubscribe.len();
            }
        }
        Ok(count)
    }
}
