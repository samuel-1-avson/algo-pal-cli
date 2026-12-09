//! Recorded-fixture tests for the Kraken REST adapter.
//!
//! No test here touches the network. `wiremock` serves the bodies captured in
//! `tests/fixtures/kraken_rest/`, and every mock matches the **exact** query
//! string the adapter must send (a custom matcher, so an extra or missing
//! parameter fails the test rather than silently passing).
//!
//! The one exception is [`live_smoke_reads_public_production_data`], which is
//! `#[ignore]`d and only runs on demand.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreadable_literal
)]

use std::sync::Arc;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Price, Qty, SimClock};
use ap_data::kraken::rest::{
    KRAKEN_DEPTH_PATH, KRAKEN_OHLC_PATH, KRAKEN_TICKER_PATH, KrakenRest, MAX_DEPTH,
};
use ap_data::symbols::{KRAKEN_PAIRS, symbol_for_kraken_pair};
use ap_data::{BackfillRequest, Capability, DataError, MarketDataSource};
use jiff::Timestamp;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use wiremock::matchers::{header, method, path};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

/// Public response from `GET /0/public/Ticker?pair=XBTUSD`.
const TICKER_FIXTURE: &str = include_str!("fixtures/kraken_rest/ticker_xbtusd.json");

/// Public response from `GET /0/public/Depth?pair=XBTUSD&count=10`.
const DEPTH_FIXTURE: &str = include_str!("fixtures/kraken_rest/depth_xbtusd_count10.json");

/// Public response from `GET /0/public/OHLC?pair=XBTUSD&interval=60&since=1795303718`.
const OHLC_FIXTURE: &str = include_str!("fixtures/kraken_rest/ohlc_xbtusd_1h.json");

/// Public response from `GET /0/public/AssetPairs?pair=<nine pairs>`.
const ASSET_PAIRS_FIXTURE: &str = include_str!("fixtures/kraken_rest/asset_pairs.json");

/// `since` of the recorded OHLC request (`2026-11-21T23:28:38Z`), epoch seconds.
const SINCE_S: i64 = 1_795_303_718;

/// The same instant in milliseconds, the form a [`BackfillRequest`] carries.
const SINCE_MS: i64 = SINCE_S * 1_000;

/// Capture instant of the ticker/depth/OHLC fixtures (`2026-12-05T23:28:38Z`).
const CAPTURE_MS: i64 = 1_796_513_318_000;

/// Open time of the oldest recorded hourly bar (`2026-11-22T00:00:00Z`).
const FIRST_BAR_OPEN_MS: i64 = 1_795_305_600_000;

/// Open time of the second recorded hourly bar.
const SECOND_BAR_OPEN_MS: i64 = 1_795_309_200_000;

/// Open time of the newest hourly bar that had closed at capture.
const LAST_CLOSED_BAR_OPEN_MS: i64 = 1_796_508_000_000;

/// Open time of the venue's final, still-forming hourly bar at capture.
const FORMING_BAR_OPEN_MS: i64 = 1_796_511_600_000;

/// The newest `Depth` level timestamp (`1796513319` seconds) in milliseconds.
const DEPTH_VENUE_TIME_MS: i64 = 1_796_513_319_000;

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("fixture instant is representable")
}

fn price(text: &str) -> Price {
    Price::try_from(text).expect("fixture price is valid")
}

fn qty(text: &str) -> Qty {
    Qty::try_from(text).expect("fixture quantity is valid")
}

/// Matches a request whose query is exactly `expected`: same names, same
/// values, nothing extra. `wiremock`'s `query_param` matchers check one
/// parameter at a time, which would let a stray `assetVersion` or a
/// milliseconds `since` slip through.
#[derive(Debug)]
struct ExactQuery {
    expected: Vec<(String, String)>,
}

impl ExactQuery {
    fn new(pairs: &[(&str, &str)]) -> Self {
        let mut expected: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        expected.sort_unstable();
        Self { expected }
    }
}

impl Match for ExactQuery {
    fn matches(&self, request: &Request) -> bool {
        let mut actual: Vec<(String, String)> = request
            .url
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        actual.sort_unstable();
        actual == self.expected
    }
}

fn exact_query(pairs: &[(&str, &str)]) -> ExactQuery {
    ExactQuery::new(pairs)
}

/// Serves a `200 application/json` body for exactly `times` exact matches.
async fn mock_get(
    route: &'static str,
    query: &[(&str, &str)],
    body: &'static str,
    times: u64,
) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(route))
        .and(header("user-agent", "algopal/0.1"))
        .and(exact_query(query))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "application/json"))
        .expect(times)
        .mount(&server)
        .await;
    server
}

/// Serves one non-2xx response for exactly one exact match.
async fn mock_status(
    route: &'static str,
    query: &[(&str, &str)],
    status: u16,
    body: &'static str,
) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(route))
        .and(header("user-agent", "algopal/0.1"))
        .and(exact_query(query))
        .respond_with(ResponseTemplate::new(status).set_body_string(body))
        .expect(1)
        .mount(&server)
        .await;
    server
}

/// An adapter pointed at `server`, with a clock frozen at `now_ms`.
fn adapter_at(server: &MockServer, now_ms: i64) -> KrakenRest {
    KrakenRest::with_base_url(server.uri())
        .expect("client builds")
        .with_clock(Arc::new(SimClock::fixed(instant(now_ms))))
}

fn hourly_request(start_ms: i64, end_ms: i64) -> BackfillRequest {
    BackfillRequest::new("BTC/USD", Timeframe::H1, instant(start_ms), instant(end_ms))
}

fn message_of(error: &DataError) -> &str {
    match error {
        DataError::Venue { message, .. } | DataError::Protocol { message } => message,
        other => panic!("expected a venue or protocol error, got {other:?}"),
    }
}

#[tokio::test]
async fn ticker_parses_the_recorded_quote() {
    let server = mock_get(KRAKEN_TICKER_PATH, &[("pair", "XBTUSD")], TICKER_FIXTURE, 1).await;
    let rest = adapter_at(&server, CAPTURE_MS);

    let tick = rest.ticker("BTC/USD").await.expect("ticker");

    assert_eq!(tick.symbol, "BTC/USD");
    assert_eq!(tick.venue, ProviderId::Kraken);
    assert_eq!(tick.bid, Some(price("42560")));
    assert_eq!(tick.ask, Some(price("42560.1")));
    assert_eq!(tick.last, Some(price("42559.4")));
    assert_eq!(
        tick.bid_qty,
        Some(qty("1")),
        "the fractional lot volume (index 2), not the whole-lot count"
    );
    assert_eq!(tick.ask_qty, Some(qty("1")));
    assert_eq!(
        tick.venue_time, None,
        "Kraken Ticker carries no venue timestamp"
    );
    assert_eq!(tick.received_at, instant(CAPTURE_MS));
    assert_eq!(tick.sequence, None);
}

#[tokio::test]
async fn ticker_rejects_a_result_key_that_is_not_the_mapped_pair() {
    // A response keyed `ETHUSD` to a `XBTUSD` request must never be bound to
    // BTC/USD: this is the audit-L3 failure mode in miniature.
    let wrong = r#"{"error":[],"result":{"ETHUSD":{"a":["2000.0","1","1"],"b":["1999.0","1","1"],"c":["1999.5","1"]}}}"#;
    let server = mock_get(KRAKEN_TICKER_PATH, &[("pair", "XBTUSD")], wrong, 1).await;
    let rest = adapter_at(&server, CAPTURE_MS);

    let error = rest
        .ticker("BTC/USD")
        .await
        .expect_err("a foreign result key is a protocol error");
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(message_of(&error).contains("XXBTZUSD"));
    assert!(message_of(&error).contains("XBTUSD") || message_of(&error).contains("ETHUSD"));
}

#[tokio::test]
async fn snapshot_book_parses_the_recorded_depth_in_canonical_order() {
    let server = mock_get(
        KRAKEN_DEPTH_PATH,
        &[("pair", "XBTUSD"), ("count", "10")],
        DEPTH_FIXTURE,
        1,
    )
    .await;
    let rest = adapter_at(&server, CAPTURE_MS);

    let book = rest
        .snapshot_book("BTC/USD", 10)
        .await
        .expect("book snapshot");

    assert_eq!(book.symbol, "BTC/USD");
    assert_eq!(book.venue, ProviderId::Kraken);
    assert_eq!(book.bid_depth(), 10);
    assert_eq!(book.ask_depth(), 10);
    assert!(book.is_ordered());
    assert_eq!(book.best_bid(), Some(price("42557.8")));
    assert_eq!(book.best_ask(), Some(price("42558.2")));
    assert_eq!(book.bids[0].qty, qty("0.159"));
    assert_eq!(book.asks[0].qty, qty("0.367"));
    assert_eq!(book.bids[9].price, price("42544.6"));
    assert_eq!(book.asks[9].price, price("42565.4"));
    assert_eq!(
        book.venue_time,
        Some(instant(DEPTH_VENUE_TIME_MS)),
        "the newest level stamp, converted from seconds exactly once"
    );
    assert_eq!(book.received_at, instant(CAPTURE_MS));
    assert_eq!(book.sequence, None);
}

#[tokio::test]
async fn snapshot_book_truncates_to_the_requested_depth() {
    // The venue body holds ten levels per side; a `count=5` request must still
    // yield at most five levels, so the adapter's own truncation is exercised
    // even if a venue ignores the cap.
    let server = mock_get(
        KRAKEN_DEPTH_PATH,
        &[("pair", "XBTUSD"), ("count", "5")],
        DEPTH_FIXTURE,
        1,
    )
    .await;
    let rest = adapter_at(&server, CAPTURE_MS);

    let book = rest
        .snapshot_book("BTC/USD", 5)
        .await
        .expect("book snapshot");

    assert_eq!(book.bid_depth(), 5);
    assert_eq!(book.ask_depth(), 5);
    assert_eq!(book.best_bid(), Some(price("42557.8")));
    assert_eq!(book.best_ask(), Some(price("42558.2")));
    assert_eq!(book.bids[4].price, price("42555.2"));
    assert_eq!(book.asks[4].price, price("42560.1"));
}

#[tokio::test]
async fn snapshot_book_rejects_empty_and_crossed_books_as_protocol_errors() {
    let empty = r#"{"error":[],"result":{"XXBTZUSD":{"asks":[],"bids":[]}}}"#;
    let server = mock_get(
        KRAKEN_DEPTH_PATH,
        &[("pair", "XBTUSD"), ("count", "5")],
        empty,
        1,
    )
    .await;
    let rest = adapter_at(&server, CAPTURE_MS);
    let error = rest
        .snapshot_book("BTC/USD", 5)
        .await
        .expect_err("an empty book is not a flat quote");
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(message_of(&error).contains("empty side"));

    let crossed = r#"{"error":[],"result":{"XXBTZUSD":{"asks":[["100.0","1.0",1796513318]],"bids":[["101.0","1.0",1796513318]]}}}"#;
    let server = mock_get(
        KRAKEN_DEPTH_PATH,
        &[("pair", "XBTUSD"), ("count", "5")],
        crossed,
        1,
    )
    .await;
    let rest = adapter_at(&server, CAPTURE_MS);
    let error = rest
        .snapshot_book("BTC/USD", 5)
        .await
        .expect_err("a crossed book is a wire-contract violation");
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(message_of(&error).contains("crossed"));
}

#[tokio::test]
async fn snapshot_book_has_no_venue_time_when_the_venue_omits_level_stamps() {
    let plain = r#"{"error":[],"result":{"XXBTZUSD":{"asks":[["100.5","1.0"],["101.0","2.0"]],"bids":[["99.5","1.0"]]}}}"#;
    let server = mock_get(
        KRAKEN_DEPTH_PATH,
        &[("pair", "XBTUSD"), ("count", "5")],
        plain,
        1,
    )
    .await;
    let rest = adapter_at(&server, CAPTURE_MS);

    let book = rest
        .snapshot_book("BTC/USD", 5)
        .await
        .expect("book snapshot");

    assert_eq!(book.venue_time, None);
    assert_eq!(book.best_bid(), Some(price("99.5")));
    assert_eq!(book.best_ask(), Some(price("100.5")));
}

#[tokio::test]
async fn backfill_parses_recorded_ohlc_and_drops_the_forming_bar() {
    let server = mock_get(
        KRAKEN_OHLC_PATH,
        &[
            ("pair", "XBTUSD"),
            ("interval", "60"),
            ("since", "1795303718"),
        ],
        OHLC_FIXTURE,
        1,
    )
    .await;
    let rest = adapter_at(&server, CAPTURE_MS);

    let bars = rest
        .backfill(&hourly_request(SINCE_MS, CAPTURE_MS))
        .await
        .expect("backfill");

    assert_eq!(
        bars.len(),
        335,
        "the venue returned 336 rows; the last one was still forming"
    );
    assert!(
        bars.iter().all(|bar| bar.is_closed(instant(CAPTURE_MS))),
        "a forming bar reached the caller"
    );
    assert!(
        bars.iter()
            .all(|bar| bar.open_time != instant(FORMING_BAR_OPEN_MS)),
        "the venue's uncommitted final interval must be dropped"
    );
    assert!(
        bars.windows(2)
            .all(|pair| pair[0].open_time < pair[1].open_time),
        "bars must be ascending by open time"
    );

    let first = &bars[0];
    assert_eq!(first.symbol, "BTC/USD");
    assert_eq!(first.venue, ProviderId::Kraken);
    assert_eq!(first.timeframe, Timeframe::H1);
    assert_eq!(first.open_time, instant(FIRST_BAR_OPEN_MS));
    assert_eq!(first.open, price("60089.9"));
    assert_eq!(first.high, price("60221.8"));
    assert_eq!(first.low, price("60028.3"));
    assert_eq!(first.close, price("60087.8"));
    assert_eq!(first.volume, qty("53.28463468"));
    assert_eq!(first.trades, Some(3923));
    assert_eq!(first.received_at, instant(CAPTURE_MS));

    let last = bars.last().expect("at least one closed bar");
    assert_eq!(last.open_time, instant(LAST_CLOSED_BAR_OPEN_MS));
    assert_eq!(last.open, price("43619.3"));
    assert_eq!(last.high, price("43968.6"));
    assert_eq!(last.low, price("42743.5"));
    assert_eq!(last.close, price("42842"));
    assert_eq!(last.volume, qty("305.19825019"));
    assert_eq!(last.trades, Some(7371));
}

#[tokio::test]
async fn backfill_applies_a_half_open_range_and_floors_since_to_seconds() {
    // `start = first bar open` and `start = first bar open + 1 ms` both floor to
    // the same `since` second, so one mock with `expect(2)` proves the
    // seconds conversion and the exact `open_time >= start` filter together.
    let server = mock_get(
        KRAKEN_OHLC_PATH,
        &[
            ("pair", "XBTUSD"),
            ("interval", "60"),
            ("since", "1795305600"),
        ],
        OHLC_FIXTURE,
        2,
    )
    .await;
    let rest = adapter_at(&server, CAPTURE_MS);

    let bars = rest
        .backfill(&hourly_request(FIRST_BAR_OPEN_MS, SECOND_BAR_OPEN_MS))
        .await
        .expect("backfill");
    assert_eq!(bars.len(), 1, "`end` is exclusive: the second bar is out");
    assert_eq!(bars[0].open_time, instant(FIRST_BAR_OPEN_MS));

    let bars = rest
        .backfill(&hourly_request(FIRST_BAR_OPEN_MS + 1, SECOND_BAR_OPEN_MS))
        .await
        .expect("backfill");
    assert!(
        bars.is_empty(),
        "a bar that opens before `start` is outside the request"
    );
}

#[tokio::test]
async fn backfill_keeps_the_newest_bars_when_max_bars_is_set() {
    let server = mock_get(
        KRAKEN_OHLC_PATH,
        &[
            ("pair", "XBTUSD"),
            ("interval", "60"),
            ("since", "1795303718"),
        ],
        OHLC_FIXTURE,
        1,
    )
    .await;
    let rest = adapter_at(&server, CAPTURE_MS);

    let mut request = hourly_request(SINCE_MS, CAPTURE_MS);
    request.max_bars = Some(5);
    let bars = rest.backfill(&request).await.expect("backfill");

    assert_eq!(bars.len(), 5);
    assert_eq!(
        bars[0].open_time,
        instant(1_796_493_600_000),
        "the oldest bars are dropped, keeping the window that ends at `end`"
    );
    assert_eq!(
        bars.last().expect("five bars").open_time,
        instant(LAST_CLOSED_BAR_OPEN_MS)
    );
}

#[tokio::test]
async fn backfill_maps_every_supported_timeframe_to_the_venue_interval() {
    let cases = [
        (Timeframe::M1, "1"),
        (Timeframe::M5, "5"),
        (Timeframe::M15, "15"),
        (Timeframe::H1, "60"),
        (Timeframe::H4, "240"),
        (Timeframe::D1, "1440"),
    ];

    let server = MockServer::start().await;
    for (_, interval) in cases {
        Mock::given(method("GET"))
            .and(path(KRAKEN_OHLC_PATH))
            .and(header("user-agent", "algopal/0.1"))
            .and(exact_query(&[
                ("pair", "XBTUSD"),
                ("interval", interval),
                ("since", "1795303718"),
            ]))
            .respond_with(ResponseTemplate::new(200).set_body_raw(OHLC_FIXTURE, "application/json"))
            .expect(1)
            .mount(&server)
            .await;
    }
    let rest = adapter_at(&server, CAPTURE_MS);

    for (timeframe, interval) in cases {
        let request =
            BackfillRequest::new("BTC/USD", timeframe, instant(SINCE_MS), instant(CAPTURE_MS));
        let result = rest.backfill(&request).await;
        assert!(
            result.is_ok(),
            "{timeframe:?} ({interval}) failed: {result:?}"
        );
    }
}

#[tokio::test]
async fn kraken_error_arrays_map_to_sanitized_venue_errors() {
    let body = r#"{"error":["EQuery:Unknown asset pair"],"result":{}}"#;
    let server = mock_get(KRAKEN_TICKER_PATH, &[("pair", "XBTUSD")], body, 1).await;
    let rest = adapter_at(&server, CAPTURE_MS);

    let error = rest
        .ticker("BTC/USD")
        .await
        .expect_err("an error array is a venue error even on HTTP 200");

    let DataError::Venue { venue, message } = &error else {
        panic!("expected DataError::Venue, got {error:?}");
    };
    assert_eq!(*venue, ProviderId::Kraken);
    assert!(
        message.contains("EQuery:Unknown asset pair"),
        "the venue error text is reported: {message}"
    );
    assert!(!message.contains('\n'), "control characters are stripped");
}

#[tokio::test]
async fn http_failures_map_to_sanitized_venue_errors() {
    let server = mock_status(
        KRAKEN_OHLC_PATH,
        &[
            ("pair", "XBTUSD"),
            ("interval", "60"),
            ("since", "1795303718"),
        ],
        500,
        "upstream\nunavailable  ",
    )
    .await;
    let rest = adapter_at(&server, CAPTURE_MS);

    let error = rest
        .backfill(&hourly_request(SINCE_MS, CAPTURE_MS))
        .await
        .expect_err("HTTP 500 is a venue error");

    let DataError::Venue { venue, message } = &error else {
        panic!("expected DataError::Venue, got {error:?}");
    };
    assert_eq!(*venue, ProviderId::Kraken);
    assert!(message.contains("500"), "the status is reported: {message}");
    assert!(
        message.contains("upstream unavailable"),
        "the body snippet is reported on one line: {message}"
    );
    assert!(!message.contains('\n'), "control characters are stripped");
}

#[tokio::test]
async fn malformed_json_maps_to_a_protocol_error() {
    let server = mock_get(KRAKEN_TICKER_PATH, &[("pair", "XBTUSD")], "{not json", 1).await;
    let rest = adapter_at(&server, CAPTURE_MS);

    let error = rest
        .ticker("BTC/USD")
        .await
        .expect_err("a malformed envelope is a protocol error");
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(message_of(&error).contains("Ticker payload"));
}

#[tokio::test]
async fn unknown_symbols_fail_before_any_request_is_sent() {
    // Port 9 (discard) is never reachable in this test; an attempted request
    // would surface as a venue error instead of the expected invalid request.
    let rest = KrakenRest::with_base_url("http://127.0.0.1:9").expect("client builds");

    let error = rest
        .ticker("BTCUSD")
        .await
        .expect_err("an unmapped symbol is rejected");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbol",
            ..
        }
    ));

    let error = rest
        .snapshot_book("btc/usd", 5)
        .await
        .expect_err("the lookup never normalizes case");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbol",
            ..
        }
    ));

    let error = rest
        .backfill(&BackfillRequest::new(
            "XBT/USD",
            Timeframe::H1,
            instant(SINCE_MS),
            instant(CAPTURE_MS),
        ))
        .await
        .expect_err("WS v1 names are not internal symbols");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbol",
            ..
        }
    ));
}

#[tokio::test]
async fn snapshot_book_rejects_depth_zero_and_depths_beyond_the_venue_cap() {
    let rest = KrakenRest::with_base_url("http://127.0.0.1:9").expect("client builds");

    let error = rest
        .snapshot_book("BTC/USD", 0)
        .await
        .expect_err("depth zero is invalid");
    assert!(matches!(
        error,
        DataError::InvalidRequest { field: "depth", .. }
    ));

    let error = rest
        .snapshot_book("BTC/USD", MAX_DEPTH + 1)
        .await
        .expect_err("Kraken Depth caps each side at 500 levels");
    assert!(matches!(
        error,
        DataError::InvalidRequest { field: "depth", .. }
    ));
    assert!(error.to_string().contains("500"));
}

#[tokio::test]
async fn subscribe_is_unsupported_because_rest_does_not_stream() {
    let rest = KrakenRest::with_base_url("http://127.0.0.1:9").expect("client builds");
    let (sink, _events) = mpsc::channel(4);
    let (_shutdown_tx, shutdown) = watch::channel(false);

    let error = rest
        .subscribe(&["BTC/USD".to_owned()], sink, shutdown)
        .await
        .expect_err("REST cannot stream");

    assert!(matches!(
        error,
        DataError::UnsupportedCapability {
            capability: Capability::Streaming
        }
    ));
}

#[test]
fn capabilities_report_book_and_candles_only() {
    let capabilities = KrakenRest::new().expect("client builds").capabilities();

    assert!(capabilities.book);
    assert!(capabilities.candles);
    assert!(!capabilities.trades, "trades are P2-T05 (WS v2)");
    assert!(!capabilities.streaming);
    assert!(!capabilities.funding, "Kraken Spot has no funding rate");
    assert!(!capabilities.open_interest);
    assert!(!capabilities.unofficial);
    assert!(!capabilities.supports(Capability::Streaming));
}

#[test]
fn base_url_is_the_production_public_api_and_trailing_slashes_are_trimmed() {
    assert_eq!(
        KrakenRest::new().expect("client builds").base_url(),
        "https://api.kraken.com"
    );
    assert_eq!(
        KrakenRest::with_base_url("http://127.0.0.1:1234/")
            .expect("client builds")
            .base_url(),
        "http://127.0.0.1:1234",
        "a trailing slash is trimmed once at construction"
    );
}

#[test]
fn every_internal_symbol_maps_to_a_unique_recorded_asset_pairs_entry() {
    let payload: Value = serde_json::from_str(ASSET_PAIRS_FIXTURE).expect("fixture is JSON");
    assert_eq!(payload["error"], json!([]));
    let result = payload["result"].as_object().expect("result is an object");

    assert_eq!(
        result.len(),
        KRAKEN_PAIRS.len(),
        "the fixture and the map cover the same nine pairs"
    );

    for entry in KRAKEN_PAIRS {
        let wire = result.get(entry.result_key).unwrap_or_else(|| {
            panic!(
                "{} maps to {}, which the recorded AssetPairs response does not list",
                entry.symbol, entry.result_key
            )
        });
        assert_eq!(
            wire["altname"], entry.pair,
            "{} must request the altname",
            entry.symbol
        );
        assert_eq!(wire["status"], "online", "{} is not online", entry.symbol);
        let wsname = wire["wsname"].as_str().expect("wsname is a string");
        assert!(
            wsname.ends_with("/USD"),
            "{} has wsname {wsname:?}, expected a USD pair",
            entry.symbol
        );
        assert_eq!(
            symbol_for_kraken_pair(entry.result_key),
            Some(entry.symbol),
            "the response key must round-trip to the internal symbol"
        );
        assert_eq!(
            symbol_for_kraken_pair(entry.pair),
            Some(entry.symbol),
            "the request pair must round-trip to the internal symbol"
        );
    }

    assert_eq!(
        symbol_for_kraken_pair("XXBTZUSD"),
        Some("BTC/USD"),
        "Kraken's response alias is accepted"
    );
    assert_eq!(
        symbol_for_kraken_pair("ZPAXGZUSD"),
        None,
        "never constructed"
    );
    assert_eq!(symbol_for_kraken_pair("xbtusd"), None, "never case-folded");
}

#[tokio::test]
#[ignore = "queries production Kraken; run with --run-ignored"]
async fn live_smoke_reads_public_production_data() {
    let rest = KrakenRest::new().expect("client builds");

    let tick = rest.ticker("PAXG/USD").await.expect("live ticker");
    assert_eq!(tick.venue, ProviderId::Kraken);
    assert!(tick.bid.is_some() && tick.ask.is_some());

    let book = rest.snapshot_book("PAXG/USD", 5).await.expect("live book");
    assert!(book.bid_depth() > 0 && book.ask_depth() > 0);
    assert!(book.is_ordered());
}
