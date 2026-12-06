//! Macro-calendar tests: official BEA ICS, synthetic BLS shape, overrides,
//! impact mapping and blackout windows.
//!
//! Every instant is built from an explicit civil date or taken from a parsed
//! fixture. Nothing here reads the machine clock, and nothing here opens a
//! network connection: `import_ics_file` and `load_overrides_file` touch only
//! the checked-in files under `tests/fixtures/macro_calendar/` and
//! `crates/ap-data/calendar_overrides.toml`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use ap_data::{
    BlackoutWindow, Country, MacroCalendar, MacroCalendarError, MacroEvent, MacroImpact,
    MacroSource, blackout_windows, import_ics_file, import_ics_str, load_overrides_file,
    load_overrides_str,
};
use jiff::civil::date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

/// An instant built from a UTC civil datetime.
fn utc(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
    date(year, month, day)
        .at(hour, minute, 0, 0)
        .to_zoned(TimeZone::UTC)
        .expect("test instant is valid")
        .timestamp()
}

/// The macro-calendar fixture directory.
fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/macro_calendar")
}

/// The captured BEA ICS.
fn bea() -> MacroCalendar {
    import_ics_file(fixtures().join("bea_2026_2027.ics"), MacroSource::Bea)
        .expect("the captured BEA ICS parses")
}

/// The synthetic BLS shape fixture.
fn bls_shape() -> MacroCalendar {
    import_ics_file(fixtures().join("bls_shape_sample.ics"), MacroSource::Bls)
        .expect("the synthetic BLS shape fixture parses")
}

/// Wraps `body` in a minimal `VCALENDAR`.
fn ics(body: &str) -> String {
    format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{body}\r\nEND:VCALENDAR\r\n")
}

/// A minimal `VEVENT` carrying `properties`.
fn event_ics(properties: &str) -> String {
    ics(&format!("BEGIN:VEVENT\r\n{properties}\r\nEND:VEVENT"))
}

/// A synthetic event for blackout and merge tests.
fn event(id: &str, impact: MacroImpact, at: Timestamp) -> MacroEvent {
    MacroEvent::new(
        id,
        "Synthetic event (test only)",
        Country::Us,
        impact,
        at,
        MacroSource::Manual,
    )
    .expect("the synthetic event is valid")
}

/// An override that replaces the first BLS shape row.
const REPLACE_DOC: &str = r#"
schema_version = 1
[[event]]
id = "BLS-bls-shape-0001"
title = "Consumer Price Index (moved)"
country = "US"
impact = "HIGH"
scheduled_at = "2027-01-14T13:30:00Z"
source = "MANUAL"
notes = "Synthetic correction for a test; not a calendar claim."
"#;

/// An override that adds a row absent from the official set.
const ADD_DOC: &str = r#"
schema_version = 1
[[event]]
id = "TEST-ADD-2027-02"
title = "Synthetic added event (test only)"
country = "GB"
impact = "LOW"
scheduled_at = "2027-02-01T09:00:00Z"
source = "MANUAL"
"#;

#[test]
fn bea_fixture_imports_the_official_schedule() {
    let calendar = bea();
    assert_eq!(calendar.len(), 169);
    assert!(!calendar.is_empty());

    let first = calendar.iter().next().expect("the fixture has events");
    assert_eq!(first.id, "BEA-0fa03438-49ca-472e-a96c-02e3c21ad4b7");
    assert_eq!(first.scheduled_at, utc(2025, 1, 7, 13, 30));
    assert_eq!(
        first.title,
        "U.S. International Trade in Goods and Services, November 2024"
    );
    assert_eq!(first.country, Country::Us);
    assert_eq!(first.source, MacroSource::Bea);
    assert_eq!(first.impact, MacroImpact::Low);
    assert_eq!(first.notes.as_deref(), Some("www.bea.gov"));

    let last = calendar.iter().last().expect("the fixture has events");
    assert_eq!(last.scheduled_at, utc(2027, 12, 22, 13, 30));
    let final_titles: Vec<&str> = calendar
        .iter()
        .filter(|row| row.scheduled_at == last.scheduled_at)
        .map(|row| row.title.as_str())
        .collect();
    assert!(
        final_titles.contains(&"Personal Income and Outlays, November 2027"),
        "the last instant carries the November 2027 PCE row: {final_titles:?}"
    );
    assert!(
        final_titles
            .iter()
            .any(|title| title.starts_with("GDP (Third Estimate)")),
        "the last instant also carries the third GDP estimate: {final_titles:?}"
    );
}

#[test]
fn bea_fixture_unfolds_and_unescapes_titles() {
    let calendar = bea();
    let row = calendar
        .get("BEA-2ec758be-402b-4164-9af0-55c3c0edb310")
        .expect("the GDP event is present");
    assert_eq!(
        row.title,
        "Gross Domestic Product, 4th Quarter and Year 2024 (Advance Estimate)"
    );
    assert_eq!(row.scheduled_at, utc(2025, 1, 30, 13, 30));
    assert_eq!(row.impact, MacroImpact::Medium);
}

#[test]
fn bea_fixture_covers_2025_through_2027() {
    let calendar = bea();
    for (year, expected) in [(2025_i16, 56_usize), (2026, 66), (2027, 47)] {
        let start = utc(year, 1, 1, 0, 0);
        let end = utc(year + 1, 1, 1, 0, 0);
        assert_eq!(
            calendar.events_between(start, end).count(),
            expected,
            "year {year}"
        );
    }
}

#[test]
fn events_between_is_half_open_and_sorted() {
    let calendar = bea();
    let first = utc(2025, 1, 7, 13, 30);
    let second = utc(2025, 1, 30, 13, 30);

    assert_eq!(calendar.events_between(first, first).count(), 0);
    let one: Vec<_> = calendar.events_between(first, second).collect();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].scheduled_at, first);

    let all: Vec<_> = calendar
        .events_between(utc(2025, 1, 1, 0, 0), utc(2028, 1, 1, 0, 0))
        .collect();
    assert_eq!(all.len(), 169);
    assert!(
        all.windows(2)
            .all(|pair| pair[0].scheduled_at <= pair[1].scheduled_at),
        "events are in non-decreasing time order"
    );

    let tie: Vec<&str> = all
        .iter()
        .filter(|row| row.scheduled_at == utc(2026, 12, 23, 13, 30))
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(tie.len(), 2, "two BEA rows share the instant");
    assert!(tie[0] < tie[1], "ties are ordered by id");
}

#[test]
fn next_event_is_inclusive_and_stops_at_the_end() {
    let calendar = bea();
    let first = utc(2025, 1, 7, 13, 30);
    assert_eq!(
        calendar.next_event(first).map(|row| row.id.as_str()),
        Some("BEA-0fa03438-49ca-472e-a96c-02e3c21ad4b7")
    );

    let just_before = first
        .checked_sub(SignedDuration::from_secs(1))
        .expect("instant stays representable");
    assert_eq!(
        calendar.next_event(just_before).map(|row| row.scheduled_at),
        Some(first)
    );

    let last = utc(2027, 12, 22, 13, 30);
    assert_eq!(
        calendar.next_event(last).map(|row| row.scheduled_at),
        Some(last)
    );
    let after = last
        .checked_add(SignedDuration::from_secs(1))
        .expect("instant stays representable");
    assert!(calendar.next_event(after).is_none());
}

#[test]
fn bea_impact_mapping_is_exact_token_based() {
    let calendar = bea();
    let high = calendar
        .iter()
        .filter(|row| row.impact == MacroImpact::High)
        .count();
    let medium = calendar
        .iter()
        .filter(|row| row.impact == MacroImpact::Medium)
        .count();
    let low = calendar
        .iter()
        .filter(|row| row.impact == MacroImpact::Low)
        .count();
    assert_eq!((high, medium, low), (0, 70, 99));

    let state_gdp = calendar
        .iter()
        .find(|row| row.title.starts_with("Gross Domestic Product by State"))
        .expect("state GDP rows exist");
    assert_eq!(
        state_gdp.impact,
        MacroImpact::Low,
        "the national GDP token is exact, not a prefix of a state series"
    );

    let pce = calendar
        .iter()
        .find(|row| row.title.starts_with("Personal Income and Outlays"))
        .expect("PCE rows exist");
    assert_eq!(pce.impact, MacroImpact::Medium);
}

#[test]
fn bea_utc_instants_cross_dst() {
    let calendar = bea();
    let summer = calendar
        .get("BEA-edbcdeb7-f31c-4b94-859e-7ed6055e8bfb")
        .expect("the July 2026 row is present");
    assert_eq!(
        summer.scheduled_at,
        utc(2026, 7, 7, 12, 30),
        "08:30 EDT is 12:30Z"
    );

    let winter = calendar
        .get("BEA-fcb9a791-4080-4f4b-87cf-b5f189e6d1a2")
        .expect("the December 2026 row is present");
    assert_eq!(
        winter.scheduled_at,
        utc(2026, 12, 8, 13, 30),
        "08:30 EST is 13:30Z"
    );
}

#[test]
fn bls_shape_fixture_converts_us_eastern_across_dst() {
    let calendar = bls_shape();
    assert_eq!(calendar.len(), 4);

    let winter = calendar
        .get("BLS-bls-shape-0001")
        .expect("the January 2027 row is present");
    assert_eq!(winter.scheduled_at, utc(2027, 1, 13, 13, 30));

    let summer = calendar
        .get("BLS-bls-shape-0002")
        .expect("the July 2027 row is present");
    assert_eq!(summer.scheduled_at, utc(2027, 7, 2, 12, 30));

    let late = calendar
        .get("BLS-bls-shape-0004")
        .expect("the November 2027 row is present");
    assert_eq!(late.scheduled_at, utc(2027, 11, 10, 13, 30));
}

#[test]
fn bls_shape_fixture_classifies_cpi_and_nfp_as_high() {
    let calendar = bls_shape();
    let cpi = calendar
        .get("BLS-bls-shape-0001")
        .expect("the CPI row is present");
    assert_eq!(cpi.title, "Consumer Price Index, December 2026");
    assert_eq!(cpi.impact, MacroImpact::High);
    assert_eq!(cpi.country, Country::Us);
    assert_eq!(cpi.source, MacroSource::Bls);
    assert_eq!(
        cpi.notes.as_deref(),
        Some("Reference month December 2026. Synthetic fixture row, not a publisher date.")
    );

    let nfp = calendar
        .get("BLS-bls-shape-0002")
        .expect("the Employment Situation row is present");
    assert_eq!(nfp.impact, MacroImpact::High);

    let ppi = calendar
        .get("BLS-bls-shape-0003")
        .expect("the Producer Price Index row is present");
    assert_eq!(ppi.impact, MacroImpact::Low);
    assert_eq!(
        ppi.notes.as_deref(),
        Some("Reference month June 2027. Synthetic fixture row.")
    );
}

#[test]
fn import_rejects_sources_without_an_ics_feed() {
    for source in [
        MacroSource::Fomc,
        MacroSource::Ecb,
        MacroSource::Boe,
        MacroSource::Manual,
    ] {
        let error = import_ics_str("BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n", source)
            .expect_err("the source has no ICS feed");
        assert!(
            matches!(error, MacroCalendarError::UnsupportedIcsSource { .. }),
            "{source} must be rejected, got {error:?}"
        );
    }
}

#[test]
fn malformed_ics_is_rejected() {
    let cases = [
        (
            "no colon",
            ics("BEGIN:VEVENT\r\nUID:x\r\nSUMMARY:y\r\nDTSTART 20260101T000000Z\r\nEND:VEVENT"),
        ),
        (
            "bad dtstart",
            event_ics("UID:x\r\nSUMMARY:y\r\nDTSTART:2026-01-01T00:00:00Z"),
        ),
        (
            "all-day value",
            event_ics("UID:x\r\nSUMMARY:y\r\nDTSTART;VALUE=DATE:20260101"),
        ),
        (
            "floating local time",
            event_ics("UID:x\r\nSUMMARY:y\r\nDTSTART:20260101T000000"),
        ),
        (
            "tzid and z together",
            event_ics("UID:x\r\nSUMMARY:y\r\nDTSTART;TZID=US-Eastern:20260101T000000Z"),
        ),
        (
            "duplicate summary",
            event_ics("UID:x\r\nSUMMARY:y\r\nSUMMARY:z\r\nDTSTART:20260101T000000Z"),
        ),
        (
            "duplicate dtstart",
            event_ics("UID:x\r\nSUMMARY:y\r\nDTSTART:20260101T000000Z\r\nDTSTART:20260102T000000Z"),
        ),
        (
            "unterminated vevent",
            ics("BEGIN:VEVENT\r\nUID:x\r\nSUMMARY:y\r\nDTSTART:20260101T000000Z"),
        ),
        (
            "nested vevent",
            ics(
                "BEGIN:VEVENT\r\nUID:x\r\nSUMMARY:y\r\nDTSTART:20260101T000000Z\r\nBEGIN:VEVENT\r\nEND:VEVENT\r\nEND:VEVENT",
            ),
        ),
    ];

    for (name, text) in cases {
        let error = import_ics_str(&text, MacroSource::Bls).expect_err(name);
        assert!(
            matches!(error, MacroCalendarError::MalformedIcs { .. }),
            "{name}: expected MalformedIcs, got {error:?}"
        );
    }
}

#[test]
fn ics_requires_uid_summary_and_dtstart() {
    let cases = [
        ("UID", "SUMMARY:y\r\nDTSTART:20260101T000000Z"),
        ("SUMMARY", "UID:x\r\nDTSTART:20260101T000000Z"),
        ("DTSTART", "UID:x\r\nSUMMARY:y"),
    ];

    for (property, body) in cases {
        let error = import_ics_str(&event_ics(body), MacroSource::Bls)
            .expect_err("a required property is missing");
        assert!(
            matches!(
                error,
                MacroCalendarError::MissingProperty {
                    property: found,
                    ..
                } if found == property
            ),
            "{property}: expected MissingProperty, got {error:?}"
        );
    }
}

#[test]
fn unknown_tzid_is_rejected() {
    let text = event_ics("UID:x\r\nSUMMARY:y\r\nDTSTART;TZID=Mars/Olympus:20260101T000000");
    let error = import_ics_str(&text, MacroSource::Bls).expect_err("the zone does not exist");
    match error {
        MacroCalendarError::UnknownTimeZone { zone } => assert_eq!(zone, "Mars/Olympus"),
        other => panic!("expected UnknownTimeZone, got {other:?}"),
    }
}

#[test]
fn empty_calendar_is_inert() {
    let calendar = MacroCalendar::default();
    assert!(calendar.is_empty());
    assert_eq!(calendar.len(), 0);
    assert_eq!(
        calendar
            .events_between(utc(2026, 1, 1, 0, 0), utc(2027, 1, 1, 0, 0))
            .count(),
        0
    );
    assert!(calendar.next_event(utc(2026, 1, 1, 0, 0)).is_none());
    assert!(
        blackout_windows(
            &calendar,
            SignedDuration::from_secs(3_600),
            SignedDuration::from_secs(3_600)
        )
        .is_empty()
    );
    assert_eq!(calendar.merge(&MacroCalendar::default()), calendar);
}

#[test]
fn duplicate_ids_keep_the_last_row() {
    let first = event("TEST-001", MacroImpact::Low, utc(2026, 1, 1, 12, 0));
    let second = MacroEvent::new(
        "TEST-001",
        "Replacement (test only)",
        Country::Gb,
        MacroImpact::High,
        utc(2026, 1, 2, 12, 0),
        MacroSource::Manual,
    )
    .expect("the replacement event is valid");

    let calendar = MacroCalendar::from_events([first, second]);
    assert_eq!(calendar.len(), 1);
    let row = calendar.get("TEST-001").expect("the id survives");
    assert_eq!(row.title, "Replacement (test only)");
    assert_eq!(row.country, Country::Gb);
    assert_eq!(row.scheduled_at, utc(2026, 1, 2, 12, 0));
}

#[test]
fn override_replaces_an_official_event() {
    let official = bls_shape();
    let overrides = load_overrides_str(REPLACE_DOC).expect("the override parses");
    let merged = official.merge(&overrides);

    assert_eq!(merged.len(), official.len(), "replace keeps one row");
    let row = merged
        .get("BLS-bls-shape-0001")
        .expect("the replaced row is present");
    assert_eq!(row.title, "Consumer Price Index (moved)");
    assert_eq!(row.scheduled_at, utc(2027, 1, 14, 13, 30));
    assert_eq!(row.source, MacroSource::Manual);
    assert_eq!(row.impact, MacroImpact::High);
    assert_eq!(
        row.notes.as_deref(),
        Some("Synthetic correction for a test; not a calendar claim.")
    );
    assert!(merged.get("BLS-bls-shape-0002").is_some());
}

#[test]
fn override_with_a_new_id_is_added() {
    let overrides = load_overrides_str(ADD_DOC).expect("the override parses");
    let merged = bls_shape().merge(&overrides);

    assert_eq!(merged.len(), 5);
    let row = merged
        .get("TEST-ADD-2027-02")
        .expect("the added row is present");
    assert_eq!(row.country, Country::Gb);
    assert_eq!(row.impact, MacroImpact::Low);
    assert_eq!(row.source, MacroSource::Manual);

    let ids: Vec<&str> = merged
        .events_between(utc(2027, 1, 1, 0, 0), utc(2027, 3, 1, 0, 0))
        .map(|event| event.id.as_str())
        .collect();
    assert_eq!(ids, ["BLS-bls-shape-0001", "TEST-ADD-2027-02"]);
}

#[test]
fn override_template_is_empty_and_parses() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("calendar_overrides.toml");
    let overrides = load_overrides_file(path.as_path()).expect("the checked-in template parses");
    assert!(overrides.is_empty());
}

#[test]
fn duplicate_override_ids_are_rejected() {
    let second = r#"
[[event]]
id = "BLS-bls-shape-0001"
title = "Second row (test only)"
country = "US"
impact = "LOW"
scheduled_at = "2027-01-15T13:30:00Z"
source = "MANUAL"
"#;
    let text = format!("{REPLACE_DOC}\n{second}");
    match load_overrides_str(&text).expect_err("duplicate ids are invalid") {
        MacroCalendarError::DuplicateOverrideId { id } => assert_eq!(id, "BLS-bls-shape-0001"),
        other => panic!("expected DuplicateOverrideId, got {other:?}"),
    }
}

#[test]
fn invalid_override_values_are_rejected() {
    let unknown_impact = REPLACE_DOC.replace("impact = \"HIGH\"", "impact = \"CRITICAL\"");
    assert!(matches!(
        load_overrides_str(&unknown_impact).expect_err("unknown impact"),
        MacroCalendarError::OverridesToml { .. }
    ));

    let unknown_source = REPLACE_DOC.replace("source = \"MANUAL\"", "source = \"FED\"");
    assert!(matches!(
        load_overrides_str(&unknown_source).expect_err("unknown source"),
        MacroCalendarError::OverridesToml { .. }
    ));

    let unknown_country = REPLACE_DOC.replace("country = \"US\"", "country = \"JP\"");
    assert!(matches!(
        load_overrides_str(&unknown_country).expect_err("unknown country"),
        MacroCalendarError::OverridesToml { .. }
    ));

    let unknown_key = format!("{REPLACE_DOC}severity = \"HIGH\"\n");
    assert!(matches!(
        load_overrides_str(&unknown_key).expect_err("unknown key"),
        MacroCalendarError::OverridesToml { .. }
    ));

    let missing_title = REPLACE_DOC.replace("title = \"Consumer Price Index (moved)\"\n", "");
    assert!(matches!(
        load_overrides_str(&missing_title).expect_err("missing title"),
        MacroCalendarError::OverridesToml { .. }
    ));

    let bad_id = REPLACE_DOC.replace("BLS-bls-shape-0001", "TEST OVR");
    assert!(matches!(
        load_overrides_str(&bad_id).expect_err("id with a space"),
        MacroCalendarError::InvalidEvent { .. }
    ));
}

#[test]
fn invalid_override_schema_and_timestamps_are_rejected() {
    let version = REPLACE_DOC.replace("schema_version = 1", "schema_version = 2");
    match load_overrides_str(&version).expect_err("unknown schema version") {
        MacroCalendarError::UnsupportedSchemaVersion { version } => assert_eq!(version, 2),
        other => panic!("expected UnsupportedSchemaVersion, got {other:?}"),
    }

    let missing_version = REPLACE_DOC.replace("schema_version = 1\n", "");
    assert!(matches!(
        load_overrides_str(&missing_version).expect_err("missing schema version"),
        MacroCalendarError::OverridesToml { .. }
    ));

    for (name, stamp) in [
        ("offset", "2027-01-13T13:30:00+01:00"),
        ("no z", "2027-01-13T13:30:00"),
        ("bad date", "2027-13-13T13:30:00Z"),
    ] {
        let text = REPLACE_DOC.replace("2027-01-14T13:30:00Z", stamp);
        match load_overrides_str(&text).expect_err(name) {
            MacroCalendarError::InvalidTimestamp { id, .. } => {
                assert_eq!(id, "BLS-bls-shape-0001");
            }
            other => panic!("{name}: expected InvalidTimestamp, got {other:?}"),
        }
    }
}

#[test]
fn blackout_windows_cover_high_impact_events_only() {
    let calendar = MacroCalendar::from_events([
        event("TEST-HIGH-1", MacroImpact::High, utc(2026, 1, 5, 12, 30)),
        event("TEST-MEDIUM", MacroImpact::Medium, utc(2026, 1, 5, 12, 30)),
        event("TEST-LOW", MacroImpact::Low, utc(2026, 1, 5, 12, 30)),
        event("TEST-HIGH-2", MacroImpact::High, utc(2026, 1, 5, 14, 0)),
    ]);

    let windows = blackout_windows(
        &calendar,
        SignedDuration::from_secs(1_800),
        SignedDuration::from_secs(1_800),
    );
    assert_eq!(windows.len(), 2);
    assert_eq!(
        windows[0],
        BlackoutWindow::new(utc(2026, 1, 5, 12, 0), utc(2026, 1, 5, 13, 0))
    );
    assert_eq!(
        windows[1],
        BlackoutWindow::new(utc(2026, 1, 5, 13, 30), utc(2026, 1, 5, 14, 30))
    );
}

#[test]
fn blackout_windows_merge_overlaps_and_touching_windows() {
    let calendar = MacroCalendar::from_events([
        event("TEST-A", MacroImpact::High, utc(2026, 1, 5, 12, 0)),
        event("TEST-B", MacroImpact::High, utc(2026, 1, 5, 13, 0)),
    ]);

    let overlapping = blackout_windows(
        &calendar,
        SignedDuration::from_secs(3_600),
        SignedDuration::from_secs(3_600),
    );
    assert_eq!(
        overlapping,
        [BlackoutWindow::new(
            utc(2026, 1, 5, 11, 0),
            utc(2026, 1, 5, 14, 0)
        )]
    );

    let touching = blackout_windows(
        &calendar,
        SignedDuration::from_secs(1_800),
        SignedDuration::from_secs(1_800),
    );
    assert_eq!(
        touching,
        [BlackoutWindow::new(
            utc(2026, 1, 5, 11, 30),
            utc(2026, 1, 5, 13, 30)
        )]
    );
}

#[test]
fn blackout_windows_are_order_independent_and_half_open() {
    let early = event("TEST-B", MacroImpact::High, utc(2026, 1, 5, 12, 0));
    let late = event("TEST-A", MacroImpact::High, utc(2026, 1, 5, 13, 0));
    let forward = MacroCalendar::from_events([early.clone(), late.clone()]);
    let backward = MacroCalendar::from_events([late, early]);

    let before = SignedDuration::from_secs(1_800);
    let after = SignedDuration::from_secs(1_800);
    assert_eq!(
        blackout_windows(&forward, before, after),
        blackout_windows(&backward, before, after)
    );

    let window = BlackoutWindow::new(utc(2026, 1, 5, 11, 30), utc(2026, 1, 5, 12, 30));
    assert!(window.contains(utc(2026, 1, 5, 11, 30)));
    assert!(window.contains(utc(2026, 1, 5, 12, 29)));
    assert!(!window.contains(utc(2026, 1, 5, 12, 30)));
    assert_eq!(window.duration(), SignedDuration::from_secs(3_600));
}

#[test]
fn missing_ics_file_reports_a_path_and_never_uses_the_network() {
    let path = fixtures().join("does_not_exist.ics");
    match import_ics_file(path.as_path(), MacroSource::Bea).expect_err("the file is absent") {
        MacroCalendarError::Io { path: reported, .. } => assert_eq!(reported, path),
        other => panic!("expected Io, got {other:?}"),
    }
}

#[test]
fn override_accepts_every_documented_enum_value() {
    let mut text = String::from("schema_version = 1\n");
    for (index, (source, country, impact)) in [
        ("BLS", "US", "HIGH"),
        ("BEA", "US", "MEDIUM"),
        ("FOMC", "US", "HIGH"),
        ("ECB", "EU", "HIGH"),
        ("BOE", "GB", "HIGH"),
        ("MANUAL", "GB", "LOW"),
    ]
    .iter()
    .enumerate()
    {
        text.push_str("[[event]]\n");
        write!(
            text,
            "id = \"TEST-ENUM-{index}\"\ntitle = \"Synthetic enum row (test only)\"\ncountry = \"{country}\"\nimpact = \"{impact}\"\nscheduled_at = \"2027-02-01T09:00:00Z\"\nsource = \"{source}\"\n"
        )
        .expect("writing to a String cannot fail");
    }

    let calendar = load_overrides_str(&text).expect("every documented enum value parses");
    assert_eq!(calendar.len(), 6);
    assert_eq!(
        calendar.get("TEST-ENUM-2").map(|row| row.source),
        Some(MacroSource::Fomc)
    );
    assert_eq!(
        calendar.get("TEST-ENUM-3").map(|row| row.country),
        Some(Country::Eu)
    );
    assert_eq!(
        calendar.get("TEST-ENUM-4").map(|row| row.country),
        Some(Country::Gb)
    );
    assert_eq!(
        calendar.get("TEST-ENUM-5").map(|row| row.impact),
        Some(MacroImpact::Low)
    );
}

#[test]
fn sources_carry_their_project_codes() {
    assert_eq!(MacroSource::Bls.as_str(), "BLS");
    assert_eq!(MacroSource::Bea.as_str(), "BEA");
    assert_eq!(MacroSource::Fomc.as_str(), "FOMC");
    assert_eq!(MacroSource::Ecb.as_str(), "ECB");
    assert_eq!(MacroSource::Boe.as_str(), "BOE");
    assert_eq!(MacroSource::Manual.as_str(), "MANUAL");
    assert_eq!(MacroSource::Ecb.default_country(), Some(Country::Eu));
    assert_eq!(MacroSource::Boe.default_country(), Some(Country::Gb));
    assert_eq!(MacroSource::Manual.default_country(), None);
}
