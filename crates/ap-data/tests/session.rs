//! Session-calendar tests: ids, boundaries, half-open edges, holidays, DST.
//!
//! Every instant is built from an explicit civil date, either in UTC (the
//! expected boundary) or in the venue's own IANA zone (the input), so the tests
//! never depend on the machine's clock or its local time zone.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use ap_core::enums::{MarketSessionState, ProviderId, Timeframe};
use ap_data::session::{
    ClosureKind, DataExpectation, FED_HOLIDAYS, ICE_SUNDAY_OPEN, ICE_SUNDAY_PRE_OPEN,
    LSE_AUCTION_CALL, NYSE_EARLY_CLOSES, NYSE_HOLIDAYS, XETRA_HOLIDAYS, is_fed_holiday,
    is_nyse_holiday,
};
use ap_data::{
    DataError, SessionCalendar, SessionId, SessionPhase, SessionWindowSpec, WeekdayMask,
};
use jiff::civil::{Date, Time, Weekday, date};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

/// Resolves a calendar, failing the test if a compiled-in zone is missing.
fn calendar(id: SessionId) -> SessionCalendar {
    SessionCalendar::new(id).expect("compiled-in IANA zone resolves")
}

/// An instant built from a UTC civil datetime.
fn utc(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    date(year, month, day)
        .at(hour, minute, 0, 0)
        .to_zoned(TimeZone::UTC)
        .expect("test instant is valid")
        .timestamp()
}

/// An instant built from a civil datetime in `zone`.
fn venue(zone: &str, year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    let zone = TimeZone::get(zone).expect("test zone is in the tzdb");
    date(year, month, day)
        .at(hour, minute, 0, 0)
        .to_zoned(zone)
        .expect("test instant is valid")
        .timestamp()
}

/// An instant built from a `America/New_York` civil datetime.
fn ny(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    venue("America/New_York", year, month, day, hour, minute)
}

/// An instant built from a `America/Chicago` civil datetime.
fn chicago(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    venue("America/Chicago", year, month, day, hour, minute)
}

/// An instant built from a `Europe/London` civil datetime.
fn london(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    venue("Europe/London", year, month, day, hour, minute)
}

/// An instant built from a `Europe/Berlin` civil datetime.
fn berlin(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    venue("Europe/Berlin", year, month, day, hour, minute)
}

/// An instant built from an `Asia/Tokyo` civil datetime.
fn tokyo(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    venue("Asia/Tokyo", year, month, day, hour, minute)
}

/// One second before `instant`.
fn before(instant: Timestamp) -> Timestamp {
    instant
        .checked_sub(SignedDuration::from_secs(1))
        .expect("instant stays representable")
}

/// The venue's UTC offset in seconds at `instant`.
fn offset_seconds(cal: &SessionCalendar, instant: Timestamp) -> i32 {
    cal.time_zone().to_offset(instant).seconds()
}

#[test]
fn registry_ids_round_trip_through_their_labels() {
    let labels = [
        "CRYPTO_24_7",
        "FX_24_5",
        "US_EQUITIES",
        "US_EQUITIES_EXTENDED",
        "LSE_EQUITIES",
        "XETRA_EQUITIES",
        "TSE_EQUITIES",
        "CME_FUTURES",
        "COMEX_FUTURES",
        "NYMEX_FUTURES",
        "ICE_FUTURES",
        "CBOE_INDICES",
    ];
    assert_eq!(SessionId::ALL.len(), labels.len());

    for (id, label) in SessionId::ALL.into_iter().zip(labels) {
        assert_eq!(id.as_str(), label);
        assert_eq!(
            SessionId::from_registry_label(label).expect("every canonical label parses"),
            id
        );
        assert_eq!(id.to_string(), label);
        assert_eq!(id.zone_name(), calendar(id).zone_name());
    }
}

#[test]
fn unknown_labels_are_rejected_without_fuzzy_matching() {
    for label in [
        "",
        "us_equities",
        "US_EQUITY",
        " US_EQUITIES",
        "US_EQUITIES ",
        "CRYPTO24_7",
        "MARS_EQUITIES",
        "cmE_futures",
    ] {
        let error = SessionId::from_registry_label(label).expect_err("label is not canonical");
        match error {
            DataError::InvalidRequest { field, reason } => {
                assert_eq!(field, "session_calendar");
                assert!(reason.contains(label), "reason names the rejected label");
            }
            other => panic!("expected InvalidRequest, got {other:?}"),
        }
    }
}

#[test]
fn every_registry_session_calendar_maps_to_an_id() {
    const REGISTRY: &str = include_str!("../../ap-core/instruments.toml");

    let mut labels: Vec<&str> = Vec::new();
    for line in REGISTRY.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("session_calendar = \"") else {
            continue;
        };
        let Some(label) = rest.strip_suffix('"') else {
            panic!("unterminated session_calendar value: {line}");
        };
        SessionId::from_registry_label(label).expect("registry label is a canonical id");
        labels.push(label);
    }

    assert_eq!(
        labels.len(),
        33,
        "the registry declares one session calendar per instrument"
    );

    labels.sort_unstable();
    labels.dedup();
    assert_eq!(
        labels,
        [
            "CBOE_INDICES",
            "COMEX_FUTURES",
            "CRYPTO_24_7",
            "FX_24_5",
            "ICE_FUTURES",
            "LSE_EQUITIES",
            "NYMEX_FUTURES",
            "TSE_EQUITIES",
            "US_EQUITIES",
            "XETRA_EQUITIES",
        ],
        "every registry calendar has a SessionId, and no registry calendar is unknown"
    );
}

#[test]
fn us_equity_boundaries_are_half_open_in_new_york() {
    let cal = calendar(SessionId::UsEquities);
    let open = ny(2026, 6, 9, 9, 30);
    let close = ny(2026, 6, 9, 16, 0);

    assert_eq!(open, utc(2026, 6, 9, 13, 30), "09:30 EDT is 13:30 UTC");
    assert_eq!(close, utc(2026, 6, 9, 20, 0), "16:00 EDT is 20:00 UTC");

    assert!(!cal.is_open(before(open)), "09:29:59 is before the open");
    assert!(cal.is_open(open), "09:30:00 is inside [open, close)");
    assert!(cal.is_open(before(close)), "15:59:59 is still trading");
    assert!(!cal.is_open(close), "16:00:00 is outside [open, close)");

    let windows = cal.windows_for(date(2026, 6, 9));
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].open(), open);
    assert_eq!(windows[0].close(), close);
    assert_eq!(windows[0].trade_date(), date(2026, 6, 9));
    assert_eq!(windows[0].phase(), SessionPhase::Regular);
    assert_eq!(windows[0].duration().as_secs(), 6 * 3600 + 30 * 60);

    // A weekend has no window at all, and Monday's session does not start on
    // Sunday in New York.
    assert!(cal.windows_for(date(2026, 6, 7)).is_empty(), "Sunday");
    assert!(cal.windows_for(date(2026, 6, 6)).is_empty(), "Saturday");
}

#[test]
fn us_extended_sessions_map_to_pre_market_and_after_hours() {
    let cal = calendar(SessionId::UsEquitiesExtended);
    let regular = calendar(SessionId::UsEquities);

    assert_eq!(
        cal.state(utc(2026, 6, 9, 8, 0)),
        MarketSessionState::PreMarket,
        "04:00 ET is pre-market"
    );
    assert_eq!(
        cal.state(before(utc(2026, 6, 9, 8, 0))),
        MarketSessionState::Closed,
        "03:59:59 ET is before the pre-market open"
    );
    assert_eq!(
        cal.state(utc(2026, 6, 9, 13, 30)),
        MarketSessionState::Regular,
        "09:30 ET is the regular session"
    );
    assert_eq!(
        cal.state(utc(2026, 6, 9, 20, 0)),
        MarketSessionState::AfterHours,
        "16:00 ET is after-hours"
    );
    assert_eq!(
        cal.state(utc(2026, 6, 10, 0, 0)),
        MarketSessionState::Closed,
        "20:00 ET ends the extended day"
    );

    // The regular-only calendar must not treat extended hours as open.
    assert!(!regular.is_open(utc(2026, 6, 9, 8, 0)));
    assert!(!regular.is_open(utc(2026, 6, 9, 20, 30)));

    let windows = cal.windows_for(date(2026, 6, 9));
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0].phase(), SessionPhase::PreMarket);
    assert_eq!(windows[1].phase(), SessionPhase::Regular);
    assert_eq!(windows[2].phase(), SessionPhase::AfterHours);
    assert_eq!(windows[1].open(), ny(2026, 6, 9, 9, 30));
    assert_eq!(windows[1].close(), ny(2026, 6, 9, 16, 0));
}

#[test]
fn lse_xetra_and_tse_use_their_own_local_boundaries() {
    let lse = calendar(SessionId::LseEquities);
    let xetra = calendar(SessionId::XetraEquities);
    let tse = calendar(SessionId::TseEquities);

    // 2026-06-09 is a Tuesday in summer time everywhere.
    assert_eq!(london(2026, 6, 9, 8, 0), utc(2026, 6, 9, 7, 0));
    assert_eq!(
        lse.windows_for(date(2026, 6, 9))[0].open(),
        utc(2026, 6, 9, 7, 0)
    );
    assert_eq!(
        lse.windows_for(date(2026, 6, 9))[0].close(),
        utc(2026, 6, 9, 15, 30),
        "16:30 BST"
    );
    assert!(!lse.is_open(before(utc(2026, 6, 9, 7, 0))));
    assert!(!lse.is_open(utc(2026, 6, 9, 15, 30)));
    assert_eq!(LSE_AUCTION_CALL, Time::constant(7, 50, 0, 0));

    assert_eq!(berlin(2026, 6, 9, 9, 0), utc(2026, 6, 9, 7, 0));
    assert_eq!(
        xetra.windows_for(date(2026, 6, 9))[0].open(),
        utc(2026, 6, 9, 7, 0)
    );
    assert_eq!(
        xetra.windows_for(date(2026, 6, 9))[0].close(),
        utc(2026, 6, 9, 15, 30),
        "17:30 CEST"
    );

    let morning = tokyo(2026, 6, 9, 9, 0);
    let lunch = tokyo(2026, 6, 9, 11, 30);
    let afternoon = tokyo(2026, 6, 9, 12, 30);
    let close = tokyo(2026, 6, 9, 15, 30);
    assert_eq!(morning, utc(2026, 6, 9, 0, 0), "09:00 JST");
    assert_eq!(close, utc(2026, 6, 9, 6, 30), "15:30 JST");

    let windows = tse.windows_for(date(2026, 6, 9));
    assert_eq!(windows.len(), 2, "Tokyo trades two sessions a day");
    assert_eq!(windows[0].open(), morning);
    assert_eq!(windows[0].close(), lunch);
    assert_eq!(windows[1].open(), afternoon);
    assert_eq!(windows[1].close(), close);
    assert!(tse.is_open(morning));
    assert!(!tse.is_open(before(morning)), "08:59:59 JST is closed");
    assert!(
        !tse.is_open(lunch),
        "11:30:00 JST closes the morning session"
    );
    assert!(tse.is_open(before(lunch)));
    assert!(tse.is_open(afternoon), "12:30:00 JST reopens");
    assert!(
        !tse.is_open(before(afternoon)),
        "12:29:59 JST is the lunch break"
    );
    assert!(!tse.is_open(close), "15:30:00 JST closes the day");
}

#[test]
fn cme_trading_days_are_labelled_by_trade_date_not_midnight() {
    let cme = calendar(SessionId::CmeFutures);
    let comex = calendar(SessionId::ComexFutures);
    let nymex = calendar(SessionId::NymexFutures);

    // Monday's session opens Sunday 17:00 Chicago and closes Monday 16:00.
    let windows = cme.windows_for(date(2026, 6, 8));
    assert_eq!(windows.len(), 1, "one overnight session per trade date");
    assert_eq!(windows[0].trade_date(), date(2026, 6, 8));
    assert_eq!(windows[0].open(), utc(2026, 6, 7, 22, 0), "17:00 CDT");
    assert_eq!(windows[0].close(), utc(2026, 6, 8, 21, 0), "16:00 CDT");
    assert_eq!(windows[0].duration().as_secs(), 23 * 3600);

    assert!(cme.is_open(utc(2026, 6, 7, 22, 0)), "Sunday 17:00 CT opens");
    assert!(
        !cme.is_open(before(utc(2026, 6, 7, 22, 0))),
        "Sunday 16:59:59 CT"
    );
    assert_eq!(
        cme.trade_date(utc(2026, 6, 7, 23, 0)),
        Some(date(2026, 6, 8))
    );

    // The 16:00-17:00 break belongs to no trade date.
    assert!(!cme.is_open(utc(2026, 6, 10, 21, 0)), "Wednesday 16:00 CT");
    assert!(cme.is_open(utc(2026, 6, 10, 22, 0)), "Wednesday 17:00 CT");
    assert_eq!(
        cme.closed_by_calendar(utc(2026, 6, 10, 21, 30)),
        Some(ClosureKind::MaintenanceBreak)
    );

    // Friday's session is the last of the week.
    assert_eq!(
        cme.windows_for(date(2026, 6, 12))[0].close(),
        utc(2026, 6, 12, 21, 0),
        "Friday 16:00 CT"
    );
    assert!(!cme.is_open(utc(2026, 6, 13, 15, 0)), "Saturday");
    assert_eq!(
        cme.closed_by_calendar(utc(2026, 6, 13, 15, 0)),
        Some(ClosureKind::Weekend)
    );
    assert_eq!(
        cme.next_open(utc(2026, 6, 12, 21, 0)),
        Some(utc(2026, 6, 14, 22, 0)),
        "the week reopens Sunday 17:00 CT"
    );

    // The three futures calendars share the rule.
    for cal in [&comex, &nymex] {
        assert_eq!(cal.windows_for(date(2026, 6, 8)), windows);
        assert_eq!(cal.id().zone_name(), "America/Chicago");
    }
}

#[test]
fn fx_week_opens_sunday_and_closes_friday_in_new_york() {
    let fx = calendar(SessionId::Fx24x5);

    // Monday's trade date opens Sunday 17:00 New York and runs 24 hours.
    let monday = fx.windows_for(date(2026, 6, 8));
    assert_eq!(monday.len(), 1);
    assert_eq!(monday[0].open(), ny(2026, 6, 7, 17, 0));
    assert_eq!(monday[0].close(), ny(2026, 6, 8, 17, 0));
    assert_eq!(monday[0].duration().as_secs(), 24 * 3600);

    // The daily rollover is a five-minute maintenance break.
    assert!(
        fx.is_open(ny(2026, 6, 7, 17, 0)),
        "Sunday 17:00 opens the week"
    );
    assert!(!fx.is_open(before(ny(2026, 6, 7, 17, 0))));
    assert!(
        !fx.is_open(ny(2026, 6, 8, 17, 0)),
        "Monday 17:00 is the break"
    );
    assert!(!fx.is_open(ny(2026, 6, 8, 17, 2)));
    assert!(fx.is_open(ny(2026, 6, 8, 17, 5)), "17:05 reopens");
    assert_eq!(
        fx.closed_by_calendar(ny(2026, 6, 8, 17, 2)),
        Some(ClosureKind::MaintenanceBreak)
    );

    // Tuesday's session therefore opens at 17:05 the previous day.
    assert_eq!(
        fx.windows_for(date(2026, 6, 9))[0].open(),
        ny(2026, 6, 8, 17, 5)
    );

    // Friday closes at 17:00 New York, and the week does not reopen until Sunday.
    let friday_close = ny(2026, 6, 12, 17, 0);
    assert!(
        fx.is_open(before(friday_close)),
        "Friday 16:59:59 is still trading"
    );
    assert!(!fx.is_open(friday_close), "Friday 17:00 closes the week");
    assert_eq!(fx.next_open(friday_close), Some(ny(2026, 6, 14, 17, 0)));
    assert_eq!(
        fx.closed_by_calendar(ny(2026, 6, 13, 12, 0)),
        Some(ClosureKind::Weekend)
    );

    // No exchange holidays: a US holiday is a normal FX day.
    assert!(fx.is_open(ny(2026, 12, 25, 10, 0)));
    assert!(fx.holidays().is_empty());
}

#[test]
fn ice_opens_its_week_on_sunday_night_in_london() {
    let ice = calendar(SessionId::IceFutures);

    assert_eq!(ICE_SUNDAY_PRE_OPEN, Time::constant(22, 0, 0, 0));
    assert_eq!(ICE_SUNDAY_OPEN, Time::constant(23, 0, 0, 0));

    // Monday's trade date is the 24-hour Sunday-night session: 23:00 Sunday to
    // 23:00 Monday London.
    let monday = ice.windows_for(date(2026, 6, 8));
    assert_eq!(monday.len(), 1);
    assert_eq!(monday[0].trade_date(), date(2026, 6, 8));
    assert_eq!(monday[0].open(), london(2026, 6, 7, 23, 0));
    assert_eq!(monday[0].close(), london(2026, 6, 8, 23, 0));
    assert_eq!(monday[0].duration().as_secs(), 24 * 3600);

    // Later sessions run 01:00-23:00 London.
    let tuesday = ice.windows_for(date(2026, 6, 9));
    assert_eq!(tuesday.len(), 1);
    assert_eq!(tuesday[0].open(), london(2026, 6, 9, 1, 0));
    assert_eq!(tuesday[0].close(), london(2026, 6, 9, 23, 0));
    assert_eq!(tuesday[0].duration().as_secs(), 22 * 3600);

    assert!(ice.is_open(london(2026, 6, 7, 23, 0)), "Sunday open");
    assert!(
        !ice.is_open(before(london(2026, 6, 7, 23, 0))),
        "Sunday pre-open is not trading"
    );
    assert!(
        ice.is_open(london(2026, 6, 8, 0, 30)),
        "the Sunday session runs past midnight"
    );
    assert!(
        !ice.is_open(london(2026, 6, 9, 23, 0)),
        "23:00 London closes the day"
    );
    assert!(ice.is_open(before(london(2026, 6, 9, 23, 0))));

    // No holidays and no holiday inference for ICE.
    assert!(ice.holidays().is_empty());
}

#[test]
fn cboe_has_global_and_regular_trading_hours() {
    let cboe = calendar(SessionId::CboeIndices);

    let windows = cboe.windows_for(date(2026, 6, 9));
    assert_eq!(windows.len(), 2, "GTH and RTH are separate windows");
    assert_eq!(windows[0].phase(), SessionPhase::PreMarket);
    assert_eq!(windows[0].open(), chicago(2026, 6, 9, 2, 15));
    assert_eq!(windows[0].close(), chicago(2026, 6, 9, 8, 15));
    assert_eq!(windows[1].phase(), SessionPhase::Regular);
    assert_eq!(windows[1].open(), chicago(2026, 6, 9, 8, 30));
    assert_eq!(windows[1].close(), chicago(2026, 6, 9, 15, 15));

    assert_eq!(windows[1].open(), utc(2026, 6, 9, 13, 30), "08:30 CDT");
    assert_eq!(
        cboe.state(utc(2026, 6, 9, 13, 30)),
        MarketSessionState::Regular
    );
    assert_eq!(
        cboe.state(utc(2026, 6, 9, 7, 15)),
        MarketSessionState::PreMarket
    );
    assert_eq!(
        cboe.state(utc(2026, 6, 9, 13, 20)),
        MarketSessionState::Closed,
        "08:20 CDT is between GTH and RTH"
    );
    assert!(
        !cboe.is_open(utc(2026, 6, 9, 20, 15)),
        "15:15 CDT closes RTH"
    );

    // Cboe equities follow the NYSE holiday table.
    assert_eq!(cboe.holidays(), NYSE_HOLIDAYS);
}

#[test]
fn crypto_is_open_around_the_clock_and_reports_open_24x7() {
    let crypto = calendar(SessionId::Crypto24x7);

    assert!(crypto.is_continuous());
    for instant in [
        utc(2026, 1, 1, 0, 0),
        utc(2026, 3, 8, 6, 59),
        utc(2026, 7, 4, 12, 0),
        utc(2026, 12, 25, 23, 59),
        utc(2027, 5, 1, 0, 0),
    ] {
        assert!(crypto.is_open(instant));
        assert_eq!(crypto.state(instant), MarketSessionState::Open24x7);
        assert_eq!(crypto.data_expectation(instant), DataExpectation::DataDue);
    }

    let windows = crypto.windows_for(date(2026, 6, 9));
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].open(), utc(2026, 6, 9, 0, 0));
    assert_eq!(windows[0].close(), utc(2026, 6, 10, 0, 0));
    assert_eq!(
        windows[0].trade_date(),
        date(2026, 6, 9),
        "the crypto trade date is the UTC date"
    );
    assert_eq!(windows[0].duration().as_secs(), 24 * 3600);

    // A continuous venue has no opens or closes to report.
    assert_eq!(crypto.next_open(utc(2026, 6, 9, 12, 0)), None);
    assert_eq!(crypto.previous_close(utc(2026, 6, 9, 12, 0)), None);
    assert_eq!(crypto.closed_by_calendar(utc(2026, 6, 9, 12, 0)), None);
}

#[test]
fn nyse_holidays_close_and_neighbouring_days_stay_open() {
    let us = calendar(SessionId::UsEquities);

    for holiday in [
        date(2026, 1, 1),
        date(2026, 4, 3),
        date(2026, 6, 19),
        date(2026, 7, 3),
        date(2026, 11, 26),
        date(2026, 12, 25),
        date(2027, 3, 26),
        date(2027, 7, 5),
        date(2027, 12, 24),
    ] {
        assert!(us.is_holiday(holiday), "{holiday} is an NYSE holiday");
        assert!(is_nyse_holiday(holiday));
        assert!(us.windows_for(holiday).is_empty());
        assert!(!us.is_open(ny(holiday.year(), holiday.month(), holiday.day(), 11, 0)));
        assert_eq!(
            us.closed_by_calendar(ny(holiday.year(), holiday.month(), holiday.day(), 11, 0)),
            Some(ClosureKind::Holiday)
        );
    }

    // Neighbours of a holiday are ordinary trading days.
    for trading_day in [
        date(2026, 4, 2),
        date(2026, 6, 18),
        date(2026, 11, 25),
        date(2026, 12, 23),
        date(2027, 3, 25),
        date(2027, 7, 6),
    ] {
        assert!(
            !us.is_holiday(trading_day),
            "{trading_day} is a trading day"
        );
        assert!(!us.windows_for(trading_day).is_empty());
    }

    // Columbus Day and Veterans Day are Fed closures, not NYSE ones.
    assert!(!is_nyse_holiday(date(2026, 10, 12)));
    assert!(us.is_open(ny(2026, 10, 12, 11, 0)));
    assert!(!is_nyse_holiday(date(2026, 11, 11)));
}

#[test]
fn the_fed_table_is_not_a_proxy_for_the_nyse_table() {
    // The two tables disagree on Columbus Day, Veterans Day, Good Friday and the
    // observed Independence Day.
    let disagreements = [
        (date(2026, 10, 12), false, true),
        (date(2026, 11, 11), false, true),
        (date(2026, 4, 3), true, false),
        (date(2026, 7, 3), true, false),
        (date(2027, 7, 5), true, true),
        (date(2027, 12, 24), true, false),
    ];
    for (day, nyse, fed) in disagreements {
        assert_eq!(is_nyse_holiday(day), nyse, "NYSE table for {day}");
        assert_eq!(is_fed_holiday(day), fed, "Fed table for {day}");
    }

    assert_eq!(NYSE_HOLIDAYS.len(), 20);
    assert_eq!(FED_HOLIDAYS.len(), 20);
    assert!(!FED_HOLIDAYS.is_empty() && !NYSE_HOLIDAYS.is_empty());
    // Neither table is a superset of the other: Good Friday is NYSE-only, and
    // Columbus Day is Fed-only.
    assert!(NYSE_HOLIDAYS.contains(&date(2026, 4, 3)));
    assert!(!FED_HOLIDAYS.contains(&date(2026, 4, 3)));
    assert!(FED_HOLIDAYS.contains(&date(2026, 10, 12)));
    assert!(!NYSE_HOLIDAYS.contains(&date(2026, 10, 12)));
}

#[test]
fn nyse_early_closes_end_the_regular_session_at_13_00_new_york() {
    let us = calendar(SessionId::UsEquities);
    let extended = calendar(SessionId::UsEquitiesExtended);

    assert_eq!(NYSE_EARLY_CLOSES.len(), 3);
    for half_day in [date(2026, 11, 27), date(2026, 12, 24), date(2027, 11, 26)] {
        assert_eq!(
            us.early_close(half_day),
            Some(Time::constant(13, 0, 0, 0)),
            "{half_day} closes at 13:00 ET"
        );
        let close = ny(half_day.year(), half_day.month(), half_day.day(), 13, 0);
        assert!(us.is_open(before(close)), "{half_day} 12:59:59 ET is open");
        assert!(!us.is_open(close), "{half_day} 13:00:00 ET is closed");
        assert_eq!(us.closed_by_calendar(close), Some(ClosureKind::EarlyClose));

        let windows = us.windows_for(half_day);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].close(), close);

        // The extended calendar shortens the regular window only.
        let extended_windows = extended.windows_for(half_day);
        assert_eq!(extended_windows[1].phase(), SessionPhase::Regular);
        assert_eq!(extended_windows[1].close(), close);
        assert_eq!(
            extended_windows[2].close(),
            ny(half_day.year(), half_day.month(), half_day.day(), 20, 0),
            "after-hours keeps its published 20:00 end"
        );
    }

    // The day after Thanksgiving is not a holiday, only a half day.
    assert!(!us.is_holiday(date(2026, 11, 27)));
    // 2027-12-24 is a full holiday, so it must not be listed as a half day.
    assert!(us.is_holiday(date(2027, 12, 24)));
    assert_eq!(us.early_close(date(2027, 12, 24)), None);

    // A normal Friday keeps its 16:00 close.
    assert_eq!(us.early_close(date(2026, 6, 12)), None);
}

#[test]
fn lse_half_days_end_at_12_30_london() {
    let lse = calendar(SessionId::LseEquities);

    for half_day in [
        date(2026, 12, 24),
        date(2026, 12, 31),
        date(2027, 12, 24),
        date(2027, 12, 31),
    ] {
        let close = london(half_day.year(), half_day.month(), half_day.day(), 12, 30);
        assert_eq!(
            lse.early_close(half_day),
            Some(Time::constant(12, 30, 0, 0))
        );
        assert!(
            lse.is_open(before(close)),
            "{half_day} 12:29:59 London is open"
        );
        assert!(!lse.is_open(close), "{half_day} 12:30 London is closed");
        assert_eq!(lse.closed_by_calendar(close), Some(ClosureKind::EarlyClose));
        assert_eq!(lse.windows_for(half_day)[0].close(), close);
    }

    // 2026-12-24 is a half day; 2026-12-25 and 2026-12-28 are full holidays.
    assert!(!lse.is_holiday(date(2026, 12, 24)));
    assert!(lse.is_holiday(date(2026, 12, 25)));
    assert!(lse.is_holiday(date(2026, 12, 28)));
}

#[test]
fn us_dst_transitions_move_the_utc_boundary_by_one_hour() {
    let us = calendar(SessionId::UsEquities);

    // 2026: DST starts Sunday 8 March and ends Sunday 1 November.
    assert_eq!(ny(2026, 3, 6, 9, 30), utc(2026, 3, 6, 14, 30), "EST");
    assert_eq!(ny(2026, 3, 9, 9, 30), utc(2026, 3, 9, 13, 30), "EDT");
    assert_eq!(ny(2026, 10, 30, 9, 30), utc(2026, 10, 30, 13, 30), "EDT");
    assert_eq!(ny(2026, 11, 2, 9, 30), utc(2026, 11, 2, 14, 30), "EST");

    for (day, open) in [
        (date(2026, 3, 6), utc(2026, 3, 6, 14, 30)),
        (date(2026, 3, 9), utc(2026, 3, 9, 13, 30)),
        (date(2026, 10, 30), utc(2026, 10, 30, 13, 30)),
        (date(2026, 11, 2), utc(2026, 11, 2, 14, 30)),
    ] {
        assert_eq!(us.windows_for(day)[0].open(), open, "open on {day}");
        assert!(us.is_open(open));
        assert!(!us.is_open(before(open)));
    }

    // A DST day is not a shortened session: still 6.5 hours.
    assert_eq!(
        us.windows_for(date(2026, 3, 9))[0].duration().as_secs(),
        23_400
    );

    // 2027: DST starts Sunday 14 March and ends Sunday 7 November.
    assert_eq!(
        us.windows_for(date(2027, 3, 12))[0].open(),
        utc(2027, 3, 12, 14, 30)
    );
    assert_eq!(
        us.windows_for(date(2027, 3, 15))[0].open(),
        utc(2027, 3, 15, 13, 30)
    );
    assert_eq!(
        us.windows_for(date(2027, 11, 5))[0].open(),
        utc(2027, 11, 5, 13, 30)
    );
    assert_eq!(
        us.windows_for(date(2027, 11, 8))[0].open(),
        utc(2027, 11, 8, 14, 30)
    );
}

#[test]
fn fx_follows_both_us_transition_days() {
    let fx = calendar(SessionId::Fx24x5);

    // The Sunday open is 17:00 New York, so the UTC boundary moves with DST.
    assert_eq!(
        fx.windows_for(date(2026, 3, 2))[0].open(),
        utc(2026, 3, 1, 22, 0),
        "17:00 EST"
    );
    assert_eq!(
        fx.windows_for(date(2026, 3, 9))[0].open(),
        utc(2026, 3, 8, 21, 0),
        "17:00 EDT on the transition day"
    );
    assert_eq!(
        fx.windows_for(date(2026, 11, 2))[0].open(),
        utc(2026, 11, 1, 22, 0),
        "17:00 EST after the fall-back"
    );

    // The week length is unchanged by DST: 120 hours from Sunday to Friday.
    let week = fx.windows_for(date(2026, 3, 9))[0];
    assert_eq!(week.duration().as_secs(), 24 * 3600);
}

#[test]
fn london_is_not_a_fixed_five_hours_from_new_york() {
    let ice = calendar(SessionId::IceFutures);
    let us = calendar(SessionId::UsEquities);

    // Both on standard time: five hours.
    let winter = utc(2026, 1, 15, 12, 0);
    assert_eq!(
        offset_seconds(&us, winter) - offset_seconds(&ice, winter),
        -5 * 3600
    );

    // 2026-03-08 -> 2026-03-29: the US is on daylight time, the UK is not.
    assert_eq!(
        offset_seconds(&us, utc(2026, 3, 20, 12, 0))
            - offset_seconds(&ice, utc(2026, 3, 20, 12, 0)),
        -4 * 3600
    );

    // 2026-10-25 -> 2026-11-01: the UK has gone back, the US has not.
    assert_eq!(
        offset_seconds(&us, utc(2026, 10, 28, 12, 0))
            - offset_seconds(&ice, utc(2026, 10, 28, 12, 0)),
        -4 * 3600
    );

    // 2027 mismatch windows: 14-28 March and 31 October-7 November. On
    // 2027-11-03 the UK has gone back but the US has not.
    assert_eq!(
        offset_seconds(&us, utc(2027, 3, 17, 12, 0))
            - offset_seconds(&ice, utc(2027, 3, 17, 12, 0)),
        -4 * 3600
    );
    assert_eq!(
        offset_seconds(&us, utc(2027, 11, 3, 12, 0))
            - offset_seconds(&ice, utc(2027, 11, 3, 12, 0)),
        -4 * 3600
    );
    // The Monday after the US fall-back, both zones are on standard time again.
    assert_eq!(
        offset_seconds(&us, utc(2027, 11, 8, 12, 0))
            - offset_seconds(&ice, utc(2027, 11, 8, 12, 0)),
        -5 * 3600
    );

    // Both on summer time: five hours again, which a hard-coded offset would get
    // right for the wrong reason.
    assert_eq!(
        offset_seconds(&us, utc(2026, 7, 7, 12, 0)) - offset_seconds(&ice, utc(2026, 7, 7, 12, 0)),
        -5 * 3600
    );

    // The same effect on the windows: the ICE open drifts one hour against the
    // US open across the mismatch window.
    let march_ice = ice.windows_for(date(2026, 3, 20))[0].open();
    let march_us = us.windows_for(date(2026, 3, 20))[0].open();
    assert_eq!(march_ice, utc(2026, 3, 20, 1, 0), "01:00 GMT");
    assert_eq!(
        march_us.duration_since(march_ice).as_secs(),
        45_000,
        "12.5 hours during the mismatch"
    );

    let july_ice = ice.windows_for(date(2026, 7, 7))[0].open();
    let july_us = us.windows_for(date(2026, 7, 7))[0].open();
    assert_eq!(july_ice, utc(2026, 7, 7, 0, 0), "01:00 BST");
    assert_eq!(
        july_us.duration_since(july_ice).as_secs(),
        48_600,
        "13.5 hours when both are on summer time"
    );
}

#[test]
fn european_transitions_are_derived_from_the_iana_database() {
    let lse = calendar(SessionId::LseEquities);
    let xetra = calendar(SessionId::XetraEquities);

    // 2026: the EU/UK switch on Sunday 29 March.
    assert_eq!(london(2026, 3, 27, 8, 0), utc(2026, 3, 27, 8, 0), "GMT");
    assert_eq!(london(2026, 3, 30, 8, 0), utc(2026, 3, 30, 7, 0), "BST");
    assert_eq!(
        lse.windows_for(date(2026, 3, 30))[0].open(),
        utc(2026, 3, 30, 7, 0)
    );
    assert_eq!(
        xetra.windows_for(date(2026, 3, 30))[0].open(),
        utc(2026, 3, 30, 7, 0)
    );

    // 2026: back to standard time on Sunday 25 October.
    assert_eq!(
        lse.windows_for(date(2026, 10, 23))[0].open(),
        utc(2026, 10, 23, 7, 0)
    );
    assert_eq!(
        lse.windows_for(date(2026, 10, 26))[0].open(),
        utc(2026, 10, 26, 8, 0)
    );

    // 2027: the EU/UK switch on Sunday 28 March and Sunday 31 October.
    // 2027-03-25 is the Thursday before both Good Friday and the switch.
    assert_eq!(
        lse.windows_for(date(2027, 3, 25))[0].open(),
        utc(2027, 3, 25, 8, 0)
    );
    assert_eq!(
        xetra.windows_for(date(2027, 3, 30))[0].open(),
        utc(2027, 3, 30, 7, 0)
    );
    assert_eq!(
        lse.windows_for(date(2027, 11, 1))[0].open(),
        utc(2027, 11, 1, 8, 0)
    );
}

#[test]
fn tokyo_has_no_dst_and_keeps_its_two_sessions() {
    let tse = calendar(SessionId::TseEquities);

    // Japan has no daylight saving time: the UTC boundary is 09:00 - 9h all year.
    for (day, open) in [
        (date(2026, 1, 15), utc(2026, 1, 15, 0, 0)),
        (date(2026, 7, 15), utc(2026, 7, 15, 0, 0)),
        (date(2027, 11, 15), utc(2027, 11, 15, 0, 0)),
    ] {
        assert_eq!(tse.windows_for(day)[0].open(), open, "09:00 JST on {day}");
    }

    // The lunch break survives the year boundary.
    assert!(!tse.is_open(tokyo(2026, 12, 30, 11, 45)));
    assert!(tse.is_open(tokyo(2026, 12, 30, 12, 30)));

    // 2026 and 2027 holiday tables, including the 2027 September cluster.
    for holiday in [
        date(2026, 1, 1),
        date(2026, 1, 2),
        date(2026, 3, 20),
        date(2026, 9, 21),
        date(2026, 12, 31),
        date(2027, 1, 11),
        date(2027, 9, 20),
        date(2027, 9, 23),
    ] {
        assert!(
            tse.is_holiday(holiday),
            "{holiday} is a JPX non-trading day"
        );
        assert!(tse.windows_for(holiday).is_empty());
    }

    // 2027 closes 20 and 23 September but trades on 21 and 22 September.
    assert!(tse.is_open(tokyo(2027, 9, 21, 10, 0)));
    assert!(tse.is_open(tokyo(2027, 9, 22, 10, 0)));

    // New Year: 1-3 January closed, 4 January is a normal session.
    assert!(tse.is_open(tokyo(2027, 1, 5, 10, 0)));
}

#[test]
fn xetra_2027_non_trading_days_are_closed() {
    let xetra = calendar(SessionId::XetraEquities);

    assert_eq!(XETRA_HOLIDAYS.len(), 15, "7 in 2026, 8 in 2027");
    for holiday in [
        date(2027, 1, 1),
        date(2027, 3, 26),
        date(2027, 3, 29),
        date(2027, 12, 24),
        date(2027, 12, 31),
    ] {
        assert!(xetra.is_holiday(holiday));
        assert!(!xetra.is_open(berlin(2027, holiday.month(), holiday.day(), 11, 0)));
    }

    // Ascension Day is a trading day with a shorter late-trading session, which
    // is outside the 09:00-17:30 window encoded here.
    assert!(!xetra.is_holiday(date(2027, 5, 6)));
    assert!(xetra.is_open(berlin(2027, 5, 6, 10, 0)));
    assert!(!xetra.is_open(berlin(2027, 5, 6, 17, 30)));
}

#[test]
fn lse_and_xetra_2026_closures_are_verified() {
    // B-09: LSE recognises the England & Wales bank holidays (gov.uk), and
    // Deutsche Börse's 2026 trading calendar lists Xetra's non-trading days.
    let lse = calendar(SessionId::LseEquities);
    let xetra = calendar(SessionId::XetraEquities);

    for holiday in [
        date(2026, 1, 1),
        date(2026, 4, 3),
        date(2026, 4, 6),
        date(2026, 5, 4),
        date(2026, 5, 25),
        date(2026, 8, 31),
        date(2026, 12, 25),
        date(2026, 12, 28),
    ] {
        assert!(lse.is_holiday(holiday), "LSE is closed on {holiday}");
        assert!(!lse.is_open(london(2026, holiday.month(), holiday.day(), 11, 0)));
    }
    // 1 May is a working day in London; the bank holiday is the first Monday.
    assert!(lse.is_open(london(2026, 5, 1, 11, 0)));

    for holiday in [
        date(2026, 1, 1),
        date(2026, 4, 3),
        date(2026, 4, 6),
        date(2026, 5, 1),
        date(2026, 12, 24),
        date(2026, 12, 25),
        date(2026, 12, 31),
    ] {
        assert!(xetra.is_holiday(holiday), "Xetra is closed on {holiday}");
        assert!(!xetra.is_open(berlin(2026, holiday.month(), holiday.day(), 11, 0)));
    }
    // Ascension Day, Whit Monday and Corpus Christi trade in 2026, and so does
    // 28 December, a London-only closure.
    for trading in [
        date(2026, 5, 14),
        date(2026, 5, 25),
        date(2026, 6, 4),
        date(2026, 12, 28),
    ] {
        assert!(!xetra.is_holiday(trading), "Xetra trades on {trading}");
        assert!(xetra.is_open(berlin(2026, trading.month(), trading.day(), 11, 0)));
    }
}

#[test]
fn state_mapping_covers_every_market_session_state() {
    let crypto = calendar(SessionId::Crypto24x7);
    let us = calendar(SessionId::UsEquities);
    let us_extended = calendar(SessionId::UsEquitiesExtended);

    assert_eq!(
        crypto.state(utc(2026, 6, 9, 3, 0)),
        MarketSessionState::Open24x7
    );
    assert_eq!(us.state(ny(2026, 6, 9, 11, 0)), MarketSessionState::Regular);
    assert_eq!(us.state(ny(2026, 6, 9, 3, 0)), MarketSessionState::Closed);
    assert_eq!(
        us_extended.state(ny(2026, 6, 9, 5, 0)),
        MarketSessionState::PreMarket
    );
    assert_eq!(
        us_extended.state(ny(2026, 6, 9, 18, 0)),
        MarketSessionState::AfterHours
    );
    assert_eq!(
        us_extended.state(ny(2026, 6, 9, 12, 0)),
        MarketSessionState::Regular,
        "the regular window wins while it is open"
    );

    // Every calendar answers for an arbitrary instant without panicking.
    for id in SessionId::ALL {
        let cal = calendar(id);
        let state = cal.state(utc(2026, 6, 9, 12, 0));
        if id == SessionId::Crypto24x7 {
            assert_eq!(state, MarketSessionState::Open24x7);
        }
    }
}

#[test]
fn expected_closures_are_not_outages() {
    let us = calendar(SessionId::UsEquities);
    let fx = calendar(SessionId::Fx24x5);
    let lse = calendar(SessionId::LseEquities);

    // Trading: data is due, so a gap is `no_data`.
    assert_eq!(
        us.data_expectation(ny(2026, 6, 9, 11, 0)),
        DataExpectation::DataDue
    );
    assert!(us.data_expectation(ny(2026, 6, 9, 11, 0)).data_is_due());
    assert_eq!(us.closed_by_calendar(ny(2026, 6, 9, 11, 0)), None);

    // Scheduled closures: silence is expected.
    let weekend = us.data_expectation(ny(2026, 6, 13, 11, 0));
    assert_eq!(
        weekend,
        DataExpectation::ClosedByCalendar(ClosureKind::Weekend)
    );
    assert!(!weekend.data_is_due());
    assert_eq!(
        us.data_expectation(ny(2026, 12, 25, 11, 0)),
        DataExpectation::ClosedByCalendar(ClosureKind::Holiday)
    );
    assert_eq!(
        us.data_expectation(ny(2026, 6, 9, 3, 0)),
        DataExpectation::ClosedByCalendar(ClosureKind::OutsideSession)
    );
    assert_eq!(
        fx.data_expectation(ny(2026, 6, 8, 17, 2)),
        DataExpectation::ClosedByCalendar(ClosureKind::MaintenanceBreak)
    );
    assert_eq!(
        lse.data_expectation(london(2026, 12, 24, 14, 0)),
        DataExpectation::ClosedByCalendar(ClosureKind::EarlyClose)
    );

    // Each kind has a stable label for logs and the quality monitor.
    assert_eq!(ClosureKind::Holiday.as_str(), "holiday");
    assert_eq!(ClosureKind::Weekend.as_str(), "weekend");
    assert_eq!(ClosureKind::OutsideSession.as_str(), "outside-session");
    assert_eq!(ClosureKind::MaintenanceBreak.as_str(), "maintenance-break");
    assert_eq!(ClosureKind::EarlyClose.as_str(), "early-close");
}

#[test]
fn next_open_and_previous_close_skip_weekends_and_holidays() {
    let us = calendar(SessionId::UsEquities);

    // Monday before the open: the previous close is Friday's.
    assert_eq!(
        us.previous_close(ny(2026, 6, 8, 8, 0)),
        Some(ny(2026, 6, 5, 16, 0))
    );
    assert_eq!(
        us.next_open(ny(2026, 6, 8, 8, 0)),
        Some(ny(2026, 6, 8, 9, 30))
    );

    // Friday after the close: the next open is Monday's.
    assert_eq!(
        us.next_open(ny(2026, 6, 12, 18, 0)),
        Some(ny(2026, 6, 15, 9, 30))
    );
    assert_eq!(
        us.previous_close(ny(2026, 6, 12, 18, 0)),
        Some(ny(2026, 6, 12, 16, 0))
    );

    // Inside a session the next open is the next session's, not this one's.
    assert_eq!(
        us.next_open(ny(2026, 6, 9, 11, 0)),
        Some(ny(2026, 6, 10, 9, 30))
    );

    // Christmas: the holiday and the weekend are skipped.
    assert_eq!(
        us.next_open(ny(2026, 12, 24, 13, 30)),
        Some(ny(2026, 12, 28, 9, 30)),
        "2026-12-24 half day, then the 25th and the weekend"
    );
    assert_eq!(
        us.previous_close(ny(2026, 12, 28, 9, 0)),
        Some(ny(2026, 12, 24, 13, 0)),
        "the half day's 13:00 close is the previous close"
    );

    // The overnight calendars report their own boundaries.
    let cme = calendar(SessionId::CmeFutures);
    assert_eq!(
        cme.previous_close(utc(2026, 6, 7, 18, 0)),
        Some(utc(2026, 6, 5, 21, 0)),
        "Friday 16:00 CT"
    );
    let fx = calendar(SessionId::Fx24x5);
    assert_eq!(
        fx.next_open(ny(2026, 6, 12, 17, 0)),
        Some(ny(2026, 6, 14, 17, 0)),
        "Sunday 17:00 New York"
    );
}

#[test]
fn window_lookups_agree_with_windows_for() {
    let us = calendar(SessionId::UsEquities);

    let inside = cal_for_inside(&us, date(2026, 6, 9), 11);
    let window = us.window_containing(inside).expect("11:00 ET is inside");
    assert_eq!(window, us.windows_for(date(2026, 6, 9))[0]);
    assert_eq!(us.trade_date(inside), Some(date(2026, 6, 9)));

    // The London anchor means the ICE trade date can differ from the local date.
    let ice = calendar(SessionId::IceFutures);
    let sunday_night = london(2026, 6, 7, 23, 30);
    assert_eq!(ice.trade_date(sunday_night), Some(date(2026, 6, 8)));
}

#[test]
fn window_specs_and_masks_describe_the_local_tables() {
    // A same-day window is stored as minutes from the trade date's midnight.
    let morning = SessionWindowSpec::same_day((9, 30), (11, 30), SessionPhase::PreMarket);
    assert_eq!(morning.start_minute(), 570);
    assert_eq!(morning.open_time(), Time::constant(9, 30, 0, 0));
    assert_eq!(morning.end_minute(), 690);
    assert_eq!(morning.close_time(), Time::constant(11, 30, 0, 0));
    assert_eq!(morning.phase(), SessionPhase::PreMarket);
    assert_eq!(morning.phase().as_str(), "pre-market");
    assert_eq!(SessionPhase::Regular.as_str(), "regular");
    assert_eq!(SessionPhase::AfterHours.as_str(), "after-hours");
    assert_eq!(
        SessionPhase::Regular.state(),
        MarketSessionState::Regular,
        "the phase maps straight onto the wire enum"
    );

    // An overnight window carries a negative start: 17:00 the previous day is
    // 420 minutes before the trade date's midnight.
    let overnight = SessionWindowSpec::overnight((17, 0), (16, 0), SessionPhase::Regular);
    assert_eq!(overnight.start_minute(), -420);
    assert_eq!(overnight.open_time(), Time::constant(17, 0, 0, 0));
    assert_eq!(overnight.end_minute(), 960);
    assert_eq!(overnight.close_time(), Time::constant(16, 0, 0, 0));

    // Minutes are the raw form, for a session whose wall times are unusual.
    let raw = SessionWindowSpec::minutes(-415, 1020, SessionPhase::Regular);
    assert_eq!(raw.open_time(), Time::constant(17, 5, 0, 0));
    assert_eq!(raw.close_time(), Time::constant(17, 0, 0, 0));

    // The weekday mask is a Sunday-zero bitmap.
    assert!(WeekdayMask::ALL.contains(Weekday::Sunday));
    assert!(WeekdayMask::ALL.contains(Weekday::Saturday));
    assert!(!WeekdayMask::WEEKDAYS.contains(Weekday::Sunday));
    assert!(!WeekdayMask::WEEKDAYS.contains(Weekday::Saturday));
    for weekday in [
        Weekday::Monday,
        Weekday::Tuesday,
        Weekday::Wednesday,
        Weekday::Thursday,
        Weekday::Friday,
    ] {
        assert!(WeekdayMask::WEEKDAYS.contains(weekday), "{weekday:?}");
    }
    assert_eq!(
        calendar(SessionId::UsEquities).weekday_mask(),
        WeekdayMask::WEEKDAYS
    );
    assert_eq!(
        calendar(SessionId::Crypto24x7).weekday_mask(),
        WeekdayMask::ALL
    );

    // Half-day entries expose their date and close.
    assert_eq!(NYSE_EARLY_CLOSES[0].date(), date(2026, 11, 27));
    assert_eq!(NYSE_EARLY_CLOSES[0].close(), Time::constant(13, 0, 0, 0));
    assert!(!NYSE_HOLIDAYS.contains(&NYSE_EARLY_CLOSES[0].date()));

    // The reserved ids carry the windows the registry will need.
    let extended = calendar(SessionId::UsEquitiesExtended);
    assert_eq!(extended.zone_name(), "America/New_York");
    let cme = calendar(SessionId::CmeFutures);
    assert_eq!(cme.zone_name(), "America/Chicago");
    assert!(!cme.is_continuous());
    assert!(calendar(SessionId::Crypto24x7).is_continuous());
}

#[test]
fn every_calendar_has_ordered_non_overlapping_windows_all_year() {
    for id in SessionId::ALL {
        let cal = calendar(id);
        let mut day = date(2026, 1, 1);
        let last = date(2026, 12, 31);
        while day <= last {
            let windows = cal.windows_for(day);
            assert!(
                windows.len() <= 3,
                "{id} has {} windows on {day}",
                windows.len()
            );
            for window in &windows {
                assert!(window.open() < window.close(), "{id} on {day}");
                assert_eq!(window.trade_date(), day, "{id} labels its trade date");
                assert!(cal.is_open(window.open()), "{id} open is inside on {day}");
                let next_opens_here = windows.iter().any(|other| other.open() == window.close());
                if !cal.is_continuous() && !next_opens_here {
                    assert!(
                        !cal.is_open(window.close()),
                        "{id} close is outside on {day}"
                    );
                }
            }
            for pair in windows.windows(2) {
                assert!(
                    pair[0].close() <= pair[1].open(),
                    "{id} windows overlap on {day}"
                );
            }
            day = day.tomorrow().expect("date stays representable");
        }
    }
}

/// An instant at `hour` ET on `day`, used only to keep the test readable.
fn cal_for_inside(cal: &SessionCalendar, day: Date, hour: i8) -> Timestamp {
    let zone = cal.time_zone();
    day.at(hour, 0, 0, 0)
        .to_zoned(zone.clone())
        .expect("test instant is valid")
        .timestamp()
}

#[test]
fn a_year_has_the_bars_its_sessions_have() {
    let bars = |id: SessionId, timeframe: Timeframe| {
        SessionCalendar::new(id)
            .expect("compiled-in calendar")
            .bars_per_year(timeframe)
    };
    // 251 NYSE trade dates in each of 2026 and 2027, seven hourly bars in each,
    // and four on the three half days.
    for (timeframe, expected) in [
        (Timeframe::D1, 251.0),
        (Timeframe::H1, 251.0 * 7.0 - 3.0 * 3.0 / 2.0),
        (Timeframe::M1, 251.0 * 390.0 - 3.0 * 180.0 / 2.0),
    ] {
        let counted = bars(SessionId::UsEquities, timeframe);
        assert!(
            (counted - expected).abs() < 1e-9,
            "{timeframe:?}: {counted}"
        );
    }
    // Five currency sessions a week, each of 24 hourly bars.
    let fx = bars(SessionId::Fx24x5, Timeframe::H1);
    assert!((fx - 261.0 * 24.0).abs() < 1e-9, "{fx}");
    // A market that never closes has what the reference assumes for all of them.
    for (timeframe, expected) in [
        (Timeframe::D1, 365.0),
        (Timeframe::H4, 2_190.0),
        (Timeframe::H1, 8_760.0),
        (Timeframe::M15, 35_040.0),
        (Timeframe::M1, 525_600.0),
    ] {
        let counted = bars(SessionId::Crypto24x7, timeframe);
        assert!(
            (counted - expected).abs() < 1e-9,
            "{timeframe:?}: {counted}"
        );
    }
}

#[test]
fn a_series_follows_the_calendar_of_the_venue_it_came_from() {
    let of = |label: &str, venue: ProviderId| {
        SessionCalendar::of_series(label, venue)
            .expect("a known calendar")
            .id()
    };
    assert_eq!(
        of("US_EQUITIES", ProviderId::YahooFinance),
        SessionId::UsEquities
    );
    assert_eq!(of("FX_24_5", ProviderId::YahooFinance), SessionId::Fx24x5);
    assert_eq!(of("FX_24_5", ProviderId::Kraken), SessionId::Crypto24x7);
    assert!(SessionCalendar::of_series("MOON", ProviderId::YahooFinance).is_err());
}
