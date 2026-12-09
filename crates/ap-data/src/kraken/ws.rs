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
//! | `ticker` | `event_trigger:"trades"`, `snapshot:true` | [`Tick`] (bid, ask, last, sizes) |
//! | `book` | `depth:10`, `snapshot:true` | [`BookSnapshot`], then [`BookDelta`] |
//! | `trade` | `snapshot:false` | [`Trade`] (side, id, sequence) |
//!
//! # Invariants
//!
//! - **Symbols are mapped, never matched.** Every requested symbol is resolved
//!   through [`crate::symbols::kraken_pair_for_symbol`] before the socket opens;
//!   the WebSocket v2 symbol is the registry symbol (`BTC/USD`, not `XBT/USD`).
//!   An unknown or blank symbol is [`DataError::InvalidRequest`] and no
//!   connection is attempted.
//! - **Money never passes through `f64`.** Kraken writes prices and quantities as
//!   JSON numbers, so this module decodes frames with a number-preserving reader
//!   (`RawReader`) and parses the literal digits into [`Price`]/[`Qty`]. A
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

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use ap_core::enums::{OrderSide, ProviderId};
use ap_core::{Clock, Price, Qty, WallClock};
use async_trait::async_trait;
use futures::stream::Stream;
use futures::{Sink, SinkExt, StreamExt};
use jiff::Timestamp;
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, instrument, warn};

use crate::kraken::rest::KrakenRest;
use crate::source::{DataError, MarketDataSource, validate_depth, validate_symbols};
use crate::symbols::kraken_pair_for_symbol;
use crate::types::{
    BackfillRequest, Bar, BookDelta, BookLevel, BookSnapshot, Capabilities, Capability,
    MarketEvent, Tick, Trade,
};

/// Public WebSocket v2 endpoint of Kraken Spot.
pub const KRAKEN_WS_PUBLIC: &str = "wss://ws.kraken.com/v2";

/// Default `book` depth: the top 10 levels per side.
///
/// The checksum is always computed over the top 10 levels regardless of this
/// value; the depth only controls how many levels the venue pushes and keeps.
pub const WS_BOOK_DEPTH: usize = 10;

/// No-message deadline after the first subscription.
///
/// The venue sends `heartbeat` roughly once a second, so 5 s of silence is a
/// dead socket (P2-venues §2.4).
pub const WS_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);

/// `book` depths the venue accepts; only one depth per symbol may be subscribed.
const BOOK_DEPTHS: [usize; 5] = [10, 25, 100, 500, 1000];

/// Levels the checksum is computed over, independent of the subscribed depth.
const CHECKSUM_LEVELS: usize = 10;

/// Timeout for one WebSocket write. Every external call has a deadline.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Cap on how much of a transport error is carried into [`DataError`].
const MAX_ERROR_SNIPPET_CHARS: usize = 200;

/// One Kraken WebSocket v2 market-data channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WsChannel {
    /// `ticker`: best bid/ask, last trade, and their sizes, pushed on trades.
    Ticker,
    /// `book`: L2 snapshots and updates for the top `depth` levels per side.
    Book {
        /// Levels per side the venue pushes; one of 10, 25, 100, 500, 1000.
        depth: usize,
    },
    /// `trade`: every executed print, with the aggressor side and trade id.
    Trade,
}

/// The channel family, without its parameters.
///
/// Used to keep [`WsChannels`] free of duplicates: the venue allows exactly one
/// `book` depth per symbol, so adding a book channel replaces the previous one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ChannelKind {
    /// See [`WsChannel::Ticker`].
    Ticker,
    /// See [`WsChannel::Book`].
    Book,
    /// See [`WsChannel::Trade`].
    Trade,
}

impl WsChannel {
    /// The venue channel name, as it appears in the frame and in logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ticker => "ticker",
            Self::Book { .. } => "book",
            Self::Trade => "trade",
        }
    }

    /// The channel family, dropping the depth.
    #[must_use]
    pub const fn kind(self) -> ChannelKind {
        match self {
            Self::Ticker => ChannelKind::Ticker,
            Self::Book { .. } => ChannelKind::Book,
            Self::Trade => ChannelKind::Trade,
        }
    }

    /// The configured book depth, or `None` for a non-book channel.
    #[must_use]
    pub const fn depth(self) -> Option<usize> {
        match self {
            Self::Book { depth } => Some(depth),
            _ => None,
        }
    }
}

impl fmt::Display for WsChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The set of channels a [`KrakenWs`] subscribes to.
///
/// [`WsChannels::defaults`] is `ticker` + `book` (depth 10) + `trade`, which is
/// what the engine wants for live quotes and paper fills. Insertion order is
/// preserved and the set is duplicate-free by channel family, so the subscribe
/// frames are deterministic and a test can assert them byte for byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsChannels {
    channels: Vec<WsChannel>,
}

impl WsChannels {
    /// An empty set. [`KrakenWs::subscribe`] rejects it.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            channels: Vec::new(),
        }
    }

    /// `ticker` + `book` (depth [`WS_BOOK_DEPTH`]) + `trade`.
    #[must_use]
    pub fn defaults() -> Self {
        Self::empty()
            .with(WsChannel::Ticker)
            .with(WsChannel::Book {
                depth: WS_BOOK_DEPTH,
            })
            .with(WsChannel::Trade)
    }

    /// Adds `channel`, replacing any channel of the same family.
    ///
    /// A second `book` channel therefore changes the depth instead of asking the
    /// venue for an illegal second depth on the same symbol.
    #[must_use]
    pub fn with(mut self, channel: WsChannel) -> Self {
        self.channels
            .retain(|present| present.kind() != channel.kind());
        self.channels.push(channel);
        self
    }

    /// Removes the channel of `channel`'s family, if present.
    #[must_use]
    pub fn without(mut self, channel: WsChannel) -> Self {
        self.channels
            .retain(|present| present.kind() != channel.kind());
        self
    }

    /// Whether a channel of `channel`'s family is configured.
    #[must_use]
    pub fn contains(&self, channel: WsChannel) -> bool {
        self.has(channel.kind())
    }

    /// Whether a channel of `kind` is configured.
    #[must_use]
    pub fn has(&self, kind: ChannelKind) -> bool {
        self.channels.iter().any(|channel| channel.kind() == kind)
    }

    /// The configured book depth, or `None` when no book channel is configured.
    #[must_use]
    pub fn book_depth(&self) -> Option<usize> {
        self.channels.iter().find_map(|channel| channel.depth())
    }

    /// Number of configured channels.
    #[must_use]
    pub fn len(&self) -> usize {
        self.channels.len()
    }

    /// Whether no channel is configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    /// Iterates the configured channels in insertion order.
    pub fn iter(&self) -> std::slice::Iter<'_, WsChannel> {
        self.channels.iter()
    }
}

impl Default for WsChannels {
    fn default() -> Self {
        Self::defaults()
    }
}

impl<'a> IntoIterator for &'a WsChannels {
    type Item = &'a WsChannel;
    type IntoIter = std::slice::Iter<'a, WsChannel>;

    fn into_iter(self) -> Self::IntoIter {
        self.channels.iter()
    }
}

/// Exponential backoff with bounded jitter for reconnect attempts.
///
/// The policy is data, not behaviour: [`ReconnectPolicy::next_delay`] is pure and
/// deterministic in `(attempt, entropy)`, so tests pin every bound without a
/// clock. [`Backoff`] adds the attempt counter and the reset rule.
///
/// The delay for attempt `n` is `base * 2^n`, capped at `max`, then scaled by
/// `1 - jitter_ratio + jitter_ratio * entropy`. With the default
/// `jitter_ratio = 0.5` a delay lands in `[raw/2, raw]`: jitter spreads reconnect
/// storms without ever producing a zero delay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReconnectPolicy {
    /// Delay for attempt 0.
    pub base: Duration,
    /// Upper bound on any delay.
    pub max: Duration,
    /// Fraction of the delay that may be removed by jitter, in `0..=1`.
    pub jitter_ratio: f64,
}

impl ReconnectPolicy {
    /// Creates a policy, clamping impossible values instead of panicking.
    ///
    /// `base` is at least 1 ms, `max` is at least `base`, and `jitter_ratio` is
    /// clamped to `0..=1` (`NaN` becomes `0`).
    #[must_use]
    pub fn new(base: Duration, max: Duration, jitter_ratio: f64) -> Self {
        let base = clamp_base(base);
        Self {
            base,
            max: max.max(base),
            jitter_ratio: clamp_ratio(jitter_ratio),
        }
    }

    /// The delay before reconnect attempt `attempt` (0-based), given `entropy` in
    /// `0..=1`.
    ///
    /// `entropy` outside the range is clamped; a non-finite value is treated as
    /// `0`. The result is always at least 1 ms and never above `max`.
    #[must_use]
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )] // every value is bounded by `max`, whose millisecond count fits a u64
    pub fn next_delay(&self, attempt: u32, entropy: f64) -> Duration {
        let base = clamp_base(self.base);
        let max = self.max.max(base);
        let base_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX).max(1);
        let max_ms = u64::try_from(max.as_millis())
            .unwrap_or(u64::MAX)
            .max(base_ms);

        let raw_ms = base_ms
            .saturating_mul(1u64.checked_shl(attempt.min(63)).unwrap_or(u64::MAX))
            .min(max_ms);

        let ratio = clamp_ratio(self.jitter_ratio);
        let entropy = if entropy.is_finite() {
            entropy.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let lowest = raw_ms as f64 * (1.0 - ratio);
        let jittered = lowest + (raw_ms as f64 - lowest) * entropy;
        Duration::from_millis((jittered.round() as u64).max(1))
    }
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self::new(Duration::from_millis(500), Duration::from_secs(30), 0.5)
    }
}

/// The reconnect attempt counter and its reset rule.
///
/// [`Backoff::next_delay`] returns the delay for the current attempt and then
/// advances. [`Backoff::reset`] is called once a session has delivered data, so
/// the next disconnect starts again at `base`.
#[derive(Debug, Clone)]
pub struct Backoff {
    policy: ReconnectPolicy,
    attempt: u32,
}

impl Backoff {
    /// Starts at attempt 0.
    #[must_use]
    pub fn new(policy: ReconnectPolicy) -> Self {
        Self { policy, attempt: 0 }
    }

    /// The attempt index the next delay is computed for.
    #[must_use]
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// Returns the delay for the current attempt and advances the counter.
    pub fn next_delay(&mut self, entropy: f64) -> Duration {
        let delay = self.policy.next_delay(self.attempt, entropy);
        self.attempt = self.attempt.saturating_add(1);
        delay
    }

    /// Resets to attempt 0 after a session that delivered data.
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// Kraken WebSocket v2 market-data adapter.
///
/// The adapter is transport plus normalization. It owns the URL, the channel set,
/// an injectable [`Clock`] (for `received_at`), and optionally a [`KrakenRest`]
/// used for `backfill` and `snapshot_book`. It holds no mutable state, so one
/// instance can serve concurrent `subscribe` calls; book state lives inside the
/// per-connection parser and is discarded on every reconnect.
#[derive(Debug)]
pub struct KrakenWs {
    url: String,
    clock: Arc<dyn Clock>,
    channels: WsChannels,
    rest: Option<Arc<KrakenRest>>,
    policy: ReconnectPolicy,
    heartbeat_timeout: Option<Duration>,
}

impl KrakenWs {
    /// Creates an adapter for the production public endpoint.
    ///
    /// Kraken Spot has no public self-service testnet, so there is no
    /// `testnet()` constructor: [`KrakenWs::with_url`] exists for tests and for a
    /// future UAT URL provisioned by Kraken.
    #[must_use]
    pub fn new() -> Self {
        Self::with_url(KRAKEN_WS_PUBLIC)
    }

    /// Creates an adapter for `url`, used by configuration and by tests.
    #[must_use]
    pub fn with_url(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            clock: Arc::new(WallClock),
            channels: WsChannels::defaults(),
            rest: None,
            policy: ReconnectPolicy::default(),
            heartbeat_timeout: Some(WS_HEARTBEAT_TIMEOUT),
        }
    }

    /// Replaces the clock; the seam tests use to pin `received_at`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Replaces the channel set.
    #[must_use]
    pub fn with_channels(mut self, channels: WsChannels) -> Self {
        self.channels = channels;
        self
    }

    /// Injects the REST adapter used by `backfill` and `snapshot_book`.
    ///
    /// The WebSocket itself needs no REST resync: a `book` subscription carries
    /// `snapshot:true`, so every reconnect (and every checksum resubscribe)
    /// receives a fresh full image from the socket.
    #[must_use]
    pub fn with_rest(mut self, rest: Arc<KrakenRest>) -> Self {
        self.rest = Some(rest);
        self
    }

    /// Replaces the reconnect policy.
    #[must_use]
    pub fn with_reconnect_policy(mut self, policy: ReconnectPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Sets the no-message deadline. [`Duration::ZERO`] disables it (tests).
    #[must_use]
    pub fn with_heartbeat_timeout(mut self, timeout: Duration) -> Self {
        self.heartbeat_timeout = (!timeout.is_zero()).then_some(timeout);
        self
    }

    /// The configured WebSocket URL.
    #[must_use]
    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    /// The configured channel set.
    #[must_use]
    pub const fn channels(&self) -> &WsChannels {
        &self.channels
    }

    /// Runs one connection until it ends, then reports why.
    async fn run_session(
        &self,
        symbols: &[String],
        frames: &[String],
        sink: &mpsc::Sender<MarketEvent>,
        shutdown: &mut watch::Receiver<bool>,
    ) -> SessionEnd {
        let socket = match connect_async(self.url.as_str()).await {
            Ok((socket, _response)) => socket,
            Err(error) => {
                return SessionEnd::failed(venue_error(&format!(
                    "websocket connect to {} failed: {error}",
                    self.url
                )));
            }
        };
        info!(
            url = %self.url,
            symbols = symbols.len(),
            channels = self.channels.len(),
            "kraken websocket connected"
        );

        let (mut writer, reader) = socket.split();
        for frame in frames {
            if let Err(error) = write_frame(&mut writer, Message::text(frame.clone())).await {
                return SessionEnd::failed(error);
            }
        }

        // A parser is built per connection so no book state survives a gap: the
        // venue does not restore subscriptions, and a book rebuilt on top of a
        // stale image would fail its checksum instead of being detectable.
        let parser = match WsMessageParser::new(symbols, &self.channels, Arc::clone(&self.clock)) {
            Ok(parser) => parser,
            Err(error) => return SessionEnd::failed(error),
        };

        Exchange {
            parser,
            depth: self.channels.book_depth().unwrap_or(WS_BOOK_DEPTH),
            sink,
            shutdown,
            heartbeat_timeout: self.heartbeat_timeout,
        }
        .run(&mut writer, reader)
        .await
    }
}

impl Default for KrakenWs {
    /// Same as [`KrakenWs::new`]: the production public endpoint.
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MarketDataSource for KrakenWs {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            book: self.channels.has(ChannelKind::Book),
            trades: self.channels.has(ChannelKind::Trade),
            streaming: true,
            candles: false,
            funding: false,
            open_interest: false,
            unofficial: false,
        }
    }

    #[instrument(skip(self, sink, shutdown), fields(venue = "KRAKEN", symbols = symbols.len(), channels = self.channels.len()))]
    async fn subscribe(
        &self,
        symbols: &[String],
        sink: mpsc::Sender<MarketEvent>,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), DataError> {
        validate_symbols(symbols)?;
        if self.channels.is_empty() {
            return Err(DataError::InvalidRequest {
                field: "channels",
                reason: "at least one WebSocket channel must be configured".to_owned(),
            });
        }
        // Validate every symbol and depth, and build the exact frames, before the
        // first connect: a bad request must never open a socket.
        let symbols = dedupe_symbols(symbols);
        let frames = subscribe_frames(&symbols, &self.channels)?;
        if shutting_down(&shutdown) {
            return Err(DataError::Shutdown);
        }
        if sink.is_closed() {
            return Err(DataError::Shutdown);
        }

        let mut backoff = Backoff::new(self.policy);
        loop {
            if shutting_down(&shutdown) {
                return Ok(());
            }
            match self
                .run_session(&symbols, &frames, &sink, &mut shutdown)
                .await
            {
                SessionEnd::Shutdown | SessionEnd::SinkClosed => return Ok(()),
                SessionEnd::Failed {
                    error,
                    delivered_data,
                } => {
                    if delivered_data {
                        backoff.reset();
                    }
                    if shutting_down(&shutdown) {
                        return Ok(());
                    }
                    let attempt = backoff.attempt();
                    let delay = backoff.next_delay(entropy_from(self.clock.as_ref()));
                    warn!(
                        attempt,
                        delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                        error = %error,
                        "kraken websocket disconnected; reconnecting after backoff"
                    );
                    tokio::select! {
                        () = tokio::time::sleep(delay) => {}
                        _ = shutdown.changed() => {
                            if shutting_down(&shutdown) {
                                return Ok(());
                            }
                        }
                    }
                }
            }
        }
    }

    /// Delegates to the injected [`KrakenRest`], or reports the missing
    /// capability. The WebSocket itself streams no history.
    async fn backfill(&self, request: &BackfillRequest) -> Result<Vec<Bar>, DataError> {
        match self.rest.as_ref() {
            Some(rest) => rest.backfill(request).await,
            None => Err(DataError::UnsupportedCapability {
                capability: Capability::Candles,
            }),
        }
    }

    /// Delegates to the injected [`KrakenRest`], or reports the missing
    /// capability. Depth zero is rejected even without a REST adapter.
    async fn snapshot_book(&self, symbol: &str, depth: usize) -> Result<BookSnapshot, DataError> {
        validate_depth(depth)?;
        match self.rest.as_ref() {
            Some(rest) => rest.snapshot_book(symbol, depth).await,
            None => Err(DataError::UnsupportedCapability {
                capability: Capability::Book,
            }),
        }
    }
}

/// One active connection's read loop, with the state it needs.
struct Exchange<'a> {
    parser: WsMessageParser,
    depth: usize,
    sink: &'a mpsc::Sender<MarketEvent>,
    shutdown: &'a mut watch::Receiver<bool>,
    heartbeat_timeout: Option<Duration>,
}

impl Exchange<'_> {
    /// Reads and publishes until the connection or the caller ends.
    async fn run<W, R>(self, writer: &mut W, mut reader: R) -> SessionEnd
    where
        W: Sink<Message, Error = WsError> + Unpin,
        R: Stream<Item = Result<Message, WsError>> + Unpin,
    {
        let Self {
            mut parser,
            depth,
            sink,
            shutdown,
            heartbeat_timeout,
        } = self;
        let mut published = false;
        let mut deadline = heartbeat_timeout.map(|timeout| tokio::time::Instant::now() + timeout);

        loop {
            tokio::select! {
                biased;
                result = shutdown.changed() => {
                    if result.is_err() || *shutdown.borrow() {
                        let _ = write_frame(writer, Message::Close(None)).await;
                        return SessionEnd::Shutdown;
                    }
                }
                () = sink.closed() => {
                    let _ = write_frame(writer, Message::Close(None)).await;
                    return SessionEnd::SinkClosed;
                }
                () = wait_for_deadline(deadline) => {
                    return SessionEnd::Failed {
                        error: venue_error("no kraken websocket message within the heartbeat deadline"),
                        delivered_data: published,
                    };
                }
                message = reader.next() => {
                    let Some(message) = message else {
                        return SessionEnd::Failed {
                            error: venue_error("websocket stream ended without a close frame"),
                            delivered_data: published,
                        };
                    };
                    let message = match message {
                        Ok(message) => message,
                        Err(error) => {
                            return SessionEnd::Failed {
                                error: venue_error(&format!("websocket read failed: {error}")),
                                delivered_data: published,
                            };
                        }
                    };
                    // Any frame — heartbeat included — proves the socket is alive.
                    deadline = heartbeat_timeout
                        .map(|timeout| tokio::time::Instant::now() + timeout);
                    match message {
                        Message::Text(text) => {
                            if let Some(end) = handle_text(
                                &mut parser,
                                sink,
                                shutdown,
                                writer,
                                depth,
                                text.as_str(),
                                &mut published,
                            )
                            .await
                            {
                                return end;
                            }
                        }
                        Message::Binary(payload) => debug!(
                            bytes = payload.len(),
                            "ignoring a binary kraken websocket frame"
                        ),
                        Message::Ping(payload) => {
                            if let Err(error) =
                                write_frame(writer, Message::Pong(payload)).await
                            {
                                return SessionEnd::Failed {
                                    error,
                                    delivered_data: published,
                                };
                            }
                        }
                        Message::Pong(_) => {}
                        Message::Close(frame) => {
                            return SessionEnd::Failed {
                                error: venue_error(&format!(
                                    "websocket closed by the server: {frame:?}"
                                )),
                                delivered_data: published,
                            };
                        }
                        Message::Frame(_) => debug!("ignoring a raw websocket frame"),
                    }
                }
            }
        }
    }
}

/// Parses one text frame and publishes its events, or reports why to stop.
async fn handle_text<W>(
    parser: &mut WsMessageParser,
    sink: &mpsc::Sender<MarketEvent>,
    shutdown: &mut watch::Receiver<bool>,
    writer: &mut W,
    depth: usize,
    text: &str,
    published: &mut bool,
) -> Option<SessionEnd>
where
    W: Sink<Message, Error = WsError> + Unpin,
{
    let ParseOutcome {
        events,
        resubscribe,
    } = match parser.parse(text) {
        Ok(outcome) => outcome,
        Err(error) => {
            warn!(error = %error, "dropping a malformed kraken websocket message");
            return None;
        }
    };

    if !events.is_empty() {
        // Only real market data proves the session healthy; a heartbeat does not.
        *published = true;
    }
    for event in events {
        match send_event(sink, shutdown, event).await {
            SendOutcome::Sent => {}
            SendOutcome::Closed => return Some(SessionEnd::SinkClosed),
            SendOutcome::Shutdown => return Some(SessionEnd::Shutdown),
        }
    }

    if !resubscribe.is_empty() {
        match book_resubscribe_frames(&resubscribe, depth) {
            Ok(frames) => {
                for frame in frames {
                    if let Err(error) = write_frame(writer, Message::text(frame)).await {
                        return Some(SessionEnd::Failed {
                            error,
                            delivered_data: *published,
                        });
                    }
                }
                warn!(
                    symbols = resubscribe.len(),
                    "kraken book checksum mismatch; resubscribed for a fresh snapshot"
                );
            }
            Err(error) => warn!(
                error = %error,
                "could not build the kraken book resubscribe frames"
            ),
        }
    }
    None
}

/// Why a session ended.
#[derive(Debug)]
enum SessionEnd {
    /// The caller asked to stop.
    Shutdown,
    /// The event receiver was dropped.
    SinkClosed,
    /// Transport, protocol, or heartbeat failure; reconnect.
    Failed {
        /// What went wrong, already sanitized.
        error: DataError,
        /// Whether the session published at least one market-data event.
        ///
        /// Deliberately stricter than "received a frame": the venue sends
        /// heartbeats even when its market-data backend is broken, so only real
        /// data may reset the reconnect backoff.
        delivered_data: bool,
    },
}

impl SessionEnd {
    /// A failure before any data was published.
    fn failed(error: DataError) -> Self {
        Self::Failed {
            error,
            delivered_data: false,
        }
    }
}

/// Whether the watch channel says stop, or the sender is gone.
fn shutting_down(shutdown: &watch::Receiver<bool>) -> bool {
    *shutdown.borrow() || shutdown.has_changed().is_err()
}

/// Result of publishing one event into a bounded sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendOutcome {
    Sent,
    Closed,
    Shutdown,
}

/// Sends one event without ever blocking past a shutdown.
///
/// `Sender::reserve` is cancel-safe, so a shutdown notification can interrupt a
/// full channel and the event is not silently dropped: the wait simply resumes
/// if the notification was not a shutdown.
async fn send_event(
    sink: &mpsc::Sender<MarketEvent>,
    shutdown: &mut watch::Receiver<bool>,
    event: MarketEvent,
) -> SendOutcome {
    loop {
        tokio::select! {
            biased;
            result = shutdown.changed() => {
                if result.is_err() || *shutdown.borrow() {
                    return SendOutcome::Shutdown;
                }
            }
            permit = sink.reserve() => {
                match permit {
                    Ok(permit) => {
                        permit.send(event);
                        return SendOutcome::Sent;
                    }
                    Err(_) => return SendOutcome::Closed,
                }
            }
        }
    }
}

/// Sleeps until `deadline`, or forever when the deadline is disabled.
async fn wait_for_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(instant) => tokio::time::sleep_until(instant).await,
        None => std::future::pending::<()>().await,
    }
}

/// Writes one WebSocket frame under a deadline.
async fn write_frame<W>(writer: &mut W, message: Message) -> Result<(), DataError>
where
    W: Sink<Message, Error = WsError> + Unpin,
{
    match tokio::time::timeout(WRITE_TIMEOUT, writer.send(message)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(venue_error(&format!("websocket write failed: {error}"))),
        Err(_) => Err(venue_error("websocket write timed out")),
    }
}

/// Tungstenite's error type, named once.
type WsError = tokio_tungstenite::tungstenite::Error;

/// Builds the per-connection subscribe frames in a deterministic order.
///
/// The payloads match the documented requests exactly, including the parameter
/// order (`channel`, `symbol`, then the channel's options), which is why the
/// frames are assembled from a fixed template rather than serialized from a map.
fn subscribe_frames(symbols: &[String], channels: &WsChannels) -> Result<Vec<String>, DataError> {
    let mut frames = Vec::with_capacity(channels.len());
    for channel in channels {
        let symbol_array = symbol_array(symbols)?;
        match channel {
            WsChannel::Ticker => frames.push(format!(
                r#"{{"method":"subscribe","params":{{"channel":"ticker","symbol":[{symbol_array}],"event_trigger":"trades","snapshot":true}}}}"#
            )),
            WsChannel::Book { depth } => {
                validate_book_depth(*depth)?;
                frames.push(format!(
                    r#"{{"method":"subscribe","params":{{"channel":"book","symbol":[{symbol_array}],"depth":{depth},"snapshot":true}}}}"#
                ));
            }
            WsChannel::Trade => frames.push(format!(
                r#"{{"method":"subscribe","params":{{"channel":"trade","symbol":[{symbol_array}],"snapshot":false}}}}"#
            )),
        }
    }
    Ok(frames)
}

/// Builds the unsubscribe + subscribe pair that forces a fresh book snapshot.
fn book_resubscribe_frames(symbols: &[String], depth: usize) -> Result<Vec<String>, DataError> {
    validate_book_depth(depth)?;
    let symbols = dedupe_symbols(symbols);
    let symbol_array = symbol_array(&symbols)?;
    Ok(vec![
        format!(
            r#"{{"method":"unsubscribe","params":{{"channel":"book","symbol":[{symbol_array}]}}}}"#
        ),
        format!(
            r#"{{"method":"subscribe","params":{{"channel":"book","symbol":[{symbol_array}],"depth":{depth},"snapshot":true}}}}"#
        ),
    ])
}

/// A JSON array of the WebSocket symbols for `symbols`, quoted and comma-joined.
fn symbol_array(symbols: &[String]) -> Result<String, DataError> {
    let mut quoted_symbols = Vec::with_capacity(symbols.len());
    for symbol in symbols {
        quoted_symbols.push(quoted(ws_symbol_for_symbol(symbol)?));
    }
    Ok(quoted_symbols.join(","))
}

/// The WebSocket v2 symbol for an internal symbol.
///
/// Kraken v2 switched from `XBT` to `BTC` and uses the slash form, which is
/// exactly the registry symbol; the lookup is the explicit table, never a string
/// transformation. The returned value is re-inserted into the parser's map, so a
/// venue payload can only ever match a symbol the caller asked for.
fn ws_symbol_for_symbol(symbol: &str) -> Result<&'static str, DataError> {
    kraken_pair_for_symbol(symbol).map(|pair| pair.symbol)
}

/// Rejects a book depth the venue does not offer.
fn validate_book_depth(depth: usize) -> Result<(), DataError> {
    if BOOK_DEPTHS.contains(&depth) {
        return Ok(());
    }
    Err(DataError::InvalidRequest {
        field: "depth",
        reason: format!("Kraken book depth must be one of {BOOK_DEPTHS:?}, got {depth}"),
    })
}

/// Removes duplicate symbols while preserving the caller's order.
fn dedupe_symbols(symbols: &[String]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(symbols.len());
    symbols
        .iter()
        .filter(|symbol| seen.insert((*symbol).clone()))
        .cloned()
        .collect()
}

/// A JSON string literal, escaped, without a fallible path.
fn quoted(value: &str) -> String {
    Value::String(value.to_owned()).to_string()
}

/// Computes the Kraken v2 CRC32 book checksum.
///
/// Each tuple is the price and quantity **as the venue wrote them** for one
/// level: `("45285.2", "0.00100000")`. At most the top 10 of each side are used.
/// The asks are taken low to high, then the bids high to low; for every level the
/// decimal point is removed, leading zeros are stripped and trailing zeros are
/// kept, and the resulting digit strings are concatenated before CRC32.
///
/// The returned value is the `checksum` field a `book` frame must carry for the
/// book it describes. A level with `qty` zero is a removal and must not be passed:
/// its digit string would collapse to nothing.
///
/// # Errors
///
/// Returns [`DataError::Protocol`] when a price or quantity is not a plain decimal
/// number (an exponent, sign, or non-digit would make the digit string ambiguous).
pub fn book_checksum(asks: &[(&str, &str)], bids: &[(&str, &str)]) -> Result<u32, DataError> {
    let mut feed = String::new();
    for (price, qty) in asks.iter().take(CHECKSUM_LEVELS) {
        feed.push_str(&wire_digits(price)?);
        feed.push_str(&wire_digits(qty)?);
    }
    for (price, qty) in bids.iter().take(CHECKSUM_LEVELS) {
        feed.push_str(&wire_digits(price)?);
        feed.push_str(&wire_digits(qty)?);
    }
    Ok(crc32fast::hash(feed.as_bytes()))
}

/// Normalizes one venue number into its checksum digits.
///
/// Removes the decimal point and leading zeros, and keeps everything else — the
/// trailing zeros are part of the checksum (`0.00100000` becomes `100000`). Only
/// plain unsigned decimals are accepted: an exponent, sign, or second decimal
/// point would make the digit string ambiguous. A value of zero collapses to the
/// empty string; zero quantities are removals and never enter a checksum.
fn wire_digits(text: &str) -> Result<String, DataError> {
    let mut digits = String::with_capacity(text.len());
    let mut seen_point = false;
    let mut seen_digit = false;
    for character in text.chars() {
        match character {
            '.' if !seen_point => seen_point = true,
            '0'..='9' => {
                seen_digit = true;
                digits.push(character);
            }
            other => {
                return Err(protocol(format!(
                    "book number {text:?} contains {other:?}; only plain decimals are checksummed"
                )));
            }
        }
    }
    if !seen_digit {
        return Err(protocol(format!(
            "book number {text:?} has no digits to checksum"
        )));
    }
    Ok(digits.trim_start_matches('0').to_owned())
}

/// One book level exactly as it arrived, with the digits the checksum needs.
#[derive(Debug, Clone)]
struct WireLevel {
    price: Price,
    qty: Qty,
    /// The price's literal digits, already normalized for the checksum.
    price_digits: String,
    /// The quantity's literal digits, already normalized for the checksum.
    qty_digits: String,
}

impl WireLevel {
    /// The normalized level for publication.
    fn to_level(&self) -> BookLevel {
        BookLevel::new(self.price, self.qty)
    }
}

/// The local book for one symbol: the top `depth` levels per side, each with the
/// venue's literal digits so the checksum can be recomputed after any update.
#[derive(Debug)]
struct LocalBook {
    depth: usize,
    /// Ascending by price; the best bid is the last entry.
    bids: BTreeMap<Price, WireLevel>,
    /// Ascending by price; the best ask is the first entry.
    asks: BTreeMap<Price, WireLevel>,
}

impl LocalBook {
    /// Builds a book from a snapshot, truncating to `depth`.
    fn from_snapshot(depth: usize, bids: &[WireLevel], asks: &[WireLevel]) -> Self {
        let mut book = Self {
            depth,
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
        };
        book.apply(bids, asks);
        book
    }

    /// Applies a side's levels in venue order, then truncates to `depth`.
    ///
    /// A quantity of zero removes the price; a repeated price applies in order,
    /// so the last occurrence wins; a level outside the top `depth` is dropped by
    /// the truncation, exactly as the venue's book maintenance guide describes.
    fn apply(&mut self, bids: &[WireLevel], asks: &[WireLevel]) {
        for level in bids {
            if level.qty.is_zero() {
                self.bids.remove(&level.price);
            } else {
                self.bids.insert(level.price, level.clone());
            }
        }
        for level in asks {
            if level.qty.is_zero() {
                self.asks.remove(&level.price);
            } else {
                self.asks.insert(level.price, level.clone());
            }
        }
        self.truncate();
    }

    /// Drops the worst levels beyond `depth`.
    fn truncate(&mut self) {
        while self.bids.len() > self.depth {
            self.bids.pop_first();
        }
        while self.asks.len() > self.depth {
            self.asks.pop_last();
        }
    }

    /// The top `depth` bid levels, best first.
    fn bid_levels(&self) -> Vec<BookLevel> {
        self.bids
            .values()
            .rev()
            .take(self.depth)
            .map(WireLevel::to_level)
            .collect()
    }

    /// The top `depth` ask levels, best first.
    fn ask_levels(&self) -> Vec<BookLevel> {
        self.asks
            .values()
            .take(self.depth)
            .map(WireLevel::to_level)
            .collect()
    }

    /// The documented checksum over the top 10 levels of this book.
    fn checksum(&self) -> Result<u32, DataError> {
        let asks: Vec<(&str, &str)> = self
            .asks
            .values()
            .take(CHECKSUM_LEVELS)
            .map(|level| (level.price_digits.as_str(), level.qty_digits.as_str()))
            .collect();
        let bids: Vec<(&str, &str)> = self
            .bids
            .values()
            .rev()
            .take(CHECKSUM_LEVELS)
            .map(|level| (level.price_digits.as_str(), level.qty_digits.as_str()))
            .collect();
        book_checksum(&asks, &bids)
    }

    /// Publishes the current book as a normalized snapshot.
    fn to_snapshot(
        &self,
        symbol: &str,
        venue_time: Timestamp,
        received_at: Timestamp,
    ) -> BookSnapshot {
        BookSnapshot::new(
            symbol,
            ProviderId::Kraken,
            self.bid_levels(),
            self.ask_levels(),
            Some(venue_time),
            received_at,
            None,
        )
    }
}

/// What one parsed frame produced.
#[derive(Debug, Default)]
pub struct ParseOutcome {
    /// Events to publish, in venue order.
    pub events: Vec<MarketEvent>,
    /// Symbols whose local book was discarded because its checksum failed; the
    /// session must unsubscribe and resubscribe them for a fresh snapshot.
    pub resubscribe: Vec<String>,
}

impl ParseOutcome {
    /// An outcome carrying only events.
    fn events(events: Vec<MarketEvent>) -> Self {
        Self {
            events,
            resubscribe: Vec::new(),
        }
    }
}

/// Converts Kraken WebSocket v2 frames into normalized events.
///
/// The parser is the testable seam: it holds the WebSocket-symbol map, the book
/// depth, the per-symbol local books, and the clock, and performs no I/O.
/// [`KrakenWs::subscribe`] builds one per connection and uses it for every frame.
#[derive(Debug)]
pub struct WsMessageParser {
    clock: Arc<dyn Clock>,
    /// WebSocket symbol (`BTC/USD`) to internal symbol; only these are published.
    symbol_by_ws: BTreeMap<String, String>,
    /// Subscribed book depth, or `None` when the book channel is not configured.
    depth: Option<usize>,
    /// Local books by internal symbol; a symbol missing here needs a snapshot.
    books: HashMap<String, LocalBook>,
}

impl WsMessageParser {
    /// Builds a parser for `symbols` and the configured `channels`.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] naming `symbols` when the list is
    /// empty or contains a blank entry, naming `symbol` when an entry is not in
    /// the explicit Kraken table, and naming `depth` when the book depth is not
    /// one the venue offers.
    pub fn new(
        symbols: &[String],
        channels: &WsChannels,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, DataError> {
        validate_symbols(symbols)?;
        let mut symbol_by_ws = BTreeMap::new();
        for symbol in symbols {
            symbol_by_ws.insert(ws_symbol_for_symbol(symbol)?.to_owned(), symbol.clone());
        }
        if let Some(depth) = channels.book_depth() {
            validate_book_depth(depth)?;
        }
        Ok(Self {
            clock,
            symbol_by_ws,
            depth: channels.book_depth(),
            books: HashMap::new(),
        })
    }

    /// Parses one WebSocket text frame into zero or more events.
    ///
    /// A frame that carries no publishable event (heartbeat, `status`, a
    /// subscribe/unsubscribe acknowledgement, a `pong`, an unknown channel, or an
    /// update for a symbol whose book is awaiting a snapshot) yields an empty
    /// outcome.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Protocol`] when the frame is not JSON, when a
    /// known-channel payload violates the documented schema (wrong type, missing
    /// field, non-positive price, unparseable decimal or RFC 3339 timestamp), or
    /// when a book frame's `checksum` is not an unsigned 32-bit integer. Nothing is
    /// fabricated and a partial frame is never published.
    pub fn parse(&mut self, text: &str) -> Result<ParseOutcome, DataError> {
        let frame = RawReader::new(text).parse_frame()?;
        let Some(channel) = frame.get("channel").and_then(RawValue::as_text) else {
            if frame.get("method").is_some() {
                return Ok(parse_ack(&frame));
            }
            return Err(protocol(
                "websocket frame has neither a channel nor a method",
            ));
        };

        match channel {
            "heartbeat" | "status" => Ok(ParseOutcome::default()),
            "ticker" => self.parse_ticker(&frame),
            "trade" => self.parse_trades(&frame),
            "book" => self.parse_book(&frame),
            other => {
                debug!(
                    channel = other,
                    "ignoring an unknown kraken websocket channel"
                );
                Ok(ParseOutcome::default())
            }
        }
    }

    /// `ticker` snapshot or update -> one [`Tick`] per requested symbol.
    fn parse_ticker(&self, frame: &RawValue) -> Result<ParseOutcome, DataError> {
        expect_market_type(frame, "ticker")?;
        let data = array_field(frame, "data", "ticker")?;
        let received_at = self.clock.now();
        let mut events = Vec::with_capacity(data.len());
        for entry in data {
            let Some(symbol) = self.requested_symbol(entry, "ticker")? else {
                continue;
            };
            let bid = optional_price(entry, "bid", "ticker")?;
            let ask = optional_price(entry, "ask", "ticker")?;
            let last = optional_price(entry, "last", "ticker")?;
            let bid_qty = optional_qty(entry, "bid_qty", "ticker")?;
            let ask_qty = optional_qty(entry, "ask_qty", "ticker")?;
            let venue_time = timestamp_field(entry, "timestamp", "ticker")?;
            if let (Some(bid), Some(ask)) = (bid, ask)
                && bid >= ask
            {
                debug!(
                    symbol = %symbol,
                    %bid,
                    %ask,
                    "dropping a crossed kraken ticker quote"
                );
                continue;
            }
            events.push(MarketEvent::Tick(Tick {
                symbol: symbol.to_owned(),
                venue: ProviderId::Kraken,
                last,
                bid,
                ask,
                bid_qty,
                ask_qty,
                venue_time: Some(venue_time),
                received_at,
                sequence: None,
            }));
        }
        Ok(ParseOutcome::events(events))
    }

    /// `trade` snapshot or update -> one [`Trade`] per print, in order.
    fn parse_trades(&self, frame: &RawValue) -> Result<ParseOutcome, DataError> {
        expect_market_type(frame, "trade")?;
        let data = array_field(frame, "data", "trade")?;
        let received_at = self.clock.now();
        let mut events = Vec::with_capacity(data.len());
        for entry in data {
            let Some(symbol) = self.requested_symbol(entry, "trade")? else {
                continue;
            };
            let side = match text_field(entry, "side", "trade")? {
                "buy" => OrderSide::Buy,
                "sell" => OrderSide::Sell,
                other => {
                    return Err(protocol(format!(
                        "trade side {other:?} is neither buy nor sell"
                    )));
                }
            };
            let price = required_price(entry, "price", "trade")?;
            let qty = required_positive_qty(entry, "qty", "trade")?;
            // The trade id is the per-book sequence number; it is kept as text on
            // the trade and as a number for gap detection when it parses.
            let trade_id = number_field(entry, "trade_id", "trade")?.to_owned();
            let sequence = trade_id.parse::<u64>().ok();
            let venue_time = timestamp_field(entry, "timestamp", "trade")?;
            events.push(MarketEvent::Trade(Trade {
                symbol: symbol.to_owned(),
                venue: ProviderId::Kraken,
                price,
                qty,
                side: Some(side),
                trade_id: Some(trade_id),
                venue_time: Some(venue_time),
                received_at,
                sequence,
            }));
        }
        Ok(ParseOutcome::events(events))
    }

    /// `book` snapshot or update -> a snapshot, or a checksum-verified delta.
    fn parse_book(&mut self, frame: &RawValue) -> Result<ParseOutcome, DataError> {
        // Without a book channel the venue cannot send one, so nothing is parsed
        // and a malformed unrequested book frame is not an error.
        let Some(depth) = self.depth else {
            return Ok(ParseOutcome::default());
        };
        let book_type = expect_market_type(frame, "book")?;
        let data = array_field(frame, "data", "book")?;
        let mut outcome = ParseOutcome::default();

        for entry in data {
            let Some(symbol) = self.requested_symbol(entry, "book")?.map(str::to_owned) else {
                continue;
            };
            let bids = book_side(entry, "bids")?;
            let asks = book_side(entry, "asks")?;
            let checksum = u32_field(entry, "checksum", "book")?;
            let venue_time = timestamp_field(entry, "timestamp", "book")?;
            let received_at = self.clock.now();

            if book_type == "snapshot" {
                let book = LocalBook::from_snapshot(depth, &bids, &asks);
                let computed = book.checksum()?;
                if computed != checksum {
                    warn!(
                        symbol = %symbol,
                        expected = checksum,
                        computed,
                        "kraken book snapshot checksum mismatch; requesting a fresh snapshot"
                    );
                    self.books.remove(&symbol);
                    outcome.resubscribe.push(symbol);
                    continue;
                }
                outcome
                    .events
                    .push(MarketEvent::BookSnapshot(book.to_snapshot(
                        &symbol,
                        venue_time,
                        received_at,
                    )));
                self.books.insert(symbol, book);
                continue;
            }

            // An update without a validated base is undecidable: drop it until the
            // snapshot the resubscribe asked for arrives.
            let Some(book) = self.books.get_mut(&symbol) else {
                debug!(
                    symbol = %symbol,
                    "dropping a kraken book update that arrived before its snapshot"
                );
                continue;
            };
            book.apply(&bids, &asks);
            let computed = book.checksum()?;
            if computed != checksum {
                warn!(
                    symbol = %symbol,
                    expected = checksum,
                    computed,
                    "kraken book checksum mismatch; discarding the local book and resubscribing"
                );
                self.books.remove(&symbol);
                outcome.resubscribe.push(symbol);
                continue;
            }
            outcome.events.push(MarketEvent::BookDelta(BookDelta {
                symbol,
                venue: ProviderId::Kraken,
                bids: bids.iter().map(WireLevel::to_level).collect(),
                asks: asks.iter().map(WireLevel::to_level).collect(),
                venue_time: Some(venue_time),
                received_at,
                sequence: None,
            }));
        }
        Ok(outcome)
    }

    /// Resolves a payload's `symbol`, or `None` when it was not requested.
    fn requested_symbol<'a>(
        &'a self,
        entry: &RawValue,
        channel: &'static str,
    ) -> Result<Option<&'a str>, DataError> {
        let ws_symbol = text_field(entry, "symbol", channel)?;
        Ok(self.symbol_by_ws.get(ws_symbol).map(String::as_str))
    }
}

/// Handles a `{"method":...}` acknowledgement or error frame.
fn parse_ack(frame: &RawValue) -> ParseOutcome {
    if let Some(false) = frame.get("success").and_then(RawValue::as_bool) {
        let detail = frame
            .get("error")
            .and_then(RawValue::as_text)
            .unwrap_or("<no detail>");
        warn!(
            detail = %sanitize(detail),
            "kraken websocket rejected a request"
        );
    } else {
        debug!("kraken websocket acknowledgement");
    }
    ParseOutcome::default()
}

/// Requires a market-data frame's `type` to be `snapshot` or `update`.
fn expect_market_type<'a>(
    frame: &'a RawValue,
    channel: &'static str,
) -> Result<&'a str, DataError> {
    match text_field(frame, "type", channel)? {
        kind @ ("snapshot" | "update") => Ok(kind),
        other => Err(protocol(format!(
            "{channel} type {other:?} is neither snapshot nor update"
        ))),
    }
}

/// Reads an object field that must exist.
fn field<'a>(
    frame: &'a RawValue,
    name: &str,
    channel: &'static str,
) -> Result<&'a RawValue, DataError> {
    frame
        .get(name)
        .ok_or_else(|| protocol(format!("{channel} payload has no {name:?} field")))
}

/// Reads an object field that must be a string.
fn text_field<'a>(
    frame: &'a RawValue,
    name: &str,
    channel: &'static str,
) -> Result<&'a str, DataError> {
    let value = field(frame, name, channel)?;
    value.as_text().ok_or_else(|| {
        protocol(format!(
            "{channel} field {name:?} is not a string ({})",
            value.kind()
        ))
    })
}

/// Reads an object field that must be an array.
fn array_field<'a>(
    frame: &'a RawValue,
    name: &str,
    channel: &'static str,
) -> Result<&'a [RawValue], DataError> {
    let value = field(frame, name, channel)?;
    value.as_array().ok_or_else(|| {
        protocol(format!(
            "{channel} field {name:?} is not an array ({})",
            value.kind()
        ))
    })
}

/// Reads an object field that must be a number, exactly as written.
fn number_field<'a>(
    frame: &'a RawValue,
    name: &str,
    channel: &'static str,
) -> Result<&'a str, DataError> {
    let value = field(frame, name, channel)?;
    value.as_number().ok_or_else(|| {
        protocol(format!(
            "{channel} field {name:?} is not a number ({})",
            value.kind()
        ))
    })
}

/// Reads an object field that must be an unsigned 32-bit integer.
fn u32_field(frame: &RawValue, name: &str, channel: &'static str) -> Result<u32, DataError> {
    let text = number_field(frame, name, channel)?;
    text.parse::<u32>()
        .map_err(|error| protocol(format!("{channel} field {name:?} is not a u32: {error}")))
}

/// Reads an optional numeric field; `null` and absence both mean "no value".
fn optional_number<'a>(
    frame: &'a RawValue,
    name: &str,
    channel: &'static str,
) -> Result<Option<&'a str>, DataError> {
    match frame.get(name) {
        None | Some(RawValue::Null) => Ok(None),
        Some(RawValue::Number(text)) => Ok(Some(text.as_str())),
        Some(other) => Err(protocol(format!(
            "{channel} field {name:?} is not a number ({})",
            other.kind()
        ))),
    }
}

/// Reads an optional price; `null` and absence both mean "no quote".
fn optional_price(
    frame: &RawValue,
    name: &str,
    channel: &'static str,
) -> Result<Option<Price>, DataError> {
    optional_number(frame, name, channel)?
        .map(|text| positive_price(text, name, channel))
        .transpose()
}

/// Reads an optional non-negative quantity.
fn optional_qty(
    frame: &RawValue,
    name: &str,
    channel: &'static str,
) -> Result<Option<Qty>, DataError> {
    optional_number(frame, name, channel)?
        .map(|text| non_negative_qty(text, name, channel))
        .transpose()
}

/// Reads a required positive price.
fn required_price(frame: &RawValue, name: &str, channel: &'static str) -> Result<Price, DataError> {
    positive_price(number_field(frame, name, channel)?, name, channel)
}

/// Reads a required strictly positive quantity.
fn required_positive_qty(
    frame: &RawValue,
    name: &str,
    channel: &'static str,
) -> Result<Qty, DataError> {
    let qty = non_negative_qty(number_field(frame, name, channel)?, name, channel)?;
    if !qty.is_positive() {
        return Err(protocol(format!(
            "{channel} field {name:?} is not positive: {qty}"
        )));
    }
    Ok(qty)
}

/// Reads a required RFC 3339 timestamp, normalized to whole milliseconds.
///
/// Kraken stamps market data with microseconds (`2026-12-05T23:44:30.977641Z`);
/// the rest of Algo Pal carries epoch milliseconds, so the sub-millisecond part is
/// truncated exactly once, here at the adapter boundary, never rounded.
fn timestamp_field(
    frame: &RawValue,
    name: &str,
    channel: &'static str,
) -> Result<Timestamp, DataError> {
    let raw = text_field(frame, name, channel)?;
    let parsed = raw
        .parse::<Timestamp>()
        .map_err(|error| protocol(format!("{channel} field {name:?} {raw:?}: {error}")))?;
    let millis = parsed.as_millisecond();
    Timestamp::from_millisecond(millis)
        .map_err(|error| protocol(format!("{channel} field {name:?} {raw:?}: {error}")))
}

/// Parses one venue number as a strictly positive price.
fn positive_price(raw: &str, name: &str, channel: &'static str) -> Result<Price, DataError> {
    let price = Price::try_from(raw)
        .map_err(|error| protocol(format!("{channel} field {name:?} {raw:?}: {error}")))?;
    if !price.is_positive() {
        return Err(protocol(format!(
            "{channel} field {name:?} is not positive: {price}"
        )));
    }
    Ok(price)
}

/// Parses one venue number as a non-negative quantity.
fn non_negative_qty(raw: &str, name: &str, channel: &'static str) -> Result<Qty, DataError> {
    let qty = Qty::try_from(raw)
        .map_err(|error| protocol(format!("{channel} field {name:?} {raw:?}: {error}")))?;
    if qty.is_negative() {
        return Err(protocol(format!(
            "{channel} field {name:?} is negative: {qty}"
        )));
    }
    Ok(qty)
}

/// Parses one `book` side into levels carrying the venue's literal digits.
fn book_side(entry: &RawValue, side: &'static str) -> Result<Vec<WireLevel>, DataError> {
    let levels = array_field(entry, side, "book")?;
    let mut parsed = Vec::with_capacity(levels.len());
    for level in levels {
        if !matches!(level, RawValue::Object(_)) {
            return Err(protocol(format!(
                "book {side} level is not an object ({})",
                level.kind()
            )));
        }
        let price_text = number_field(level, "price", "book")?;
        let qty_text = number_field(level, "qty", "book")?;
        parsed.push(WireLevel {
            price: positive_price(price_text, "price", "book")?,
            qty: non_negative_qty(qty_text, "qty", "book")?,
            price_digits: wire_digits(price_text)?,
            qty_digits: wire_digits(qty_text)?,
        });
    }
    Ok(parsed)
}

/// A JSON value decoded without ever converting a number to a binary float.
///
/// `serde_json` decodes JSON numbers into `f64`, which loses the trailing zeros
/// (`0.00006000` becomes `0.00006`). Kraken's book checksum is defined over the
/// digits the venue wrote, so the book channel cannot be decoded that way, and
/// prices must not travel through `f64` anyway (golden rule 3). This tree keeps
/// every number as its literal text.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RawValue {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number, exactly as the venue wrote it.
    Number(String),
    /// A string, with escapes decoded.
    Text(String),
    /// An array.
    Array(Vec<Self>),
    /// An object; duplicate keys are kept in order and the first one wins.
    Object(Vec<(String, Self)>),
}

impl RawValue {
    /// The value of `key` when this is an object.
    fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(fields) => fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// This value's text, when it is a string.
    fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    /// This value's literal text, when it is a number.
    fn as_number(&self) -> Option<&str> {
        match self {
            Self::Number(text) => Some(text),
            _ => None,
        }
    }

    /// This value's items, when it is an array.
    fn as_array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    /// This value's boolean, when it is one.
    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// The JSON kind, for error messages that must not echo a whole payload.
    const fn kind(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "boolean",
            Self::Number(_) => "number",
            Self::Text(_) => "string",
            Self::Array(_) => "array",
            Self::Object(_) => "object",
        }
    }
}

/// Hard cap on JSON nesting in one websocket frame.
///
/// A frame deeper than this is rejected with [`DataError::Protocol`] instead of
/// recursing until the stack overflows.
const MAX_JSON_DEPTH: usize = 64;

/// A recursive-descent JSON reader that preserves number text.
struct RawReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> RawReader<'a> {
    /// Starts at the beginning of `text`.
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    /// Parses exactly one JSON value and rejects trailing content.
    fn parse_frame(mut self) -> Result<RawValue, DataError> {
        let value = self.parse_value(0)?;
        self.skip_whitespace();
        if self.pos != self.bytes.len() {
            return Err(protocol(format!(
                "websocket frame has {} trailing bytes",
                self.bytes.len() - self.pos
            )));
        }
        Ok(value)
    }

    /// Skips ASCII whitespace.
    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    /// The byte at the cursor, without consuming it.
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// Consumes and returns the byte at the cursor.
    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    /// Consumes `expected`, or fails.
    fn expect(&mut self, expected: u8) -> Result<(), DataError> {
        self.skip_whitespace();
        match self.bump() {
            Some(byte) if byte == expected => Ok(()),
            Some(byte) => Err(protocol(format!(
                "expected {:?} in a websocket frame, found {:?}",
                char::from(expected),
                char::from(byte)
            ))),
            None => Err(protocol(format!(
                "websocket frame ended before {:?}",
                char::from(expected)
            ))),
        }
    }

    /// Parses one JSON value at `depth`.
    ///
    /// The depth is checked at entry, before any recursion, so a payload nested
    /// thousands of levels deep fails without growing the stack past the cap.
    fn parse_value(&mut self, depth: usize) -> Result<RawValue, DataError> {
        if depth > MAX_JSON_DEPTH {
            return Err(protocol(format!(
                "websocket frame exceeds the maximum JSON nesting depth of {MAX_JSON_DEPTH}"
            )));
        }
        self.skip_whitespace();
        match self.peek() {
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => Ok(RawValue::Text(self.parse_text()?)),
            Some(b't') => {
                self.expect_keyword(b"true")?;
                Ok(RawValue::Bool(true))
            }
            Some(b'f') => {
                self.expect_keyword(b"false")?;
                Ok(RawValue::Bool(false))
            }
            Some(b'n') => {
                self.expect_keyword(b"null")?;
                Ok(RawValue::Null)
            }
            Some(b'-' | b'0'..=b'9') => Ok(RawValue::Number(self.parse_number()?)),
            Some(byte) => Err(protocol(format!(
                "unexpected {:?} in a websocket frame",
                char::from(byte)
            ))),
            None => Err(protocol("websocket frame ended before a value")),
        }
    }

    /// Parses `{...}` at `depth`.
    fn parse_object(&mut self, depth: usize) -> Result<RawValue, DataError> {
        self.expect(b'{')?;
        let mut fields = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(RawValue::Object(fields));
        }
        loop {
            self.skip_whitespace();
            let name = self.parse_text()?;
            self.expect(b':')?;
            let value = self.parse_value(depth + 1)?;
            fields.push((name, value));
            self.skip_whitespace();
            match self.bump() {
                Some(b',') => {}
                Some(b'}') => return Ok(RawValue::Object(fields)),
                Some(byte) => {
                    return Err(protocol(format!(
                        "unexpected {:?} in a websocket object",
                        char::from(byte)
                    )));
                }
                None => return Err(protocol("websocket object ended early")),
            }
        }
    }

    /// Parses `[...]` at `depth`.
    fn parse_array(&mut self, depth: usize) -> Result<RawValue, DataError> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(RawValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth + 1)?);
            self.skip_whitespace();
            match self.bump() {
                Some(b',') => {}
                Some(b']') => return Ok(RawValue::Array(items)),
                Some(byte) => {
                    return Err(protocol(format!(
                        "unexpected {:?} in a websocket array",
                        char::from(byte)
                    )));
                }
                None => return Err(protocol("websocket array ended early")),
            }
        }
    }

    /// Parses a string literal, decoding escapes but never a number.
    fn parse_text(&mut self) -> Result<String, DataError> {
        self.expect(b'"')?;
        let mut bytes = Vec::new();
        loop {
            let Some(byte) = self.bump() else {
                return Err(protocol("websocket string ended early"));
            };
            match byte {
                b'"' => {
                    return String::from_utf8(bytes)
                        .map_err(|_| protocol("websocket string is not valid UTF-8"));
                }
                b'\\' => self.parse_escape(&mut bytes)?,
                byte if byte < 0x20 => {
                    return Err(protocol("websocket string contains a control byte"));
                }
                byte => bytes.push(byte),
            }
        }
    }

    /// Decodes one backslash escape into `bytes`.
    fn parse_escape(&mut self, bytes: &mut Vec<u8>) -> Result<(), DataError> {
        let Some(escape) = self.bump() else {
            return Err(protocol("websocket string escape ended early"));
        };
        match escape {
            b'"' => bytes.push(b'"'),
            b'\\' => bytes.push(b'\\'),
            b'/' => bytes.push(b'/'),
            b'b' => bytes.push(0x08),
            b'f' => bytes.push(0x0c),
            b'n' => bytes.push(b'\n'),
            b'r' => bytes.push(b'\r'),
            b't' => bytes.push(b'\t'),
            b'u' => {
                let code = self.parse_hex4()?;
                let character = char::from_u32(code).ok_or_else(|| {
                    protocol("websocket string escape is not a Unicode scalar value")
                })?;
                let mut buffer = [0u8; 4];
                bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            }
            other => {
                return Err(protocol(format!(
                    "unsupported websocket string escape {:?}",
                    char::from(other)
                )));
            }
        }
        Ok(())
    }

    /// Parses the four hex digits of a `\uXXXX` escape.
    fn parse_hex4(&mut self) -> Result<u32, DataError> {
        let mut code = 0u32;
        for _ in 0..4 {
            let Some(byte) = self.bump() else {
                return Err(protocol("websocket unicode escape ended early"));
            };
            let digit = char::from(byte)
                .to_digit(16)
                .ok_or_else(|| protocol("websocket unicode escape is not hexadecimal"))?;
            code = code * 16 + digit;
        }
        Ok(code)
    }

    /// Parses a number literal and returns it verbatim.
    fn parse_number(&mut self) -> Result<String, DataError> {
        let start = self.pos;
        while matches!(
            self.peek(),
            Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
        ) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(protocol("websocket number has no digits"));
        }
        let bytes = self
            .bytes
            .get(start..self.pos)
            .ok_or_else(|| protocol("websocket number is out of bounds"))?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| protocol("websocket number is not valid UTF-8"))
    }

    /// Consumes a literal keyword such as `true`.
    fn expect_keyword(&mut self, keyword: &[u8]) -> Result<(), DataError> {
        for expected in keyword {
            match self.bump() {
                Some(byte) if byte == *expected => {}
                Some(byte) => {
                    return Err(protocol(format!(
                        "expected {:?} in a websocket keyword, found {:?}",
                        char::from(*expected),
                        char::from(byte)
                    )));
                }
                None => return Err(protocol("websocket keyword ended early")),
            }
        }
        Ok(())
    }
}

/// Builds a protocol error.
fn protocol(message: impl Into<String>) -> DataError {
    DataError::Protocol {
        message: message.into(),
    }
}

/// Builds a sanitized venue error: one line, bounded, no secrets.
fn venue_error(message: &str) -> DataError {
    DataError::Venue {
        venue: ProviderId::Kraken,
        message: sanitize(message),
    }
}

/// Collapses a message into a single bounded, control-free line.
fn sanitize(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut characters = collapsed.chars();
    let head: String = characters
        .by_ref()
        .take(MAX_ERROR_SNIPPET_CHARS)
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    if head.is_empty() {
        return "<no detail>".to_owned();
    }
    if characters.next().is_some() {
        return format!("{head}…");
    }
    head
}

/// Clamps a base delay to at least one millisecond.
fn clamp_base(base: Duration) -> Duration {
    base.max(Duration::from_millis(1))
}

/// Clamps a jitter ratio into `0..=1`, mapping `NaN` to `0`.
fn clamp_ratio(ratio: f64) -> f64 {
    if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Deterministic entropy in `0..1` derived from the injected clock.
///
/// A simulated clock yields a constant value, which keeps tests deterministic; a
/// wall clock yields a varying one, which spreads reconnects from several
/// processes.
#[allow(clippy::cast_precision_loss)] // the dividend is below 1e6, exact in f64
fn entropy_from(clock: &dyn Clock) -> f64 {
    let nanos = clock.now().as_nanosecond();
    let fraction = nanos.rem_euclid(1_000_000);
    fraction as f64 / 1_000_000.0
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn rejects_a_payload_nested_far_past_the_depth_cap() {
        // 10,000 levels: without a depth guard this overflows the stack.
        let payload = format!("{}1{}", "[".repeat(10_000), "]".repeat(10_000));
        let error = RawReader::new(&payload)
            .parse_frame()
            .expect_err("deep nesting must be rejected");

        assert!(matches!(error, DataError::Protocol { .. }));
        assert!(
            error.to_string().contains("nesting depth"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn accepts_nesting_at_the_cap_and_rejects_one_level_past_it() {
        let at_cap = format!(
            "{}1{}",
            "[".repeat(MAX_JSON_DEPTH),
            "]".repeat(MAX_JSON_DEPTH)
        );
        assert!(RawReader::new(&at_cap).parse_frame().is_ok());

        let over = format!(
            "{}1{}",
            "[".repeat(MAX_JSON_DEPTH + 1),
            "]".repeat(MAX_JSON_DEPTH + 1)
        );
        assert!(RawReader::new(&over).parse_frame().is_err());
    }
}
