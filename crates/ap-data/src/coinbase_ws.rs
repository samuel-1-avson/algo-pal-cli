//! Coinbase Exchange public WebSocket: last-trade quotes from the `ticker` channel.
//!
//! [`crate::coinbase::CoinbaseRest`] seeds history over REST; this adapter is the
//! live half of the same venue. It streams `ticker` frames for a product list and
//! maps each frame to a [`MarketEvent::Tick`]: `price` is the last trade, plus the
//! best bid/ask the frame carries. Trade prints and books are not subscribed, so
//! [`Capabilities::trades`] and [`Capabilities::book`] stay `false`.
//!
//! One socket carries the whole universe: Coinbase accepts several hundred
//! `product_ids` in a single `subscribe` message (measured at 398 products,
//! ~73 frames/s). Every reconnect re-subscribes from scratch, since the venue
//! does not restore subscriptions.

use std::{collections::HashMap, sync::Arc, time::Duration};

use ap_core::clock::{Clock, WallClock};
use ap_core::enums::ProviderId;
use ap_core::money::{Price, Qty};
use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use jiff::Timestamp;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};

use crate::source::{DataError, MarketDataSource, validate_symbols};
use crate::tables::COINBASE_PRODUCTS;
use crate::types::{
    BackfillRequest, Bar, BookSnapshot, Capabilities, Capability, MarketEvent, Tick,
};

/// Production public WebSocket endpoint.
pub const COINBASE_WS_MAINNET: &str = "wss://ws-feed.exchange.coinbase.com";

/// How long the reader waits for any frame before declaring the socket dead.
///
/// Coinbase emits a `heartbeat` frame every second, so a ten second silence means
/// the connection is gone even though TCP has not noticed yet.
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(10);

/// First reconnect delay; doubles per attempt up to [`MAX_BACKOFF`].
const BASE_BACKOFF: Duration = Duration::from_millis(500);

/// Ceiling for the reconnect delay.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Streaming adapter for Coinbase Exchange's public `ticker` channel.
#[derive(Debug)]
pub struct CoinbaseWs {
    url: String,
    clock: Arc<dyn Clock>,
}

impl CoinbaseWs {
    /// Creates an adapter for the production endpoint.
    #[must_use]
    pub fn new() -> Self {
        Self::with_url(COINBASE_WS_MAINNET)
    }

    /// Creates an adapter for an explicit endpoint, used by tests and recordings.
    #[must_use]
    pub fn with_url(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            clock: Arc::new(WallClock),
        }
    }

    /// Replaces the clock used to stamp `received_at`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The endpoint this adapter connects to.
    #[must_use]
    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    /// Runs one connection until it ends, reporting why.
    async fn run_session(
        &self,
        subscribe_frame: &str,
        products: &HashMap<String, String>,
        sink: &mpsc::Sender<MarketEvent>,
        shutdown: &mut watch::Receiver<bool>,
    ) -> SessionEnd {
        let socket = match connect_async(self.url.as_str()).await {
            Ok((socket, _response)) => socket,
            Err(error) => {
                return SessionEnd::Failed(DataError::Venue {
                    venue: ProviderId::Coinbase,
                    message: format!("websocket connect to {} failed: {error}", self.url),
                });
            }
        };
        info!(url = %self.url, products = products.len(), "coinbase websocket connected");

        let (mut writer, mut reader) = socket.split();
        if let Err(error) = writer.send(Message::text(subscribe_frame.to_owned())).await {
            return SessionEnd::Failed(DataError::Venue {
                venue: ProviderId::Coinbase,
                message: format!("subscribe frame could not be written: {error}"),
            });
        }

        loop {
            if *shutdown.borrow() {
                return SessionEnd::Shutdown;
            }
            let next = tokio::select! {
                changed = shutdown.changed() => {
                    let _ = changed;
                    if *shutdown.borrow() { return SessionEnd::Shutdown; }
                    continue;
                }
                next = tokio::time::timeout(HEARTBEAT_TIMEOUT, reader.next()) => next,
            };
            let frame = match next {
                Err(_elapsed) => {
                    return SessionEnd::Failed(DataError::Venue {
                        venue: ProviderId::Coinbase,
                        message: format!(
                            "no frame for {}s; assuming the socket is dead",
                            HEARTBEAT_TIMEOUT.as_secs()
                        ),
                    });
                }
                Ok(None) => return SessionEnd::SinkClosed,
                Ok(Some(Err(error))) => {
                    return SessionEnd::Failed(DataError::Venue {
                        venue: ProviderId::Coinbase,
                        message: format!("websocket read failed: {error}"),
                    });
                }
                Ok(Some(Ok(message))) => message,
            };

            let text = match frame {
                Message::Text(text) => text.to_string(),
                Message::Binary(bytes) => match String::from_utf8(bytes.to_vec()) {
                    Ok(text) => text,
                    Err(_) => {
                        return SessionEnd::Failed(DataError::Protocol {
                            message: "binary frame is not UTF-8".to_owned(),
                        });
                    }
                },
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                Message::Close(close) => {
                    return SessionEnd::Failed(DataError::Venue {
                        venue: ProviderId::Coinbase,
                        message: match close {
                            Some(frame) => format!("websocket closed by venue: {}", frame.reason),
                            None => "websocket closed by venue".to_owned(),
                        },
                    });
                }
            };

            match parse_frame(&text, products, self.clock.as_ref()) {
                Ok(Some(event)) => {
                    if sink.send(event).await.is_err() {
                        return SessionEnd::SinkClosed;
                    }
                }
                Ok(None) => {}
                Err(error) => return SessionEnd::Failed(error),
            }
        }
    }
}

impl Default for CoinbaseWs {
    fn default() -> Self {
        Self::new()
    }
}

/// Why one connection ended.
#[derive(Debug)]
enum SessionEnd {
    /// Shutdown was requested.
    Shutdown,
    /// The consumer went away.
    SinkClosed,
    /// Transport, protocol, or venue failure.
    Failed(DataError),
}

/// Exponential reconnect delay with a small jitter derived from the wall clock.
#[derive(Debug)]
struct Backoff {
    attempt: u32,
}

impl Backoff {
    const fn new() -> Self {
        Self { attempt: 0 }
    }

    fn next_delay(&mut self) -> Duration {
        let shift = self.attempt.min(6);
        self.attempt = self.attempt.saturating_add(1);
        let base = BASE_BACKOFF.saturating_mul(1 << shift);
        let capped = base.min(MAX_BACKOFF);
        // Jitter keeps several processes from reconnecting in lockstep. The clock
        // is only used as entropy; nothing about the delay is security-relevant.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let jitter_ms = u64::from(nanos % 250);
        capped + Duration::from_millis(jitter_ms)
    }
}

#[async_trait]
impl MarketDataSource for CoinbaseWs {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            book: false,
            trades: false,
            streaming: true,
            candles: false,
            funding: false,
            open_interest: false,
            unofficial: false,
        }
    }

    async fn subscribe(
        &self,
        symbols: &[String],
        sink: mpsc::Sender<MarketEvent>,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), DataError> {
        validate_symbols(symbols)?;
        let products = product_map(symbols)?;
        let subscribe_frame = subscribe_frame(products.keys())?;
        if *shutdown.borrow() {
            return Err(DataError::Shutdown);
        }
        if sink.is_closed() {
            return Err(DataError::Shutdown);
        }

        let mut backoff = Backoff::new();
        loop {
            if *shutdown.borrow() {
                return Ok(());
            }
            match self
                .run_session(&subscribe_frame, &products, &sink, &mut shutdown)
                .await
            {
                SessionEnd::Shutdown | SessionEnd::SinkClosed => return Ok(()),
                SessionEnd::Failed(error) => {
                    if *shutdown.borrow() {
                        return Ok(());
                    }
                    let delay = backoff.next_delay();
                    warn!(
                        attempt = backoff.attempt,
                        delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                        error = %error,
                        "coinbase websocket disconnected; reconnecting after backoff"
                    );
                    tokio::select! {
                        () = tokio::time::sleep(delay) => {}
                        _ = shutdown.changed() => {
                            if *shutdown.borrow() { return Ok(()); }
                        }
                    }
                }
            }
        }
    }

    async fn backfill(&self, _request: &BackfillRequest) -> Result<Vec<Bar>, DataError> {
        Err(DataError::UnsupportedCapability {
            capability: Capability::Candles,
        })
    }

    async fn snapshot_book(&self, _symbol: &str, _depth: usize) -> Result<BookSnapshot, DataError> {
        Err(DataError::UnsupportedCapability {
            capability: Capability::Book,
        })
    }
}

/// Maps internal symbols to Coinbase products, rejecting anything off the table.
fn product_map(symbols: &[String]) -> Result<HashMap<String, String>, DataError> {
    let mut products = HashMap::with_capacity(symbols.len());
    for symbol in symbols {
        let product = COINBASE_PRODUCTS
            .iter()
            .find(|(known, _)| known == symbol)
            .map(|(_, product)| (*product).to_owned())
            .ok_or_else(|| DataError::InvalidRequest {
                field: "symbols",
                reason: format!("{symbol} is not a Coinbase product"),
            })?;
        products.insert(product, symbol.clone());
    }
    Ok(products)
}

/// Builds the `subscribe` message for every product in `products`.
fn subscribe_frame<'a>(products: impl Iterator<Item = &'a String>) -> Result<String, DataError> {
    let product_ids: Vec<&String> = products.collect();
    if product_ids.is_empty() {
        return Err(DataError::InvalidRequest {
            field: "symbols",
            reason: "at least one symbol is required".to_owned(),
        });
    }
    serde_json::to_string(&serde_json::json!({
        "type": "subscribe",
        "product_ids": product_ids,
        "channels": ["ticker"],
    }))
    .map_err(|error| DataError::Protocol {
        message: format!("subscribe frame could not be encoded: {error}"),
    })
}

/// Turns one raw frame into an event, or `None` when the frame carries no quote.
fn parse_frame(
    text: &str,
    products: &HashMap<String, String>,
    clock: &dyn Clock,
) -> Result<Option<MarketEvent>, DataError> {
    let frame: serde_json::Value =
        serde_json::from_str(text).map_err(|error| DataError::Protocol {
            message: format!("frame is not valid JSON: {error}"),
        })?;
    match frame.get("type").and_then(serde_json::Value::as_str) {
        Some("ticker") => parse_ticker(&frame, products, clock),
        Some("error") => Err(DataError::Venue {
            venue: ProviderId::Coinbase,
            message: frame
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unspecified error")
                .to_owned(),
        }),
        // `subscriptions` acks and `heartbeat` keepalives carry no market data.
        _ => Ok(None),
    }
}

/// Maps a `ticker` frame to a [`Tick`].
fn parse_ticker(
    frame: &serde_json::Value,
    products: &HashMap<String, String>,
    clock: &dyn Clock,
) -> Result<Option<MarketEvent>, DataError> {
    let Some(product) = frame.get("product_id").and_then(serde_json::Value::as_str) else {
        return Err(DataError::Protocol {
            message: "ticker frame has no product_id".to_owned(),
        });
    };
    // Defensive: a frame for a product we did not subscribe cannot be attributed
    // to a symbol, and guessing one would corrupt the wrong series.
    let Some(symbol) = products.get(product) else {
        debug!(product, "ignoring ticker frame for an unsubscribed product");
        return Ok(None);
    };
    let tick = Tick {
        symbol: symbol.clone(),
        venue: ProviderId::Coinbase,
        last: optional_price(frame, "price")?,
        bid: optional_price(frame, "best_bid")?,
        ask: optional_price(frame, "best_ask")?,
        bid_qty: optional_qty(frame, "best_bid_size")?,
        ask_qty: optional_qty(frame, "best_ask_size")?,
        open_24h: optional_price(frame, "open_24h")?,
        venue_time: optional_time(frame, "time")?,
        received_at: clock.now(),
        sequence: frame.get("sequence").and_then(serde_json::Value::as_u64),
    };
    if tick.last.is_none() && tick.bid.is_none() && tick.ask.is_none() {
        return Err(DataError::Protocol {
            message: "ticker frame carries no price, bid, or ask".to_owned(),
        });
    }
    Ok(Some(MarketEvent::Tick(tick)))
}

/// Reads an optional decimal price field; absent and empty mean `None`.
fn optional_price(
    frame: &serde_json::Value,
    field: &'static str,
) -> Result<Option<Price>, DataError> {
    let Some(raw) = frame.get(field).and_then(serde_json::Value::as_str) else {
        return Ok(None);
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    raw.parse::<Price>()
        .map(Some)
        .map_err(|error| DataError::Protocol {
            message: format!("{field} is not a decimal: {error}"),
        })
}

/// Reads an optional decimal quantity field; absent and empty mean `None`.
fn optional_qty(frame: &serde_json::Value, field: &'static str) -> Result<Option<Qty>, DataError> {
    let Some(raw) = frame.get(field).and_then(serde_json::Value::as_str) else {
        return Ok(None);
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    raw.parse::<Qty>()
        .map(Some)
        .map_err(|error| DataError::Protocol {
            message: format!("{field} is not a decimal: {error}"),
        })
}

/// Reads an optional RFC 3339 venue timestamp.
fn optional_time(
    frame: &serde_json::Value,
    field: &'static str,
) -> Result<Option<Timestamp>, DataError> {
    let Some(raw) = frame.get(field).and_then(serde_json::Value::as_str) else {
        return Ok(None);
    };
    raw.parse::<Timestamp>()
        .map(Some)
        .map_err(|error| DataError::Protocol {
            message: format!("{field} is not an RFC 3339 timestamp: {error}"),
        })
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::float_cmp,
        clippy::indexing_slicing
    )]

    use ap_core::clock::SimClock;

    use super::*;

    fn products() -> HashMap<String, String> {
        let mut map = HashMap::new();
        map.insert("BTC-USD".to_owned(), "BTC/USD".to_owned());
        map.insert("AMP-USD".to_owned(), "AMP/USD".to_owned());
        map
    }

    fn clock() -> SimClock {
        SimClock::fixed("2026-12-11T08:09:02Z".parse::<Timestamp>().unwrap())
    }

    /// The exact frame the venue sent on 2026-12-11 (see the wire probe).
    const TICKER: &str = r#"{
      "type": "ticker",
      "sequence": 141702481206,
      "product_id": "BTC-USD",
      "price": "46404.47",
      "open_24h": "47604.22",
      "volume_24h": "15935.43171548",
      "low_24h": "46160.11",
      "high_24h": "48847",
      "volume_30d": "605580.70735191",
      "best_bid": "46404.47",
      "best_bid_size": "0.02021654",
      "best_ask": "46404.48",
      "best_ask_size": "0.03404525",
      "side": "sell",
      "time": "2026-12-11T08:09:01.360395Z",
      "trade_id": 1182061600,
      "last_size": "0.00000007"
    }"#;

    #[test]
    fn ticker_frame_becomes_a_tick() {
        let clock = clock();
        let event = parse_frame(TICKER, &products(), &clock).unwrap().unwrap();
        let MarketEvent::Tick(tick) = event else {
            panic!("expected a tick");
        };
        assert_eq!(tick.symbol, "BTC/USD");
        assert_eq!(tick.venue, ProviderId::Coinbase);
        assert_eq!(tick.last.unwrap().to_string(), "46404.47");
        assert_eq!(tick.bid.unwrap().to_string(), "46404.47");
        assert_eq!(tick.ask.unwrap().to_string(), "46404.48");
        assert_eq!(tick.bid_qty.unwrap().to_string(), "0.02021654");
        assert_eq!(tick.ask_qty.unwrap().to_string(), "0.03404525");
        assert_eq!(tick.open_24h.unwrap().to_string(), "47604.22");
        assert_eq!(tick.sequence, Some(141_702_481_206));
        assert_eq!(
            tick.venue_time.unwrap().to_string(),
            "2026-12-11T08:09:01.360395Z"
        );
        assert_eq!(tick.received_at, clock.now());
    }

    #[test]
    fn a_ticker_without_open_24h_leaves_the_open_unknown() {
        let clock = clock();
        let frame = TICKER.replace("\"open_24h\": \"47604.22\",", "");
        let event = parse_frame(&frame, &products(), &clock).unwrap().unwrap();
        let MarketEvent::Tick(tick) = event else {
            panic!("expected a tick");
        };
        assert_eq!(tick.open_24h, None);
    }

    #[test]
    fn ack_and_heartbeat_are_ignored() {
        let clock = clock();
        for frame in [
            r#"{"type":"subscriptions","channels":[{"name":"ticker","product_ids":["BTC-USD"]}]}"#,
            r#"{"type":"heartbeat","sequence":1,"last_trade_id":0,"product_id":"BTC-USD","time":"2026-12-11T08:09:01Z"}"#,
        ] {
            assert!(parse_frame(frame, &products(), &clock).unwrap().is_none());
        }
    }

    #[test]
    fn unsubscribed_product_is_ignored() {
        let frame = TICKER.replace("BTC-USD", "DOGE-USD");
        let clock = clock();
        assert!(parse_frame(&frame, &products(), &clock).unwrap().is_none());
    }

    #[test]
    fn error_frame_is_a_venue_error() {
        let clock = clock();
        let error = parse_frame(
            r#"{"type":"error","message":"Failed to subscribe","reason":"invalid product"}"#,
            &products(),
            &clock,
        )
        .unwrap_err();
        let DataError::Venue { venue, message } = error else {
            panic!("expected a venue error");
        };
        assert_eq!(venue, ProviderId::Coinbase);
        assert_eq!(message, "Failed to subscribe");
    }

    #[test]
    fn malformed_decimal_is_a_protocol_error() {
        let frame = TICKER.replace("\"46404.47\"", "\"not-a-number\"");
        let clock = clock();
        let error = parse_frame(&frame, &products(), &clock).unwrap_err();
        assert!(matches!(error, DataError::Protocol { .. }));
    }

    #[test]
    fn a_frame_with_no_prices_is_rejected() {
        let frame = r#"{"type":"ticker","product_id":"BTC-USD","time":"2026-12-11T08:09:01Z"}"#;
        let clock = clock();
        let error = parse_frame(frame, &products(), &clock).unwrap_err();
        assert!(matches!(error, DataError::Protocol { .. }));
    }

    #[test]
    fn subscribe_frame_lists_every_product() {
        let frame = subscribe_frame(products().keys()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(value["type"], "subscribe");
        assert_eq!(value["channels"][0], "ticker");
        let mut ids: Vec<&str> = value["product_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, ["AMP-USD", "BTC-USD"]);
    }

    #[test]
    fn unknown_symbol_is_rejected_before_connecting() {
        let error = product_map(&["NOT/A/THING".to_owned()]).unwrap_err();
        assert!(matches!(
            error,
            DataError::InvalidRequest {
                field: "symbols",
                ..
            }
        ));
    }

    #[test]
    fn capabilities_describe_a_quote_only_stream() {
        let capabilities = CoinbaseWs::new().capabilities();
        assert!(capabilities.streaming);
        assert!(!capabilities.trades);
        assert!(!capabilities.book);
        assert!(!capabilities.candles);
    }
}

/// Fuzz-only entrypoint for the Coinbase WebSocket frame parser.
///
/// Compiled only with the off-by-default `fuzz-parsers` feature. The wrapper
/// calls the private [`parse_frame`] with the fixed `BTC-USD`/`AMP-USD` product
/// map and a fixed simulated clock, so no socket or wall clock is touched.
#[cfg(feature = "fuzz-parsers")]
pub(crate) mod fuzz {
    use std::collections::HashMap;

    use ap_core::clock::SimClock;
    use jiff::Timestamp;

    use super::parse_frame;
    use crate::source::DataError;

    /// Deterministic clock stamp in Unix milliseconds.
    const FIXED_NOW_MS: i64 = 1_796_511_400_000;

    /// Fixed product-to-symbol map, mirroring the unit-test product set.
    fn products() -> HashMap<String, String> {
        let mut products = HashMap::new();
        products.insert("BTC-USD".to_owned(), "BTC/USD".to_owned());
        products.insert("AMP-USD".to_owned(), "AMP/USD".to_owned());
        products
    }

    /// Parses one raw WebSocket text frame.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Protocol`] for malformed JSON or decimals, and
    /// [`DataError::Venue`] for a venue `error` frame, exactly as the adapter
    /// does on the live socket.
    pub fn parse_ws_frame(text: &str) -> Result<(), DataError> {
        let now =
            Timestamp::from_millisecond(FIXED_NOW_MS).map_err(|error| DataError::Protocol {
                message: format!("fuzz fixed clock: {error}"),
            })?;
        let clock = SimClock::fixed(now);
        let products = products();
        let _event = parse_frame(text, &products, &clock)?;
        Ok(())
    }
}
