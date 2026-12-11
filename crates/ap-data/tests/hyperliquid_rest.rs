//! Recorded-fixture tests for the Hyperliquid REST adapter.
//!
//! No test here touches the network. `wiremock` serves the bodies captured in
//! `tests/fixtures/hyperliquid_rest/`, and every mock matches the exact
//! `POST /info` JSON body the adapter must send, so a drifted request fails the
//! test rather than silently passing.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreadable_literal
)]

use std::sync::Arc;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Currency, Money, Price, Qty, SimClock};
use ap_data::hyperliquid::rest::{HYPERLIQUID_MAINNET, HYPERLIQUID_TESTNET, HyperliquidRest};
use ap_data::{BackfillRequest, Capability, DataError, MarketDataSource};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Raw public response from `POST /info {"type":"candleSnapshot",...}`.
const CANDLE_FIXTURE: &str = include_str!("fixtures/hyperliquid_rest/candle_snapshot_btc_1h.json");

/// Raw public response from `POST /info {"type":"l2Book","coin":"BTC"}`.
const BOOK_FIXTURE: &str = include_str!("fixtures/hyperliquid_rest/l2_book_btc.json");

/// Raw public response from `POST /info {"type":"metaAndAssetCtxs"}`.
const META_FIXTURE: &str = include_str!("fixtures/hyperliquid_rest/meta_and_asset_ctxs.json");

/// The full `metaAndAssetCtxs` snapshot `scripts/gen_symbols.py` generated the
/// symbol table from; the membership test below re-derives liveness from it.
const UNIVERSE_SNAPSHOT: &str =
    include_str!("fixtures/symbol_universe/hyperliquid_meta_and_asset_ctxs.json");

/// `startTime` of the recorded candle request (`2026-11-28T22:41:26Z`).
const CANDLE_START_MS: i64 = 1_795_905_686_000;

/// `endTime` of the recorded candle request (`2026-12-05T22:41:26Z`); the
/// fixture's last candle is still forming at this instant.
const CANDLE_END_MS: i64 = 1_796_510_486_000;

/// Open time of the fixture's final, still-forming hourly candle.
const FORMING_BAR_MS: i64 = 1_796_508_000_000;

/// Open time of the newest candle that had closed when the fixture was captured.
const LAST_CLOSED_BAR_MS: i64 = 1_796_504_400_000;

/// `l2Book.time` from the recorded book fixture.
const BOOK_TIME_MS: i64 = 1_796_510_597_049;

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("fixture instant is representable")
}

fn price(text: &str) -> Price {
    Price::try_from(text).expect("fixture price is valid")
}

fn qty(text: &str) -> Qty {
    Qty::try_from(text).expect("fixture quantity is valid")
}

/// The exact `candleSnapshot` body the recorded fixture was captured with.
fn candle_request_body() -> Value {
    json!({
        "type": "candleSnapshot",
        "req": {
            "coin": "BTC",
            "interval": "1h",
            "startTime": CANDLE_START_MS,
            "endTime": CANDLE_END_MS,
        }
    })
}

/// Serves `response` for exactly `times` matching `POST /info` calls.
async fn mock_info_times(request: Value, response: ResponseTemplate, times: u64) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/info"))
        .and(header("user-agent", "algopal/0.1"))
        .and(body_json(request))
        .respond_with(response)
        .expect(times)
        .mount(&server)
        .await;
    server
}

/// Serves a `200 application/json` body for exactly `times` matching calls.
async fn mock_info_times_with_body(request: Value, body: &'static str, times: u64) -> MockServer {
    mock_info_times(
        request,
        ResponseTemplate::new(200).set_body_raw(body, "application/json"),
        times,
    )
    .await
}

/// Serves `body` once for a `metaAndAssetCtxs` request.
async fn mock_meta() -> MockServer {
    mock_info_times_with_body(json!({ "type": "metaAndAssetCtxs" }), META_FIXTURE, 1).await
}

/// An adapter pointed at `server`, with a clock frozen at `now_ms`.
fn adapter_at(server: &MockServer, now_ms: i64) -> HyperliquidRest {
    HyperliquidRest::with_base_url(server.uri())
        .expect("client builds")
        .with_clock(Arc::new(SimClock::fixed(instant(now_ms))))
}

fn candle_request() -> BackfillRequest {
    BackfillRequest::new(
        "BTC/USD",
        Timeframe::H1,
        instant(CANDLE_START_MS),
        instant(CANDLE_END_MS),
    )
}

fn message_of(error: &DataError) -> &str {
    match error {
        DataError::Venue { message, .. } | DataError::Protocol { message } => message,
        other => panic!("expected a venue or protocol error, got {other:?}"),
    }
}

#[tokio::test]
async fn backfill_parses_recorded_candles_and_drops_the_forming_bar() {
    let server = mock_info_times_with_body(candle_request_body(), CANDLE_FIXTURE, 1).await;
    let rest = adapter_at(&server, CANDLE_END_MS);

    let bars = rest.backfill(&candle_request()).await.expect("backfill");

    assert_eq!(
        bars.len(),
        167,
        "the venue returned 169 candles: one opens before `start`, the last is still forming"
    );
    assert!(
        bars.iter().all(|bar| bar.is_closed(instant(CANDLE_END_MS))),
        "a forming bar reached the caller"
    );
    assert!(
        bars.iter()
            .all(|bar| bar.open_time != instant(FORMING_BAR_MS)),
        "the venue's forming candle must be dropped"
    );
    assert!(
        bars.iter()
            .all(|bar| bar.open_time != instant(1_795_903_200_000)),
        "a bar that opens before `start` is outside the half-open range"
    );
    assert!(
        bars.windows(2)
            .all(|pair| pair[0].open_time < pair[1].open_time),
        "bars must be ascending by open time"
    );

    let first = &bars[0];
    assert_eq!(first.symbol, "BTC/USD");
    assert_eq!(first.venue, ProviderId::Hyperliquid);
    assert_eq!(first.timeframe, Timeframe::H1);
    assert_eq!(first.open_time, instant(1_795_906_800_000));
    assert_eq!(first.open, price("59390.0"));
    assert_eq!(first.high, price("59424.0"));
    assert_eq!(first.low, price("59307.0"));
    assert_eq!(first.close, price("59333.0"));
    assert_eq!(first.volume, qty("432.92057"));
    assert_eq!(first.trades, Some(4746));
    assert_eq!(first.received_at, instant(CANDLE_END_MS));

    let last = bars.last().expect("at least one closed bar");
    assert_eq!(last.open_time, instant(LAST_CLOSED_BAR_MS));
    assert_eq!(last.open, price("43235.0"));
    assert_eq!(last.high, price("43958.0"));
    assert_eq!(last.low, price("43174.0"));
    assert_eq!(last.close, price("43677.0"));
    assert_eq!(last.volume, qty("2804.38133"));
    assert_eq!(last.trades, Some(33694));
}

#[tokio::test]
async fn backfill_keeps_the_most_recent_bars_when_max_bars_is_set() {
    let server = mock_info_times_with_body(candle_request_body(), CANDLE_FIXTURE, 1).await;
    let rest = adapter_at(&server, CANDLE_END_MS);

    let mut request = candle_request();
    request.max_bars = Some(5);
    let bars = rest.backfill(&request).await.expect("backfill");

    assert_eq!(bars.len(), 5);
    assert_eq!(
        bars[0].open_time,
        instant(1_796_490_000_000),
        "the oldest bars are dropped, keeping the window that ends at `end`"
    );
    assert_eq!(
        bars.last().expect("five bars").open_time,
        instant(LAST_CLOSED_BAR_MS)
    );
}

#[tokio::test]
async fn backfill_rejects_unknown_symbols_and_reversed_ranges_without_the_network() {
    // Port 9 (discard) is never reachable in this test; an attempted request
    // would surface as a venue error instead of the expected invalid request.
    let rest = HyperliquidRest::with_base_url("http://127.0.0.1:9").expect("client builds");

    let error = rest
        .backfill(&BackfillRequest::new(
            "BTCUSDT",
            Timeframe::H1,
            instant(CANDLE_START_MS),
            instant(CANDLE_END_MS),
        ))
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
        .backfill(&BackfillRequest::new(
            "BTC/USD",
            Timeframe::H1,
            instant(CANDLE_END_MS),
            instant(CANDLE_START_MS),
        ))
        .await
        .expect_err("a reversed range is rejected");
    assert!(matches!(
        error,
        DataError::InvalidRequest { field: "range", .. }
    ));
}

#[tokio::test]
async fn snapshot_book_truncates_to_depth_and_orders_the_levels() {
    let server =
        mock_info_times_with_body(json!({ "type": "l2Book", "coin": "BTC" }), BOOK_FIXTURE, 1)
            .await;
    let rest = adapter_at(&server, CANDLE_END_MS);

    let book = rest
        .snapshot_book("BTC/USD", 5)
        .await
        .expect("book snapshot");

    assert_eq!(book.symbol, "BTC/USD");
    assert_eq!(book.venue, ProviderId::Hyperliquid);
    assert_eq!(book.bid_depth(), 5, "the venue sends 20 levels per side");
    assert_eq!(book.ask_depth(), 5);
    assert!(book.is_ordered());
    assert_eq!(book.best_bid(), Some(price("43524.0")));
    assert_eq!(book.best_ask(), Some(price("43525.0")));
    assert_eq!(book.venue_time, Some(instant(BOOK_TIME_MS)));
    assert_eq!(book.received_at, instant(CANDLE_END_MS));
    assert_eq!(book.sequence, None, "l2Book carries no sequence number");

    let best_bid = book.bids.first().expect("a bid level");
    assert_eq!(best_bid.qty, qty("11.8005"));
    assert_eq!(best_bid.orders, Some(60));
    let best_ask = book.asks.first().expect("an ask level");
    assert_eq!(best_ask.qty, qty("0.3153"));
    assert_eq!(best_ask.orders, Some(1));
}

#[tokio::test]
async fn snapshot_book_rejects_empty_and_crossed_books_as_protocol_errors() {
    let empty = r#"{"coin":"BTC","time":1796510597049,"levels":[[],[]]}"#;
    let server =
        mock_info_times_with_body(json!({ "type": "l2Book", "coin": "BTC" }), empty, 1).await;
    let rest = adapter_at(&server, CANDLE_END_MS);
    let error = rest
        .snapshot_book("BTC/USD", 10)
        .await
        .expect_err("an empty book is not a flat quote");
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(message_of(&error).contains("empty side"));

    let crossed = r#"{"coin":"BTC","time":1796510597049,"levels":[[{"px":"100.0","sz":"1.0","n":1}],[{"px":"99.0","sz":"1.0","n":1}]]}"#;
    let server =
        mock_info_times_with_body(json!({ "type": "l2Book", "coin": "BTC" }), crossed, 1).await;
    let rest = adapter_at(&server, CANDLE_END_MS);
    let error = rest
        .snapshot_book("BTC/USD", 10)
        .await
        .expect_err("a crossed book is a wire-contract violation");
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(message_of(&error).contains("crossed"));
}

#[tokio::test]
async fn snapshot_book_rejects_zero_depth_and_unmapped_symbols() {
    let rest = HyperliquidRest::with_base_url("http://127.0.0.1:9").expect("client builds");

    let error = rest
        .snapshot_book("BTC/USD", 0)
        .await
        .expect_err("depth zero is invalid");
    assert!(matches!(
        error,
        DataError::InvalidRequest { field: "depth", .. }
    ));

    let error = rest
        .snapshot_book("XAU/USD", 5)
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
        .snapshot_book("", 5)
        .await
        .expect_err("a blank symbol is rejected");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbol",
            ..
        }
    ));
}

#[tokio::test]
async fn meta_and_asset_ctxs_parses_the_recorded_universe() {
    let server = mock_meta().await;
    let rest = adapter_at(&server, CANDLE_END_MS);

    let contexts = rest.meta_and_asset_ctxs().await.expect("asset contexts");

    assert_eq!(contexts.len(), 235, "universe and contexts pair by index");

    let btc = contexts
        .iter()
        .find(|context| context.coin == "BTC")
        .expect("BTC is listed");
    assert_eq!(btc.funding, Some(Decimal::new(125, 7)));
    assert_eq!(btc.open_interest, Some(qty("51388.03964")));
    assert_eq!(btc.mark_px, Some(price("43525.0")));
    assert_eq!(btc.oracle_px, Some(price("43523.0")));
    assert_eq!(btc.mid_px, Some(price("43524.5")));
    assert_eq!(
        btc.day_ntl_vlm,
        Some(
            Money::parse("11954261134.8875923157", Currency::Usd)
                .expect("recorded BTC notional is exact")
        )
    );

    let paxg = contexts
        .iter()
        .find(|context| context.coin == "PAXG")
        .expect("PAXG is listed");
    assert_eq!(paxg.mark_px, Some(price("3753.95")));
}

#[tokio::test]
async fn meta_and_asset_ctxs_keeps_null_fields_as_none_and_real_zeros_as_values() {
    let server = mock_meta().await;
    let rest = adapter_at(&server, CANDLE_END_MS);

    let contexts = rest.meta_and_asset_ctxs().await.expect("asset contexts");
    let matic = contexts
        .iter()
        .find(|context| context.coin == "MATIC")
        .expect("MATIC is listed");

    assert_eq!(
        matic.mid_px, None,
        "the venue sends midPx: null for a market with no quotes"
    );
    assert_eq!(matic.open_interest, Some(qty("0.0")));
    assert_eq!(matic.funding, Some(Decimal::ZERO));
}

#[tokio::test]
async fn meta_and_asset_ctxs_fails_closed_when_the_arrays_disagree() {
    let mismatched = r#"[{"universe":[{"name":"BTC","szDecimals":5},{"name":"ETH","szDecimals":4}]},[{"funding":"0.0000125"}]]"#;
    let server =
        mock_info_times_with_body(json!({ "type": "metaAndAssetCtxs" }), mismatched, 1).await;
    let rest = adapter_at(&server, CANDLE_END_MS);

    let error = rest
        .meta_and_asset_ctxs()
        .await
        .expect_err("mismatched positional arrays must not be zipped");
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(message_of(&error).contains("contexts"));
}

#[tokio::test]
async fn asset_context_returns_one_coin_and_rejects_unlisted_coins() {
    let server =
        mock_info_times_with_body(json!({ "type": "metaAndAssetCtxs" }), META_FIXTURE, 2).await;
    let rest = adapter_at(&server, CANDLE_END_MS);

    let context = rest.asset_context("PAXG").await.expect("PAXG context");
    assert_eq!(context.coin, "PAXG");
    assert_eq!(context.oracle_px, Some(price("3754.7")));

    let error = rest
        .asset_context("NOTACOIN")
        .await
        .expect_err("an unlisted coin is a venue error");
    assert!(matches!(
        error,
        DataError::Venue {
            venue: ProviderId::Hyperliquid,
            ..
        }
    ));
    assert!(message_of(&error).contains("NOTACOIN"));
}

#[tokio::test]
async fn http_failures_map_to_sanitized_venue_errors() {
    let server = mock_info_times(
        candle_request_body(),
        ResponseTemplate::new(500).set_body_string("upstream\nunavailable  "),
        1,
    )
    .await;
    let rest = adapter_at(&server, CANDLE_END_MS);

    let error = rest
        .backfill(&candle_request())
        .await
        .expect_err("HTTP 500 is a venue error");

    let DataError::Venue { venue, message } = &error else {
        panic!("expected DataError::Venue, got {error:?}");
    };
    assert_eq!(*venue, ProviderId::Hyperliquid);
    assert!(message.contains("500"), "the status is reported: {message}");
    assert!(
        message.contains("upstream unavailable"),
        "the body snippet is reported on one line: {message}"
    );
    assert!(!message.contains('\n'), "control characters are stripped");
}

#[tokio::test]
async fn malformed_json_maps_to_a_protocol_error() {
    let server =
        mock_info_times_with_body(json!({ "type": "l2Book", "coin": "BTC" }), "{not json", 1).await;
    let rest = adapter_at(&server, CANDLE_END_MS);

    let error = rest
        .snapshot_book("BTC/USD", 5)
        .await
        .expect_err("a malformed body is a protocol error");
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(message_of(&error).contains("l2Book payload"));
}

#[tokio::test]
async fn subscribe_is_unsupported_because_rest_does_not_stream() {
    let rest = HyperliquidRest::with_base_url("http://127.0.0.1:9").expect("client builds");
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
fn capabilities_report_book_candles_funding_and_open_interest_only() {
    let capabilities = HyperliquidRest::new()
        .expect("client builds")
        .capabilities();

    assert!(capabilities.book);
    assert!(capabilities.candles);
    assert!(capabilities.funding);
    assert!(capabilities.open_interest);
    assert!(!capabilities.trades);
    assert!(!capabilities.streaming);
    assert!(!capabilities.unofficial);
    assert!(!capabilities.supports(Capability::Streaming));
}

#[test]
fn the_symbol_table_is_explicit_and_never_fuzzy() {
    assert_eq!(
        HyperliquidRest::coin_for_symbol("BTC/USD").expect("BTC is mapped"),
        "BTC"
    );
    assert_eq!(
        HyperliquidRest::coin_for_symbol("PAXG/USD").expect("PAXG is mapped"),
        "PAXG"
    );
    assert_eq!(HyperliquidRest::symbol_for_coin("PAXG"), Some("PAXG/USD"));
    assert_eq!(HyperliquidRest::symbol_for_coin("NOTACOIN"), None);

    for symbol in ["btc/usd", "BTCUSD", "BTC", " BTC/USD", "BTC/USD "] {
        let error = HyperliquidRest::coin_for_symbol(symbol)
            .expect_err("only the exact table entry is accepted");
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
}

#[test]
fn every_mapped_coin_appears_in_the_recorded_meta_universe() {
    let meta: Value = serde_json::from_str(UNIVERSE_SNAPSHOT).expect("universe snapshot is JSON");
    let universe = meta[0]["universe"]
        .as_array()
        .expect("meta.universe is an array");
    let live: Vec<&str> = universe
        .iter()
        .filter(|asset| asset["isDelisted"] != json!(true))
        .filter_map(|asset| asset["name"].as_str())
        .collect();

    for (symbol, coin) in ap_data::hyperliquid::rest::SYMBOL_COINS {
        assert!(
            live.contains(coin),
            "{symbol} maps to {coin}, which the venue does not list"
        );
    }
}

#[test]
fn base_urls_point_at_the_right_network() {
    assert_eq!(
        HyperliquidRest::new().expect("client builds").base_url(),
        HYPERLIQUID_MAINNET
    );
    assert!(
        HyperliquidRest::testnet()
            .expect("client builds")
            .base_url()
            .contains("-testnet")
    );
    assert_eq!(
        HyperliquidRest::with_base_url("http://127.0.0.1:1234/")
            .expect("client builds")
            .base_url(),
        "http://127.0.0.1:1234",
        "a trailing slash is trimmed once at construction"
    );
    assert_eq!(HYPERLIQUID_MAINNET, "https://api.hyperliquid.xyz");
    assert_eq!(HYPERLIQUID_TESTNET, "https://api.hyperliquid-testnet.xyz");
}
