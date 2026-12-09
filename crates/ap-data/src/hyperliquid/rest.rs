//! Hyperliquid REST adapter: public `POST /info` market data.
//!
//! Hyperliquid exposes market data on one unauthenticated endpoint. The JSON
//! request body's `type` field selects the schema, and every response is scoped
//! to that type. This adapter implements the request/response half of
//! [`MarketDataSource`]:
//!
//! | Request type | Adapter method | Normalized type |
//! | --- | --- | --- |
//! | `candleSnapshot` | [`HyperliquidRest::backfill`] | [`Bar`] |
//! | `l2Book` | [`HyperliquidRest::snapshot_book`] | [`BookSnapshot`] |
//! | `metaAndAssetCtxs` | [`HyperliquidRest::meta_and_asset_ctxs`] | [`AssetContext`] |
//!
//! No credentials are involved: Hyperliquid market data is public, the client
//! sets only a neutral `algopal/0.1` user agent, and no auth header is ever
//! attached. Streaming is P2-T03 and is advertised as unsupported here.
//!
//! # Invariants
//!
//! - Timestamps are epoch **milliseconds**. A value below [`MIN_VENUE_MILLIS`]
//!   (2000-01-01) is rejected as a seconds/milliseconds mix-up instead of
//!   becoming a 1970 bar.
//! - Prices and sizes arrive as JSON strings and are parsed into exact
//!   [`Price`]/[`Qty`] values; money never passes through `f64`.
//! - [`Bar::is_closed`] decides what a closed bar is, using the adapter's
//!   [`Clock`]. The venue's final, still-forming candle is dropped.
//! - A field the venue omits or nulls becomes `None`, never zero. A field that is
//!   present but unparseable fails closed as [`DataError::Protocol`].
//! - Symbol mapping is the explicit [`SYMBOL_COINS`] table. An unknown symbol is
//!   [`DataError::InvalidRequest`] and is never sent to the venue.
//! - Venue errors carry an HTTP status and a bounded, whitespace-collapsed body
//!   snippet; requests, headers, and credentials never appear in an error.

use std::sync::Arc;
use std::time::Duration;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Clock, Currency, Money, Price, Qty, WallClock};
use async_trait::async_trait;
use jiff::Timestamp;
use reqwest::{Client, Response};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::source::{DataError, MarketDataSource, validate_depth};
use crate::types::{
    BackfillRequest, Bar, BookLevel, BookSnapshot, Capabilities, Capability, MarketEvent,
};

/// Base URL of Hyperliquid mainnet.
pub const HYPERLIQUID_MAINNET: &str = "https://api.hyperliquid.xyz";

/// Base URL of Hyperliquid testnet.
///
/// Testnet data is a sandbox: its universe and liquidity differ from mainnet, so
/// it is a safety and execution target, not a historical-data substitute.
pub const HYPERLIQUID_TESTNET: &str = "https://api.hyperliquid-testnet.xyz";

/// Oldest timestamp accepted from the venue, `2000-01-01T00:00:00Z` in
/// milliseconds.
///
/// Hyperliquid sends epoch milliseconds. Anything below this bound is almost
/// always epoch seconds, and accepting it would silently produce 1970 bars.
pub const MIN_VENUE_MILLIS: i64 = 946_684_800_000;

/// Explicit mapping from Algo Pal symbols to Hyperliquid perp coin names.
///
/// The table mirrors the instruments the P2 registry assigns to Hyperliquid,
/// plus `PAXG` (a listed Hyperliquid perp that the registry serves from Kraken).
/// Every coin in this table was verified against a recorded `metaAndAssetCtxs`
/// universe; `tests/hyperliquid_rest.rs` re-checks that membership against the
/// fixture. There is deliberately no normalization: case, separators, and
/// aliases are not guessed, and anything absent here is rejected.
pub const SYMBOL_COINS: &[(&str, &str)] = &[
    ("BTC/USD", "BTC"),
    ("ETH/USD", "ETH"),
    ("SOL/USD", "SOL"),
    ("BNB/USD", "BNB"),
    ("XRP/USD", "XRP"),
    ("DOGE/USD", "DOGE"),
    ("PAXG/USD", "PAXG"),
];

/// Path segment appended to the base URL for every `info` request.
const INFO_PATH: &str = "/info";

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

/// One Hyperliquid perpetual's current venue context.
///
/// Only public fields are modeled. Every value is optional because the venue
/// nulls fields for flat or delisted assets (for example `midPx` is `null` for a
/// market with no resting quotes); a missing value stays `None` and is never
/// coerced to zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetContext {
    /// Coin name exactly as it appears in `meta.universe[].name`, for example
    /// `BTC`.
    pub coin: String,
    /// Current funding rate, as an exact decimal rate per funding interval.
    pub funding: Option<Decimal>,
    /// Open interest in base units (coin), not USD.
    pub open_interest: Option<Qty>,
    /// Mark price.
    pub mark_px: Option<Price>,
    /// Oracle (spot index) price. Funding is computed from this price, not the
    /// mark.
    pub oracle_px: Option<Price>,
    /// Mid price, when the venue publishes one.
    pub mid_px: Option<Price>,
    /// Trailing 24-hour notional volume in USD.
    pub day_ntl_vlm: Option<Money>,
}

/// Hyperliquid `POST /info` market-data adapter.
///
/// The adapter is a thin, stateless transport over the public info endpoint: it
/// owns a [`Client`] with a 10 s timeout and a [`Clock`] used for `received_at`
/// and the closed-bar decision. The clock is injectable so tests are
/// deterministic; production uses [`WallClock`].
#[derive(Debug)]
pub struct HyperliquidRest {
    base_url: String,
    client: Client,
    clock: Arc<dyn Clock>,
}

impl HyperliquidRest {
    /// Creates an adapter for Hyperliquid mainnet.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Venue`] when the HTTP client cannot be constructed
    /// (for example a broken TLS backend).
    pub fn new() -> Result<Self, DataError> {
        Self::with_base_url(HYPERLIQUID_MAINNET)
    }

    /// Creates an adapter for Hyperliquid testnet.
    ///
    /// The host contains `-testnet`, which `tests/hyperliquid_rest.rs` asserts so
    /// a mainnet default can never be mistaken for the testnet.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Venue`] when the HTTP client cannot be constructed.
    pub fn testnet() -> Result<Self, DataError> {
        Self::with_base_url(HYPERLIQUID_TESTNET)
    }

    /// Creates an adapter for `base_url`, used by tests and by configuration.
    ///
    /// A trailing `/` is trimmed so `{base}/info` is built once, consistently.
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
        })
    }

    /// Replaces the clock; the seam tests use to pin `now`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The configured base URL, without a trailing slash.
    #[must_use]
    pub const fn base_url(&self) -> &str {
        self.base_url.as_str()
    }

    /// Maps an internal Algo Pal symbol to its Hyperliquid coin.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] naming `symbol` when the symbol is
    /// not in [`SYMBOL_COINS`]. Matching is exact: there is no case folding,
    /// separator stripping, or fuzzy fallback.
    pub fn coin_for_symbol(symbol: &str) -> Result<&'static str, DataError> {
        SYMBOL_COINS
            .iter()
            .find_map(|(internal, coin)| (*internal == symbol).then_some(*coin))
            .ok_or_else(|| DataError::InvalidRequest {
                field: "symbol",
                reason: format!("{symbol:?} is not mapped to a Hyperliquid coin"),
            })
    }

    /// Maps a Hyperliquid coin back to its internal Algo Pal symbol.
    #[must_use]
    pub fn symbol_for_coin(coin: &str) -> Option<&'static str> {
        SYMBOL_COINS
            .iter()
            .find_map(|(internal, venue_coin)| (*venue_coin == coin).then_some(*internal))
    }

    /// Fetches every listed perpetual's context in one `metaAndAssetCtxs` call.
    ///
    /// The response is positional: `ctxs[i]` belongs to `universe[i]`. The adapter
    /// pairs them by index and fails closed when the two arrays disagree in
    /// length, so a context can never be attributed to the wrong coin.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Venue`] on transport or HTTP failures, and
    /// [`DataError::Protocol`] when the payload has the wrong shape, mismatched
    /// array lengths, or an unparseable number.
    pub async fn meta_and_asset_ctxs(&self) -> Result<Vec<AssetContext>, DataError> {
        let request = json!({ "type": "metaAndAssetCtxs" });
        let (meta, contexts): WireMetaAndAssetContexts =
            self.post_info(&request, "metaAndAssetCtxs").await?;

        if meta.universe.len() != contexts.len() {
            return Err(DataError::Protocol {
                message: format!(
                    "metaAndAssetCtxs universe has {} assets but {} contexts; refusing to pair by index",
                    meta.universe.len(),
                    contexts.len()
                ),
            });
        }

        meta.universe
            .into_iter()
            .zip(contexts)
            .map(|(asset, context)| AssetContext::from_wire(asset.name, context))
            .collect()
    }

    /// Fetches one coin's context, failing closed when the venue does not list it.
    ///
    /// `coin` is the Hyperliquid name (`BTC`), not the internal symbol; use
    /// [`HyperliquidRest::coin_for_symbol`] to translate.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`HyperliquidRest::meta_and_asset_ctxs`], plus
    /// [`DataError::Venue`] when no listed asset carries `coin`.
    pub async fn asset_context(&self, coin: &str) -> Result<AssetContext, DataError> {
        self.meta_and_asset_ctxs()
            .await?
            .into_iter()
            .find(|context| context.coin == coin)
            .ok_or_else(|| DataError::Venue {
                venue: ProviderId::Hyperliquid,
                message: format!("coin {coin:?} is not listed in meta"),
            })
    }

    /// Sends one `POST /info` request and deserializes the success body.
    async fn post_info<T>(&self, request: &Value, shape: &'static str) -> Result<T, DataError>
    where
        T: DeserializeOwned,
    {
        let response = self
            .client
            .post(self.info_url())
            .json(request)
            .send()
            .await
            .map_err(|error| transport_error(&error))?;

        let status = response.status();
        if !status.is_success() {
            let body = read_error_body(response).await;
            let snippet = sanitize_snippet(&body);
            return Err(DataError::Venue {
                venue: ProviderId::Hyperliquid,
                message: format!("HTTP {} from {shape}: {snippet}", status.as_u16()),
            });
        }

        let body = response.text().await.map_err(|_| DataError::Venue {
            venue: ProviderId::Hyperliquid,
            message: format!("{shape} response body could not be read"),
        })?;

        serde_json::from_str(&body).map_err(|error| DataError::Protocol {
            message: format!("{shape} payload: {error}"),
        })
    }

    /// Absolute URL of the info endpoint.
    fn info_url(&self) -> String {
        format!("{}{INFO_PATH}", self.base_url)
    }
}

#[async_trait]
impl MarketDataSource for HyperliquidRest {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            book: true,
            trades: false,
            streaming: false,
            candles: true,
            funding: true,
            open_interest: true,
            unofficial: false,
        }
    }

    /// Always fails: REST is request/response only, and streaming is P2-T03.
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
        let coin = Self::coin_for_symbol(&request.symbol)?;
        let interval =
            interval_for(request.timeframe).ok_or_else(|| DataError::InvalidRequest {
                field: "timeframe",
                reason: format!(
                    "{:?} is not a Hyperliquid candle interval",
                    request.timeframe
                ),
            })?;

        let payload = json!({
            "type": "candleSnapshot",
            "req": {
                "coin": coin,
                "interval": interval,
                "startTime": request.start.as_millisecond(),
                "endTime": request.end.as_millisecond(),
            }
        });
        let candles: Vec<WireCandle> = self.post_info(&payload, "candleSnapshot").await?;

        let received_at = self.clock.now();
        let mut bars = Vec::with_capacity(candles.len());
        for candle in candles {
            if candle.s != coin || candle.i != interval {
                return Err(DataError::Protocol {
                    message: format!(
                        "candleSnapshot returned {} {} for a {coin} {interval} request",
                        candle.s, candle.i
                    ),
                });
            }
            let bar = candle.into_bar(request.symbol.clone(), request.timeframe, received_at)?;
            // Half-open range and closed bars only: the venue includes the
            // still-forming candle, and returning it would leak the future.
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

    async fn snapshot_book(&self, symbol: &str, depth: usize) -> Result<BookSnapshot, DataError> {
        validate_depth(depth)?;
        let coin = Self::coin_for_symbol(symbol)?;

        let payload = json!({ "type": "l2Book", "coin": coin });
        let wire: WireBook = self.post_info(&payload, "l2Book").await?;

        if wire.coin != coin {
            return Err(DataError::Protocol {
                message: format!(
                    "l2Book returned coin {:?} for a {coin:?} request",
                    wire.coin
                ),
            });
        }
        let venue_time = venue_instant(wire.time, "l2Book.time")?;
        let received_at = self.clock.now();

        let [bid_levels, ask_levels] = wire.levels;
        let bids = bid_levels
            .into_iter()
            .map(|level| level.into_book_level("bid"))
            .collect::<Result<Vec<_>, _>>()?;
        let asks = ask_levels
            .into_iter()
            .map(|level| level.into_book_level("ask"))
            .collect::<Result<Vec<_>, _>>()?;

        if bids.is_empty() || asks.is_empty() {
            return Err(DataError::Protocol {
                message: format!(
                    "l2Book {coin} has an empty side; an empty book is not a flat quote"
                ),
            });
        }

        let mut book = BookSnapshot::new(
            symbol,
            ProviderId::Hyperliquid,
            bids,
            asks,
            Some(venue_time),
            received_at,
            None,
        );

        if let (Some(bid), Some(ask)) = (book.best_bid(), book.best_ask())
            && bid >= ask
        {
            return Err(DataError::Protocol {
                message: format!("l2Book {coin} is crossed: best bid {bid} >= best ask {ask}"),
            });
        }

        book.bids.truncate(depth);
        book.asks.truncate(depth);
        Ok(book)
    }
}

/// Market-data interval string for a [`Timeframe`].
const fn interval_for(timeframe: Timeframe) -> Option<&'static str> {
    match timeframe {
        Timeframe::M1 => Some("1m"),
        Timeframe::M5 => Some("5m"),
        Timeframe::M15 => Some("15m"),
        Timeframe::H1 => Some("1h"),
        Timeframe::H4 => Some("4h"),
        Timeframe::D1 => Some("1d"),
        // `Timeframe` is `#[non_exhaustive]`: a variant added later must fail
        // closed instead of guessing an interval.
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
            venue: ProviderId::Hyperliquid,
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
        venue: ProviderId::Hyperliquid,
        message: format!("POST {INFO_PATH}: {kind}"),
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

/// Converts an epoch-millisecond venue stamp, rejecting second-scale values.
fn venue_instant(millis: i64, field: &'static str) -> Result<Timestamp, DataError> {
    if millis < MIN_VENUE_MILLIS {
        return Err(DataError::Protocol {
            message: format!("{field} {millis} is below the millisecond floor"),
        });
    }
    Timestamp::from_millisecond(millis).map_err(|error| DataError::Protocol {
        message: format!("{field} {millis}: {error}"),
    })
}

/// Parses a venue decimal, accepting plain and scientific notation exactly.
fn parse_decimal(raw: &str) -> Option<Decimal> {
    Decimal::from_str_exact(raw)
        .or_else(|_| Decimal::from_scientific(raw))
        .ok()
}

/// Parses an optional venue decimal; present-but-invalid fails closed.
fn parse_optional_decimal(
    raw: Option<String>,
    coin: &str,
    field: &'static str,
) -> Result<Option<Decimal>, DataError> {
    raw.map(|text| {
        parse_decimal(&text).ok_or_else(|| DataError::Protocol {
            message: format!("metaAndAssetCtxs {coin}.{field} is not a decimal: {text:?}"),
        })
    })
    .transpose()
}

/// Parses an optional venue price; present-but-invalid fails closed.
fn parse_optional_price(
    raw: Option<String>,
    coin: &str,
    field: &'static str,
) -> Result<Option<Price>, DataError> {
    raw.map(|text| {
        Price::try_from(text.as_str()).map_err(|error| DataError::Protocol {
            message: format!("metaAndAssetCtxs {coin}.{field}: {error}"),
        })
    })
    .transpose()
}

/// Parses an optional venue quantity; present-but-invalid fails closed.
fn parse_optional_qty(
    raw: Option<String>,
    coin: &str,
    field: &'static str,
) -> Result<Option<Qty>, DataError> {
    raw.map(|text| {
        Qty::try_from(text.as_str()).map_err(|error| DataError::Protocol {
            message: format!("metaAndAssetCtxs {coin}.{field}: {error}"),
        })
    })
    .transpose()
}

/// Parses an optional USD notional; present-but-invalid fails closed.
fn parse_optional_money(
    raw: Option<String>,
    coin: &str,
    field: &'static str,
) -> Result<Option<Money>, DataError> {
    raw.map(|text| {
        Money::parse(&text, Currency::Usd).map_err(|error| DataError::Protocol {
            message: format!("metaAndAssetCtxs {coin}.{field}: {error}"),
        })
    })
    .transpose()
}

impl AssetContext {
    /// Converts one positional `ctxs[i]` entry, never inventing a value.
    fn from_wire(coin: String, context: WireAssetContext) -> Result<Self, DataError> {
        Ok(Self {
            funding: parse_optional_decimal(context.funding, &coin, "funding")?,
            open_interest: parse_optional_qty(context.open_interest, &coin, "openInterest")?,
            mark_px: parse_optional_price(context.mark_px, &coin, "markPx")?,
            oracle_px: parse_optional_price(context.oracle_px, &coin, "oraclePx")?,
            mid_px: parse_optional_price(context.mid_px, &coin, "midPx")?,
            day_ntl_vlm: parse_optional_money(context.day_ntl_vlm, &coin, "dayNtlVlm")?,
            coin,
        })
    }
}

/// Raw `metaAndAssetCtxs` payload: `[meta, ctxs]`.
type WireMetaAndAssetContexts = (WireMeta, Vec<WireAssetContext>);

/// The `meta` half; only the positional universe names matter here.
#[derive(Debug, Deserialize)]
struct WireMeta {
    universe: Vec<WireAsset>,
}

/// One `meta.universe[]` entry.
#[derive(Debug, Deserialize)]
struct WireAsset {
    name: String,
}

/// One `ctxs[]` entry. Values are strings or `null`; nothing is required.
#[derive(Debug, Deserialize)]
struct WireAssetContext {
    funding: Option<String>,
    #[serde(rename = "openInterest")]
    open_interest: Option<String>,
    #[serde(rename = "markPx")]
    mark_px: Option<String>,
    #[serde(rename = "oraclePx")]
    oracle_px: Option<String>,
    #[serde(rename = "midPx")]
    mid_px: Option<String>,
    #[serde(rename = "dayNtlVlm")]
    day_ntl_vlm: Option<String>,
}

/// One `candleSnapshot` array element.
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
            open_time: venue_instant(self.t, "candleSnapshot.t")?,
            open: bar_price(&self.o, "o")?,
            high: bar_price(&self.h, "h")?,
            low: bar_price(&self.l, "l")?,
            close: bar_price(&self.c, "c")?,
            volume: bar_qty(&self.v, "v")?,
            trades: u32::try_from(self.n).ok(),
            received_at,
        })
    }
}

/// Parses one candle price field, rejecting non-positive values.
fn bar_price(raw: &str, field: &'static str) -> Result<Price, DataError> {
    let price = Price::try_from(raw).map_err(|error| DataError::Protocol {
        message: format!("candleSnapshot.{field}: {error}"),
    })?;
    if !price.is_positive() {
        return Err(DataError::Protocol {
            message: format!("candleSnapshot.{field} is not positive: {price}"),
        });
    }
    Ok(price)
}

/// Parses one candle volume field, rejecting negative values.
fn bar_qty(raw: &str, field: &'static str) -> Result<Qty, DataError> {
    let qty = Qty::try_from(raw).map_err(|error| DataError::Protocol {
        message: format!("candleSnapshot.{field}: {error}"),
    })?;
    if qty.is_negative() {
        return Err(DataError::Protocol {
            message: format!("candleSnapshot.{field} is negative: {qty}"),
        });
    }
    Ok(qty)
}

/// Raw `l2Book` payload.
#[derive(Debug, Deserialize)]
struct WireBook {
    coin: String,
    /// Venue snapshot time, epoch milliseconds.
    time: i64,
    /// `[bids, asks]`.
    levels: [Vec<WireLevel>; 2],
}

/// One `{px, sz, n}` book level.
#[derive(Debug, Deserialize)]
struct WireLevel {
    px: String,
    sz: String,
    /// Number of resting orders at the level.
    n: u32,
}

impl WireLevel {
    /// Converts one venue level into a [`BookLevel`], rejecting non-positive values.
    fn into_book_level(self, side: &'static str) -> Result<BookLevel, DataError> {
        let price = Price::try_from(self.px.as_str()).map_err(|error| DataError::Protocol {
            message: format!("l2Book {side} level price: {error}"),
        })?;
        let qty = Qty::try_from(self.sz.as_str()).map_err(|error| DataError::Protocol {
            message: format!("l2Book {side} level size: {error}"),
        })?;
        if !price.is_positive() || !qty.is_positive() {
            return Err(DataError::Protocol {
                message: format!("l2Book {side} level is not positive: {price} @ {qty}"),
            });
        }
        Ok(BookLevel::with_orders(price, qty, self.n))
    }
}
