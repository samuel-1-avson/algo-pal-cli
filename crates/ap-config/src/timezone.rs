//! IANA time-zone name validation.
//!
//! The trading-day roll in `ap-risk` resolves the configured zone with
//! [`jiff::tz::TimeZone::get`], so validation calls that same function instead
//! of carrying its own copy of the tz name list. A private copy can only drift
//! from the runtime on a jiff upgrade, and the failure mode is the worst kind:
//! a config that validates cleanly and then cannot roll its trading day.
//!
//! Two properties of jiff's lookup are relied on here and worth stating:
//!
//! - the match is case-insensitive, so `america/new_york` resolves;
//! - the database is the platform's (bundled on Windows, the system tzdata on
//!   Unix), so a host without tzdata fails validation at startup rather than at
//!   the first day roll.

use jiff::tz::TimeZone;

/// Whether `name` resolves in the same database the engine will use at runtime.
///
/// `UTC` is always available: jiff maps any case variant of it to its fixed UTC
/// zone whether or not a database is installed.
#[must_use]
pub(crate) fn is_iana_time_zone(name: &str) -> bool {
    TimeZone::get(name).is_ok()
}

#[cfg(test)]
mod tests {
    use super::is_iana_time_zone;

    #[test]
    fn accepts_zones_from_every_region_and_utc() {
        for zone in [
            "UTC",
            "utc",
            "America/New_York",
            "Europe/London",
            "Asia/Tokyo",
            "Australia/Sydney",
            "Etc/UTC",
        ] {
            assert!(is_iana_time_zone(zone), "{zone} should be accepted");
        }
    }

    #[test]
    fn resolves_case_insensitively_because_the_runtime_does() {
        // Not laxness for its own sake: the lookup this check predicts is
        // case-insensitive, so rejecting a differently-cased name here would
        // make the config stricter than the engine that consumes it.
        assert!(is_iana_time_zone("america/new_york"));
    }

    #[test]
    fn rejects_unknown_and_malformed_zones() {
        for zone in [
            "",
            "Mars/Olympus",
            "America/Nowhere",
            " UTC",
            "UTC ",
            "../etc/passwd",
            "UTC+1",
        ] {
            assert!(!is_iana_time_zone(zone), "{zone:?} should be rejected");
        }
    }
}
