//! Recorded-fixture and pure-function tests for the Yahoo chart v8 adapter.
//!
//! No test here touches the network by default. `wiremock` serves the bodies
//! captured in `tests/fixtures/yahoo/`, and every mock matches the exact path,
//! user agent, and query the adapter must send. The only exception is
//! [`live_smoke_reads_public_chart_data`], which is `#[ignore]`d and runs on
//! demand.
//!
//! The 4h tests are deterministic: bars are constructed with explicit open
//! times and the caller supplies `now`, so no assertion depends on the host's
//! wall clock or local time zone.

#![cfg(feature = "unofficial-sources")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreadable_literal
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Clock, Price, Qty, SimClock};
use ap_data::yahoo::{
    YAHOO_DISCLAIMER, YAHOO_INSTRUMENTS, YahooChart, YahooPacing, YahooRange, YahooSession,
    aggregate_session_4h, yahoo_instrument,
};
use ap_data::{BackfillRequest, Bar, Capability, DataError, MarketDataSource};
use jiff::Timestamp;
use jiff::civil::time;
use jiff::tz::TimeZone;
use serde_json::Value;
use wiremock::matchers::{header, method, path};
use wiremock::{Match, Mock, MockServer, Request, Respond, ResponseTemplate};

/// Public `range=5d&interval=1h` response for SPY.
const SPY_1H_FIXTURE: &str = include_str!("fixtures/yahoo/spy_1h_range_5d.json");

/// Public `range=5d&interval=1h` response for BTC-USD.
const BTC_1H_FIXTURE: &str = include_str!("fixtures/yahoo/btc_1h_range_5d.json");

/// Public `period1/period2&interval=1h` response across the 2026 US DST change.
const SPY_DST_FIXTURE: &str = include_str!("fixtures/yahoo/spy_1h_dst_2026.json");

/// Public `range=1mo&interval=1d` response for SPY.
const SPY_1D_FIXTURE: &str = include_str!("fixtures/yahoo/spy_1d_range_1mo.json");

/// A Yahoo `chart.error` payload served with HTTP 404.
const NOT_FOUND_BODY: &str = r#"{"chart":{"result":null,"error":{"code":"Not Found","description":"No data found, symbol may be delisted"}}}"#;

fn ts(text: &str) -> Timestamp {
    text.parse().expect("fixture instant is valid RFC 3339")
}

fn new_york() -> TimeZone {
    TimeZone::get("America/New_York").expect("tzdb has America/New_York")
}

/// Response pacing that keeps wiremock tests fast without changing semantics.
fn fast_pacing() -> YahooPacing {
    YahooPacing {
        min_spacing: Duration::ZERO,
        max_attempts: 1,
        base_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(5),
        throttle_streak_limit: 3,
    }
}

fn client_at(server: &MockServer, clock: &Arc<SimClock>) -> YahooChart {
    let concrete: Arc<SimClock> = Arc::clone(clock);
    let clock: Arc<dyn Clock> = concrete;
    YahooChart::with_base_url(server.uri())
        .expect("client builds")
        .with_clock(clock)
        .with_pacing(fast_pacing())
}

fn client_with_pacing(
    server: &MockServer,
    clock: &Arc<SimClock>,
    pacing: YahooPacing,
) -> YahooChart {
    let concrete: Arc<SimClock> = Arc::clone(clock);
    let clock: Arc<dyn Clock> = concrete;
    YahooChart::with_base_url(server.uri())
        .expect("client builds")
        .with_clock(clock)
        .with_pacing(pacing)
}

/// Matches a request whose query is exactly `expected`: same names, same
/// values, nothing extra.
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

fn chart_path(yahoo_symbol: &str) -> String {
    format!("/v8/finance/chart/{yahoo_symbol}")
}

async fn mount_chart(
    server: &MockServer,
    yahoo_symbol: &str,
    pairs: &[(&str, &str)],
    status: u16,
    body: &'static str,
    times: u64,
) {
    Mock::given(method("GET"))
        .and(path(chart_path(yahoo_symbol)))
        .and(header("user-agent", "algopal/0.1"))
        .and(exact_query(pairs))
        .respond_with(ResponseTemplate::new(status).set_body_raw(body, "application/json"))
        .expect(times)
        .mount(server)
        .await;
}

/// Serves `failures` consecutive HTTP 429 responses, then `body` with 200.
#[derive(Debug)]
struct ThrottleThenOk {
    calls: Arc<AtomicUsize>,
    failures: usize,
    body: &'static str,
}

impl Respond for ThrottleThenOk {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        if self.calls.fetch_add(1, Ordering::SeqCst) < self.failures {
            ResponseTemplate::new(429).insert_header("retry-after", "0")
        } else {
            ResponseTemplate::new(200).set_body_raw(self.body, "application/json")
        }
    }
}

/// A 1h bar with deliberately simple prices and a fixed volume.
fn h1(symbol: &str, open: Timestamp, base: i64) -> Bar {
    Bar {
        symbol: symbol.to_owned(),
        venue: ProviderId::YahooFinance,
        timeframe: Timeframe::H1,
        open_time: open,
        open: Price::try_from(base.to_string().as_str()).unwrap(),
        high: Price::try_from((base + 2).to_string().as_str()).unwrap(),
        low: Price::try_from((base - 1).to_string().as_str()).unwrap(),
        close: Price::try_from((base + 1).to_string().as_str()).unwrap(),
        volume: Qty::try_from("10").unwrap(),
        trades: None,
        received_at: open,
    }
}

/// Seven consecutive hourly bars for a US regular session opened at `open`.
fn us_session(symbol: &str, open: Timestamp, base: i64) -> Vec<Bar> {
    (0..7)
        .map(|index| {
            h1(
                symbol,
                open.checked_add(jiff::SignedDuration::from_hours(index))
                    .unwrap(),
                base + index,
            )
        })
        .collect()
}

fn session_open(session: YahooSession, instant: Timestamp) -> Option<(Timestamp, Timestamp)> {
    session.window(instant)
}

// ---------------------------------------------------------------------------
// Query shape
// ---------------------------------------------------------------------------

#[tokio::test]
async fn range_query_is_exact() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    mount_chart(
        &server,
        "SPY",
        &[
            ("interval", "1h"),
            ("range", "5d"),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        200,
        SPY_1H_FIXTURE,
        1,
    )
    .await;

    let bars = chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect("fixture parses");

    // 36 timestamps in the response: 35 session bars plus the 16:00 ET close
    // marker, which opens at the session close and is dropped.
    assert_eq!(bars.len(), 35);
    assert_eq!(bars[0].open_time, ts("2026-11-30T14:30:00Z"));
    assert_eq!(bars[34].open_time, ts("2026-12-04T20:30:00Z"));
    assert!(bars.iter().all(|bar| bar.symbol == "SPY"));
    assert!(bars.iter().all(|bar| bar.venue == ProviderId::YahooFinance));
    assert!(bars.iter().all(|bar| bar.timeframe == Timeframe::H1));
    assert!(
        bars.windows(2)
            .all(|window| window[0].open_time < window[1].open_time)
    );
}

#[tokio::test]
async fn period_query_is_exact_and_supports_daily_bars() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    let start = ts("2026-11-04T00:00:00Z");
    let end = ts("2026-12-05T00:00:00Z");
    let period1 = start.as_second().to_string();
    let period2 = end.as_second().to_string();
    mount_chart(
        &server,
        "SPY",
        &[
            ("interval", "1d"),
            ("period1", period1.as_str()),
            ("period2", period2.as_str()),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        200,
        SPY_1D_FIXTURE,
        1,
    )
    .await;

    let request = BackfillRequest::new("SPY", Timeframe::D1, start, end);
    let bars = chart.backfill(&request).await.expect("fixture parses");

    // The fixture holds 21 daily bars from 2026-11-05 through 2026-12-04.
    assert_eq!(bars.len(), 21);
    assert_eq!(bars[0].open_time, ts("2026-11-05T14:30:00Z"));
    assert_eq!(bars[20].open_time, ts("2026-12-04T14:30:00Z"));
    assert!(bars.iter().all(|bar| bar.timeframe == Timeframe::D1));
}

// ---------------------------------------------------------------------------
// Parsing, nulls, closed bars, range, cap
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fixture_parse_skips_null_and_forming_rows() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    mount_chart(
        &server,
        "BTC-USD",
        &[
            ("interval", "1h"),
            ("range", "5d"),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        200,
        BTC_1H_FIXTURE,
        1,
    )
    .await;

    let bars = chart
        .fetch_range("BTC/USD", Timeframe::H1, YahooRange::D5)
        .await
        .expect("fixture parses");

    // 99 timestamp slots, 4 rows with null OHLCV, 1 forming bar at 01:00:52.
    assert_eq!(bars.len(), 94);
    assert!(bars.iter().all(|bar| bar.volume >= Qty::ZERO));
    assert!(bars.iter().all(|bar| bar.high >= bar.low));
    assert!(
        bars.iter()
            .all(|bar| bar.is_closed(ts("2026-12-06T02:00:00Z")))
    );

    let opens: Vec<Timestamp> = bars.iter().map(|bar| bar.open_time).collect();
    assert!(opens.contains(&ts("2026-12-05T20:00:00Z")));
    assert!(!opens.contains(&ts("2026-12-05T21:00:00Z")));
    assert!(!opens.contains(&ts("2026-12-05T22:00:00Z")));
    assert!(!opens.contains(&ts("2026-12-05T23:00:00Z")));
    assert!(opens.contains(&ts("2026-12-06T00:00:00Z")));
    assert!(!opens.contains(&ts("2026-12-06T01:00:00Z")));
}

#[tokio::test]
async fn half_open_range_excludes_end_and_includes_start_boundary() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    let start = ts("2026-12-02T16:30:00Z");
    let end = ts("2026-12-02T20:30:00Z");
    let period1 = start.as_second().to_string();
    let period2 = end.as_second().to_string();
    mount_chart(
        &server,
        "SPY",
        &[
            ("interval", "1h"),
            ("period1", period1.as_str()),
            ("period2", period2.as_str()),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        200,
        SPY_1H_FIXTURE,
        1,
    )
    .await;

    let request = BackfillRequest::new("SPY", Timeframe::H1, start, end);
    let bars = chart.backfill(&request).await.expect("fixture parses");

    assert_eq!(bars.len(), 4);
    assert_eq!(bars[0].open_time, start);
    assert_eq!(bars[3].open_time, ts("2026-12-02T19:30:00Z"));
    assert!(!bars.iter().any(|bar| bar.open_time == end));
}

#[tokio::test]
async fn closed_only_drops_the_last_forming_bar() {
    let server = MockServer::start().await;
    // 20:45 UTC is 15:45 ET: the 15:30 ET hourly bar is still forming, the
    // 14:30 ET bar closed at 20:30 UTC.
    let now = ts("2026-12-04T20:45:00Z");
    let clock = Arc::new(SimClock::new(now));
    let chart = client_at(&server, &clock);

    let start = ts("2026-12-04T00:00:00Z");
    let end = ts("2026-12-05T00:00:00Z");
    let period1 = start.as_second().to_string();
    let period2 = end.as_second().to_string();
    mount_chart(
        &server,
        "SPY",
        &[
            ("interval", "1h"),
            ("period1", period1.as_str()),
            ("period2", period2.as_str()),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        200,
        SPY_1H_FIXTURE,
        1,
    )
    .await;

    let request = BackfillRequest::new("SPY", Timeframe::H1, start, end);
    let bars = chart.backfill(&request).await.expect("fixture parses");

    assert_eq!(bars.len(), 6);
    assert_eq!(bars[0].open_time, ts("2026-12-04T14:30:00Z"));
    assert_eq!(bars[5].open_time, ts("2026-12-04T19:30:00Z"));
    assert!(bars.iter().all(|bar| bar.is_closed(now)));
}

#[tokio::test]
async fn range_older_than_the_venue_horizon_returns_empty_without_network() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    let request = BackfillRequest::new(
        "SPY",
        Timeframe::H1,
        ts("2018-01-01T00:00:00Z"),
        ts("2018-02-01T00:00:00Z"),
    );
    let bars = chart.backfill(&request).await.expect("no network needed");
    assert!(bars.is_empty());
    assert!(
        server
            .received_requests()
            .await
            .expect("wiremock records requests")
            .is_empty()
    );
}

#[tokio::test]
async fn max_bars_keeps_the_newest_bars() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    let start = ts("2026-11-30T00:00:00Z");
    let end = ts("2026-12-05T00:00:00Z");
    let period1 = start.as_second().to_string();
    let period2 = end.as_second().to_string();
    mount_chart(
        &server,
        "SPY",
        &[
            ("interval", "1h"),
            ("period1", period1.as_str()),
            ("period2", period2.as_str()),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        200,
        SPY_1H_FIXTURE,
        1,
    )
    .await;

    let mut request = BackfillRequest::new("SPY", Timeframe::H1, start, end);
    request.max_bars = Some(5);
    let bars = chart.backfill(&request).await.expect("fixture parses");

    assert_eq!(bars.len(), 5);
    assert_eq!(bars[0].open_time, ts("2026-12-04T16:30:00Z"));
    assert_eq!(bars[4].open_time, ts("2026-12-04T20:30:00Z"));
}

// ---------------------------------------------------------------------------
// Session-correct 4h aggregation (audit L2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn us_equities_4h_is_rejected_before_the_network() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    let start = ts("2026-12-01T00:00:00Z");
    let end = ts("2026-12-02T00:00:00Z");
    // No mock is mounted: the adapter must reject H4 before any request.

    let request = BackfillRequest::new("SPY", Timeframe::H4, start, end);
    let error = chart
        .backfill(&request)
        .await
        .expect_err("US equities have no strict 4h series");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "timeframe",
            ..
        }
    ));
    let requests = server
        .received_requests()
        .await
        .expect("request journal is readable");
    assert!(
        requests.is_empty(),
        "H4 must be rejected before any Yahoo request"
    );
}

#[tokio::test]
async fn crypto_4h_uses_utc_buckets_and_skips_incomplete_ones() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    let start = ts("2026-12-02T00:00:00Z");
    let end = ts("2026-12-06T00:00:00Z");
    let period1 = start.as_second().to_string();
    let period2 = end.as_second().to_string();
    mount_chart(
        &server,
        "BTC-USD",
        &[
            ("interval", "1h"),
            ("period1", period1.as_str()),
            ("period2", period2.as_str()),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        200,
        BTC_1H_FIXTURE,
        1,
    )
    .await;

    let request = BackfillRequest::new("BTC/USD", Timeframe::H4, start, end);
    let bars = chart.backfill(&request).await.expect("fixture aggregates");

    assert_eq!(bars.len(), 23);
    assert_eq!(bars[0].open_time, ts("2026-12-02T00:00:00Z"));
    assert_eq!(bars[22].open_time, ts("2026-12-05T16:00:00Z"));
    for bar in &bars {
        let local = bar.open_time.to_zoned(TimeZone::UTC).datetime();
        assert_eq!(local.minute(), 0);
        assert_eq!(local.hour() % 4, 0);
    }
    let opens: Vec<Timestamp> = bars.iter().map(|bar| bar.open_time).collect();
    assert!(!opens.contains(&ts("2026-12-05T20:00:00Z")));
    assert!(!opens.contains(&ts("2026-12-06T00:00:00Z")));

    // 12:00–16:00 UTC on 2026-12-02.
    let bucket = bars
        .iter()
        .find(|bar| bar.open_time == ts("2026-12-02T12:00:00Z"))
        .expect("the 12:00 UTC bucket is complete");
    assert_eq!(bucket.open, Price::try_from("59949.94140625").unwrap());
    assert_eq!(bucket.high, Price::try_from("60083.41015625").unwrap());
    assert_eq!(bucket.low, Price::try_from("59167.9296875").unwrap());
    assert_eq!(bucket.close, Price::try_from("59638.3203125").unwrap());
    assert_eq!(bucket.volume, Qty::try_from("639510528").unwrap());
}

#[test]
fn us_session_4h_never_merges_overnight_or_weekend() {
    let friday_open = ts("2026-12-04T14:30:00Z");
    let monday_open = ts("2026-12-07T14:30:00Z");
    let mut bars = us_session("SPY", friday_open, 100);
    bars.extend(us_session("SPY", monday_open, 200));
    // Thursday evening and pre-market bars are outside the session.
    bars.push(h1("SPY", ts("2026-12-04T02:00:00Z"), 50));
    bars.push(h1("SPY", ts("2026-12-04T09:00:00Z"), 60));
    bars.push(h1("SPY", ts("2026-12-07T09:00:00Z"), 70));
    let now = ts("2026-12-08T00:00:00Z");

    let out = aggregate_session_4h(&bars, YahooSession::UsEquities, now).expect("aggregates");

    assert_eq!(out.len(), 4);
    assert_eq!(out[0].open_time, ts("2026-12-04T14:30:00Z"));
    assert_eq!(out[1].open_time, ts("2026-12-04T18:30:00Z"));
    assert_eq!(out[2].open_time, ts("2026-12-07T14:30:00Z"));
    assert_eq!(out[3].open_time, ts("2026-12-07T18:30:00Z"));
    // Nothing between Friday's close and Monday's open.
    assert!(
        !out.iter()
            .any(|bar| bar.open_time > ts("2026-12-04T18:30:00Z")
                && bar.open_time < ts("2026-12-07T14:30:00Z"))
    );
}

#[test]
fn four_hour_buckets_follow_local_time_across_dst() {
    // 2026-10-30 is the last Friday before the US fall-back on 2026-11-01.
    let before = us_session("SPY", ts("2026-10-30T13:30:00Z"), 100);
    // 2026-11-02 is the first Monday after it.
    let after = us_session("SPY", ts("2026-11-02T14:30:00Z"), 200);
    let mut bars = before;
    bars.extend(after);

    let out = aggregate_session_4h(&bars, YahooSession::UsEquities, ts("2026-11-03T00:00:00Z"))
        .expect("aggregates");

    assert_eq!(out.len(), 4);
    let expected_opens = [
        "2026-10-30T13:30:00Z",
        "2026-10-30T17:30:00Z",
        "2026-11-02T14:30:00Z",
        "2026-11-02T18:30:00Z",
    ];
    let expected_local = [time(9, 30, 0, 0), time(13, 30, 0, 0)];
    for (index, expected) in expected_opens.iter().enumerate() {
        assert_eq!(out[index].open_time, ts(expected));
        let local = out[index].open_time.to_zoned(new_york()).datetime().time();
        assert_eq!(local, expected_local[index % 2]);
    }
    // The UTC open moves by one hour; the local anchor does not.
    let first_offset = out[0].open_time.to_zoned(new_york()).offset().seconds();
    let third_offset = out[2].open_time.to_zoned(new_york()).offset().seconds();
    assert_eq!(first_offset - third_offset, 3_600);
}

#[test]
fn four_hour_drops_a_bucket_with_a_missing_hour() {
    let open = ts("2026-12-01T14:30:00Z");
    let mut bars = us_session("SPY", open, 100);
    // Remove 17:30 UTC (12:30 ET), the last member of the 09:30–13:30 bucket.
    bars.retain(|bar| bar.open_time != ts("2026-12-01T17:30:00Z"));

    let out = aggregate_session_4h(&bars, YahooSession::UsEquities, ts("2026-12-02T00:00:00Z"))
        .expect("aggregates");

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].open_time, ts("2026-12-01T18:30:00Z"));
}

#[test]
fn four_hour_waits_for_the_bucket_end() {
    let bars = us_session("SPY", ts("2026-12-01T14:30:00Z"), 100);

    let early = aggregate_session_4h(&bars, YahooSession::UsEquities, ts("2026-12-01T18:29:59Z"))
        .expect("aggregates");
    assert!(early.is_empty());

    let at_end = aggregate_session_4h(&bars, YahooSession::UsEquities, ts("2026-12-01T18:30:00Z"))
        .expect("aggregates");
    assert_eq!(at_end.len(), 1);
    assert_eq!(at_end[0].open_time, ts("2026-12-01T14:30:00Z"));
}

#[test]
fn four_hour_rejects_non_hourly_input() {
    let mut bar = h1("SPY", ts("2026-12-01T14:30:00Z"), 100);
    bar.timeframe = Timeframe::H4;
    let error = aggregate_session_4h(&[bar], YahooSession::UsEquities, ts("2026-12-02T00:00:00Z"))
        .expect_err("H4 input is rejected");
    assert!(matches!(
        error,
        DataError::InvalidRequest { field: "bars", .. }
    ));
}

// ---------------------------------------------------------------------------
// Session windows
// ---------------------------------------------------------------------------

#[test]
fn session_specs_are_explicit() {
    assert!(YahooSession::Crypto24x7.supports_4h());
    assert!(YahooSession::FxWeek.supports_4h());
    assert!(!YahooSession::UsEquities.supports_4h());
    assert!(!YahooSession::CmeFutures.supports_4h());

    let equities = YahooSession::UsEquities.spec();
    assert_eq!(equities.timezone, "America/New_York");
    assert_eq!(equities.open, time(9, 30, 0, 0));
    assert_eq!(equities.close, time(16, 0, 0, 0));
    assert!(!equities.all_day);

    let crypto = YahooSession::Crypto24x7.spec();
    assert_eq!(crypto.timezone, "UTC");
    assert!(crypto.all_day);

    let futures = YahooSession::CmeFutures.spec();
    assert_eq!(futures.timezone, "America/Chicago");
    assert_eq!(futures.open, time(17, 0, 0, 0));
    assert_eq!(futures.close, time(16, 0, 0, 0));

    let fx = YahooSession::FxWeek.spec();
    assert_eq!(fx.timezone, "America/New_York");
    assert_eq!(fx.open, time(17, 0, 0, 0));
}

#[test]
fn session_windows_exclude_overnight_weekend_and_breaks() {
    let friday_afternoon = session_open(YahooSession::UsEquities, ts("2026-12-04T20:30:00Z"))
        .expect("Friday 15:30 ET is in session");
    assert_eq!(friday_afternoon.0, ts("2026-12-04T14:30:00Z"));
    assert_eq!(friday_afternoon.1, ts("2026-12-04T21:00:00Z"));

    assert!(session_open(YahooSession::UsEquities, ts("2026-12-04T21:00:00Z")).is_none());
    assert!(session_open(YahooSession::UsEquities, ts("2026-12-05T15:00:00Z")).is_none());

    let crypto = session_open(YahooSession::Crypto24x7, ts("2026-12-02T15:00:00Z"))
        .expect("crypto trades every hour");
    assert_eq!(crypto.0, ts("2026-12-02T00:00:00Z"));
    assert_eq!(crypto.1, ts("2026-12-03T00:00:00Z"));

    // CME: Friday 16:30 America/Chicago is the daily/weekly maintenance gap.
    assert!(session_open(YahooSession::CmeFutures, ts("2026-12-04T22:30:00Z")).is_none());
    let sunday = session_open(YahooSession::CmeFutures, ts("2026-12-06T23:00:00Z"))
        .expect("Sunday 17:00 Chicago opens the week");
    assert_eq!(sunday.0, ts("2026-12-06T23:00:00Z"));
    assert_eq!(sunday.1, ts("2026-12-07T22:00:00Z"));

    // FX: Saturday is closed, Friday 16:59 ET is open, 17:00 ET is closed.
    assert!(session_open(YahooSession::FxWeek, ts("2026-12-05T12:00:00Z")).is_none());
    assert!(session_open(YahooSession::FxWeek, ts("2026-12-04T21:59:00Z")).is_some());
    assert!(session_open(YahooSession::FxWeek, ts("2026-12-04T22:00:00Z")).is_none());
}

// ---------------------------------------------------------------------------
// Symbols and capabilities
// ---------------------------------------------------------------------------

#[test]
fn symbol_table_is_explicit_and_exact() {
    assert_eq!(YAHOO_INSTRUMENTS.len(), 21);
    assert_eq!(yahoo_instrument("SPX").unwrap().yahoo, "^GSPC");
    assert_eq!(yahoo_instrument("NDX").unwrap().yahoo, "^NDX");
    assert_eq!(yahoo_instrument("VIX").unwrap().yahoo, "^VIX");
    assert_eq!(yahoo_instrument("XAU/USD").unwrap().yahoo, "GC=F");
    assert_eq!(yahoo_instrument("WTI/USD").unwrap().yahoo, "CL=F");
    assert_eq!(yahoo_instrument("XAG/USD").unwrap().yahoo, "SI=F");
    assert_eq!(yahoo_instrument("BTC/USD").unwrap().yahoo, "BTC-USD");
    assert_eq!(yahoo_instrument("ETH/USD").unwrap().yahoo, "ETH-USD");
    assert_eq!(yahoo_instrument("SOL/USD").unwrap().yahoo, "SOL-USD");
    assert_eq!(yahoo_instrument("EUR/USD").unwrap().yahoo, "EURUSD=X");
    assert_eq!(yahoo_instrument("USD/JPY").unwrap().yahoo, "JPY=X");
    assert_eq!(yahoo_instrument("USD/CHF").unwrap().canonical, "USDCHF=X");
    assert_eq!(
        yahoo_instrument("SPY").unwrap().session,
        YahooSession::UsEquities
    );
    assert_eq!(
        yahoo_instrument("XAU/USD").unwrap().session,
        YahooSession::CmeFutures
    );
    assert_eq!(
        yahoo_instrument("EUR/USD").unwrap().session,
        YahooSession::FxWeek
    );
    assert_eq!(
        yahoo_instrument("BTC/USD").unwrap().session,
        YahooSession::Crypto24x7
    );
}

#[tokio::test]
async fn unknown_symbol_fails_before_network() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);
    let request = BackfillRequest::new(
        "DOGE/USD",
        Timeframe::H1,
        ts("2026-12-01T00:00:00Z"),
        ts("2026-12-02T00:00:00Z"),
    );

    let error = chart.backfill(&request).await.expect_err("unmapped symbol");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbol",
            ..
        }
    ));
    assert!(
        server
            .received_requests()
            .await
            .expect("wiremock records requests")
            .is_empty()
    );

    // Exact match only: the registry symbol is case-sensitive.
    let error = chart
        .fetch_range("spy", Timeframe::H1, YahooRange::D5)
        .await
        .expect_err("lowercase is not a mapping");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbol",
            ..
        }
    ));
}

#[tokio::test]
async fn capabilities_match_the_chart_contract() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    let capabilities = chart.capabilities();
    assert!(capabilities.candles);
    assert!(capabilities.unofficial);
    assert!(!capabilities.book);
    assert!(!capabilities.trades);
    assert!(!capabilities.streaming);
    assert!(!capabilities.funding);
    assert!(!capabilities.open_interest);
    assert!(capabilities.supports(Capability::Candles));
    assert!(!capabilities.supports(Capability::Book));
}

#[tokio::test]
async fn subscribe_and_book_are_unsupported() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    let (sink, _events) = tokio::sync::mpsc::channel(1);
    let (_shutdown_tx, shutdown) = tokio::sync::watch::channel(false);
    let error = chart
        .subscribe(&["SPY".to_owned()], sink, shutdown)
        .await
        .expect_err("no streaming");
    assert!(matches!(
        error,
        DataError::UnsupportedCapability {
            capability: Capability::Streaming
        }
    ));

    let error = chart.snapshot_book("SPY", 5).await.expect_err("no book");
    assert!(matches!(
        error,
        DataError::UnsupportedCapability {
            capability: Capability::Book
        }
    ));
}

#[test]
fn disclaimer_covers_terms_and_redistribution() {
    assert!(YAHOO_DISCLAIMER.contains("unofficial"));
    assert!(YAHOO_DISCLAIMER.contains("terms of service"));
    assert!(YAHOO_DISCLAIMER.contains("redistribute"));
    assert!(YAHOO_DISCLAIMER.contains("fill price"));
}

// ---------------------------------------------------------------------------
// Errors and rate limiting
// ---------------------------------------------------------------------------

#[tokio::test]
async fn http_error_maps_to_a_sanitized_venue_error() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);
    mount_chart(
        &server,
        "SPY",
        &[
            ("interval", "1h"),
            ("range", "5d"),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        404,
        NOT_FOUND_BODY,
        1,
    )
    .await;

    let error = chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect_err("404 is a venue error");
    let text = error.to_string();
    assert!(text.contains("HTTP 404"));
    assert!(text.contains("No data found"));
    assert!(!text.contains("query1.finance.yahoo.com"));
    assert!(!text.contains(&server.uri()));
}

#[tokio::test]
async fn malformed_payload_maps_to_protocol_errors() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    let body = r#"{"chart":{"result":null,"error":null}}"#;
    mount_chart(
        &server,
        "SPY",
        &[
            ("interval", "1h"),
            ("range", "5d"),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        200,
        body,
        1,
    )
    .await;
    let error = chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect_err("no result is a venue error");
    assert!(matches!(error, DataError::Venue { .. }));
}

#[tokio::test]
async fn mismatched_quote_arrays_are_a_protocol_error() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    let body = r#"{"chart":{"result":[{"meta":{"symbol":"SPY"},"timestamp":[1796049000],"indicators":{"quote":[{"open":[731.83],"high":[],"low":[],"close":[],"volume":[]}]}}],"error":null}}"#;
    mount_chart(
        &server,
        "SPY",
        &[
            ("interval", "1h"),
            ("range", "5d"),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        200,
        body,
        1,
    )
    .await;

    let error = chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect_err("mismatched arrays are malformed");
    let text = error.to_string();
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(text.contains("high has 0 entries"));
}

#[tokio::test]
async fn non_json_body_is_a_protocol_error() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let chart = client_at(&server, &clock);

    mount_chart(
        &server,
        "SPY",
        &[
            ("interval", "1h"),
            ("range", "5d"),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        200,
        "<html>blocked</html>",
        1,
    )
    .await;

    let error = chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect_err("HTML is not chart JSON");
    assert!(matches!(error, DataError::Protocol { .. }));
}

#[tokio::test]
async fn retry_after_and_backoff_recover_from_one_throttle() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let pacing = YahooPacing {
        min_spacing: Duration::ZERO,
        max_attempts: 3,
        base_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(5),
        throttle_streak_limit: 3,
    };
    let chart = client_with_pacing(&server, &clock, pacing);
    let calls = Arc::new(AtomicUsize::new(0));

    Mock::given(method("GET"))
        .and(path(chart_path("SPY")))
        .and(header("user-agent", "algopal/0.1"))
        .and(exact_query(&[
            ("interval", "1h"),
            ("range", "5d"),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ]))
        .respond_with(ThrottleThenOk {
            calls: Arc::clone(&calls),
            failures: 1,
            body: SPY_1H_FIXTURE,
        })
        .expect(3)
        .mount(&server)
        .await;

    let bars = chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect("the second attempt succeeds");
    assert_eq!(bars.len(), 35);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // A success resets the throttle streak, so the next request goes out.
    let again = chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect("streak was reset");
    assert_eq!(again.len(), 35);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn repeated_429s_disable_the_adapter_for_the_session() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let pacing = YahooPacing {
        min_spacing: Duration::ZERO,
        max_attempts: 3,
        base_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(5),
        throttle_streak_limit: 3,
    };
    let chart = client_with_pacing(&server, &clock, pacing);
    let calls = Arc::new(AtomicUsize::new(0));

    Mock::given(method("GET"))
        .and(path(chart_path("SPY")))
        .and(header("user-agent", "algopal/0.1"))
        .and(exact_query(&[
            ("interval", "1h"),
            ("range", "5d"),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ]))
        .respond_with(ThrottleThenOk {
            calls: Arc::clone(&calls),
            failures: usize::MAX,
            body: SPY_1H_FIXTURE,
        })
        .expect(3)
        .mount(&server)
        .await;

    let error = chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect_err("three throttles trip the breaker");
    assert!(matches!(error, DataError::Venue { .. }));
    assert!(error.to_string().contains("disabled"));
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // The breaker is now open: no further request reaches the mock.
    let error = chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect_err("disabled adapter");
    assert!(error.to_string().contains("disabled"));
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn oversized_retry_after_disables_instead_of_retrying_early() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let pacing = YahooPacing {
        min_spacing: Duration::ZERO,
        max_attempts: 3,
        base_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(1),
        throttle_streak_limit: 3,
    };
    let chart = client_with_pacing(&server, &clock, pacing);

    Mock::given(method("GET"))
        .and(path(chart_path("SPY")))
        .and(header("user-agent", "algopal/0.1"))
        .and(exact_query(&[
            ("interval", "1h"),
            ("range", "5d"),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ]))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "5")
                .set_body_raw("", "text/plain"),
        )
        .expect(1)
        .mount(&server)
        .await;

    let error = chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect_err("a five-second Retry-After exceeds the one-millisecond ceiling");
    assert!(error.to_string().contains("disabled"));

    let error = chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect_err("the adapter is disabled");
    assert!(error.to_string().contains("disabled"));
    assert_eq!(
        server
            .received_requests()
            .await
            .expect("wiremock records requests")
            .len(),
        1
    );
}

#[tokio::test]
async fn sequential_requests_are_spaced() {
    let server = MockServer::start().await;
    let clock = Arc::new(SimClock::new(ts("2026-12-06T02:00:00Z")));
    let pacing = YahooPacing {
        min_spacing: Duration::from_millis(120),
        max_attempts: 1,
        base_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(5),
        throttle_streak_limit: 3,
    };
    let chart = client_with_pacing(&server, &clock, pacing);
    mount_chart(
        &server,
        "SPY",
        &[
            ("interval", "1h"),
            ("range", "5d"),
            ("includePrePost", "false"),
            ("events", "div,split"),
        ],
        200,
        SPY_1H_FIXTURE,
        2,
    )
    .await;

    let started = Instant::now();
    chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect("first request");
    chart
        .fetch_range("SPY", Timeframe::H1, YahooRange::D5)
        .await
        .expect("second request");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(100),
        "requests were spaced by {elapsed:?}"
    );
}

// ---------------------------------------------------------------------------
// Fixture provenance
// ---------------------------------------------------------------------------

#[test]
fn fixtures_have_the_documented_wire_shape() {
    let spy: Value = serde_json::from_str(SPY_1H_FIXTURE).expect("SPY fixture is JSON");
    let spy_result = &spy["chart"]["result"][0];
    assert_eq!(spy_result["meta"]["symbol"], "SPY");
    assert_eq!(
        spy_result["meta"]["exchangeTimezoneName"],
        "America/New_York"
    );
    assert_eq!(spy_result["meta"]["currency"], "USD");
    let spy_ts = spy_result["timestamp"].as_array().expect("timestamps");
    assert_eq!(spy_ts.len(), 36);
    // The final row is the 16:00 ET close marker, not a session bar.
    assert_eq!(spy_ts[35].as_i64(), Some(1_796_418_000));

    let btc: Value = serde_json::from_str(BTC_1H_FIXTURE).expect("BTC fixture is JSON");
    let btc_result = &btc["chart"]["result"][0];
    assert_eq!(btc_result["meta"]["symbol"], "BTC-USD");
    assert_eq!(btc_result["meta"]["exchangeTimezoneName"], "UTC");
    let btc_ts = btc_result["timestamp"].as_array().expect("timestamps");
    assert_eq!(btc_ts.len(), 99);
    let quote = &btc_result["indicators"]["quote"][0];
    let nulls = (0..btc_ts.len())
        .filter(|index| quote["open"][*index].is_null())
        .count();
    assert_eq!(nulls, 4);
    assert_eq!(btc_ts[98].as_i64().expect("last stamp") % 60, 52);

    let dst: Value = serde_json::from_str(SPY_DST_FIXTURE).expect("DST fixture is JSON");
    let dst_ts = dst["chart"]["result"][0]["timestamp"]
        .as_array()
        .expect("timestamps");
    assert_eq!(dst_ts.len(), 78);
    let stamps: Vec<i64> = dst_ts
        .iter()
        .map(|value| value.as_i64().expect("integer stamp"))
        .collect();
    // 2026-10-30T13:30Z (EDT) and 2026-11-02T14:30Z (EST) prove the DST move.
    assert!(stamps.contains(&1_793_367_000));
    assert!(stamps.contains(&1_793_629_800));
    assert!(
        !stamps
            .iter()
            .any(|stamp| { *stamp > 1_793_388_600 && *stamp < 1_793_629_800 })
    );
}

// ---------------------------------------------------------------------------
// Live smoke
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "hits the live Yahoo chart endpoint; run with --ignored"]
async fn live_smoke_reads_public_chart_data() {
    let chart = YahooChart::new().expect("client builds");
    let end = Timestamp::now();
    let start = end
        .checked_sub(jiff::SignedDuration::from_hours(24 * 5))
        .expect("five days before now");
    let request = BackfillRequest::new("SPY", Timeframe::H1, start, end);
    let bars = chart.backfill(&request).await.expect("live SPY backfill");

    assert!(!bars.is_empty(), "the venue returned no bars");
    assert!(bars.iter().all(|bar| bar.venue == ProviderId::YahooFinance));
    assert!(
        bars.windows(2)
            .all(|window| window[0].open_time < window[1].open_time)
    );
    assert!(bars.iter().all(|bar| bar.timeframe == Timeframe::H1));
}
