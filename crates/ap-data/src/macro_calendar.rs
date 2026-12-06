//! Official macro-event calendar and the manual override path.
//!
//! The Phase 5 risk gate needs to know when a scheduled macro release can move a
//! market. This module supplies that data and nothing else: it makes no risk
//! decision, reads no wall clock, and never touches the network.
//!
//! # Sources
//!
//! | Publisher | Format | How it enters |
//! | --- | --- | --- |
//! | BEA | Official ICS | [`import_ics_file`] / [`import_ics_str`] |
//! | BLS | Official ICS | Locally supplied file only; see below |
//! | FOMC, ECB, `BoE` | No ICS published | `calendar_overrides.toml` via [`load_overrides_file`] |
//!
//! The BEA subscription feed
//! (`https://www.bea.gov/news/schedule/ics/online-calendar-subscription.ics`)
//! is public and unauthenticated, and its events carry UTC `DTSTART` values.
//! `bls.gov` returns HTTP 403 to non-browser HTTP clients on this host
//! (blocker H-04), so this module never calls BLS: the operator downloads the
//! BLS ICS through the publisher's subscription link and imports the file.
//! Nothing here performs HTTP, and no test opens a socket.
//!
//! # Time model
//!
//! Every event stores a UTC [`Timestamp`]. A `DTSTART` that ends in `Z` is
//! already UTC. A `DTSTART;TZID=...` value is resolved per date through the
//! IANA database with [`jiff::tz::TimeZone`], never through a fixed offset;
//! `US-Eastern`, the label BLS uses, is mapped to `America/New_York`. A floating
//! local time (no `Z`, no `TZID`) is rejected rather than guessed, and a
//! `VALUE=DATE` all-day value is rejected because it carries no release time.
//!
//! # Identity and precedence
//!
//! An ICS event's id is `<SOURCE>-<UID>`, for example
//! `BEA-0fa03438-49ca-472e-a96c-02e3c21ad4b7`. The publisher's `UID` is stable
//! across refreshes and does not embed the release date, so a moved release
//! keeps its id and an override can still find it.
//!
//! One calendar holds one row per id. `calendar_overrides.toml` is merged with
//! [`MacroCalendar::merge`]: an override whose id matches an ingested row
//! replaces it, and a new id adds a row. The overrides file has no `action`
//! field; replacing, adding and correcting are the same operation.
//!
//! # Impact mapping
//!
//! Classification is an **exact** match on the `SUMMARY` token — the text after
//! ICS unescaping and trimming, cut at its first `", "`. A whole free-text title
//! is never searched, matched case-insensitively or fuzzy-matched.
//!
//! | Source | Exact token | [`MacroImpact`] |
//! | --- | --- | --- |
//! | BLS | `Consumer Price Index` | `High` |
//! | BLS | `Employment Situation` (the NFP release) | `High` |
//! | BEA | `Gross Domestic Product` | `Medium` |
//! | BEA | `GDP (Advance Estimate)` | `Medium` |
//! | BEA | `GDP (Second Estimate)` | `Medium` |
//! | BEA | `GDP (Second Estimate) and Corporate Profits` | `Medium` |
//! | BEA | `GDP (Third Estimate)` | `Medium` |
//! | BEA | `Personal Income and Outlays` (PCE) | `Medium` |
//! | anything else | — | `Low` |
//!
//! `FOMC`, `ECB` and `BoE` are `High` by source. They cannot arrive through an
//! ICS because none of the three publishes one; they enter as overrides with an
//! explicit impact.
//!
//! # Determinism
//!
//! Events are ordered by `(scheduled_at, id)` and deduplicated by id. Nothing in
//! this module reads the clock, so callers pass `now` to
//! [`MacroCalendar::next_event`] and explicit instants to
//! [`MacroCalendar::events_between`] and [`blackout_windows`].

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;

/// The `calendar_overrides.toml` schema version this loader understands.
pub const OVERRIDES_SCHEMA_VERSION: u32 = 1;

/// Maximum accepted length of an event id, in bytes.
const MAX_ID_LEN: usize = 200;

/// Maximum accepted length of an event title, in bytes.
const MAX_TITLE_LEN: usize = 300;

/// BLS `SUMMARY` tokens whose releases are high-impact.
const BLS_HIGH_TOKENS: &[&str] = &["Consumer Price Index", "Employment Situation"];

/// BEA `SUMMARY` tokens whose releases are medium-impact.
const BEA_MEDIUM_TOKENS: &[&str] = &[
    "Gross Domestic Product",
    "GDP (Advance Estimate)",
    "GDP (Second Estimate)",
    "GDP (Second Estimate) and Corporate Profits",
    "GDP (Third Estimate)",
    "Personal Income and Outlays",
];

/// The project's country code for an event's publisher.
///
/// This is a project code, not a strict ISO 3166 claim: `EU` is a reserved
/// grouping used for euro-area releases. The serialized form is `US`, `EU` or
/// `GB`, matching `calendar_overrides.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
#[derive(serde::Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Country {
    /// United States.
    Us,
    /// Euro area.
    Eu,
    /// United Kingdom.
    Gb,
}

impl Country {
    /// The stable code written to `calendar_overrides.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Us => "US",
            Self::Eu => "EU",
            Self::Gb => "GB",
        }
    }
}

impl fmt::Display for Country {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How much attention a scheduled release deserves.
///
/// Only [`MacroImpact::High`] events feed [`blackout_windows`]; the other two
/// levels are descriptive. The serialized form is `HIGH`, `MEDIUM` or `LOW`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
#[derive(serde::Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MacroImpact {
    /// CPI, NFP and central-bank decisions.
    High,
    /// GDP and PCE releases.
    Medium,
    /// Everything else on a publisher's schedule.
    Low,
}

impl MacroImpact {
    /// The stable label used by `calendar_overrides.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "HIGH",
            Self::Medium => "MEDIUM",
            Self::Low => "LOW",
        }
    }
}

impl fmt::Display for MacroImpact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The publisher or authority behind an event.
///
/// The serialized form is `BLS`, `BEA`, `FOMC`, `ECB`, `BOE` or `MANUAL`.
/// `Manual` is the override path for corrections and for sources that publish no
/// machine-readable schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
#[derive(serde::Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MacroSource {
    /// U.S. Bureau of Labor Statistics.
    Bls,
    /// U.S. Bureau of Economic Analysis.
    Bea,
    /// Federal Open Market Committee.
    Fomc,
    /// European Central Bank Governing Council.
    Ecb,
    /// Bank of England Monetary Policy Committee.
    Boe,
    /// A human-verified correction entered through `calendar_overrides.toml`.
    Manual,
}

impl MacroSource {
    /// The stable tag used in event ids and `calendar_overrides.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bls => "BLS",
            Self::Bea => "BEA",
            Self::Fomc => "FOMC",
            Self::Ecb => "ECB",
            Self::Boe => "BOE",
            Self::Manual => "MANUAL",
        }
    }

    /// The country code implied by the publisher.
    ///
    /// [`MacroSource::Manual`] has none: an override names its own country.
    #[must_use]
    pub const fn default_country(self) -> Option<Country> {
        match self {
            Self::Bls | Self::Bea | Self::Fomc => Some(Country::Us),
            Self::Ecb => Some(Country::Eu),
            Self::Boe => Some(Country::Gb),
            Self::Manual => None,
        }
    }

    /// The impact an ICS `SUMMARY` token implies for this publisher.
    fn ics_impact(self, summary: &str) -> MacroImpact {
        let token = summary_token(summary);
        match self {
            Self::Bls if BLS_HIGH_TOKENS.contains(&token) => MacroImpact::High,
            Self::Bea if BEA_MEDIUM_TOKENS.contains(&token) => MacroImpact::Medium,
            Self::Fomc | Self::Ecb | Self::Boe => MacroImpact::High,
            _ => MacroImpact::Low,
        }
    }

    /// Whether this publisher offers an ICS schedule.
    ///
    /// Only BLS and BEA do. The Fed, ECB and `BoE` publish HTML calendars with no
    /// ICS endpoint, so their events enter through `calendar_overrides.toml`.
    const fn has_ics_feed(self) -> bool {
        matches!(self, Self::Bls | Self::Bea)
    }
}

impl fmt::Display for MacroSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One scheduled macro release.
///
/// Fields are public because this is a data record; construct it with
/// [`MacroEvent::new`] so the id and title invariants hold. The title is the
/// publisher's own wording, not a rewritten label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroEvent {
    /// Stable id: `<SOURCE>-<UID>` for an ingested row, or an operator id.
    pub id: String,
    /// The publisher's `SUMMARY` text, unescaped and trimmed.
    pub title: String,
    /// Publisher country code.
    pub country: Country,
    /// Impact level used by the blackout helper.
    pub impact: MacroImpact,
    /// Scheduled instant, UTC.
    pub scheduled_at: Timestamp,
    /// Publisher or override authority.
    pub source: MacroSource,
    /// Optional context: the ICS `DESCRIPTION`, or an operator note.
    pub notes: Option<String>,
}

impl MacroEvent {
    /// Builds an event and validates its id and title.
    ///
    /// # Errors
    ///
    /// Returns [`MacroCalendarError::InvalidEvent`] when the id is empty, has
    /// surrounding whitespace, exceeds 200 bytes, or contains a character that
    /// is not printable ASCII (so no whitespace or control character); and when
    /// the title is empty, has surrounding whitespace, exceeds 300 bytes, or
    /// contains a control character.
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        country: Country,
        impact: MacroImpact,
        scheduled_at: Timestamp,
        source: MacroSource,
    ) -> Result<Self, MacroCalendarError> {
        let id = id.into();
        validate_id(&id)?;
        let title = title.into();
        validate_title(&id, &title)?;
        Ok(Self {
            id,
            title,
            country,
            impact,
            scheduled_at,
            source,
            notes: None,
        })
    }

    /// Attaches a note, trimming it and dropping an empty one.
    #[must_use]
    pub fn with_notes(mut self, notes: impl Into<String>) -> Self {
        let notes = notes.into();
        let notes = notes.trim();
        self.notes = if notes.is_empty() {
            None
        } else {
            Some(notes.to_owned())
        };
        self
    }
}

/// A deduplicated, time-ordered collection of [`MacroEvent`]s.
///
/// Construction sorts by `(scheduled_at, id)` and keeps the last row for a
/// repeated id, which is what makes merging an override set over an official set
/// a one-way operation. An empty calendar is valid.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MacroCalendar {
    events: Vec<MacroEvent>,
}

impl MacroCalendar {
    /// Collects `events`, then sorts and deduplicates them by id.
    ///
    /// When two events share an id, the later one in iteration order wins. The
    /// result is ordered by `(scheduled_at, id)`.
    #[must_use]
    pub fn from_events(events: impl IntoIterator<Item = MacroEvent>) -> Self {
        let mut by_id: BTreeMap<String, MacroEvent> = BTreeMap::new();
        for event in events {
            by_id.insert(event.id.clone(), event);
        }
        let mut events: Vec<MacroEvent> = by_id.into_values().collect();
        events.sort_by(|left, right| {
            left.scheduled_at
                .cmp(&right.scheduled_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        Self { events }
    }

    /// Returns a new calendar with `other` applied over `self`.
    ///
    /// Rows from `other` replace rows with the same id and add rows with a new
    /// id; untouched rows survive. `self` and `other` are not modified.
    #[must_use]
    pub fn merge(&self, other: &Self) -> Self {
        Self::from_events(
            self.events
                .iter()
                .cloned()
                .chain(other.events.iter().cloned()),
        )
    }

    /// The events in the half-open interval `[start, end)`, in time order.
    ///
    /// An empty or reversed range yields nothing. Two events at the same instant
    /// appear in id order.
    pub fn events_between(
        &self,
        start: Timestamp,
        end: Timestamp,
    ) -> impl Iterator<Item = &MacroEvent> + '_ {
        self.events
            .iter()
            .filter(move |event| (start..end).contains(&event.scheduled_at))
    }

    /// The first event at or after `now`, or `None` when the calendar ends first.
    #[must_use]
    pub fn next_event(&self, now: Timestamp) -> Option<&MacroEvent> {
        self.events.iter().find(|event| event.scheduled_at >= now)
    }

    /// The event with `id`, if present.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&MacroEvent> {
        self.events.iter().find(|event| event.id == id)
    }

    /// All events in time order.
    pub fn iter(&self) -> impl Iterator<Item = &MacroEvent> + '_ {
        self.events.iter()
    }

    /// The number of rows.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether the calendar has no rows.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

impl<'a> IntoIterator for &'a MacroCalendar {
    type Item = &'a MacroEvent;
    type IntoIter = std::slice::Iter<'a, MacroEvent>;

    fn into_iter(self) -> Self::IntoIter {
        self.events.iter()
    }
}

/// A half-open `[start, end)` interval during which a high-impact release can
/// move a market.
///
/// This is data for the Phase 5 risk gate. It is not a trading decision and no
/// default width is implied by this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlackoutWindow {
    start: Timestamp,
    end: Timestamp,
}

impl BlackoutWindow {
    /// A window covering `[start, end)`.
    #[must_use]
    pub const fn new(start: Timestamp, end: Timestamp) -> Self {
        Self { start, end }
    }

    /// The inclusive start.
    #[must_use]
    pub const fn start(self) -> Timestamp {
        self.start
    }

    /// The exclusive end.
    #[must_use]
    pub const fn end(self) -> Timestamp {
        self.end
    }

    /// Whether `instant` is inside the window.
    #[must_use]
    pub fn contains(self, instant: Timestamp) -> bool {
        self.start <= instant && instant < self.end
    }

    /// The width of the window.
    #[must_use]
    pub fn duration(self) -> SignedDuration {
        self.end.duration_since(self.start)
    }
}

/// Builds the high-impact blackout windows implied by `events`.
///
/// Each [`MacroImpact::High`] event contributes
/// `[scheduled_at - before, scheduled_at + after)`. The windows are sorted by
/// start and merged when they overlap **or touch**, so the result contains the
/// minimal set of disjoint intervals. Medium and low events contribute nothing.
///
/// A window whose start is not before its end is dropped, which is what a
/// negative `before` or `after` can produce. An instant too far from the epoch
/// for [`Timestamp`] arithmetic is skipped rather than clamped; neither case is
/// expected with real schedules.
#[must_use]
pub fn blackout_windows<'a>(
    events: impl IntoIterator<Item = &'a MacroEvent>,
    before: SignedDuration,
    after: SignedDuration,
) -> Vec<BlackoutWindow> {
    let mut windows: Vec<BlackoutWindow> = events
        .into_iter()
        .filter(|event| event.impact == MacroImpact::High)
        .filter_map(|event| {
            let start = event.scheduled_at.checked_sub(before).ok()?;
            let end = event.scheduled_at.checked_add(after).ok()?;
            (start < end).then_some(BlackoutWindow { start, end })
        })
        .collect();
    windows.sort_by(|left, right| {
        left.start
            .cmp(&right.start)
            .then_with(|| left.end.cmp(&right.end))
    });

    let mut merged: Vec<BlackoutWindow> = Vec::with_capacity(windows.len());
    for window in windows {
        match merged.last_mut() {
            Some(last) if window.start <= last.end => {
                if window.end > last.end {
                    last.end = window.end;
                }
            }
            _ => merged.push(window),
        }
    }
    merged
}

/// Errors from ICS import, override loading and event construction.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MacroCalendarError {
    /// The file could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// Path that was requested.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// An ICS property line or component is malformed.
    #[error("malformed ICS at line {line}: {detail}")]
    MalformedIcs {
        /// 1-based line number of the logical (unfolded) line.
        line: usize,
        /// What is wrong.
        detail: String,
    },
    /// A `VEVENT` is missing a required property.
    #[error("ICS event at line {line} has no {property} property")]
    MissingProperty {
        /// 1-based line number the `VEVENT` started on.
        line: usize,
        /// Required property name.
        property: &'static str,
    },
    /// A `TZID` is neither an IANA zone nor a documented alias.
    #[error("unknown time zone {zone:?}; expected an IANA name or a documented TZID alias")]
    UnknownTimeZone {
        /// The `TZID` value as written.
        zone: String,
    },
    /// The source has no ICS schedule.
    #[error("source {publisher} has no ICS schedule")]
    UnsupportedIcsSource {
        /// Rejected source.
        publisher: MacroSource,
    },
    /// An event failed id or title validation.
    #[error("invalid event {id:?}: {reason}")]
    InvalidEvent {
        /// The offending id.
        id: String,
        /// Why it was rejected.
        reason: String,
    },
    /// Two `[[event]]` entries share an id.
    #[error("duplicate override id {id:?}")]
    DuplicateOverrideId {
        /// The repeated id.
        id: String,
    },
    /// The overrides file declares a schema this loader does not know.
    #[error("unsupported overrides schema_version {version} (expected {OVERRIDES_SCHEMA_VERSION})")]
    UnsupportedSchemaVersion {
        /// Version found in the file.
        version: u32,
    },
    /// An override's `scheduled_at` is not an RFC 3339 UTC instant.
    #[error("override {id:?} has an invalid scheduled_at {value:?}: {reason}")]
    InvalidTimestamp {
        /// Id of the override row.
        id: String,
        /// Value as written.
        value: String,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// The overrides file is not valid TOML for the schema.
    #[error("invalid overrides file: {message}")]
    OverridesToml {
        /// Parser message, including the line and column.
        message: String,
    },
}

/// Imports an ICS file from `path` as `source`.
///
/// `source` must be [`MacroSource::Bea`] or [`MacroSource::Bls`]; the other
/// publishers have no ICS feed. The file is read as UTF-8 and parsed without
/// normalizing its contents or contacting the publisher.
///
/// # Errors
///
/// Returns [`MacroCalendarError::Io`] when the file cannot be read, and every
/// error [`import_ics_str`] returns for a malformed document.
pub fn import_ics_file(
    path: impl AsRef<Path>,
    source: MacroSource,
) -> Result<MacroCalendar, MacroCalendarError> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path).map_err(|error| MacroCalendarError::Io {
        path: path.to_path_buf(),
        source: error,
    })?;
    import_ics_str(&text, source)
}

/// Imports ICS text as `source`.
///
/// The parser understands the subset BLS and BEA publish: line folding, a
/// `SUMMARY`, a `UID`, a `DESCRIPTION`, and a `DTSTART` that is either UTC
/// (`...Z`) or carries a `TZID`. Components other than `VEVENT` (for example
/// `VTIMEZONE`) and properties other than the four above are ignored inside the
/// calendar but validated inside a `VEVENT`. Known single-value properties may
/// appear at most once.
///
/// # Errors
///
/// Returns [`MacroCalendarError::UnsupportedIcsSource`] when `source` is not
/// `BEA` or `BLS`; [`MacroCalendarError::MalformedIcs`] for a malformed line,
/// an unsupported `DTSTART` value, a duplicate property, a floating local time,
/// an unterminated `VEVENT` or a nested `VEVENT`; [`MacroCalendarError::MissingProperty`]
/// when `UID`, `SUMMARY` or `DTSTART` is absent;
/// [`MacroCalendarError::UnknownTimeZone`] for an unknown `TZID`; and
/// [`MacroCalendarError::InvalidEvent`] when a parsed id or title fails the
/// event invariants.
pub fn import_ics_str(
    text: &str,
    source: MacroSource,
) -> Result<MacroCalendar, MacroCalendarError> {
    let events = parse_ics(text, source)?;
    Ok(MacroCalendar::from_events(events))
}

/// Loads and validates `calendar_overrides.toml` text.
///
/// The schema is `schema_version = 1` plus zero or more `[[event]]` tables with
/// `id`, `title`, `country`, `impact`, `scheduled_at`, `source` and optional
/// `notes`. Unknown keys, unknown enum values, missing fields, duplicate ids and
/// timestamps that are not RFC 3339 UTC ending in `Z` are rejected.
///
/// # Errors
///
/// Returns [`MacroCalendarError::OverridesToml`] when the text is not valid TOML
/// for the schema, [`MacroCalendarError::UnsupportedSchemaVersion`] for an
/// unknown `schema_version`, [`MacroCalendarError::DuplicateOverrideId`] for a
/// repeated id, [`MacroCalendarError::InvalidTimestamp`] for a non-UTC or
/// unparseable `scheduled_at`, and [`MacroCalendarError::InvalidEvent`] when a
/// row fails the id or title invariants.
pub fn load_overrides_str(text: &str) -> Result<MacroCalendar, MacroCalendarError> {
    let file: OverridesFile =
        toml::from_str(text).map_err(|error| MacroCalendarError::OverridesToml {
            message: error.to_string(),
        })?;
    if file.schema_version != OVERRIDES_SCHEMA_VERSION {
        return Err(MacroCalendarError::UnsupportedSchemaVersion {
            version: file.schema_version,
        });
    }

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut events: Vec<MacroEvent> = Vec::with_capacity(file.event.len());
    for entry in file.event {
        if !seen.insert(entry.id.clone()) {
            return Err(MacroCalendarError::DuplicateOverrideId { id: entry.id });
        }
        let scheduled_at = parse_override_timestamp(&entry.id, &entry.scheduled_at)?;
        let mut event = MacroEvent::new(
            entry.id,
            entry.title,
            entry.country,
            entry.impact,
            scheduled_at,
            entry.source,
        )?;
        if let Some(notes) = entry.notes {
            event = event.with_notes(notes);
        }
        events.push(event);
    }
    Ok(MacroCalendar::from_events(events))
}

/// Loads and validates the overrides file at `path`.
///
/// # Errors
///
/// Returns [`MacroCalendarError::Io`] when the file cannot be read, and every
/// error [`load_overrides_str`] returns for invalid content.
pub fn load_overrides_file(path: impl AsRef<Path>) -> Result<MacroCalendar, MacroCalendarError> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path).map_err(|error| MacroCalendarError::Io {
        path: path.to_path_buf(),
        source: error,
    })?;
    load_overrides_str(&text)
}

/// The top-level `calendar_overrides.toml` document.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OverridesFile {
    schema_version: u32,
    #[serde(default)]
    event: Vec<OverrideEvent>,
}

/// One `[[event]]` table in `calendar_overrides.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideEvent {
    id: String,
    title: String,
    country: Country,
    impact: MacroImpact,
    scheduled_at: String,
    source: MacroSource,
    notes: Option<String>,
}

/// Builds a validated event id rejection.
fn invalid(id: &str, reason: impl Into<String>) -> MacroCalendarError {
    MacroCalendarError::InvalidEvent {
        id: id.to_owned(),
        reason: reason.into(),
    }
}

/// Checks the id invariants shared by ICS rows and overrides.
fn validate_id(id: &str) -> Result<(), MacroCalendarError> {
    if id.is_empty() {
        return Err(invalid(id, "id must not be empty"));
    }
    if id.trim() != id {
        return Err(invalid(
            id,
            "id must not have leading or trailing whitespace",
        ));
    }
    if id.len() > MAX_ID_LEN {
        return Err(invalid(
            id,
            format!("id must be at most {MAX_ID_LEN} bytes"),
        ));
    }
    if !id.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(invalid(
            id,
            "id must contain only printable ASCII without whitespace",
        ));
    }
    Ok(())
}

/// Checks the title invariants shared by ICS rows and overrides.
fn validate_title(id: &str, title: &str) -> Result<(), MacroCalendarError> {
    if title.is_empty() {
        return Err(invalid(id, "title must not be empty"));
    }
    if title.trim() != title {
        return Err(invalid(
            id,
            "title must not have leading or trailing whitespace",
        ));
    }
    if title.len() > MAX_TITLE_LEN {
        return Err(invalid(
            id,
            format!("title must be at most {MAX_TITLE_LEN} bytes"),
        ));
    }
    if title.chars().any(char::is_control) {
        return Err(invalid(id, "title must not contain control characters"));
    }
    Ok(())
}

/// Parses an override timestamp, requiring an uppercase `Z` suffix.
fn parse_override_timestamp(id: &str, value: &str) -> Result<Timestamp, MacroCalendarError> {
    if !value.ends_with('Z') {
        return Err(MacroCalendarError::InvalidTimestamp {
            id: id.to_owned(),
            value: value.to_owned(),
            reason: "must be an RFC 3339 UTC instant ending in Z",
        });
    }
    value
        .parse::<Timestamp>()
        .map_err(|_| MacroCalendarError::InvalidTimestamp {
            id: id.to_owned(),
            value: value.to_owned(),
            reason: "is not a valid RFC 3339 instant",
        })
}

/// One unfolded ICS property line.
#[derive(Debug)]
struct Property {
    name: String,
    params: Vec<(String, String)>,
    value: String,
    line: usize,
}

/// The pieces of a `VEVENT` collected while scanning.
#[derive(Debug)]
struct EventBuilder {
    line: usize,
    uid: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    dtstart: Option<Timestamp>,
}

impl EventBuilder {
    /// Starts a builder at the line the `BEGIN:VEVENT` appeared on.
    const fn new(line: usize) -> Self {
        Self {
            line,
            uid: None,
            summary: None,
            description: None,
            dtstart: None,
        }
    }

    /// Converts the collected properties into a validated event.
    fn finish(self, source: MacroSource) -> Result<MacroEvent, MacroCalendarError> {
        let line = self.line;
        let uid = self.uid.ok_or(MacroCalendarError::MissingProperty {
            line,
            property: "UID",
        })?;
        if uid.is_empty() {
            return Err(MacroCalendarError::MalformedIcs {
                line,
                detail: "UID is empty".to_owned(),
            });
        }
        let summary = self.summary.ok_or(MacroCalendarError::MissingProperty {
            line,
            property: "SUMMARY",
        })?;
        if summary.is_empty() {
            return Err(MacroCalendarError::MalformedIcs {
                line,
                detail: "SUMMARY is empty".to_owned(),
            });
        }
        let scheduled_at = self.dtstart.ok_or(MacroCalendarError::MissingProperty {
            line,
            property: "DTSTART",
        })?;
        let country = source
            .default_country()
            .ok_or(MacroCalendarError::UnsupportedIcsSource { publisher: source })?;
        let impact = source.ics_impact(&summary);
        let id = format!("{}-{uid}", source.as_str());
        let mut event = MacroEvent::new(id, summary, country, impact, scheduled_at, source)?;
        if let Some(description) = self.description {
            event = event.with_notes(description);
        }
        Ok(event)
    }
}

/// Scans an ICS document into events.
fn parse_ics(text: &str, source: MacroSource) -> Result<Vec<MacroEvent>, MacroCalendarError> {
    if !source.has_ics_feed() {
        return Err(MacroCalendarError::UnsupportedIcsSource { publisher: source });
    }
    let text = strip_bom(text);
    let normalized = normalize_newlines(text);
    let logical = unfold(&normalized)?;

    let mut events: Vec<MacroEvent> = Vec::new();
    let mut current: Option<EventBuilder> = None;
    let mut nested: usize = 0;

    for (line_number, line) in logical {
        if line.trim().is_empty() {
            continue;
        }
        let Some((head, value)) = line.split_once(':') else {
            if current.is_some() && nested == 0 {
                return Err(MacroCalendarError::MalformedIcs {
                    line: line_number,
                    detail: "property line has no ':' separator".to_owned(),
                });
            }
            continue;
        };
        let name = head.split(';').next().unwrap_or_default().trim();
        if name.eq_ignore_ascii_case("BEGIN") {
            if value.trim().eq_ignore_ascii_case("VEVENT") {
                if current.is_some() {
                    return Err(MacroCalendarError::MalformedIcs {
                        line: line_number,
                        detail: "nested VEVENT component".to_owned(),
                    });
                }
                current = Some(EventBuilder::new(line_number));
            } else if current.is_some() {
                nested += 1;
            }
            continue;
        }
        if name.eq_ignore_ascii_case("END") {
            if value.trim().eq_ignore_ascii_case("VEVENT") {
                if nested > 0 {
                    nested -= 1;
                } else if let Some(builder) = current.take() {
                    events.push(builder.finish(source)?);
                }
            } else if current.is_some() && nested > 0 {
                nested -= 1;
            }
            continue;
        }

        let Some(builder) = current.as_mut() else {
            continue;
        };
        if nested > 0 {
            continue;
        }
        let property = parse_property(head, value, line_number)?;
        apply_property(builder, property)?;
    }

    if let Some(builder) = current {
        return Err(MacroCalendarError::MalformedIcs {
            line: builder.line,
            detail: "unterminated VEVENT (no END:VEVENT)".to_owned(),
        });
    }
    Ok(events)
}

/// Applies one known `VEVENT` property to the builder.
fn apply_property(
    builder: &mut EventBuilder,
    property: Property,
) -> Result<(), MacroCalendarError> {
    let Property {
        name,
        params,
        value,
        line,
    } = property;
    match name.as_str() {
        "UID" => {
            let uid = unescape_text(&value);
            set_once(&mut builder.uid, uid.trim().to_owned(), line, "UID")?;
        }
        "SUMMARY" => {
            let summary = unescape_text(&value);
            set_once(
                &mut builder.summary,
                summary.trim().to_owned(),
                line,
                "SUMMARY",
            )?;
        }
        "DESCRIPTION" => {
            let description = unescape_text(&value);
            set_once(
                &mut builder.description,
                description.trim().to_owned(),
                line,
                "DESCRIPTION",
            )?;
        }
        "DTSTART" => {
            if builder.dtstart.is_some() {
                return Err(MacroCalendarError::MalformedIcs {
                    line,
                    detail: "duplicate DTSTART property".to_owned(),
                });
            }
            builder.dtstart = Some(parse_dtstart(&value, &params, line)?);
        }
        _ => {}
    }
    Ok(())
}

/// Stores `value` in `slot` unless it was already set.
fn set_once(
    slot: &mut Option<String>,
    value: String,
    line: usize,
    property: &'static str,
) -> Result<(), MacroCalendarError> {
    if slot.is_some() {
        return Err(MacroCalendarError::MalformedIcs {
            line,
            detail: format!("duplicate {property} property"),
        });
    }
    *slot = Some(value);
    Ok(())
}

/// Parses `NAME[;PARAM=VALUE...]` (without the value part) into a property.
fn parse_property(head: &str, value: &str, line: usize) -> Result<Property, MacroCalendarError> {
    let mut segments = head.split(';');
    let raw_name = segments.next().unwrap_or_default().trim();
    if raw_name.is_empty()
        || !raw_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(MacroCalendarError::MalformedIcs {
            line,
            detail: format!("invalid property name {raw_name:?}"),
        });
    }

    let mut params: Vec<(String, String)> = Vec::new();
    for segment in segments {
        let segment = segment.trim();
        let Some((raw_key, raw_value)) = segment.split_once('=') else {
            return Err(MacroCalendarError::MalformedIcs {
                line,
                detail: format!("parameter {segment:?} has no '='"),
            });
        };
        let key = raw_key.trim();
        if key.is_empty()
            || !key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(MacroCalendarError::MalformedIcs {
                line,
                detail: format!("invalid parameter name {key:?}"),
            });
        }
        let mut param_value = raw_value.trim();
        if param_value.len() >= 2 && param_value.starts_with('"') && param_value.ends_with('"') {
            param_value = param_value
                .get(1..param_value.len().saturating_sub(1))
                .unwrap_or(param_value);
        }
        params.push((key.to_ascii_uppercase(), param_value.to_owned()));
    }

    Ok(Property {
        name: raw_name.to_ascii_uppercase(),
        params,
        value: value.to_owned(),
        line,
    })
}

/// Converts a `DTSTART` value and its parameters into a UTC instant.
fn parse_dtstart(
    value: &str,
    params: &[(String, String)],
    line: usize,
) -> Result<Timestamp, MacroCalendarError> {
    let mut tzid: Option<&str> = None;
    for (key, param_value) in params {
        match key.as_str() {
            "VALUE" => {
                if !param_value.eq_ignore_ascii_case("DATE-TIME") {
                    return Err(MacroCalendarError::MalformedIcs {
                        line,
                        detail: format!(
                            "DTSTART VALUE={param_value:?} is not DATE-TIME; an all-day value has no release time"
                        ),
                    });
                }
            }
            "TZID" => tzid = Some(param_value.as_str()),
            _ => {}
        }
    }

    let value = value.trim();
    if let Some(utc) = value.strip_suffix('Z') {
        if tzid.is_some() {
            return Err(MacroCalendarError::MalformedIcs {
                line,
                detail: "DTSTART has both a TZID parameter and a UTC Z suffix".to_owned(),
            });
        }
        return parse_civil(utc, &TimeZone::UTC, line);
    }
    let Some(tzid) = tzid else {
        return Err(MacroCalendarError::MalformedIcs {
            line,
            detail: "DTSTART must end in Z or carry a TZID parameter".to_owned(),
        });
    };
    parse_civil(value, &resolve_zone(tzid)?, line)
}

/// Parses a basic-format local date-time and resolves it in `zone`.
fn parse_civil(value: &str, zone: &TimeZone, line: usize) -> Result<Timestamp, MacroCalendarError> {
    let (year, month, day, hour, minute, second) =
        parse_basic_datetime(value).ok_or_else(|| MacroCalendarError::MalformedIcs {
            line,
            detail: format!("DTSTART {value:?} is not a basic-format YYYYMMDDTHHMMSS value"),
        })?;
    let date = Date::new(year, month, day).map_err(|error| MacroCalendarError::MalformedIcs {
        line,
        detail: format!("invalid date in DTSTART {value:?}: {error}"),
    })?;
    let time =
        Time::new(hour, minute, second, 0).map_err(|error| MacroCalendarError::MalformedIcs {
            line,
            detail: format!("invalid time in DTSTART {value:?}: {error}"),
        })?;
    let datetime = DateTime::from_parts(date, time);
    let zoned = zone
        .to_ambiguous_zoned(datetime)
        .compatible()
        .map_err(|error| MacroCalendarError::MalformedIcs {
            line,
            detail: format!("cannot resolve local time {datetime} in the requested zone: {error}"),
        })?;
    Ok(zoned.timestamp())
}

/// Splits `YYYYMMDDTHHMMSS` into its numeric parts.
fn parse_basic_datetime(value: &str) -> Option<(i16, i8, i8, i8, i8, i8)> {
    let bytes = value.as_bytes();
    if bytes.len() != 15 || bytes.get(8).copied() != Some(b'T') {
        return None;
    }
    let year = digits(bytes.get(0..4)?)?;
    let month = digits(bytes.get(4..6)?)?;
    let day = digits(bytes.get(6..8)?)?;
    let hour = digits(bytes.get(9..11)?)?;
    let minute = digits(bytes.get(11..13)?)?;
    let second = digits(bytes.get(13..15)?)?;
    Some((
        i16::try_from(year).ok()?,
        i8::try_from(month).ok()?,
        i8::try_from(day).ok()?,
        i8::try_from(hour).ok()?,
        i8::try_from(minute).ok()?,
        i8::try_from(second).ok()?,
    ))
}

/// Parses a run of ASCII digits.
fn digits(bytes: &[u8]) -> Option<u32> {
    let mut value = 0_u32;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value
            .checked_mul(10)?
            .checked_add(u32::from(*byte - b'0'))?;
    }
    Some(value)
}

/// Resolves a `TZID` parameter to an IANA zone.
///
/// Only one alias is documented by the research: BLS writes `US-Eastern` for
/// `America/New_York`. Every other value must be a zone name in the database.
fn resolve_zone(tzid: &str) -> Result<TimeZone, MacroCalendarError> {
    let name = match tzid {
        "US-Eastern" => "America/New_York",
        other => other,
    };
    TimeZone::get(name).map_err(|_| MacroCalendarError::UnknownTimeZone {
        zone: tzid.to_owned(),
    })
}

/// Drops a UTF-8 byte-order mark if the publisher wrote one.
fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Normalizes CRLF and lone CR to LF.
fn normalize_newlines(text: &str) -> Cow<'_, str> {
    if text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

/// Joins RFC 5545 folded lines, keeping the first physical line number.
fn unfold(text: &str) -> Result<Vec<(usize, String)>, MacroCalendarError> {
    let mut logical: Vec<(usize, String)> = Vec::new();
    for (index, raw) in text.split('\n').enumerate() {
        let line_number = index + 1;
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = raw.strip_prefix(' ').or_else(|| raw.strip_prefix('\t')) {
            match logical.last_mut() {
                Some((_, previous)) => previous.push_str(rest),
                None => {
                    return Err(MacroCalendarError::MalformedIcs {
                        line: line_number,
                        detail: "continuation line without a preceding property".to_owned(),
                    });
                }
            }
            continue;
        }
        logical.push((line_number, raw.to_owned()));
    }
    Ok(logical)
}

/// Decodes RFC 5545 text escapes.
///
/// `\n` and `\N` become a newline, `\\`, `\,` and `\;` become their literal
/// character, and any other escaped character is emitted without the backslash.
fn unescape_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some('\\') | None => out.push('\\'),
            Some(',') => out.push(','),
            Some(';') => out.push(';'),
            Some(other) => out.push(other),
        }
    }
    out
}

/// The exact classification token of a `SUMMARY`: the text before its first
/// `", "`.
fn summary_token(summary: &str) -> &str {
    summary
        .split_once(", ")
        .map_or(summary, |(token, _)| token)
        .trim()
}
