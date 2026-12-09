//! Recorded-fixture tests for the FX reference-rate client.
//!
//! No test here touches the network by default. `wiremock` serves the bodies
//! captured in `tests/fixtures/fx/`, and every mock matches the exact path,
//! user agent, and query the adapter must send. The only exception is
//! [`live_smoke_reads_public_reference_rates`], which is `#[ignore]`d and runs
//! on demand.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreadable_literal
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use ap_core::{Clock, Currency, Money, SimClock};
use ap_data::DataError;
use ap_data::fx::{
    FRANKFURTER_RATES_PATH, FxClient, FxProvider, FxRate, FxSnapshot, FxStatus,
    OPEN_ER_API_LATEST_PATH, convert,
};
use jiff::civil::Date;
use jiff::{SignedDuration, Timestamp};
use rust_decimal::Decimal;
use wiremock::matchers::{header, method, path};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

/// Public response from `GET /v2/rates?base=USD&quotes=EUR,GBP,GHS`.
const FRANKFURTER_FIXTURE: &str = include_str!("fixtures/fx/frankfurter_v2_usd_eur_gbp_ghs.json");

/// Public response from `GET /v6/latest/USD`.
const OPEN_ER_FIXTURE: &str = include_str!("fixtures/fx/open_er_api_v6_latest_usd.json");

/// A v2-shaped response that omits GHS, the v1 silent-drop trap.
const FRANKFURTER_MISSING_GHS: &str = r#"[
    {"date":"2026-12-06","base":"USD","quote":"EUR","rate":0.9241},
    {"date":"2026-12-06","base":"USD","quote":"GBP","rate":0.77059}
]"#;

/// A 200 response whose body is not the documented array.
const FRANKFURTER_MALFORMED: &str = r#"{"status":422,"message":"invalid date"}"#;

/// An open.er-api response that omits GHS from its rate map.
const OPEN_ER_MISSING_GHS: &str = r#"{
    "result":"success",
    "provider":"https://www.exchangerate-api.com",
    "time_last_update_unix":1796515351,
    "base_code":"USD",
    "rates":{"USD":1,"EUR":0.923851,"GBP":0.770806}
}"#;

/// An open.er-api response that reports a failed result.
const OPEN_ER_FAILED_RESULT: &str = r#"{
    "result":"error",
    "provider":"https://www.exchangerate-api.com",
    "time_last_update_unix":1796515351,
    "base_code":"USD",
    "rates":{"USD":1,"EUR":0.923851,"GBP":0.770806,"GHS":11.894784}
}"#;

/// Capture instant of both fixtures (`2026-12-06T00:05:30Z`).
const CAPTURE_MS: i64 = 1_796_515_530_000;

/// Twelve hours, the recommended refresh interval.
const TWELVE_HOURS_SECS: i64 = 43_200;

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("fixture instant is representable")
}

fn date(text: &str) -> Date {
    text.parse().expect("fixture date is valid")
}

fn dec(text: &str) -> Decimal {
    Decimal::from_str_exact(text).expect("fixture decimal is valid")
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

/// Serves a response for exactly `times` exact Frankfurter matches.
async fn mount_frankfurter(server: &MockServer, status: u16, body: &'static str, times: u64) {
    Mock::given(method("GET"))
        .and(path(FRANKFURTER_RATES_PATH))
        .and(header("user-agent", "algopal/0.1"))
        .and(exact_query(&[("base", "USD"), ("quotes", "EUR,GBP,GHS")]))
        .respond_with(ResponseTemplate::new(status).set_body_raw(body, "application/json"))
        .expect(times)
        .mount(server)
        .await;
}

/// Serves a response for exactly `times` exact open.er-api matches.
async fn mount_open_er(server: &MockServer, status: u16, body: &'static str, times: u64) {
    Mock::given(method("GET"))
        .and(path(OPEN_ER_API_LATEST_PATH))
        .and(header("user-agent", "algopal/0.1"))
        .and(exact_query(&[]))
        .respond_with(ResponseTemplate::new(status).set_body_raw(body, "application/json"))
        .expect(times)
        .mount(server)
        .await;
}

/// A client pointed at `server` with `clock`.
fn client_at(server: &MockServer, clock: &Arc<SimClock>) -> FxClient {
    let concrete: Arc<SimClock> = Arc::clone(clock);
    let clock: Arc<dyn Clock> = concrete;
    FxClient::with_base_urls(server.uri(), server.uri())
        .expect("client builds")
        .with_clock(clock)
}

/// Fetches the live Frankfurter fixture through a mock server.
async fn frankfurter_snapshot() -> FxSnapshot {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 200, FRANKFURTER_FIXTURE, 1).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));
    client_at(&server, &clock)
        .fetch()
        .await
        .expect("Frankfurter fixture parses")
}

fn message_of(error: &DataError) -> &str {
    match error {
        DataError::Venue { message, .. } | DataError::Protocol { message } => message,
        other => panic!("expected a venue or protocol error, got {other:?}"),
    }
}

#[tokio::test]
async fn frankfurter_request_uses_the_pinned_query_and_user_agent() {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 200, FRANKFURTER_FIXTURE, 1).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));
    let client = client_at(&server, &clock);

    let snapshot = client.fetch().await.expect("Frankfurter succeeds");

    assert_eq!(snapshot.provider, FxProvider::Frankfurter);
    assert_eq!(snapshot.status, FxStatus::Live);
    assert_eq!(snapshot.base, Currency::Usd);
    assert_eq!(snapshot.fetched_at, instant(CAPTURE_MS));
    assert_eq!(client.base(), Currency::Usd);
    assert_eq!(
        client.quotes(),
        &[Currency::Eur, Currency::Gbp, Currency::Ghs]
    );
}

#[tokio::test]
async fn frankfurter_fixture_parses_every_requested_quote() {
    let snapshot = frankfurter_snapshot().await;

    assert_eq!(snapshot.rates.len(), 3, "all requested quotes are present");
    for (quote, expected) in [
        (Currency::Eur, "0.9241"),
        (Currency::Gbp, "0.77059"),
        (Currency::Ghs, "11.8397"),
    ] {
        let rate = snapshot.rate(quote).expect("requested quote");
        assert_eq!(rate.rate, dec(expected), "{quote} rate");
        assert_eq!(rate.base, Currency::Usd);
        assert_eq!(rate.quote, quote);
        assert_eq!(rate.provider, FxProvider::Frankfurter);
    }
}

#[tokio::test]
async fn frankfurter_preserves_per_pair_dates() {
    let snapshot = frankfurter_snapshot().await;

    let eur = snapshot.rate(Currency::Eur).expect("EUR");
    let gbp = snapshot.rate(Currency::Gbp).expect("GBP");
    let ghs = snapshot.rate(Currency::Ghs).expect("GHS");

    assert_eq!(eur.as_of, date("2026-12-06"));
    assert_eq!(gbp.as_of, date("2026-12-06"));
    assert_eq!(
        ghs.as_of,
        date("2026-12-04"),
        "GHS is dated two days earlier in the same response"
    );
    assert_ne!(
        eur.as_of, ghs.as_of,
        "a single snapshot-level date would be wrong"
    );
    assert_eq!(snapshot.as_of(), Some(date("2026-12-06")));
}

#[tokio::test]
async fn open_er_api_fixture_parses_ghs_when_primary_fails() {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 500, "upstream down", 1).await;
    mount_open_er(&server, 200, OPEN_ER_FIXTURE, 1).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));

    let snapshot = client_at(&server, &clock)
        .fetch()
        .await
        .expect("fallback succeeds");

    assert_eq!(snapshot.provider, FxProvider::OpenErApi);
    assert_eq!(snapshot.status, FxStatus::Live);
    assert_eq!(snapshot.base, Currency::Usd);
    assert_eq!(snapshot.rates.len(), 3);

    let ghs = snapshot.rate(Currency::Ghs).expect("GHS is covered");
    assert_eq!(ghs.rate, dec("11.894784"));
    assert_eq!(ghs.provider, FxProvider::OpenErApi);
    assert_eq!(ghs.as_of, date("2026-12-06"));

    for rate in snapshot.rates.values() {
        assert_eq!(rate.base, Currency::Usd);
        assert_eq!(rate.provider, FxProvider::OpenErApi);
        assert_eq!(
            rate.as_of,
            date("2026-12-06"),
            "open.er-api publishes one daily timestamp for every pair"
        );
    }
}

#[tokio::test]
async fn primary_429_falls_back_to_open_er_api() {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 429, "slow down", 1).await;
    mount_open_er(&server, 200, OPEN_ER_FIXTURE, 1).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));

    let snapshot = client_at(&server, &clock)
        .fetch()
        .await
        .expect("fallback succeeds");

    assert_eq!(snapshot.provider, FxProvider::OpenErApi);
    assert!(snapshot.rate(Currency::Ghs).is_some());
}

#[tokio::test]
async fn malformed_primary_payload_falls_back_to_open_er_api() {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 200, FRANKFURTER_MALFORMED, 1).await;
    mount_open_er(&server, 200, OPEN_ER_FIXTURE, 1).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));

    let snapshot = client_at(&server, &clock)
        .fetch()
        .await
        .expect("fallback succeeds");

    assert_eq!(snapshot.provider, FxProvider::OpenErApi);
    assert_eq!(snapshot.status, FxStatus::Live);
}

#[tokio::test]
async fn missing_requested_quote_fails_the_primary_instead_of_returning_partial() {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 200, FRANKFURTER_MISSING_GHS, 1).await;
    mount_open_er(&server, 200, OPEN_ER_FIXTURE, 1).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));

    let snapshot = client_at(&server, &clock)
        .fetch()
        .await
        .expect("fallback covers the missing quote");

    assert_eq!(
        snapshot.provider,
        FxProvider::OpenErApi,
        "a partial primary map is rejected, not merged"
    );
    assert_eq!(
        snapshot.rate(Currency::Ghs).expect("GHS").rate,
        dec("11.894784")
    );
}

#[tokio::test]
async fn fallback_snapshot_has_exactly_one_provider() {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 503, "down", 1).await;
    mount_open_er(&server, 200, OPEN_ER_FIXTURE, 1).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));

    let snapshot = client_at(&server, &clock)
        .fetch()
        .await
        .expect("fallback succeeds");

    assert_eq!(snapshot.provider, FxProvider::OpenErApi);
    assert!(
        snapshot
            .rates
            .values()
            .all(|rate| rate.provider == FxProvider::OpenErApi),
        "no rate may come from a second provider"
    );
    assert!(
        snapshot
            .rates
            .values()
            .all(|rate| rate.provider == snapshot.provider)
    );
}

#[tokio::test]
async fn both_providers_failing_returns_a_typed_error_and_no_snapshot() {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 500, "primary down", 1).await;
    mount_open_er(&server, 503, "fallback busy", 1).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));

    let error = client_at(&server, &clock)
        .snapshot()
        .await
        .expect_err("no snapshot exists");

    match &error {
        DataError::Venue { message, .. } => {
            assert!(message.contains("Frankfurter"), "{message}");
            assert!(message.contains("open.er-api"), "{message}");
            assert!(
                !message.contains("http://"),
                "URLs must not leak: {message}"
            );
        }
        other => panic!("expected a venue error, got {other:?}"),
    }
}

#[tokio::test]
async fn fallback_missing_a_requested_quote_is_an_error() {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 500, "primary down", 1).await;
    mount_open_er(&server, 200, OPEN_ER_MISSING_GHS, 1).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));

    let error = client_at(&server, &clock)
        .fetch()
        .await
        .expect_err("GHS is required");

    let message = message_of(&error);
    assert!(message.contains("GHS"), "{message}");
    assert!(message.contains("open.er-api"), "{message}");
}

#[tokio::test]
async fn fallback_rejects_a_non_success_result() {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 500, "primary down", 1).await;
    mount_open_er(&server, 200, OPEN_ER_FAILED_RESULT, 1).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));

    let error = client_at(&server, &clock)
        .fetch()
        .await
        .expect_err("result=error is a failure");

    let message = message_of(&error);
    assert!(message.contains("\"success\""), "{message}");
    assert!(message.contains("Frankfurter"), "{message}");
}

#[tokio::test]
async fn primary_client_error_does_not_fall_back() {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 400, "invalid date", 1).await;
    mount_open_er(&server, 200, OPEN_ER_FIXTURE, 0).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));

    let error = client_at(&server, &clock)
        .fetch()
        .await
        .expect_err("a 400 is a request bug, not a fallback trigger");

    assert!(message_of(&error).contains("HTTP 400"));
}

#[tokio::test]
async fn stale_cache_returns_last_known_good_with_original_dates() {
    let server = MockServer::start().await;
    mount_frankfurter(&server, 200, FRANKFURTER_FIXTURE, 1).await;
    let clock = Arc::new(SimClock::fixed(instant(CAPTURE_MS)));
    let client = client_at(&server, &clock);

    let live = client.snapshot().await.expect("live snapshot");
    assert_eq!(live.status, FxStatus::Live);
    assert_eq!(
        client.cache().get().expect("cached live").status,
        FxStatus::Live
    );

    server.reset().await;
    mount_frankfurter(&server, 503, "down", 1).await;
    mount_open_er(&server, 503, "down", 1).await;
    clock
        .advance(SignedDuration::from_secs(TWELVE_HOURS_SECS))
        .expect("clock advances");

    let stale = client.snapshot().await.expect("last known good is served");

    assert_eq!(stale.status, FxStatus::Stale);
    assert_eq!(stale.provider, FxProvider::Frankfurter);
    assert_eq!(stale.fetched_at, live.fetched_at, "original fetch instant");
    assert_eq!(stale.rates, live.rates, "rates are not re-synthesized");
    assert_eq!(
        stale.rate(Currency::Ghs).expect("GHS").as_of,
        date("2026-12-04"),
        "per-pair date is preserved"
    );
    assert_eq!(stale.as_of(), live.as_of());
    assert_eq!(
        stale.age(clock.now()),
        SignedDuration::from_secs(TWELVE_HOURS_SECS)
    );

    let still_cached = client.cache().get().expect("live snapshot is retained");
    assert_eq!(
        still_cached.status,
        FxStatus::Live,
        "a stale copy never replaces the last live snapshot"
    );
    assert_eq!(still_cached.fetched_at, live.fetched_at);
    assert_eq!(
        client
            .last_known_good()
            .expect("client exposes the live copy")
            .fetched_at,
        live.fetched_at
    );
}

#[tokio::test]
async fn convert_multiplies_exactly_into_eur_gbp_and_ghs() {
    let snapshot = frankfurter_snapshot().await;
    let hundred = Money::parse("100.00", Currency::Usd).expect("money");

    let eur = convert(hundred, Currency::Eur, &snapshot).expect("EUR conversion");
    assert_eq!(eur.amount(), dec("92.41"));
    assert_eq!(eur.currency(), Currency::Eur);

    let gbp = snapshot
        .convert(hundred, Currency::Gbp)
        .expect("GBP conversion");
    assert_eq!(gbp.amount(), dec("77.059"));
    assert_eq!(gbp.currency(), Currency::Gbp);

    let ghs = convert(hundred, Currency::Ghs, &snapshot).expect("GHS conversion");
    assert_eq!(ghs.amount(), dec("1183.97"));
    assert_eq!(ghs.currency(), Currency::Ghs);
}

#[tokio::test]
async fn convert_same_currency_is_identity_even_outside_the_base() {
    let snapshot = frankfurter_snapshot().await;

    let usd = Money::parse("42.5000", Currency::Usd).expect("money");
    assert_eq!(
        convert(usd, Currency::Usd, &snapshot).expect("identity"),
        usd
    );

    let eur = Money::parse("7.25", Currency::Eur).expect("money");
    assert_eq!(
        snapshot.convert(eur, Currency::Eur).expect("identity"),
        eur,
        "an identity conversion needs no rate and does not depend on the base"
    );
}

#[tokio::test]
async fn convert_rejects_an_amount_outside_the_snapshot_base() {
    let snapshot = frankfurter_snapshot().await;
    let eur = Money::parse("10", Currency::Eur).expect("money");

    let error = convert(eur, Currency::Gbp, &snapshot).expect_err("wrong base");

    match error {
        DataError::InvalidRequest { field, reason } => {
            assert_eq!(field, "currency");
            assert!(reason.contains("EUR"), "{reason}");
            assert!(reason.contains("USD"), "{reason}");
        }
        other => panic!("expected InvalidRequest, got {other:?}"),
    }
}

#[tokio::test]
async fn convert_reports_a_missing_rate() {
    let snapshot = FxSnapshot {
        base: Currency::Usd,
        rates: BTreeMap::new(),
        fetched_at: instant(CAPTURE_MS),
        provider: FxProvider::Frankfurter,
        status: FxStatus::Live,
    };
    let usd = Money::parse("1", Currency::Usd).expect("money");

    let error = convert(usd, Currency::Gbp, &snapshot).expect_err("no GBP rate");

    match error {
        DataError::InvalidRequest { field, reason } => {
            assert_eq!(field, "rate");
            assert!(reason.contains("GBP"), "{reason}");
        }
        other => panic!("expected InvalidRequest, got {other:?}"),
    }
}

#[tokio::test]
async fn convert_respects_the_money_scale_limit() {
    let mut rates = BTreeMap::new();
    rates.insert(
        Currency::Eur,
        FxRate {
            base: Currency::Usd,
            quote: Currency::Eur,
            rate: Decimal::new(1, 18),
            as_of: date("2026-12-06"),
            provider: FxProvider::Frankfurter,
        },
    );
    let snapshot = FxSnapshot {
        base: Currency::Usd,
        rates,
        fetched_at: instant(CAPTURE_MS),
        provider: FxProvider::Frankfurter,
        status: FxStatus::Live,
    };
    let amount = Money::parse("0.1", Currency::Usd).expect("money");

    let error = convert(amount, Currency::Eur, &snapshot).expect_err("19 decimal places");

    match error {
        DataError::InvalidRequest { field, reason } => {
            assert_eq!(field, "amount");
            assert!(reason.contains("not representable"), "{reason}");
        }
        other => panic!("expected InvalidRequest, got {other:?}"),
    }
}

#[test]
fn snapshot_serializes_one_provider_and_per_pair_dates() {
    let mut rates = BTreeMap::new();
    rates.insert(
        Currency::Ghs,
        FxRate {
            base: Currency::Usd,
            quote: Currency::Ghs,
            rate: dec("11.8397"),
            as_of: date("2026-12-04"),
            provider: FxProvider::Frankfurter,
        },
    );
    let snapshot = FxSnapshot {
        base: Currency::Usd,
        rates,
        fetched_at: instant(CAPTURE_MS),
        provider: FxProvider::Frankfurter,
        status: FxStatus::Live,
    };

    let value = serde_json::to_value(&snapshot).expect("serializes");

    assert_eq!(value["base"], "USD");
    assert_eq!(value["provider"], "FRANKFURTER");
    assert_eq!(value["status"], "LIVE");
    assert_eq!(value["fetchedAt"], CAPTURE_MS);
    assert_eq!(value["rates"]["GHS"]["asOf"], "2026-12-04");
    assert_eq!(value["rates"]["GHS"]["provider"], "FRANKFURTER");
    assert_eq!(value["rates"]["GHS"]["rate"], "11.8397");
}

#[test]
fn provider_and_status_names_are_stable() {
    assert_eq!(FxProvider::Frankfurter.as_str(), "FRANKFURTER");
    assert_eq!(FxProvider::OpenErApi.as_str(), "OPEN_ER_API");
    assert_eq!(
        serde_json::to_string(&FxProvider::OpenErApi).expect("serde"),
        "\"OPEN_ER_API\""
    );
    assert!(
        FxProvider::OpenErApi
            .attribution()
            .contains("Rates By Exchange Rate API")
    );
    assert!(
        FxProvider::OpenErApi
            .attribution()
            .contains("not for redistribution")
    );

    assert_eq!(FxStatus::Live.as_str(), "LIVE");
    assert_eq!(FxStatus::Stale.as_str(), "STALE");
    assert_eq!(FxStatus::Stale.to_string(), "STALE");
    assert_eq!(
        serde_json::to_string(&FxStatus::Stale).expect("serde"),
        "\"STALE\""
    );
}

/// Live smoke test, never part of the default suite. Run with
/// `cargo nextest run -p ap-data --run-ignored`.
#[tokio::test]
#[ignore = "hits the public FX reference-rate providers"]
async fn live_smoke_reads_public_reference_rates() {
    let client = FxClient::new().expect("client builds");

    let snapshot = client.fetch().await.expect("a public provider answers");

    assert_eq!(snapshot.base, Currency::Usd);
    assert_eq!(snapshot.status, FxStatus::Live);
    assert!(snapshot.rate(Currency::Eur).is_some());
    assert!(snapshot.rate(Currency::Gbp).is_some());
    assert!(snapshot.rate(Currency::Ghs).is_some());
}
