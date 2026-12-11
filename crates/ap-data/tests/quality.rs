//! Integration tests for the data-quality monitor.
//!
//! Every instant is constructed from an explicit Unix millisecond value, so the
//! tests never read the machine clock. Nothing here touches the network or the
//! filesystem.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use ap_core::enums::{FeedStatus, ProviderId};
use ap_core::{Price, Qty};
use ap_data::quality::{QualityConfig, QualityConfigError, QualityMonitor};
use ap_data::{BookDelta, FeedHealth, MarketEvent, SessionCalendar, SessionId, Tick, Trade};
use jiff::civil::date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use rust_decimal::Decimal;

/// `2026-01-01T00:00:00Z` in Unix milliseconds.
const T0_MS: i64 = 1_767_225_600_000;

/// One second in milliseconds.
const SECOND_MS: i64 = 1_000;

/// Builds an instant from Unix milliseconds.
fn at(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("test instant is representable")
}

/// Adds a signed millisecond offset to an instant.
fn plus(base: Timestamp, millis: i64) -> Timestamp {
    base.checked_add(SignedDuration::from_millis(millis))
        .expect("test instant stays representable")
}

/// Builds an instant from a civil datetime in `zone`.
fn venue_instant(zone: &str, year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    let zone = TimeZone::get(zone).expect("test zone is in the tzdb");
    date(year, month, day)
        .at(hour, minute, 0, 0)
        .to_zoned(zone)
        .expect("test instant is valid")
        .timestamp()
}

/// Builds an instant from an `America/New_York` civil datetime.
fn ny(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    venue_instant("America/New_York", year, month, day, hour, minute)
}

/// The shared valid configuration: 5 s stale, 15 s disconnect, 100 ms budget.
fn config() -> QualityConfig {
    config_window(8)
}

/// A valid configuration with a specific `MAD` window.
fn config_window(window: usize) -> QualityConfig {
    QualityConfig::new(
        SignedDuration::from_secs(5),
        SignedDuration::from_secs(15),
        100,
        window,
        Decimal::from(6),
        Decimal::from(10),
        Decimal::from(30),
    )
    .expect("test configuration is valid")
}

/// A monitor with the shared configuration and no calendar.
fn new_monitor() -> QualityMonitor {
    QualityMonitor::new(config(), None).expect("valid configuration")
}

/// Builds a tick event with a `last` price.
fn tick_event(
    symbol: &str,
    venue: ProviderId,
    price: &str,
    venue_time: Option<Timestamp>,
    received_at: Timestamp,
    sequence: Option<u64>,
) -> MarketEvent {
    MarketEvent::Tick(Tick {
        symbol: symbol.to_owned(),
        venue,
        last: Some(Price::try_from(price).expect("test price is valid")),
        bid: None,
        ask: None,
        bid_qty: None,
        ask_qty: None,
        open_24h: None,
        venue_time,
        received_at,
        sequence,
    })
}

/// Builds a trade event.
fn trade_event(venue: ProviderId, price: &str, sequence: u64, instant: Timestamp) -> MarketEvent {
    MarketEvent::Trade(Trade {
        symbol: "BTC/USD".to_owned(),
        venue,
        price: Price::try_from(price).expect("test price is valid"),
        qty: Qty::try_from("1").expect("test quantity is valid"),
        side: None,
        trade_id: None,
        venue_time: Some(instant),
        received_at: instant,
        sequence: Some(sequence),
    })
}

/// Builds an empty book delta, which still carries liveness and a sequence.
fn delta_event(venue: ProviderId, sequence: u64, instant: Timestamp) -> MarketEvent {
    MarketEvent::BookDelta(BookDelta {
        symbol: "BTC/USD".to_owned(),
        venue,
        bids: Vec::new(),
        asks: Vec::new(),
        venue_time: Some(instant),
        received_at: instant,
        sequence: Some(sequence),
    })
}

/// Pushes one BTC/USD tick at `offset_ms` after [`T0_MS`].
fn push_btc(monitor: &mut QualityMonitor, price: &str, offset_ms: i64, sequence: Option<u64>) {
    let instant = plus(at(T0_MS), offset_ms);
    monitor.observe(&tick_event(
        "BTC/USD",
        ProviderId::Kraken,
        price,
        Some(instant),
        instant,
        sequence,
    ));
}

/// Pushes one tick for an explicit symbol and venue at `offset_ms` after [`T0_MS`].
fn push_tick(
    monitor: &mut QualityMonitor,
    symbol: &str,
    venue: ProviderId,
    price: &str,
    offset_ms: i64,
) {
    let instant = plus(at(T0_MS), offset_ms);
    monitor.observe(&tick_event(
        symbol,
        venue,
        price,
        Some(instant),
        instant,
        None,
    ));
}

/// Reads one feed's health at `offset_ms` after [`T0_MS`].
fn health_at(
    monitor: &QualityMonitor,
    symbol: &str,
    venue: ProviderId,
    offset_ms: i64,
) -> FeedHealth {
    monitor.health(symbol, venue, plus(at(T0_MS), offset_ms))
}

/// Asserts a computed score to within floating-point display noise.
fn assert_score(health: &FeedHealth, expected: f64) {
    let difference = (health.quality_score - expected).abs();
    assert!(
        difference < 1e-9,
        "quality score {} is not {expected} (status {:?}, error {:?})",
        health.quality_score,
        health.status,
        health.error
    );
}

/// The sanitized note, or an empty string when there is none.
fn note(health: &FeedHealth) -> &str {
    health.error.as_deref().unwrap_or("")
}

#[test]
fn staleness_transitions_are_exact_and_monotonic() {
    let mut monitor = new_monitor();
    let t0 = at(T0_MS);
    monitor.observe(&tick_event(
        "BTC/USD",
        ProviderId::Kraken,
        "100",
        Some(t0),
        t0,
        Some(1),
    ));

    let live = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 5_000);
    assert_eq!(live.status, FeedStatus::Live);
    assert_eq!(live.last_event_at, Some(t0));
    assert_eq!(live.last_received_at, Some(t0));
    assert_eq!(live.sequence_gaps, 0);
    assert_eq!(live.latency_ms, 0);
    assert!(live.error.is_none(), "a healthy feed has no note");
    assert_score(&live, 100.0);

    let stale = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 5_001);
    assert_eq!(stale.status, FeedStatus::Stale);
    assert!(note(&stale).contains("no event for 5001 ms"));
    assert!(
        stale.quality_score < 100.0,
        "staleness must degrade the score"
    );

    let later_stale = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 15_000);
    assert_eq!(later_stale.status, FeedStatus::Stale);
    assert!(
        later_stale.quality_score < stale.quality_score,
        "longer staleness must score lower"
    );

    let disconnected = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 15_001);
    assert_eq!(disconnected.status, FeedStatus::Disconnected);
    assert!(note(&disconnected).contains("no event for 15001 ms"));
    assert_score(&disconnected, 0.0);
}

#[test]
fn freshness_anchor_uses_the_later_of_venue_and_receipt_time() {
    let mut monitor = new_monitor();
    let t0 = at(T0_MS);

    // The venue stamped the event at t0 but it reached us four seconds later.
    let received = plus(t0, 4_000);
    monitor.observe(&tick_event(
        "BTC/USD",
        ProviderId::Kraken,
        "100",
        Some(t0),
        received,
        None,
    ));

    let health = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 8_000);
    assert_eq!(
        health.status,
        FeedStatus::Live,
        "the receipt time, not the older venue stamp, sets the age"
    );
    assert_eq!(health.last_event_at, Some(t0));
    assert_eq!(health.last_received_at, Some(received));

    // A venue clock ten seconds behind local time must not age the feed; the
    // difference is reported as latency, not as extra freshness.
    let mut slow_clock = new_monitor();
    slow_clock.observe(&tick_event(
        "BTC/USD",
        ProviderId::Kraken,
        "100",
        Some(plus(t0, -10_000)),
        t0,
        None,
    ));
    let health = health_at(&slow_clock, "BTC/USD", ProviderId::Kraken, 0);
    assert_eq!(health.status, FeedStatus::Live);
    assert_eq!(
        health.latency_ms, 10_000,
        "a lagging venue clock is positive latency, not negative freshness"
    );
}

#[test]
fn closed_calendar_session_is_an_expected_closure_not_an_outage() {
    let calendar = SessionCalendar::new(SessionId::UsEquities).expect("compiled-in calendar");
    let mut monitor = QualityMonitor::new(config(), Some(calendar)).expect("valid configuration");
    let open = ny(2026, 1, 2, 15, 0); // Friday, regular session.
    monitor.observe(&tick_event(
        "SPY",
        ProviderId::YahooFinance,
        "600",
        Some(open),
        open,
        None,
    ));

    let during = plus(open, 1_000);
    let health = monitor.health("SPY", ProviderId::YahooFinance, during);
    assert_eq!(health.status, FeedStatus::Live);
    assert_score(&health, 100.0);

    // 16:00 New York is the half-open close: the venue is already closed.
    let close = ny(2026, 1, 2, 16, 0);
    let at_close = monitor.health("SPY", ProviderId::YahooFinance, close);
    assert_eq!(at_close.status, FeedStatus::Unavailable);
    assert!(note(&at_close).contains("expected closure: outside-session"));
    assert_score(&at_close, 100.0);

    let weekend = ny(2026, 1, 3, 12, 0); // Saturday.
    let health = monitor.health("SPY", ProviderId::YahooFinance, weekend);
    assert_eq!(
        health.status,
        FeedStatus::Unavailable,
        "a Saturday must not report STALE or DISCONNECTED"
    );
    assert!(note(&health).contains("expected closure: weekend"));
    assert!(
        !note(&health).contains("no event for"),
        "an expected closure must not be penalized as silence"
    );
    assert_score(&health, 100.0);
}

#[test]
fn sequence_gaps_duplicates_out_of_order_and_absent_sequences() {
    let mut monitor = new_monitor();
    let t0 = at(T0_MS);

    push_btc(&mut monitor, "100", 0, Some(10));
    push_btc(&mut monitor, "100", SECOND_MS, Some(11));
    push_btc(&mut monitor, "100", 2 * SECOND_MS, Some(14));

    let health = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 3_000);
    assert_eq!(health.status, FeedStatus::Live);
    assert_eq!(health.sequence_gaps, 2, "12 and 13 are missing");
    assert_score(&health, 90.0);

    push_btc(&mut monitor, "100", 3 * SECOND_MS, Some(14)); // duplicate
    push_btc(&mut monitor, "100", 4 * SECOND_MS, Some(13)); // older
    let after_bad = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 5_000);
    assert_eq!(
        after_bad.sequence_gaps, 2,
        "duplicates and older sequences never lower the counter"
    );

    push_btc(&mut monitor, "100", 5 * SECOND_MS, Some(15)); // expected
    push_btc(&mut monitor, "100", 6 * SECOND_MS, None); // no sequence at all
    push_btc(&mut monitor, "100", 7 * SECOND_MS, Some(16)); // still expected
    let final_health = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 8_000);
    assert_eq!(final_health.sequence_gaps, 2);
    assert_eq!(final_health.last_event_at, Some(plus(t0, 7 * SECOND_MS)));
}

#[test]
fn trade_and_book_delta_sequences_share_the_expectation() {
    let mut monitor = new_monitor();
    let t0 = at(T0_MS);

    monitor.observe(&trade_event(ProviderId::Kraken, "100", 1, t0));
    monitor.observe(&delta_event(ProviderId::Kraken, 5, plus(t0, SECOND_MS)));
    monitor.observe(&trade_event(
        ProviderId::Kraken,
        "100",
        6,
        plus(t0, 2 * SECOND_MS),
    ));

    let health = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 3_000);
    assert_eq!(health.sequence_gaps, 3, "2, 3 and 4 are missing");
    assert_score(&health, 85.0);
}

#[test]
fn venue_reset_is_observable_and_never_a_negative_gap() {
    let mut monitor = new_monitor();
    let t0 = at(T0_MS);

    push_btc(&mut monitor, "100", 0, Some(100));
    push_btc(&mut monitor, "100", SECOND_MS, Some(101));
    monitor.note_venue_reset("BTC/USD", ProviderId::Kraken);
    assert_eq!(monitor.sequence_resets("BTC/USD", ProviderId::Kraken), 1);

    push_btc(&mut monitor, "100", 2 * SECOND_MS, Some(0));
    push_btc(&mut monitor, "100", 3 * SECOND_MS, Some(1));
    let health = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 10_000);
    assert_eq!(
        health.sequence_gaps, 0,
        "a declared restart starts a new expectation"
    );
    assert_eq!(health.last_event_at, Some(plus(t0, 3 * SECOND_MS)));

    // Without a declared reset a backwards sequence is ignored for gap
    // accounting, but the event still proves the feed is alive.
    push_btc(&mut monitor, "100", 4 * SECOND_MS, Some(0));
    let health = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 5_000);
    assert_eq!(health.sequence_gaps, 0);
    assert_eq!(health.last_event_at, Some(plus(t0, 4 * SECOND_MS)));
}

#[test]
fn sequence_gap_penalty_is_capped_by_config() {
    let mut monitor = new_monitor();
    push_btc(&mut monitor, "100", 0, Some(1));
    push_btc(&mut monitor, "100", SECOND_MS, Some(1_001));

    let health = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 2_000);
    assert_eq!(health.sequence_gaps, 999);
    assert_score(&health, 70.0);
}

#[test]
fn mad_accepts_a_normal_series() {
    let mut monitor = new_monitor();
    let prices = ["100", "100.5", "99.5", "100.2", "99.8", "100.1", "99.9"];

    for (index, price) in prices.iter().enumerate() {
        push_btc(
            &mut monitor,
            price,
            i64::try_from(index).expect("small index") * SECOND_MS,
            None,
        );
    }

    let health = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 10_000);
    assert_eq!(health.status, FeedStatus::Live);
    assert!(health.error.is_none(), "a normal tape is not an outlier");
    assert_score(&health, 100.0);
}

#[test]
fn mad_flags_one_spike_and_recovers_when_it_leaves_the_window() {
    let mut monitor = QualityMonitor::new(config_window(6), None).expect("valid configuration");
    for (index, price) in ["100", "100.5", "99.5", "100.2", "99.8"].iter().enumerate() {
        push_btc(
            &mut monitor,
            price,
            i64::try_from(index).expect("small index") * SECOND_MS,
            None,
        );
    }

    push_btc(&mut monitor, "500", 5 * SECOND_MS, None);
    let spiked = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 10_000);
    assert_score(&spiked, 90.0);

    // Six normal prices evict the spike from a six-slot window.
    for step in 0..6 {
        push_btc(&mut monitor, "100", (6 + i64::from(step)) * SECOND_MS, None);
    }
    let recovered = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 12_000);
    assert_score(&recovered, 100.0);
    assert!(recovered.error.is_none());
}

#[test]
fn mad_handles_a_flat_series_without_dividing_by_zero() {
    let mut monitor = new_monitor();
    for index in 0..4 {
        push_btc(&mut monitor, "100", i64::from(index) * SECOND_MS, None);
    }
    let flat = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 4_000);
    assert_score(&flat, 100.0);

    push_btc(&mut monitor, "200", 4 * SECOND_MS, None);
    let spiked = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 5_000);
    assert_score(&spiked, 90.0);
}

#[test]
fn resetting_the_price_window_clears_the_outlier_count() {
    let mut monitor = QualityMonitor::new(config_window(6), None).expect("valid configuration");
    for (index, price) in ["100", "100.5", "99.5", "100.2", "99.8"].iter().enumerate() {
        push_btc(
            &mut monitor,
            price,
            i64::try_from(index).expect("small index") * SECOND_MS,
            None,
        );
    }
    push_btc(&mut monitor, "500", 5 * SECOND_MS, None);
    assert_score(
        &health_at(&monitor, "BTC/USD", ProviderId::Kraken, 10_000),
        90.0,
    );

    monitor.reset_window("BTC/USD", ProviderId::Kraken);
    let reset = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 10_000);
    assert_score(&reset, 100.0);
    assert!(reset.error.is_none());

    push_btc(&mut monitor, "100", 6 * SECOND_MS, None);
    assert_score(
        &health_at(&monitor, "BTC/USD", ProviderId::Kraken, 10_000),
        100.0,
    );
}

#[test]
fn cross_venue_divergence_degrades_both_live_venues() {
    let mut monitor = new_monitor();
    push_tick(&mut monitor, "BTC/USD", ProviderId::Kraken, "100", 0);
    push_tick(&mut monitor, "BTC/USD", ProviderId::Hyperliquid, "101", 0);

    let kraken = health_at(&monitor, "BTC/USD", ProviderId::Kraken, SECOND_MS);
    let hyperliquid = health_at(&monitor, "BTC/USD", ProviderId::Hyperliquid, SECOND_MS);

    for health in [&kraken, &hyperliquid] {
        assert_eq!(health.status, FeedStatus::Live);
        assert!(
            note(health).contains("cross-venue divergence"),
            "every divergent venue names the spread: {:?}",
            health.error
        );
        assert!(note(health).contains("99.5 bps"));
        assert_score(health, 80.0);
    }
}

#[test]
fn converged_or_single_venue_symbols_are_not_divergent() {
    let mut converged = new_monitor();
    push_tick(&mut converged, "BTC/USD", ProviderId::Kraken, "100", 0);
    push_tick(
        &mut converged,
        "BTC/USD",
        ProviderId::Hyperliquid,
        "100.05",
        0,
    );
    for venue in [ProviderId::Kraken, ProviderId::Hyperliquid] {
        let health = health_at(&converged, "BTC/USD", venue, SECOND_MS);
        assert!(health.error.is_none(), "5 bps is inside the 10 bps budget");
        assert_score(&health, 100.0);
    }

    let mut single = new_monitor();
    push_tick(&mut single, "BTC/USD", ProviderId::Kraken, "100", 0);
    let health = health_at(&single, "BTC/USD", ProviderId::Kraken, SECOND_MS);
    assert!(
        health.error.is_none(),
        "one venue cannot diverge from itself"
    );
    assert_score(&health, 100.0);
}

#[test]
fn stale_venues_are_never_compared_for_divergence() {
    let mut monitor = new_monitor();
    let t0 = at(T0_MS);
    monitor.observe(&tick_event(
        "BTC/USD",
        ProviderId::Kraken,
        "100",
        Some(t0),
        t0,
        None,
    ));
    let fresh = plus(t0, 14 * SECOND_MS);
    monitor.observe(&tick_event(
        "BTC/USD",
        ProviderId::Hyperliquid,
        "200",
        Some(fresh),
        fresh,
        None,
    ));

    let stale = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 14_500);
    let live = health_at(&monitor, "BTC/USD", ProviderId::Hyperliquid, 14_500);
    assert_eq!(stale.status, FeedStatus::Stale);
    assert_eq!(live.status, FeedStatus::Live);
    assert!(
        !note(&live).contains("divergence"),
        "a stale venue must not pull a live venue into a divergence verdict"
    );
    assert_score(&live, 100.0);
}

#[test]
fn latency_is_saturating_and_penalized_above_budget() {
    let mut monitor = new_monitor();
    let t0 = at(T0_MS);
    monitor.observe(&tick_event(
        "BTC/USD",
        ProviderId::Kraken,
        "100",
        Some(t0),
        plus(t0, 50),
        None,
    ));
    let healthy = health_at(&monitor, "BTC/USD", ProviderId::Kraken, SECOND_MS);
    assert_eq!(healthy.latency_ms, 50);
    assert_score(&healthy, 100.0);

    monitor.observe(&tick_event(
        "BTC/USD",
        ProviderId::Kraken,
        "100",
        Some(plus(t0, SECOND_MS)),
        plus(t0, SECOND_MS + 300),
        None,
    ));
    let late = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 1_400);
    assert_eq!(late.latency_ms, 300);
    assert_score(&late, 90.0);

    let mut skewed = new_monitor();
    skewed.observe(&tick_event(
        "BTC/USD",
        ProviderId::Kraken,
        "100",
        Some(plus(t0, 500)),
        t0,
        None,
    ));
    let skew = health_at(&skewed, "BTC/USD", ProviderId::Kraken, 0);
    assert_eq!(skew.latency_ms, 0, "negative venue clock skew becomes 0");
    assert_score(&skew, 100.0);

    let mut enormous = new_monitor();
    let received = plus(t0, 5_000_000_000);
    enormous.observe(&tick_event(
        "BTC/USD",
        ProviderId::Kraken,
        "100",
        Some(t0),
        received,
        None,
    ));
    let saturated = health_at(&enormous, "BTC/USD", ProviderId::Kraken, 5_000_000_000);
    assert_eq!(saturated.latency_ms, u32::MAX);
    assert_score(&saturated, 90.0);
}

#[test]
fn score_stays_in_bounds_and_recovers_after_fresh_data() {
    let mut monitor = new_monitor();
    push_btc(&mut monitor, "100", 0, Some(1));
    push_btc(&mut monitor, "100", SECOND_MS, Some(2));

    let disconnected = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 60_000);
    assert_eq!(disconnected.status, FeedStatus::Disconnected);
    assert_score(&disconnected, 0.0);
    assert!((0.0..=100.0).contains(&disconnected.quality_score));

    let fresh = plus(at(T0_MS), 60_000);
    monitor.observe(&tick_event(
        "BTC/USD",
        ProviderId::Kraken,
        "100",
        Some(fresh),
        fresh,
        Some(3),
    ));
    let recovered = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 60_000);
    assert_eq!(recovered.status, FeedStatus::Live);
    assert_score(&recovered, 100.0);
    assert!(recovered.error.is_none());
}

#[test]
fn health_all_is_ordered_and_reports_unknown_feeds() {
    let mut monitor = new_monitor();
    push_tick(&mut monitor, "ETH/USD", ProviderId::Kraken, "20", 0);
    push_tick(&mut monitor, "BTC/USD", ProviderId::Hyperliquid, "100", 0);
    push_tick(&mut monitor, "BTC/USD", ProviderId::Kraken, "100", 0);

    let all = monitor.health_all(plus(at(T0_MS), SECOND_MS));
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].symbol.as_deref(), Some("BTC/USD"));
    assert_eq!(all[0].venue, ProviderId::Hyperliquid);
    assert_eq!(all[1].symbol.as_deref(), Some("BTC/USD"));
    assert_eq!(all[1].venue, ProviderId::Kraken);
    assert_eq!(all[2].symbol.as_deref(), Some("ETH/USD"));
    assert_eq!(all[2].venue, ProviderId::Kraken);

    let unknown = monitor.health("NOPE/USD", ProviderId::Kraken, at(T0_MS));
    assert_eq!(unknown.status, FeedStatus::Unavailable);
    assert_eq!(unknown.last_event_at, None);
    assert_eq!(unknown.last_received_at, None);
    assert_eq!(unknown.latency_ms, 0);
    assert!(note(&unknown).contains("no data observed"));
    assert_score(&unknown, 0.0);
}

#[test]
fn malformed_optional_fields_do_not_panic() {
    let mut monitor = new_monitor();
    let t0 = at(T0_MS);
    let bare = Tick {
        symbol: "BTC/USD".to_owned(),
        venue: ProviderId::Kraken,
        last: None,
        bid: None,
        ask: None,
        bid_qty: None,
        ask_qty: None,
        open_24h: None,
        venue_time: None,
        received_at: t0,
        sequence: None,
    };
    monitor.observe(&MarketEvent::Tick(bare));

    let health = health_at(&monitor, "BTC/USD", ProviderId::Kraken, 0);
    assert_eq!(health.status, FeedStatus::Live);
    assert_eq!(health.latency_ms, 0);
    assert_eq!(health.sequence_gaps, 0);
    assert_score(&health, 100.0);

    let zero = tick_event("ZERO/USD", ProviderId::Kraken, "0", Some(t0), t0, None);
    monitor.observe(&zero);
    let zero_health = health_at(&monitor, "ZERO/USD", ProviderId::Kraken, 0);
    assert_eq!(zero_health.status, FeedStatus::Live);
}

#[test]
fn config_validation_rejects_impossible_combinations() {
    let base = config();
    assert!(base.validate().is_ok());

    let equal = QualityConfig::new(
        base.stale_after,
        base.stale_after,
        base.latency_budget_ms,
        base.mad_window,
        base.mad_k,
        base.divergence_bps,
        base.max_gap_penalty,
    )
    .expect_err("disconnect == stale is invalid");
    assert!(matches!(
        equal,
        QualityConfigError::DisconnectNotAfterStale { .. }
    ));

    let reversed = QualityConfig::new(
        base.stale_after,
        SignedDuration::from_secs(4),
        base.latency_budget_ms,
        base.mad_window,
        base.mad_k,
        base.divergence_bps,
        base.max_gap_penalty,
    )
    .expect_err("disconnect < stale is invalid");
    assert!(matches!(
        reversed,
        QualityConfigError::DisconnectNotAfterStale { .. }
    ));

    let zero_stale = QualityConfig {
        stale_after: SignedDuration::ZERO,
        ..base.clone()
    };
    assert!(matches!(
        zero_stale.validate(),
        Err(QualityConfigError::StaleNotPositive)
    ));

    let zero_budget = QualityConfig {
        latency_budget_ms: 0,
        ..base.clone()
    };
    assert!(matches!(
        zero_budget.validate(),
        Err(QualityConfigError::LatencyBudgetZero)
    ));

    let small_window = QualityConfig {
        mad_window: 2,
        ..base.clone()
    };
    assert!(matches!(
        small_window.validate(),
        Err(QualityConfigError::WindowTooSmall { .. })
    ));

    let zero_k = QualityConfig {
        mad_k: Decimal::ZERO,
        ..base.clone()
    };
    assert!(matches!(
        zero_k.validate(),
        Err(QualityConfigError::MadKNotPositive)
    ));

    let zero_divergence = QualityConfig {
        divergence_bps: Decimal::ZERO,
        ..base.clone()
    };
    assert!(matches!(
        zero_divergence.validate(),
        Err(QualityConfigError::DivergenceNotPositive)
    ));

    let huge_gap_penalty = QualityConfig {
        max_gap_penalty: Decimal::from(101),
        ..base.clone()
    };
    assert!(matches!(
        huge_gap_penalty.validate(),
        Err(QualityConfigError::GapPenaltyOutOfRange { .. })
    ));

    let invalid = QualityConfig {
        disconnect_after: base.stale_after,
        ..base
    };
    assert!(
        QualityMonitor::new(invalid, None).is_err(),
        "the monitor re-validates its configuration"
    );
}
