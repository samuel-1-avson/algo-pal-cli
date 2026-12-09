//! Coinbase Exchange public candles: a history seeder, and nothing else.
//!
//! Human approval (decision D-016 in `docs/rust-tui/PROGRESS.md`) scopes this
//! adapter to **history seeding only**. It is never a quote source, a trading
//! venue, or an order path: it advertises only [`Capability::Candles`], sends
//! no credentials, and fails closed with [`DataError::UnsupportedCapability`]
//! for streaming and book requests.
//!
//! # Endpoint
//!
//! ```text
//! GET https://api.exchange.coinbase.com/products/{product_id}/candles
//!     ?granularity={60|300|900|3600|21600|86400}
//!     &start={RFC 3339 timestamp}&end={RFC 3339 timestamp}
//! ```
//!
//! Source: <https://docs.cdp.coinbase.com/exchange/reference/exchangerestapi_getproductcandles>
//! (verified against a live public response; see
//! `crates/ap-data/tests/fixtures/coinbase/README.md`).
//!
//! - Public and unauthenticated. The client sends only a neutral
//!   `algopal/0.1` user agent and a 10 s timeout; no auth header is ever
//!   attached.
//! - Each row is `[time, low, high, open, close, volume]`. `time` is epoch
//!   **seconds**, the other five are JSON **numbers**. There is no trade
//!   count, so [`Bar::trades`] is always `None`.
//! - Rows arrive **newest first**; this adapter sorts them ascending.
//! - `start` and `end` are both inclusive of a bar opening on them, so a
//!   `granularity=3600` request from 00:00 to 06:00 returns seven rows.
//!   The adapter filters the half-open `[start, end)` locally.
//! - The venue rejects a span wider than 300 aggregations, and a 300 h span
//!   returns 301 rows. Pagination therefore advances in
//!   `(COINBASE_PAGE_ROWS - 1) × granularity` windows, which keeps every
//!   request at or below 300 rows. Pages sleep at least [`MIN_PAGE_DELAY`]
//!   (150 ms) apart, and a range needing more than [`MAX_COINBASE_PAGES`]
//!   pages is rejected before the first request.
//!
//! # Exactness
//!
//! JSON numbers are read as their literal text by a small scanner (the same
//! reason `kraken::ws` has one): `serde_json` would decode them to `f64` and
//! lose digits. Prices and volumes go straight into [`Price`]/[`Qty`], so
//! money never passes through a binary float. A row that is not exactly six
//! numbers, a non-positive price, or a negative volume is a
//! [`DataError::Protocol`] failure, never a silent skip.
//!
//! Symbol mapping is the explicit [`COINBASE_PRODUCTS`] table. Case,
//! separators, and aliases are never guessed; an unmapped symbol is
//! [`DataError::InvalidRequest`] before a request leaves the process.

use std::sync::Arc;
use std::time::Duration;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Clock, Price, Qty, WallClock};
use async_trait::async_trait;
use jiff::Timestamp;
use reqwest::{Client, Response};
use tokio::sync::{mpsc, watch};
use tokio::time::sleep;

use crate::source::{DataError, MarketDataSource};
use crate::types::{BackfillRequest, Bar, Capabilities, Capability, MarketEvent};

/// Base URL of the Coinbase Exchange public REST API.
pub const COINBASE_EXCHANGE: &str = "https://api.exchange.coinbase.com";

/// Explicit mapping from Algo Pal symbols to Coinbase product ids.
///
/// Every entry is a crypto instrument the P2 registry serves from
/// Kraken/Hyperliquid and a USD product Coinbase lists as `online`. The table
/// was verified against the recorded `GET /products` excerpt in
/// `tests/fixtures/coinbase/products_usd_online.json`, which
/// `tests/coinbase.rs` re-checks. Fiat pairs (`EUR/USD`, `GBP/USD`) are not
/// Coinbase products and are deliberately absent.
pub const COINBASE_PRODUCTS: &[(&str, &str)] = &[
    ("BTC/USD", "BTC-USD"),
    ("ETH/USD", "ETH-USD"),
    ("SOL/USD", "SOL-USD"),
    ("BNB/USD", "BNB-USD"),
    ("XRP/USD", "XRP-USD"),
    ("DOGE/USD", "DOGE-USD"),
    ("PAXG/USD", "PAXG-USD"),
];

/// Maximum rows Coinbase returns per candle request.
pub const COINBASE_PAGE_ROWS: u32 = 300;

/// Maximum page requests one [`CoinbaseRest::backfill`] call will issue.
///
/// A range that needs more pages is rejected before the first venue call, so a
/// bad date range cannot turn into thousands of REST requests.
pub const MAX_COINBASE_PAGES: u64 = 2_000;

/// Minimum spacing between two candle page requests.
///
/// Coinbase documents a public rate limit of 10 requests per second per IP;
/// 150 ms keeps the pager at roughly 6–7 requests per second.
pub const MIN_PAGE_DELAY: Duration = Duration::from_millis(150);

/// Per-request timeout. Every external call needs one (rust-engineering §4).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// TCP/TLS connect timeout, shorter than the whole-request budget.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Neutral user agent; the adapter identifies itself and no one else.
const USER_AGENT: &str = "algopal/0.1";

/// Cap on how much of a failed response body is read, in bytes.
const MAX_ERROR_BODY_BYTES: usize = 1_024;

/// Cap on the sanitized error snippet, in characters.
const MAX_ERROR_SNIPPET_CHARS: usize = 200;

/// Number of values in one candle row: `[time, low, high, open, close, volume]`.
const ROW_FIELDS: usize = 6;

/// Coinbase Exchange public-candle adapter.
///
/// The adapter owns a [`Client`] with a 10 s timeout and an injected [`Clock`]
/// used for `received_at` and the closed-bar decision. It holds no credentials
/// and no mutable state; the page delay is the only tunable.
#[derive(Debug)]
pub struct CoinbaseRest {
    base_url: String,
    client: Client,
    clock: Arc<dyn Clock>,
    page_delay: Duration,
}

impl CoinbaseRest {
    /// Creates an adapter for Coinbase Exchange production.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Venue`] when the HTTP client cannot be constructed
    /// (for example a broken TLS backend). A construction failure is never
    /// downgraded to a client without timeouts.
    pub fn new() -> Result<Self, DataError> {
        Self::with_base_url(COINBASE_EXCHANGE)
    }

    /// Creates an adapter for `base_url`, used by tests and by configuration.
    ///
    /// A trailing `/` is trimmed so `{base}/products/...` is built once,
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
            page_delay: MIN_PAGE_DELAY,
        })
    }

    /// Replaces the clock; the seam tests use to pin `now`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Replaces the delay between page requests, clamped to [`MIN_PAGE_DELAY`].
    ///
    /// The floor is part of the public-endpoint contract, not a suggestion: a
    /// caller cannot configure the pager below 150 ms.
    #[must_use]
    pub fn with_page_delay(mut self, delay: Duration) -> Self {
        self.page_delay = delay.max(MIN_PAGE_DELAY);
        self
    }

    /// The configured base URL, without a trailing slash.
    #[must_use]
    pub const fn base_url(&self) -> &str {
        self.base_url.as_str()
    }

    /// The effective delay between page requests, never below
    /// [`MIN_PAGE_DELAY`].
    #[must_use]
    pub const fn page_delay(&self) -> Duration {
        self.page_delay
    }

    /// Maps an internal Algo Pal symbol to its Coinbase product id.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] naming `symbol` when the symbol is
    /// not in [`COINBASE_PRODUCTS`]. Matching is exact: there is no case
    /// folding, separator stripping, or fuzzy fallback.
    pub fn product_for_symbol(symbol: &str) -> Result<&'static str, DataError> {
        COINBASE_PRODUCTS
            .iter()
            .find_map(|(internal, product)| (*internal == symbol).then_some(*product))
            .ok_or_else(|| DataError::InvalidRequest {
                field: "symbol",
                reason: format!("{symbol:?} is not mapped to a Coinbase product"),
            })
    }

    /// Fetches closed bars for `[request.start, request.end)` in ascending order.
    ///
    /// The range is served page by page, each page spanning at most
    /// `(COINBASE_PAGE_ROWS - 1) × granularity` so the venue never has to
    /// truncate or reject it. Page windows are contiguous and half-open; a bar
    /// opening exactly on a page boundary is returned once, by the next page.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] for an invalid request, an
    /// unmapped symbol, an unsupported timeframe (`H4` has no Coinbase
    /// granularity), or a range needing more than [`MAX_COINBASE_PAGES`]
    /// pages; [`DataError::Venue`] on transport and HTTP failures; and
    /// [`DataError::Protocol`] on a malformed payload.
    pub async fn candles(&self, request: &BackfillRequest) -> Result<Vec<Bar>, DataError> {
        request.validate()?;
        let product = Self::product_for_symbol(&request.symbol)?;
        let granularity =
            granularity_for(request.timeframe).ok_or_else(|| DataError::InvalidRequest {
                field: "timeframe",
                reason: format!(
                    "{:?} is not a Coinbase candle granularity",
                    request.timeframe
                ),
            })?;

        let step_ms = page_step_ms(granularity);
        let start_ms = request.start.as_millisecond();
        let end_ms = request.end.as_millisecond();
        let span = u64::try_from(
            end_ms
                .checked_sub(start_ms)
                .ok_or_else(|| range_error("range is not representable"))?,
        )
        .map_err(|_| range_error("range is not representable"))?;
        let step =
            u64::try_from(step_ms).map_err(|_| range_error("page width is not representable"))?;
        if span.div_ceil(step) > MAX_COINBASE_PAGES {
            return Err(range_error(&format!(
                "range needs more than the {MAX_COINBASE_PAGES} pages this source will request"
            )));
        }

        let now = self.clock.now();
        let mut bars = Vec::new();
        let mut cursor = start_ms;
        while cursor < end_ms {
            let page_end = cursor.saturating_add(step_ms).min(end_ms);
            let rows = self
                .fetch_page(product, granularity, cursor, page_end)
                .await?;
            for row in rows {
                let bar = row.into_bar(&request.symbol, request.timeframe, now)?;
                let open_ms = bar.open_time.as_millisecond();
                // Half-open page window, then the request's own half-open
                // range, then the closed-bar rule. A forming bar at the venue
                // or a bar opening at `end` never reaches the caller.
                if open_ms < cursor
                    || open_ms >= page_end
                    || bar.open_time < request.start
                    || bar.open_time >= request.end
                    || !bar.is_closed(now)
                {
                    continue;
                }
                bars.push(bar);
            }
            cursor = page_end;
            if cursor < end_ms {
                sleep(self.page_delay).await;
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

    /// Sends one candle request and parses its rows.
    async fn fetch_page(
        &self,
        product: &str,
        granularity: u32,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Vec<WireCandle>, DataError> {
        let start = page_instant(start_ms)?;
        let end = page_instant(end_ms)?;
        let response = self
            .client
            .get(self.candles_url(product))
            .query(&[
                ("granularity", granularity.to_string()),
                ("start", start.to_string()),
                ("end", end.to_string()),
            ])
            .send()
            .await
            .map_err(|error| transport_error(&error))?;

        let status = response.status();
        if !status.is_success() {
            let body = read_error_body(response).await;
            let snippet = sanitize_snippet(&body);
            return Err(DataError::Venue {
                venue: ProviderId::Coinbase,
                message: format!("HTTP {} from candles: {snippet}", status.as_u16()),
            });
        }

        let body = response.text().await.map_err(|_| DataError::Venue {
            venue: ProviderId::Coinbase,
            message: "candles response body could not be read".to_owned(),
        })?;
        parse_candles(&body)
    }

    /// Absolute URL of one product's candles endpoint.
    ///
    /// `product` always comes from [`COINBASE_PRODUCTS`], so it is a safe path
    /// segment and never caller-controlled text.
    fn candles_url(&self, product: &str) -> String {
        format!("{}/products/{product}/candles", self.base_url)
    }
}

#[async_trait]
impl MarketDataSource for CoinbaseRest {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            book: false,
            trades: false,
            streaming: false,
            candles: true,
            funding: false,
            open_interest: false,
            unofficial: false,
        }
    }

    /// Always fails: this source is a history seeder and never streams.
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
        self.candles(request).await
    }

    /// Always fails: Coinbase is not a quote source, so it serves no book.
    async fn snapshot_book(&self, _symbol: &str, _depth: usize) -> Result<Book, DataError> {
        Err(DataError::UnsupportedCapability {
            capability: Capability::Book,
        })
    }
}

/// Alias that keeps the unsupported-book signature readable.
type Book = crate::types::BookSnapshot;

/// Coinbase candle granularity, in seconds, for a [`Timeframe`].
///
/// `H4` has no Coinbase granularity (the venue offers 60, 300, 900, 3600,
/// 21600, and 86400 only), and [`Timeframe`] is `#[non_exhaustive]`, so every
/// unmapped variant fails closed instead of guessing.
const fn granularity_for(timeframe: Timeframe) -> Option<u32> {
    match timeframe {
        Timeframe::M1 => Some(60),
        Timeframe::M5 => Some(300),
        Timeframe::M15 => Some(900),
        Timeframe::H1 => Some(3_600),
        Timeframe::D1 => Some(86_400),
        _ => None,
    }
}

/// Width of one page in milliseconds, sized to yield at most 300 venue rows.
///
/// Both Coinbase endpoints are inclusive, so a 300-interval span returns 301
/// rows. One fewer interval keeps every request within the documented cap.
fn page_step_ms(granularity: u32) -> i64 {
    i64::from(COINBASE_PAGE_ROWS - 1) * i64::from(granularity) * 1_000
}

/// A typed `range` validation error.
fn range_error(reason: &str) -> DataError {
    DataError::InvalidRequest {
        field: "range",
        reason: reason.to_owned(),
    }
}

/// Converts a page boundary into a [`Timestamp`].
fn page_instant(millis: i64) -> Result<Timestamp, DataError> {
    Timestamp::from_millisecond(millis).map_err(|_| range_error("page boundary is not an instant"))
}

/// Builds the shared client: 5 s connect and 10 s request timeouts, neutral
/// user agent, no auth.
///
/// # Errors
///
/// Returns [`DataError::Venue`] when the builder fails (typically TLS backend
/// initialization). The message deliberately omits the builder detail so a
/// proxy URL or other environment-derived text can never leak.
fn build_client() -> Result<Client, DataError> {
    Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .map_err(|_| DataError::Venue {
            venue: ProviderId::Coinbase,
            message: "HTTP client construction failed".to_owned(),
        })
}

/// Maps a transport failure to a venue error without a URL, headers, or body.
fn transport_error(error: &reqwest::Error) -> DataError {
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
        venue: ProviderId::Coinbase,
        message: format!("GET candles: {kind}"),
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

/// One parsed candle row: `[time, low, high, open, close, volume]`.
#[derive(Debug)]
struct WireCandle {
    /// Bar open time, epoch seconds.
    time: i64,
    low: Price,
    high: Price,
    open: Price,
    close: Price,
    volume: Qty,
}

impl WireCandle {
    /// Converts one venue row into a [`Bar`].
    fn into_bar(
        self,
        symbol: &str,
        timeframe: Timeframe,
        received_at: Timestamp,
    ) -> Result<Bar, DataError> {
        if self.time < 0 {
            return Err(protocol(format!(
                "candles time {} is before the Unix epoch",
                self.time
            )));
        }
        let open_ms = self
            .time
            .checked_mul(1_000)
            .ok_or_else(|| protocol(format!("candles time {} is not representable", self.time)))?;
        let open_time = Timestamp::from_millisecond(open_ms)
            .map_err(|error| protocol(format!("candles time {}: {error}", self.time)))?;
        Ok(Bar {
            symbol: symbol.to_owned(),
            venue: ProviderId::Coinbase,
            timeframe,
            open_time,
            open: self.open,
            high: self.high,
            low: self.low,
            close: self.close,
            volume: self.volume,
            trades: None,
            received_at,
        })
    }
}

/// Builds a protocol error, prefixed so the payload family is identifiable.
fn protocol(message: impl Into<String>) -> DataError {
    DataError::Protocol {
        message: format!("candles payload: {}", message.into()),
    }
}

/// Clips a field for an error message so a huge token cannot flood a log.
fn clip(text: &str) -> String {
    text.chars().take(32).collect()
}

/// Parses a Coinbase candles body into exact rows.
///
/// The reader preserves every number as its literal text; `serde_json` would
/// turn it into `f64` first (see the module documentation).
fn parse_candles(body: &str) -> Result<Vec<WireCandle>, DataError> {
    let mut reader = JsonReader::new(body);
    reader.skip_whitespace();
    reader.expect(b'[', "an array of candle rows")?;
    reader.skip_whitespace();
    let mut candles = Vec::new();
    if reader.peek() == Some(b']') {
        reader.pos += 1;
    } else {
        loop {
            candles.push(reader.parse_row(candles.len())?);
            reader.skip_whitespace();
            match reader.bump() {
                Some(b',') => {}
                Some(b']') => break,
                Some(byte) => {
                    return Err(protocol(format!(
                        "expected ',' or ']' after candle row {}, found {:?}",
                        candles.len() - 1,
                        char::from(byte)
                    )));
                }
                None => {
                    return Err(protocol(
                        "payload ended before the closing ']' of the row array",
                    ));
                }
            }
        }
    }
    reader.skip_whitespace();
    if reader.pos != reader.bytes.len() {
        return Err(protocol(format!(
            "{} trailing bytes after the row array",
            reader.bytes.len() - reader.pos
        )));
    }
    Ok(candles)
}

/// A minimal JSON reader for the candle payload, exact for numbers.
struct JsonReader<'a> {
    /// Raw body bytes, for ASCII scanning.
    bytes: &'a [u8],
    /// Original body, for exact number text.
    raw: &'a str,
    /// Cursor into `bytes`.
    pos: usize,
}

impl<'a> JsonReader<'a> {
    /// Starts at the beginning of `raw`.
    const fn new(raw: &'a str) -> Self {
        Self {
            bytes: raw.as_bytes(),
            raw,
            pos: 0,
        }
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

    /// Consumes `expected`, or fails with `context`.
    fn expect(&mut self, expected: u8, context: &str) -> Result<(), DataError> {
        self.skip_whitespace();
        match self.bump() {
            Some(byte) if byte == expected => Ok(()),
            Some(byte) => Err(protocol(format!(
                "expected {:?} for {context}, found {:?}",
                char::from(expected),
                char::from(byte)
            ))),
            None => Err(protocol(format!(
                "payload ended before {:?} for {context}",
                char::from(expected)
            ))),
        }
    }

    /// Parses one candle row of exactly [`ROW_FIELDS`] numbers.
    fn parse_row(&mut self, index: usize) -> Result<WireCandle, DataError> {
        self.expect(b'[', &format!("the opening bracket of row {index}"))?;
        let mut fields: [&'a str; ROW_FIELDS] = [""; ROW_FIELDS];
        for (slot, field) in fields.iter_mut().enumerate() {
            *field = self.parse_number(index, slot)?;
            if slot + 1 < ROW_FIELDS {
                self.expect(b',', &format!("a comma between the fields of row {index}"))?;
            }
        }
        self.expect(b']', &format!("the end of row {index}"))?;

        let time = fields[0].parse::<i64>().map_err(|error| {
            protocol(format!(
                "row {index} time {:?} is not an integer: {error}",
                clip(fields[0])
            ))
        })?;
        Ok(WireCandle {
            time,
            low: candle_price(index, "low", fields[1])?,
            high: candle_price(index, "high", fields[2])?,
            open: candle_price(index, "open", fields[3])?,
            close: candle_price(index, "close", fields[4])?,
            volume: candle_qty(index, fields[5])?,
        })
    }

    /// Parses one JSON number and returns its literal text.
    fn parse_number(&mut self, index: usize, slot: usize) -> Result<&'a str, DataError> {
        self.skip_whitespace();
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let integer_start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == integer_start {
            return Err(protocol(format!(
                "row {index} field {slot} is not a JSON number"
            )));
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let fraction_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == fraction_start {
                return Err(protocol(format!(
                    "row {index} field {slot} has a decimal point with no digits"
                )));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exponent_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == exponent_start {
                return Err(protocol(format!(
                    "row {index} field {slot} has an exponent with no digits"
                )));
            }
        }
        self.raw.get(start..self.pos).ok_or_else(|| {
            protocol(format!(
                "row {index} field {slot} is not valid UTF-8 at the cursor"
            ))
        })
    }
}

/// Parses one exact, positive price field.
fn candle_price(index: usize, field: &'static str, text: &str) -> Result<Price, DataError> {
    let price = Price::try_from(text)
        .map_err(|error| protocol(format!("row {index} {field} {:?}: {error}", clip(text))))?;
    if !price.is_positive() {
        return Err(protocol(format!(
            "row {index} {field} is not positive: {price}"
        )));
    }
    Ok(price)
}

/// Parses one exact, non-negative quantity field.
fn candle_qty(index: usize, text: &str) -> Result<Qty, DataError> {
    let qty = Qty::try_from(text)
        .map_err(|error| protocol(format!("row {index} volume {:?}: {error}", clip(text))))?;
    if qty.is_negative() {
        return Err(protocol(format!("row {index} volume is negative: {qty}")));
    }
    Ok(qty)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn parses_a_row_in_time_low_high_open_close_volume_order() {
        let candles =
            parse_candles("[[1767225600, 87456.1, 87699.01, 87497.95, 87650.01, 266.25995143]]")
                .expect("row parses");

        assert_eq!(candles.len(), 1);
        let candle = &candles[0];
        assert_eq!(candle.time, 1_767_225_600);
        assert_eq!(candle.low, Price::try_from("87456.1").unwrap());
        assert_eq!(candle.high, Price::try_from("87699.01").unwrap());
        assert_eq!(candle.open, Price::try_from("87497.95").unwrap());
        assert_eq!(candle.close, Price::try_from("87650.01").unwrap());
        assert_eq!(candle.volume, Qty::try_from("266.25995143").unwrap());
    }

    #[test]
    fn rejects_a_row_with_five_fields() {
        let error = parse_candles("[[1767225600, 87456.1, 87699.01, 87497.95, 87650.01]]")
            .expect_err("a short row is malformed");
        assert!(matches!(error, DataError::Protocol { .. }));
    }

    #[test]
    fn rejects_a_non_numeric_field() {
        let error = parse_candles("[[1767225600, \"low\", 87699.01, 87497.95, 87650.01, 1]]")
            .expect_err("a string field is malformed");
        assert!(matches!(error, DataError::Protocol { .. }));
    }

    #[test]
    fn keeps_the_winning_literal_text_of_every_number() {
        let candles = parse_candles(
            "[[1767225600, 0.000000000000000001, 2.000000000000000001, 1.500000000000000000, 1.75, 3.000000000000000000]]",
        )
        .expect("high-scale row parses");

        assert_eq!(
            candles[0].high.to_string(),
            "2.000000000000000001",
            "the literal decimal must survive; f64 would round it"
        );
        assert_eq!(candles[0].low.to_string(), "0.000000000000000001");
        assert_eq!(candles[0].volume.to_string(), "3.000000000000000000");
    }

    #[test]
    fn empty_array_is_an_empty_page() {
        assert!(parse_candles("[]").expect("empty page").is_empty());
        assert!(parse_candles(" [ ] \n").expect("empty page").is_empty());
    }

    #[test]
    fn rejects_trailing_content_after_the_array() {
        assert!(parse_candles("[] []").is_err());
    }
}
