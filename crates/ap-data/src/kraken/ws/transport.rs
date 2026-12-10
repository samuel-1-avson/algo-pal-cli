//! Connection lifecycle for the Kraken WebSocket v2 adapter.
//!
//! [`KrakenWs`] owns the endpoint, channel set, clock, reconnect policy, and the
//! optional REST adapter. A session opens the socket, sends its subscribe frames
//! in a deterministic order, reads frames until the heartbeat deadline, the
//! caller's stop signal, or a transport error, and reconnects with capped
//! jittered backoff.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use ap_core::enums::ProviderId;
use ap_core::{Clock, WallClock};
use async_trait::async_trait;
use futures::stream::Stream;
use futures::{Sink, SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, instrument, warn};

use crate::kraken::rest::KrakenRest;
use crate::source::{DataError, MarketDataSource, validate_depth, validate_symbols};
use crate::types::{BackfillRequest, Bar, BookSnapshot, Capabilities, Capability, MarketEvent};

use super::messages::{
    Backoff, ChannelKind, KRAKEN_WS_PUBLIC, ParseOutcome, ReconnectPolicy, WS_BOOK_DEPTH,
    WS_HEARTBEAT_TIMEOUT, WsChannel, WsChannels, sanitize, validate_book_depth,
    ws_symbol_for_symbol,
};
use super::parser::WsMessageParser;

/// Timeout for one WebSocket write. Every external call has a deadline.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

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

/// Builds a sanitized venue error: one line, bounded, no secrets.
fn venue_error(message: &str) -> DataError {
    DataError::Venue {
        venue: ProviderId::Kraken,
        message: sanitize(message),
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
