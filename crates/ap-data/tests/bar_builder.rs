//! Bar-builder tests: session anchoring, half-open boundaries, truncation, gaps.
//!
//! Every instant is built from an explicit civil date in the venue's own IANA
//! zone (or UTC), so an expectation reads as "09:30 in New York" and no test
//! depends on the machine clock or its local time zone. Nothing here touches the
//! network: the calendars are compiled in and the trades are constructed locally.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::unreadable_literal
)]

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Price, Qty};
use ap_data::bar_builder::{BarBuilder, BarBuilderConfig, build_bars};
use ap_data::{
    Bar, DataError, SessionCalendar, SessionId, SessionPhase, Tick, Trade, timeframe_millis,
};
use jiff::civil::date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use rust_decimal::Decimal;

/// Venue every constructed event carries. The builder only compares it with its
/// own configuration, so one constant keeps the fixtures short.
const VENUE: ProviderId = ProviderId::Hyperliquid;

/// Crypto symbol used by the 24/7 cases.
const CRYPTO: &str = "BTC/USD";

/// Equity symbol used by the New York cases.
const EQUITY: &str = "AAPL";

/// FX symbol used by the week-structure case.
const FX: &str = "EUR/USD";

/// An instant built from a civil datetime in `zone`.
fn venue(zone: &str, year: i16, month: i8, day: i8, hour: i8, minute: i8, second: i8) -> Timestamp {
    let zone = TimeZone::get(zone).expect("test zone is in the tzdb");
    date(year, month, day)
        .at(hour, minute, second, 0)
        .to_zoned(zone)
        .expect("test instant is valid")
        .timestamp()
}

/// An instant built from a UTC civil datetime.
fn utc(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    venue("UTC", year, month, day, hour, minute, 0)
}

/// An instant built from a UTC civil datetime with seconds.
fn utc_s(year: i16, month: i8, day: i8, hour: i8, minute: i8, second: i8) -> Timestamp {
    venue("UTC", year, month, day, hour, minute, second)
}

/// An instant built from an `America/New_York` civil datetime.
fn ny(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    venue("America/New_York", year, month, day, hour, minute, 0)
}

/// An instant built from an `America/New_York` civil datetime with seconds.
fn ny_s(year: i16, month: i8, day: i8, hour: i8, minute: i8, second: i8) -> Timestamp {
    venue("America/New_York", year, month, day, hour, minute, second)
}

/// An instant built from an `America/Chicago` civil datetime.
fn chicago(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    venue("America/Chicago", year, month, day, hour, minute, 0)
}

/// An instant built from an `Asia/Tokyo` civil datetime.
fn tokyo(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    venue("Asia/Tokyo", year, month, day, hour, minute, 0)
}

/// An exact price.
fn price(text: &str) -> Price {
    Price::try_from(text).expect("test price is valid")
}

/// An exact quantity.
fn qty(text: &str) -> Qty {
    Qty::try_from(text).expect("test quantity is valid")
}

/// `instant` plus one second, used as the default local receipt time.
fn receipt(instant: Timestamp) -> Timestamp {
    instant
        .checked_add(SignedDuration::from_secs(1))
        .expect("receipt time is representable")
}

/// A trade at `at` with the default receipt time one second later.
fn trade(symbol: &str, at: Timestamp, price_text: &str, qty_text: &str) -> Trade {
    Trade {
        symbol: symbol.to_owned(),
        venue: VENUE,
        price: price(price_text),
        qty: qty(qty_text),
        side: None,
        trade_id: None,
        venue_time: Some(at),
        received_at: receipt(at),
        sequence: None,
    }
}

/// A tick whose `last` price is `last`, at `at`.
fn tick(symbol: &str, at: Timestamp, last: Option<&str>) -> Tick {
    Tick {
        symbol: symbol.to_owned(),
        venue: VENUE,
        last: last.map(price),
        bid: None,
        ask: None,
        bid_qty: None,
        ask_qty: None,
        open_24h: None,
        venue_time: Some(at),
        received_at: receipt(at),
        sequence: None,
    }
}

/// A builder for `symbol` on `session`.
fn make_builder(symbol: &str, timeframe: Timeframe, session: SessionId) -> BarBuilder {
    BarBuilder::new(BarBuilderConfig::new(symbol, VENUE, timeframe, session))
        .expect("test configuration is valid")
}

/// Pushes one unit trade and returns the bar it closed, if any.
fn push(builder: &mut BarBuilder, symbol: &str, at: Timestamp, price_text: &str) -> Option<Bar> {
    builder
        .push_trade(&trade(symbol, at, price_text, "1"))
        .expect("trade matches the builder")
}

/// The open times of every bar `times` closes, plus the bar flushed at `flush_at`.
fn opens(
    builder: &mut BarBuilder,
    symbol: &str,
    times: &[Timestamp],
    flush_at: Timestamp,
) -> Vec<Timestamp> {
    let mut opens = Vec::new();
    for &at in times {
        if let Some(bar) = push(builder, symbol, at, "100") {
            opens.push(bar.open_time);
        }
    }
    if let Some(bar) = builder.flush(flush_at) {
        opens.push(bar.open_time);
    }
    opens
}

#[test]
fn constructors_reject_invalid_configurations() {
    let error = BarBuilder::new(BarBuilderConfig::new(
        "  ",
        VENUE,
        Timeframe::H1,
        SessionId::Crypto24x7,
    ))
    .expect_err("a blank symbol is invalid");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbol",
            ..
        }
    ));

    let error = BarBuilder::from_registry_label(CRYPTO, VENUE, Timeframe::H1, "US_EQUITY_REGULAR")
        .expect_err("the label is not a canonical session id");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "session_calendar",
            ..
        }
    ));
    assert!(error.to_string().contains("US_EQUITY_REGULAR"));

    let calendar = SessionCalendar::new(SessionId::UsEquities).expect("calendar resolves");
    let error = BarBuilder::with_calendar(
        BarBuilderConfig::new(CRYPTO, VENUE, Timeframe::H1, SessionId::Crypto24x7),
        calendar,
    )
    .expect_err("a calendar for another session is a caller error");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "session_calendar",
            ..
        }
    ));

    // Every shipped timeframe is anchorable; the rejection path exists for a
    // future `Timeframe` variant without a fixed duration (covered by the unit
    // test on `validate_period_millis`).
    for timeframe in [
        Timeframe::M1,
        Timeframe::M5,
        Timeframe::M15,
        Timeframe::H1,
        Timeframe::H4,
        Timeframe::D1,
    ] {
        let builder = BarBuilder::new(BarBuilderConfig::new(
            CRYPTO,
            VENUE,
            timeframe,
            SessionId::Crypto24x7,
        ))
        .expect("timeframe is anchorable");
        assert_eq!(builder.config().timeframe, timeframe);
    }

    let builder = BarBuilder::from_registry_label(CRYPTO, VENUE, Timeframe::H1, "US_EQUITIES")
        .expect("canonical label resolves");
    assert_eq!(builder.config().session, SessionId::UsEquities);
    assert_eq!(builder.calendar().id(), SessionId::UsEquities);
}

#[test]
fn rejects_events_for_another_symbol_or_venue() {
    let mut builder = make_builder(EQUITY, Timeframe::H1, SessionId::UsEquities);

    let error = builder
        .push_trade(&trade("MSFT", ny(2026, 1, 5, 9, 31), "100", "1"))
        .expect_err("another symbol must be refused");
    assert!(matches!(
        error,
        DataError::InvalidRequest {
            field: "symbol",
            ..
        }
    ));

    let mut wrong_venue = trade(EQUITY, ny(2026, 1, 5, 9, 31), "100", "1");
    wrong_venue.venue = ProviderId::Kraken;
    let error = builder
        .push_trade(&wrong_venue)
        .expect_err("another venue must be refused");
    assert!(matches!(
        error,
        DataError::InvalidRequest { field: "venue", .. }
    ));

    assert!(
        builder.snapshot().is_none(),
        "a rejected event must not open a bucket"
    );
}

#[test]
fn anchors_the_first_bucket_at_the_session_open() {
    let mut builder = make_builder(EQUITY, Timeframe::H1, SessionId::UsEquities);

    assert!(push(&mut builder, EQUITY, ny(2026, 1, 5, 9, 31), "100").is_none());
    assert!(push(&mut builder, EQUITY, ny(2026, 1, 5, 9, 59), "101").is_none());

    let bar = push(&mut builder, EQUITY, ny(2026, 1, 5, 10, 30), "102")
        .expect("the 09:30 bucket ends at 10:30");
    assert_eq!(
        bar.open_time,
        ny(2026, 1, 5, 9, 30),
        "the first bucket opens at the 09:30 ET session open, not at the hour"
    );
    assert_eq!(bar.symbol, EQUITY);
    assert_eq!(bar.venue, VENUE);
    assert_eq!(bar.timeframe, Timeframe::H1);
    assert_eq!(bar.open, price("100"));
    assert_eq!(bar.high, price("101"));
    assert_eq!(bar.low, price("100"));
    assert_eq!(bar.close, price("101"));
    assert_eq!(bar.volume, qty("2"));
    assert_eq!(bar.trades, Some(2));
    assert_eq!(bar.received_at, receipt(ny(2026, 1, 5, 9, 59)));
    assert_eq!(builder.forming_open_time(), Some(ny(2026, 1, 5, 10, 30)));
}

#[test]
fn places_buckets_on_the_timeframe_grid() {
    let mut hourly = make_builder(EQUITY, Timeframe::H1, SessionId::UsEquities);
    assert_eq!(
        opens(
            &mut hourly,
            EQUITY,
            &[
                ny(2026, 1, 5, 9, 31),
                ny(2026, 1, 5, 9, 59),
                ny(2026, 1, 5, 10, 30),
                ny(2026, 1, 5, 11, 15),
                ny(2026, 1, 5, 11, 30),
            ],
            ny(2026, 1, 5, 12, 30),
        ),
        vec![
            ny(2026, 1, 5, 9, 30),
            ny(2026, 1, 5, 10, 30),
            ny(2026, 1, 5, 11, 30),
        ]
    );

    let mut five_minute = make_builder(EQUITY, Timeframe::M5, SessionId::UsEquities);
    assert_eq!(
        opens(
            &mut five_minute,
            EQUITY,
            &[
                ny(2026, 1, 5, 9, 30),
                ny(2026, 1, 5, 9, 34),
                ny(2026, 1, 5, 9, 35),
                ny(2026, 1, 5, 9, 39),
            ],
            ny(2026, 1, 5, 9, 40),
        ),
        vec![ny(2026, 1, 5, 9, 30), ny(2026, 1, 5, 9, 35)]
    );

    let mut one_minute = make_builder(EQUITY, Timeframe::M1, SessionId::UsEquities);
    assert_eq!(
        opens(
            &mut one_minute,
            EQUITY,
            &[
                ny(2026, 1, 5, 9, 30),
                ny(2026, 1, 5, 9, 31),
                ny(2026, 1, 5, 9, 32),
            ],
            ny(2026, 1, 5, 9, 33),
        ),
        vec![
            ny(2026, 1, 5, 9, 30),
            ny(2026, 1, 5, 9, 31),
            ny(2026, 1, 5, 9, 32),
        ]
    );
}

#[test]
fn a_trade_exactly_at_a_bucket_end_belongs_to_the_next_bucket() {
    let mut builder = make_builder(EQUITY, Timeframe::H1, SessionId::UsEquities);

    assert!(push(&mut builder, EQUITY, ny(2026, 1, 5, 9, 30), "100").is_none());
    assert!(push(&mut builder, EQUITY, ny_s(2026, 1, 5, 9, 59, 59), "101").is_none());

    let bar = push(&mut builder, EQUITY, ny(2026, 1, 5, 10, 30), "200")
        .expect("a trade exactly at the end closes the bucket");
    assert_eq!(bar.open_time, ny(2026, 1, 5, 9, 30));
    assert_eq!(
        bar.close,
        price("101"),
        "the 10:30 print is not in this bucket"
    );
    assert_eq!(bar.trades, Some(2));
    assert_eq!(builder.forming_open_time(), Some(ny(2026, 1, 5, 10, 30)));

    assert!(push(&mut builder, EQUITY, ny_s(2026, 1, 5, 10, 30, 1), "201").is_none());
    let bar = builder
        .flush(ny(2026, 1, 5, 11, 30))
        .expect("the 10:30 bucket ends at 11:30");
    assert_eq!(bar.open_time, ny(2026, 1, 5, 10, 30));
    assert_eq!(bar.open, price("200"));
    assert_eq!(bar.close, price("201"));
    assert_eq!(bar.trades, Some(2));
}

#[test]
fn truncates_the_last_bucket_at_the_session_close() {
    let mut hourly = make_builder(EQUITY, Timeframe::H1, SessionId::UsEquities);
    assert!(push(&mut hourly, EQUITY, ny(2026, 1, 5, 15, 31), "100").is_none());
    assert!(
        hourly.flush(ny_s(2026, 1, 5, 15, 59, 59)).is_none(),
        "a bucket is still forming one second before the close"
    );
    let bar = hourly
        .flush(ny(2026, 1, 5, 16, 0))
        .expect("the last hourly bucket closes at 16:00 ET");
    assert_eq!(bar.open_time, ny(2026, 1, 5, 15, 30));

    // A 4h bar for United States equities closes at 13:30 ET and 16:00 ET: the
    // second one is truncated two and a half hours in, never stretched across
    // the overnight gap (audit L2).
    let mut four_hour = make_builder(EQUITY, Timeframe::H4, SessionId::UsEquities);
    assert!(push(&mut four_hour, EQUITY, ny(2026, 1, 5, 9, 31), "100").is_none());
    let bar = push(&mut four_hour, EQUITY, ny(2026, 1, 5, 13, 30), "101")
        .expect("the first 4h bucket closes at 13:30 ET");
    assert_eq!(bar.open_time, ny(2026, 1, 5, 9, 30));
    assert!(push(&mut four_hour, EQUITY, ny(2026, 1, 5, 15, 31), "102").is_none());
    assert!(
        four_hour.flush(ny(2026, 1, 5, 15, 59)).is_none(),
        "the truncated bucket closes at 16:00 ET, not 17:30"
    );
    let bar = four_hour
        .flush(ny(2026, 1, 5, 16, 0))
        .expect("the truncated 4h bucket closes at the session close");
    assert_eq!(bar.open_time, ny(2026, 1, 5, 13, 30));
    assert_eq!(bar.open, price("101"));
    assert_eq!(bar.close, price("102"));
}

#[test]
fn a_trade_at_an_adjacent_window_boundary_opens_the_next_window() {
    // Extended hours: pre-market is 04:00–09:30 and the regular session starts at
    // the same instant the pre-market closes, so 09:30 belongs to the regular
    // session and truncates the last pre-market bucket.
    let mut builder = make_builder(EQUITY, Timeframe::H1, SessionId::UsEquitiesExtended);
    assert!(push(&mut builder, EQUITY, ny(2026, 1, 5, 4, 0), "100").is_none());
    for hour in 5..=9 {
        assert!(
            push(&mut builder, EQUITY, ny(2026, 1, 5, hour, 0), "100").is_some(),
            "each pre-market hour closes the previous bucket"
        );
    }

    let bar = push(&mut builder, EQUITY, ny(2026, 1, 5, 9, 30), "200")
        .expect("the 09:00 pre-market bucket is truncated at 09:30");
    assert_eq!(bar.open_time, ny(2026, 1, 5, 9, 0));
    assert_eq!(
        bar.close,
        price("100"),
        "the 09:30 print belongs to the next window"
    );
    assert_eq!(builder.forming_open_time(), Some(ny(2026, 1, 5, 9, 30)));
    assert_eq!(
        builder
            .calendar()
            .window_containing(ny(2026, 1, 5, 9, 30))
            .expect("the regular session is open at 09:30")
            .phase(),
        SessionPhase::Regular
    );
}

#[test]
fn splits_the_tokyo_session_at_the_lunch_break() {
    let mut builder = make_builder("7203", Timeframe::H1, SessionId::TseEquities);

    assert!(push(&mut builder, "7203", tokyo(2026, 1, 5, 9, 10), "100").is_none());
    let bar = push(&mut builder, "7203", tokyo(2026, 1, 5, 10, 10), "101")
        .expect("the 09:00 bucket closes at 10:00");
    assert_eq!(bar.open_time, tokyo(2026, 1, 5, 9, 0));
    let bar = push(&mut builder, "7203", tokyo(2026, 1, 5, 11, 10), "102")
        .expect("the 10:00 bucket closes at 11:00");
    assert_eq!(bar.open_time, tokyo(2026, 1, 5, 10, 0));

    let bar = push(&mut builder, "7203", tokyo(2026, 1, 5, 12, 40), "200")
        .expect("the 11:00 bucket is truncated at the 11:30 lunch break");
    assert_eq!(bar.open_time, tokyo(2026, 1, 5, 11, 0));
    assert_eq!(
        builder.forming_open_time(),
        Some(tokyo(2026, 1, 5, 12, 30)),
        "the afternoon bucket re-anchors at 12:30, not 11:30"
    );

    let bar = builder
        .flush(tokyo(2026, 1, 5, 15, 30))
        .expect("the afternoon bucket closes at 15:30");
    assert_eq!(bar.open_time, tokyo(2026, 1, 5, 12, 30));

    for open in [tokyo(2026, 1, 5, 9, 0), tokyo(2026, 1, 5, 12, 30)] {
        assert!(open < tokyo(2026, 1, 5, 11, 30) || open >= tokyo(2026, 1, 5, 12, 30));
    }
}

#[test]
fn closes_the_overnight_futures_bucket_at_the_maintenance_break() {
    let mut builder = make_builder("ES", Timeframe::H1, SessionId::CmeFutures);

    assert!(push(&mut builder, "ES", chicago(2026, 1, 5, 15, 30), "100").is_none());
    let bar = push(&mut builder, "ES", chicago(2026, 1, 5, 16, 30), "999")
        .expect("the 15:00 bucket closes at the 16:00 CT break");
    assert_eq!(bar.open_time, chicago(2026, 1, 5, 15, 0));
    assert_eq!(
        bar.high,
        price("100"),
        "a trade during the maintenance break is not ingested"
    );
    assert_eq!(bar.trades, Some(1));
    assert!(
        builder.forming_open_time().is_none(),
        "the break leaves no forming bucket"
    );

    assert!(push(&mut builder, "ES", chicago(2026, 1, 5, 17, 30), "101").is_none());
    assert_eq!(
        builder.forming_open_time(),
        Some(chicago(2026, 1, 5, 17, 0)),
        "the next trade date opens at 17:00 CT"
    );
    let bar = builder
        .flush(chicago(2026, 1, 6, 16, 0))
        .expect("the overnight bucket closes at the next 16:00 CT");
    assert_eq!(bar.open_time, chicago(2026, 1, 5, 17, 0));
}

#[test]
fn does_not_merge_across_the_fx_weekend() {
    let mut builder = make_builder(FX, Timeframe::H1, SessionId::Fx24x5);

    // Friday's window opened Thursday 17:05 New York, so the hourly grid sits at
    // :05 past the hour; the trade at 16:55 falls in the bucket opened at 16:05.
    assert!(push(&mut builder, FX, ny(2026, 1, 9, 16, 55), "100").is_none());
    assert_eq!(builder.forming_open_time(), Some(ny(2026, 1, 9, 16, 5)));

    let bar = push(&mut builder, FX, ny(2026, 1, 10, 10, 0), "999")
        .expect("a Saturday trade closes the Friday bucket");
    assert_eq!(bar.open_time, ny(2026, 1, 9, 16, 5));
    assert_eq!(bar.close, price("100"));
    assert_eq!(bar.trades, Some(1));
    assert!(builder.forming_open_time().is_none());

    assert!(
        push(&mut builder, FX, ny(2026, 1, 10, 11, 0), "999").is_none(),
        "Saturday has no session at all"
    );
    assert!(builder.snapshot().is_none());

    assert!(push(&mut builder, FX, ny(2026, 1, 11, 17, 0), "101").is_none());
    assert_eq!(
        builder.forming_open_time(),
        Some(ny(2026, 1, 11, 17, 0)),
        "the week reopens on Sunday at 17:00 New York"
    );
    let bar = builder
        .flush(ny(2026, 1, 11, 18, 0))
        .expect("the Sunday bucket closes at 18:00");
    assert_eq!(bar.open_time, ny(2026, 1, 11, 17, 0));
}

#[test]
fn skips_a_holiday_and_a_weekend_without_merging_buckets() {
    let mut builder = make_builder(EQUITY, Timeframe::H1, SessionId::UsEquities);

    assert!(push(&mut builder, EQUITY, ny(2026, 1, 16, 15, 55), "100").is_none());
    let bar = push(&mut builder, EQUITY, ny(2026, 1, 19, 10, 0), "999")
        .expect("the first trade after the weekend closes Friday's bucket");
    assert_eq!(bar.open_time, ny(2026, 1, 16, 15, 30));
    assert_eq!(bar.close, price("100"));
    assert!(builder.forming_open_time().is_none());

    assert!(
        push(&mut builder, EQUITY, ny(2026, 1, 19, 10, 30), "999").is_none(),
        "19 January 2026 is a New York Stock Exchange holiday"
    );
    assert!(
        push(&mut builder, EQUITY, ny(2026, 1, 17, 12, 0), "999").is_none(),
        "Saturday is late relative to nothing and has no session"
    );
    assert!(builder.snapshot().is_none());

    assert!(push(&mut builder, EQUITY, ny(2026, 1, 20, 9, 31), "101").is_none());
    assert_eq!(
        builder.forming_open_time(),
        Some(ny(2026, 1, 20, 9, 30)),
        "the next trading day re-anchors at 09:30"
    );
    let bar = builder
        .flush(ny(2026, 1, 20, 10, 30))
        .expect("the 09:30 bucket closes at 10:30");
    assert_eq!(bar.open_time, ny(2026, 1, 20, 9, 30));
}

#[test]
fn an_out_of_session_trade_closes_the_bar_without_being_ingested() {
    let mut builder = make_builder(EQUITY, Timeframe::H1, SessionId::UsEquities);

    assert!(push(&mut builder, EQUITY, ny(2026, 1, 5, 15, 45), "100").is_none());
    let bar = push(&mut builder, EQUITY, ny(2026, 1, 5, 16, 5), "500")
        .expect("a trade after the close closes the forming bucket");
    assert_eq!(bar.open_time, ny(2026, 1, 5, 15, 30));
    assert_eq!(bar.high, price("100"));
    assert_eq!(bar.low, price("100"));
    assert_eq!(bar.close, price("100"));
    assert_eq!(
        bar.trades,
        Some(1),
        "the 16:05 print is outside the session"
    );
    assert!(builder.snapshot().is_none());
}

#[test]
fn ignores_a_trade_before_the_forming_bucket() {
    let mut builder = make_builder(EQUITY, Timeframe::H1, SessionId::UsEquities);

    assert!(push(&mut builder, EQUITY, ny(2026, 1, 5, 10, 35), "100").is_none());
    assert!(
        push(&mut builder, EQUITY, ny(2026, 1, 5, 10, 20), "500").is_none(),
        "a trade before the forming bucket is late and ignored"
    );

    let snapshot = builder.snapshot().expect("the bucket is still forming");
    assert_eq!(snapshot.open_time, ny(2026, 1, 5, 10, 30));
    assert_eq!(snapshot.open, price("100"));
    assert_eq!(snapshot.high, price("100"));
    assert_eq!(snapshot.low, price("100"));
    assert_eq!(snapshot.close, price("100"));
    assert_eq!(snapshot.trades, Some(1), "the late print is not counted");

    let bar = push(&mut builder, EQUITY, ny(2026, 1, 5, 11, 30), "101")
        .expect("the 10:30 bucket closes at 11:30");
    assert_eq!(bar.close, price("100"));
    assert_eq!(bar.trades, Some(1));
}

#[test]
fn a_late_tick_after_a_flush_never_reopens_the_published_bucket() {
    let mut builder = make_builder(CRYPTO, Timeframe::H1, SessionId::Crypto24x7);
    assert!(push(&mut builder, CRYPTO, utc(2026, 1, 5, 0, 10), "100").is_none());
    let bar = builder
        .flush(utc(2026, 1, 5, 1, 0))
        .expect("the 00:00 bucket closes at 01:00");
    assert_eq!(bar.open_time, utc(2026, 1, 5, 0, 0));
    assert_eq!(
        builder.last_flushed_open_time(),
        Some(utc(2026, 1, 5, 0, 0))
    );
    assert_eq!(builder.late_drop_count(), 0);

    // A tick from the published bucket arrives late. It must not reopen the
    // bucket, revise the emitted bar, or produce a second closed bar.
    assert!(
        builder
            .push_tick(&tick(CRYPTO, utc(2026, 1, 5, 0, 30), Some("999")))
            .expect("tick matches the builder")
            .is_none()
    );
    assert!(
        builder.snapshot().is_none(),
        "the published bucket is never reopened"
    );
    assert!(
        builder.flush(utc(2026, 1, 5, 2, 0)).is_none(),
        "a late tick cannot close the same interval twice"
    );
    assert_eq!(builder.late_drop_count(), 1, "the drop is observable");
    assert_eq!(
        builder.last_flushed_open_time(),
        Some(utc(2026, 1, 5, 0, 0)),
        "a dropped event does not move the watermark"
    );

    // The next bucket still opens normally.
    assert!(push(&mut builder, CRYPTO, utc(2026, 1, 5, 1, 0), "101").is_none());
    assert_eq!(builder.forming_open_time(), Some(utc(2026, 1, 5, 1, 0)));
}

#[test]
fn a_late_trade_after_a_session_close_never_reopens_the_last_bucket() {
    let mut builder = make_builder(EQUITY, Timeframe::H1, SessionId::UsEquities);
    assert!(push(&mut builder, EQUITY, ny(2026, 1, 5, 15, 45), "100").is_none());
    let bar = push(&mut builder, EQUITY, ny(2026, 1, 5, 16, 5), "500")
        .expect("the out-of-session print closes the 15:30 bucket");
    assert_eq!(bar.open_time, ny(2026, 1, 5, 15, 30));
    assert_eq!(bar.close, price("100"), "the 16:05 print is not ingested");
    assert!(builder.forming_open_time().is_none());
    assert_eq!(
        builder.last_flushed_open_time(),
        Some(ny(2026, 1, 5, 15, 30))
    );

    // 15:50 is inside the session again, but its bucket already closed. Without
    // the watermark this would silently reopen a published interval.
    assert!(
        push(&mut builder, EQUITY, ny(2026, 1, 5, 15, 50), "999").is_none(),
        "a trade into a published bucket is dropped"
    );
    assert!(
        builder.snapshot().is_none(),
        "the session close published the bucket for good"
    );
    assert!(
        builder.flush(ny(2026, 1, 5, 16, 0)).is_none(),
        "a late print cannot produce a second closed bar"
    );
    assert_eq!(builder.late_drop_count(), 1);
    assert!(
        builder
            .last_flushed_open_time()
            .is_some_and(|open| open == ny(2026, 1, 5, 15, 30)),
        "the watermark survives the drop"
    );

    // The next trading day still opens normally.
    assert!(push(&mut builder, EQUITY, ny(2026, 1, 6, 9, 31), "101").is_none());
    assert_eq!(builder.forming_open_time(), Some(ny(2026, 1, 6, 9, 30)));
}

#[test]
fn a_tick_only_bar_has_no_volume_and_no_trade_count() {
    let mut builder = make_builder(CRYPTO, Timeframe::H1, SessionId::Crypto24x7);

    assert!(
        builder
            .push_tick(&tick(CRYPTO, utc(2026, 1, 5, 0, 10), Some("60000")))
            .expect("tick matches the builder")
            .is_none()
    );
    assert!(
        builder
            .push_tick(&tick(CRYPTO, utc(2026, 1, 5, 0, 20), Some("60050")))
            .expect("tick matches the builder")
            .is_none()
    );
    assert!(
        builder
            .push_tick(&tick(CRYPTO, utc(2026, 1, 5, 0, 30), Some("59900")))
            .expect("tick matches the builder")
            .is_none()
    );

    let bar = builder
        .flush(utc(2026, 1, 5, 1, 0))
        .expect("the tick-only bucket closes at 01:00");
    assert_eq!(bar.open_time, utc(2026, 1, 5, 0, 0));
    assert_eq!(bar.open, price("60000"));
    assert_eq!(bar.high, price("60050"));
    assert_eq!(bar.low, price("59900"));
    assert_eq!(bar.close, price("59900"));
    assert_eq!(bar.volume, Qty::ZERO, "ticks never invent volume");
    assert_eq!(bar.trades, None, "ticks never invent a trade count");

    // A tick without a last price is ignored entirely.
    let mut silent = make_builder(CRYPTO, Timeframe::H1, SessionId::Crypto24x7);
    assert!(
        silent
            .push_tick(&tick(CRYPTO, utc(2026, 1, 5, 0, 10), None))
            .expect("tick matches the builder")
            .is_none()
    );
    assert!(
        silent.snapshot().is_none(),
        "a tick with no last price does not open a bucket"
    );
}

#[test]
fn sums_ohlcv_volume_and_count_exactly() {
    let mut builder = make_builder(CRYPTO, Timeframe::H1, SessionId::Crypto24x7);

    builder
        .push_trade(&trade(CRYPTO, utc(2026, 1, 5, 0, 1), "100.10", "1.25"))
        .expect("trade matches the builder");
    builder
        .push_trade(&trade(CRYPTO, utc(2026, 1, 5, 0, 2), "100.50", "0.5"))
        .expect("trade matches the builder");
    builder
        .push_trade(&trade(CRYPTO, utc(2026, 1, 5, 0, 3), "99.90", "2"))
        .expect("trade matches the builder");

    let bar = builder
        .flush(utc(2026, 1, 5, 1, 0))
        .expect("the hourly bucket closes at 01:00");
    assert_eq!(bar.open, price("100.10"));
    assert_eq!(bar.high, price("100.50"));
    assert_eq!(bar.low, price("99.90"));
    assert_eq!(bar.close, price("99.90"));
    assert_eq!(bar.volume, qty("3.75"), "volume is an exact decimal sum");
    assert_eq!(bar.trades, Some(3));
    assert_eq!(
        bar.received_at,
        receipt(utc(2026, 1, 5, 0, 3)),
        "receipt time comes from the last contributing event"
    );
}

#[test]
fn flushes_only_once_the_bucket_end_is_reached() {
    let mut builder = make_builder(CRYPTO, Timeframe::H1, SessionId::Crypto24x7);
    assert!(push(&mut builder, CRYPTO, utc(2026, 1, 5, 0, 10), "100").is_none());

    assert!(
        builder.flush(utc_s(2026, 1, 5, 0, 59, 59)).is_none(),
        "one second before the end the bucket is still forming"
    );
    assert!(builder.snapshot().is_some());

    let bar = builder
        .flush(utc(2026, 1, 5, 1, 0))
        .expect("the bar is closed exactly at its end");
    assert_eq!(bar.open_time, utc(2026, 1, 5, 0, 0));
    assert!(builder.snapshot().is_none(), "flushing clears the builder");
    assert!(
        builder.flush(utc(2026, 1, 5, 2, 0)).is_none(),
        "a second flush has nothing to publish"
    );
}

#[test]
fn the_forming_snapshot_is_never_published_as_a_bar() {
    let mut builder = make_builder(CRYPTO, Timeframe::H1, SessionId::Crypto24x7);
    assert!(push(&mut builder, CRYPTO, utc(2026, 1, 5, 0, 10), "100").is_none());
    assert!(push(&mut builder, CRYPTO, utc(2026, 1, 5, 0, 20), "105").is_none());

    let snapshot = builder.snapshot().expect("the bucket is forming");
    assert_eq!(snapshot.open_time, utc(2026, 1, 5, 0, 0));
    assert_eq!(snapshot.open, price("100"));
    assert_eq!(snapshot.close, price("105"));
    assert_eq!(builder.forming_open_time(), Some(utc(2026, 1, 5, 0, 0)));

    assert!(
        builder.flush(utc(2026, 1, 5, 0, 30)).is_none(),
        "no partial bar leaves the builder"
    );
    assert_eq!(builder.snapshot(), Some(snapshot.clone()));

    let bar = builder
        .flush(utc(2026, 1, 5, 1, 0))
        .expect("the bucket closes at 01:00");
    assert_eq!(
        bar, snapshot,
        "the snapshot was a copy of the state that only became a bar at the end"
    );
}

#[test]
fn volume_overflow_is_a_typed_error() {
    let mut builder = make_builder(CRYPTO, Timeframe::H1, SessionId::Crypto24x7);
    let maximum = "79228162514264337593543950335";

    builder
        .push_trade(&trade(CRYPTO, utc(2026, 1, 5, 0, 1), "100", maximum))
        .expect("the first maximum volume fits");
    let error = builder
        .push_trade(&trade(CRYPTO, utc(2026, 1, 5, 0, 2), "100", maximum))
        .expect_err("the second maximum volume overflows the exact sum");
    assert!(matches!(error, DataError::Protocol { .. }));
    assert!(error.to_string().contains("volume"));

    let bar = builder
        .flush(utc(2026, 1, 5, 1, 0))
        .expect("the rejected trade left the bucket intact");
    assert_eq!(bar.volume, qty(maximum));
    assert_eq!(bar.trades, Some(1));
}

#[test]
fn build_bars_of_nothing_is_empty() {
    let config = BarBuilderConfig::new(CRYPTO, VENUE, Timeframe::H1, SessionId::Crypto24x7);
    let bars = build_bars(&[], config, utc(2026, 1, 5, 0, 0)).expect("an empty batch is valid");
    assert!(bars.is_empty());
}

/// Deterministic linear-congruential generator: the property test must be
/// reproducible from its seed alone.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 11
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn between(&mut self, low: i64, high: i64) -> i64 {
        let span = u64::try_from(high - low).unwrap_or(1);
        low + i64::try_from(self.below(span)).unwrap_or(0)
    }
}

/// A deterministic pseudo-random trade stream starting at `start`.
///
/// Steps of one to ten minutes walk the stream across sessions, weekends and
/// holidays. Every seventh trade carries no venue time, so the receipt-time
/// fallback is exercised too.
fn random_trades(symbol: &str, start: Timestamp, count: usize, seed: u64) -> Vec<Trade> {
    let mut rng = Lcg(seed);
    let mut at_ms = start.as_millisecond();
    let mut trades = Vec::with_capacity(count);
    for index in 0..count {
        at_ms = at_ms.saturating_add(rng.between(60, 601) * 1_000);
        let at = Timestamp::from_millisecond(at_ms).expect("generated instant is representable");
        let price = Price::try_from(Decimal::new(rng.between(9_000, 11_000), 2))
            .expect("generated price is valid");
        let qty = Qty::try_from(Decimal::new(rng.between(1, 51), 2))
            .expect("generated quantity is valid");
        trades.push(Trade {
            symbol: symbol.to_owned(),
            venue: VENUE,
            price,
            qty,
            side: None,
            trade_id: None,
            venue_time: (index % 7 != 3).then_some(at),
            received_at: receipt(at),
            sequence: None,
        });
    }
    trades
}

/// The instant the builder uses for `trade`.
fn event_time(trade: &Trade) -> Timestamp {
    trade.venue_time.unwrap_or(trade.received_at)
}

/// The instant `bar`'s bucket ends: the next grid step or the session close.
fn bucket_end(calendar: &SessionCalendar, bar: &Bar) -> Timestamp {
    let window = calendar
        .window_containing(bar.open_time)
        .expect("a bar can only open inside a session window");
    let end_ms = bar
        .open_time
        .as_millisecond()
        .saturating_add(timeframe_millis(bar.timeframe))
        .min(window.close().as_millisecond());
    Timestamp::from_millisecond(end_ms).expect("bucket end is representable")
}

/// Asserts a bar is session-anchored and was not emitted before its own end.
fn assert_session_anchored(calendar: &SessionCalendar, bar: &Bar, emitted_at: Timestamp) {
    let window = calendar
        .window_containing(bar.open_time)
        .expect("a bar can only open inside a session window");
    let offset = bar
        .open_time
        .as_millisecond()
        .saturating_sub(window.open().as_millisecond());
    assert!(offset >= 0, "bar opens before its session window: {bar:?}");
    assert_eq!(
        offset % timeframe_millis(bar.timeframe),
        0,
        "bar is not on the session-anchored grid: {bar:?}"
    );
    assert!(
        bar.open_time < window.close(),
        "bar opens at or after its session close: {bar:?}"
    );
    let end = bucket_end(calendar, bar);
    assert!(
        emitted_at >= end,
        "bar {bar:?} was emitted at {emitted_at}, before its end {end}"
    );
}

/// Pushes `trades` in order into a fresh builder and collects the closed bars.
fn stream(trades: &[Trade], config: &BarBuilderConfig, now: Timestamp) -> Vec<Bar> {
    let mut builder = BarBuilder::new(config.clone()).expect("test configuration is valid");
    let calendar = SessionCalendar::new(config.session).expect("calendar resolves");
    let mut bars = Vec::new();
    for trade in trades {
        if let Some(bar) = builder
            .push_trade(trade)
            .expect("generated trades match the builder")
        {
            assert_session_anchored(&calendar, &bar, event_time(trade));
            bars.push(bar);
        }
    }
    if let Some(bar) = builder.flush(now) {
        assert!(
            now >= bucket_end(&calendar, &bar),
            "the final bar was flushed before its end"
        );
        bars.push(bar);
    }
    bars
}

#[test]
fn streaming_and_batch_agree_across_sessions_on_thousands_of_trades() {
    let cases = [
        (
            BarBuilderConfig::new(CRYPTO, VENUE, Timeframe::H1, SessionId::Crypto24x7),
            utc(2026, 1, 5, 0, 0),
        ),
        (
            BarBuilderConfig::new(EQUITY, VENUE, Timeframe::M5, SessionId::UsEquities),
            ny(2026, 1, 2, 9, 0),
        ),
        (
            BarBuilderConfig::new(FX, VENUE, Timeframe::H1, SessionId::Fx24x5),
            ny(2026, 1, 2, 8, 0),
        ),
    ];

    for (index, (config, start)) in cases.into_iter().enumerate() {
        let trades = random_trades(
            &config.symbol,
            start,
            4_000,
            0x5EED_0000 + u64::try_from(index).unwrap_or(0),
        );
        let last = trades
            .last()
            .map(event_time)
            .expect("the generated stream is not empty");
        let now = last
            .checked_add(SignedDuration::from_hours(72))
            .expect("flush instant is representable");

        let streamed = stream(&trades, &config, now);
        let batched = build_bars(&trades, config.clone(), now).expect("batch build succeeds");
        assert_eq!(
            streamed, batched,
            "streaming and batch must agree for {} on {:?}",
            config.symbol, config.session
        );
        assert!(
            streamed.len() > 50,
            "expected a non-trivial bar series for {}, got {}",
            config.symbol,
            streamed.len()
        );

        for pair in streamed.windows(2) {
            assert!(
                pair[0].open_time < pair[1].open_time,
                "bars must be ordered and never overlap: {pair:?}"
            );
        }
        for bar in &streamed {
            assert_eq!(bar.symbol, config.symbol);
            assert_eq!(bar.venue, config.venue);
            assert_eq!(bar.timeframe, config.timeframe);
            assert!(bar.trades.is_some_and(|count| count > 0));
            assert!(bar.volume > Qty::ZERO);
        }
    }
}

#[test]
fn one_second_bars_bucket_trades_on_the_second() {
    // ADR-015: S1 is a live-built series. The builder must treat it like any
    // other anchored period — a trade at :00.000, one at :00.400 and one at
    // :01.200 produce two 1s bars, the second of which is still forming.
    let mut builder = make_builder(CRYPTO, Timeframe::S1, SessionId::Crypto24x7);
    let start = utc_s(2026, 1, 5, 14, 30, 0);

    assert!(push(&mut builder, CRYPTO, start, "100").is_none());
    assert!(
        push(
            &mut builder,
            CRYPTO,
            start + SignedDuration::from_millis(400),
            "101"
        )
        .is_none(),
        "a trade inside the same second stays in the forming bar"
    );
    let first = push(
        &mut builder,
        CRYPTO,
        start + SignedDuration::from_millis(1_200),
        "102",
    )
    .expect("a trade in the next second closes the :00 bar");
    assert_eq!(first.open_time, start);
    assert_eq!(first.high, price("101"), "the bucket kept its extrema");
    assert_eq!(first.close, price("101"));
    assert_eq!(
        first.timeframe,
        Timeframe::S1,
        "the bar is stamped with the requested frame"
    );

    let closing = push(
        &mut builder,
        CRYPTO,
        start + SignedDuration::from_millis(2_000),
        "103",
    )
    .expect("the :02 trade closes the :01 bar");
    assert_eq!(closing.open_time, start + SignedDuration::from_secs(1));
    assert_eq!(closing.open, price("102"));
    assert_eq!(closing.close, price("102"));
}
