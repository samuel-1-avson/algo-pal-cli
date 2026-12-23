//! Normalized market-data record types shared by every venue adapter.
//!
//! Adapters convert venue payloads into these types at the crate boundary, so the
//! rest of Algo Pal never handles a Hyperliquid price string or a Kraken
//! `RFC 3339` timestamp. The invariants are:
//!
//! - Prices and quantities are exact [`Price`]/[`Qty`] values. A price the venue
//!   did not publish is `None`, never zero.
//! - Instants are [`Timestamp`] values and serialize as Unix milliseconds.
//! - Every record carries its venue, its internal symbol, and `received_at`, the
//!   provenance contract from `P2-calendars.md` §5.
//! - Bars are published only once closed: [`Bar::is_closed`] takes the caller's
//!   clock, so no type here reads the wall clock.
//!
//! Structs serialize with `camelCase` field names. [`MarketEvent`] is an
//! internally tagged enum, so a wire message looks like
//! `{"kind":"TRADE","symbol":"BTC/USD",...}`.

use std::fmt;

use ap_core::enums::{FeedStatus, OrderSide, ProviderId, Timeframe};
use ap_core::{Price, Qty};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::source::DataError;

/// A capability a market-data source may or may not provide.
///
/// Mirrors the boolean fields of [`Capabilities`] and gives
/// [`crate::DataError::UnsupportedCapability`] a typed payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum Capability {
    /// Level-2 order-book snapshots and deltas.
    Book,
    /// Executed trade prints.
    Trades,
    /// Streaming subscriptions (as opposed to request/response only).
    Streaming,
    /// `OHLCV` candles and bars.
    Candles,
    /// Perpetual funding rates.
    Funding,
    /// Open interest, in base units.
    OpenInterest,
}

impl Capability {
    /// The wire name of the capability, as used in serde and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Book => "BOOK",
            Self::Trades => "TRADES",
            Self::Streaming => "STREAMING",
            Self::Candles => "CANDLES",
            Self::Funding => "FUNDING",
            Self::OpenInterest => "OPEN_INTEREST",
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a [`crate::MarketDataSource`] can stream or serve.
///
/// An adapter reports only what the venue actually publishes. A `false` flag
/// means the source returns [`crate::DataError::UnsupportedCapability`] for that
/// request; it never returns an empty or synthetic substitute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // six independent capability switches by design
pub struct Capabilities {
    /// Whether the source provides order-book snapshots and deltas.
    pub book: bool,
    /// Whether the source provides executed trade prints.
    pub trades: bool,
    /// Whether the source can stream subscriptions.
    ///
    /// `false` for request/response sources such as the Hyperliquid REST
    /// adapter; `subscribe` returns [`crate::DataError::UnsupportedCapability`]
    /// with [`Capability::Streaming`] rather than pretending to stream.
    pub streaming: bool,
    /// Whether the source provides `OHLCV` candles.
    pub candles: bool,
    /// Whether the source provides perpetual funding rates.
    pub funding: bool,
    /// Whether the source provides open interest.
    pub open_interest: bool,
    /// Whether the source is unofficial and feature-gated.
    ///
    /// `true` only for sources such as Yahoo Finance, which stays behind the
    /// `unofficial-sources` Cargo feature and off by default (safety skill §8).
    pub unofficial: bool,
}

impl Capabilities {
    /// Returns `true` when the source provides `capability`.
    #[must_use]
    pub const fn supports(&self, capability: Capability) -> bool {
        match capability {
            Capability::Book => self.book,
            Capability::Trades => self.trades,
            Capability::Streaming => self.streaming,
            Capability::Candles => self.candles,
            Capability::Funding => self.funding,
            Capability::OpenInterest => self.open_interest,
        }
    }
}

/// One top-of-book quote update.
///
/// Produced from ticker streams (`Kraken` WS v2 `ticker`) and from mid-price
/// channels (`Hyperliquid` `fastAssetCtxs` and `allMids`). Sides the venue does
/// not publish stay `None`; an empty book is not a price of zero.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tick {
    /// Internal Algo Pal symbol, for example `BTC/USD`.
    pub symbol: String,
    /// Venue that produced the quote.
    pub venue: ProviderId,
    /// Last traded price, when the venue reports one on its ticker stream.
    ///
    /// Never derived from the trade tape; use [`Trade`] for executions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Price>,
    /// Best bid, or `None` when the venue has no book or the bid side is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bid: Option<Price>,
    /// Best ask, or `None` when the venue has no book or the ask side is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Price>,
    /// Quantity resting at the best bid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bid_qty: Option<Qty>,
    /// Quantity resting at the best ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_qty: Option<Qty>,
    /// Price 24 hours before the tick, when the venue's ticker reports it.
    ///
    /// `Kraken` publishes the absolute 24h change, so the open is reconstructed
    /// as `last - change`; Coinbase publishes `open_24h` directly. `None` when
    /// the stream cannot tell, for example Hyperliquid `fastAssetCtxs` and
    /// `allMids`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_24h: Option<Price>,
    /// Venue event time, in Unix milliseconds, when the venue stamps one.
    #[serde(
        default,
        with = "jiff::fmt::serde::timestamp::millisecond::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub venue_time: Option<Timestamp>,
    /// Local receipt time, in Unix milliseconds. Set once at ingress.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub received_at: Timestamp,
    /// Venue sequence number or local ingest counter, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
}

/// One executed trade print.
///
/// `price` and `qty` come from the venue as exact decimals. The aggressor side is
/// `None` when the venue does not publish it; it is never inferred.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trade {
    /// Internal Algo Pal symbol.
    pub symbol: String,
    /// Venue that reported the print.
    pub venue: ProviderId,
    /// Execution price.
    pub price: Price,
    /// Executed quantity, always positive.
    pub qty: Qty,
    /// Aggressor side, when the venue reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<OrderSide>,
    /// Venue trade identifier, kept as text because venues disagree on type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trade_id: Option<String>,
    /// Venue event time, in Unix milliseconds, when the venue stamps one.
    #[serde(
        default,
        with = "jiff::fmt::serde::timestamp::millisecond::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub venue_time: Option<Timestamp>,
    /// Local receipt time, in Unix milliseconds. Set once at ingress.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub received_at: Timestamp,
    /// Venue sequence number or per-book trade sequence used for gap detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
}

/// One price level of an order book.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookLevel {
    /// Price of the level.
    pub price: Price,
    /// Quantity resting at the level. Zero removes the level in a [`BookDelta`].
    pub qty: Qty,
    /// Number of resting orders at the level, when the venue reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orders: Option<u32>,
}

impl BookLevel {
    /// Creates a level without an order count.
    #[must_use]
    pub const fn new(price: Price, qty: Qty) -> Self {
        Self {
            price,
            qty,
            orders: None,
        }
    }

    /// Creates a level with the venue's resting-order count.
    #[must_use]
    pub const fn with_orders(price: Price, qty: Qty, orders: u32) -> Self {
        Self {
            price,
            qty,
            orders: Some(orders),
        }
    }

    /// Returns `true` when applying this level to a [`BookDelta`] removes the price.
    #[must_use]
    pub const fn is_removal(&self) -> bool {
        self.qty.is_zero()
    }
}

/// A full order-book image for one symbol.
///
/// Construct through [`BookSnapshot::new`] so the canonical ordering holds:
/// bids best (highest) first, asks best (lowest) first. Deserialization preserves
/// the wire order, so an adapter that accepts a venue payload directly should
/// check [`BookSnapshot::is_ordered`] or rebuild with `new`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookSnapshot {
    /// Internal Algo Pal symbol.
    pub symbol: String,
    /// Venue that produced the snapshot.
    pub venue: ProviderId,
    /// Bid levels, best (highest) first.
    pub bids: Vec<BookLevel>,
    /// Ask levels, best (lowest) first.
    pub asks: Vec<BookLevel>,
    /// Venue event time, in Unix milliseconds, when the venue stamps one.
    #[serde(
        default,
        with = "jiff::fmt::serde::timestamp::millisecond::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub venue_time: Option<Timestamp>,
    /// Local receipt time, in Unix milliseconds. Set once at ingress.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub received_at: Timestamp,
    /// Venue sequence number or local ingest counter, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
}

impl BookSnapshot {
    /// Builds a snapshot in canonical order.
    ///
    /// Bids are sorted descending by price and asks ascending, so
    /// [`BookSnapshot::best_bid`] and [`BookSnapshot::best_ask`] are `O(1)`.
    #[must_use]
    pub fn new(
        symbol: impl Into<String>,
        venue: ProviderId,
        mut bids: Vec<BookLevel>,
        mut asks: Vec<BookLevel>,
        venue_time: Option<Timestamp>,
        received_at: Timestamp,
        sequence: Option<u64>,
    ) -> Self {
        bids.sort_by_key(|level| std::cmp::Reverse(level.price));
        asks.sort_by_key(|level| level.price);
        Self {
            symbol: symbol.into(),
            venue,
            bids,
            asks,
            venue_time,
            received_at,
            sequence,
        }
    }

    /// Best bid, or `None` when the bid side is empty.
    #[must_use]
    pub fn best_bid(&self) -> Option<Price> {
        self.bids.first().map(|level| level.price)
    }

    /// Best ask, or `None` when the ask side is empty.
    #[must_use]
    pub fn best_ask(&self) -> Option<Price> {
        self.asks.first().map(|level| level.price)
    }

    /// Number of bid levels.
    #[must_use]
    pub fn bid_depth(&self) -> usize {
        self.bids.len()
    }

    /// Number of ask levels.
    #[must_use]
    pub fn ask_depth(&self) -> usize {
        self.asks.len()
    }

    /// Returns `true` when bids descend and asks ascend by price.
    #[must_use]
    pub fn is_ordered(&self) -> bool {
        let bids_ordered = self
            .bids
            .windows(2)
            .all(|pair| matches!(pair, [left, right] if left.price >= right.price));
        let asks_ordered = self
            .asks
            .windows(2)
            .all(|pair| matches!(pair, [left, right] if left.price <= right.price));
        bids_ordered && asks_ordered
    }
}

/// An incremental order-book update.
///
/// Levels apply in the order they appear. A level whose [`BookLevel::qty`] is
/// zero removes that price, matching Kraken WS v2. Hyperliquid `l2` removes levels
/// by their position instead, so its adapter keeps the book and publishes a
/// [`BookSnapshot`] each time.
/// On a sequence gap or checksum mismatch the adapter must discard the local book
/// and request a fresh [`BookSnapshot`]; deltas are never merged across a gap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookDelta {
    /// Internal Algo Pal symbol.
    pub symbol: String,
    /// Venue that produced the update.
    pub venue: ProviderId,
    /// Bid-level changes, in venue order.
    pub bids: Vec<BookLevel>,
    /// Ask-level changes, in venue order.
    pub asks: Vec<BookLevel>,
    /// Venue event time, in Unix milliseconds, when the venue stamps one.
    #[serde(
        default,
        with = "jiff::fmt::serde::timestamp::millisecond::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub venue_time: Option<Timestamp>,
    /// Local receipt time, in Unix milliseconds. Set once at ingress.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub received_at: Timestamp,
    /// Venue sequence number of the update, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
}

/// One `OHLCV` bar.
///
/// A bar is closed when `open_time + timeframe <= now` (venue time). Strategies
/// and indicators only ever receive closed bars; [`Bar::is_closed`] answers that
/// question with a caller-supplied clock so nothing here reads `now()`.
///
/// Session-aware boundaries are the bar builder's job (`P2-T09`): a 1d bar is not
/// always 24 hours, and no bar may straddle a session end or a weekend. This type
/// carries the duration-based truth only.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bar {
    /// Internal Algo Pal symbol.
    pub symbol: String,
    /// Venue that produced the bar.
    pub venue: ProviderId,
    /// Aggregation interval.
    pub timeframe: Timeframe,
    /// Bar open time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub open_time: Timestamp,
    /// Opening price.
    pub open: Price,
    /// Highest price in the bar.
    pub high: Price,
    /// Lowest price in the bar.
    pub low: Price,
    /// Closing price.
    pub close: Price,
    /// Traded volume in base units.
    pub volume: Qty,
    /// Number of trades in the bar, when the venue reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trades: Option<u32>,
    /// Local receipt time, in Unix milliseconds. Set once at ingress.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub received_at: Timestamp,
}

impl Bar {
    /// Returns `true` when the bar has closed at `now`.
    ///
    /// The boundary is inclusive: a bar is closed at exactly
    /// `open_time + timeframe` and still forming one millisecond earlier.
    /// `now` is the venue clock supplied by the caller, never a wall clock read.
    #[must_use]
    pub fn is_closed(&self, now: Timestamp) -> bool {
        let open = self.open_time.as_millisecond();
        open.checked_add(timeframe_millis(self.timeframe))
            .is_some_and(|close| now.as_millisecond() >= close)
    }

    /// The instant this bar closes, or `None` when the sum is not representable.
    #[must_use]
    pub fn close_time(&self) -> Option<Timestamp> {
        let open = self.open_time.as_millisecond();
        let close = open.checked_add(timeframe_millis(self.timeframe))?;
        Timestamp::from_millisecond(close).ok()
    }
}

/// Duration of a bar interval in milliseconds.
///
/// This is the pure duration mapping; session calendars may truncate a bar
/// earlier. A timeframe added after this build maps to `i64::MAX`, so
/// [`Bar::is_closed`] reports `false` rather than publishing a forming bar.
#[must_use]
pub const fn timeframe_millis(timeframe: Timeframe) -> i64 {
    match timeframe {
        Timeframe::S1 => 1_000,
        Timeframe::M1 => 60_000,
        Timeframe::M5 => 300_000,
        Timeframe::M15 => 900_000,
        Timeframe::H1 => 3_600_000,
        Timeframe::H4 => 14_400_000,
        Timeframe::D1 => 86_400_000,
        _ => i64::MAX,
    }
}

/// Health and freshness of one feed.
///
/// Emitted by the quality monitor, not by the adapter, and published on the event
/// bus as [`MarketEvent::FeedHealth`]. `symbol` is `None` for connection-level
/// health; a per-symbol record overrides it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedHealth {
    /// Venue the health record describes.
    pub venue: ProviderId,
    /// Symbol the record applies to, or `None` for the whole connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Current feed status.
    pub status: FeedStatus,
    /// Venue time of the last event seen, in Unix milliseconds.
    #[serde(
        default,
        with = "jiff::fmt::serde::timestamp::millisecond::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_event_at: Option<Timestamp>,
    /// Local receipt time of the last event, in Unix milliseconds.
    #[serde(
        default,
        with = "jiff::fmt::serde::timestamp::millisecond::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_received_at: Option<Timestamp>,
    /// Number of sequence gaps observed since the feed started.
    pub sequence_gaps: u64,
    /// Last measured end-to-end latency in milliseconds.
    pub latency_ms: u32,
    /// Computed quality score in `0..=100`.
    ///
    /// **Computed, never fabricated.** The quality monitor derives it from
    /// measurable inputs (staleness, sequence gaps, spread, divergence, clock
    /// skew); a constant literal here is a bug. Use
    /// [`FeedHealth::clamp_quality_score`] when accepting a computed value.
    pub quality_score: f64,
    /// Sanitized error that degraded the feed, when there is one.
    ///
    /// Never contains credentials, tokens, or full URLs with secrets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl FeedHealth {
    /// Clamps a computed quality score into `0..=100`; `NaN` becomes `0`.
    #[must_use]
    pub fn clamp_quality_score(score: f64) -> f64 {
        if score.is_nan() {
            0.0
        } else {
            score.clamp(0.0, 100.0)
        }
    }
}

/// A request for historical bars from one source.
///
/// The range is half-open: `[start, end)`. The venue is implicit because a source
/// instance serves exactly one venue.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackfillRequest {
    /// Internal Algo Pal symbol.
    pub symbol: String,
    /// Bar interval to fetch.
    pub timeframe: Timeframe,
    /// Inclusive start of the requested range, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start: Timestamp,
    /// Exclusive end of the requested range, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end: Timestamp,
    /// Maximum number of bars to return, or `None` for the source's own cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bars: Option<usize>,
}

impl BackfillRequest {
    /// Creates a request for `[start, end)` without a bar cap.
    #[must_use]
    pub fn new(
        symbol: impl Into<String>,
        timeframe: Timeframe,
        start: Timestamp,
        end: Timestamp,
    ) -> Self {
        Self {
            symbol: symbol.into(),
            timeframe,
            start,
            end,
            max_bars: None,
        }
    }

    /// Checks the request before it reaches a venue.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] when the symbol is blank, the range
    /// is empty or reversed (`start >= end`), or `max_bars` is zero.
    pub fn validate(&self) -> Result<(), DataError> {
        if self.symbol.trim().is_empty() {
            return Err(DataError::InvalidRequest {
                field: "symbol",
                reason: "must not be empty".to_owned(),
            });
        }
        if self.start >= self.end {
            return Err(DataError::InvalidRequest {
                field: "range",
                reason: "start must be before end".to_owned(),
            });
        }
        if self.max_bars == Some(0) {
            return Err(DataError::InvalidRequest {
                field: "maxBars",
                reason: "must be at least 1".to_owned(),
            });
        }
        Ok(())
    }
}

/// One normalized market-data event on the internal bus.
///
/// Serializes as an internally tagged enum: the variant name is the `kind`
/// field (`TICK`, `TRADE`, `BOOK_SNAPSHOT`, `BOOK_DELTA`, `BAR`, `FEED_HEALTH`)
/// and the payload fields sit alongside it in `camelCase`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum MarketEvent {
    /// Top-of-book quote update.
    Tick(Tick),
    /// Executed trade print.
    Trade(Trade),
    /// Full order-book image.
    BookSnapshot(BookSnapshot),
    /// Incremental order-book update.
    BookDelta(BookDelta),
    /// A closed `OHLCV` bar.
    Bar(Bar),
    /// Feed-health transition from the quality monitor.
    FeedHealth(FeedHealth),
}

/// How far a venue stamp may run ahead of our receipt clock before the event is
/// treated as clock skew rather than data (`B-58c`).
///
/// A venue stamps an event before we receive it, so a stamp *after* receipt
/// means one of the two clocks is wrong. A few seconds absorbs ordinary NTP
/// wander; beyond that, a bar keyed on the stamp could close early or land in
/// the wrong interval, so the daemon drops the event instead.
pub const MAX_FUTURE_SKEW: SignedDuration = SignedDuration::from_secs(5);

impl MarketEvent {
    /// How far this event's venue stamp runs ahead of `received_at`, if at all.
    ///
    /// `None` when the stamp is at or before receipt (ordinary latency), when the
    /// venue sent no stamp, or for bars and feed-health records, which carry no
    /// venue clock.
    #[must_use]
    pub fn future_skew(&self) -> Option<SignedDuration> {
        let (venue_time, received_at) = match self {
            Self::Tick(tick) => (tick.venue_time, tick.received_at),
            Self::Trade(trade) => (trade.venue_time, trade.received_at),
            Self::BookSnapshot(book) => (book.venue_time, book.received_at),
            Self::BookDelta(delta) => (delta.venue_time, delta.received_at),
            Self::Bar(_) | Self::FeedHealth(_) => return None,
        };
        let ahead = venue_time?.duration_since(received_at);
        ahead.is_positive().then_some(ahead)
    }

    /// Whether the venue stamp runs further ahead than [`MAX_FUTURE_SKEW`].
    #[must_use]
    pub fn exceeds_future_skew(&self) -> bool {
        self.future_skew()
            .is_some_and(|ahead| ahead > MAX_FUTURE_SKEW)
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::float_cmp
    )]

    use serde::de::DeserializeOwned;
    use serde_json::json;

    use super::*;

    /// `2026-01-01T00:00:00Z` in Unix milliseconds.
    const OPEN_MS: i64 = 1_767_225_600_000;
    const HOUR_MS: i64 = 3_600_000;

    fn instant(millis: i64) -> Timestamp {
        Timestamp::from_millisecond(millis).expect("test instant is representable")
    }

    fn price(text: &str) -> Price {
        Price::try_from(text).expect("test price is valid")
    }

    fn qty(text: &str) -> Qty {
        Qty::try_from(text).expect("test quantity is valid")
    }

    fn level(price_text: &str, qty_text: &str) -> BookLevel {
        BookLevel::new(price(price_text), qty(qty_text))
    }

    fn tick() -> Tick {
        Tick {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Hyperliquid,
            last: Some(price("60000")),
            bid: Some(price("59999")),
            ask: Some(price("60001")),
            bid_qty: Some(qty("1.5")),
            ask_qty: Some(qty("2")),
            open_24h: None,
            venue_time: Some(instant(OPEN_MS)),
            received_at: instant(OPEN_MS + 12),
            sequence: Some(7),
        }
    }

    fn trade() -> Trade {
        Trade {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Hyperliquid,
            price: price("60000"),
            qty: qty("0.25"),
            side: Some(OrderSide::Buy),
            trade_id: Some("tid-42".to_owned()),
            venue_time: Some(instant(OPEN_MS)),
            received_at: instant(OPEN_MS + 5),
            sequence: Some(42),
        }
    }

    fn snapshot() -> BookSnapshot {
        BookSnapshot::new(
            "BTC/USD",
            ProviderId::Kraken,
            vec![level("59999", "1.5"), level("60001", "0.5")],
            vec![level("60003", "2"), level("60002", "1")],
            Some(instant(OPEN_MS)),
            instant(OPEN_MS + 8),
            Some(11),
        )
    }

    fn delta() -> BookDelta {
        BookDelta {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Kraken,
            bids: vec![level("59999", "0"), level("59998", "3")],
            asks: vec![level("60002", "1.25")],
            venue_time: Some(instant(OPEN_MS)),
            received_at: instant(OPEN_MS + 9),
            sequence: Some(12),
        }
    }

    fn bar() -> Bar {
        Bar {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Hyperliquid,
            timeframe: Timeframe::H1,
            open_time: instant(OPEN_MS),
            open: price("60000"),
            high: price("60200"),
            low: price("59800"),
            close: price("60100"),
            volume: qty("842.4428"),
            trades: Some(189),
            received_at: instant(OPEN_MS + HOUR_MS + 40),
        }
    }

    fn health() -> FeedHealth {
        FeedHealth {
            venue: ProviderId::Hyperliquid,
            symbol: Some("BTC/USD".to_owned()),
            status: FeedStatus::Stale,
            last_event_at: Some(instant(OPEN_MS)),
            last_received_at: Some(instant(OPEN_MS + 2_500)),
            sequence_gaps: 2,
            latency_ms: 2_500,
            quality_score: 41.5,
            error: Some("no message for 7.5 s".to_owned()),
        }
    }

    fn capabilities() -> Capabilities {
        Capabilities {
            book: true,
            trades: true,
            streaming: true,
            candles: true,
            funding: false,
            open_interest: false,
            unofficial: false,
        }
    }

    fn request() -> BackfillRequest {
        BackfillRequest {
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::H1,
            start: instant(OPEN_MS),
            end: instant(OPEN_MS + 6 * HOUR_MS),
            max_bars: Some(500),
        }
    }

    fn assert_round_trip<T>(value: &T)
    where
        T: Serialize + DeserializeOwned + PartialEq + fmt::Debug,
    {
        let encoded = serde_json::to_string(value).expect("serializes");
        let decoded: T = serde_json::from_str(&encoded).expect("deserializes");
        assert_eq!(&decoded, value);
    }

    #[test]
    fn tick_round_trips_with_camel_case_fields() {
        let value = serde_json::to_value(tick()).expect("serializes");

        assert_eq!(value["symbol"], json!("BTC/USD"));
        assert_eq!(value["venue"], json!("HYPERLIQUID"));
        assert_eq!(value["bid"], json!("59999"));
        assert_eq!(value["bidQty"], json!("1.5"));
        assert_eq!(value["venueTime"], json!(OPEN_MS));
        assert_eq!(value["receivedAt"], json!(OPEN_MS + 12));
        assert_eq!(value["sequence"], json!(7));

        assert_round_trip(&tick());
    }

    #[test]
    fn optional_fields_are_omitted_when_absent() {
        let mut value = tick();
        value.last = None;
        value.ask_qty = None;
        value.venue_time = None;

        let encoded = serde_json::to_value(&value).expect("serializes");
        assert!(encoded.get("last").is_none(), "absent field was emitted");
        assert!(encoded.get("askQty").is_none(), "absent field was emitted");
        assert!(
            encoded.get("venueTime").is_none(),
            "absent field was emitted"
        );

        let decoded: Tick = serde_json::from_value(encoded).expect("deserializes");
        assert_eq!(decoded, value);
    }

    #[test]
    fn trade_round_trips_and_keeps_the_aggressor_side() {
        let value = serde_json::to_value(trade()).expect("serializes");

        assert_eq!(value["price"], json!("60000"));
        assert_eq!(value["qty"], json!("0.25"));
        assert_eq!(value["side"], json!("BUY"));
        assert_eq!(value["tradeId"], json!("tid-42"));

        assert_round_trip(&trade());

        let numeric = r#"{
            "symbol": "BTC/USD",
            "venue": "HYPERLIQUID",
            "price": 60000,
            "qty": 0.25,
            "receivedAt": 1767225600000
        }"#;
        let trade: Trade = serde_json::from_str(numeric).expect("numeric trade");
        assert_eq!(trade.price, price("60000"));
        assert_eq!(trade.qty, qty("0.25"));
        assert_eq!(trade.side, None, "a missing aggressor side stays unknown");
        assert_eq!(trade.trade_id, None);
        assert_eq!(trade.venue_time, None);
    }

    #[test]
    fn book_snapshot_orders_bids_descending_and_asks_ascending() {
        let book = snapshot();

        assert_eq!(book.best_bid(), Some(price("60001")));
        assert_eq!(book.best_ask(), Some(price("60002")));
        assert_eq!(book.bid_depth(), 2);
        assert_eq!(book.ask_depth(), 2);
        assert!(book.is_ordered());

        let unsorted = BookSnapshot {
            bids: vec![level("59000", "1"), level("60000", "1")],
            asks: vec![level("62000", "1"), level("61000", "1")],
            ..book.clone()
        };
        assert!(!unsorted.is_ordered(), "raw wire order must be detectable");

        assert_round_trip(&book);
    }

    #[test]
    fn book_level_round_trips_with_the_venue_order_count() {
        let level = BookLevel::with_orders(price("60000"), qty("1.5"), 17);
        let value = serde_json::to_value(level).expect("serializes");

        assert_eq!(value["price"], json!("60000"));
        assert_eq!(value["qty"], json!("1.5"));
        assert_eq!(value["orders"], json!(17));
        assert!(!level.is_removal());

        assert_round_trip(&level);
    }

    #[test]
    fn book_delta_round_trips_and_marks_removals() {
        let delta = delta();
        assert!(delta.bids[0].is_removal());
        assert!(!delta.bids[1].is_removal());

        let value = serde_json::to_value(&delta).expect("serializes");
        assert_eq!(value["bids"][0]["qty"], json!("0"));
        assert_eq!(value["asks"][0]["price"], json!("60002"));
        assert_eq!(value["sequence"], json!(12));

        assert_round_trip(&delta);
    }

    #[test]
    fn bar_accepts_json_numbers_and_emits_exact_decimal_strings() {
        let json = r#"{
            "symbol": "BTC/USD",
            "venue": "HYPERLIQUID",
            "timeframe": "1h",
            "openTime": 1767225600000,
            "open": 60000,
            "high": 60200.5,
            "low": 59800,
            "close": 60100.25,
            "volume": 842.4428,
            "trades": 189,
            "receivedAt": 1767229200040
        }"#;

        let bar: Bar = serde_json::from_str(json).expect("numeric bar");
        assert_eq!(bar.open, price("60000"));
        assert_eq!(bar.high, price("60200.5"));
        assert_eq!(bar.low, price("59800"));
        assert_eq!(bar.close, price("60100.25"));
        assert_eq!(bar.volume, qty("842.4428"));
        assert_eq!(bar.open_time, instant(OPEN_MS));
        assert_eq!(bar.timeframe, Timeframe::H1);
        assert_eq!(bar.trades, Some(189));

        let value = serde_json::to_value(&bar).expect("serializes");
        assert_eq!(value["open"], json!("60000"));
        assert_eq!(value["high"], json!("60200.5"));
        assert_eq!(value["volume"], json!("842.4428"));
        assert_eq!(value["openTime"], json!(OPEN_MS));
    }

    #[test]
    fn bar_round_trips() {
        assert_round_trip(&bar());
    }

    #[test]
    fn bar_closes_at_the_exact_boundary() {
        let bar = bar();

        assert_eq!(
            bar.close_time(),
            Some(instant(OPEN_MS + HOUR_MS)),
            "an hourly bar closes one hour after its open"
        );
        assert!(
            !bar.is_closed(instant(OPEN_MS + HOUR_MS - 1)),
            "the bar is still forming one millisecond before the boundary"
        );
        assert!(
            bar.is_closed(instant(OPEN_MS + HOUR_MS)),
            "the bar is closed exactly at open + timeframe"
        );
        assert!(bar.is_closed(instant(OPEN_MS + 2 * HOUR_MS)));
    }

    #[test]
    fn timeframe_millis_maps_every_timeframe() {
        assert_eq!(timeframe_millis(Timeframe::S1), 1_000);
        assert_eq!(timeframe_millis(Timeframe::M1), 60_000);
        assert_eq!(timeframe_millis(Timeframe::M5), 300_000);
        assert_eq!(timeframe_millis(Timeframe::M15), 900_000);
        assert_eq!(timeframe_millis(Timeframe::H1), HOUR_MS);
        assert_eq!(timeframe_millis(Timeframe::H4), 4 * HOUR_MS);
        assert_eq!(timeframe_millis(Timeframe::D1), 24 * HOUR_MS);
    }

    #[test]
    fn feed_health_round_trips_with_status_and_gaps() {
        let value = serde_json::to_value(health()).expect("serializes");

        assert_eq!(value["venue"], json!("HYPERLIQUID"));
        assert_eq!(value["status"], json!("STALE"));
        assert_eq!(value["sequenceGaps"], json!(2));
        assert_eq!(value["latencyMs"], json!(2_500));
        assert_eq!(value["qualityScore"], json!(41.5));
        assert_eq!(value["error"], json!("no message for 7.5 s"));

        assert_round_trip(&health());
    }

    #[test]
    fn feed_health_clamps_quality_scores() {
        assert_eq!(FeedHealth::clamp_quality_score(120.0), 100.0);
        assert_eq!(FeedHealth::clamp_quality_score(-5.0), 0.0);
        assert_eq!(FeedHealth::clamp_quality_score(f64::NAN), 0.0);
        assert_eq!(FeedHealth::clamp_quality_score(41.5), 41.5);
    }

    #[test]
    fn capabilities_round_trip_and_report_support() {
        let capabilities = capabilities();
        let value = serde_json::to_value(capabilities).expect("serializes");

        assert_eq!(value["openInterest"], json!(false));
        assert_eq!(value["unofficial"], json!(false));
        assert!(capabilities.supports(Capability::Book));
        assert!(capabilities.supports(Capability::Streaming));
        assert!(capabilities.supports(Capability::Candles));
        assert!(!capabilities.supports(Capability::Funding));
        assert!(!capabilities.supports(Capability::OpenInterest));

        assert_round_trip(&capabilities);
    }

    #[test]
    fn capability_wire_names_and_display_agree() {
        for (capability, wire) in [
            (Capability::Book, "BOOK"),
            (Capability::Trades, "TRADES"),
            (Capability::Streaming, "STREAMING"),
            (Capability::Candles, "CANDLES"),
            (Capability::Funding, "FUNDING"),
            (Capability::OpenInterest, "OPEN_INTEREST"),
        ] {
            assert_eq!(capability.as_str(), wire);
            assert_eq!(capability.to_string(), wire);
            assert_eq!(
                serde_json::to_string(&capability).expect("serializes"),
                format!("\"{wire}\"")
            );
        }
    }

    #[test]
    fn backfill_request_round_trips_and_uses_half_open_timestamps() {
        let request = request();
        let value = serde_json::to_value(&request).expect("serializes");

        assert_eq!(value["start"], json!(OPEN_MS));
        assert_eq!(value["end"], json!(OPEN_MS + 6 * HOUR_MS));
        assert_eq!(value["maxBars"], json!(500));
        assert!(request.validate().is_ok());

        assert_round_trip(&request);
    }

    #[test]
    fn backfill_request_rejects_blank_symbols_bad_ranges_and_zero_caps() {
        let mut request = BackfillRequest::new(
            "  ",
            Timeframe::H1,
            instant(OPEN_MS),
            instant(OPEN_MS + HOUR_MS),
        );
        assert!(matches!(
            request.validate(),
            Err(DataError::InvalidRequest {
                field: "symbol",
                ..
            })
        ));

        request =
            BackfillRequest::new("BTC/USD", Timeframe::H1, instant(OPEN_MS), instant(OPEN_MS));
        assert!(matches!(
            request.validate(),
            Err(DataError::InvalidRequest { field: "range", .. })
        ));

        request = BackfillRequest::new(
            "BTC/USD",
            Timeframe::H1,
            instant(OPEN_MS + HOUR_MS),
            instant(OPEN_MS),
        );
        assert!(matches!(
            request.validate(),
            Err(DataError::InvalidRequest { field: "range", .. })
        ));

        request = BackfillRequest::new(
            "BTC/USD",
            Timeframe::H1,
            instant(OPEN_MS),
            instant(OPEN_MS + HOUR_MS),
        );
        request.max_bars = Some(0);
        assert!(matches!(
            request.validate(),
            Err(DataError::InvalidRequest {
                field: "maxBars",
                ..
            })
        ));
    }

    #[test]
    fn clock_skew_is_how_far_a_venue_stamp_runs_ahead_of_receipt() {
        // Stamped before receipt: ordinary latency, never skew.
        assert_eq!(MarketEvent::Trade(trade()).future_skew(), None);
        assert!(!MarketEvent::Trade(trade()).exceeds_future_skew());

        // Stamped after receipt: the venue's clock or ours is wrong.
        let mut ahead = trade();
        ahead.venue_time = Some(instant(OPEN_MS + 6_005));
        let ahead = MarketEvent::Trade(ahead);
        assert_eq!(ahead.future_skew(), Some(SignedDuration::from_secs(6)));
        assert!(
            ahead.exceeds_future_skew(),
            "6 s ahead is beyond the 5 s guard"
        );

        // Exactly at the guard is tolerated; one millisecond past it is not.
        let mut at_limit = tick();
        at_limit.venue_time = Some(instant(OPEN_MS + 12 + 5_000));
        assert!(!MarketEvent::Tick(at_limit.clone()).exceeds_future_skew());
        at_limit.venue_time = Some(instant(OPEN_MS + 12 + 5_001));
        assert!(MarketEvent::Tick(at_limit).exceeds_future_skew());

        // Books carry stamps too.
        let mut image = snapshot();
        image.venue_time = Some(instant(OPEN_MS + 60_000));
        assert!(MarketEvent::BookSnapshot(image).exceeds_future_skew());
        let mut change = delta();
        change.venue_time = Some(instant(OPEN_MS + 60_000));
        assert!(MarketEvent::BookDelta(change).exceeds_future_skew());

        // No venue stamp, or no venue clock at all: nothing to compare.
        let mut unstamped = trade();
        unstamped.venue_time = None;
        assert_eq!(MarketEvent::Trade(unstamped).future_skew(), None);
        assert_eq!(MarketEvent::Bar(bar()).future_skew(), None);
        assert_eq!(MarketEvent::FeedHealth(health()).future_skew(), None);
        assert_eq!(MAX_FUTURE_SKEW, SignedDuration::from_secs(5));
    }

    #[test]
    fn market_event_tags_every_variant_with_its_kind() {
        let cases: [(MarketEvent, &str); 6] = [
            (MarketEvent::Tick(tick()), "TICK"),
            (MarketEvent::Trade(trade()), "TRADE"),
            (MarketEvent::BookSnapshot(snapshot()), "BOOK_SNAPSHOT"),
            (MarketEvent::BookDelta(delta()), "BOOK_DELTA"),
            (MarketEvent::Bar(bar()), "BAR"),
            (MarketEvent::FeedHealth(health()), "FEED_HEALTH"),
        ];

        for (event, kind) in cases {
            let value = serde_json::to_value(&event).expect("serializes");
            assert_eq!(value["kind"], json!(kind));
            assert_eq!(value["symbol"], json!("BTC/USD"));
            assert_round_trip(&event);
        }
    }
}
