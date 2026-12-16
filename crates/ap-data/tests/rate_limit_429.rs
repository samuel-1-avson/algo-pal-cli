//! HTTP 429 retry and token-bucket pacing tests for the venue REST adapters.
//!
//! No test here touches the network. `wiremock` serves recorded success
//! payloads after a scripted number of `429` responses, and the elapsed real
//! time is checked from below only (the bucket and backoff can always wait
//! longer on a loaded machine, never shorter).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ap_core::enums::{ProviderId, Timeframe};
use ap_data::kraken::rest::KRAKEN_TICKER_PATH;
use ap_data::{
    BackfillRequest, CoinbaseRest, DataError, HyperliquidRest, KrakenRest, MarketDataSource,
    RatePolicy,
};
use jiff::Timestamp;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// Recorded `l2Book` response, served when the scripted 429s are done.
const HYPERLIQUID_BOOK: &str = include_str!("fixtures/hyperliquid_rest/l2_book_btc.json");

/// Recorded `Ticker` response, served when the scripted 429s are done.
const KRAKEN_TICKER: &str = include_str!("fixtures/kraken_rest/ticker_xbtusd.json");

/// A valid, empty Coinbase candle page: the adapter parses it to zero bars.
const COINBASE_EMPTY_CANDLES: &str = "[]";

/// Serves `failures` consecutive HTTP 429 responses (with an optional
/// `Retry-After` header), then `body` with HTTP 200 and counts every attempt.
#[derive(Debug)]
struct ThrottleThenOk {
    calls: Arc<AtomicUsize>,
    failures: usize,
    retry_after: Option<&'static str>,
    body: &'static str,
}

impl Respond for ThrottleThenOk {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        if self.calls.fetch_add(1, Ordering::SeqCst) < self.failures {
            let template = ResponseTemplate::new(429);
            match self.retry_after {
                Some(value) => template.insert_header("retry-after", value),
                None => template,
            }
        } else {
            ResponseTemplate::new(200).set_body_raw(self.body, "application/json")
        }
    }
}

/// Mounts a [`ThrottleThenOk`] responder on `route` for `http_method`.
async fn mount_throttle(
    server: &MockServer,
    http_method: &str,
    route: &str,
    failures: usize,
    retry_after: Option<&'static str>,
    body: &'static str,
) -> Arc<AtomicUsize> {
    let calls = Arc::new(AtomicUsize::new(0));
    let responder = ThrottleThenOk {
        calls: Arc::clone(&calls),
        failures,
        retry_after,
        body,
    };
    Mock::given(method(http_method))
        .and(path(route))
        .respond_with(responder)
        .mount(server)
        .await;
    calls
}

fn instant(text: &str) -> Timestamp {
    text.parse().expect("test instant is valid")
}

// ---------------------------------------------------------------------------
// Hyperliquid
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rate_limit_429_hyperliquid_retries_after_retry_after_and_returns_success() {
    let server = MockServer::start().await;
    let calls = mount_throttle(&server, "POST", "/info", 1, Some("1"), HYPERLIQUID_BOOK).await;
    let adapter = HyperliquidRest::with_base_url(server.uri())
        .expect("client builds")
        .with_rate_policy(RatePolicy::new(1, Duration::from_millis(1)).with_retry(
            2,
            Duration::from_millis(10),
            Duration::from_millis(60),
        ));

    let started = Instant::now();
    let book = adapter
        .snapshot_book("BTC/USD", 5)
        .await
        .expect("the retry after a 429 succeeds");
    let elapsed = started.elapsed();

    assert_eq!(calls.load(Ordering::SeqCst), 2, "one 429, then one success");
    // The mock says `Retry-After: 1` second, which the policy caps at 60 ms.
    assert!(
        elapsed >= Duration::from_millis(55),
        "the Retry-After wait (capped at 60 ms) must be honoured, waited {elapsed:?}"
    );
    assert!(!book.bids.is_empty(), "the booked bid side is returned");
    assert!(!book.asks.is_empty(), "the booked ask side is returned");
}

#[tokio::test]
async fn rate_limit_429_hyperliquid_gives_up_after_the_configured_retries() {
    let server = MockServer::start().await;
    let calls = mount_throttle(
        &server,
        "POST",
        "/info",
        usize::MAX,
        Some("0"),
        HYPERLIQUID_BOOK,
    )
    .await;
    let adapter = HyperliquidRest::with_base_url(server.uri())
        .expect("client builds")
        .with_rate_policy(RatePolicy::new(1, Duration::from_millis(1)).with_retry(
            2,
            Duration::from_millis(1),
            Duration::from_millis(5),
        ));

    let error = adapter
        .snapshot_book("BTC/USD", 5)
        .await
        .expect_err("a persistent 429 must surface");
    assert!(
        matches!(
            &error,
            DataError::Venue {
                venue: ProviderId::Hyperliquid,
                message
            } if message.contains("HTTP 429")
        ),
        "expected the final HTTP 429 venue error, got {error:?}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "the first attempt plus two retries"
    );
}

// ---------------------------------------------------------------------------
// Kraken
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rate_limit_429_kraken_backs_off_without_retry_after_and_returns_success() {
    let server = MockServer::start().await;
    let calls = mount_throttle(&server, "GET", KRAKEN_TICKER_PATH, 1, None, KRAKEN_TICKER).await;
    let adapter = KrakenRest::with_base_url(server.uri())
        .expect("client builds")
        .with_rate_policy(RatePolicy::new(1, Duration::from_millis(1)).with_retry(
            2,
            Duration::from_millis(25),
            Duration::from_millis(40),
        ));

    let started = Instant::now();
    let tick = adapter
        .ticker("BTC/USD")
        .await
        .expect("the retry after a 429 succeeds");
    let elapsed = started.elapsed();

    assert_eq!(calls.load(Ordering::SeqCst), 2, "one 429, then one success");
    assert!(
        elapsed >= Duration::from_millis(20),
        "without Retry-After the first exponential backoff (25 ms) applies, waited {elapsed:?}"
    );
    assert_eq!(tick.symbol, "BTC/USD");
    assert_eq!(tick.venue, ProviderId::Kraken);
    assert!(tick.bid.is_some(), "the recorded ticker carries a bid");
}

#[tokio::test]
async fn rate_limit_429_kraken_gives_up_after_the_configured_retries() {
    let server = MockServer::start().await;
    let calls = mount_throttle(
        &server,
        "GET",
        KRAKEN_TICKER_PATH,
        usize::MAX,
        None,
        KRAKEN_TICKER,
    )
    .await;
    let adapter = KrakenRest::with_base_url(server.uri())
        .expect("client builds")
        .with_rate_policy(RatePolicy::new(1, Duration::from_millis(1)).with_retry(
            1,
            Duration::from_millis(1),
            Duration::from_millis(4),
        ));

    let error = adapter
        .ticker("BTC/USD")
        .await
        .expect_err("a persistent 429 must surface");
    assert!(
        matches!(
            &error,
            DataError::Venue {
                venue: ProviderId::Kraken,
                message
            } if message.contains("HTTP 429")
        ),
        "expected the final HTTP 429 venue error, got {error:?}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the first attempt plus one retry"
    );
}

#[tokio::test]
async fn rate_limit_429_kraken_token_bucket_spaces_requests_past_the_burst() {
    let server = MockServer::start().await;
    let calls = mount_throttle(&server, "GET", KRAKEN_TICKER_PATH, 0, None, KRAKEN_TICKER).await;
    let adapter = KrakenRest::with_base_url(server.uri())
        .expect("client builds")
        .with_rate_policy(RatePolicy::new(2, Duration::from_millis(90)));

    let started = Instant::now();
    for _ in 0..3 {
        adapter.ticker("BTC/USD").await.expect("ticker succeeds");
    }
    let elapsed = started.elapsed();

    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert!(
        elapsed >= Duration::from_millis(75),
        "the third request must wait for a refilled token (90 ms), waited {elapsed:?}"
    );
}

// ---------------------------------------------------------------------------
// Defaults
// ---------------------------------------------------------------------------

#[test]
fn rate_limit_429_default_policies_pace_at_venue_public_rates() {
    let hyperliquid = HyperliquidRest::new().expect("client builds").rate_policy();
    assert_eq!(
        (hyperliquid.burst, hyperliquid.interval),
        (6, Duration::from_secs(1))
    );
    let kraken = KrakenRest::new().expect("client builds").rate_policy();
    assert_eq!((kraken.burst, kraken.interval), (6, Duration::from_secs(1)));
    let coinbase = CoinbaseRest::new().expect("client builds").rate_policy();
    assert_eq!(
        (coinbase.burst, coinbase.interval),
        (10, Duration::from_millis(100))
    );
    for policy in [hyperliquid, kraken, coinbase] {
        assert_eq!(policy.retries, 3);
        assert_eq!(policy.backoff_base, Duration::from_millis(250));
        assert_eq!(policy.backoff_cap, Duration::from_secs(30));
    }
}

// ---------------------------------------------------------------------------
// Coinbase
// ---------------------------------------------------------------------------

fn coinbase_hourly_request() -> BackfillRequest {
    BackfillRequest::new(
        "BTC/USD",
        Timeframe::H1,
        instant("2026-01-01T00:00:00Z"),
        instant("2026-01-01T06:00:00Z"),
    )
}

#[tokio::test]
async fn rate_limit_429_coinbase_retries_after_retry_after_and_returns_success() {
    let server = MockServer::start().await;
    let calls = mount_throttle(
        &server,
        "GET",
        "/products/BTC-USD/candles",
        1,
        Some("1"),
        COINBASE_EMPTY_CANDLES,
    )
    .await;
    let adapter = CoinbaseRest::with_base_url(server.uri())
        .expect("client builds")
        .with_rate_policy(RatePolicy::new(1, Duration::from_millis(1)).with_retry(
            2,
            Duration::from_millis(10),
            Duration::from_millis(60),
        ));

    let started = Instant::now();
    let bars = adapter
        .backfill(&coinbase_hourly_request())
        .await
        .expect("the retry after a 429 succeeds");
    let elapsed = started.elapsed();

    assert_eq!(calls.load(Ordering::SeqCst), 2, "one 429, then one success");
    assert!(
        elapsed >= Duration::from_millis(55),
        "the Retry-After wait (capped at 60 ms) must be honoured, waited {elapsed:?}"
    );
    assert!(bars.is_empty(), "the empty page parses to zero bars");
}

#[tokio::test]
async fn rate_limit_429_coinbase_gives_up_after_the_configured_retries() {
    let server = MockServer::start().await;
    let calls = mount_throttle(
        &server,
        "GET",
        "/products/BTC-USD/candles",
        usize::MAX,
        Some("0"),
        COINBASE_EMPTY_CANDLES,
    )
    .await;
    let adapter = CoinbaseRest::with_base_url(server.uri())
        .expect("client builds")
        .with_rate_policy(RatePolicy::new(1, Duration::from_millis(1)).with_retry(
            2,
            Duration::from_millis(1),
            Duration::from_millis(5),
        ));

    let error = adapter
        .backfill(&coinbase_hourly_request())
        .await
        .expect_err("a persistent 429 must surface");
    assert!(
        matches!(
            &error,
            DataError::Venue {
                venue: ProviderId::Coinbase,
                message
            } if message.contains("HTTP 429")
        ),
        "expected the final HTTP 429 venue error, got {error:?}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "the first attempt plus two retries"
    );
}
