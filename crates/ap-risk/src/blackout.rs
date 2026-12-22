//! Macro-event blackout status, computed by the caller and passed in.
//!
//! The reference evaluator calls `evaluateBlackoutWindow` itself, reading the
//! wall clock and a generated calendar. `ap-risk` stays pure (D-031), so the
//! caller supplies a [`BlackoutStatus`]: later the engine, from the `ap-data`
//! calendar. This module ports the window arithmetic so callers and tests
//! derive the status exactly as the reference does.
//!
//! # Where the window comes from
//!
//! The reference passes `policy.blackoutMinutesBeforeAfter || 30`: the policy
//! value, or [`DEFAULT_BLACKOUT_WINDOW_MINUTES`] when it is `0`. That value is
//! [`compat_window_minutes`]. It is stored unclamped in
//! [`BlackoutStatus::window_minutes`] and printed as-is in the detail text,
//! while the match itself uses [`half_window_minutes`], the value clamped to
//! `5..=240` minutes. A policy of 300 minutes therefore prints `±300m` but
//! only blocks within 240 minutes of an event.
//!
//! # Calendar filtering
//!
//! The reference calendar (`getScheduledEconomicCalendar`) already drops
//! events scheduled more than two hours before `now` and keeps at most 14
//! events. That filtering belongs to the calendar, not to this window
//! arithmetic: [`BlackoutStatus::from_events`] considers every event it is
//! given.

use ap_core::enums::EventImpact;
use ap_core::types::{EconomicEvent, RiskPolicy};
use jiff::Timestamp;

/// Window used when the policy's `blackout_minutes_before_after` is `0`
/// (the reference's `|| 30`).
pub const DEFAULT_BLACKOUT_WINDOW_MINUTES: u32 = 30;

/// Smallest half-window, in minutes, that a blackout match uses.
pub const MIN_BLACKOUT_HALF_WINDOW_MINUTES: u32 = 5;

/// Largest half-window, in minutes, that a blackout match uses.
pub const MAX_BLACKOUT_HALF_WINDOW_MINUTES: u32 = 240;

/// Milliseconds per minute.
const MILLIS_PER_MINUTE: u64 = 60_000;

/// Whether a high-impact macro release is close enough to block new risk.
///
/// Mirrors the fields of the reference's `BlackoutStatus` that the pre-trade
/// evaluator reads. It is only consulted when the policy enables the blackout
/// window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlackoutStatus {
    /// Whether `now` is within the half-window of a high-impact event.
    pub active: bool,
    /// The unclamped window in minutes, as printed in the detail text
    /// (`±{window_minutes}m`). Normally [`compat_window_minutes`].
    pub window_minutes: u32,
    /// Title of the event that made the status active, if any.
    pub active_event_title: Option<String>,
    /// Why nobody can tell whether an event is near, when the calendar cannot
    /// be read. New risk is then refused as if one were.
    pub unknown: Option<String>,
}

impl BlackoutStatus {
    /// A status with no active event.
    #[must_use]
    pub const fn inactive(window_minutes: u32) -> Self {
        Self {
            active: false,
            window_minutes,
            active_event_title: None,
            unknown: None,
        }
    }

    /// The status without a readable calendar, for the reason `why` (F03).
    #[must_use]
    pub const fn unknown(window_minutes: u32, why: String) -> Self {
        Self {
            active: false,
            window_minutes,
            active_event_title: None,
            unknown: Some(why),
        }
    }

    /// Ports the window arithmetic of
    /// `evaluateBlackoutWindow(true, window_minutes, now)`, not the calendar
    /// that feeds it.
    ///
    /// Only [`EventImpact::High`] events count. An event is active when
    /// `|scheduled_at - now| <= half_window_minutes(window_minutes)`,
    /// inclusive, compared in whole milliseconds like the reference's
    /// `Date.now()`. When several events match, the earliest scheduled one is
    /// reported, as the reference's chronologically sorted `find` does.
    ///
    /// The reference calendar drops events scheduled more than two hours
    /// before `now` and keeps at most 14, which makes the reference's window
    /// asymmetric: a 240-minute policy still ignores an event more than two
    /// hours old. This function applies neither filter, so `events` must
    /// already be filtered the same way. Example: NFP at 13:30Z with a
    /// 240-minute window is active here at 15:30:01Z (120 minutes), while the
    /// reference is inactive because its two-hour cutoff dropped the event.
    #[must_use]
    pub fn from_events<'e, I>(now: Timestamp, window_minutes: u32, events: I) -> Self
    where
        I: IntoIterator<Item = &'e EconomicEvent>,
    {
        let half_window_ms = u64::from(half_window_minutes(window_minutes)) * MILLIS_PER_MINUTE;
        let now_ms = now.as_millisecond();
        let mut active: Option<&EconomicEvent> = None;
        for event in events {
            if event.impact != EventImpact::High {
                continue;
            }
            if now_ms.abs_diff(event.scheduled_at.as_millisecond()) > half_window_ms {
                continue;
            }
            if active.is_none_or(|current| event.scheduled_at < current.scheduled_at) {
                active = Some(event);
            }
        }
        Self {
            active: active.is_some(),
            window_minutes,
            active_event_title: active.map(|event| event.title.clone()),
            unknown: None,
        }
    }

    /// [`BlackoutStatus::from_events`] with the window the reference derives
    /// from `policy` ([`compat_window_minutes`]).
    #[must_use]
    pub fn for_policy<'e, I>(policy: &RiskPolicy, now: Timestamp, events: I) -> Self
    where
        I: IntoIterator<Item = &'e EconomicEvent>,
    {
        Self::from_events(now, compat_window_minutes(policy), events)
    }
}

/// The window the reference passes to its blackout check:
/// `policy.blackoutMinutesBeforeAfter || 30`.
#[must_use]
pub const fn compat_window_minutes(policy: &RiskPolicy) -> u32 {
    if policy.blackout_minutes_before_after == 0 {
        DEFAULT_BLACKOUT_WINDOW_MINUTES
    } else {
        policy.blackout_minutes_before_after
    }
}

/// The half-window a blackout match uses: `window_minutes` clamped to
/// [`MIN_BLACKOUT_HALF_WINDOW_MINUTES`]`..=`[`MAX_BLACKOUT_HALF_WINDOW_MINUTES`]
/// (the reference's `Math.max(5, Math.min(240, windowMinutes))`).
#[must_use]
pub const fn half_window_minutes(window_minutes: u32) -> u32 {
    if window_minutes < MIN_BLACKOUT_HALF_WINDOW_MINUTES {
        MIN_BLACKOUT_HALF_WINDOW_MINUTES
    } else if window_minutes > MAX_BLACKOUT_HALF_WINDOW_MINUTES {
        MAX_BLACKOUT_HALF_WINDOW_MINUTES
    } else {
        window_minutes
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use ap_core::enums::{EconomicCountry, EventImpact};
    use ap_core::types::{EconomicEvent, RiskPolicy};
    use jiff::Timestamp;

    use super::{BlackoutStatus, compat_window_minutes, half_window_minutes};

    const EVENT_MS: i64 = 1_767_360_600_000;

    fn at(millis: i64) -> Timestamp {
        Timestamp::from_millisecond(millis).unwrap()
    }

    fn event(title: &str, impact: EventImpact, millis: i64) -> EconomicEvent {
        EconomicEvent {
            id: title.to_owned(),
            title: title.to_owned(),
            country: EconomicCountry::Us,
            institution: "test".to_owned(),
            impact,
            scheduled_at: at(millis),
            affected_assets: Vec::new(),
            source_url: "https://example.invalid".to_owned(),
        }
    }

    #[test]
    fn window_falls_back_to_thirty_minutes_only_for_zero() {
        let mut policy = RiskPolicy {
            blackout_minutes_before_after: 0,
            ..RiskPolicy::default()
        };
        assert_eq!(compat_window_minutes(&policy), 30);
        policy.blackout_minutes_before_after = 1;
        assert_eq!(compat_window_minutes(&policy), 1);
        policy.blackout_minutes_before_after = 300;
        assert_eq!(compat_window_minutes(&policy), 300);
    }

    #[test]
    fn half_window_is_clamped_to_five_through_two_hundred_forty() {
        assert_eq!(half_window_minutes(0), 5);
        assert_eq!(half_window_minutes(4), 5);
        assert_eq!(half_window_minutes(5), 5);
        assert_eq!(half_window_minutes(30), 30);
        assert_eq!(half_window_minutes(240), 240);
        assert_eq!(half_window_minutes(241), 240);
    }

    #[test]
    fn match_is_inclusive_at_the_half_window_on_both_sides() {
        let events = [event("NFP", EventImpact::High, EVENT_MS)];
        let edge = 30 * 60_000;
        for now in [EVENT_MS - edge, EVENT_MS + edge] {
            let status = BlackoutStatus::from_events(at(now), 30, &events);
            assert!(status.active, "{now} is on the window edge");
            assert_eq!(status.active_event_title.as_deref(), Some("NFP"));
        }
        for now in [EVENT_MS - edge - 1, EVENT_MS + edge + 1] {
            let status = BlackoutStatus::from_events(at(now), 30, &events);
            assert_eq!(status, BlackoutStatus::inactive(30));
        }
    }

    #[test]
    fn clamped_window_keeps_the_unclamped_value_for_display() {
        let events = [event("NFP", EventImpact::High, EVENT_MS)];
        let beyond_clamp = EVENT_MS + 241 * 60_000;
        let status = BlackoutStatus::from_events(at(beyond_clamp), 300, &events);
        assert!(!status.active, "the 300-minute window is clamped to 240");
        assert_eq!(status.window_minutes, 300);
    }

    #[test]
    fn medium_impact_events_never_activate_the_blackout() {
        let events = [event("GDP", EventImpact::Medium, EVENT_MS)];
        let status = BlackoutStatus::from_events(at(EVENT_MS), 240, &events);
        assert!(!status.active);
    }

    #[test]
    fn earliest_matching_event_is_reported() {
        let events = [
            event("later", EventImpact::High, EVENT_MS + 60_000),
            event("earlier", EventImpact::High, EVENT_MS - 60_000),
        ];
        let status = BlackoutStatus::from_events(at(EVENT_MS), 30, &events);
        assert_eq!(status.active_event_title.as_deref(), Some("earlier"));
    }
}
