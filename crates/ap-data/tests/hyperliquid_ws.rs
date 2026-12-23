//! Recorded-fixture and local-server tests for the Hyperliquid WebSocket adapter.
//!
//! No test here touches the exchange: the fixtures are messages recorded from the
//! public endpoint (see `fixtures/hyperliquid_ws/README.md`), and the connection
//! tests run against a local `tokio::net::TcpListener` that speaks the same
//! framing with `accept_async`. One `#[ignore]`d smoke test can be run on demand
//! against `wss://api.hyperliquid.xyz/ws`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreadable_literal,
    clippy::too_many_lines
)]

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use ap_core::enums::{OrderSide, ProviderId, Timeframe};
use ap_core::{Clock, Price, Qty, SimClock};
use ap_data::hyperliquid::rest::HyperliquidRest;
use ap_data::hyperliquid::ws::{
    Backoff, HYPERLIQUID_WS_MAINNET, HYPERLIQUID_WS_TESTNET, HyperliquidWs,
    MAX_FAST_ASSET_CTXS_BYTES, ReconnectPolicy, WsChannel, WsChannels, WsMessageParser,
};
use ap_data::{
    BackfillRequest, BookSnapshot, Capability, DataError, MarketDataSource, MarketEvent,
};
use flate2::Compression;
use flate2::write::DeflateEncoder;
use futures::{SinkExt, StreamExt};
use jiff::Timestamp;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Recorded `allMids` message: one envelope, 1435 mids, captured 22:56 UTC.
const ALL_MIDS_FIXTURE: &str = include_str!("fixtures/hyperliquid_ws/all_mids.json");

/// Recorded first `fastAssetCtxs` push: every coin's mark and mid (2206 coins).
const FAST_SNAPSHOT_FIXTURE: &str =
    include_str!("fixtures/hyperliquid_ws/fast_asset_ctxs_snapshot.json");

/// Recorded next `fastAssetCtxs` push: only the 150 coins that changed.
const FAST_DIFF_FIXTURE: &str = include_str!("fixtures/hyperliquid_ws/fast_asset_ctxs_diff.json");

/// Recorded `trades` message for BTC: 30 prints in one envelope.
const TRADES_FIXTURE: &str = include_str!("fixtures/hyperliquid_ws/trades_btc.json");

/// Recorded `l2Book` message for BTC: 20 levels per side.
const BOOK_FIXTURE: &str = include_str!("fixtures/hyperliquid_ws/l2_book_btc.json");

/// Recorded `l2` and `l2Book` messages for ATOM, one frame a line: an image, 33
/// changes and 4 full books in 40 seconds.
const L2_SESSION: &str = include_str!("fixtures/hyperliquid_ws/l2_session_atom.jsonl");

/// Recorded `candle` message for BTC 1h: the bar that was forming at capture.
const CANDLE_FIXTURE: &str = include_str!("fixtures/hyperliquid_ws/candle_btc_1h.json");

/// Recorded REST `POST /info {"type":"l2Book","coin":"BTC"}` response.
const REST_BOOK_FIXTURE: &str = include_str!("fixtures/hyperliquid_rest/l2_book_btc.json");

/// Recorded REST `candleSnapshot` response for BTC 1h.
const REST_CANDLE_FIXTURE: &str =
    include_str!("fixtures/hyperliquid_rest/candle_snapshot_btc_1h.json");

/// `received_at` used wherever the exact instant is irrelevant.
const CLOCK_MS: i64 = 1_796_511_400_000;

/// `l2Book.time` of the recorded book message.
const BOOK_TIME_MS: i64 = 1_796_511_390_275;

/// `l2Book.time` of the recorded REST book response.
const REST_BOOK_TIME_MS: i64 = 1_796_510_597_049;

/// Open time of the recorded 1h candle.
const CANDLE_OPEN_MS: i64 = 1_796_508_000_000;

/// Close time of the recorded 1h candle (`t + 1h`).
const CANDLE_CLOSE_MS: i64 = 1_796_511_600_000;

/// `startTime` of the recorded REST candle request.
const CANDLE_START_MS: i64 = 1_795_905_686_000;

/// `endTime` of the recorded REST candle request.
const CANDLE_END_MS: i64 = 1_796_510_486_000;

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("fixture instant is representable")
}

fn price(text: &str) -> Price {
    Price::try_from(text).expect("fixture price is valid")
}

fn qty(text: &str) -> Qty {
    Qty::try_from(text).expect("fixture quantity is valid")
}

/// A parser with a frozen clock, the seam every parse test uses.
fn parser_at(symbols: &[&str], channels: &WsChannels, now_ms: i64) -> WsMessageParser {
    let symbols: Vec<String> = symbols.iter().map(|symbol| (*symbol).to_owned()).collect();
    let clock: Arc<dyn Clock> = Arc::new(SimClock::fixed(instant(now_ms)));
    WsMessageParser::new(&symbols, channels, clock).expect("test symbols and channels are valid")
}

/// A parser requesting BTC/USD only, on the default channels.
fn btc_parser(now_ms: i64) -> WsMessageParser {
    parser_at(&["BTC/USD"], &WsChannels::defaults(), now_ms)
}

/// Wraps a JSON body the way the venue sends `fastAssetCtxs`: raw deflate,
/// then standard padded base64, as the envelope's `data` string.
fn fast_asset_ctxs_message(body: &[u8]) -> String {
    json!({ "channel": "fastAssetCtxs", "data": base64_standard(&deflate_raw(body)) }).to_string()
}

/// Raw deflate (no zlib or gzip header), as the venue compresses the payload.
fn deflate_raw(body: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(body).expect("deflate into memory");
    encoder.finish().expect("finish the deflate stream")
}

/// RFC 4648 base64 with the standard alphabet and `=` padding (test helper).
fn base64_standard(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = chunk.iter().enumerate().fold(0_u32, |acc, (i, byte)| {
            acc | (u32::from(*byte) << (16 - 8 * i))
        });
        for slot in 0..4 {
            if slot <= chunk.len() {
                let index = (group >> (18 - 6 * slot)) & 63;
                out.push(char::from(ALPHABET[index as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A `trades` message with one print, in the shape of the recorded ones.
fn trades_message(coin: &str, px: &str, time_ms: i64, tid: u64) -> String {
    format!(
        r#"{{"channel":"trades","data":[{{"coin":"{coin}","side":"A","px":"{px}","sz":"0.5","time":{time_ms},"hash":"0x{tid:x}","tid":{tid},"users":["0x0","0x0"]}}]}}"#
    )
}

/// The recorded book message with `data.time` replaced, as a full envelope.
fn book_message_at(time_ms: i64) -> String {
    let mut value: Value = serde_json::from_str(BOOK_FIXTURE).expect("book fixture is JSON");
    value["data"]["time"] = json!(time_ms);
    value.to_string()
}

/// The recorded candle message with `data.t`/`data.T`/`data.c` replaced.
fn candle_message_at(open_ms: i64, close: &str) -> String {
    let mut value: Value = serde_json::from_str(CANDLE_FIXTURE).expect("candle fixture is JSON");
    value["data"]["t"] = json!(open_ms);
    value["data"]["T"] = json!(open_ms + 3_599_999);
    value["data"]["c"] = json!(close);
    value.to_string()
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

/// Waits for a protocol-level pong and reports whether its payload matched.
async fn read_pong<S>(socket: &mut S, expected: &[u8]) -> bool
where
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    while let Some(message) = socket.next().await {
        match message {
            Ok(Message::Pong(payload)) => return payload.as_ref() == expected,
            Ok(Message::Close(_)) | Err(_) => return false,
            Ok(_) => {}
        }
    }
    false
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
    timeout(Duration::from_secs(10), handle)
        .await
        .expect("the server task finished within 10 s")
        .expect("the server task did not panic")
}

// ---------------------------------------------------------------------------
// Recorded message parsing
// ---------------------------------------------------------------------------

#[test]
fn parses_recorded_all_mids_into_ticks_for_requested_coins_only() {
    let parser = parser_at(&["BTC/USD", "ETH/USD"], &WsChannels::defaults(), CLOCK_MS);
    let events = parser.parse(ALL_MIDS_FIXTURE).expect("recorded allMids");

    assert_eq!(events.len(), 2, "one tick per requested coin, nothing else");

    let MarketEvent::Tick(btc) = &events[0] else {
        panic!("expected a tick, got {:?}", events[0]);
    };
    assert_eq!(btc.symbol, "BTC/USD");
    assert_eq!(btc.venue, ProviderId::Hyperliquid);
    assert_eq!(btc.last, Some(price("43150.0")));
    assert_eq!(btc.bid, None, "allMids carries no bid");
    assert_eq!(btc.ask, None, "allMids carries no ask");
    assert_eq!(btc.bid_qty, None);
    assert_eq!(btc.ask_qty, None);
    assert_eq!(
        btc.venue_time, None,
        "allMids has no venue timestamp; inventing one would be a lie"
    );
    assert_eq!(btc.received_at, instant(CLOCK_MS));
    assert_eq!(btc.sequence, None);

    let MarketEvent::Tick(eth) = &events[1] else {
        panic!("expected a tick, got {:?}", events[1]);
    };
    assert_eq!(eth.symbol, "ETH/USD");
    assert_eq!(eth.last, Some(price("1325.15")));

    // The same payload carries SOL and 1400+ spot/builder coins; none leak.
    for event in &events {
        let MarketEvent::Tick(tick) = event else {
            panic!("only ticks are produced by allMids");
        };
        assert!(
            tick.symbol == "BTC/USD" || tick.symbol == "ETH/USD",
            "an unrequested coin was published: {}",
            tick.symbol
        );
    }
}

#[test]
fn all_mids_ignores_unrequested_coins_even_when_their_values_are_malformed() {
    let parser = btc_parser(CLOCK_MS);
    let message =
        r#"{"channel":"allMids","data":{"mids":{"BTC":"43150.0","ETH":123,"WEIRD":null}}}"#;

    let events = parser
        .parse(message)
        .expect("unrequested values are never parsed");
    assert_eq!(events.len(), 1);

    let error = parser_at(&["BTC/USD", "ETH/USD"], &WsChannels::defaults(), CLOCK_MS)
        .parse(message)
        .expect_err("a malformed mids value for a requested coin fails closed");
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(error.to_string().contains("ETH"));
}

#[test]
fn all_mids_treats_a_null_mid_as_no_quote_and_a_missing_mids_object_as_protocol() {
    let parser = btc_parser(CLOCK_MS);
    let events = parser
        .parse(r#"{"channel":"allMids","data":{"mids":{"BTC":null}}}"#)
        .expect("a null mid is no quote, not an error");
    assert!(events.is_empty());

    let error = parser
        .parse(r#"{"channel":"allMids","data":{}}"#)
        .expect_err("a missing mids object is a wire-contract violation");
    assert!(matches!(error, DataError::Protocol { .. }));
}

#[test]
fn fast_asset_ctxs_snapshot_yields_one_mid_tick_per_requested_coin() {
    let channels = WsChannels::empty().with(WsChannel::FastAssetCtxs);
    let parser = parser_at(&["BTC/USD", "ETH/USD"], &channels, CLOCK_MS);
    let events = parser
        .parse(FAST_SNAPSHOT_FIXTURE)
        .expect("recorded fastAssetCtxs snapshot");

    assert_eq!(events.len(), 2, "one tick per requested coin out of 2206");

    let MarketEvent::Tick(btc) = &events[0] else {
        panic!("expected a tick, got {:?}", events[0]);
    };
    assert_eq!(btc.symbol, "BTC/USD");
    assert_eq!(btc.venue, ProviderId::Hyperliquid);
    assert_eq!(
        btc.last,
        Some(price("44694.5")),
        "the mid is published, never the 44701.0 mark"
    );
    assert_eq!(btc.bid, None, "fastAssetCtxs carries no bid");
    assert_eq!(btc.ask, None, "fastAssetCtxs carries no ask");
    assert_eq!(btc.bid_qty, None);
    assert_eq!(btc.ask_qty, None);
    assert_eq!(
        btc.venue_time, None,
        "fastAssetCtxs has no venue timestamp; inventing one would be a lie"
    );
    assert_eq!(btc.received_at, instant(CLOCK_MS));
    assert_eq!(btc.sequence, None);

    let MarketEvent::Tick(eth) = &events[1] else {
        panic!("expected a tick, got {:?}", events[1]);
    };
    assert_eq!(eth.symbol, "ETH/USD");
    assert_eq!(eth.last, Some(price("1403.85")));
}

#[test]
fn fast_asset_ctxs_diff_publishes_only_requested_coins_whose_mid_changed() {
    let parser = parser_at(
        &["BTC/USD", "ETH/USD", "DOGE/USD"],
        &WsChannels::defaults(),
        CLOCK_MS,
    );
    let events = parser
        .parse(FAST_DIFF_FIXTURE)
        .expect("recorded fastAssetCtxs diff");

    // BTC and ETH did not move in this push, so the venue left them out: no
    // tick, and certainly no repeat of an old price stamped as new.
    assert_eq!(events.len(), 1, "only DOGE changed: {events:?}");
    let MarketEvent::Tick(doge) = &events[0] else {
        panic!("expected a tick, got {:?}", events[0]);
    };
    assert_eq!(doge.symbol, "DOGE/USD");
    assert_eq!(doge.last, Some(price("0.04447")));
}

#[test]
fn fast_asset_ctx_without_a_mid_is_no_quote() {
    let channels = WsChannels::empty().with(WsChannel::FastAssetCtxs);
    let parser = parser_at(&["BTC/USD", "ETH/USD"], &channels, CLOCK_MS);
    let message = fast_asset_ctxs_message(
        br#"{"BTC":{"markPx":"44700.0"},"ETH":{"markPx":"1403.9","midPx":null}}"#,
    );

    let events = parser
        .parse(&message)
        .expect("a mark-only or null-mid entry is not an error");
    assert!(
        events.is_empty(),
        "a mark is not a mid, and a null mid is no quote: {events:?}"
    );
}

#[test]
fn fast_asset_ctxs_fails_closed_on_malformed_payloads() {
    let parser = btc_parser(CLOCK_MS);
    let cases = [
        (
            "data is not a string",
            r#"{"channel":"fastAssetCtxs","data":{"BTC":{"midPx":"1"}}}"#.to_owned(),
        ),
        (
            "data is not base64",
            r#"{"channel":"fastAssetCtxs","data":"not base64!"}"#.to_owned(),
        ),
        (
            "a byte outside the base64 alphabet",
            r#"{"channel":"fastAssetCtxs","data":"Zm9!"}"#.to_owned(),
        ),
        (
            "base64 padding before the last group",
            r#"{"channel":"fastAssetCtxs","data":"Zg==Zm8="}"#.to_owned(),
        ),
        (
            "three base64 padding bytes",
            r#"{"channel":"fastAssetCtxs","data":"Z==="}"#.to_owned(),
        ),
        (
            "base64 that is not raw deflate",
            r#"{"channel":"fastAssetCtxs","data":"////"}"#.to_owned(),
        ),
        (
            "deflate that is not a JSON object",
            fast_asset_ctxs_message(b"[1,2,3]"),
        ),
        (
            "a requested entry that is not an object",
            fast_asset_ctxs_message(br#"{"BTC":"43150.0"}"#),
        ),
        (
            "a requested mid that is a number",
            fast_asset_ctxs_message(br#"{"BTC":{"midPx":43150.0}}"#),
        ),
        (
            "a requested mid that is zero",
            fast_asset_ctxs_message(br#"{"BTC":{"midPx":"0"}}"#),
        ),
    ];
    for (why, message) in cases {
        let error = parser
            .parse(&message)
            .expect_err(&format!("{why} must fail closed"));
        assert!(
            matches!(error, DataError::Protocol { .. }),
            "{why}: {error}"
        );
        assert!(
            error.to_string().contains("fastAssetCtxs"),
            "{why}: {error}"
        );
    }

    // An unrequested coin's value is never parsed, however malformed.
    let events = parser
        .parse(&fast_asset_ctxs_message(
            br#"{"BTC":{"midPx":"43150.0"},"ETH":{"midPx":5},"WEIRD":[]}"#,
        ))
        .expect("unrequested values are never parsed");
    assert_eq!(events.len(), 1);
}

#[test]
fn fast_asset_ctxs_decodes_every_base64_tail_shape() {
    let parser = btc_parser(CLOCK_MS);
    let mut tails = std::collections::BTreeSet::new();
    // An unrequested coin with a growing, poorly compressible value walks the
    // compressed length through all three remainders mod 3: no padding, `=`
    // and `==`.
    for extra in 0..48_usize {
        let filler: String = (0..extra)
            .map(|i| char::from(b'!' + u8::try_from((i * 37) % 90).expect("below 90")))
            .collect();
        let body = json!({ "BTC": { "midPx": "43150.0" }, "PAD": filler }).to_string();
        tails.insert(deflate_raw(body.as_bytes()).len() % 3);

        let events = parser
            .parse(&fast_asset_ctxs_message(body.as_bytes()))
            .expect("a well-formed payload decodes whatever its padding");
        assert_eq!(events.len(), 1, "extra {extra}");
        let MarketEvent::Tick(tick) = &events[0] else {
            panic!("expected a tick, got {:?}", events[0]);
        };
        assert_eq!(tick.last, Some(price("43150.0")));
    }
    assert_eq!(
        tails.len(),
        3,
        "every padding shape was exercised: {tails:?}"
    );
}

#[test]
fn fast_asset_ctxs_refuses_a_payload_that_inflates_past_the_cap() {
    let parser = btc_parser(CLOCK_MS);
    let mut at_cap = br#"{"BTC":{"midPx":"43150.0"}}"#.to_vec();
    at_cap.resize(MAX_FAST_ASSET_CTXS_BYTES, b' ');

    let events = parser
        .parse(&fast_asset_ctxs_message(&at_cap))
        .expect("a payload of exactly the cap is accepted");
    assert_eq!(events.len(), 1);

    let mut over = at_cap;
    over.push(b' ');
    let error = parser
        .parse(&fast_asset_ctxs_message(&over))
        .expect_err("one byte past the cap fails closed instead of inflating on");
    assert!(matches!(error, DataError::Protocol { .. }), "{error}");
    assert!(error.to_string().contains("fastAssetCtxs"), "{error}");
}

#[test]
fn fast_asset_ctxs_replaces_all_mids_in_the_default_channels() {
    let defaults = WsChannels::defaults();
    assert!(defaults.contains(WsChannel::FastAssetCtxs));
    assert!(
        !defaults.contains(WsChannel::AllMids),
        "the venue is deprecating allMids (B-07)"
    );
    assert_eq!(WsChannel::FastAssetCtxs.as_str(), "fastAssetCtxs");
    assert!(
        !WsChannel::FastAssetCtxs.is_per_coin(),
        "one global subscription"
    );
    assert_eq!(WsChannel::FastAssetCtxs.timeframe(), None);
}

#[test]
fn parses_recorded_trades_keeping_the_tid_and_hash() {
    let parser = btc_parser(CLOCK_MS);
    let events = parser.parse(TRADES_FIXTURE).expect("recorded trades");

    assert_eq!(events.len(), 30, "one event per print in the envelope");

    let MarketEvent::Trade(first) = &events[0] else {
        panic!("expected a trade, got {:?}", events[0]);
    };
    assert_eq!(first.symbol, "BTC/USD");
    assert_eq!(first.venue, ProviderId::Hyperliquid);
    assert_eq!(first.price, price("43205.0"));
    assert_eq!(first.qty, qty("0.12495"));
    assert_eq!(first.side, Some(OrderSide::Sell), "venue side A is a sell");
    assert_eq!(first.venue_time, Some(instant(1_796_511_389_541)));
    assert_eq!(first.received_at, instant(CLOCK_MS));
    assert_eq!(
        first.trade_id.as_deref(),
        Some("0x9cab018ec277b1579e24044a5323ab0000e619745d7ad0294073ace1817b8b42:435882698348186"),
        "the venue hash is kept alongside the per-block tid"
    );
    assert_eq!(first.sequence, Some(435_882_698_348_186));

    let MarketEvent::Trade(last) = events.last().expect("30 trades") else {
        panic!("expected a trade");
    };
    assert_eq!(last.side, Some(OrderSide::Buy), "venue side B is a buy");
    assert_eq!(last.price, price("43200.0"));
    assert_eq!(last.qty, qty("0.01642"));

    for event in &events {
        let MarketEvent::Trade(trade) = event else {
            panic!("only trades are produced by the trades channel");
        };
        assert_eq!(trade.symbol, "BTC/USD");
        assert!(trade.qty.is_positive());
        assert!(trade.price.is_positive());
        assert!(trade.sequence.is_some());
    }
}

#[test]
fn parses_recorded_book_into_an_ordered_twenty_level_snapshot() {
    let parser = btc_parser(CLOCK_MS);
    let events = parser.parse(BOOK_FIXTURE).expect("recorded l2Book");

    assert_eq!(events.len(), 1);
    let MarketEvent::BookSnapshot(book) = &events[0] else {
        panic!("expected a book snapshot, got {:?}", events[0]);
    };
    assert_eq!(book.symbol, "BTC/USD");
    assert_eq!(book.venue, ProviderId::Hyperliquid);
    assert_eq!(book.bid_depth(), 20, "the venue sends 20 levels per side");
    assert_eq!(book.ask_depth(), 20);
    assert!(book.is_ordered());
    assert_eq!(book.best_bid(), Some(price("43199.0")));
    assert_eq!(book.best_ask(), Some(price("43200.0")));
    assert_eq!(book.venue_time, Some(instant(BOOK_TIME_MS)));
    assert_eq!(book.received_at, instant(CLOCK_MS));
    assert_eq!(book.sequence, None, "l2Book carries no sequence number");

    let best_bid = book.bids.first().expect("a bid level");
    assert_eq!(best_bid.qty, qty("0.18335"));
    assert_eq!(best_bid.orders, Some(5));
    let best_ask = book.asks.first().expect("an ask level");
    assert_eq!(best_ask.qty, qty("28.42926"));
    assert_eq!(best_ask.orders, Some(96));
}

#[test]
fn drops_a_crossed_or_one_sided_book_image() {
    let parser = btc_parser(CLOCK_MS);
    let crossed = r#"{"channel":"l2Book","data":{"coin":"BTC","time":1796511390275,"levels":[[{"px":"100.0","sz":"1.0","n":1}],[{"px":"99.0","sz":"1.0","n":1}]]}}"#;
    assert!(
        parser
            .parse(crossed)
            .expect("crossed book parses")
            .is_empty(),
        "a crossed image must not be published"
    );

    let one_sided = r#"{"channel":"l2Book","data":{"coin":"BTC","time":1796511390275,"levels":[[{"px":"100.0","sz":"1.0","n":1}],[]]}}"#;
    assert!(
        parser
            .parse(one_sided)
            .expect("one-sided book parses")
            .is_empty(),
        "an empty ask side is not a quote"
    );
}

// ---------------------------------------------------------------------------
// The book kept from `l2` changes (B-85)
// ---------------------------------------------------------------------------

/// Venue time of the image that [`l2_image`] sends.
const IMAGE_MS: i64 = 1_798_011_861_314;

/// Prices and quantities of one side, as text.
type Side<'a> = &'a [(&'a str, &'a str)];

/// The books in `events`, which hold nothing else.
fn books_in(events: Vec<MarketEvent>) -> Vec<BookSnapshot> {
    events
        .into_iter()
        .map(|event| match event {
            MarketEvent::BookSnapshot(book) => book,
            other => panic!("expected a book, got {other:?}"),
        })
        .collect()
}

/// Price and quantity of every level, bids first. A change has no order counts.
fn sides(book: &BookSnapshot) -> [Vec<(Price, Qty)>; 2] {
    [&book.bids, &book.asks].map(|side| side.iter().map(|level| (level.price, level.qty)).collect())
}

/// The same from text, to compare with.
fn levels(bids: Side, asks: Side) -> [Vec<(Price, Qty)>; 2] {
    [bids, asks].map(|side| side.iter().map(|(p, q)| (price(p), qty(q))).collect())
}

/// A full book as both channels write it.
fn full_book(time_ms: i64, bids: Side, asks: Side) -> Value {
    let [bids, asks] = [bids, asks].map(|side| {
        side.iter()
            .map(|(px, sz)| json!({ "px": px, "sz": sz, "n": 1 }))
            .collect::<Vec<_>>()
    });
    json!({ "coin": "BTC", "time": time_ms, "levels": [bids, asks] })
}

/// The first `l2` message: bids 100, 99 and 98, asks 101, 102 and 103.
fn l2_image(time_ms: i64) -> String {
    let book = full_book(
        time_ms,
        &[("100", "1"), ("99", "2"), ("98", "3")],
        &[("101", "1"), ("102", "2"), ("103", "3")],
    );
    json!({ "channel": "l2", "data": { "s": book } }).to_string()
}

/// A later `l2` message. `removed` holds positions in the book before it.
fn l2_change(time_ms: i64, removed: [&[usize]; 2], set: [Side; 2]) -> String {
    let set = set.map(|side| {
        side.iter()
            .map(|(p, s)| json!({ "p": p, "s": s }))
            .collect::<Vec<_>>()
    });
    json!({ "channel": "l2", "data": { "u": { "c": "BTC", "t": time_ms, "l": set, "r": removed } } })
        .to_string()
}

/// An `l2Book` message.
fn l2_book(time_ms: i64, bids: Side, asks: Side) -> String {
    json!({ "channel": "l2Book", "data": full_book(time_ms, bids, asks) }).to_string()
}

#[test]
fn recorded_changes_keep_the_book_the_venue_publishes_in_full() {
    let atom = || parser_at(&["ATOM/USD"], &WsChannels::defaults(), CLOCK_MS);
    let parser = atom();
    let (mut kept, mut full) = (Vec::new(), Vec::new());
    for frame in L2_SESSION.lines() {
        let books = books_in(parser.parse(frame).expect("a recorded frame"));
        if frame.starts_with(r#"{"channel":"l2Book""#) {
            // What the venue says, read without any book to compare it with.
            full.extend(books_in(atom().parse(frame).expect("a recorded l2Book")));
        } else {
            assert_eq!(books.len(), 1, "every l2 message says what the book is now");
            kept.extend(books);
        }
    }
    assert_eq!((kept.len(), full.len()), (34, 4));
    for book in &kept {
        assert_eq!(book.symbol, "ATOM/USD");
        assert!(book.is_ordered());
        assert_eq!((book.bid_depth(), book.ask_depth()), (20, 20));
    }
    for truth in &full {
        let then = kept
            .iter()
            .rfind(|book| book.venue_time <= truth.venue_time)
            .expect("the image comes first");
        assert_eq!(sides(then), sides(truth), "at {:?}", truth.venue_time);
    }
    assert_eq!(
        kept.last().expect("changes").venue_time,
        full.last().expect("full books").venue_time,
        "the session ends with a full book and the change that leads to it"
    );
}

#[test]
fn a_change_names_the_levels_it_removes_by_their_old_position() {
    let parser = btc_parser(CLOCK_MS);
    parser.parse(&l2_image(IMAGE_MS)).expect("an image");
    let change = l2_change(
        IMAGE_MS + 500,
        [&[2, 0], &[1]],
        [&[("99.5", "4"), ("99", "5")], &[("104", "9")]],
    );
    let books = books_in(parser.parse(&change).expect("a change"));
    assert_eq!(books.len(), 1);
    assert_eq!(
        sides(&books[0]),
        levels(
            &[("99.5", "4"), ("99", "5")],
            &[("101", "1"), ("103", "3"), ("104", "9")]
        )
    );
    assert_eq!(books[0].venue_time, Some(instant(IMAGE_MS + 500)));
    assert_eq!(books[0].received_at, instant(CLOCK_MS));
}

#[test]
fn a_change_that_cannot_be_right_gives_the_book_up_until_the_next_image() {
    let at = IMAGE_MS + 500;
    let bad = [
        ("no such level", l2_change(at, [&[3], &[]], [&[], &[]])),
        (
            "from the past",
            l2_change(IMAGE_MS - 1, [&[], &[]], [&[], &[]]),
        ),
        (
            "no quantity",
            l2_change(at, [&[], &[]], [&[("99", "0")], &[]]),
        ),
        ("no price", l2_change(at, [&[], &[]], [&[("-1", "1")], &[]])),
        (
            "unreadable",
            r#"{"channel":"l2","data":{"c":"not base64"}}"#.to_owned(),
        ),
    ];
    for (why, message) in bad {
        let parser = btc_parser(CLOCK_MS);
        parser.parse(&l2_image(IMAGE_MS)).expect("an image");
        let events = parser.parse(&message).unwrap_or_default();
        assert!(events.is_empty(), "{why}: {events:?}");

        let next = l2_change(at + 500, [&[], &[]], [&[("99", "7")], &[]]);
        let events = parser.parse(&next).expect("a change");
        assert!(events.is_empty(), "{why}: changes a book that is wrong");

        for message in [
            l2_image(at + 1_000),
            l2_change(at + 1_500, [&[0], &[]], [&[], &[]]),
        ] {
            let events = parser.parse(&message).expect("a good message");
            assert_eq!(books_in(events).len(), 1, "{why}: a new image starts again");
        }
    }
}

#[test]
fn a_missed_change_shows_at_the_next_full_book() {
    // Nothing in `l2` says that a message is missing. Here ask 101 is gone, and
    // the change that said so never came.
    let parser = btc_parser(CLOCK_MS);
    parser.parse(&l2_image(IMAGE_MS)).expect("an image");
    let bids: Side = &[("100", "1"), ("99", "7"), ("98", "3")];
    let asks: Side = &[("102", "2"), ("103", "3")];

    let truth = parser
        .parse(&l2_book(IMAGE_MS + 1_000, bids, asks))
        .expect("a full book");
    assert_eq!(
        sides(&books_in(truth)[0]),
        levels(bids, asks),
        "a later full book is the best that is known"
    );
    let same_block = l2_change(IMAGE_MS + 1_000, [&[], &[]], [&[("99", "7")], &[]]);
    let events = parser.parse(&same_block).expect("a change");
    assert!(events.is_empty(), "still offers at 101: {events:?}");

    let image = parser.parse(&l2_image(IMAGE_MS + 1_500)).expect("an image");
    assert_eq!(books_in(image).len(), 1, "a new image starts again");
}

#[test]
fn a_full_book_ahead_of_its_change_is_not_a_missed_change() {
    let clock = Arc::new(SimClock::fixed(instant(CLOCK_MS)));
    let parser = WsMessageParser::new(
        &["BTC/USD".to_owned()],
        &WsChannels::defaults(),
        clock.clone(),
    )
    .expect("a parser");
    parser.parse(&l2_image(IMAGE_MS)).expect("an image");
    let bids: Side = &[("100", "1"), ("99", "7"), ("98", "3")];
    let asks: Side = &[("101", "1"), ("102", "2"), ("103", "3")];
    let full = parser.parse(&l2_book(IMAGE_MS + 1_000, bids, asks));
    assert_eq!(books_in(full.expect("a full book")).len(), 1);
    let change = l2_change(IMAGE_MS + 1_000, [&[], &[]], [&[("99", "7")], &[]]);
    let kept = books_in(parser.parse(&change).expect("a change"));
    assert_eq!(kept.len(), 1, "the change explains the full book");
    assert_eq!(sides(&kept[0]), levels(bids, asks));

    // Eighteen quiet seconds later the venue says that nothing has changed.
    let _ = clock.set(instant(CLOCK_MS + 18_000));
    let full = parser.parse(&l2_book(IMAGE_MS + 19_000, bids, asks));
    let confirmed = books_in(full.expect("a full book"));
    assert_eq!(confirmed[0].received_at, instant(CLOCK_MS + 18_000));
    let change = l2_change(IMAGE_MS + 20_000, [&[0], &[]], [&[], &[]]);
    let kept = books_in(parser.parse(&change).expect("a change"));
    assert_eq!(kept[0].best_bid(), Some(price("99")));
}

#[test]
fn a_change_of_another_coin_or_before_the_image_says_nothing() {
    let parser = btc_parser(CLOCK_MS);
    let change = l2_change(IMAGE_MS, [&[0], &[]], [&[], &[]]);
    assert!(parser.parse(&change).expect("no image yet").is_empty());

    parser.parse(&l2_image(IMAGE_MS)).expect("an image");
    let eth = l2_change(IMAGE_MS + 500, [&[9], &[]], [&[], &[]]).replace("BTC", "ETH");
    assert!(parser.parse(&eth).expect("not requested").is_empty());
    let change = l2_change(IMAGE_MS + 500, [&[0], &[]], [&[], &[]]);
    let kept = books_in(parser.parse(&change).expect("a change"));
    assert_eq!(kept[0].best_bid(), Some(price("99")));
}

/// Collects `count` books as best bid and best ask, or fewer when none comes.
async fn collect_tops(events: &mut mpsc::Receiver<MarketEvent>, count: usize) -> Vec<String> {
    let mut tops = Vec::new();
    while tops.len() < count {
        let Ok(Some(event)) = timeout(Duration::from_secs(2), events.recv()).await else {
            break;
        };
        for book in books_in(vec![event]) {
            let [bids, asks] = sides(&book);
            tops.push(format!("{} / {}", bids[0].0, asks[0].0));
        }
    }
    tops
}

/// Runs the book channel against `url` until it has published `count` books.
async fn tops_from(url: String, count: usize) -> Vec<String> {
    let policy = ReconnectPolicy::new(Duration::from_millis(5), Duration::from_millis(20), 0.0);
    let ws = HyperliquidWs::with_url(url)
        .with_channels(WsChannels::empty().with(WsChannel::Book))
        .with_reconnect_policy(policy)
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))))
        .with_ping_interval(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(64);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&["BTC/USD".to_owned()], sink, shutdown_rx)
            .await
    });
    let tops = collect_tops(&mut events, count).await;
    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned within 5 s")
        .expect("no panic");
    assert!(result.is_ok());
    tops
}

#[tokio::test]
async fn a_book_that_was_given_up_is_asked_for_again_on_the_same_connection() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let _ = read_frames(&mut socket, 2).await;
        for message in [
            l2_image(IMAGE_MS),
            l2_change(IMAGE_MS + 500, [&[9], &[]], [&[], &[]]),
            // Already on its way when the client asks again.
            l2_change(IMAGE_MS + 1_000, [&[0], &[]], [&[], &[]]),
        ] {
            socket.send(Message::text(message)).await.expect("send");
        }
        let again = timeout(Duration::from_secs(2), read_frames(&mut socket, 2))
            .await
            .unwrap_or_default();
        for message in [
            l2_image(IMAGE_MS + 1_500),
            l2_change(IMAGE_MS + 2_000, [&[0], &[]], [&[], &[]]),
        ] {
            socket.send(Message::text(message)).await.expect("send");
        }
        let _ = drain_until_close(&mut socket).await;
        again
    });

    let tops = tops_from(url, 3).await;
    assert_eq!(tops, ["100 / 101", "100 / 101", "99 / 101"]);
    assert_eq!(
        join_server(server).await,
        [
            r#"{"method":"unsubscribe","subscription":{"type":"l2","c":"BTC"}}"#,
            r#"{"method":"subscribe","subscription":{"type":"l2","c":"BTC"}}"#,
        ]
    );
}

#[tokio::test]
async fn an_image_that_never_comes_is_asked_for_again_with_every_full_book() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let _ = read_frames(&mut socket, 2).await;
        let bad = || l2_change(IMAGE_MS + 500, [&[9], &[]], [&[], &[]]);
        let full = || l2_book(IMAGE_MS + 1_000, &[("100", "1")], &[("101", "1")]);
        let mut asked = Vec::new();
        for messages in [
            vec![l2_image(IMAGE_MS), bad(), bad()],
            vec![full()],
            // The image comes, and the next change is wrong again.
            vec![l2_image(IMAGE_MS + 1_500), bad()],
            vec![full()],
        ] {
            for message in messages {
                socket.send(Message::text(message)).await.expect("send");
            }
            let mut frames = 0;
            while let Ok(Some(Ok(_))) = timeout(Duration::from_millis(400), socket.next()).await {
                frames += 1;
            }
            asked.push(frames);
        }
        let _ = drain_until_close(&mut socket).await;
        asked
    });

    let _ = tops_from(url, 5).await;
    assert_eq!(
        join_server(server).await,
        [2, 2, 0, 2],
        "one unsubscribe and one subscribe for each full book, and no more"
    );
}

#[tokio::test]
async fn a_change_on_a_new_connection_does_not_alter_the_book_of_the_last_one() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let sessions = [
            vec![l2_image(IMAGE_MS)],
            vec![
                l2_change(IMAGE_MS + 5_000, [&[0], &[]], [&[], &[]]),
                l2_image(IMAGE_MS + 5_500),
                l2_change(IMAGE_MS + 6_000, [&[0, 1], &[]], [&[], &[]]),
            ],
        ];
        for (session, last) in sessions.into_iter().zip([false, true]) {
            let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
                .await
                .expect("a client connected within 10 s")
                .expect("accept");
            let mut socket = accept_async(stream).await.expect("server handshake");
            let _ = read_frames(&mut socket, 2).await;
            for message in session {
                socket.send(Message::text(message)).await.expect("send");
            }
            if last {
                let _ = drain_until_close(&mut socket).await;
            } else {
                socket.close(None).await.expect("the venue hangs up");
            }
        }
    });

    let tops = tops_from(url, 3).await;
    assert_eq!(tops, ["100 / 101", "100 / 101", "98 / 101"]);
    join_server(server).await;
}

#[test]
fn emits_a_recorded_candle_only_once_it_has_closed() {
    let channels = WsChannels::empty().with_candle(Timeframe::H1);

    let forming = parser_at(&["BTC/USD"], &channels, CANDLE_CLOSE_MS - 1);
    assert!(
        forming
            .parse(CANDLE_FIXTURE)
            .expect("forming candle")
            .is_empty(),
        "the venue's forming bar must never reach a consumer"
    );

    let closed = parser_at(&["BTC/USD"], &channels, CANDLE_CLOSE_MS);
    let events = closed.parse(CANDLE_FIXTURE).expect("closed candle");
    assert_eq!(events.len(), 1);

    let MarketEvent::Bar(bar) = &events[0] else {
        panic!("expected a bar, got {:?}", events[0]);
    };
    assert_eq!(bar.symbol, "BTC/USD");
    assert_eq!(bar.venue, ProviderId::Hyperliquid);
    assert_eq!(bar.timeframe, Timeframe::H1);
    assert_eq!(bar.open_time, instant(CANDLE_OPEN_MS));
    assert_eq!(bar.open, price("43678.0"));
    assert_eq!(bar.high, price("44049.0"));
    assert_eq!(bar.low, price("43199.0"));
    assert_eq!(bar.close, price("43199.0"));
    assert_eq!(bar.volume, qty("2680.4184"));
    assert_eq!(bar.trades, Some(28_570));
    assert_eq!(bar.received_at, instant(CANDLE_CLOSE_MS));
    assert!(bar.is_closed(instant(CANDLE_CLOSE_MS)));
}

#[test]
fn publishes_the_stored_candle_when_the_venue_moves_to_the_next_interval() {
    // The live venue repeats the forming candle and never re-sends it once the
    // interval ends, so the adapter has to close the stored frame itself.
    let channels = WsChannels::empty().with_candle(Timeframe::H1);
    let clock = Arc::new(SimClock::fixed(instant(CANDLE_OPEN_MS + 60_000)));
    let shared: Arc<dyn Clock> = clock.clone();
    let parser = WsMessageParser::new(&["BTC/USD".to_owned()], &channels, shared)
        .expect("test symbols and channels are valid");

    assert!(
        parser
            .parse(CANDLE_FIXTURE)
            .expect("forming candle")
            .is_empty(),
        "the forming bar must not be published while it is forming"
    );
    assert!(
        parser
            .parse(&candle_message_at(CANDLE_OPEN_MS, "43199.5"))
            .expect("forming candle repeat")
            .is_empty(),
        "a later frame for the same interval is still forming"
    );

    // The venue advances: the stored bar was that interval's last word.
    let _ = clock.set(instant(CANDLE_CLOSE_MS + 500));
    let next = candle_message_at(CANDLE_OPEN_MS + 3_600_000, "43200.0");
    let events = parser.parse(&next).expect("next interval opens");
    assert_eq!(events.len(), 1, "exactly one closed bar per interval");
    let MarketEvent::Bar(bar) = &events[0] else {
        panic!("expected a bar, got {:?}", events[0]);
    };
    assert_eq!(bar.open_time, instant(CANDLE_OPEN_MS));
    assert_eq!(
        bar.close,
        price("43199.5"),
        "the bar carries the venue's freshest frame for that interval"
    );

    assert!(
        parser
            .parse(&next)
            .expect("next interval repeat")
            .is_empty(),
        "the next interval is still forming"
    );
    assert!(
        parser.parse(CANDLE_FIXTURE).expect("late frame").is_empty(),
        "a frame for an interval already published must not reopen it"
    );
}

#[test]
fn accepts_the_documented_candle_array_and_skips_other_intervals() {
    let channels = WsChannels::empty().with_candle(Timeframe::H1);
    let closed = parser_at(&["BTC/USD"], &channels, CANDLE_CLOSE_MS);

    let array = format!(r#"{{"channel":"candle","data":[{CANDLE_FIXTURE_OBJECT}]}}"#);
    let events = closed.parse(&array).expect("documented Candle[] shape");
    assert_eq!(
        events.len(),
        1,
        "a one-element array is the documented shape"
    );

    let fifteen_minutes = WsChannels::empty().with_candle(Timeframe::M15);
    let other = parser_at(&["BTC/USD"], &fifteen_minutes, CANDLE_CLOSE_MS);
    assert!(
        other
            .parse(CANDLE_FIXTURE)
            .expect("other interval")
            .is_empty(),
        "a 1h candle must not be relabelled as 15m"
    );

    // No candle channel configured: a candle message is simply ignored.
    assert!(
        btc_parser(CLOCK_MS)
            .parse(CANDLE_FIXTURE)
            .expect("no candle channel")
            .is_empty()
    );
}

/// The recorded candle's `data` object, for the array-shape test.
const CANDLE_FIXTURE_OBJECT: &str = r#"{"t":1796508000000,"T":1796511599999,"s":"BTC","i":"1h","o":"43678.0","c":"43199.0","h":"44049.0","l":"43199.0","v":"2680.4184","n":28570}"#;

#[test]
fn ignores_acks_pongs_errors_and_unknown_channels() {
    let parser = btc_parser(CLOCK_MS);

    for message in [
        r#"{"channel":"subscriptionResponse","data":{"method":"subscribe","subscription":{"type":"trades","coin":"BTC"}}}"#,
        r#"{"channel":"pong"}"#,
        r#"{"channel":"error","data":"Unknown subscription"}"#,
        r#"{"channel":"activeAssetCtx","data":{"coin":"BTC","ctx":[1,2,3]}}"#,
        r#"{"channel":"bbo","data":{"coin":"BTC"}}"#,
    ] {
        let events = parser
            .parse(message)
            .unwrap_or_else(|error| panic!("{message} must not fail: {error}"));
        assert!(events.is_empty(), "{message} produced events");
    }
}

#[test]
fn malformed_known_channel_payloads_fail_closed() {
    let parser = btc_parser(CLOCK_MS);

    let cases = [
        "{not json",
        r#"{"data":{"mids":{"BTC":"1"}}}"#,
        r#"{"channel":"allMids","data":{"mids":{"BTC":"not-a-number"}}}"#,
        r#"{"channel":"allMids","data":{"mids":{"BTC":"0"}}}"#,
        r#"{"channel":"trades","data":[{"coin":"BTC","side":"X","px":"1","sz":"1","time":1796511389541,"hash":"0x1","tid":1}]}"#,
        r#"{"channel":"trades","data":{"coin":"BTC"}}"#,
        r#"{"channel":"trades","data":[{"coin":"BTC","side":"B","px":"1","sz":"0","time":1796511389541,"hash":"0x1","tid":1}]}"#,
        r#"{"channel":"l2Book","data":{"coin":"BTC","time":1796511389541}}"#,
        r#"{"channel":"l2Book","data":{"coin":"BTC","time":1796511389541,"levels":[[{"px":"0","sz":"1","n":1}],[{"px":"2","sz":"1","n":1}]]}}"#,
        r#"{"channel":"l2Book","data":{"coin":"BTC","time":1,"levels":[[{"px":"1","sz":"1","n":1}],[{"px":"2","sz":"1","n":1}]]}}"#,
        r#"{"channel":"l2","data":{"coin":"BTC"}}"#,
        r#"{"channel":"l2","data":{"c":"AAAA","u":{"c":"BTC","t":1796511389541,"l":[[],[]],"r":[[],[]]}}}"#,
        r#"{"channel":"l2","data":{"u":{"c":"BTC","t":1796511389541,"l":[[],[]],"r":[[-1],[]]}}}"#,
        r#"{"channel":"candle","data":"not a candle"}"#,
    ];

    for message in cases {
        let error = parser
            .parse(message)
            .expect_err(&format!("{message} must be rejected"));
        assert!(
            matches!(error, DataError::Protocol { .. }),
            "{message} produced {error:?}"
        );
    }
}

#[test]
fn malformed_candle_payloads_fail_closed_only_when_a_candle_channel_is_configured() {
    let channels = WsChannels::empty().with_candle(Timeframe::H1);
    let parser = parser_at(&["BTC/USD"], &channels, CANDLE_CLOSE_MS);

    let zero_open = r#"{"channel":"candle","data":{"t":1796508000000,"s":"BTC","i":"1h","o":"0","c":"1","h":"1","l":"1","v":"1","n":1}}"#;
    let error = parser
        .parse(zero_open)
        .expect_err("a zero open is not a price");
    assert!(matches!(error, DataError::Protocol { .. }));

    let negative_volume = r#"{"channel":"candle","data":{"t":1796508000000,"s":"BTC","i":"1h","o":"1","c":"1","h":"1","l":"1","v":"-1","n":1}}"#;
    let error = parser
        .parse(negative_volume)
        .expect_err("a negative volume is not a quantity");
    assert!(matches!(error, DataError::Protocol { .. }));

    // The same payload on a parser without a candle channel is not parsed at
    // all: an unrequested channel is ignored, malformed or not.
    assert!(
        btc_parser(CLOCK_MS)
            .parse(zero_open)
            .expect("unrequested candle channel")
            .is_empty()
    );
}

#[test]
fn rejects_symbols_it_cannot_map_before_any_network_call() {
    let clock: Arc<dyn Clock> = Arc::new(SimClock::fixed(instant(CLOCK_MS)));
    let error = WsMessageParser::new(&["btc/usd".to_owned()], &WsChannels::defaults(), clock)
        .expect_err("the symbol table is exact");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbol",
            ..
        }
    ));
}

// ---------------------------------------------------------------------------
// Reconnect policy
// ---------------------------------------------------------------------------

#[test]
fn reconnect_policy_grows_doubles_caps_and_bounds_jitter() {
    let policy = ReconnectPolicy::new(Duration::from_millis(500), Duration::from_secs(30), 0.5);

    assert_eq!(
        policy.next_delay(0, 1.0),
        Duration::from_millis(500),
        "attempt 0 is the base delay"
    );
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
        "full jitter removes half the delay at ratio 0.5"
    );
    assert_eq!(
        policy.next_delay(0, 0.5),
        Duration::from_millis(375),
        "entropy interpolates between the bounds"
    );
    assert_eq!(
        policy.next_delay(0, -4.0),
        Duration::from_millis(250),
        "entropy below 0 is clamped"
    );
    assert_eq!(
        policy.next_delay(0, 4.0),
        Duration::from_millis(500),
        "entropy above 1 is clamped"
    );
    assert_eq!(
        policy.next_delay(0, f64::NAN),
        Duration::from_millis(250),
        "a non-finite entropy is treated as 0"
    );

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
}

#[test]
fn reconnect_policy_clamps_impossible_configuration() {
    let zero_base = ReconnectPolicy::new(Duration::ZERO, Duration::ZERO, 4.0);
    assert_eq!(zero_base.next_delay(0, 0.0), Duration::from_millis(1));
    assert_eq!(zero_base.next_delay(5, 1.0), Duration::from_millis(1));
    assert_eq!(zero_base.jitter_ratio.to_bits(), 1.0_f64.to_bits());

    let inverted = ReconnectPolicy::new(Duration::from_secs(2), Duration::from_millis(1), -1.0);
    assert_eq!(
        inverted.next_delay(0, 0.5),
        Duration::from_secs(2),
        "max is raised to base, so the base delay still applies"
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
    assert_eq!(
        backoff.attempt(),
        0,
        "a successful session resets the counter"
    );
    assert_eq!(backoff.next_delay(0.0), Duration::from_millis(100));
}

#[test]
fn channel_set_is_ordered_deduplicated_and_opt_in_for_candles() {
    let defaults = WsChannels::defaults();
    assert_eq!(defaults.len(), 3);
    assert!(defaults.contains(WsChannel::FastAssetCtxs));
    assert!(defaults.contains(WsChannel::Trades));
    assert!(defaults.contains(WsChannel::Book));
    assert!(!defaults.has_candle());
    assert_eq!(defaults.candles().count(), 0);
    assert_eq!(WsChannels::default(), defaults);

    let with_candle = defaults
        .clone()
        .with_candle(Timeframe::H1)
        .with_candle(Timeframe::M5);
    assert_eq!(
        with_candle.candles().collect::<Vec<_>>(),
        vec![Timeframe::H1, Timeframe::M5]
    );
    assert_eq!(with_candle.len(), 5, "duplicates are not inserted twice");
    assert_eq!(
        with_candle.clone().with(WsChannel::Book).len(),
        5,
        "Book is already present"
    );
    assert_eq!(
        with_candle.without(WsChannel::FastAssetCtxs).len(),
        4,
        "without removes one channel"
    );
    assert!(WsChannels::empty().is_empty());
}

// ---------------------------------------------------------------------------
// Local-server connection tests (no external network)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn local_server_asserts_the_subscribe_frames_forwards_a_trade_and_exits_on_shutdown() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let frames = read_frames(&mut socket, 4).await;
        for message in [
            trades_message("BTC", "43000.0", CLOCK_MS - 60_000, 1),
            TRADES_FIXTURE.to_owned(),
        ] {
            socket
                .send(Message::text(message))
                .await
                .expect("send a trades message");
        }
        let closed = drain_until_close(&mut socket).await;
        (frames, closed)
    });

    let ws = HyperliquidWs::with_url(url)
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))))
        .with_ping_interval(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(8);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&["BTC/USD".to_owned()], sink, shutdown_rx)
            .await
    });

    let event = timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("an event arrived within 5 s")
        .expect("the sink is open");
    let MarketEvent::Trade(trade) = event else {
        panic!("expected a trade, got {event:?}");
    };
    assert_eq!(trade.price, price("43205.0"));
    assert_eq!(trade.qty, qty("0.12495"));
    assert_eq!(trade.side, Some(OrderSide::Sell));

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
            r#"{"method":"subscribe","subscription":{"type":"fastAssetCtxs"}}"#.to_owned(),
            r#"{"method":"subscribe","subscription":{"type":"trades","coin":"BTC"}}"#.to_owned(),
            r#"{"method":"subscribe","subscription":{"type":"l2","c":"BTC"}}"#.to_owned(),
            r#"{"method":"subscribe","subscription":{"type":"l2Book","coin":"BTC"}}"#.to_owned(),
        ],
        "the adapter must send the documented payloads byte for byte"
    );
}

/// Collects `count` events, or fewer when nothing more comes.
async fn collect_events(
    events: &mut mpsc::Receiver<MarketEvent>,
    count: usize,
) -> Vec<(String, String)> {
    let mut heard = Vec::new();
    while heard.len() < count {
        match timeout(Duration::from_secs(5), events.recv()).await {
            Ok(Some(MarketEvent::Trade(trade))) => {
                heard.push((trade.symbol, trade.price.to_string()));
            }
            Ok(Some(other)) => panic!("expected a trade, got {other:?}"),
            Ok(None) | Err(_) => break,
        }
    }
    heard
}

#[tokio::test]
async fn trades_from_before_the_subscription_are_not_published_as_new_ones() {
    // The first `trades` message of every coin is its last 30 prints, however old
    // they are: on a quiet market nearly two hours (measured 2026-12-23).
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let _ = read_frames(&mut socket, 2).await;
        for message in [
            TRADES_FIXTURE.to_owned(),
            trades_message("BTC", "43300.0", CLOCK_MS, 101),
            trades_message("ETH", "1200.0", CLOCK_MS - 7_200_000, 102),
            trades_message("ETH", "1325.0", CLOCK_MS, 103),
        ] {
            socket
                .send(Message::text(message))
                .await
                .expect("send a trades message");
        }
        let _ = drain_until_close(&mut socket).await;
    });

    let ws = HyperliquidWs::with_url(url)
        .with_channels(WsChannels::empty().with(WsChannel::Trades))
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))))
        .with_ping_interval(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(64);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(
            &["BTC/USD".to_owned(), "ETH/USD".to_owned()],
            sink,
            shutdown_rx,
        )
        .await
    });

    assert_eq!(
        collect_events(&mut events, 2).await,
        [
            ("BTC/USD".to_owned(), "43300.0".to_owned()),
            ("ETH/USD".to_owned(), "1325.0".to_owned()),
        ],
        "only what traded after the subscription is new"
    );

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned within 5 s")
        .expect("no panic");
    assert!(result.is_ok());
    join_server(server).await;
}

#[tokio::test]
async fn a_reconnect_does_not_publish_the_same_trades_again() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let sessions = [
            [
                TRADES_FIXTURE.to_owned(),
                trades_message("BTC", "43300.0", CLOCK_MS, 101),
            ],
            [
                trades_message("BTC", "43300.0", CLOCK_MS, 101),
                trades_message("BTC", "43310.0", CLOCK_MS + 1_000, 102),
            ],
        ];
        for (session, last) in sessions.into_iter().zip([false, true]) {
            let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
                .await
                .expect("a client connected within 10 s")
                .expect("accept");
            let mut socket = accept_async(stream).await.expect("server handshake");
            let _ = read_frames(&mut socket, 1).await;
            for message in session {
                socket
                    .send(Message::text(message))
                    .await
                    .expect("send a trades message");
            }
            if last {
                let _ = drain_until_close(&mut socket).await;
            } else {
                socket.close(None).await.expect("the venue hangs up");
            }
        }
    });

    let policy = ReconnectPolicy::new(Duration::from_millis(5), Duration::from_millis(20), 0.0);
    let ws = HyperliquidWs::with_url(url)
        .with_channels(WsChannels::empty().with(WsChannel::Trades))
        .with_reconnect_policy(policy)
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))))
        .with_ping_interval(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(64);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&["BTC/USD".to_owned()], sink, shutdown_rx)
            .await
    });

    assert_eq!(
        collect_events(&mut events, 2).await,
        [
            ("BTC/USD".to_owned(), "43300.0".to_owned()),
            ("BTC/USD".to_owned(), "43310.0".to_owned()),
        ],
        "each trade is published once"
    );

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned within 5 s")
        .expect("no panic");
    assert!(result.is_ok());
    join_server(server).await;
}

#[tokio::test]
async fn local_server_fast_asset_ctxs_subscribes_once_and_forwards_the_mid() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let frames = read_frames(&mut socket, 1).await;
        socket
            .send(Message::text(FAST_SNAPSHOT_FIXTURE))
            .await
            .expect("send the recorded fastAssetCtxs snapshot");
        let _ = drain_until_close(&mut socket).await;
        frames
    });

    let ws = HyperliquidWs::with_url(url)
        .with_channels(WsChannels::empty().with(WsChannel::FastAssetCtxs))
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))))
        .with_ping_interval(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(8);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(
            &["BTC/USD".to_owned(), "ETH/USD".to_owned()],
            sink,
            shutdown_rx,
        )
        .await
    });

    let event = timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("an event arrived within 5 s")
        .expect("the sink is open");
    let MarketEvent::Tick(tick) = event else {
        panic!("expected a tick, got {event:?}");
    };
    assert_eq!(tick.symbol, "BTC/USD");
    assert_eq!(tick.last, Some(price("44694.5")));

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned within 5 s")
        .expect("the subscribe task did not panic");
    assert!(result.is_ok(), "a shutdown is a clean exit: {result:?}");

    let frames = join_server(server).await;
    assert_eq!(
        frames,
        vec![r#"{"method":"subscribe","subscription":{"type":"fastAssetCtxs"}}"#.to_owned()],
        "one global subscription however many coins are requested"
    );
}

#[tokio::test]
async fn candle_channel_sends_the_interval_and_forwards_a_closed_bar() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let frames = read_frames(&mut socket, 1).await;
        socket
            .send(Message::text(CANDLE_FIXTURE))
            .await
            .expect("send the recorded candle message");
        let _ = drain_until_close(&mut socket).await;
        frames
    });

    let ws = HyperliquidWs::with_url(url)
        .with_channels(WsChannels::empty().with_candle(Timeframe::H1))
        .with_clock(Arc::new(SimClock::fixed(instant(CANDLE_CLOSE_MS))))
        .with_ping_interval(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(4);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&["BTC/USD".to_owned()], sink, shutdown_rx)
            .await
    });

    let event = timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("a bar arrived within 5 s")
        .expect("the sink is open");
    let MarketEvent::Bar(bar) = event else {
        panic!("expected a bar, got {event:?}");
    };
    assert_eq!(bar.open_time, instant(CANDLE_OPEN_MS));
    assert_eq!(bar.close, price("43199.0"));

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
            r#"{"method":"subscribe","subscription":{"type":"candle","coin":"BTC","interval":"1h"}}"#
                .to_owned()
        ]
    );
}

#[tokio::test]
async fn sends_a_ping_heartbeat_and_answers_a_protocol_ping_with_a_pong() {
    let (listener, url) = local_listener().await;
    let (observed_tx, observed_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let frames = read_frames(&mut socket, 2).await;
        socket
            .send(Message::Ping(vec![1, 2, 3].into()))
            .await
            .expect("send a protocol ping");
        let pong = read_pong(&mut socket, &[1, 2, 3]).await;
        let _ = observed_tx.send(pong);
        let _ = drain_until_close(&mut socket).await;
        frames
    });

    let ws = HyperliquidWs::with_url(url)
        .with_channels(WsChannels::empty().with(WsChannel::Trades))
        .with_ping_interval(Duration::from_millis(25))
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))));
    let (sink, _events) = mpsc::channel(4);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&["BTC/USD".to_owned()], sink, shutdown_rx)
            .await
    });

    let pong = timeout(Duration::from_secs(5), observed_rx)
        .await
        .expect("the heartbeat exchange finished within 5 s")
        .expect("the server task signalled");
    assert!(pong, "a protocol ping must be answered with a pong");

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned")
        .expect("no panic");
    assert!(result.is_ok());

    let frames = join_server(server).await;
    assert_eq!(
        frames[0],
        r#"{"method":"subscribe","subscription":{"type":"trades","coin":"BTC"}}"#
    );
    assert_eq!(
        frames[1], r#"{"method":"ping"}"#,
        "the adapter must send the documented ping payload"
    );
}

#[tokio::test]
async fn reconnects_with_backoff_and_resubscribes_after_the_socket_drops() {
    let (listener, url) = local_listener().await;
    let server = tokio::spawn(async move {
        let mut connections: Vec<Vec<String>> = Vec::new();

        // First connection: accept, read the subscribe frame, drop the socket.
        {
            let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
                .await
                .expect("first connection within 10 s")
                .expect("accept 1");
            let mut socket = accept_async(stream).await.expect("server handshake 1");
            connections.push(read_frames(&mut socket, 1).await);
            socket
                .close(None)
                .await
                .expect("server closes the first socket");
        }

        // Second connection: the client must resubscribe, then get a message.
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("second connection within 10 s")
            .expect("accept 2");
        let mut socket = accept_async(stream).await.expect("server handshake 2");
        connections.push(read_frames(&mut socket, 1).await);
        socket
            .send(Message::text(ALL_MIDS_FIXTURE))
            .await
            .expect("send the recorded allMids message");
        let _ = drain_until_close(&mut socket).await;
        connections
    });

    let policy = ReconnectPolicy::new(Duration::from_millis(5), Duration::from_millis(20), 0.0);
    let ws = HyperliquidWs::with_url(url)
        .with_channels(WsChannels::empty().with(WsChannel::AllMids))
        .with_reconnect_policy(policy)
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))))
        .with_ping_interval(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(8);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&["BTC/USD".to_owned()], sink, shutdown_rx)
            .await
    });

    let event = timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("the second connection delivered within 10 s")
        .expect("the sink is open");
    let MarketEvent::Tick(tick) = event else {
        panic!("expected a tick, got {event:?}");
    };
    assert_eq!(tick.last, Some(price("43150.0")));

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
async fn rest_resync_publishes_a_fresh_book_and_drops_older_websocket_images() {
    let rest_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/info"))
        .and(body_json(json!({ "type": "l2Book", "coin": "BTC" })))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(REST_BOOK_FIXTURE, "application/json"),
        )
        .mount(&rest_server)
        .await;
    let rest = HyperliquidRest::with_base_url(rest_server.uri())
        .expect("client builds")
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))));

    let (listener, url) = local_listener().await;
    let stale = book_message_at(REST_BOOK_TIME_MS - 5_000);
    let fresh = book_message_at(REST_BOOK_TIME_MS + 5_000);
    let server = tokio::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .expect("a client connected within 10 s")
            .expect("accept");
        let mut socket = accept_async(stream).await.expect("server handshake");
        let frames = read_frames(&mut socket, 2).await;
        socket
            .send(Message::text(stale))
            .await
            .expect("send a stale book image");
        socket
            .send(Message::text(fresh))
            .await
            .expect("send a fresh book image");
        let _ = drain_until_close(&mut socket).await;
        frames
    });

    let ws = HyperliquidWs::with_url(url)
        .with_channels(WsChannels::empty().with(WsChannel::Book))
        .with_rest(Arc::new(rest))
        .with_clock(Arc::new(SimClock::fixed(instant(CLOCK_MS))))
        .with_ping_interval(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(8);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&["BTC/USD".to_owned()], sink, shutdown_rx)
            .await
    });

    let first = timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("the resync snapshot arrived within 5 s")
        .expect("the sink is open");
    let MarketEvent::BookSnapshot(resynced) = first else {
        panic!("expected the REST resync snapshot, got {first:?}");
    };
    assert_eq!(
        resynced.venue_time,
        Some(instant(REST_BOOK_TIME_MS)),
        "the first book a consumer sees must be the REST snapshot"
    );

    let second = timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("the fresh image arrived within 5 s")
        .expect("the sink is open");
    let MarketEvent::BookSnapshot(forwarded) = second else {
        panic!("expected the fresh WebSocket image, got {second:?}");
    };
    assert_eq!(
        forwarded.venue_time,
        Some(instant(REST_BOOK_TIME_MS + 5_000)),
        "an image newer than the snapshot is published"
    );

    assert!(
        timeout(Duration::from_millis(300), events.recv())
            .await
            .is_err(),
        "the image older than the REST snapshot must be dropped"
    );

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(5), task)
        .await
        .expect("subscribe returned")
        .expect("no panic");
    assert!(result.is_ok());
    let frames = join_server(server).await;
    assert_eq!(
        frames,
        [
            r#"{"method":"subscribe","subscription":{"type":"l2","c":"BTC"}}"#,
            r#"{"method":"subscribe","subscription":{"type":"l2Book","coin":"BTC"}}"#,
        ]
    );
}

#[tokio::test]
async fn subscribe_validates_before_connecting_and_reports_a_tripped_shutdown() {
    // Port 9 (discard) is never reachable here: a request would surface as a
    // venue error instead of the expected invalid request.
    let ws = HyperliquidWs::with_url("ws://127.0.0.1:9");
    let (sink, _events) = mpsc::channel(1);
    let (_shutdown_tx, shutdown) = watch::channel(false);

    let error = ws
        .subscribe(&["BTCUSD".to_owned()], sink.clone(), shutdown)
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
    let error = HyperliquidWs::with_url("ws://127.0.0.1:9")
        .with_channels(WsChannels::empty())
        .subscribe(&["BTC/USD".to_owned()], sink.clone(), shutdown)
        .await
        .expect_err("no channels is a configuration error");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "channels",
            ..
        }
    ));

    let (_shutdown_tx, shutdown) = watch::channel(true);
    let error = ws
        .subscribe(&["BTC/USD".to_owned()], sink, shutdown)
        .await
        .expect_err("a tripped shutdown is refused");
    assert!(matches!(error, DataError::Shutdown));
}

#[tokio::test]
async fn subscribe_reports_shutdown_when_the_receiver_is_already_gone() {
    // The trait contract: a sink that disappeared before the first event is
    // reported as `Shutdown`, not as a successful subscription.
    let ws = HyperliquidWs::with_url("ws://127.0.0.1:9");
    let (sink, events) = mpsc::channel(1);
    drop(events);
    let (_shutdown_tx, shutdown) = watch::channel(false);

    let error = timeout(
        Duration::from_secs(5),
        ws.subscribe(&["BTC/USD".to_owned()], sink, shutdown),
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
        let frames = read_frames(&mut socket, 1).await;
        let _ = frame_seen_tx.send(());
        let _ = drain_until_close(&mut socket).await;
        frames
    });

    let ws = HyperliquidWs::with_url(url)
        .with_channels(WsChannels::empty().with(WsChannel::Trades))
        .with_ping_interval(Duration::ZERO);
    let (sink, events) = mpsc::channel(1);
    let (_shutdown_tx, shutdown) = watch::channel(false);
    let task =
        tokio::spawn(async move { ws.subscribe(&["BTC/USD".to_owned()], sink, shutdown).await });

    timeout(Duration::from_secs(5), frame_seen_rx)
        .await
        .expect("the subscription was sent within 5 s")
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
// Capabilities, REST delegation, and network selection
// ---------------------------------------------------------------------------

#[test]
fn capabilities_report_streaming_book_trades_and_opt_in_candles() {
    let defaults = HyperliquidWs::new().capabilities();
    assert!(defaults.streaming);
    assert!(defaults.book);
    assert!(defaults.trades);
    assert!(
        !defaults.candles,
        "no candle channel is configured by default"
    );
    assert!(!defaults.funding);
    assert!(!defaults.open_interest);
    assert!(!defaults.unofficial);

    let with_candle = HyperliquidWs::new()
        .with_channels(WsChannels::defaults().with_candle(Timeframe::M15))
        .capabilities();
    assert!(with_candle.candles);
    assert!(with_candle.supports(Capability::Streaming));
    assert!(with_candle.supports(Capability::Candles));
    assert!(!with_candle.supports(Capability::Funding));
}

#[tokio::test]
async fn without_a_rest_adapter_history_and_snapshots_report_the_missing_capability() {
    let ws = HyperliquidWs::with_url("ws://127.0.0.1:9");

    let error = ws
        .backfill(&BackfillRequest::new(
            "BTC/USD",
            Timeframe::H1,
            instant(CANDLE_START_MS),
            instant(CANDLE_END_MS),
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
    Mock::given(method("POST"))
        .and(path("/info"))
        .and(body_json(json!({
            "type": "candleSnapshot",
            "req": {
                "coin": "BTC",
                "interval": "1h",
                "startTime": CANDLE_START_MS,
                "endTime": CANDLE_END_MS,
            }
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(REST_CANDLE_FIXTURE, "application/json"),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/info"))
        .and(body_json(json!({ "type": "l2Book", "coin": "BTC" })))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(REST_BOOK_FIXTURE, "application/json"),
        )
        .mount(&server)
        .await;

    let rest = HyperliquidRest::with_base_url(server.uri())
        .expect("client builds")
        .with_clock(Arc::new(SimClock::fixed(instant(CANDLE_END_MS))));
    let ws = HyperliquidWs::with_url("ws://127.0.0.1:9").with_rest(Arc::new(rest));

    let bars = ws
        .backfill(&BackfillRequest::new(
            "BTC/USD",
            Timeframe::H1,
            instant(CANDLE_START_MS),
            instant(CANDLE_END_MS),
        ))
        .await
        .expect("backfill delegates to REST");
    assert_eq!(bars.len(), 167);

    let book = ws
        .snapshot_book("BTC/USD", 5)
        .await
        .expect("snapshot_book delegates to REST");
    assert_eq!(book.bid_depth(), 5);
    assert_eq!(book.best_bid(), Some(price("43524.0")));

    let capabilities = ws.capabilities();
    assert!(capabilities.book, "REST snapshots serve book requests");
    assert!(capabilities.candles, "REST backfill serves candle requests");
    assert!(
        capabilities.trades,
        "the default channel set streams trades"
    );
    assert!(capabilities.streaming);
}

#[test]
fn endpoints_point_at_the_right_network() {
    assert_eq!(HyperliquidWs::new().url(), HYPERLIQUID_WS_MAINNET);
    assert_eq!(HYPERLIQUID_WS_MAINNET, "wss://api.hyperliquid.xyz/ws");

    let testnet = HyperliquidWs::testnet();
    assert_eq!(testnet.url(), HYPERLIQUID_WS_TESTNET);
    assert!(
        testnet.url().contains("-testnet"),
        "the testnet host must be visibly distinct"
    );

    assert_eq!(
        HyperliquidWs::with_url("ws://127.0.0.1:1234").url(),
        "ws://127.0.0.1:1234"
    );
}

// ---------------------------------------------------------------------------
// Optional live smoke test
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "opens a socket to the public Hyperliquid mainnet WebSocket"]
async fn live_smoke_streams_one_trade_from_mainnet() {
    let ws = HyperliquidWs::new()
        .with_channels(WsChannels::empty().with(WsChannel::Trades))
        .with_ping_interval(Duration::ZERO);
    let (sink, mut events) = mpsc::channel(64);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        ws.subscribe(&["BTC/USD".to_owned()], sink, shutdown_rx)
            .await
    });

    let event = timeout(Duration::from_secs(30), events.recv())
        .await
        .expect("a trade arrived within 30 s")
        .expect("the sink is open");
    assert!(matches!(event, MarketEvent::Trade(_)));

    shutdown_tx.send(true).expect("signal shutdown");
    let result = timeout(Duration::from_secs(10), task)
        .await
        .expect("subscribe returned")
        .expect("no panic");
    assert!(result.is_ok());
}
