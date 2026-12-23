//! Hyperliquid WebSocket adapter: public streaming market data.
//!
//! Hyperliquid streams public market data over one unauthenticated WebSocket at
//! `wss://api.hyperliquid.xyz/ws` (testnet:
//! `wss://api.hyperliquid-testnet.xyz/ws`). Every server message is an envelope,
//! `{"channel": "<name>", "data": <payload>}`, and every successful subscription
//! is acknowledged with a `subscriptionResponse` envelope. This adapter
//! implements the streaming half of [`MarketDataSource`]:
//!
//! | Channel | Adapter output | Notes |
//! | --- | --- | --- |
//! | `allMids` | [`Tick`] | Mid price only; `bid`/`ask` stay `None`; opt-in, being deprecated |
//! | `fastAssetCtxs` | [`Tick`] | Mid price only, from base64 raw deflate; the default mid feed |
//! | `trades` | [`Trade`] | One event per print, exact `px`/`sz` |
//! | `l2` | [`BookSnapshot`] | 20 levels per side, kept from an image and its changes, about twice a second |
//! | `l2Book` | [`BookSnapshot`] | The same book in full, every 18 s |
//! | `candle` | [`Bar`] | The venue's last frame for an interval, once that interval has closed |
//!
//! No credentials are involved: market data is public, the handshake carries no
//! auth header, and this adapter never subscribes to an account or user channel.
//!
//! # Invariants
//!
//! - Prices and sizes arrive as JSON strings and are parsed into exact
//!   [`Price`]/[`Qty`] values; money never passes through `f64`.
//! - `allMids` and `fastAssetCtxs` have no venue timestamp, so their [`Tick`]s
//!   carry `venue_time: None` and only `received_at`; inventing an exchange
//!   time would be a lie.
//! - Only requested coins are parsed. An `allMids` or `fastAssetCtxs` payload
//!   carries thousands of coins (spot pairs, builder-deployed perps); every one
//!   outside the request is ignored, including its value.
//! - `fastAssetCtxs` is inflated under a hard cap
//!   ([`MAX_FAST_ASSET_CTXS_BYTES`]) so a small compressed frame cannot exhaust
//!   memory. Only its `midPx` becomes a price: `markPx` is the venue's funding
//!   and liquidation price, not a quote, so a mark-only entry yields no tick.
//! - A consumer always gets whole books, never a change to one. The adapter keeps
//!   the book of `l2` itself and checks it against every full one of `l2Book`; a
//!   book that is wrong is given up and asked for again on the same connection.
//!   Nothing is kept across a reconnect. When a REST adapter is injected, a fresh
//!   `l2Book` snapshot is fetched for every symbol on each connect and published
//!   before any WebSocket image is trusted; images stamped older than the REST
//!   snapshot are dropped.
//! - The first `trades` message of a coin on a connection is its last 30 prints,
//!   however old they are: on a quiet market nearly two hours, and after a
//!   reconnect mostly prints that were published before (measured 2026-12-23).
//!   A consumer prices, fills and builds bars with a [`Trade`] as it arrives, so
//!   that message is left out. What traded while there was no connection is not
//!   published, as on Kraken, where the adapter asks for no snapshot.
//! - Candle messages carry the forming bar as well as closed ones. Hyperliquid
//!   never re-sends an interval once it has moved on, so a [`Bar`] is published
//!   when the venue's next interval starts (the stored bar is then final) or when
//!   the clock reaches that bar's close, whichever comes first. The forming bar
//!   itself never reaches a consumer (golden rule 4: no lookahead), and a bar is
//!   published at most once.
//! - A malformed payload fails closed: [`WsMessageParser::parse`] returns
//!   [`DataError::Protocol`] and the subscribe loop logs and skips the message.
//!   Nothing is ever fabricated to fill a gap.
//! - Disconnects reconnect with exponential backoff and jitter
//!   ([`ReconnectPolicy`]), resubscribe from the local registry, and resync the
//!   book from REST first. Every attempt is logged with its reason.
//!
//! # Reconnect policy
//!
//! [`ReconnectPolicy::next_delay`] is pure: given an attempt index and an
//! entropy value in `0..=1` it returns the delay for that attempt, capped at
//! `max`. Delays shrink by at most `jitter_ratio`, so a jittered delay is never
//! zero and a broken connection cannot hot-loop. [`Backoff`] owns the attempt
//! counter and resets it once a session has delivered at least one server
//! message — a connection that is accepted and closed before acknowledging
//! anything keeps escalating instead of retrying at the base delay forever.
//!
//! # Live verification
//!
//! `tests/hyperliquid_ws.rs` drives everything here against a local
//! `tokio::net::TcpListener` and recorded fixture frames; no test opens a socket
//! to the venue. One `#[ignore]`d smoke test can be run on demand against the
//! public endpoint.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::Read;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ap_core::enums::{OrderSide, ProviderId, Timeframe};
use ap_core::{Clock, Price, Qty, WallClock};
use async_trait::async_trait;
use flate2::read::DeflateDecoder;
use futures::stream::Stream;
use futures::{Sink, SinkExt, StreamExt};
use jiff::Timestamp;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, instrument, warn};

use crate::source::{DataError, MarketDataSource, validate_depth, validate_symbols};
use crate::types::{
    BackfillRequest, Bar, BookLevel, BookSnapshot, Capabilities, MarketEvent, Tick, Trade,
};

use super::book::{BookChange, KeptBooks};
use super::rest::{HyperliquidRest, MIN_VENUE_MILLIS};

/// WebSocket endpoint of Hyperliquid mainnet.
pub const HYPERLIQUID_WS_MAINNET: &str = "wss://api.hyperliquid.xyz/ws";

/// WebSocket endpoint of Hyperliquid testnet.
///
/// The testnet universe and liquidity differ from mainnet, so it is an
/// execution-path target, never a data substitute (safety skill §1).
pub const HYPERLIQUID_WS_TESTNET: &str = "wss://api.hyperliquid-testnet.xyz/ws";

/// Book depth kept per side.
///
/// Hyperliquid pushes at most 20 levels per side; a longer side is truncated to
/// the best 20 rather than passed through inconsistently.
pub const WS_BOOK_DEPTH: usize = 20;

/// Largest inflated `fastAssetCtxs` payload, in bytes.
///
/// The payload is raw deflate, so a few kilobytes on the wire could inflate to
/// gigabytes. Full snapshots measured on 2026-12-16 inflated to about 98 KB on
/// mainnet (2206 coins) and 189 KB on testnet (4399 coins); 4 MiB leaves over
/// 20x headroom for either universe to grow while bounding memory. A payload
/// past the cap fails closed instead of inflating on. A compressed `l2` change,
/// which is far smaller, has the same cap.
pub const MAX_FAST_ASSET_CTXS_BYTES: usize = 4 * 1024 * 1024;

/// Ping payload. The venue closes a connection that has been silent for 60 s and
/// answers `{"method":"ping"}` with a `pong` envelope.
const PING_FRAME: &str = r#"{"method":"ping"}"#;

/// Default heartbeat period. Sending unconditionally every 30 s is simpler than
/// reasoning about which channels are quiet (P2-venues §1.4).
const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(30);

/// Timeout for one WebSocket write. Every external call has a deadline.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Cap on how much of a transport error is carried into [`DataError`].
const MAX_ERROR_SNIPPET_CHARS: usize = 200;

/// One kind of data to subscribe to.
///
/// The channel name is isolated here so the venue's deprecation of `allMids` in
/// favour of `fastAssetCtxs` stayed a one-variant change rather than a rewrite
/// (P2-venues §1.4, `B-07`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WsChannel {
    /// `allMids`: one mid price per coin, pushed on every block. Normalized to
    /// [`Tick`] with `bid`/`ask` left `None`. The venue is deprecating it in
    /// favour of [`WsChannel::FastAssetCtxs`] (`B-07`); it stays available as
    /// an explicit opt-in.
    AllMids,
    /// `fastAssetCtxs`: one global subscription that pushes every coin's mid and
    /// mark as a base64 raw-deflate JSON object (a full snapshot first, then only
    /// the coins that changed). Normalized to [`Tick`] from `midPx` alone.
    FastAssetCtxs,
    /// `trades`: executed prints for one coin. Normalized one [`Trade`] per item.
    Trades,
    /// `l2` and `l2Book`: the book of one coin, 20 levels per side. The first
    /// sends an image and then every change, the second the full book every 18
    /// seconds, which is what the changes are checked against. Normalized to
    /// [`BookSnapshot`].
    Book,
    /// `candle`: the forming and just-closed bar for one interval. Normalized to
    /// [`Bar`] only when closed.
    Candle(Timeframe),
}

impl WsChannel {
    /// The venue channel name, as it appears in the envelope and in logs. A
    /// [`WsChannel::Book`] goes by the one that has the full book.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AllMids => "allMids",
            Self::FastAssetCtxs => "fastAssetCtxs",
            Self::Trades => "trades",
            Self::Book => "l2Book",
            Self::Candle(_) => "candle",
        }
    }

    /// Whether every coin has a subscription of its own.
    ///
    /// `allMids` and `fastAssetCtxs` are single global subscriptions; every other
    /// channel names one coin.
    #[must_use]
    pub const fn is_per_coin(self) -> bool {
        !matches!(self, Self::AllMids | Self::FastAssetCtxs)
    }

    /// The candle interval, or `None` for a non-candle channel.
    #[must_use]
    pub const fn timeframe(self) -> Option<Timeframe> {
        match self {
            Self::Candle(timeframe) => Some(timeframe),
            _ => None,
        }
    }
}

impl fmt::Display for WsChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The set of channels a [`HyperliquidWs`] subscribes to.
///
/// [`WsChannels::defaults`] is `fastAssetCtxs` + `trades` + the book, which is
/// what the engine wants for live quotes; a candle channel is opt-in because
/// each one is an extra subscription and an extra bar stream to deduplicate.
///
/// Insertion order is preserved and the set is duplicate-free, so the subscribe
/// frames are deterministic — a test can assert the exact sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsChannels {
    channels: Vec<WsChannel>,
}

impl WsChannels {
    /// An empty set. [`HyperliquidWs::subscribe`] rejects it.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            channels: Vec::new(),
        }
    }

    /// `fastAssetCtxs` + `trades` + the book (`l2` + `l2Book`).
    ///
    /// `fastAssetCtxs` replaced `allMids` here (`B-07`): the venue is
    /// deprecating `allMids`, and a 30 s mainnet probe saw `fastAssetCtxs` push
    /// 87 times against 30 for `allMids`, so mids arrive about three times as
    /// often.
    #[must_use]
    pub fn defaults() -> Self {
        Self::empty()
            .with(WsChannel::FastAssetCtxs)
            .with(WsChannel::Trades)
            .with(WsChannel::Book)
    }

    /// Adds `channel` unless it is already present.
    #[must_use]
    pub fn with(mut self, channel: WsChannel) -> Self {
        if !self.channels.contains(&channel) {
            self.channels.push(channel);
        }
        self
    }

    /// Removes `channel` if present.
    #[must_use]
    pub fn without(mut self, channel: WsChannel) -> Self {
        self.channels.retain(|present| *present != channel);
        self
    }

    /// Adds one candle channel for `timeframe`.
    #[must_use]
    pub fn with_candle(self, timeframe: Timeframe) -> Self {
        self.with(WsChannel::Candle(timeframe))
    }

    /// Whether `channel` is configured.
    #[must_use]
    pub fn contains(&self, channel: WsChannel) -> bool {
        self.channels.contains(&channel)
    }

    /// Whether any candle channel is configured.
    #[must_use]
    pub fn has_candle(&self) -> bool {
        self.channels
            .iter()
            .any(|channel| matches!(channel, WsChannel::Candle(_)))
    }

    /// The configured candle intervals, in insertion order.
    pub fn candles(&self) -> impl Iterator<Item = Timeframe> + '_ {
        self.channels
            .iter()
            .filter_map(|channel| channel.timeframe())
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
/// The delay for attempt `n` is `base * 2^n`, capped at `max`, then multiplied by
/// `1 - jitter_ratio + jitter_ratio * entropy`. With the default
/// `jitter_ratio = 0.5` a delay therefore lands in `[raw/2, raw]`: jitter spreads
/// reconnect storms without ever producing a zero delay.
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

/// Hyperliquid WebSocket market-data adapter.
///
/// The adapter is transport plus normalization. It owns the URL, the channel
/// set, an injectable [`Clock`] (for `received_at` and closed-bar decisions), and
/// optionally a [`HyperliquidRest`] used for `backfill`, `snapshot_book`, and the
/// post-reconnect book resync. It holds no mutable state, so one instance can
/// serve concurrent `subscribe` calls.
#[derive(Debug)]
pub struct HyperliquidWs {
    url: String,
    clock: Arc<dyn Clock>,
    channels: WsChannels,
    rest: Option<Arc<HyperliquidRest>>,
    policy: ReconnectPolicy,
    ping_interval: Option<Duration>,
}

impl HyperliquidWs {
    /// Creates an adapter for Hyperliquid mainnet.
    #[must_use]
    pub fn new() -> Self {
        Self::with_url(HYPERLIQUID_WS_MAINNET)
    }

    /// Creates an adapter for Hyperliquid testnet.
    #[must_use]
    pub fn testnet() -> Self {
        Self::with_url(HYPERLIQUID_WS_TESTNET)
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
            ping_interval: Some(DEFAULT_PING_INTERVAL),
        }
    }

    /// Replaces the clock; the seam tests use to pin `now`.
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

    /// Injects the REST adapter used by `backfill`, `snapshot_book`, and the
    /// post-reconnect book resync.
    #[must_use]
    pub fn with_rest(mut self, rest: Arc<HyperliquidRest>) -> Self {
        self.rest = Some(rest);
        self
    }

    /// Replaces the reconnect policy.
    #[must_use]
    pub fn with_reconnect_policy(mut self, policy: ReconnectPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Sets the heartbeat period. [`Duration::ZERO`] disables pings (tests).
    #[must_use]
    pub fn with_ping_interval(mut self, interval: Duration) -> Self {
        self.ping_interval = (!interval.is_zero()).then_some(interval);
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
        parser: &WsMessageParser,
        frames: &[String],
        symbols: &[String],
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
            "hyperliquid websocket connected"
        );

        let (mut writer, reader) = socket.split();
        // A change on this connection says nothing about a book of the last one.
        *parser.kept_books() = KeptBooks::default();
        for frame in frames {
            if let Err(error) = write_frame(&mut writer, Message::text(frame.clone())).await {
                return SessionEnd::failed(error);
            }
        }

        let books = match self.resync_books(symbols, sink, shutdown).await {
            Ok(books) => books,
            Err(end) => return end,
        };

        Exchange {
            parser,
            books,
            tape: TapeState::default(),
            sink,
            shutdown,
            ping_interval: self.ping_interval,
        }
        .run(&mut writer, reader)
        .await
    }

    /// Replaces any book state from a previous connection with a REST snapshot.
    ///
    /// Both book channels start with a full image, so there is nothing to merge;
    /// but an image from the socket can still be older than reality, so this
    /// fetches a snapshot per symbol and records its venue time as a floor.
    /// Images stamped before the floor are dropped. A failed snapshot withholds
    /// that symbol's images until the next reconnect rather than trusting an
    /// unverified book.
    async fn resync_books(
        &self,
        symbols: &[String],
        sink: &mpsc::Sender<MarketEvent>,
        shutdown: &mut watch::Receiver<bool>,
    ) -> Result<BookState, SessionEnd> {
        let mut state = BookState {
            gated: self.channels.contains(WsChannel::Book) && self.rest.is_some(),
            ..BookState::default()
        };
        if !state.gated {
            // Without a REST adapter the first image of the socket is the book.
            return Ok(state);
        }
        let Some(rest) = self.rest.as_ref() else {
            return Ok(state);
        };

        // Fetch the snapshots concurrently so a slow venue cannot keep the
        // connection idle past its heartbeat window, then publish in the
        // caller's symbol order.
        let snapshots = futures::future::join_all(
            symbols
                .iter()
                .map(|symbol| rest.snapshot_book(symbol, WS_BOOK_DEPTH)),
        )
        .await;

        for (symbol, snapshot) in symbols.iter().zip(snapshots) {
            match snapshot {
                Ok(book) => {
                    if let Some(venue_time) = book.venue_time {
                        state
                            .floors
                            .insert(symbol.clone(), venue_time.as_millisecond());
                    }
                    state.ready.insert(symbol.clone());
                    match send_event(sink, shutdown, MarketEvent::BookSnapshot(book)).await {
                        SendOutcome::Sent => {}
                        SendOutcome::Closed => return Err(SessionEnd::SinkClosed),
                        SendOutcome::Shutdown => return Err(SessionEnd::Shutdown),
                    }
                }
                Err(error) => warn!(
                    symbol = %symbol,
                    error = %error,
                    "hyperliquid book resync failed; the book is withheld for this symbol \
                     until the next reconnect"
                ),
            }
        }
        Ok(state)
    }
}

impl Default for HyperliquidWs {
    /// Same as [`HyperliquidWs::new`]: Hyperliquid mainnet.
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MarketDataSource for HyperliquidWs {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            book: self.channels.contains(WsChannel::Book) || self.rest.is_some(),
            trades: self.channels.contains(WsChannel::Trades),
            streaming: true,
            candles: self.channels.has_candle() || self.rest.is_some(),
            funding: false,
            open_interest: false,
            unofficial: false,
        }
    }

    #[instrument(skip(self, sink, shutdown), fields(venue = "HYPERLIQUID", symbols = symbols.len(), channels = self.channels.len()))]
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
        // Validate every symbol and interval, and build the parser, before the
        // first connect: a bad request must never open a socket.
        let symbols = dedupe_symbols(symbols);
        let parser = WsMessageParser::new(&symbols, &self.channels, Arc::clone(&self.clock))?;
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
                .run_session(&parser, &frames, &symbols, &sink, &mut shutdown)
                .await
            {
                SessionEnd::Shutdown | SessionEnd::SinkClosed => return Ok(()),
                SessionEnd::Failed { error, delivered } => {
                    if delivered {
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
                        "hyperliquid websocket disconnected; reconnecting after backoff"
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

    /// Delegates to the injected [`HyperliquidRest`], or reports the missing
    /// capability. The WebSocket itself streams no history.
    async fn backfill(&self, request: &BackfillRequest) -> Result<Vec<Bar>, DataError> {
        match self.rest.as_ref() {
            Some(rest) => rest.backfill(request).await,
            None => Err(DataError::UnsupportedCapability {
                capability: crate::types::Capability::Candles,
            }),
        }
    }

    /// Delegates to the injected [`HyperliquidRest`], or reports the missing
    /// capability.
    async fn snapshot_book(&self, symbol: &str, depth: usize) -> Result<BookSnapshot, DataError> {
        validate_depth(depth)?;
        match self.rest.as_ref() {
            Some(rest) => rest.snapshot_book(symbol, depth).await,
            None => Err(DataError::UnsupportedCapability {
                capability: crate::types::Capability::Book,
            }),
        }
    }
}

/// One active connection's read loop, with the state it needs.
struct Exchange<'a> {
    parser: &'a WsMessageParser,
    books: BookState,
    tape: TapeState,
    sink: &'a mpsc::Sender<MarketEvent>,
    shutdown: &'a mut watch::Receiver<bool>,
    ping_interval: Option<Duration>,
}

impl Exchange<'_> {
    /// Reads, pings, and publishes until the connection or the caller ends.
    async fn run<W, R>(mut self, writer: &mut W, mut reader: R) -> SessionEnd
    where
        W: Sink<Message, Error = WsError> + Unpin,
        R: Stream<Item = Result<Message, WsError>> + Unpin,
    {
        let mut ping = self.ping_interval.map(tokio::time::interval);
        if let Some(ticker) = ping.as_mut() {
            ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
            // The first tick of an interval completes immediately; consume it so
            // the first ping lands one full period after connecting.
            ticker.tick().await;
        }

        let mut delivered = false;
        loop {
            tokio::select! {
                biased;
                result = self.shutdown.changed() => {
                    if result.is_err() || *self.shutdown.borrow() {
                        let _ = write_frame(writer, Message::Close(None)).await;
                        return SessionEnd::Shutdown;
                    }
                }
                () = self.sink.closed() => {
                    let _ = write_frame(writer, Message::Close(None)).await;
                    return SessionEnd::SinkClosed;
                }
                () = tick(&mut ping) => {
                    if let Err(error) = write_frame(writer, Message::text(PING_FRAME)).await {
                        return SessionEnd::Failed { error, delivered };
                    }
                    debug!("hyperliquid websocket ping sent");
                }
                message = reader.next() => {
                    match message {
                        None => {
                            return SessionEnd::Failed {
                                error: venue_error("websocket stream ended without a close frame"),
                                delivered,
                            };
                        }
                        Some(Err(error)) => {
                            return SessionEnd::Failed {
                                error: venue_error(&format!("websocket read failed: {error}")),
                                delivered,
                            };
                        }
                        Some(Ok(message)) => {
                            delivered = true;
                            match message {
                                Message::Text(text) => {
                                    if let Err(end) = self.publish(text.as_str()).await {
                                        return end;
                                    }
                                    for frame in self.parser.image_requests() {
                                        if let Err(error) =
                                            write_frame(writer, Message::text(frame)).await
                                        {
                                            return SessionEnd::Failed { error, delivered };
                                        }
                                    }
                                }
                                Message::Binary(payload) => debug!(
                                    bytes = payload.len(),
                                    "ignoring a binary hyperliquid websocket frame"
                                ),
                                Message::Ping(payload) => {
                                    if let Err(error) =
                                        write_frame(writer, Message::Pong(payload)).await
                                    {
                                        return SessionEnd::Failed { error, delivered };
                                    }
                                }
                                Message::Pong(_) => {}
                                Message::Close(frame) => {
                                    return SessionEnd::Failed {
                                        error: venue_error(&format!(
                                            "websocket closed by the server: {frame:?}"
                                        )),
                                        delivered,
                                    };
                                }
                                Message::Frame(_) => debug!("ignoring a raw websocket frame"),
                            }
                        }
                    }
                }
            }
        }
    }

    /// Publishes what one text message says, or tells why the session is over.
    async fn publish(&mut self, text: &str) -> Result<(), SessionEnd> {
        let events = match self.parser.parse(text) {
            Ok(events) => events,
            Err(error) => {
                warn!(error = %error, "dropping a malformed hyperliquid websocket message");
                return Ok(());
            }
        };
        for event in self.tape.without_backlog(events) {
            if let MarketEvent::BookSnapshot(book) = &event
                && !self.books.accepts(book)
            {
                debug!(symbol = %book.symbol, "dropping a book older than the REST resync");
                continue;
            }
            match send_event(self.sink, self.shutdown, event).await {
                SendOutcome::Sent => {}
                SendOutcome::Closed => return Err(SessionEnd::SinkClosed),
                SendOutcome::Shutdown => return Err(SessionEnd::Shutdown),
            }
        }
        Ok(())
    }
}

/// Book state for one connection: what may be trusted, and since when.
#[derive(Debug, Default)]
struct BookState {
    /// `true` when a REST snapshot must arrive before any WebSocket image.
    gated: bool,
    /// Symbols whose REST snapshot arrived.
    ready: HashSet<String>,
    /// Venue time of the REST snapshot per symbol, in Unix milliseconds.
    floors: HashMap<String, i64>,
}

impl BookState {
    /// Whether a book of the socket may be published.
    fn accepts(&self, book: &BookSnapshot) -> bool {
        if self.gated && !self.ready.contains(&book.symbol) {
            return false;
        }
        match self.floors.get(&book.symbol) {
            // An image without a venue time cannot be proven newer than the
            // snapshot, so it is dropped while a floor is in force.
            Some(floor) => book
                .venue_time
                .is_some_and(|venue_time| venue_time.as_millisecond() >= *floor),
            None => true,
        }
    }
}

/// Which coins have had their first `trades` message on one connection.
#[derive(Debug, Default)]
struct TapeState {
    /// Symbols whose backlog has arrived; their next trades are new.
    started: HashSet<String>,
}

impl TapeState {
    /// `events` of one message, without the prints from before the subscription.
    ///
    /// The venue does not mark them. It sends them once per coin, right after it
    /// has acknowledged the subscription and before any new print. A coin that
    /// has never traded has none, and loses its very first print here.
    fn without_backlog(&mut self, mut events: Vec<MarketEvent>) -> Vec<MarketEvent> {
        let mut first = HashSet::new();
        for event in &events {
            if let MarketEvent::Trade(trade) = event
                && !self.started.contains(&trade.symbol)
            {
                first.insert(trade.symbol.clone());
            }
        }
        if first.is_empty() {
            return events;
        }
        let before = events.len();
        events.retain(
            |event| !matches!(event, MarketEvent::Trade(trade) if first.contains(&trade.symbol)),
        );
        debug!(
            symbols = ?first,
            trades = before - events.len(),
            "leaving out trades from before the hyperliquid subscription"
        );
        self.started.extend(first);
        events
    }
}

/// Why a session ended.
#[derive(Debug)]
enum SessionEnd {
    /// The caller asked to stop.
    Shutdown,
    /// The event receiver was dropped.
    SinkClosed,
    /// Transport or protocol failure; reconnect.
    Failed {
        /// What went wrong, already sanitized.
        error: DataError,
        /// Whether the session delivered at least one server message.
        delivered: bool,
    },
}

impl SessionEnd {
    /// A failure before any message was delivered.
    fn failed(error: DataError) -> Self {
        Self::Failed {
            error,
            delivered: false,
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

/// Waits for the next heartbeat tick, or forever when pings are disabled.
async fn tick(interval: &mut Option<tokio::time::Interval>) {
    match interval {
        Some(ticker) => {
            ticker.tick().await;
        }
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
/// The bytes match the documented payloads exactly: `serde_json`'s object order
/// is alphabetical, which would emit `{"coin":...,"type":...}`, so the frames are
/// assembled from a fixed template with JSON-quoted values.
fn subscribe_frames(symbols: &[String], channels: &WsChannels) -> Result<Vec<String>, DataError> {
    let mut frames = Vec::with_capacity(symbols.len() * channels.len());
    for channel in channels {
        match channel {
            WsChannel::AllMids => frames
                .push(r#"{"method":"subscribe","subscription":{"type":"allMids"}}"#.to_owned()),
            WsChannel::FastAssetCtxs => frames.push(
                r#"{"method":"subscribe","subscription":{"type":"fastAssetCtxs"}}"#.to_owned(),
            ),
            WsChannel::Trades | WsChannel::Book => {
                let kind = channel.as_str();
                for symbol in symbols {
                    let coin = HyperliquidRest::coin_for_symbol(symbol)?;
                    if *channel == WsChannel::Book {
                        frames.push(l2_frame("subscribe", coin));
                    }
                    frames.push(format!(
                        r#"{{"method":"subscribe","subscription":{{"type":"{kind}","coin":{coin}}}}}"#,
                        coin = quoted(coin)
                    ));
                }
            }
            WsChannel::Candle(timeframe) => {
                let interval =
                    interval_for(*timeframe).ok_or_else(|| DataError::InvalidRequest {
                        field: "timeframe",
                        reason: format!("{timeframe:?} is not a Hyperliquid candle interval"),
                    })?;
                for symbol in symbols {
                    let coin = HyperliquidRest::coin_for_symbol(symbol)?;
                    frames.push(format!(
                        r#"{{"method":"subscribe","subscription":{{"type":"candle","coin":{coin},"interval":{interval}}}}}"#,
                        coin = quoted(coin),
                        interval = quoted(interval)
                    ));
                }
            }
        }
    }
    Ok(frames)
}

/// The frame that starts or ends the `l2` channel of `coin`. The venue answers a
/// new subscription with a full image.
fn l2_frame(method: &str, coin: &str) -> String {
    format!(
        r#"{{"method":"{method}","subscription":{{"type":"l2","c":{coin}}}}}"#,
        coin = quoted(coin)
    )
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

/// Market-data interval string for a [`Timeframe`], or `None` when the venue has
/// no such candle interval.
const fn interval_for(timeframe: Timeframe) -> Option<&'static str> {
    match timeframe {
        Timeframe::M1 => Some("1m"),
        Timeframe::M5 => Some("5m"),
        Timeframe::M15 => Some("15m"),
        Timeframe::H1 => Some("1h"),
        Timeframe::H4 => Some("4h"),
        Timeframe::D1 => Some("1d"),
        // `Timeframe` is `#[non_exhaustive]`: a variant added later must fail
        // closed rather than guess an interval.
        _ => None,
    }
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

/// Converts an epoch-millisecond venue stamp, rejecting second-scale values.
fn venue_instant(millis: i64, field: &'static str) -> Result<Timestamp, DataError> {
    if millis < MIN_VENUE_MILLIS {
        return Err(protocol(format!(
            "{field} {millis} is below the millisecond floor"
        )));
    }
    Timestamp::from_millisecond(millis)
        .map_err(|error| protocol(format!("{field} {millis}: {error}")))
}

/// Builds a protocol error.
fn protocol(message: impl Into<String>) -> DataError {
    DataError::Protocol {
        message: message.into(),
    }
}

/// Decodes standard, padded base64 (RFC 4648 section 4) strictly: a length that
/// is not a multiple of four, a byte outside the alphabet, or padding anywhere
/// but the end of the last group is a protocol error.
fn decode_base64(encoded: &str, channel: &str) -> Result<Vec<u8>, DataError> {
    let bytes = encoded.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err(protocol(format!(
            "{channel} data is not padded base64 (length {})",
            bytes.len()
        )));
    }
    let (groups, _) = bytes.as_chunks::<4>();
    let mut decoded = Vec::with_capacity(groups.len() * 3);
    for (index, group) in groups.iter().enumerate() {
        let padding = group.iter().rev().take_while(|byte| **byte == b'=').count();
        if padding > 2 || (padding > 0 && index + 1 != groups.len()) {
            return Err(protocol(format!(
                "{channel} data has misplaced base64 padding"
            )));
        }
        let mut bits = 0_u32;
        for (slot, byte) in group.iter().take(4 - padding).enumerate() {
            let Some(value) = base64_value(*byte) else {
                return Err(protocol(format!("{channel} data is not base64")));
            };
            bits |= u32::from(value) << (18 - 6 * slot);
        }
        // `bits` holds the group's 24 bits in its low three bytes.
        decoded.extend_from_slice(&bits.to_be_bytes()[1..4 - padding]);
    }
    Ok(decoded)
}

/// The 6-bit value of one standard-alphabet base64 character.
const fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Unpacks the raw-deflate payload that `channel` sends as base64, refusing to
/// grow past [`MAX_FAST_ASSET_CTXS_BYTES`] so a tiny frame cannot exhaust memory.
fn inflate(encoded: &str, channel: &str) -> Result<Vec<u8>, DataError> {
    let compressed = decode_base64(encoded, channel)?;
    // Read one byte past the cap so "exactly the cap" and "over it" differ.
    let limit = u64::try_from(MAX_FAST_ASSET_CTXS_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut body = Vec::new();
    DeflateDecoder::new(compressed.as_slice())
        .take(limit)
        .read_to_end(&mut body)
        .map_err(|error| protocol(format!("{channel} data is not raw deflate: {error}")))?;
    if body.len() > MAX_FAST_ASSET_CTXS_BYTES {
        return Err(protocol(format!(
            "{channel} payload inflates past {MAX_FAST_ASSET_CTXS_BYTES} bytes"
        )));
    }
    Ok(body)
}

/// Builds a sanitized venue error: one line, bounded, no secrets.
fn venue_error(message: &str) -> DataError {
    DataError::Venue {
        venue: ProviderId::Hyperliquid,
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

/// Deserializes one channel payload without cloning the envelope.
fn parse_into<T>(data: &Value, shape: &'static str) -> Result<T, DataError>
where
    T: DeserializeOwned,
{
    T::deserialize(data).map_err(|error| protocol(format!("{shape} payload: {error}")))
}

/// One `{channel, data}` server envelope.
#[derive(Debug, Deserialize)]
struct WireEnvelope {
    channel: String,
    #[serde(default)]
    data: Value,
}

/// Converts Hyperliquid WebSocket envelopes into normalized events.
///
/// The parser is the testable seam: it holds the coin-to-symbol map, the candle
/// targets, the books kept from `l2`, and the clock, and performs no I/O.
/// [`HyperliquidWs::subscribe`] builds one per call and uses it for every message.
#[derive(Debug)]
pub struct WsMessageParser {
    clock: Arc<dyn Clock>,
    symbol_by_coin: BTreeMap<String, String>,
    candle_targets: Vec<CandleTarget>,
    candles: Mutex<CandleState>,
    books: Mutex<KeptBooks>,
}

/// The forming candle per `(symbol, timeframe)`, and the open time of the last
/// bar published for it.
///
/// The venue pushes the forming candle repeatedly and never re-sends it after
/// the interval ends, so closing a bar needs the previous frame: it is held here
/// until the venue moves to the next interval (or the clock reaches its close)
/// and then published once. `published_through` keeps a closed bar final: a late
/// frame for an interval already published is dropped instead of reopening it.
#[derive(Debug, Default)]
struct CandleState {
    forming: BTreeMap<(String, Timeframe), Bar>,
    published_through: BTreeMap<(String, Timeframe), i64>,
}

/// One requested candle subscription: a coin and its interval.
#[derive(Debug, Clone)]
struct CandleTarget {
    coin: String,
    timeframe: Timeframe,
}

impl WsMessageParser {
    /// Builds a parser for `symbols` and the configured `channels`.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] naming `symbols` when the list is
    /// empty or contains a blank entry, and naming `symbol` when an entry is not
    /// in the explicit Hyperliquid symbol table.
    pub fn new(
        symbols: &[String],
        channels: &WsChannels,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, DataError> {
        validate_symbols(symbols)?;
        let mut symbol_by_coin = BTreeMap::new();
        for symbol in symbols {
            let coin = HyperliquidRest::coin_for_symbol(symbol)?;
            symbol_by_coin.insert(coin.to_owned(), symbol.clone());
        }
        let candle_targets = channels
            .candles()
            .flat_map(|timeframe| {
                symbol_by_coin.keys().map(move |coin| CandleTarget {
                    coin: coin.clone(),
                    timeframe,
                })
            })
            .collect();
        Ok(Self {
            clock,
            symbol_by_coin,
            candle_targets,
            candles: Mutex::new(CandleState::default()),
            books: Mutex::new(KeptBooks::default()),
        })
    }

    /// The books kept from `l2`, tolerating a poisoned lock like
    /// [`candle_state`](Self::candle_state).
    fn kept_books(&self) -> MutexGuard<'_, KeptBooks> {
        self.books
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The frames that ask the venue for a new image of every book given up.
    fn image_requests(&self) -> Vec<String> {
        self.kept_books()
            .take_wanted()
            .iter()
            .filter_map(|symbol| HyperliquidRest::coin_for_symbol(symbol).ok())
            .flat_map(|coin| ["unsubscribe", "subscribe"].map(|method| l2_frame(method, coin)))
            .collect()
    }

    /// The candle state, tolerating a poisoned lock.
    ///
    /// Nothing here panics while the lock is held, so poison can only come from
    /// a panic elsewhere; recovering the state is still better than losing the
    /// feed for the rest of the session.
    fn candle_state(&self) -> MutexGuard<'_, CandleState> {
        self.candles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Parses one WebSocket text message into zero or more events.
    ///
    /// A message that carries no publishable event (acknowledgements, pongs,
    /// unknown channels, dropped forming bars or empty books) yields an empty
    /// vector.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Protocol`] when the text is not a JSON envelope, when
    /// a requested coin's value is not the documented shape, or when a level,
    /// trade, or candle cannot be parsed exactly. Nothing is fabricated and a
    /// partial message is never published.
    pub fn parse(&self, text: &str) -> Result<Vec<MarketEvent>, DataError> {
        let envelope: WireEnvelope = serde_json::from_str(text).map_err(|error| {
            protocol(format!("websocket message is not a JSON envelope: {error}"))
        })?;

        match envelope.channel.as_str() {
            "allMids" => self.parse_all_mids(&envelope.data),
            "fastAssetCtxs" => self.parse_fast_asset_ctxs(&envelope.data),
            "trades" => self.parse_trades(&envelope.data),
            "l2" => self.parse_l2(&envelope.data),
            "l2Book" => self.parse_book(&envelope.data),
            "candle" => self.parse_candles(&envelope.data),
            "subscriptionResponse" | "pong" => Ok(Vec::new()),
            "error" => {
                warn!(
                    detail = %sanitize(&envelope.data.to_string()),
                    "hyperliquid websocket reported an error"
                );
                Ok(Vec::new())
            }
            other => {
                debug!(
                    channel = other,
                    "ignoring an unknown hyperliquid websocket channel"
                );
                Ok(Vec::new())
            }
        }
    }

    /// `{"mids":{"BTC":"..."}}` -> one [`Tick`] per requested coin present.
    fn parse_all_mids(&self, data: &Value) -> Result<Vec<MarketEvent>, DataError> {
        let wire: WireAllMids = parse_into(data, "allMids")?;
        let received_at = self.clock.now();
        let mut events = Vec::new();
        for (coin, symbol) in &self.symbol_by_coin {
            let Some(value) = wire.mids.get(coin) else {
                continue;
            };
            let Some(raw) = value.as_str() else {
                if value.is_null() {
                    // The venue nulls a mid for a market without quotes; that is
                    // "no price", not an error and definitely not zero.
                    continue;
                }
                return Err(protocol(format!(
                    "allMids {coin} is not a decimal string: {value}"
                )));
            };
            events.push(MarketEvent::Tick(Tick {
                symbol: symbol.clone(),
                venue: ProviderId::Hyperliquid,
                last: Some(positive_price(raw, "allMids")?),
                bid: None,
                ask: None,
                bid_qty: None,
                ask_qty: None,
                open_24h: None,
                venue_time: None,
                received_at,
                sequence: None,
            }));
        }
        Ok(events)
    }

    /// `"<base64 raw deflate>"` -> one [`Tick`] per requested coin whose `midPx`
    /// is in this push.
    ///
    /// The first push carries every coin; later pushes carry only the coins that
    /// changed, so an absent coin means "unchanged" and yields nothing rather than
    /// an old price stamped as new. Only `midPx` is published: `markPx` is the
    /// venue's funding and liquidation price, not a quote, so a mark-only entry
    /// and a null mid (a market without quotes) both yield nothing. Values for
    /// unrequested coins are never parsed.
    fn parse_fast_asset_ctxs(&self, data: &Value) -> Result<Vec<MarketEvent>, DataError> {
        let Some(encoded) = data.as_str() else {
            return Err(protocol("fastAssetCtxs data is not a base64 string"));
        };
        let body = inflate(encoded, "fastAssetCtxs")?;
        let contexts = match serde_json::from_slice::<Value>(&body) {
            Ok(Value::Object(contexts)) => contexts,
            Ok(_) => return Err(protocol("fastAssetCtxs payload is not a JSON object")),
            Err(error) => {
                return Err(protocol(format!(
                    "fastAssetCtxs payload is not JSON: {error}"
                )));
            }
        };
        let received_at = self.clock.now();
        let mut events = Vec::new();
        for (coin, symbol) in &self.symbol_by_coin {
            let Some(context) = contexts.get(coin) else {
                continue;
            };
            let Value::Object(fields) = context else {
                return Err(protocol(format!("fastAssetCtxs {coin} is not an object")));
            };
            let raw = match fields.get("midPx") {
                None | Some(Value::Null) => continue,
                Some(Value::String(raw)) => raw,
                Some(_) => {
                    return Err(protocol(format!(
                        "fastAssetCtxs {coin} midPx is not a decimal string"
                    )));
                }
            };
            events.push(MarketEvent::Tick(Tick {
                symbol: symbol.clone(),
                venue: ProviderId::Hyperliquid,
                last: Some(positive_price(raw, "fastAssetCtxs midPx")?),
                bid: None,
                ask: None,
                bid_qty: None,
                ask_qty: None,
                open_24h: None,
                // The push carries no venue timestamp; inventing one would let
                // the clock-skew guard trust a time the venue never sent.
                venue_time: None,
                received_at,
                sequence: None,
            }));
        }
        Ok(events)
    }

    /// `[{"coin":"BTC","side":"A",...}]` -> one [`Trade`] per requested print.
    fn parse_trades(&self, data: &Value) -> Result<Vec<MarketEvent>, DataError> {
        let trades: Vec<WireTrade> = parse_into(data, "trades")?;
        let received_at = self.clock.now();
        let mut events = Vec::with_capacity(trades.len());
        for trade in trades {
            let Some(symbol) = self.symbol_by_coin.get(&trade.coin) else {
                continue;
            };
            let side = match trade.side.as_str() {
                "B" => OrderSide::Buy,
                "A" => OrderSide::Sell,
                other => {
                    return Err(protocol(format!(
                        "trades side {other:?} is neither B nor A"
                    )));
                }
            };
            let venue_time = venue_instant(trade.time, "trades.time")?;
            let hash = trade.hash;
            let tid = trade.tid;
            events.push(MarketEvent::Trade(Trade {
                symbol: symbol.clone(),
                venue: ProviderId::Hyperliquid,
                price: positive_price(&trade.px, "trades.px")?,
                qty: positive_qty(&trade.sz, "trades.sz")?,
                side: Some(side),
                // `tid` is a 50-bit hash of the two order ids and is only unique
                // per block, so the venue hash is kept alongside it.
                trade_id: Some(format!("{hash}:{tid}")),
                venue_time: Some(venue_time),
                received_at,
                sequence: Some(tid),
            }));
        }
        Ok(events)
    }

    /// One `l2` message -> the [`BookSnapshot`] that it leads to.
    ///
    /// `{"s":...}` is a full image, `{"u":...}` a change to the book and
    /// `{"c":"<base64 raw deflate>"}` a compressed one. A message that cannot be
    /// read may have changed any book, so every book is given up.
    fn parse_l2(&self, data: &Value) -> Result<Vec<MarketEvent>, DataError> {
        let message = match self.read_l2(data) {
            Ok(message) => message,
            Err(error) => {
                self.kept_books().give_up_all();
                return Err(error);
            }
        };
        let book = match message {
            None => None,
            Some(L2Message::Image(image)) => {
                self.kept_books().start(image.clone());
                Some(image)
            }
            Some(L2Message::Change(symbol, change)) => self
                .kept_books()
                .change(&symbol, change, self.clock.now())
                .map_err(|reason| protocol(format!("{symbol}: {reason}")))?,
        };
        Ok(book.and_then(publishable).into_iter().collect())
    }

    /// What an `l2` message says, or `None` for a coin that was not requested.
    fn read_l2(&self, data: &Value) -> Result<Option<L2Message>, DataError> {
        let wire: WireL2 = parse_into(data, "l2")?;
        let change: WireL2Change = match (wire.s, wire.u, wire.c) {
            (Some(image), None, None) => {
                return Ok(self.read_book(image, "l2")?.map(L2Message::Image));
            }
            (None, Some(change), None) => change,
            (None, None, Some(encoded)) => serde_json::from_slice(&inflate(&encoded, "l2")?)
                .map_err(|error| protocol(format!("l2 change: {error}")))?,
            _ => return Err(protocol("l2 data is not one image or one change")),
        };
        let Some(symbol) = self.symbol_by_coin.get(&change.c) else {
            return Ok(None);
        };
        let [bids, asks] = change.l;
        let set = |side: Vec<WireL2Level>, name| {
            side.into_iter()
                .map(|level| book_level(&level.p, &level.s, None, "l2", name))
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(Some(L2Message::Change(
            symbol.clone(),
            BookChange {
                time: venue_instant(change.t, "l2.t")?,
                removed: change.r,
                set: [set(bids, "bid")?, set(asks, "ask")?],
            },
        )))
    }

    /// `{"coin":"BTC","time":...,"levels":[[bids],[asks]]}` -> [`BookSnapshot`].
    fn parse_book(&self, data: &Value) -> Result<Vec<MarketEvent>, DataError> {
        let Some(full) = self.read_book(parse_into(data, "l2Book")?, "l2Book")? else {
            return Ok(Vec::new());
        };
        let news = self.kept_books().check(&full);
        Ok(publishable(full).filter(|_| news).into_iter().collect())
    }

    /// A full book as `channel` writes it, or `None` for a coin that was not
    /// requested.
    fn read_book(
        &self,
        wire: WireBook,
        channel: &'static str,
    ) -> Result<Option<BookSnapshot>, DataError> {
        let Some(symbol) = self.symbol_by_coin.get(&wire.coin) else {
            return Ok(None);
        };
        let venue_time = venue_instant(wire.time, "book time")?;
        let [bids, asks] = wire.levels;
        let levels = |side: Vec<WireLevel>, name| {
            side.into_iter()
                .map(|level| book_level(&level.px, &level.sz, level.n, channel, name))
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(Some(BookSnapshot::new(
            symbol.clone(),
            ProviderId::Hyperliquid,
            levels(bids, "bid")?,
            levels(asks, "ask")?,
            Some(venue_time),
            self.clock.now(),
            None,
        )))
    }

    /// `{"t":...,"s":"BTC","i":"1h","o":...}` (or an array of those) -> closed
    /// [`Bar`]s only.
    ///
    /// The venue repeats the forming candle and stops sending it the moment the
    /// interval ends, so "closed" is decided by the venue's own advance: a frame
    /// for a newer interval closes the stored one. The clock can also close the
    /// stored bar when the venue goes quiet (an inactive market), and a bar that
    /// has been published is final.
    fn parse_candles(&self, data: &Value) -> Result<Vec<MarketEvent>, DataError> {
        // The documented shape is `Candle[]`; the live venue has been observed
        // sending a single object. Both are accepted, and nothing else.
        let candles: Vec<WireCandle> = match data {
            Value::Array(_) => parse_into(data, "candle")?,
            Value::Object(_) => vec![parse_into::<WireCandle>(data, "candle")?],
            _ => {
                return Err(protocol(
                    "candle data is neither an object nor an array of objects",
                ));
            }
        };

        let now = self.clock.now();
        let mut events = Vec::new();
        for candle in candles {
            let Some(target) = self.candle_targets.iter().find(|target| {
                target.coin == candle.s && interval_for(target.timeframe) == Some(candle.i.as_str())
            }) else {
                continue;
            };
            let Some(symbol) = self.symbol_by_coin.get(&target.coin) else {
                continue;
            };
            let bar = candle.into_bar(symbol.clone(), target.timeframe, now)?;
            let key = (bar.symbol.clone(), bar.timeframe);
            let open_ms = bar.open_time.as_millisecond();
            let mut state = self.candle_state();

            if state
                .published_through
                .get(&key)
                .is_some_and(|through| open_ms <= *through)
            {
                debug!(
                    symbol = %bar.symbol,
                    open_time = %bar.open_time,
                    "dropping a candle frame for an interval already published"
                );
                continue;
            }

            match state.forming.get(&key).cloned() {
                Some(previous) if previous.open_time == bar.open_time => {
                    // Still the same forming interval: keep the freshest values.
                    if bar.is_closed(now) {
                        publish_bar(&mut state, &key, bar, &mut events);
                    } else {
                        state.forming.insert(key, bar);
                    }
                }
                stored => {
                    if let Some(previous) = stored {
                        if previous.open_time > bar.open_time {
                            // Out of order: a frame for an interval already past
                            // the one forming. The forming bar keeps precedence.
                            debug!(
                                symbol = %bar.symbol,
                                open_time = %bar.open_time,
                                "dropping a candle frame older than the forming interval"
                            );
                            continue;
                        }
                        // The venue moved on: the stored frame was that bar's last.
                        state.forming.remove(&key);
                        publish_bar(&mut state, &key, previous, &mut events);
                    }
                    if bar.is_closed(now) {
                        publish_bar(&mut state, &key, bar, &mut events);
                    } else {
                        state.forming.insert(key, bar);
                    }
                }
            }
        }
        Ok(events)
    }
}

/// What an `l2` message of a requested coin says.
enum L2Message {
    /// The book in full.
    Image(BookSnapshot),
    /// What changed in the book of a symbol.
    Change(String, BookChange),
}

/// The event for `book`, or `None` when it is no quote: one side is empty, or the
/// best bid is not below the best ask.
fn publishable(mut book: BookSnapshot) -> Option<MarketEvent> {
    let quote = book.best_bid().zip(book.best_ask());
    if quote.is_none_or(|(bid, ask)| bid >= ask) {
        debug!(symbol = %book.symbol, ?quote, "dropping a one-sided or crossed book");
        return None;
    }
    book.bids.truncate(WS_BOOK_DEPTH);
    book.asks.truncate(WS_BOOK_DEPTH);
    Some(MarketEvent::BookSnapshot(book))
}

/// Publishes one closed bar and records it as final for its interval.
fn publish_bar(
    state: &mut CandleState,
    key: &(String, Timeframe),
    bar: Bar,
    events: &mut Vec<MarketEvent>,
) {
    state
        .published_through
        .insert(key.clone(), bar.open_time.as_millisecond());
    debug!(symbol = %bar.symbol, open_time = %bar.open_time, "publishing a closed candle");
    events.push(MarketEvent::Bar(bar));
}

/// `allMids` payload: `{"mids": {"BTC": "43736.5", ...}}`.
#[derive(Debug, Deserialize)]
struct WireAllMids {
    mids: BTreeMap<String, Value>,
}

/// One `trades` array element.
#[derive(Debug, Deserialize)]
struct WireTrade {
    coin: String,
    /// Aggressor side: `B` buy, `A` sell.
    side: String,
    px: String,
    sz: String,
    /// Venue time, epoch milliseconds.
    time: i64,
    /// Venue trade hash; kept in the trade id because `tid` is only unique per
    /// block.
    hash: String,
    /// Venue trade id, a 50-bit hash of the two order ids.
    tid: u64,
}

/// `l2` payload: exactly one of the three.
#[derive(Debug, Deserialize)]
struct WireL2 {
    /// A full image, the first message of a subscription.
    #[serde(default)]
    s: Option<WireBook>,
    /// A change.
    #[serde(default)]
    u: Option<WireL2Change>,
    /// A [`WireL2Change`] as base64 of raw deflate, which the venue uses when
    /// that is shorter.
    #[serde(default)]
    c: Option<String>,
}

/// What an `l2` message changes, bids first.
#[derive(Debug, Deserialize)]
struct WireL2Change {
    /// The coin.
    c: String,
    /// Venue time, epoch milliseconds.
    t: i64,
    /// Levels that are new or have another size.
    l: [Vec<WireL2Level>; 2],
    /// Positions of the removed levels in the book before this change.
    r: [Vec<usize>; 2],
}

/// One `{p, s}` level of a change.
#[derive(Debug, Deserialize)]
struct WireL2Level {
    p: String,
    s: String,
}

/// `l2Book` payload, and the image that starts `l2`.
#[derive(Debug, Deserialize)]
struct WireBook {
    coin: String,
    /// Venue snapshot time, epoch milliseconds.
    time: i64,
    /// `[bids, asks]`; any other arity is a wire-contract violation.
    levels: [Vec<WireLevel>; 2],
}

/// One `{px, sz, n}` book level.
#[derive(Debug, Deserialize)]
struct WireLevel {
    px: String,
    sz: String,
    /// Number of resting orders at the level, when the venue reports it.
    #[serde(default)]
    n: Option<u32>,
}

/// Converts one venue level, rejecting non-positive prices and sizes.
fn book_level(
    price: &str,
    qty: &str,
    orders: Option<u32>,
    channel: &str,
    side: &str,
) -> Result<BookLevel, DataError> {
    let price = Price::try_from(price)
        .map_err(|error| protocol(format!("{channel} {side} level price: {error}")))?;
    let qty = Qty::try_from(qty)
        .map_err(|error| protocol(format!("{channel} {side} level size: {error}")))?;
    if !price.is_positive() || !qty.is_positive() {
        return Err(protocol(format!(
            "{channel} {side} level is not positive: {price} @ {qty}"
        )));
    }
    Ok(match orders {
        Some(orders) => BookLevel::with_orders(price, qty, orders),
        None => BookLevel::new(price, qty),
    })
}

/// One `candle` element: `{t,T,s,i,o,c,h,l,v,n}`.
#[derive(Debug, Deserialize)]
struct WireCandle {
    /// Bar open time, epoch milliseconds.
    t: i64,
    /// Coin name.
    s: String,
    /// Interval string, for example `1h`.
    i: String,
    o: String,
    h: String,
    l: String,
    c: String,
    v: String,
    /// Trade count.
    n: i64,
}

impl WireCandle {
    /// Converts one venue candle into a [`Bar`], with exact decimals.
    fn into_bar(
        self,
        symbol: String,
        timeframe: Timeframe,
        received_at: Timestamp,
    ) -> Result<Bar, DataError> {
        Ok(Bar {
            symbol,
            venue: ProviderId::Hyperliquid,
            timeframe,
            open_time: venue_instant(self.t, "candle.t")?,
            open: positive_price(&self.o, "candle.o")?,
            high: positive_price(&self.h, "candle.h")?,
            low: positive_price(&self.l, "candle.l")?,
            close: positive_price(&self.c, "candle.c")?,
            volume: non_negative_qty(&self.v, "candle.v")?,
            trades: u32::try_from(self.n).ok(),
            received_at,
        })
    }
}

/// Parses a price that must be strictly positive.
fn positive_price(raw: &str, field: &'static str) -> Result<Price, DataError> {
    let price =
        Price::try_from(raw).map_err(|error| protocol(format!("{field} {raw:?}: {error}")))?;
    if !price.is_positive() {
        return Err(protocol(format!("{field} is not positive: {price}")));
    }
    Ok(price)
}

/// Parses a quantity that must be strictly positive.
fn positive_qty(raw: &str, field: &'static str) -> Result<Qty, DataError> {
    let qty = Qty::try_from(raw).map_err(|error| protocol(format!("{field} {raw:?}: {error}")))?;
    if !qty.is_positive() {
        return Err(protocol(format!("{field} is not positive: {qty}")));
    }
    Ok(qty)
}

/// Parses a quantity that may be zero (a bar with no trades).
fn non_negative_qty(raw: &str, field: &'static str) -> Result<Qty, DataError> {
    let qty = Qty::try_from(raw).map_err(|error| protocol(format!("{field} {raw:?}: {error}")))?;
    if qty.is_negative() {
        return Err(protocol(format!("{field} is negative: {qty}")));
    }
    Ok(qty)
}

/// Fuzz-only entrypoint for the Hyperliquid WebSocket frame parser.
///
/// Compiled only with the off-by-default `fuzz-parsers` feature. The wrapper
/// subscribes to `BTC/USD` on the default channels (`fastAssetCtxs`, `trades`,
/// `l2`, `l2Book`) and the `1h` candle channel, and feeds one frame (`text` without
/// newlines) or a sequence of newline-separated frames through a single parser
/// instance so stateful candle and book paths are exercised deterministically.
#[cfg(feature = "fuzz-parsers")]
pub(crate) mod fuzz {
    use std::sync::Arc;

    use ap_core::Clock;
    use ap_core::clock::SimClock;
    use ap_core::enums::Timeframe;
    use jiff::Timestamp;

    use super::{WsChannels, WsMessageParser};
    use crate::source::DataError;

    /// Deterministic parser clock in Unix milliseconds.
    const FIXED_NOW_MS: i64 = 1_796_511_400_000;

    /// The single symbol the wrapper subscribes to.
    const SYMBOL: &str = "BTC/USD";

    /// Builds a fresh parser over the fixed channel set and clock.
    fn parser(clock: Arc<dyn Clock>) -> Result<WsMessageParser, DataError> {
        let symbols = [SYMBOL.to_owned()];
        let channels = WsChannels::defaults().with_candle(Timeframe::H1);
        WsMessageParser::new(&symbols, &channels, clock)
    }

    /// Parses one frame or a newline-separated frame sequence.
    ///
    /// A single frame propagates its parse error so error construction is part
    /// of the fuzzed surface. A multi-frame input is fed sequentially through
    /// one parser; a bad line is skipped so later lines still exercise state.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Protocol`] or [`DataError::Venue`] for a malformed
    /// single frame, as produced by [`WsMessageParser::parse`].
    pub fn parse_ws_frames(text: &str) -> Result<usize, DataError> {
        let now =
            Timestamp::from_millisecond(FIXED_NOW_MS).map_err(|error| DataError::Protocol {
                message: format!("fuzz fixed clock: {error}"),
            })?;
        let clock: Arc<dyn Clock> = Arc::new(SimClock::fixed(now));

        if !text.contains('\n') {
            let parser = parser(clock)?;
            let events = parser.parse(text)?;
            return Ok(events.len());
        }

        let parser = parser(clock)?;
        let mut count = 0usize;
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            if let Ok(events) = parser.parse(line) {
                count += events.len();
            }
        }
        Ok(count)
    }
}
