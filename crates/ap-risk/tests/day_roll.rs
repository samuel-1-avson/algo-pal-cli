//! Trading-day boundaries across midnight and both DST transitions (audit H2).
//!
//! Every expectation is a local calendar date in the configured zone, so a
//! spring-forward day (23 hours) and a fall-back day (25 hours) must each map
//! to exactly one trading day, and the instant one second before local
//! midnight must still belong to the previous day.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_risk::day_roll::{DayRollError, roll, trading_day};
use jiff::Timestamp;
use jiff::civil::date;
use rust_decimal::Decimal;

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

#[test]
fn utc_midnight_starts_a_new_trading_day() {
    assert_eq!(
        trading_day(at("2026-12-07T23:59:59Z"), "UTC").unwrap(),
        date(2026, 12, 7)
    );
    assert_eq!(
        trading_day(at("2026-12-08T00:00:00Z"), "UTC").unwrap(),
        date(2026, 12, 8)
    );
    // An empty zone is UTC, the policy default.
    assert_eq!(
        trading_day(at("2026-12-08T00:00:00Z"), "").unwrap(),
        date(2026, 12, 8)
    );
}

#[test]
fn spring_forward_day_is_exactly_one_trading_day_in_new_york() {
    let zone = "America/New_York";
    // 2026-03-08: clocks jump from 02:00 EST to 03:00 EDT.
    assert_eq!(
        trading_day(at("2026-03-08T04:59:59Z"), zone).unwrap(),
        date(2026, 3, 7),
        "one second before local midnight is the previous day"
    );
    assert_eq!(
        trading_day(at("2026-03-08T05:00:00Z"), zone).unwrap(),
        date(2026, 3, 8),
        "local midnight starts the day"
    );
    assert_eq!(
        trading_day(at("2026-03-08T06:59:59Z"), zone).unwrap(),
        date(2026, 3, 8),
        "01:59:59 EST is still March 8"
    );
    assert_eq!(
        trading_day(at("2026-03-08T07:00:00Z"), zone).unwrap(),
        date(2026, 3, 8),
        "03:00 EDT after the jump is still March 8"
    );
    assert_eq!(
        trading_day(at("2026-03-08T16:00:00Z"), zone).unwrap(),
        date(2026, 3, 8),
        "the same local date after the transition"
    );
    assert_eq!(
        trading_day(at("2026-03-09T03:59:59Z"), zone).unwrap(),
        date(2026, 3, 8),
        "the 23-hour day ends one hour earlier in UTC"
    );
    assert_eq!(
        trading_day(at("2026-03-09T04:00:00Z"), zone).unwrap(),
        date(2026, 3, 9)
    );
}

#[test]
fn fall_back_day_is_exactly_one_trading_day_in_new_york() {
    let zone = "America/New_York";
    // 2026-11-01: clocks fall from 02:00 EDT back to 01:00 EST.
    assert_eq!(
        trading_day(at("2026-11-01T03:59:59Z"), zone).unwrap(),
        date(2026, 10, 31)
    );
    assert_eq!(
        trading_day(at("2026-11-01T04:00:00Z"), zone).unwrap(),
        date(2026, 11, 1),
        "midnight EDT starts November 1"
    );
    assert_eq!(
        trading_day(at("2026-11-01T05:30:00Z"), zone).unwrap(),
        date(2026, 11, 1),
        "01:30 EDT, the first pass"
    );
    assert_eq!(
        trading_day(at("2026-11-01T06:30:00Z"), zone).unwrap(),
        date(2026, 11, 1),
        "01:30 EST, the repeated hour"
    );
    assert_eq!(
        trading_day(at("2026-11-01T17:00:00Z"), zone).unwrap(),
        date(2026, 11, 1),
        "12:00 EST after the transition"
    );
    assert_eq!(
        trading_day(at("2026-11-02T04:59:59Z"), zone).unwrap(),
        date(2026, 11, 1),
        "the 25-hour day ends one hour later in UTC"
    );
    assert_eq!(
        trading_day(at("2026-11-02T05:00:00Z"), zone).unwrap(),
        date(2026, 11, 2)
    );
}

#[test]
fn a_zone_east_of_utc_rolls_before_utc_midnight() {
    // 2026-12-07T15:00:00Z is 2026-12-08T00:00:00+09:00.
    assert_eq!(
        trading_day(at("2026-12-07T14:59:59Z"), "Asia/Tokyo").unwrap(),
        date(2026, 12, 7)
    );
    assert_eq!(
        trading_day(at("2026-12-07T15:00:00Z"), "Asia/Tokyo").unwrap(),
        date(2026, 12, 8)
    );
}

#[test]
fn a_first_roll_establishes_the_baseline() {
    let day = roll(
        at("2026-12-07T12:00:00Z"),
        "UTC",
        None,
        dec("0"),
        dec("100000"),
    )
    .unwrap();
    assert!(day.rolled, "a never-rolled account rolls");
    assert_eq!(day.trading_day, date(2026, 12, 7));
    assert_eq!(day.new_start_equity, dec("100000"));
}

#[test]
fn a_roll_snapshots_start_of_day_equity_exactly_once() {
    let last = Some(date(2026, 3, 7));
    let first = roll(
        at("2026-03-08T05:00:00Z"),
        "America/New_York",
        last,
        dec("100000"),
        dec("101500"),
    )
    .unwrap();
    assert!(first.rolled);
    assert_eq!(first.trading_day, date(2026, 3, 8));
    assert_eq!(
        first.new_start_equity,
        dec("101500"),
        "the roll takes the current equity"
    );

    // Later the same day, equity has moved but the baseline must not.
    let again = roll(
        at("2026-03-08T20:00:00Z"),
        "America/New_York",
        Some(first.trading_day),
        first.new_start_equity,
        dec("99000"),
    )
    .unwrap();
    assert!(!again.rolled);
    assert_eq!(again.trading_day, date(2026, 3, 8));
    assert_eq!(again.new_start_equity, dec("101500"));
}

#[test]
fn the_next_local_midnight_rolls_and_re_snapshots() {
    let last = Some(date(2026, 11, 1));
    let next = roll(
        at("2026-11-02T05:00:00Z"),
        "America/New_York",
        last,
        dec("100000"),
        dec("98000"),
    )
    .unwrap();
    assert!(next.rolled);
    assert_eq!(next.trading_day, date(2026, 11, 2));
    assert_eq!(next.new_start_equity, dec("98000"));
}

#[test]
fn a_backwards_trading_day_does_not_roll_or_move_the_baseline() {
    // The clock stepped back: the remembered day is one ahead of "now". A roll
    // here would re-snapshot the baseline and re-arm a tripped daily-loss
    // breaker (audit H2), so it must do neither.
    let day = roll(
        at("2026-12-07T12:00:00Z"),
        "UTC",
        Some(date(2026, 12, 8)),
        dec("100000"),
        dec("80000"),
    )
    .unwrap();
    assert!(!day.rolled, "a backwards date is not a roll");
    assert!(day.went_backwards, "the regression must be reported");
    assert_eq!(day.trading_day, date(2026, 12, 7));
    assert_eq!(
        day.new_start_equity,
        dec("100000"),
        "the baseline stays at the passed start of day, not the new equity"
    );
}

#[test]
fn a_zone_edit_that_shifts_the_date_back_does_not_roll() {
    // The same instant, but the account's zone moved far enough west that the
    // local date is the previous one: 2026-12-08T02:00Z is 2026-12-07 in Los
    // Angeles. The remembered day came from UTC, so it is now ahead.
    let day = roll(
        at("2026-12-08T02:00:00Z"),
        "America/Los_Angeles",
        Some(date(2026, 12, 8)),
        dec("100000"),
        dec("95000"),
    )
    .unwrap();
    assert!(!day.rolled);
    assert!(day.went_backwards);
    assert_eq!(day.trading_day, date(2026, 12, 7));
    assert_eq!(day.new_start_equity, dec("100000"));
    assert_eq!(day.time_zone, "America/Los_Angeles");
}

#[test]
fn a_forward_day_rolls_and_is_not_reported_as_backwards() {
    let day = roll(
        at("2026-12-08T00:00:00Z"),
        "UTC",
        Some(date(2026, 12, 7)),
        dec("100000"),
        dec("102000"),
    )
    .unwrap();
    assert!(day.rolled);
    assert!(!day.went_backwards);
    assert_eq!(day.trading_day, date(2026, 12, 8));
    assert_eq!(day.new_start_equity, dec("102000"));
}

#[test]
fn the_same_day_neither_rolls_nor_goes_backwards() {
    let day = roll(
        at("2026-12-07T18:00:00Z"),
        "UTC",
        Some(date(2026, 12, 7)),
        dec("100000"),
        dec("99000"),
    )
    .unwrap();
    assert!(!day.rolled);
    assert!(!day.went_backwards);
    assert_eq!(day.new_start_equity, dec("100000"));
}

#[test]
fn a_roll_carries_the_normalised_time_zone() {
    // An empty zone is UTC, and the persisted name must say so rather than
    // writing an empty timezone into `LedgerEvent::DayRolled`.
    let empty = roll(at("2026-12-07T00:00:00Z"), "", None, dec("1"), dec("2")).unwrap();
    assert_eq!(empty.time_zone, "UTC");

    let explicit = roll(at("2026-12-07T00:00:00Z"), "UTC", None, dec("1"), dec("2")).unwrap();
    assert_eq!(explicit.time_zone, "UTC");

    let named = roll(
        at("2026-12-07T00:00:00Z"),
        "America/New_York",
        None,
        dec("1"),
        dec("2"),
    )
    .unwrap();
    assert_eq!(named.time_zone, "America/New_York");
}

#[test]
fn an_unknown_zone_is_an_error_not_a_silent_utc_fallback() {
    let instant = at("2026-12-07T00:00:00Z");
    let error = trading_day(instant, "Mars/Olympus").unwrap_err();
    assert_eq!(
        error,
        DayRollError::UnknownTimeZone {
            id: "Mars/Olympus".to_owned()
        }
    );

    let error = roll(instant, "Not/AZone", None, dec("1"), dec("2")).unwrap_err();
    assert_eq!(
        error,
        DayRollError::UnknownTimeZone {
            id: "Not/AZone".to_owned()
        }
    );
    // The display names the zone, so an operator can fix the config.
    assert!(error.to_string().contains("Not/AZone"));
}

#[test]
fn a_roll_carries_the_exact_decimal_equity() {
    let day = roll(
        at("2026-12-07T00:00:00Z"),
        "UTC",
        None,
        Decimal::ZERO,
        dec("100000.123456789"),
    )
    .unwrap();
    assert_eq!(day.new_start_equity, dec("100000.123456789"));
}
