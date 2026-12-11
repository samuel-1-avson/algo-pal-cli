//! Recorded-fixture tests for the Coinbase Exchange public-candle adapter.
//!
//! No test here touches the network. `wiremock` serves the bodies captured in
//! `tests/fixtures/coinbase/`, and every mock matches the **exact** query the
//! adapter must send (a custom matcher, so an extra or missing parameter fails
//! the test rather than silently passing).
//!
//! The one exception is [`live_smoke_reads_public_production_candles`], which
//! is `#[ignore]`d and only runs on demand.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreadable_literal
)]

use std::sync::Arc;
use std::time::Duration;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Price, Qty, SimClock};
use ap_data::coinbase::{COINBASE_EXCHANGE, COINBASE_PRODUCTS, MIN_PAGE_DELAY};
use ap_data::{BackfillRequest, Capability, CoinbaseRest, DataError, MarketDataSource};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use wiremock::matchers::{header, method, path};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

/// Public response from the 1 h BTC-USD capture (7 rows, 00:00–06:00).
const H1_FIXTURE: &str = include_str!("fixtures/coinbase/candles_btc_usd_1h.json");

/// Public response from the 1 m BTC-USD capture (21 rows, 23:00–23:20).
const M1_FIXTURE: &str = include_str!("fixtures/coinbase/candles_btc_usd_1m.json");

/// Filtered `GET /products` capture for the seven mapped USD products.
const PRODUCTS_FIXTURE: &str = include_str!("fixtures/coinbase/products_usd_online.json");

/// Candle path template, with `{product}` already resolved for BTC.
const BTC_CANDLES_PATH: &str = "/products/BTC-USD/candles";

/// `2026-01-01T00:00:00Z` in Unix milliseconds.
const H1_START_MS: i64 = 1_767_225_600_000;

/// `2026-01-01T06:00:00Z`, the exclusive end of the 1 h request.
const H1_END_MS: i64 = 1_767_247_200_000;

/// `2026-01-01T05:30:00Z`: the 05:00 bar is still forming.
const H1_CLOCK_MS: i64 = 1_767_245_400_000;

/// `2026-12-05T23:00:00Z` in Unix milliseconds.
const M1_START_MS: i64 = 1_796_511_600_000;

/// `2026-12-05T23:20:00Z`, the exclusive end of the 1 m request.
const M1_END_MS: i64 = 1_796_512_800_000;

/// `2026-12-05T23:30:00Z`, after every captured 1 m bar closed.
const M1_CLOCK_MS: i64 = 1_796_513_400_000;

/// End of the first 299-hour page: `2026-01-13T11:00:00Z`.
const PAGE_ONE_END_MS: i64 = H1_START_MS + 299 * 3_600_000;

/// Exclusive end of the 312-hour pagination request: `2026-01-14T00:00:00Z`.
const PAGE_TWO_END_MS: i64 = H1_START_MS + 312 * 3_600_000;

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
/// parameter at a time, which would let a stray parameter slip through.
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
fn adapter_at(server: &MockServer, now_ms: i64) -> CoinbaseRest {
    CoinbaseRest::with_base_url(server.uri())
        .expect("client builds")
        .with_clock(Arc::new(SimClock::fixed(instant(now_ms))))
}

/// The exact query of the recorded 1 h capture.
fn h1_query() -> [(&'static str, &'static str); 3] {
    [
        ("granularity", "3600"),
        ("start", "2026-01-01T00:00:00Z"),
        ("end", "2026-01-01T06:00:00Z"),
    ]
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
async fn backfill_parses_the_recorded_1h_rows_in_ascending_order() {
    let server = mock_get(BTC_CANDLES_PATH, &h1_query(), H1_FIXTURE, 1).await;
    let rest = adapter_at(&server, H1_CLOCK_MS);

    let bars = rest
        .candles(&hourly_request(H1_START_MS, H1_END_MS))
        .await
        .expect("backfill");

    assert_eq!(
        bars.len(),
        5,
        "the fixture holds rows 00:00–06:00; 05:00 is forming and 06:00 is outside the range"
    );
    assert!(
        bars.windows(2)
            .all(|pair| pair[0].open_time < pair[1].open_time),
        "the venue returns newest first; the adapter must sort ascending"
    );
    assert!(
        bars.iter().all(|bar| bar.is_closed(instant(H1_CLOCK_MS))),
        "a forming bar reached the caller"
    );

    let first = &bars[0];
    assert_eq!(first.symbol, "BTC/USD");
    assert_eq!(first.venue, ProviderId::Coinbase);
    assert_eq!(first.timeframe, Timeframe::H1);
    assert_eq!(first.open_time, instant(H1_START_MS));
    // Row: [1767225600, 87456.1, 87699.01, 87497.95, 87650.01, 266.25995143]
    assert_eq!(
        first.open,
        price("87497.95"),
        "column 3 is open, not low (column 1)"
    );
    assert_eq!(first.high, price("87699.01"));
    assert_eq!(first.low, price("87456.1"));
    assert_eq!(first.close, price("87650.01"));
    assert_eq!(first.volume, qty("266.25995143"));
    assert_eq!(first.trades, None, "Coinbase candles carry no trade count");
    assert_eq!(first.received_at, instant(H1_CLOCK_MS));

    let last = &bars[4];
    assert_eq!(last.open_time, instant(H1_START_MS + 4 * 3_600_000));
    assert_eq!(last.open, price("87696.53"));
    assert_eq!(last.high, price("87704"));
    assert_eq!(last.low, price("87361.74"));
    assert_eq!(last.close, price("87418.55"));
    assert_eq!(last.volume, qty("687.39856013"));
}

#[tokio::test]
async fn backfill_uses_the_recorded_1m_page_and_drops_the_row_at_end() {
    let server = mock_get(
        BTC_CANDLES_PATH,
        &[
            ("granularity", "60"),
            ("start", "2026-12-05T23:00:00Z"),
            ("end", "2026-12-05T23:20:00Z"),
        ],
        M1_FIXTURE,
        1,
    )
    .await;
    let rest = adapter_at(&server, M1_CLOCK_MS);

    let request = BackfillRequest::new(
        "BTC/USD",
        Timeframe::M1,
        instant(M1_START_MS),
        instant(M1_END_MS),
    );
    let bars = rest.candles(&request).await.expect("backfill");

    assert_eq!(
        bars.len(),
        20,
        "the venue returned 21 rows; the one opening at `end` is half-open-excluded"
    );
    assert!(
        bars.iter().all(|bar| bar.open_time < instant(M1_END_MS)),
        "a bar opening at `end` reached the caller"
    );
    assert_eq!(bars[0].timeframe, Timeframe::M1);
    assert_eq!(bars[0].open_time, instant(M1_START_MS));
    assert_eq!(bars[0].open, price("42833.53"));
    assert_eq!(bars[0].high, price("42898.29"));
    assert_eq!(bars[0].low, price("42659.39"));
    assert_eq!(bars[0].close, price("42829.63"));
    assert_eq!(bars[0].volume, qty("63.13650123"));
    assert_eq!(bars[19].open_time, instant(M1_START_MS + 19 * 60_000));
}

#[tokio::test]
async fn backfill_pages_with_300_row_windows_without_gaps_or_overlap() {
    // A 312-hour range needs two pages: 299 h + 13 h. The bar opening exactly
    // on the page boundary is served by both responses and must appear once,
    // from the second page.
    let boundary = PAGE_ONE_END_MS;
    // Coinbase timestamps are epoch seconds, so the synthetic rows use
    // `H1_START_MS / 1_000` and stay exact.
    let start_s = H1_START_MS / 1_000;
    let boundary_s = boundary / 1_000;
    let page_one = format!(
        "[[{start_s}, 100.5, 101.5, 100, 101, 1.25],\
          [{}, 101.5, 102.5, 101, 102, 2.5],\
          [{boundary_s}, 108.5, 109.5, 108, 109, 9.5]]",
        start_s + 3_600
    );
    let page_two = format!(
        "[[{boundary_s}, 108.5, 109.5, 108, 109, 9.5],\
          [{}, 109.5, 110.5, 109, 110, 10.5]]",
        boundary_s + 3_600
    );

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(BTC_CANDLES_PATH))
        .and(header("user-agent", "algopal/0.1"))
        .and(exact_query(&[
            ("granularity", "3600"),
            ("start", "2026-01-01T00:00:00Z"),
            ("end", "2026-01-13T11:00:00Z"),
        ]))
        .respond_with(ResponseTemplate::new(200).set_body_string(page_one))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(BTC_CANDLES_PATH))
        .and(header("user-agent", "algopal/0.1"))
        .and(exact_query(&[
            ("granularity", "3600"),
            ("start", "2026-01-13T11:00:00Z"),
            ("end", "2026-01-14T00:00:00Z"),
        ]))
        .respond_with(ResponseTemplate::new(200).set_body_string(page_two))
        .expect(1)
        .mount(&server)
        .await;

    let rest = adapter_at(&server, PAGE_TWO_END_MS + 3_600_000);
    let bars = rest
        .candles(&hourly_request(H1_START_MS, PAGE_TWO_END_MS))
        .await
        .expect("two-page backfill");

    let opens: Vec<i64> = bars
        .iter()
        .map(|bar| bar.open_time.as_millisecond())
        .collect();
    assert_eq!(
        opens,
        vec![
            H1_START_MS,
            H1_START_MS + 3_600_000,
            boundary,
            boundary + 3_600_000
        ],
        "every bar appears exactly once, ascending, across both pages"
    );
}

#[tokio::test]
async fn backfill_keeps_the_newest_bars_when_max_bars_is_set() {
    let server = mock_get(BTC_CANDLES_PATH, &h1_query(), H1_FIXTURE, 1).await;
    let rest = adapter_at(&server, H1_CLOCK_MS);

    let mut request = hourly_request(H1_START_MS, H1_END_MS);
    request.max_bars = Some(2);
    let bars = rest.candles(&request).await.expect("backfill");

    assert_eq!(bars.len(), 2);
    assert_eq!(
        bars[0].open_time,
        instant(H1_START_MS + 3 * 3_600_000),
        "the oldest bars are dropped, keeping the window that ends at `end`"
    );
    assert_eq!(bars[1].open_time, instant(H1_START_MS + 4 * 3_600_000));
}

#[tokio::test]
async fn every_supported_timeframe_maps_to_its_granularity() {
    let cases = [
        (Timeframe::M1, "60", 4_usize),
        (Timeframe::M5, "300", 4),
        (Timeframe::M15, "900", 4),
        (Timeframe::H1, "3600", 4),
        (Timeframe::D1, "86400", 0),
    ];

    let server = MockServer::start().await;
    for (_, granularity, _) in cases {
        Mock::given(method("GET"))
            .and(path(BTC_CANDLES_PATH))
            .and(header("user-agent", "algopal/0.1"))
            .and(exact_query(&[
                ("granularity", granularity),
                ("start", "2026-01-01T00:00:00Z"),
                ("end", "2026-01-01T04:00:00Z"),
            ]))
            .respond_with(ResponseTemplate::new(200).set_body_raw(H1_FIXTURE, "application/json"))
            .expect(1)
            .mount(&server)
            .await;
    }
    let rest = adapter_at(&server, H1_CLOCK_MS);

    for (timeframe, granularity, expected) in cases {
        let request = BackfillRequest::new(
            "BTC/USD",
            timeframe,
            instant(H1_START_MS),
            instant(H1_START_MS + 4 * 3_600_000),
        );
        let bars = rest.candles(&request).await.expect("timeframe maps");
        assert_eq!(
            bars.len(),
            expected,
            "{timeframe:?} ({granularity}) returned the wrong number of closed bars"
        );
    }
}

#[tokio::test]
async fn backfill_rejects_unknown_symbols_and_h4_before_any_request() {
    // Port 9 (discard) is never reachable; an attempted request would surface
    // as a venue error instead of the expected invalid request.
    let rest = CoinbaseRest::with_base_url("http://127.0.0.1:9").expect("client builds");

    for symbol in ["EUR/USD", "GBP/USD", "BTC-USD", "btc/usd", "BTC"] {
        let error = rest
            .candles(&BackfillRequest::new(
                symbol,
                Timeframe::H1,
                instant(H1_START_MS),
                instant(H1_END_MS),
            ))
            .await
            .expect_err("an unmapped symbol is rejected");
        assert!(
            matches!(
                error,
                DataError::InvalidRequest {
                    field: "symbol",
                    ..
                }
            ),
            "{symbol:?} must be rejected"
        );
    }

    let error = rest
        .candles(&BackfillRequest::new(
            "BTC/USD",
            Timeframe::H4,
            instant(H1_START_MS),
            instant(H1_END_MS),
        ))
        .await
        .expect_err("H4 has no Coinbase granularity");
    let DataError::InvalidRequest { field, reason } = &error else {
        panic!("expected an invalid timeframe, got {error:?}");
    };
    assert_eq!(*field, "timeframe");
    assert!(reason.contains("H4"), "{reason}");
}

#[tokio::test]
async fn backfill_rejects_a_range_that_needs_too_many_pages() {
    let rest = CoinbaseRest::with_base_url("http://127.0.0.1:9").expect("client builds");

    let error = rest
        .candles(&BackfillRequest::new(
            "BTC/USD",
            Timeframe::H1,
            "2000-01-01T00:00:00Z"
                .parse::<Timestamp>()
                .expect("instant"),
            "2100-01-01T00:00:00Z"
                .parse::<Timestamp>()
                .expect("instant"),
        ))
        .await
        .expect_err("a century of hourly bars exceeds the page cap");
    let DataError::InvalidRequest { field, reason } = &error else {
        panic!("expected a range error, got {error:?}");
    };
    assert_eq!(*field, "range");
    assert!(reason.contains("2000"), "{reason}");
}

#[tokio::test]
async fn malformed_rows_are_protocol_errors() {
    let short = "[[1767225600, 87416.03, 87580.49, 87418.55, 87534.01]]";
    let server = mock_get(BTC_CANDLES_PATH, &h1_query(), short, 1).await;
    let rest = adapter_at(&server, H1_CLOCK_MS);

    let error = rest
        .candles(&hourly_request(H1_START_MS, H1_END_MS))
        .await
        .expect_err("a five-field row is malformed");
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(message_of(&error).contains("row 0"), "{error}");

    let envelope = r#"{"message":"granularity too small"}"#;
    let server = mock_get(BTC_CANDLES_PATH, &h1_query(), envelope, 1).await;
    let rest = adapter_at(&server, H1_CLOCK_MS);
    let error = rest
        .candles(&hourly_request(H1_START_MS, H1_END_MS))
        .await
        .expect_err("an error object is not a row array");
    assert!(matches!(error, DataError::Protocol { .. }));
}

#[tokio::test]
async fn http_failures_map_to_sanitized_venue_errors() {
    let server = mock_status(
        BTC_CANDLES_PATH,
        &h1_query(),
        500,
        "upstream\nunavailable  ",
    )
    .await;
    let rest = adapter_at(&server, H1_CLOCK_MS);

    let error = rest
        .candles(&hourly_request(H1_START_MS, H1_END_MS))
        .await
        .expect_err("HTTP 500 is a venue error");

    let DataError::Venue { venue, message } = &error else {
        panic!("expected DataError::Venue, got {error:?}");
    };
    assert_eq!(*venue, ProviderId::Coinbase);
    assert!(message.contains("500"), "the status is reported: {message}");
    assert!(
        message.contains("upstream unavailable"),
        "the body snippet is reported on one line: {message}"
    );
    assert!(!message.contains('\n'), "control characters are stripped");
}

#[tokio::test]
async fn capabilities_are_candles_only_and_streaming_and_book_are_unsupported() {
    let rest = CoinbaseRest::with_base_url("http://127.0.0.1:9").expect("client builds");
    let capabilities = rest.capabilities();

    assert!(capabilities.candles);
    assert!(!capabilities.book);
    assert!(!capabilities.trades);
    assert!(!capabilities.streaming);
    assert!(!capabilities.funding);
    assert!(!capabilities.open_interest);
    assert!(
        !capabilities.unofficial,
        "Coinbase Exchange is an official public venue, not an unofficial scrape"
    );
    assert!(capabilities.supports(Capability::Candles));
    assert!(!capabilities.supports(Capability::Book));

    let (sink, _events) = mpsc::channel(4);
    let (_shutdown_tx, shutdown) = watch::channel(false);
    let error = rest
        .subscribe(&["BTC/USD".to_owned()], sink, shutdown)
        .await
        .expect_err("the seeder never streams");
    assert!(matches!(
        error,
        DataError::UnsupportedCapability {
            capability: Capability::Streaming
        }
    ));

    let error = rest
        .snapshot_book("BTC/USD", 5)
        .await
        .expect_err("the seeder serves no book");
    assert!(matches!(
        error,
        DataError::UnsupportedCapability {
            capability: Capability::Book
        }
    ));
}

#[test]
fn every_mapped_product_is_an_online_usd_product_in_the_recorded_listing() {
    let listing: Value = serde_json::from_str(PRODUCTS_FIXTURE).expect("fixture is JSON");
    let products = listing.as_array().expect("products is an array");

    assert!(!products.is_empty(), "the excerpt records the P2 products");
    for entry in products {
        let product = entry["id"].as_str().expect("id is a string");
        assert_eq!(entry["status"], "online", "{product} is not online");
        assert_eq!(
            entry["quote_currency"], "USD",
            "{product} is not a USD pair"
        );
        assert_eq!(entry["trading_disabled"], false, "{product} is disabled");
        let base = entry["base_currency"].as_str().expect("base is a string");
        let symbol = format!("{base}/USD");
        assert_eq!(
            CoinbaseRest::product_for_symbol(&symbol).expect("the symbol maps"),
            product,
            "{symbol} must map to {product}"
        );
        assert!(
            COINBASE_PRODUCTS.contains(&(symbol.as_str(), product)),
            "{symbol} is missing from COINBASE_PRODUCTS"
        );
    }

    assert_eq!(
        CoinbaseRest::product_for_symbol("BTC/USD").expect("BTC maps"),
        "BTC-USD"
    );
    assert_eq!(
        CoinbaseRest::product_for_symbol("ETH/USD").expect("ETH maps"),
        "ETH-USD"
    );
    assert!(CoinbaseRest::product_for_symbol("EUR/USD").is_err());
    assert!(CoinbaseRest::product_for_symbol("GBP/USD").is_err());
}

#[test]
fn base_url_defaults_to_production_and_trailing_slashes_are_trimmed() {
    assert_eq!(
        CoinbaseRest::new().expect("client builds").base_url(),
        COINBASE_EXCHANGE
    );
    assert_eq!(
        CoinbaseRest::with_base_url("http://127.0.0.1:1234/")
            .expect("client builds")
            .base_url(),
        "http://127.0.0.1:1234",
        "a trailing slash is trimmed once at construction"
    );
}

#[test]
fn page_delay_is_never_below_the_public_rate_limit_floor() {
    assert_eq!(
        CoinbaseRest::new().expect("client builds").page_delay(),
        MIN_PAGE_DELAY
    );
    assert_eq!(
        CoinbaseRest::new()
            .expect("client builds")
            .with_page_delay(Duration::ZERO)
            .page_delay(),
        MIN_PAGE_DELAY,
        "a caller cannot page faster than 150 ms"
    );
    assert_eq!(
        CoinbaseRest::new()
            .expect("client builds")
            .with_page_delay(Duration::from_secs(1))
            .page_delay(),
        Duration::from_secs(1)
    );
}

#[tokio::test]
#[ignore = "queries production Coinbase; run with --run-ignored"]
async fn live_smoke_reads_public_production_candles() {
    let rest = CoinbaseRest::new().expect("client builds");
    let now = Timestamp::now();
    let start = now
        .checked_sub(SignedDuration::from_hours(6))
        .expect("six hours before now");

    let request = BackfillRequest::new("BTC/USD", Timeframe::H1, start, now);
    let bars = rest.candles(&request).await.expect("live candles");

    assert!(
        !bars.is_empty(),
        "no hourly BTC/USD bars in the last six hours"
    );
    assert_eq!(bars[0].venue, ProviderId::Coinbase);
    assert!(bars.iter().all(|bar| bar.is_closed(now)));
    assert!(
        bars.windows(2)
            .all(|pair| pair[0].open_time < pair[1].open_time),
        "live bars must be ascending"
    );
}
