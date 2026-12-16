//! Kraken REST adapter: public `/0/public/{Ticker,Depth,OHLC}` market data.
//!
//! Every endpoint in this module is `GET`, public, and unauthenticated. The
//! response envelope is always `{"error": [...], "result": {...}}`, and an HTTP
//! 200 with a non-empty `error` array is a normal failure mode, so the envelope
//! is checked before any payload field is read.
//!
//! | Endpoint | Adapter method | Normalized type |
//! | --- | --- | --- |
//! | `GET /0/public/Ticker` | [`KrakenRest::ticker`] | [`Tick`] |
//! | `GET /0/public/Depth` | [`KrakenRest::snapshot_book`] | [`BookSnapshot`] |
//! | `GET /0/public/OHLC` | [`KrakenRest::backfill`] | [`Bar`] |
//!
//! # Invariants
//!
//! - **Symbols are mapped, never matched.** [`crate::symbols::kraken_pair_for_symbol`]
//!   resolves the internal symbol to the REST `pair` and the response key; the
//!   response object must carry exactly that key. This is the audit-L3 fix.
//! - **Timestamps are epoch seconds on the wire.** The adapter converts them to
//!   epoch milliseconds exactly once, rejects values below [`MIN_VENUE_SECONDS`]
//!   (2000-01-01) as a seconds/milliseconds mix-up, and never mixes the units.
//! - **Prices and sizes are exact.** Kraken sends JSON strings; they become
//!   [`Price`]/[`Qty`] via `rust_decimal`, never `f64`.
//! - **Bars are closed and in range.** `OHLC` always appends the current,
//!   uncommitted interval; it is dropped along with anything outside
//!   `[start, end)`.
//! - **An error is an error.** A non-empty `error` array, a non-2xx status, and
//!   a malformed payload are distinguishable [`DataError`]s carrying a bounded,
//!   control-free snippet. No URL, header, or credential is ever included.
//! - Kraken Spot has no public self-service testnet, so this adapter has no
//!   `testnet()` constructor; [`KrakenRest::with_base_url`] exists for tests and
//!   for a future UAT base URL provisioned by Kraken.

use std::sync::Arc;
use std::time::Duration;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Clock, Price, Qty, WallClock};
use async_trait::async_trait;
use jiff::Timestamp;
use reqwest::{Client, Response};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

use crate::pacing::{Pacer, RatePolicy};
use crate::source::{DataError, MarketDataSource, validate_depth};
use crate::symbols::{KrakenPair, kraken_pair_for_symbol};
use crate::types::{
    BackfillRequest, Bar, BookLevel, BookSnapshot, Capabilities, Capability, MarketEvent, Tick,
};

/// Base URL of the public Kraken Spot REST API.
pub const KRAKEN_PUBLIC: &str = "https://api.kraken.com";

/// Path of the ticker endpoint, appended to [`KRAKEN_PUBLIC`].
pub const KRAKEN_TICKER_PATH: &str = "/0/public/Ticker";

/// Path of the order-book endpoint, appended to [`KRAKEN_PUBLIC`].
pub const KRAKEN_DEPTH_PATH: &str = "/0/public/Depth";

/// Path of the `OHLC` endpoint, appended to [`KRAKEN_PUBLIC`].
pub const KRAKEN_OHLC_PATH: &str = "/0/public/OHLC";

/// Oldest venue stamp accepted, `2000-01-01T00:00:00Z` in **seconds**.
///
/// Kraken REST stamps are epoch seconds. Anything below this bound is almost
/// always a milliseconds value that was already converted, and accepting it
/// would silently produce a 1970 bar or book.
pub const MIN_VENUE_SECONDS: i64 = 946_684_800;

/// Largest book depth Kraken's `Depth` endpoint returns per side.
pub const MAX_DEPTH: usize = 500;

/// Per-request timeout. Every external call needs one (rust-engineering §4).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// TCP/TLS connect timeout, shorter than the whole-request budget.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Neutral user agent; the adapter identifies itself and no one else.
const USER_AGENT: &str = "algopal/0.1";

/// Cap on how much of a failed response body is read, in bytes.
const MAX_ERROR_BODY_BYTES: usize = 1024;

/// Cap on the sanitized error snippet, in characters.
const MAX_ERROR_SNIPPET_CHARS: usize = 200;

/// Cap on how many entries of a Kraken `error` array are reported.
const MAX_VENUE_ERRORS: usize = 4;

/// Public request pacing for Kraken Spot's call counter.
///
/// Kraken decays its public call counter at roughly one call per second, so
/// six burst requests cover a first burst of quote/book/candle work and the
/// bucket then releases one request per second. A `429` response is retried
/// under the shared pacing policy.
pub const KRAKEN_RATE_POLICY: RatePolicy = RatePolicy::new(6, Duration::from_secs(1));

/// Kraken `/0/public` market-data adapter.
///
/// The adapter is a thin, stateless transport over the public REST API: it owns
/// a [`Client`] with a 10 s timeout and a [`Clock`] used for `received_at` and
/// the closed-bar decision. The clock is injectable so tests are deterministic;
/// production uses [`WallClock`]. A [`Pacer`] holds the token bucket and the
/// HTTP 429 retry policy shared by every request.
#[derive(Debug)]
pub struct KrakenRest {
    base_url: String,
    client: Client,
    clock: Arc<dyn Clock>,
    pacer: Pacer,
}

impl KrakenRest {
    /// Creates an adapter for the production Kraken Spot API.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Venue`] when the HTTP client cannot be constructed
    /// (for example a broken TLS backend).
    pub fn new() -> Result<Self, DataError> {
        Self::with_base_url(KRAKEN_PUBLIC)
    }

    /// Creates an adapter for `base_url`, used by tests and by configuration.
    ///
    /// A trailing `/` is trimmed so `{base}/0/public/...` is built once,
    /// consistently.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Venue`] when the HTTP client cannot be constructed.
    pub fn with_base_url(base_url: impl Into<String>) -> Result<Self, DataError> {
        let base_url = base_url.into();
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            client: build_client()?,
            clock: Arc::new(WallClock),
            pacer: Pacer::new("kraken", KRAKEN_RATE_POLICY),
        })
    }

    /// Replaces the clock; the seam tests use to pin `now`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Replaces the request pacing and HTTP 429 retry policy.
    #[must_use]
    pub fn with_rate_policy(mut self, policy: RatePolicy) -> Self {
        self.pacer = Pacer::new("kraken", policy);
        self
    }

    /// The request pacing and HTTP 429 retry policy in force.
    #[must_use]
    pub const fn rate_policy(&self) -> RatePolicy {
        self.pacer.policy()
    }

    /// The configured base URL, without a trailing slash.
    #[must_use]
    pub const fn base_url(&self) -> &str {
        self.base_url.as_str()
    }

    /// Fetches the current top-of-book quote for `symbol`.
    ///
    /// Kraken's `Ticker` carries no venue timestamp, so [`Tick::venue_time`] is
    /// `None`; [`Tick::received_at`] is the adapter's clock at receipt. Sizes
    /// come from the third array element (the fractional lot volume), not the
    /// whole-lot count.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] for an unmapped symbol before any
    /// request is sent, [`DataError::Venue`] for a Kraken `error` array or an
    /// HTTP failure, and [`DataError::Protocol`] when the payload shape,
    /// response key, or a decimal is wrong.
    pub async fn ticker(&self, symbol: &str) -> Result<Tick, DataError> {
        let pair = kraken_pair_for_symbol(symbol)?;
        let query = [("pair", pair.pair.to_owned())];
        let result = self.get_json(KRAKEN_TICKER_PATH, &query, "Ticker").await?;
        let wire_value = single_pair_result(&result, pair, "Ticker")?;
        let wire = WireTicker::deserialize(wire_value).map_err(|error| DataError::Protocol {
            message: format!("Ticker payload: {error}"),
        })?;

        let ask = ticker_price(&wire.a, "a")?;
        let ask_qty = ticker_qty(&wire.a, "a")?;
        let bid = ticker_price(&wire.b, "b")?;
        let bid_qty = ticker_qty(&wire.b, "b")?;
        let last = ticker_price(&wire.c, "c")?;

        Ok(Tick {
            symbol: symbol.to_owned(),
            venue: ProviderId::Kraken,
            last: Some(last),
            bid: Some(bid),
            ask: Some(ask),
            bid_qty: Some(bid_qty),
            ask_qty: Some(ask_qty),
            open_24h: None,
            venue_time: None,
            received_at: self.clock.now(),
            sequence: None,
        })
    }

    /// Sends one public `GET` and returns the envelope's `result` value.
    ///
    /// The `error` array is checked first: Kraken reports failures as HTTP 200
    /// with a non-empty `error`, and a caller must never see a partial result in
    /// that case.
    async fn get_json(
        &self,
        path: &'static str,
        query: &[(&str, String)],
        shape: &'static str,
    ) -> Result<Value, DataError> {
        let url = format!("{}{path}", self.base_url);
        let response = self
            .pacer
            .send(|| self.client.get(&url).query(query))
            .await
            .map_err(|error| transport_error(path, &error))?;

        let status = response.status();
        if !status.is_success() {
            let body = read_error_body(response).await;
            let snippet = sanitize_snippet(&body);
            return Err(DataError::Venue {
                venue: ProviderId::Kraken,
                message: format!("HTTP {} from {shape}: {snippet}", status.as_u16()),
            });
        }

        let body = response.text().await.map_err(|_| DataError::Venue {
            venue: ProviderId::Kraken,
            message: format!("{shape} response body could not be read"),
        })?;

        decode_envelope(&body, shape)
    }
}

#[async_trait]
impl MarketDataSource for KrakenRest {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            book: true,
            trades: false,
            streaming: false,
            candles: true,
            funding: false,
            open_interest: false,
            unofficial: false,
        }
    }

    /// Always fails: Kraken streaming is WebSocket v2 (P2-T05), not this adapter.
    async fn subscribe(
        &self,
        _symbols: &[String],
        _sink: mpsc::Sender<MarketEvent>,
        _shutdown: watch::Receiver<bool>,
    ) -> Result<(), DataError> {
        Err(DataError::UnsupportedCapability {
            capability: Capability::Streaming,
        })
    }

    async fn backfill(&self, request: &BackfillRequest) -> Result<Vec<Bar>, DataError> {
        request.validate()?;
        let pair = kraken_pair_for_symbol(&request.symbol)?;
        let interval =
            interval_for(request.timeframe).ok_or_else(|| DataError::InvalidRequest {
                field: "timeframe",
                reason: format!("{:?} is not a Kraken OHLC interval", request.timeframe),
            })?;

        // Kraken's `since` is epoch seconds. `div_euclid` floors, so a start
        // inside a bar still includes that bar's boundary for the venue-side
        // filter; the exact `open_time >= start` check below drops it anyway.
        let since_seconds = request.start.as_millisecond().div_euclid(1_000);
        let query = [
            ("pair", pair.pair.to_owned()),
            ("interval", interval.to_owned()),
            ("since", since_seconds.to_string()),
        ];
        let result = self.get_json(KRAKEN_OHLC_PATH, &query, "OHLC").await?;
        let series = single_pair_result(&result, pair, "OHLC")?;
        let rows = series.as_array().ok_or_else(|| DataError::Protocol {
            message: "OHLC series is not an array".to_owned(),
        })?;

        let received_at = self.clock.now();
        let mut bars = Vec::with_capacity(rows.len());
        for row in rows {
            // A delisted or halted pair can answer `OHLC` rows priced at zero.
            // `Price` is positive-only, so one dead row would fail the whole
            // page; a row with no price is a minute with no trade, not
            // malformed data. Skip it and keep the rest of the series.
            if row_is_unpriced(row) {
                continue;
            }
            let bar = parse_ohlc_row(row, &request.symbol, request.timeframe, received_at)?;
            // Half-open range and closed bars only: the venue's final entry is
            // the current interval and returning it would leak the future.
            if bar.open_time >= request.start
                && bar.open_time < request.end
                && bar.is_closed(received_at)
            {
                bars.push(bar);
            }
        }

        bars.sort_by_key(|bar| bar.open_time);
        if let Some(max_bars) = request.max_bars
            && bars.len() > max_bars
        {
            // Keep the bars closest to `end`, which is what a warm-up window
            // ending at `end` needs.
            bars.drain(..bars.len() - max_bars);
        }
        Ok(bars)
    }

    /// Fetches the current book, at most `depth` levels per side.
    ///
    /// Kraken stamps each level, not the snapshot, so `venue_time` is the newest
    /// level stamp converted from seconds; a payload whose levels carry no stamp
    /// yields `None` rather than a fabricated instant.
    async fn snapshot_book(&self, symbol: &str, depth: usize) -> Result<BookSnapshot, DataError> {
        validate_depth(depth)?;
        if depth > MAX_DEPTH {
            return Err(DataError::InvalidRequest {
                field: "depth",
                reason: format!("Kraken Depth returns at most {MAX_DEPTH} levels per side"),
            });
        }
        let pair = kraken_pair_for_symbol(symbol)?;

        let query = [("pair", pair.pair.to_owned()), ("count", depth.to_string())];
        let result = self.get_json(KRAKEN_DEPTH_PATH, &query, "Depth").await?;
        let wire_value = single_pair_result(&result, pair, "Depth")?;
        let wire = WireDepth::deserialize(wire_value).map_err(|error| DataError::Protocol {
            message: format!("Depth payload: {error}"),
        })?;

        let (bids, bid_seconds) = parse_depth_side(&wire.bids, "bid")?;
        let (asks, ask_seconds) = parse_depth_side(&wire.asks, "ask")?;

        let venue_time = bid_seconds
            .into_iter()
            .chain(ask_seconds)
            .max()
            .map(|seconds| venue_time_from_seconds(seconds, "Depth level timestamp"))
            .transpose()?;

        let mut book = BookSnapshot::new(
            symbol,
            ProviderId::Kraken,
            bids,
            asks,
            venue_time,
            self.clock.now(),
            None,
        );

        if book.bids.is_empty() || book.asks.is_empty() {
            return Err(DataError::Protocol {
                message: format!(
                    "Depth {symbol} has an empty side; an empty book is not a flat quote"
                ),
            });
        }
        if let (Some(bid), Some(ask)) = (book.best_bid(), book.best_ask())
            && bid >= ask
        {
            return Err(DataError::Protocol {
                message: format!("Depth {symbol} is crossed: best bid {bid} >= best ask {ask}"),
            });
        }

        book.bids.truncate(depth);
        book.asks.truncate(depth);
        Ok(book)
    }
}

/// Kraken `OHLC` interval in minutes for a [`Timeframe`].
///
/// The venue's enum is `{1, 5, 15, 30, 60, 240, 1440, 10080, 21600}`; Algo Pal
/// models the first six. `Timeframe` is `#[non_exhaustive]`, so a variant added
/// later fails closed instead of guessing an interval.
const fn interval_for(timeframe: Timeframe) -> Option<&'static str> {
    match timeframe {
        Timeframe::M1 => Some("1"),
        Timeframe::M5 => Some("5"),
        Timeframe::M15 => Some("15"),
        Timeframe::H1 => Some("60"),
        Timeframe::H4 => Some("240"),
        Timeframe::D1 => Some("1440"),
        _ => None,
    }
}

/// Builds the shared client: 5 s connect and 10 s request timeouts, neutral
/// user agent, no auth.
///
/// # Errors
///
/// Returns [`DataError::Venue`] when the builder fails (typically TLS backend
/// initialization). The message omits the builder detail so environment-derived
/// text such as a proxy URL can never leak.
fn build_client() -> Result<Client, DataError> {
    Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .map_err(|_| DataError::Venue {
            venue: ProviderId::Kraken,
            message: "HTTP client construction failed".to_owned(),
        })
}

/// Maps a transport failure to a venue error without a URL, headers, or body.
fn transport_error(path: &'static str, error: &reqwest::Error) -> DataError {
    let kind = if error.is_timeout() {
        "request timed out"
    } else if error.is_connect() {
        "connection failed"
    } else if error.is_body() {
        "request body failed"
    } else if error.is_decode() {
        "response decode failed"
    } else {
        "transport failed"
    };
    DataError::Venue {
        venue: ProviderId::Kraken,
        message: format!("GET {path}: {kind}"),
    }
}

/// Reads at most [`MAX_ERROR_BODY_BYTES`] of a failed response body.
async fn read_error_body(mut response: Response) -> String {
    let mut body = Vec::new();
    while body.len() < MAX_ERROR_BODY_BYTES {
        match response.chunk().await {
            Ok(Some(chunk)) => body.extend_from_slice(&chunk),
            Ok(None) | Err(_) => break,
        }
    }
    String::from_utf8_lossy(&body).into_owned()
}

/// Collapses a body into a single bounded, control-free line.
fn sanitize_snippet(raw: &str) -> String {
    let mut characters = raw.chars();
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
    let collapsed = head.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "<empty body>".to_owned();
    }
    if characters.next().is_some() {
        return format!("{collapsed}…");
    }
    collapsed
}

/// Decodes Kraken's `{error, result}` envelope, refusing a non-empty `error`.
fn decode_envelope(body: &str, shape: &'static str) -> Result<Value, DataError> {
    let envelope: Envelope = serde_json::from_str(body).map_err(|error| DataError::Protocol {
        message: format!("{shape} payload: {error}"),
    })?;

    if !envelope.error.is_empty() {
        return Err(DataError::Venue {
            venue: ProviderId::Kraken,
            message: format!("{shape}: {}", summarize_errors(&envelope.error)),
        });
    }

    Ok(envelope.result)
}

/// Joins a Kraken `error` array into one bounded, sanitized line.
fn summarize_errors(errors: &[String]) -> String {
    let joined = errors
        .iter()
        .take(MAX_VENUE_ERRORS)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("; ");
    let mut snippet = sanitize_snippet(&joined);
    if errors.len() > MAX_VENUE_ERRORS {
        snippet.push('…');
    }
    snippet
}

/// Extracts the response entry carrying the mapped `AssetPairs` key.
///
/// The key is stored in the symbol table, never derived from the request pair
/// (`PAXGUSD` is not `ZPAXGZUSD`). A missing key is a protocol error listing what
/// the venue did return, so a wrong binding is visible instead of silent.
fn single_pair_result<'a>(
    result: &'a Value,
    pair: &KrakenPair,
    shape: &'static str,
) -> Result<&'a Value, DataError> {
    let object = result.as_object().ok_or_else(|| DataError::Protocol {
        message: format!("{shape} result is not an object"),
    })?;
    if let Some(value) = object.get(pair.result_key) {
        return Ok(value);
    }
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let shown = keys.iter().take(4).copied().collect::<Vec<_>>().join(", ");
    Err(DataError::Protocol {
        message: format!(
            "{shape} result has no {:?} key (venue keys: {shown})",
            pair.result_key
        ),
    })
}

/// Converts an epoch-second venue stamp into an instant, rejecting bad units.
fn venue_time_from_seconds(seconds: i64, context: &str) -> Result<Timestamp, DataError> {
    if seconds < MIN_VENUE_SECONDS {
        return Err(DataError::Protocol {
            message: format!("{context} {seconds} is below the seconds floor"),
        });
    }
    let millis = seconds
        .checked_mul(1_000)
        .ok_or_else(|| DataError::Protocol {
            message: format!("{context} {seconds} overflows milliseconds"),
        })?;
    Timestamp::from_millisecond(millis).map_err(|error| DataError::Protocol {
        message: format!("{context} {millis}: {error}"),
    })
}

/// Parses a positive venue price.
fn parse_price(raw: &str, context: &str) -> Result<Price, DataError> {
    let price = Price::try_from(raw).map_err(|error| DataError::Protocol {
        message: format!("{context} is not a price: {error}"),
    })?;
    if !price.is_positive() {
        return Err(DataError::Protocol {
            message: format!("{context} is not positive: {price}"),
        });
    }
    Ok(price)
}

/// Parses a non-negative venue quantity.
fn parse_qty(raw: &str, context: &str) -> Result<Qty, DataError> {
    let qty = Qty::try_from(raw).map_err(|error| DataError::Protocol {
        message: format!("{context} is not a quantity: {error}"),
    })?;
    if qty.is_negative() {
        return Err(DataError::Protocol {
            message: format!("{context} is negative: {qty}"),
        });
    }
    Ok(qty)
}

/// Reads one element of a `Ticker` price/size array as text.
fn ticker_element<'a>(
    array: &'a [String],
    index: usize,
    field: &'static str,
) -> Result<&'a str, DataError> {
    array
        .get(index)
        .map(String::as_str)
        .ok_or_else(|| DataError::Protocol {
            message: format!("Ticker {field} has no element {index}"),
        })
}

/// Parses a `Ticker` price field (`a[0]`, `b[0]`, `c[0]`).
fn ticker_price(array: &[String], field: &'static str) -> Result<Price, DataError> {
    parse_price(
        ticker_element(array, 0, field)?,
        &format!("Ticker {field}[0]"),
    )
}

/// Parses a `Ticker` fractional lot volume (`a[2]`, `b[2]`).
fn ticker_qty(array: &[String], field: &'static str) -> Result<Qty, DataError> {
    parse_qty(
        ticker_element(array, 2, field)?,
        &format!("Ticker {field}[2]"),
    )
}

/// Parses one `Depth` side into canonical levels plus the newest stamp seen.
fn parse_depth_side(
    raw_levels: &[Value],
    side: &'static str,
) -> Result<(Vec<BookLevel>, Option<i64>), DataError> {
    let mut levels = Vec::with_capacity(raw_levels.len());
    let mut newest: Option<i64> = None;
    for raw in raw_levels {
        let (level, seconds) = parse_depth_level(raw, side)?;
        levels.push(level);
        if let Some(seconds) = seconds {
            newest = Some(newest.map_or(seconds, |current| current.max(seconds)));
        }
    }
    Ok((levels, newest))
}

/// Parses one `[price, volume, timestamp_seconds]` book level.
fn parse_depth_level(
    raw: &Value,
    side: &'static str,
) -> Result<(BookLevel, Option<i64>), DataError> {
    let level = raw.as_array().ok_or_else(|| DataError::Protocol {
        message: format!("Depth {side} level is not an array"),
    })?;
    let price_text = level
        .first()
        .and_then(Value::as_str)
        .ok_or_else(|| DataError::Protocol {
            message: format!("Depth {side} level price is not a decimal string"),
        })?;
    let qty_text = level
        .get(1)
        .and_then(Value::as_str)
        .ok_or_else(|| DataError::Protocol {
            message: format!("Depth {side} level volume is not a decimal string"),
        })?;
    let price = parse_price(price_text, &format!("Depth {side} level price"))?;
    let qty = parse_qty(qty_text, &format!("Depth {side} level volume"))?;
    if !qty.is_positive() {
        return Err(DataError::Protocol {
            message: format!("Depth {side} level {price} has no resting size"),
        });
    }
    let seconds = match level.get(2) {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_i64().ok_or_else(|| DataError::Protocol {
            message: format!("Depth {side} level timestamp is not integer seconds"),
        })?),
    };
    Ok((BookLevel::new(price, qty), seconds))
}

/// True when an `OHLC` row carries the venue's zero "no trade" price.
///
/// Kraken answers `0.0000000` for a pair it no longer trades; the decimals
/// parse fine, but no positive [`Price`] exists for them.
fn row_is_unpriced(raw: &Value) -> bool {
    raw.as_array()
        .and_then(|row| row.get(1))
        .and_then(Value::as_str)
        .and_then(|open| rust_decimal::Decimal::from_str_exact(open).ok())
        .is_some_and(|open| !open.is_sign_positive() || open.is_zero())
}

/// Reads one `OHLC` row field as a decimal string.
fn row_text<'a>(value: &'a Value, field: &'static str) -> Result<&'a str, DataError> {
    value.as_str().ok_or_else(|| DataError::Protocol {
        message: format!("OHLC row {field} is not a decimal string"),
    })
}

/// Converts one `OHLC` row into a [`Bar`].
///
/// Row layout is `[time, open, high, low, close, vwap, volume, count]` with
/// `time` in epoch seconds. `vwap` has no field on [`Bar`] and is ignored; the
/// venue's `last` scalar is not a row and never reaches this function.
fn parse_ohlc_row(
    raw: &Value,
    symbol: &str,
    timeframe: Timeframe,
    received_at: Timestamp,
) -> Result<Bar, DataError> {
    let row = raw.as_array().ok_or_else(|| DataError::Protocol {
        message: "OHLC row is not an array".to_owned(),
    })?;
    let [time, open, high, low, close, _vwap, volume, count, ..] = row.as_slice() else {
        return Err(DataError::Protocol {
            message: format!("OHLC row has {} elements, expected 8", row.len()),
        });
    };

    let seconds = time.as_i64().ok_or_else(|| DataError::Protocol {
        message: "OHLC row time is not integer seconds".to_owned(),
    })?;
    let open = parse_price(row_text(open, "open")?, "OHLC row open")?;
    let high = parse_price(row_text(high, "high")?, "OHLC row high")?;
    let low = parse_price(row_text(low, "low")?, "OHLC row low")?;
    let close = parse_price(row_text(close, "close")?, "OHLC row close")?;
    let volume = parse_qty(row_text(volume, "volume")?, "OHLC row volume")?;
    let trade_count = count.as_i64().ok_or_else(|| DataError::Protocol {
        message: "OHLC row count is not an integer".to_owned(),
    })?;
    let trades = u32::try_from(trade_count).map_err(|_| DataError::Protocol {
        message: format!("OHLC row count {trade_count} does not fit a u32"),
    })?;

    Ok(Bar {
        symbol: symbol.to_owned(),
        venue: ProviderId::Kraken,
        timeframe,
        open_time: venue_time_from_seconds(seconds, "OHLC row time")?,
        open,
        high,
        low,
        close,
        volume,
        trades: Some(trades),
        received_at,
    })
}

/// Kraken's response envelope: `{"error": [...], "result": {...}}`.
#[derive(Debug, Deserialize)]
struct Envelope {
    /// Kraken's error strings; empty on success. Checked before `result`.
    #[serde(default)]
    error: Vec<String>,
    /// The payload, present even when it is meaningless because `error` is set.
    #[serde(default)]
    result: Value,
}

/// `Ticker` result entry: only the fields Algo Pal's [`Tick`] uses.
#[derive(Debug, Deserialize)]
struct WireTicker {
    /// Ask `[price, whole lot volume, lot volume]`.
    a: Vec<String>,
    /// Bid `[price, whole lot volume, lot volume]`.
    b: Vec<String>,
    /// Last trade `[price, lot volume]`.
    c: Vec<String>,
}

/// `Depth` result entry: `[price, volume, timestamp_seconds]` rows per side.
#[derive(Debug, Deserialize)]
struct WireDepth {
    bids: Vec<Value>,
    asks: Vec<Value>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::row_is_unpriced;

    #[test]
    fn a_zero_priced_ohlc_row_is_unpriced_not_an_error() {
        // Kraken answers `0.0000000` for a pair it no longer trades; that is a
        // minute with no trade, and must not fail the whole page.
        let dead = json!([
            1_767_225_600,
            "0.0000000",
            "0.0000000",
            "0.0000000",
            "0.0000000",
            "0.0",
            "0.0",
            0
        ]);
        assert!(row_is_unpriced(&dead));

        let live = json!([
            1_767_225_600,
            "0.00001000",
            "0.00001000",
            "0.00001000",
            "0.00001000",
            "0.0",
            "1.0",
            1
        ]);
        assert!(!row_is_unpriced(&live));

        let negative = json!([1, "-1.0", "0", "0", "0", "0", "0", 0]);
        assert!(row_is_unpriced(&negative));

        // Anything not shaped like a row is left to the row parser to reject.
        assert!(!row_is_unpriced(&json!("last")));
    }
}

/// Fuzz-only entrypoints for the Kraken REST body decoders.
///
/// Compiled only with the off-by-default `fuzz-parsers` feature. Each function
/// decodes one raw response body exactly as the production adapter does after
/// `get_json` returns, using the fixed `BTC/USD` pair mapping and a fixed
/// received-at timestamp so fuzzing is deterministic and needs no network.
#[cfg(feature = "fuzz-parsers")]
pub(crate) mod fuzz {
    use ap_core::enums::{ProviderId, Timeframe};
    use jiff::Timestamp;
    use serde::Deserialize;

    use super::{
        BookSnapshot, DataError, WireDepth, WireTicker, decode_envelope, kraken_pair_for_symbol,
        parse_depth_side, parse_ohlc_row, row_is_unpriced, single_pair_result, ticker_price,
        ticker_qty, venue_time_from_seconds,
    };

    /// Deterministic received-at stamp in Unix milliseconds.
    const FIXED_NOW_MS: i64 = 1_796_511_400_000;

    /// The internal symbol every wrapper requests.
    const SYMBOL: &str = "BTC/USD";
    /// Book depth requested by the wrapper.
    const DEPTH: usize = 10;

    /// Fixed instant used for `received_at`.
    fn fixed_now() -> Result<Timestamp, DataError> {
        Timestamp::from_millisecond(FIXED_NOW_MS).map_err(|error| DataError::Protocol {
            message: format!("fuzz fixed clock: {error}"),
        })
    }

    /// Decodes a `Ticker` response body, mirroring [`super::KrakenRest::ticker`].
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Protocol`] on malformed JSON, a missing pair key,
    /// wrong field shapes, or unparseable prices/quantities; [`DataError::Venue`]
    /// when the envelope carries a non-empty `error` array.
    pub fn parse_ticker_body(body: &str) -> Result<(), DataError> {
        let pair = kraken_pair_for_symbol(SYMBOL)?;
        let result = decode_envelope(body, "Ticker")?;
        let wire_value = single_pair_result(&result, pair, "Ticker")?;
        let wire = WireTicker::deserialize(wire_value).map_err(|error| DataError::Protocol {
            message: format!("Ticker payload: {error}"),
        })?;

        let _ = ticker_price(&wire.a, "a")?;
        let _ = ticker_qty(&wire.a, "a")?;
        let _ = ticker_price(&wire.b, "b")?;
        let _ = ticker_qty(&wire.b, "b")?;
        let _ = ticker_price(&wire.c, "c")?;
        Ok(())
    }

    /// Decodes a `Depth` response body into a validated book snapshot,
    /// mirroring the decode-and-check half of [`super::KrakenRest::snapshot_book`].
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Protocol`] on malformed JSON, a missing pair key,
    /// bad levels or timestamps, an empty side, or a crossed book;
    /// [`DataError::Venue`] for a non-empty `error` array.
    pub fn parse_depth_body(body: &str) -> Result<(), DataError> {
        let pair = kraken_pair_for_symbol(SYMBOL)?;
        let result = decode_envelope(body, "Depth")?;
        let wire_value = single_pair_result(&result, pair, "Depth")?;
        let wire = WireDepth::deserialize(wire_value).map_err(|error| DataError::Protocol {
            message: format!("Depth payload: {error}"),
        })?;

        let (bids, bid_seconds) = parse_depth_side(&wire.bids, "bid")?;
        let (asks, ask_seconds) = parse_depth_side(&wire.asks, "ask")?;

        let venue_time = bid_seconds
            .into_iter()
            .chain(ask_seconds)
            .max()
            .map(|seconds| venue_time_from_seconds(seconds, "Depth level timestamp"))
            .transpose()?;

        let mut book = BookSnapshot::new(
            SYMBOL,
            ProviderId::Kraken,
            bids,
            asks,
            venue_time,
            fixed_now()?,
            None,
        );

        if book.bids.is_empty() || book.asks.is_empty() {
            return Err(DataError::Protocol {
                message: format!(
                    "Depth {SYMBOL} has an empty side; an empty book is not a flat quote"
                ),
            });
        }
        if let (Some(bid), Some(ask)) = (book.best_bid(), book.best_ask())
            && bid >= ask
        {
            return Err(DataError::Protocol {
                message: format!("Depth {SYMBOL} is crossed: best bid {bid} >= best ask {ask}"),
            });
        }

        book.bids.truncate(DEPTH);
        book.asks.truncate(DEPTH);
        Ok(())
    }

    /// Decodes an `OHLC` response body, mirroring the per-row parsing in
    /// [`super::KrakenRest::backfill`].
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Protocol`] on malformed JSON, a missing pair key,
    /// a non-array series, or a bad row; [`DataError::Venue`] for a non-empty
    /// `error` array.
    pub fn parse_ohlc_body(body: &str) -> Result<(), DataError> {
        let pair = kraken_pair_for_symbol(SYMBOL)?;
        let result = decode_envelope(body, "OHLC")?;
        let series = single_pair_result(&result, pair, "OHLC")?;
        let rows = series.as_array().ok_or_else(|| DataError::Protocol {
            message: "OHLC series is not an array".to_owned(),
        })?;

        let received_at = fixed_now()?;
        for row in rows {
            if row_is_unpriced(row) {
                continue;
            }
            let _bar = parse_ohlc_row(row, SYMBOL, Timeframe::H1, received_at)?;
        }
        Ok(())
    }
}
