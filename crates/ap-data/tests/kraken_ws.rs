//! Recorded-fixture and local-server tests for the Kraken WebSocket v2 adapter.
//!
//! No test here touches the exchange: the fixtures are frames recorded from the
//! public endpoint (see `fixtures/kraken_ws/README.md`), and the connection tests
//! run against a local `tokio::net::TcpListener` that speaks the same framing with
//! `accept_async`. One `#[ignore]`d smoke test can be run on demand against
//! `wss://ws.kraken.com/v2`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreadable_literal,
    clippy::too_many_lines,
    clippy::float_cmp
)]

use std::sync::Arc;
use std::time::Duration;

use ap_core::enums::{OrderSide, ProviderId, Timeframe};
use ap_core::{Clock, Price, Qty, SimClock};
use ap_data::kraken::rest::KrakenRest;
use ap_data::kraken::ws::{
    Backoff, ChannelKind, KRAKEN_WS_PUBLIC, KrakenWs, ReconnectPolicy, WS_BOOK_DEPTH,
    WS_HEARTBEAT_TIMEOUT, WsChannel, WsChannels, WsMessageParser, book_checksum,
};
use ap_data::{BackfillRequest, Capability, DataError, MarketDataSource, MarketEvent};
use futures::{SinkExt, StreamExt};
use jiff::Timestamp;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Recorded `ticker` snapshot: bid 42801.8 x 0.00287225, ask 42801.9 x 0.69738149.
const TICKER_SNAPSHOT: &str = include_str!("fixtures/kraken_ws/ticker_snapshot_btc.json");

/// Recorded `ticker` update: the ask quantity moved to 0.72886409.
const TICKER_UPDATE: &str = include_str!("fixtures/kraken_ws/ticker_update_btc.json");

/// Recorded `trade` update with one buy print.
const TRADE_UPDATE: &str = include_str!("fixtures/kraken_ws/trade_update_btc.json");

/// Recorded `trade` update with three sell prints in one frame.
const TRADE_SELL: &str = include_str!("fixtures/kraken_ws/trade_sell_btc.json");

/// Recorded `book` snapshot: ten levels per side, checksum 1483530285.
const BOOK_SNAPSHOT: &str = include_str!("fixtures/kraken_ws/book_snapshot_btc.json");

/// Recorded `book` update 1: best-bid quantity change.
const BOOK_UPDATE_1: &str = include_str!("fixtures/kraken_ws/book_update_btc_1.json");

/// Recorded `book` update 2: removes 42795.2 and adds 42792.5.
const BOOK_UPDATE_2: &str = include_str!("fixtures/kraken_ws/book_update_btc_2.json");

/// Recorded `book` update 3: adds the bid 42797.6.
const BOOK_UPDATE_3: &str = include_str!("fixtures/kraken_ws/book_update_btc_3.json");

/// Recorded `book` update 4: best-ask quantity change.
const BOOK_UPDATE_4: &str = include_str!("fixtures/kraken_ws/book_update_btc_4.json");

/// Recorded `{"channel":"heartbeat"}` frame.
const HEARTBEAT: &str = include_str!("fixtures/kraken_ws/heartbeat.json");

/// Recorded subscribe acknowledgement.
const SUBSCRIBE_ACK: &str = include_str!("fixtures/kraken_ws/subscribe_ack.json");

/// Recorded opening `status` frame.
const STATUS_UPDATE: &str = include_str!("fixtures/kraken_ws/status_update.json");

/// Recorded REST `GET /0/public/Depth?pair=XBTUSD&count=10` response.
const REST_DEPTH: &str = include_str!("fixtures/kraken_rest/depth_xbtusd_count10.json");

/// Recorded REST `GET /0/public/OHLC?pair=XBTUSD&interval=60` response.
const REST_OHLC: &str = include_str!("fixtures/kraken_rest/ohlc_xbtusd_1h.json");

/// `received_at` used wherever the exact instant is irrelevant.
const CLOCK_MS: i64 = 1_796_514_270_000;

/// `timestamp` of the recorded ticker snapshot, `2026-12-05T23:44:30.977641Z`.
const TICKER_TIME_MS: i64 = 1_796_514_270_977;

/// `timestamp` of the recorded ticker update and buy print, `.832630Z`.
const TICKER_UPDATE_TIME_MS: i64 = 1_796_514_271_832;

/// `timestamp` of the recorded three-print sell frame, `2026-12-05T23:44:33.490156Z`.
const TRADE_SELL_TIME_MS: i64 = 1_796_514_273_490;

/// `timestamp` of the recorded book snapshot, `2026-12-05T23:44:31.930065Z`.
const BOOK_TIME_MS: i64 = 1_796_514_271_930;

/// `timestamp` of the recorded book update files, in chain order.
const BOOK_UPDATE_TIME_MS: [i64; 4] = [
    1_796_514_272_025,
    1_796_514_272_045,
    1_796_514_272_046,
    1_796_514_272_050,
];

/// Instant at which the REST fixtures were captured; closed-bar decisions use it.
const REST_NOW_MS: i64 = 1_796_513_318_000;

/// First `OHLC` row of the recorded REST fixture (`2026-11-22T00:00:00Z`).
const BAR_START_MS: i64 = 1_795_305_600_000;

/// Newest closed `OHLC` row of the recorded fixture (`2026-12-05T22:00:00Z`).
const LAST_CLOSED_BAR_MS: i64 = 1_796_508_000_000;

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("fixture instant is representable")
}

fn price(text: &str) -> Price {
    Price::try_from(text).expect("fixture price is valid")
}

fn qty(text: &str) -> Qty {
    Qty::try_from(text).expect("fixture quantity is valid")
}

fn strings(symbols: &[&str]) -> Vec<String> {
    symbols.iter().map(|symbol| (*symbol).to_owned()).collect()
}

/// A parser with a frozen clock, the seam every parse test uses.
fn parser_at(symbols: &[&str], channels: &WsChannels, now_ms: i64) -> WsMessageParser {
    let clock: Arc<dyn Clock> = Arc::new(SimClock::fixed(instant(now_ms)));
    WsMessageParser::new(&strings(symbols), channels, clock)
        .expect("test symbols and channels are valid")
}

/// A parser requesting BTC/USD only, on the default channels.
fn btc_parser(now_ms: i64) -> WsMessageParser {
    parser_at(&["BTC/USD"], &WsChannels::defaults(), now_ms)
}

/// One `book` side as the venue writes it: `[{"price":..,"qty":..}, ...]`.
fn levels(side: &[(&str, &str)]) -> String {
    side.iter()
        .map(|(price, qty)| format!(r#"{{"price":{price},"qty":{qty}}}"#))
        .collect::<Vec<_>>()
        .join(",")
}

/// The checksum of a book state, via the adapter's own implementation.
///
/// The venue fixtures pin that implementation independently, so a synthetic
/// frame can carry a checksum that is correct for the book the test intends.
fn checksum_for(bids: &[(&str, &str)], asks: &[(&str, &str)]) -> u32 {
    book_checksum(asks, bids).expect("test levels are plain decimals")
}

/// One synthetic book entry: symbol, bid levels, ask levels.
type BookEntry<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a [(&'a str, &'a str)]);

/// A synthetic `book` snapshot frame; the checksum is computed from each entry's
/// own levels. Synthetic frames are only used to exercise ordering and multi-entry
/// handling; every recorded fixture is used verbatim.
fn book_snapshot_frame(entries: &[BookEntry<'_>]) -> String {
    let data = entries
        .iter()
        .map(|(symbol, bids, asks)| {
            format!(
                r#"{{"symbol":"{symbol}","bids":[{}],"asks":[{}],"checksum":{},"timestamp":"2026-12-05T23:44:31.000000Z"}}"#,
                levels(bids),
                levels(asks),
                checksum_for(bids, asks)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(r#"{{"channel":"book","type":"snapshot","data":[{data}]}}"#)
}

/// A synthetic `book` update frame whose checksum describes the resulting book.
fn book_update_frame(
    symbol: &str,
    bids: &[(&str, &str)],
    asks: &[(&str, &str)],
    book_bids: &[(&str, &str)],
    book_asks: &[(&str, &str)],
) -> String {
    format!(
        r#"{{"channel":"book","type":"update","data":[{{"symbol":"{symbol}","bids":[{}],"asks":[{}],"checksum":{},"timestamp":"2026-12-05T23:44:32.000000Z"}}]}}"#,
        levels(bids),
        levels(asks),
        checksum_for(book_bids, book_asks)
    )
}

/// Reads exactly `expected` text frames, ignoring control frames.
async fn read_frames<S>(socket: &mut S, expected: usize) -> Vec<String>
where
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let mut frames = Vec::with_capacity(expected);
    while frames.len() < expected {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => frames.push(text.as_str().to_owned()),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(Message::Close(_))) | None => break,
            Some(Ok(other)) => panic!("expected a text frame, got {other:?}"),
            Some(Err(error)) => panic!("websocket read failed: {error}"),
        }
    }
    frames
}

/// Drains frames until the peer closes; `true` when a close was seen.
async fn drain_until_close<S>(socket: &mut S) -> bool
where
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    while let Some(message) = socket.next().await {
        match message {
            Ok(Message::Close(_)) => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    true
}

/// Drains queued events and reports whether the channel closed within 2 s.
async fn drained_close(events: &mut mpsc::Receiver<MarketEvent>) -> bool {
    loop {
        match timeout(Duration::from_secs(2), events.recv()).await {
            Ok(Some(_)) => {}
            Ok(None) => return true,
            Err(_) => return false,
        }
    }
}

/// Binds a local listener and returns its URL plus the accept loop's handle.
async fn local_listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let address = listener.local_addr().expect("loopback address");
    (listener, format!("ws://{address}"))
}

/// Joins a server task under a deadline.
async fn join_server<T>(handle: JoinHandle<T>) -> T {
    timeout(Duration::from_secs(15), handle)
        .await
        .expect("the server task finished within 15 s")
        .expect("the server task did not panic")
}

// ---------------------------------------------------------------------------
// Recorded frame parsing
// ---------------------------------------------------------------------------

#[test]
fn parses_a_recorded_ticker_snapshot_into_a_tick() {
    let mut parser = btc_parser(CLOCK_MS);
    let outcome = parser.parse(TICKER_SNAPSHOT).expect("recorded ticker");

    assert!(outcome.resubscribe.is_empty());
    assert_eq!(outcome.events.len(), 1);

    let MarketEvent::Tick(tick) = &outcome.events[0] else {
        panic!("expected a tick, got {:?}", outcome.events[0]);
    };
    assert_eq!(tick.symbol, "BTC/USD");
    assert_eq!(tick.venue, ProviderId::Kraken);
    assert_eq!(tick.bid, Some(price("42801.8")));
    assert_eq!(tick.ask, Some(price("42801.9")));
    assert_eq!(tick.last, Some(price("42801.9")));
    assert_eq!(tick.bid_qty, Some(qty("0.00287225")));
    assert_eq!(tick.ask_qty, Some(qty("0.69738149")));
    assert_eq!(tick.venue_time, Some(instant(TICKER_TIME_MS)));
    assert_eq!(tick.received_at, instant(CLOCK_MS));
    assert_eq!(
        tick.open_24h,
        Some(price("45787.1")),
        "the v2 ticker's change is absolute: open = last - change"
    );
    assert_eq!(
        tick.sequence, None,
        "the ticker's trade count is not a book sequence"
    );
}

#[test]
fn a_ticker_without_change_leaves_the_24h_open_unknown() {
    let mut parser = btc_parser(CLOCK_MS);
    let frame = r#"{"channel":"ticker","type":"update","data":[{"symbol":"BTC/USD",
        "bid":42801.8,"ask":42801.9,"last":42801.9,
        "timestamp":"2026-12-05T23:44:30.977641Z"}]}"#;
    let outcome = parser.parse(frame).expect("ticker without change");
    let MarketEvent::Tick(tick) = &outcome.events[0] else {
        panic!("expected a tick");
    };
    assert_eq!(
        tick.open_24h, None,
        "an absent change must not be read as a zero move"
    );
}

#[test]
fn converts_rfc3339_timestamps_to_epoch_milliseconds_without_rounding() {
    let mut parser = btc_parser(CLOCK_MS);

    let snapshot = parser.parse(TICKER_SNAPSHOT).expect("recorded ticker");
    let MarketEvent::Tick(tick) = &snapshot.events[0] else {
        panic!("expected a tick");
    };
    let venue_time = tick.venue_time.expect("the ticker carries a timestamp");
    assert_eq!(
        venue_time.as_millisecond(),
        TICKER_TIME_MS,
        "2026-12-05T23:44:30.977641Z is 1796514270977 ms"
    );

    let update = parser.parse(TICKER_UPDATE).expect("recorded update");
    let MarketEvent::Tick(tick) = &update.events[0] else {
        panic!("expected a tick");
    };
    assert_eq!(
        tick.venue_time.expect("timestamp").as_millisecond(),
        TICKER_UPDATE_TIME_MS,
        "microseconds truncate to milliseconds (832630 us -> 832 ms)"
    );
    assert_eq!(tick.ask_qty, Some(qty("0.72886409")));
}

#[test]
fn parses_a_recorded_trade_keeping_the_id_as_text_and_as_sequence() {
    let mut parser = btc_parser(CLOCK_MS);
    let outcome = parser.parse(TRADE_UPDATE).expect("recorded trade");

    assert_eq!(outcome.events.len(), 1);
    let MarketEvent::Trade(trade) = &outcome.events[0] else {
        panic!("expected a trade, got {:?}", outcome.events[0]);
    };
    assert_eq!(trade.symbol, "BTC/USD");
    assert_eq!(trade.venue, ProviderId::Kraken);
    assert_eq!(trade.price, price("42801.9"));
    assert_eq!(trade.qty, qty("0.01976733"));
    assert_eq!(trade.side, Some(OrderSide::Buy), "venue side `buy`");
    assert_eq!(trade.trade_id.as_deref(), Some("120305458"));
    assert_eq!(
        trade.sequence,
        Some(120_305_458),
        "the numeric trade id is also the per-book sequence"
    );
    assert_eq!(trade.venue_time, Some(instant(TICKER_UPDATE_TIME_MS)));
    assert_eq!(trade.received_at, instant(CLOCK_MS));
}

#[test]
fn publishes_every_print_of_a_multi_trade_frame_in_order() {
    let mut parser = btc_parser(CLOCK_MS);
    let outcome = parser.parse(TRADE_SELL).expect("recorded sell prints");

    assert_eq!(outcome.events.len(), 3, "three prints in one frame");
    let expected = [
        ("120305461", "42801.8", "0.00287225"),
        ("120305462", "42801.8", "0.00010000"),
        ("120305463", "42801.4", "0.00006000"),
    ];
    for (event, (trade_id, trade_price, trade_qty)) in outcome.events.iter().zip(expected) {
        let MarketEvent::Trade(trade) = event else {
            panic!("expected a trade, got {event:?}");
        };
        assert_eq!(trade.side, Some(OrderSide::Sell));
        assert_eq!(trade.trade_id.as_deref(), Some(trade_id));
        assert_eq!(trade.price, price(trade_price));
        assert_eq!(trade.qty, qty(trade_qty));
        assert_eq!(
            trade.sequence,
            trade_id.parse::<u64>().ok(),
            "each print keeps its own sequence"
        );
        assert_eq!(trade.venue_time, Some(instant(TRADE_SELL_TIME_MS)));
    }
}

#[test]
fn parses_a_recorded_book_snapshot_into_an_ordered_ten_level_book() {
    let mut parser = btc_parser(CLOCK_MS);
    let outcome = parser.parse(BOOK_SNAPSHOT).expect("recorded book snapshot");

    assert_eq!(outcome.events.len(), 1);
    let MarketEvent::BookSnapshot(book) = &outcome.events[0] else {
        panic!("expected a book snapshot, got {:?}", outcome.events[0]);
    };
    assert_eq!(book.symbol, "BTC/USD");
    assert_eq!(book.venue, ProviderId::Kraken);
    assert_eq!(book.bid_depth(), 10);
    assert_eq!(book.ask_depth(), 10);
    assert!(book.is_ordered());
    assert_eq!(book.best_bid(), Some(price("42801.8")));
    assert_eq!(book.best_ask(), Some(price("42801.9")));
    assert_eq!(book.venue_time, Some(instant(BOOK_TIME_MS)));
    assert_eq!(book.received_at, instant(CLOCK_MS));
    assert_eq!(book.sequence, None, "the book channel carries no sequence");

    assert_eq!(book.bids[0].qty, qty("0.00287225"));
    assert_eq!(book.asks[0].qty, qty("0.70909676"));
}

#[test]
fn checksum_digits_keep_the_trailing_zeros_the_venue_wrote() {
    // The recorded snapshot's best bid level: 0.00287225 and 42801.8.
    // 42801.8 -> "428018"; 0.00287225 -> "287225". The second bid level carries
    // 0.00006000, whose digits are "6000" — dropping the trailing zeros would
    // change the CRC, which is why the adapter preserves the number text.
    let checksum = book_checksum(
        &[("42801.9", "0.70909676"), ("42802.1", "0.31176943")],
        &[("42801.8", "0.00287225"), ("42801.4", "0.00006000")],
    )
    .expect("plain decimals checksum");
    assert_ne!(checksum, 0);

    let without_trailing_zeros = book_checksum(
        &[("42801.9", "0.70909676"), ("42802.1", "0.31176943")],
        &[("42801.8", "0.00287225"), ("42801.4", "0.00006")],
    )
    .expect("plain decimals checksum");
    assert_ne!(
        checksum, without_trailing_zeros,
        "0.00006000 and 0.00006 must not checksum alike"
    );
}

#[test]
fn rebuilds_the_book_from_the_recorded_snapshot_and_update_chain() {
    let mut parser = btc_parser(CLOCK_MS);
    let snapshot = parser.parse(BOOK_SNAPSHOT).expect("recorded snapshot");
    assert_eq!(snapshot.events.len(), 1);

    let chain = [
        (BOOK_UPDATE_1, 1_usize, 0_usize),
        (BOOK_UPDATE_2, 2, 0),
        (BOOK_UPDATE_3, 1, 0),
        (BOOK_UPDATE_4, 0, 1),
    ];
    for (index, (frame, expected_bids, expected_asks)) in chain.into_iter().enumerate() {
        let outcome = parser.parse(frame).expect("recorded book update");
        assert!(
            outcome.resubscribe.is_empty(),
            "update {} failed its checksum: the local book is wrong",
            index + 1
        );
        assert_eq!(
            outcome.events.len(),
            1,
            "a verified update must publish exactly one delta"
        );
        let MarketEvent::BookDelta(delta) = &outcome.events[0] else {
            panic!("expected a book delta, got {:?}", outcome.events[0]);
        };
        assert_eq!(delta.symbol, "BTC/USD");
        assert_eq!(delta.venue, ProviderId::Kraken);
        assert_eq!(delta.bids.len(), expected_bids);
        assert_eq!(delta.asks.len(), expected_asks);
        assert_eq!(delta.venue_time, Some(instant(BOOK_UPDATE_TIME_MS[index])));
        assert_eq!(delta.received_at, instant(CLOCK_MS));
        assert_eq!(delta.sequence, None);
    }
}

#[test]
fn applies_a_recorded_qty_zero_removal_and_the_replacement_level() {
    let mut parser = btc_parser(CLOCK_MS);
    parser.parse(BOOK_SNAPSHOT).expect("recorded snapshot");
    parser.parse(BOOK_UPDATE_1).expect("update 1");

    let outcome = parser.parse(BOOK_UPDATE_2).expect("update 2");
    assert!(
        outcome.resubscribe.is_empty(),
        "checksum must still validate"
    );
    let MarketEvent::BookDelta(delta) = &outcome.events[0] else {
        panic!("expected a book delta");
    };

    assert_eq!(delta.bids.len(), 2);
    assert_eq!(
        delta.bids[0].price,
        price("42795.2"),
        "the removed level is still reported"
    );
    assert!(delta.bids[0].is_removal(), "qty 0 removes the price level");
    assert_eq!(delta.bids[1].price, price("42792.5"));
    assert_eq!(delta.bids[1].qty, qty("0.52196723"));

    // The next recorded update only validates if the removal was applied.
    let next = parser.parse(BOOK_UPDATE_3).expect("update 3");
    assert!(
        next.resubscribe.is_empty(),
        "a book that kept 42795.2 would fail this checksum"
    );
}

#[test]
fn discards_the_book_and_resubscribes_when_a_checksum_fails() {
    let mut parser = btc_parser(CLOCK_MS);
    parser.parse(BOOK_SNAPSHOT).expect("recorded snapshot");

    // One digit of the recorded checksum changed: a one-bit corruption.
    let corrupted = BOOK_UPDATE_1.replace("3469881475", "3469881474");
    assert_ne!(corrupted, BOOK_UPDATE_1, "the fixture checksum must change");

    let outcome = parser.parse(&corrupted).expect("the frame still parses");
    assert!(
        outcome.events.is_empty(),
        "a book that fails its checksum is never published"
    );
    assert_eq!(outcome.resubscribe, strings(&["BTC/USD"]));

    // Without a snapshot the following update is undecidable: dropped, and no
    // second resubscribe is requested for the same symbol.
    let outcome = parser.parse(BOOK_UPDATE_2).expect("update 2");
    assert!(outcome.events.is_empty());
    assert!(outcome.resubscribe.is_empty());

    // The fresh snapshot re-arms the book and validation resumes.
    let outcome = parser.parse(BOOK_SNAPSHOT).expect("recorded snapshot");
    assert_eq!(outcome.events.len(), 1);
    let outcome = parser.parse(BOOK_UPDATE_1).expect("update 1");
    assert!(outcome.resubscribe.is_empty());
    assert_eq!(outcome.events.len(), 1);
}

#[test]
fn discards_the_book_when_a_level_digit_is_corrupted() {
    let mut parser = btc_parser(CLOCK_MS);
    parser.parse(BOOK_SNAPSHOT).expect("recorded snapshot");

    // A single digit of the best-bid quantity changes the checksum input while
    // the frame keeps its original (now wrong) checksum.
    let corrupted = BOOK_UPDATE_1.replace("0.00297225", "0.00297226");
    assert_ne!(corrupted, BOOK_UPDATE_1);

    let outcome = parser.parse(&corrupted).expect("the frame still parses");
    assert!(outcome.events.is_empty(), "no bad state may be emitted");
    assert_eq!(outcome.resubscribe, strings(&["BTC/USD"]));
}

#[test]
fn applies_duplicate_levels_in_a_single_update_in_venue_order() {
    // Synthetic frame built from the documented schema: the same price appears
    // twice, and the second occurrence (qty 0) must win. The checksum describes
    // the resulting book, so a parser that kept the first level would fail it.
    let mut parser = btc_parser(CLOCK_MS);

    let snapshot_bids = [("100.0", "1.0"), ("99.0", "2.0")];
    let snapshot_asks = [("101.0", "1.0")];
    let snapshot = book_snapshot_frame(&[("BTC/USD", &snapshot_bids, &snapshot_asks)]);
    assert_eq!(
        parser
            .parse(&snapshot)
            .expect("synthetic snapshot")
            .events
            .len(),
        1
    );

    let update = book_update_frame(
        "BTC/USD",
        &[("100.0", "2.0"), ("100.0", "0.0")],
        &[],
        &[("99.0", "2.0")],
        &snapshot_asks,
    );
    let outcome = parser.parse(&update).expect("synthetic update");
    assert!(
        outcome.resubscribe.is_empty(),
        "the duplicate levels were not applied in order"
    );
    let MarketEvent::BookDelta(delta) = &outcome.events[0] else {
        panic!("expected a book delta, got {:?}", outcome.events[0]);
    };
    assert_eq!(
        delta.bids.len(),
        2,
        "both occurrences are reported verbatim"
    );
    assert_eq!(delta.bids[0].qty, qty("2.0"));
    assert!(delta.bids[1].is_removal());
}

#[test]
fn applies_every_entry_of_a_multi_symbol_book_message() {
    let mut parser = parser_at(&["BTC/USD", "ETH/USD"], &WsChannels::defaults(), CLOCK_MS);
    let frame = book_snapshot_frame(&[
        ("BTC/USD", &[("100.0", "1.0")], &[("101.0", "1.0")]),
        ("ETH/USD", &[("10.0", "2.0")], &[("11.0", "2.0")]),
        // Not requested: ignored, not an error.
        ("SOL/USD", &[("20.0", "3.0")], &[("21.0", "3.0")]),
    ]);

    let outcome = parser.parse(&frame).expect("multi-entry snapshot");
    assert_eq!(outcome.events.len(), 2);
    assert!(matches!(
        &outcome.events[0],
        MarketEvent::BookSnapshot(book) if book.symbol == "BTC/USD"
    ));
    assert!(matches!(
        &outcome.events[1],
        MarketEvent::BookSnapshot(book) if book.symbol == "ETH/USD"
    ));
}

#[test]
fn book_checksum_matches_the_recorded_snapshot() {
    // The recorded book_snapshot_btc.json levels, price and quantity exactly as
    // the venue wrote them (10 asks low to high, 10 bids high to low).
    let asks = [
        ("42801.9", "0.70909676"),
        ("42802.1", "0.31176943"),
        ("42802.2", "0.61537711"),
        ("42802.3", "0.37141711"),
        ("42803.1", "0.55294494"),
        ("42803.4", "0.23775319"),
        ("42803.6", "0.62134451"),
        ("42805.2", "0.15731576"),
        ("42805.3", "0.52696097"),
        ("42805.5", "0.00006000"),
    ];
    let bids = [
        ("42801.8", "0.00287225"),
        ("42801.4", "0.00006000"),
        ("42799.2", "0.00006000"),
        ("42798.6", "0.35962649"),
        ("42797.1", "0.00006000"),
        ("42796.5", "0.53626503"),
        ("42795.4", "0.06439544"),
        ("42795.2", "0.52433263"),
        ("42794.9", "0.00006000"),
        ("42793.7", "0.00020000"),
    ];

    assert_eq!(
        book_checksum(&asks, &bids).expect("plain decimals"),
        1_483_530_285,
        "the adapter must reproduce the venue's recorded checksum"
    );
}

#[test]
fn book_checksum_matches_the_documented_example() {
    // Documentation sample, not a recorded frame: Kraken's *Book checksum
    // (WebSocket v2)* guide lists these levels and expects 3310070434.
    let asks = [
        ("45285.2", "0.00100000"),
        ("45286.4", "1.54571953"),
        ("45286.6", "1.54571109"),
        ("45289.6", "1.54560911"),
        ("45290.2", "0.15890660"),
        ("45291.8", "1.54553491"),
        ("45294.7", "0.04454749"),
        ("45296.1", "0.35380000"),
        ("45297.5", "0.09945542"),
        ("45299.5", "0.18772827"),
    ];
    let bids = [
        ("45283.5", "0.10000000"),
        ("45283.4", "1.54582015"),
        ("45282.1", "0.10000000"),
        ("45281.0", "0.10000000"),
        ("45280.3", "1.54592586"),
        ("45279.0", "0.07990000"),
        ("45277.6", "0.03310103"),
        ("45277.5", "0.30000000"),
        ("45277.3", "1.54602737"),
        ("45276.6", "0.15445238"),
    ];

    assert_eq!(
        book_checksum(&asks, &bids).expect("plain decimals"),
        3_310_070_434
    );
}

#[test]
fn book_checksum_uses_only_the_top_ten_levels() {
    let asks = [
        ("100.1", "1"),
        ("100.2", "1"),
        ("100.3", "1"),
        ("100.4", "1"),
        ("100.5", "1"),
        ("100.6", "1"),
        ("100.7", "1"),
        ("100.8", "1"),
        ("100.9", "1"),
        ("101.0", "1"),
        ("101.1", "1"),
        ("101.2", "1"),
    ];
    let bids = [("99.9", "1"), ("99.8", "1")];

    let full = book_checksum(&asks, &bids).expect("plain decimals");
    let top_ten = book_checksum(&asks[..10], &bids).expect("plain decimals");
    assert_eq!(
        full, top_ten,
        "levels beyond the top ten are not checksummed"
    );
}

#[test]
fn book_checksum_rejects_numbers_that_are_not_plain_decimals() {
    for bad in ["1e5", "-1", "1.2.3", "0x10", ""] {
        let error = book_checksum(&[(bad, "1")], &[("1", "1")])
            .expect_err("only plain decimals can be checksummed");
        assert!(
            matches!(error, DataError::Protocol { .. }),
            "{bad:?} produced {error:?}"
        );
    }
}

#[test]
fn ignores_heartbeats_acks_status_and_unknown_channels() {
    let mut parser = btc_parser(CLOCK_MS);

    let cases = [
        HEARTBEAT,
        SUBSCRIBE_ACK,
        STATUS_UPDATE,
        r#"{"method":"pong"}"#,
        r#"{"error":"Currency pair not supported","method":"subscribe","success":false}"#,
        r#"{"channel":"spread","type":"update","data":[{"symbol":"BTC/USD"}]}"#,
        r#"{"channel":"ohlc","type":"update","data":[]}"#,
    ];
    for frame in cases {
        let outcome = parser
            .parse(frame)
            .unwrap_or_else(|error| panic!("{frame} must not fail: {error}"));
        assert!(outcome.events.is_empty(), "{frame} produced events");
        assert!(outcome.resubscribe.is_empty());
    }
}

#[test]
fn skips_unrequested_symbols_and_crossed_quotes() {
    let mut parser = parser_at(&["ETH/USD"], &WsChannels::defaults(), CLOCK_MS);

    // A recorded BTC/USD ticker frame is ignored by a parser that subscribed to
    // ETH/USD only.
    let outcome = parser.parse(TICKER_SNAPSHOT).expect("unrequested symbol");
    assert!(outcome.events.is_empty());

    let mut parser = btc_parser(CLOCK_MS);
    let crossed = r#"{"channel":"ticker","type":"update","data":[{"symbol":"BTC/USD","bid":42802.0,"ask":42801.0,"last":42801.5,"timestamp":"2026-12-05T23:44:31.000000Z"}]}"#;
    let outcome = parser.parse(crossed).expect("crossed quote parses");
    assert!(
        outcome.events.is_empty(),
        "a crossed quote is not a usable price"
    );
}

#[test]
fn book_updates_before_a_snapshot_are_dropped() {
    let mut parser = btc_parser(CLOCK_MS);

    let outcome = parser.parse(BOOK_UPDATE_1).expect("update without a book");
    assert!(outcome.events.is_empty());
    assert!(
        outcome.resubscribe.is_empty(),
        "an update before the snapshot is not a checksum failure"
    );

    assert_eq!(
        parser.parse(BOOK_SNAPSHOT).expect("snapshot").events.len(),
        1
    );
    assert_eq!(parser.parse(BOOK_UPDATE_1).expect("update").events.len(), 1);
}

#[test]
fn book_frames_are_ignored_when_no_book_channel_is_configured() {
    let mut parser = parser_at(
        &["BTC/USD"],
        &WsChannels::empty().with(WsChannel::Ticker),
        CLOCK_MS,
    );
    let outcome = parser.parse(BOOK_SNAPSHOT).expect("unrequested channel");
    assert!(outcome.events.is_empty());
    assert!(outcome.resubscribe.is_empty());
}

#[test]
fn malformed_known_channel_payloads_fail_closed() {
    let mut parser = btc_parser(CLOCK_MS);
    let cases = [
        "{not json",
        "",
        "{}",
        r#"{"channel":"ticker","type":"snapshot"}"#,
        r#"{"channel":"ticker","type":"snapshot","data":{}}"#,
        r#"{"channel":"ticker","type":"status","data":[]}"#,
        r#"{"channel":"ticker","type":"update","data":[{"symbol":"BTC/USD","bid":"42801.8","timestamp":"2026-12-05T23:44:31.000000Z"}]}"#,
        r#"{"channel":"ticker","type":"update","data":[{"symbol":"BTC/USD","bid":1.2.3,"timestamp":"2026-12-05T23:44:31.000000Z"}]}"#,
        r#"{"channel":"ticker","type":"update","data":[{"symbol":"BTC/USD","bid":0,"ask":1,"timestamp":"2026-12-05T23:44:31.000000Z"}]}"#,
        r#"{"channel":"ticker","type":"update","data":[{"symbol":"BTC/USD","bid":1,"ask":2,"timestamp":"yesterday"}]}"#,
        r#"{"channel":"ticker","type":"update","data":[{"symbol":"BTC/USD","bid":1,"ask":2}]}"#,
        r#"{"channel":"trade","type":"update","data":[{"symbol":"BTC/USD","side":"BUY","price":1,"qty":1,"trade_id":1,"timestamp":"2026-12-05T23:44:31.000000Z"}]}"#,
        r#"{"channel":"trade","type":"update","data":[{"symbol":"BTC/USD","side":"buy","price":1,"qty":0,"trade_id":1,"timestamp":"2026-12-05T23:44:31.000000Z"}]}"#,
        r#"{"channel":"trade","type":"update","data":[{"symbol":"BTC/USD","side":"buy","price":1,"qty":1,"timestamp":"2026-12-05T23:44:31.000000Z"}]}"#,
        r#"{"channel":"book","type":"snapshot","data":[{"symbol":"BTC/USD","bids":[],"asks":[],"timestamp":"2026-12-05T23:44:31.000000Z"}]}"#,
        r#"{"channel":"book","type":"snapshot","data":[{"symbol":"BTC/USD","bids":[],"asks":[],"checksum":1.5,"timestamp":"2026-12-05T23:44:31.000000Z"}]}"#,
        r#"{"channel":"book","type":"snapshot","data":[{"symbol":"BTC/USD","bids":[{"price":1}],"asks":[],"checksum":1,"timestamp":"2026-12-05T23:44:31.000000Z"}]}"#,
        r#"{"channel":"book","type":"snapshot","data":[{"symbol":"BTC/USD","bids":[{"price":1,"qty":-1}],"asks":[],"checksum":1,"timestamp":"2026-12-05T23:44:31.000000Z"}]}"#,
        r#"{"channel":"book","type":"delta","data":[]}"#,
        r#"{"channel":"book","type":"snapshot","data":["not an object"]}"#,
    ];

    for frame in cases {
        let error = parser
            .parse(frame)
            .expect_err(&format!("{frame} must be rejected"));
        assert!(
            matches!(error, DataError::Protocol { .. }),
            "{frame} produced {error:?}"
        );
    }
}

#[test]
fn rejects_symbols_it_cannot_map_before_any_network_call() {
    let clock: Arc<dyn Clock> = Arc::new(SimClock::fixed(instant(CLOCK_MS)));

    let error = WsMessageParser::new(&strings(&["BTCUSD"]), &WsChannels::defaults(), clock)
        .expect_err("the symbol table is exact");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbol",
            ..
        }
    ));

    let clock: Arc<dyn Clock> = Arc::new(SimClock::fixed(instant(CLOCK_MS)));
    let error = WsMessageParser::new(
        &strings(&["BTC/USD"]),
        &WsChannels::empty().with(WsChannel::Book { depth: 7 }),
        clock,
    )
    .expect_err("7 is not a venue depth");
    assert!(matches!(
        error,
        DataError::InvalidRequest { field: "depth", .. }
    ));
}

// ---------------------------------------------------------------------------
// Reconnect policy and channel configuration
// ---------------------------------------------------------------------------

#[test]
fn reconnect_policy_grows_doubles_caps_and_bounds_jitter() {
    let policy = ReconnectPolicy::new(Duration::from_millis(500), Duration::from_secs(30), 0.5);

    assert_eq!(policy.next_delay(0, 1.0), Duration::from_millis(500));
    assert_eq!(policy.next_delay(1, 1.0), Duration::from_millis(1_000));
    assert_eq!(policy.next_delay(2, 1.0), Duration::from_millis(2_000));
    assert_eq!(policy.next_delay(3, 1.0), Duration::from_millis(4_000));
    assert_eq!(
        policy.next_delay(10, 1.0),
        Duration::from_secs(30),
        "the cap applies long before attempt 32"
    );
    assert_eq!(
        policy.next_delay(1_000, 1.0),
        Duration::from_secs(30),
        "an absurd attempt index must not overflow or uncap"
    );

    assert_eq!(
        policy.next_delay(0, 0.0),
        Duration::from_millis(250),
        "jitter removes half the delay at ratio 0.5"
    );
    assert_eq!(policy.next_delay(0, 0.5), Duration::from_millis(375));
    assert_eq!(policy.next_delay(0, -4.0), Duration::from_millis(250));
    assert_eq!(policy.next_delay(0, 4.0), Duration::from_millis(500));
    assert_eq!(policy.next_delay(0, f64::NAN), Duration::from_millis(250));

    for attempt in 0..40 {
        for entropy in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let delay = policy.next_delay(attempt, entropy);
            assert!(
                delay >= Duration::from_millis(250),
                "delay {delay:?} hot-loops"
            );
            assert!(
                delay <= Duration::from_secs(30),
                "delay {delay:?} exceeds the cap"
            );
        }
    }

    // Worst case for the Cloudflare connection budget: a session that never
    // delivers, retried for ten minutes, stays far below ~150 attempts.
    let mut backoff = Backoff::new(ReconnectPolicy::default());
    let mut elapsed = Duration::ZERO;
    let mut attempts = 0_u32;
    while elapsed < Duration::from_secs(600) {
        elapsed += backoff.next_delay(0.5);
        attempts += 1;
    }
    assert!(
        attempts < 40,
        "{attempts} attempts in ten minutes risks the venue's connection ban"
    );
}

#[test]
fn reconnect_policy_clamps_impossible_configuration() {
    let zero_base = ReconnectPolicy::new(Duration::ZERO, Duration::ZERO, 4.0);
    assert_eq!(zero_base.next_delay(0, 0.0), Duration::from_millis(1));
    assert_eq!(zero_base.jitter_ratio.to_bits(), 1.0_f64.to_bits());

    let inverted = ReconnectPolicy::new(Duration::from_secs(2), Duration::from_millis(1), -1.0);
    assert_eq!(
        inverted.next_delay(0, 0.5),
        Duration::from_secs(2),
        "max is raised to base"
    );
    assert_eq!(inverted.jitter_ratio.to_bits(), 0.0_f64.to_bits());
}

#[test]
fn backoff_resets_after_a_session_delivers_data() {
    let policy = ReconnectPolicy::new(Duration::from_millis(100), Duration::from_secs(10), 0.0);
    let mut backoff = Backoff::new(policy);

    assert_eq!(backoff.attempt(), 0);
    assert_eq!(backoff.next_delay(0.0), Duration::from_millis(100));
    assert_eq!(backoff.next_delay(0.0), Duration::from_millis(200));
    assert_eq!(backoff.next_delay(0.0), Duration::from_millis(400));
    assert_eq!(backoff.attempt(), 3);

    backoff.reset();
    assert_eq!(backoff.attempt(), 0);
    assert_eq!(backoff.next_delay(0.0), Duration::from_millis(100));
}

#[test]
fn channel_set_is_ordered_deduplicated_and_single_depth() {
    let defaults = WsChannels::defaults();
    assert_eq!(defaults.len(), 3);
    assert_eq!(defaults.book_depth(), Some(WS_BOOK_DEPTH));
    assert!(defaults.contains(WsChannel::Ticker));
    assert!(defaults.contains(WsChannel::Trade));
    assert!(defaults.has(ChannelKind::Book));
    assert_eq!(
        defaults
            .iter()
            .map(|channel| channel.as_str())
            .collect::<Vec<_>>(),
        vec!["ticker", "book", "trade"],
        "frames are sent in this order"
    );

    // A second book channel replaces the depth instead of adding a second
    // subscription for the same symbol.
    let deeper = defaults.clone().with(WsChannel::Book { depth: 25 });
    assert_eq!(deeper.len(), 3);
    assert_eq!(deeper.book_depth(), Some(25));

    assert_eq!(
        deeper.clone().without(WsChannel::Book { depth: 10 }).len(),
        2
    );
    assert_eq!(
        deeper.without(WsChannel::Book { depth: 25 }).book_depth(),
        None
    );
    assert!(WsChannels::empty().is_empty());
    assert_eq!(WsChannels::default(), defaults);
}

#[test]
fn endpoint_is_the_public_v2_url() {
    assert_eq!(KRAKEN_WS_PUBLIC, "wss://ws.kraken.com/v2");
    assert_eq!(KrakenWs::new().url(), KRAKEN_WS_PUBLIC);
    assert_eq!(
        KrakenWs::with_url("ws://127.0.0.1:1234").url(),
        "ws://127.0.0.1:1234"
    );
    assert_eq!(WS_HEARTBEAT_TIMEOUT, Duration::from_secs(5));
    assert_eq!(KrakenWs::new().channels(), &WsChannels::defaults());
}

// ---------------------------------------------------------------------------
// Capabilities and REST delegation
// ---------------------------------------------------------------------------

#[test]
fn capabilities_report_streaming_book_and_trades_without_candles() {
    let defaults = KrakenWs::new().capabilities();
    assert!(defaults.streaming);
    assert!(defaults.book);
    assert!(defaults.trades);
    assert!(!defaults.candles);
    assert!(!defaults.funding);
    assert!(!defaults.open_interest);
    assert!(!defaults.unofficial);
    assert!(defaults.supports(Capability::Book));
    assert!(!defaults.supports(Capability::Candles));

    let ticker_only = KrakenWs::new()
        .with_channels(WsChannels::empty().with(WsChannel::Ticker))
        .capabilities();
    assert!(!ticker_only.book);
    assert!(!ticker_only.trades);
    assert!(ticker_only.streaming);
}

#[tokio::test]
async fn without_a_rest_adapter_history_and_snapshots_report_the_missing_capability() {
    let ws = KrakenWs::with_url("ws://127.0.0.1:9");

    let error = ws
        .backfill(&BackfillRequest::new(
            "BTC/USD",
            Timeframe::H1,
            instant(BAR_START_MS),
            instant(LAST_CLOSED_BAR_MS),
        ))
        .await
        .expect_err("the WebSocket streams no history");
    assert!(matches!(
        error,
        DataError::UnsupportedCapability {
            capability: Capability::Candles
        }
    ));

    let error = ws
        .snapshot_book("BTC/USD", 5)
        .await
        .expect_err("no REST adapter, no snapshots");
    assert!(matches!(
        error,
        DataError::UnsupportedCapability {
            capability: Capability::Book
        }
    ));

    let error = ws
        .snapshot_book("BTC/USD", 0)
        .await
        .expect_err("depth zero is invalid even without a REST adapter");
    assert!(matches!(
        error,
        DataError::InvalidRequest { field: "depth", .. }
    ));
}

#[tokio::test]
async fn with_a_rest_adapter_history_and_snapshots_delegate() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/0/public/Depth"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(REST_DEPTH, "application/json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/0/public/OHLC"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(REST_OHLC, "application/json"))
        .mount(&server)
        .await;

    let rest = KrakenRest::with_base_url(server.uri())
        .expect("client builds")
        .with_clock(Arc::new(SimClock::fixed(instant(REST_NOW_MS))));
    let ws = KrakenWs::with_url("ws://127.0.0.1:9").with_rest(Arc::new(rest));

    let book = ws
        .snapshot_book("BTC/USD", 5)
        .await
        .expect("snapshot_book delegates to REST");
    assert_eq!(book.bid_depth(), 5);
    assert_eq!(book.ask_depth(), 5);
    assert_eq!(book.best_bid(), Some(price("42557.80000")));
    assert_eq!(book.best_ask(), Some(price("42558.20000")));

    let bars = ws
        .backfill(&BackfillRequest::new(
            "BTC/USD",
            Timeframe::H1,
            instant(BAR_START_MS),
            instant(REST_NOW_MS),
        ))
        .await
        .expect("backfill delegates to REST");
    assert_eq!(bars.len(), 335, "the forming bar is dropped");
    assert_eq!(
        bars.last().expect("a closed bar").open_time,
        instant(LAST_CLOSED_BAR_MS)
    );
    assert!(bars.iter().all(|bar| bar.is_closed(instant(REST_NOW_MS))));

    let capabilities = ws.capabilities();
    assert!(capabilities.streaming);
    assert!(capabilities.book);
    assert!(capabilities.trades);
    assert!(
        !capabilities.candles,
        "the WebSocket itself serves no candles"
    );
}

// ---------------------------------------------------------------------------
// Local-server connection tests (no external network)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn local_server_asserts_the_subscribe_frames_forwards_a_ticker_and_exits_on_shutdown() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let frames = read_frames(&mut socket, 3).await;
        socket
            .send(Message::text(TICKER_SNAPSHOT))
            .await
            .expect("send the recorded ticker snapshot");
        let closed = drain_until_close(&mut socket).await;
        (frames, closed)
    });

    let ws = KrakenWs::with_url(url)
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))))
        .with_heartbeat_timeout(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(8);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&strings(&["BTC/USD"]), sink, shutdown_rx)
            .await
    });

    let event = timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("an event arrived within 5 s")
        .expect("the sink is open");
    let MarketEvent::Tick(tick) = event else {
        panic!("expected a tick, got {event:?}");
    };
    assert_eq!(tick.bid, Some(price("42801.8")));
    assert_eq!(tick.ask, Some(price("42801.9")));
    assert_eq!(tick.venue_time, Some(instant(TICKER_TIME_MS)));

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned within 5 s")
        .expect("the subscribe task did not panic");
    assert!(result.is_ok(), "a shutdown is a clean exit: {result:?}");
    assert!(
        drained_close(&mut events).await,
        "the sink is closed after subscribe returns"
    );

    let (frames, _closed) = join_server(server).await;
    assert_eq!(
        frames,
        vec![
            r#"{"method":"subscribe","params":{"channel":"ticker","symbol":["BTC/USD"],"event_trigger":"trades","snapshot":true}}"#.to_owned(),
            r#"{"method":"subscribe","params":{"channel":"book","symbol":["BTC/USD"],"depth":10,"snapshot":true}}"#.to_owned(),
            r#"{"method":"subscribe","params":{"channel":"trade","symbol":["BTC/USD"],"snapshot":false}}"#.to_owned(),
        ],
        "the adapter must send the documented payloads byte for byte"
    );
}

#[tokio::test]
async fn one_frame_per_channel_carries_every_symbol() {
    let (listener, url) = local_listener().await;
    let (frames_tx, frames_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let frames = read_frames(&mut socket, 3).await;
        let _ = frames_tx.send(());
        let _ = drain_until_close(&mut socket).await;
        frames
    });

    let ws = KrakenWs::with_url(url)
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))))
        .with_heartbeat_timeout(Duration::ZERO);
    let (sink, _events) = mpsc::channel(4);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&strings(&["BTC/USD", "ETH/USD"]), sink, shutdown_rx)
            .await
    });

    timeout(Duration::from_secs(5), frames_rx)
        .await
        .expect("the subscribe frames arrived within 5 s")
        .expect("the server signalled");
    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned")
        .expect("no panic");
    assert!(result.is_ok());

    let frames = join_server(server).await;
    assert_eq!(
        frames,
        vec![
            r#"{"method":"subscribe","params":{"channel":"ticker","symbol":["BTC/USD","ETH/USD"],"event_trigger":"trades","snapshot":true}}"#.to_owned(),
            r#"{"method":"subscribe","params":{"channel":"book","symbol":["BTC/USD","ETH/USD"],"depth":10,"snapshot":true}}"#.to_owned(),
            r#"{"method":"subscribe","params":{"channel":"trade","symbol":["BTC/USD","ETH/USD"],"snapshot":false}}"#.to_owned(),
        ]
    );
}

#[tokio::test]
async fn a_custom_book_depth_is_sent_in_the_subscribe_frame() {
    let (listener, url) = local_listener().await;
    let (frames_tx, frames_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let frames = read_frames(&mut socket, 1).await;
        let _ = frames_tx.send(());
        let _ = drain_until_close(&mut socket).await;
        frames
    });

    let ws = KrakenWs::with_url(url)
        .with_channels(WsChannels::empty().with(WsChannel::Book { depth: 25 }))
        .with_heartbeat_timeout(Duration::ZERO);
    let (sink, _events) = mpsc::channel(4);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&strings(&["BTC/USD"]), sink, shutdown_rx)
            .await
    });

    timeout(Duration::from_secs(5), frames_rx)
        .await
        .expect("the subscribe frame arrived within 5 s")
        .expect("the server signalled");
    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned")
        .expect("no panic");
    assert!(result.is_ok());

    let frames = join_server(server).await;
    assert_eq!(
        frames,
        vec![
            r#"{"method":"subscribe","params":{"channel":"book","symbol":["BTC/USD"],"depth":25,"snapshot":true}}"#
                .to_owned()
        ]
    );
}

#[tokio::test]
async fn reconnects_with_backoff_and_resubscribes_after_the_socket_drops() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let mut connections: Vec<Vec<String>> = Vec::new();

        // First connection: read the subscribe frames, then close the socket.
        {
            let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
                .await
                .expect("first connection within 10 s")
                .expect("accept 1");
            let mut socket = accept_async(stream).await.expect("server handshake 1");
            connections.push(read_frames(&mut socket, 3).await);
            socket
                .close(None)
                .await
                .expect("server closes the first socket");
        }

        // Second connection: the client must resubscribe, then get a frame.
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("second connection within 10 s")
            .expect("accept 2");
        let mut socket = accept_async(stream).await.expect("server handshake 2");
        connections.push(read_frames(&mut socket, 3).await);
        socket
            .send(Message::text(TICKER_SNAPSHOT))
            .await
            .expect("send the recorded ticker snapshot");
        let _ = drain_until_close(&mut socket).await;
        connections
    });

    let policy = ReconnectPolicy::new(Duration::from_millis(5), Duration::from_millis(20), 0.0);
    let ws = KrakenWs::with_url(url)
        .with_reconnect_policy(policy)
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))))
        .with_heartbeat_timeout(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(8);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&strings(&["BTC/USD"]), sink, shutdown_rx)
            .await
    });

    let event = timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("the second connection delivered within 10 s")
        .expect("the sink is open");
    let MarketEvent::Tick(tick) = event else {
        panic!("expected a tick, got {event:?}");
    };
    assert_eq!(tick.last, Some(price("42801.9")));

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned")
        .expect("no panic");
    assert!(result.is_ok());

    let connections = join_server(server).await;
    assert_eq!(connections.len(), 2, "the adapter reconnected once");
    assert_eq!(
        connections[0], connections[1],
        "a reconnect must resend the same subscriptions; the venue does not restore them"
    );
}

#[tokio::test]
async fn heartbeat_only_sessions_escalate_the_backoff_instead_of_hot_looping() {
    // A venue that accepts, heartbeats, and dies must not be retried every base
    // delay: only published market data resets the backoff.
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(1_200);
        let mut connections = 0_usize;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let Ok(Ok((stream, _))) = timeout(remaining, listener.accept()).await else {
                break;
            };
            let Ok(mut socket) = accept_async(stream).await else {
                break;
            };
            let _ = read_frames(&mut socket, 1).await;
            let _ = socket.send(Message::text(HEARTBEAT)).await;
            let _ = socket.close(None).await;
            connections += 1;
        }
        connections
    });

    let policy = ReconnectPolicy::new(Duration::from_millis(100), Duration::from_secs(10), 0.0);
    let ws = KrakenWs::with_url(url)
        .with_channels(WsChannels::empty().with(WsChannel::Ticker))
        .with_reconnect_policy(policy)
        .with_heartbeat_timeout(Duration::ZERO);
    let (sink, _events) = mpsc::channel(8);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&strings(&["BTC/USD"]), sink, shutdown_rx)
            .await
    });

    let connections = join_server(server).await;
    assert!(
        connections <= 6,
        "{connections} reconnect attempts in 1.2 s: a heartbeat-only session reset the backoff"
    );
    assert!(
        connections >= 2,
        "the adapter must keep retrying; only {connections} connections happened"
    );

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned")
        .expect("no panic");
    assert!(result.is_ok());
}

#[tokio::test]
async fn reconnects_when_the_venue_goes_silent_past_the_heartbeat_deadline() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let mut connections: Vec<Vec<String>> = Vec::new();

        // First connection: subscribe, then stay silent until the client gives
        // up. The heartbeat deadline is the only thing that can end it.
        {
            let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
                .await
                .expect("first connection within 10 s")
                .expect("accept 1");
            let mut socket = accept_async(stream).await.expect("server handshake 1");
            connections.push(read_frames(&mut socket, 3).await);
            let _ = timeout(Duration::from_secs(5), drain_until_close(&mut socket)).await;
        }

        // Second connection: the client must resubscribe and accept data again.
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("second connection within 10 s")
            .expect("accept 2");
        let mut socket = accept_async(stream).await.expect("server handshake 2");
        connections.push(read_frames(&mut socket, 3).await);
        socket
            .send(Message::text(TICKER_SNAPSHOT))
            .await
            .expect("send the recorded ticker snapshot");
        let _ = drain_until_close(&mut socket).await;
        connections
    });

    let policy = ReconnectPolicy::new(Duration::from_millis(5), Duration::from_millis(20), 0.0);
    let ws = KrakenWs::with_url(url)
        .with_reconnect_policy(policy)
        .with_heartbeat_timeout(Duration::from_millis(150))
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))));
    let (sink, mut events) = mpsc::channel(8);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&strings(&["BTC/USD"]), sink, shutdown_rx)
            .await
    });

    let event = timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("the connection after the timeout delivered within 10 s")
        .expect("the sink is open");
    assert!(matches!(event, MarketEvent::Tick(_)));

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned")
        .expect("no panic");
    assert!(result.is_ok());

    let connections = join_server(server).await;
    assert_eq!(
        connections.len(),
        2,
        "a silent socket must be detected by the deadline, not by a read error"
    );
    assert_eq!(connections[0], connections[1]);
}

#[tokio::test]
async fn heartbeats_reset_the_deadline_without_reconnecting() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let frames = read_frames(&mut socket, 3).await;

        // 8 x 60 ms = 480 ms of heartbeats, past the 400 ms deadline. The ticker
        // is only sent at the end, so it can only arrive if every silence window
        // was shorter than the deadline.
        for _ in 0..8 {
            socket
                .send(Message::text(HEARTBEAT))
                .await
                .expect("send a heartbeat");
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        socket
            .send(Message::text(TICKER_SNAPSHOT))
            .await
            .expect("send the recorded ticker snapshot");
        let _ = drain_until_close(&mut socket).await;
        frames
    });

    let ws = KrakenWs::with_url(url)
        .with_heartbeat_timeout(Duration::from_millis(400))
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))));
    let (sink, mut events) = mpsc::channel(8);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&strings(&["BTC/USD"]), sink, shutdown_rx)
            .await
    });

    let event = timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("the delayed ticker arrived within 10 s")
        .expect("the sink is open");
    let MarketEvent::Tick(tick) = event else {
        panic!("expected a tick, got {event:?}");
    };
    assert_eq!(tick.bid, Some(price("42801.8")));

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned")
        .expect("no panic");
    assert!(result.is_ok());

    let frames = join_server(server).await;
    assert_eq!(frames.len(), 3, "no reconnect happened");
}

#[tokio::test]
async fn resubscribes_the_book_when_a_checksum_fails_mid_stream() {
    let (listener, url) = local_listener().await;
    let corrupted = BOOK_UPDATE_1.replace("3469881475", "3469881474");
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let frames = read_frames(&mut socket, 3).await;
        socket
            .send(Message::text(BOOK_SNAPSHOT))
            .await
            .expect("send the recorded snapshot");
        socket
            .send(Message::text(corrupted))
            .await
            .expect("send a corrupted update");

        // The adapter must unsubscribe and resubscribe the book channel.
        let follow_up = read_frames(&mut socket, 2).await;
        socket
            .send(Message::text(BOOK_SNAPSHOT))
            .await
            .expect("send a fresh snapshot");
        let _ = drain_until_close(&mut socket).await;
        (frames, follow_up)
    });

    let ws = KrakenWs::with_url(url)
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))))
        .with_heartbeat_timeout(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(8);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&strings(&["BTC/USD"]), sink, shutdown_rx)
            .await
    });

    let first = timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("the snapshot arrived within 5 s")
        .expect("the sink is open");
    assert!(matches!(first, MarketEvent::BookSnapshot(_)));

    // Nothing from the corrupted update: the next event is the fresh snapshot.
    let second = timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("the resubscribed snapshot arrived within 5 s")
        .expect("the sink is open");
    let MarketEvent::BookSnapshot(book) = second else {
        panic!("a checksum failure must not emit a delta, got {second:?}");
    };
    assert_eq!(book.best_bid(), Some(price("42801.8")));

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned")
        .expect("no panic");
    assert!(result.is_ok());

    let (frames, follow_up) = join_server(server).await;
    assert_eq!(frames.len(), 3);
    assert_eq!(
        follow_up,
        vec![
            r#"{"method":"unsubscribe","params":{"channel":"book","symbol":["BTC/USD"]}}"#.to_owned(),
            r#"{"method":"subscribe","params":{"channel":"book","symbol":["BTC/USD"],"depth":10,"snapshot":true}}"#.to_owned(),
        ],
        "a checksum failure must force a fresh snapshot, not a silent gap"
    );
}

#[tokio::test]
async fn subscribe_validates_before_connecting_and_reports_a_tripped_shutdown() {
    // Port 9 (discard) is never reachable here: an attempt would surface as a
    // venue error instead of the expected invalid request.
    let ws = KrakenWs::with_url("ws://127.0.0.1:9");
    let (sink, _events) = mpsc::channel(1);

    let (_shutdown_tx, shutdown) = watch::channel(false);
    let error = ws
        .subscribe(&strings(&["BTCUSD"]), sink.clone(), shutdown)
        .await
        .expect_err("an unmapped symbol is rejected");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbol",
            ..
        }
    ));

    let (_shutdown_tx, shutdown) = watch::channel(false);
    let error = ws
        .subscribe(&[], sink.clone(), shutdown)
        .await
        .expect_err("an empty symbol list is rejected");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbols",
            ..
        }
    ));

    let (_shutdown_tx, shutdown) = watch::channel(false);
    let error = ws
        .subscribe(&strings(&["BTC/USD", "  "]), sink.clone(), shutdown)
        .await
        .expect_err("a blank symbol is rejected");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbols",
            ..
        }
    ));

    let (_shutdown_tx, shutdown) = watch::channel(false);
    let error = KrakenWs::with_url("ws://127.0.0.1:9")
        .with_channels(WsChannels::empty())
        .subscribe(&strings(&["BTC/USD"]), sink.clone(), shutdown)
        .await
        .expect_err("no channels is a configuration error");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "channels",
            ..
        }
    ));

    let (_shutdown_tx, shutdown) = watch::channel(false);
    let error = KrakenWs::with_url("ws://127.0.0.1:9")
        .with_channels(WsChannels::empty().with(WsChannel::Book { depth: 7 }))
        .subscribe(&strings(&["BTC/USD"]), sink.clone(), shutdown)
        .await
        .expect_err("an unsupported depth is rejected before connecting");
    assert!(matches!(
        error,
        DataError::InvalidRequest { field: "depth", .. }
    ));

    let (_shutdown_tx, shutdown) = watch::channel(true);
    let error = ws
        .subscribe(&strings(&["BTC/USD"]), sink, shutdown)
        .await
        .expect_err("a tripped shutdown is refused");
    assert!(matches!(error, DataError::Shutdown));
}

#[tokio::test]
async fn subscribe_reports_shutdown_when_the_receiver_is_already_gone() {
    let ws = KrakenWs::with_url("ws://127.0.0.1:9");
    let (sink, events) = mpsc::channel(1);
    drop(events);
    let (_shutdown_tx, shutdown) = watch::channel(false);

    let error = timeout(
        Duration::from_secs(5),
        ws.subscribe(&strings(&["BTC/USD"]), sink, shutdown),
    )
    .await
    .expect("subscribe returned within 5 s")
    .expect_err("a dropped receiver is refused");
    assert!(matches!(error, DataError::Shutdown));
}

#[tokio::test]
async fn subscribe_exits_cleanly_when_the_receiver_is_dropped_mid_stream() {
    let (listener, url) = local_listener().await;
    let (frame_seen_tx, frame_seen_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let frames = read_frames(&mut socket, 3).await;
        let _ = frame_seen_tx.send(());
        let _ = drain_until_close(&mut socket).await;
        frames
    });

    let ws = KrakenWs::with_url(url).with_heartbeat_timeout(Duration::ZERO);
    let (sink, events) = mpsc::channel(1);
    let (_shutdown_tx, shutdown) = watch::channel(false);
    let task =
        tokio::spawn(async move { ws.subscribe(&strings(&["BTC/USD"]), sink, shutdown).await });

    timeout(Duration::from_secs(5), frame_seen_rx)
        .await
        .expect("the subscriptions were sent within 5 s")
        .expect("the server signalled");
    drop(events);

    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned within 5 s")
        .expect("no panic");
    assert!(
        result.is_ok(),
        "a dropped receiver is a clean exit: {result:?}"
    );
    let _ = join_server(server).await;
}

// ---------------------------------------------------------------------------
// Optional live smoke test
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "opens a socket to the public Kraken production WebSocket"]
async fn live_smoke_streams_one_tick_from_the_public_endpoint() {
    let ws = KrakenWs::new().with_channels(WsChannels::empty().with(WsChannel::Ticker));
    let (sink, mut events) = mpsc::channel(16);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&strings(&["BTC/USD"]), sink, shutdown_rx)
            .await
    });

    let event = timeout(Duration::from_secs(30), events.recv())
        .await
        .expect("a tick arrived within 30 s")
        .expect("the sink is open");
    let MarketEvent::Tick(tick) = event else {
        panic!("expected a tick, got {event:?}");
    };
    assert_eq!(tick.symbol, "BTC/USD");
    assert!(tick.bid.is_some() || tick.ask.is_some());

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(10), task)
        .await
        .expect("subscribe returned")
        .expect("no panic");
    assert!(result.is_ok());
}

/// The fixture set is documented as `ticker`, `book`, `trade`, heartbeat, and
/// acknowledgement frames; a recorded frame must never be edited into a shape the
/// venue does not send.
#[test]
fn fixtures_are_the_documented_channels() {
    for (frame, channel) in [
        (TICKER_SNAPSHOT, "ticker"),
        (TICKER_UPDATE, "ticker"),
        (TRADE_UPDATE, "trade"),
        (TRADE_SELL, "trade"),
        (BOOK_SNAPSHOT, "book"),
        (BOOK_UPDATE_1, "book"),
        (BOOK_UPDATE_2, "book"),
        (BOOK_UPDATE_3, "book"),
        (BOOK_UPDATE_4, "book"),
    ] {
        let value: serde_json::Value = serde_json::from_str(frame).expect("fixture is JSON");
        assert_eq!(value["channel"], json!(channel));
        assert_eq!(value["data"][0]["symbol"], json!("BTC/USD"));
    }
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(HEARTBEAT).expect("heartbeat is JSON"),
        json!({"channel": "heartbeat"})
    );
}
