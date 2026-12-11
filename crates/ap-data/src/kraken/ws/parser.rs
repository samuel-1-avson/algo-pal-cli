//! Frame parser: one Kraken WebSocket v2 text frame in, normalized events out.
//!
//! [`WsMessageParser`] owns the per-connection book state, the WebSocket symbol
//! map, and the clock, and performs no I/O. [`book_checksum`] implements the
//! venue's documented CRC32 over the top ten levels of each side; a book delta is
//! published only after the local book reproduces the venue's checksum.

use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;
use std::sync::Arc;

use ap_core::enums::{OrderSide, ProviderId};
use ap_core::{Clock, Price, Qty};
use jiff::Timestamp;
use rust_decimal::Decimal;
use tracing::{debug, warn};

use crate::source::{DataError, validate_symbols};
use crate::types::{BookDelta, BookLevel, BookSnapshot, MarketEvent, Tick, Trade};

use super::messages::{
    ParseOutcome, RawReader, RawValue, WsChannels, protocol, sanitize, validate_book_depth,
    ws_symbol_for_symbol,
};

/// Levels the checksum is computed over, independent of the subscribed depth.
const CHECKSUM_LEVELS: usize = 10;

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
            let change = optional_change(entry, "change", "ticker")?;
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
            // The v2 ticker publishes the absolute 24h change, not the open:
            // open = last - change. The change is signed, so it cannot go
            // through `Price`. A missing change leaves the field unknown rather
            // than inventing today's price as yesterday's.
            let open_24h = match (last, change) {
                (Some(last), Some(change)) => last
                    .amount()
                    .checked_sub(change)
                    .and_then(|open| Price::try_from(open).ok()),
                _ => None,
            };
            events.push(MarketEvent::Tick(Tick {
                symbol: symbol.to_owned(),
                venue: ProviderId::Kraken,
                last,
                bid,
                ask,
                bid_qty,
                ask_qty,
                open_24h,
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

/// Reads an optional signed 24h change.
///
/// `Price` is positive-only, so a falling market's change (`-2985.2`) cannot
/// use it; the value stays a raw decimal until the open is reconstructed.
fn optional_change(
    frame: &RawValue,
    name: &str,
    channel: &'static str,
) -> Result<Option<Decimal>, DataError> {
    optional_number(frame, name, channel)?
        .map(|text| {
            Decimal::from_str(text)
                .map_err(|error| protocol(format!("{channel} field {name:?} {text:?}: {error}")))
        })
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
