//! Session calendars: canonical ids, DST-correct half-open windows, and holidays.
//!
//! A [`SessionCalendar`] answers the questions the bar builder, the scheduler and
//! the quality monitor ask: when does a venue open, when does it close, is an
//! instant inside a regular, pre-market or after-hours window, and is a missing
//! bar an outage or an expected closure.
//!
//! # Rules this module enforces
//!
//! - Every boundary is half-open `[open, close)` in **venue-local wall time**,
//!   resolved per date through [`jiff::tz::TimeZone`] and then converted to UTC.
//!   No fixed offset is ever stored, so a tzdb change or a DST rule change needs
//!   no edit here. London is **not** hard-coded as New York + 5: during the weeks
//!   when the US and EU/UK switch on different Sundays the local-time gap is four
//!   hours, and the calendar derives that from the IANA database.
//! - A trading day that crosses midnight is **one** window with a *trade date*
//!   label, never two windows split at midnight. The CME complex trades
//!   `[D-1 17:00, D 16:00)` in `America/Chicago`; the FX week trades
//!   `[D-1 17:05, D 17:00)` in `America/New_York` (Sunday's first session opens
//!   at 17:00, and the daily 17:00–17:05 maintenance follows every close); ICE
//!   Brent opens its week at Sunday 23:00 `Europe/London` and then trades
//!   `[D 01:00, D 23:00)`.
//! - Expected closures are not outages. [`SessionCalendar::data_expectation`]
//!   separates "the calendar closes the venue, so silence is expected" from
//!   "the venue should be trading, so a missing bar is `no_data`".
//! - Holiday and early-close dates are explicit civil dates, never rules such as
//!   "the last Monday in May". A date the research could not verify is absent
//!   and documented rather than guessed.
//!
//! # Coverage
//!
//! | Calendar | Weekly window (venue local) | Holiday table |
//! | --- | --- | --- |
//! | `CRYPTO_24_7` | 00:00–24:00 every day, `UTC` | none |
//! | `FX_24_5` | Sun 17:00 → Fri 17:00 New York, daily 17:00–17:05 maintenance | none |
//! | `US_EQUITIES` | Mon–Fri 09:30–16:00 New York | NYSE 2026–2027 |
//! | `US_EQUITIES_EXTENDED` | 04:00–09:30, 09:30–16:00, 16:00–20:00 New York | NYSE 2026–2027 |
//! | `LSE_EQUITIES` | Mon–Fri 08:00–16:30 London | LSE (see gap below) |
//! | `XETRA_EQUITIES` | Mon–Fri 09:00–17:30 Berlin | Xetra 2027 |
//! | `TSE_EQUITIES` | Mon–Fri 09:00–11:30 and 12:30–15:30 Tokyo | JPX 2026–2027 |
//! | `CME_FUTURES`, `COMEX_FUTURES`, `NYMEX_FUTURES` | Sun 17:00 → Fri 16:00 Chicago, break 16:00–17:00 | none by design |
//! | `ICE_FUTURES` | Sun 23:00 → Fri 23:00 London, trading 01:00–23:00 each day | none |
//! | `CBOE_INDICES` | GTH 02:15–08:15, RTH 08:30–15:15 Chicago | NYSE 2026–2027 |
//!
//! # Known gaps
//!
//! - The LSE and Xetra tables cover 2026–2027 (verified 2026-12-16 against
//!   gov.uk, the LSE *Business days* page and Deutsche Börse's 2026 PDF and
//!   live calendar). Later years must be added before they start.
//! - `CME_FUTURES`, `COMEX_FUTURES` and `NYMEX_FUTURES` deliberately carry no
//!   holiday table. CME finalises holiday hours per product about two weeks in
//!   advance, so freezing them here would encode a guess; the weekly window is
//!   the only invariant.
//! - Product-specific auction phases (the LSE 07:50 call, the TSE 15:25–15:30
//!   closing auction, Xetra's boundary auctions) are exposed as documented
//!   constants and comments, not as tradable windows: the continuous session is
//!   what the bar builder may use.
//! - Half days are encoded only where the research verifies them: the three NYSE
//!   13:00 New York closes and the four LSE 12:30 London closes. Cboe's
//!   13:15 New York equity-option close is not applied to `CBOE_INDICES`,
//!   because the GTH/RTH index hours in §4.1 are the verified data.
//!
//! The source of truth for every date and boundary here is
//! `docs/rust-tui/research/P2-calendars.md` §4 (canonical ids, half-open
//! semantics, DST rules, US and non-US holiday tables, early closes).

use std::fmt;

use ap_core::enums::{MarketSessionState, ProviderId, Timeframe};
use jiff::civil::{Date, Time, Weekday};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

use crate::{DataError, timeframe_millis};

/// Number of minutes in one civil day.
const MINUTES_PER_DAY: i16 = 1_440;

/// How far ahead of and behind an instant the open and close searches look.
///
/// Twenty-one days covers the longest scheduled gap in the shipped calendars:
/// Tokyo's New Year closure (31 December plus 1–3 January plus the weekend) and
/// the United States' Christmas/New Year cluster.
const SEARCH_DAYS: i16 = 21;

/// Canonical session-calendar identifier.
///
/// [`SessionId::as_str`] returns the exact string written in
/// `crates/ap-core/instruments.toml`. The two reserved ids,
/// [`SessionId::UsEquitiesExtended`] and [`SessionId::CmeFutures`], are part of
/// the canonical set even though no instrument in the registry uses them yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum SessionId {
    /// Crypto spot and perpetuals: 24 hours a day, 7 days a week, `UTC`.
    Crypto24x7,
    /// Foreign exchange: Sunday 17:00 to Friday 17:00 `America/New_York`.
    Fx24x5,
    /// United States equity regular session, 09:30–16:00 `America/New_York`.
    UsEquities,
    /// United States equity extended hours, 04:00–20:00 `America/New_York`.
    UsEquitiesExtended,
    /// London Stock Exchange, 08:00–16:30 `Europe/London`.
    LseEquities,
    /// Xetra, 09:00–17:30 `Europe/Berlin`.
    XetraEquities,
    /// Tokyo Stock Exchange, 09:00–11:30 and 12:30–15:30 `Asia/Tokyo`.
    TseEquities,
    /// CME futures complex, Sunday 17:00 to Friday 16:00 `America/Chicago`.
    CmeFutures,
    /// COMEX futures, same weekly window as [`SessionId::CmeFutures`].
    ComexFutures,
    /// NYMEX futures, same weekly window as [`SessionId::CmeFutures`].
    NymexFutures,
    /// ICE Brent, 01:00–23:00 `Europe/London`, Sunday open 23:00.
    IceFutures,
    /// Cboe index values: GTH 02:15–08:15 and RTH 08:30–15:15 `America/Chicago`.
    CboeIndices,
}

impl SessionId {
    /// Every canonical id, in declaration order.
    pub const ALL: [Self; 12] = [
        Self::Crypto24x7,
        Self::Fx24x5,
        Self::UsEquities,
        Self::UsEquitiesExtended,
        Self::LseEquities,
        Self::XetraEquities,
        Self::TseEquities,
        Self::CmeFutures,
        Self::ComexFutures,
        Self::NymexFutures,
        Self::IceFutures,
        Self::CboeIndices,
    ];

    /// The registry label, exactly as written in `instruments.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Crypto24x7 => "CRYPTO_24_7",
            Self::Fx24x5 => "FX_24_5",
            Self::UsEquities => "US_EQUITIES",
            Self::UsEquitiesExtended => "US_EQUITIES_EXTENDED",
            Self::LseEquities => "LSE_EQUITIES",
            Self::XetraEquities => "XETRA_EQUITIES",
            Self::TseEquities => "TSE_EQUITIES",
            Self::CmeFutures => "CME_FUTURES",
            Self::ComexFutures => "COMEX_FUTURES",
            Self::NymexFutures => "NYMEX_FUTURES",
            Self::IceFutures => "ICE_FUTURES",
            Self::CboeIndices => "CBOE_INDICES",
        }
    }

    /// The IANA time zone the venue's wall clock runs in.
    #[must_use]
    pub const fn zone_name(self) -> &'static str {
        match self {
            Self::Crypto24x7 => "UTC",
            Self::Fx24x5 | Self::UsEquities | Self::UsEquitiesExtended => "America/New_York",
            Self::LseEquities | Self::IceFutures => "Europe/London",
            Self::XetraEquities => "Europe/Berlin",
            Self::TseEquities => "Asia/Tokyo",
            Self::CmeFutures | Self::ComexFutures | Self::NymexFutures | Self::CboeIndices => {
                "America/Chicago"
            }
        }
    }

    /// Parses a registry label.
    ///
    /// Matching is exact: no trimming, no case folding, no aliases. A label that
    /// the registry does not contain is a caller error, not a guess.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] naming `session_calendar` when
    /// `label` is not one of [`SessionId::ALL`].
    pub fn from_registry_label(label: &str) -> Result<Self, DataError> {
        Self::ALL
            .into_iter()
            .find(|id| id.as_str() == label)
            .ok_or_else(|| DataError::InvalidRequest {
                field: "session_calendar",
                reason: format!("{label:?} is not a canonical session calendar id"),
            })
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Set of weekdays on which a calendar has a trade date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WeekdayMask(u8);

impl WeekdayMask {
    /// Every day of the week.
    pub const ALL: Self = Self(0b111_1111);

    /// Monday to Friday; the weekend has no trade date.
    pub const WEEKDAYS: Self = Self(0b011_1110);

    /// Whether `weekday` is part of the mask.
    #[must_use]
    pub const fn contains(self, weekday: Weekday) -> bool {
        let bit = 1_u8 << weekday.to_sunday_zero_offset().cast_unsigned();
        self.0 & bit != 0
    }
}

/// Which part of a trading day a window belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum SessionPhase {
    /// The venue's regular session.
    Regular,
    /// A session before the regular one, as in United States pre-market hours.
    PreMarket,
    /// A session after the regular one, as in United States after-hours trading.
    AfterHours,
}

impl SessionPhase {
    /// A short, stable label for diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::PreMarket => "pre-market",
            Self::AfterHours => "after-hours",
        }
    }

    /// The [`MarketSessionState`] a window in this phase reports.
    #[must_use]
    pub const fn state(self) -> MarketSessionState {
        match self {
            Self::Regular => MarketSessionState::Regular,
            Self::PreMarket => MarketSessionState::PreMarket,
            Self::AfterHours => MarketSessionState::AfterHours,
        }
    }
}

/// Why a venue is not trading at an instant.
///
/// Every variant is a *scheduled* closure: the calendar predicted it, so a
/// missing bar is not an outage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum ClosureKind {
    /// A date on the venue's holiday table.
    Holiday,
    /// A weekday the calendar has no trade date for (a weekend, or Friday
    /// evening through Sunday evening for the weekly sessions).
    Weekend,
    /// A closed period on a scheduled trading day, outside every window.
    OutsideSession,
    /// The daily maintenance break inside an overnight session: 17:00–17:05 for
    /// FX, 16:00–17:00 for the CME complex.
    MaintenanceBreak,
    /// After the documented early close of a half day.
    EarlyClose,
}

impl ClosureKind {
    /// A short, stable label for diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Holiday => "holiday",
            Self::Weekend => "weekend",
            Self::OutsideSession => "outside-session",
            Self::MaintenanceBreak => "maintenance-break",
            Self::EarlyClose => "early-close",
        }
    }
}

/// What the quality monitor should expect from a venue at an instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum DataExpectation {
    /// The venue should be trading: a missing bar or tick is `no_data`, which is
    /// a `STALE` or `DISCONNECTED` feed, never an expected gap.
    DataDue,
    /// The calendar closes the venue: silence is expected, not an outage.
    ClosedByCalendar(ClosureKind),
}

impl DataExpectation {
    /// Whether the calendar expects data at this instant.
    #[must_use]
    pub const fn data_is_due(self) -> bool {
        matches!(self, Self::DataDue)
    }
}

/// One local wall-time trading window of a trade date.
///
/// The interval is half-open `[open, close)` in the venue's IANA time zone and is
/// stored as minutes from the trade date's local midnight, so a window may start
/// on the previous civil day (a negative start) or end on the next one
/// (`end_minute > 1440`). Expressing the table this way keeps a trading day that
/// crosses midnight as one entry instead of two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionWindowSpec {
    start_minute: i16,
    end_minute: i16,
    phase: SessionPhase,
}

impl SessionWindowSpec {
    /// A window given as minutes from the trade date's local midnight.
    #[must_use]
    pub const fn minutes(start_minute: i16, end_minute: i16, phase: SessionPhase) -> Self {
        Self {
            start_minute,
            end_minute,
            phase,
        }
    }

    /// A window that opens and closes on the trade date itself.
    #[must_use]
    pub const fn same_day(open: (i8, i8), close: (i8, i8), phase: SessionPhase) -> Self {
        Self {
            start_minute: minute_of_day(open.0, open.1),
            end_minute: minute_of_day(close.0, close.1),
            phase,
        }
    }

    /// A window that opens on the previous civil day and closes on the trade
    /// date, as every overnight session does.
    #[must_use]
    pub const fn overnight(open: (i8, i8), close: (i8, i8), phase: SessionPhase) -> Self {
        Self {
            start_minute: minute_of_day(open.0, open.1) - MINUTES_PER_DAY,
            end_minute: minute_of_day(close.0, close.1),
            phase,
        }
    }

    /// Minutes from the trade date's local midnight at which the window opens.
    #[must_use]
    pub const fn start_minute(self) -> i16 {
        self.start_minute
    }

    /// Minutes from the trade date's local midnight at which the window closes.
    #[must_use]
    pub const fn end_minute(self) -> i16 {
        self.end_minute
    }

    /// The phase the window belongs to.
    #[must_use]
    pub const fn phase(self) -> SessionPhase {
        self.phase
    }

    /// The local time of day at which the window opens.
    #[must_use]
    pub const fn open_time(self) -> Time {
        time_of_day(self.start_minute)
    }

    /// The local time of day at which the window closes.
    #[must_use]
    pub const fn close_time(self) -> Time {
        time_of_day(self.end_minute)
    }
}

/// A trading window resolved onto the UTC timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionWindow {
    trade_date: Date,
    open: Timestamp,
    close: Timestamp,
    phase: SessionPhase,
}

impl SessionWindow {
    /// The trade date the window is labelled with.
    ///
    /// This is the date whose daily bar the window belongs to, which for an
    /// overnight session is the date the window closes on, not the date it opens
    /// on.
    #[must_use]
    pub const fn trade_date(self) -> Date {
        self.trade_date
    }

    /// The instant the window opens, inclusive.
    #[must_use]
    pub const fn open(self) -> Timestamp {
        self.open
    }

    /// The instant the window closes, exclusive.
    #[must_use]
    pub const fn close(self) -> Timestamp {
        self.close
    }

    /// The phase the window belongs to.
    #[must_use]
    pub const fn phase(self) -> SessionPhase {
        self.phase
    }

    /// Whether `instant` is inside the half-open interval `[open, close)`.
    #[must_use]
    pub fn contains(self, instant: Timestamp) -> bool {
        self.open <= instant && instant < self.close
    }

    /// The length of the window on the UTC timeline.
    #[must_use]
    pub fn duration(self) -> SignedDuration {
        self.close.duration_since(self.open)
    }
}

/// A documented half day: the regular session closes at `close` instead of its
/// usual time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EarlyClose {
    date: Date,
    close: Time,
}

impl EarlyClose {
    /// A half day on `date` whose regular session closes at `close`, venue local.
    #[must_use]
    pub const fn new(date: Date, close: Time) -> Self {
        Self { date, close }
    }

    /// The half-day date.
    #[must_use]
    pub const fn date(self) -> Date {
        self.date
    }

    /// The local time the regular session closes at.
    #[must_use]
    pub const fn close(self) -> Time {
        self.close
    }
}

/// Failure modes of [`SessionCalendar::new`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SessionCalendarError {
    /// A compiled-in IANA zone name is not in the time-zone database.
    #[error("session calendar {calendar} names unknown IANA time zone {zone:?}")]
    UnknownZone {
        /// Calendar whose definition carries the bad zone.
        calendar: &'static str,
        /// The zone name as compiled into this module.
        zone: &'static str,
    },
}

/// US exchange holidays observed by the New York Stock Exchange, 2026–2027.
///
/// Good Friday is observed; Columbus Day and Veterans Day are not. Saturdays and
/// Sundays are absent: they are never trading days, so listing them would add
/// nothing. Early closes are in [`NYSE_EARLY_CLOSES`].
pub const NYSE_HOLIDAYS: &[Date] = &[
    Date::constant(2026, 1, 1),   // New Year's Day (Thu)
    Date::constant(2026, 1, 19),  // Martin Luther King, Jr. Day
    Date::constant(2026, 2, 16),  // Washington's Birthday
    Date::constant(2026, 4, 3),   // Good Friday
    Date::constant(2026, 5, 25),  // Memorial Day
    Date::constant(2026, 6, 19),  // Juneteenth (Fri)
    Date::constant(2026, 7, 3),   // Independence Day observed (4 July is a Saturday)
    Date::constant(2026, 9, 7),   // Labor Day
    Date::constant(2026, 11, 26), // Thanksgiving
    Date::constant(2026, 12, 25), // Christmas (Fri)
    Date::constant(2027, 1, 1),   // New Year's Day (Fri)
    Date::constant(2027, 1, 18),  // Martin Luther King, Jr. Day
    Date::constant(2027, 2, 15),  // Washington's Birthday
    Date::constant(2027, 3, 26),  // Good Friday
    Date::constant(2027, 5, 31),  // Memorial Day
    Date::constant(2027, 6, 18),  // Juneteenth observed (19 June is a Saturday)
    Date::constant(2027, 7, 5),   // Independence Day observed (4 July is a Sunday)
    Date::constant(2027, 9, 6),   // Labor Day
    Date::constant(2027, 11, 25), // Thanksgiving
    Date::constant(2027, 12, 24), // Christmas observed (25 December is a Saturday)
];

/// NYSE half days: the regular session closes at 13:00 `America/New_York`.
///
/// 2027-12-24 is a full holiday (Christmas observed), so it has no early close.
pub const NYSE_EARLY_CLOSES: &[EarlyClose] = &[
    EarlyClose::new(Date::constant(2026, 11, 27), Time::constant(13, 0, 0, 0)),
    EarlyClose::new(Date::constant(2026, 12, 24), Time::constant(13, 0, 0, 0)),
    EarlyClose::new(Date::constant(2027, 11, 26), Time::constant(13, 0, 0, 0)),
];

/// Federal Reserve System holidays (Regulation K.8), 2026–2027.
///
/// Kept separate from [`NYSE_HOLIDAYS`] because the two disagree on Columbus Day,
/// Veterans Day and Good Friday. This is the calendar for Fed operations, never a
/// proxy for equities. Nominal Saturday and Sunday dates are omitted; the
/// observed closure is listed instead (2027-07-05 for the Sunday 4 July).
pub const FED_HOLIDAYS: &[Date] = &[
    Date::constant(2026, 1, 1),   // New Year's Day
    Date::constant(2026, 1, 19),  // Martin Luther King, Jr. Day
    Date::constant(2026, 2, 16),  // Washington's Birthday
    Date::constant(2026, 5, 25),  // Memorial Day
    Date::constant(2026, 6, 19),  // Juneteenth
    Date::constant(2026, 9, 7),   // Labor Day
    Date::constant(2026, 10, 12), // Columbus Day
    Date::constant(2026, 11, 11), // Veterans Day
    Date::constant(2026, 11, 26), // Thanksgiving
    Date::constant(2026, 12, 25), // Christmas
    Date::constant(2027, 1, 1),   // New Year's Day
    Date::constant(2027, 1, 18),  // Martin Luther King, Jr. Day
    Date::constant(2027, 2, 15),  // Washington's Birthday
    Date::constant(2027, 5, 31),  // Memorial Day
    Date::constant(2027, 6, 18),  // Juneteenth observed
    Date::constant(2027, 7, 5),   // Independence Day observed (4 July is a Sunday)
    Date::constant(2027, 9, 6),   // Labor Day
    Date::constant(2027, 10, 11), // Columbus Day
    Date::constant(2027, 11, 11), // Veterans Day
    Date::constant(2027, 11, 25), // Thanksgiving
];

/// London Stock Exchange holidays, 2026–2027.
///
/// LSE recognises the England & Wales bank holidays (its *Business days* page);
/// the 2026 dates are the gov.uk England & Wales list, and the year end and
/// 2027 match the LSE table. 1 May is not a closure in London: the early May
/// bank holiday is the first Monday.
pub const LSE_HOLIDAYS: &[Date] = &[
    Date::constant(2026, 1, 1),
    Date::constant(2026, 4, 3),
    Date::constant(2026, 4, 6),
    Date::constant(2026, 5, 4),
    Date::constant(2026, 5, 25),
    Date::constant(2026, 8, 31),
    Date::constant(2026, 12, 25),
    Date::constant(2026, 12, 28),
    Date::constant(2027, 1, 1),
    Date::constant(2027, 3, 26),
    Date::constant(2027, 3, 29),
    Date::constant(2027, 5, 3),
    Date::constant(2027, 5, 31),
    Date::constant(2027, 8, 30),
    Date::constant(2027, 12, 27),
    Date::constant(2027, 12, 28),
];

/// LSE half days: the closing process runs from 12:30 `Europe/London`.
pub const LSE_EARLY_CLOSES: &[EarlyClose] = &[
    EarlyClose::new(Date::constant(2026, 12, 24), Time::constant(12, 30, 0, 0)),
    EarlyClose::new(Date::constant(2026, 12, 31), Time::constant(12, 30, 0, 0)),
    EarlyClose::new(Date::constant(2027, 12, 24), Time::constant(12, 30, 0, 0)),
    EarlyClose::new(Date::constant(2027, 12, 31), Time::constant(12, 30, 0, 0)),
];

/// Xetra non-trading days, 2026–2027.
///
/// 2026 is from Deutsche Börse's *Trading calendar 2026* PDF ("with the
/// exception of 1 January, 3 April, 6 April, 1 May, 24 December, 25 December and
/// 31 December"); 2027 is from the live trading-calendar page.
/// Ascension Day, Whit Monday and Corpus Christi are *trading* days at Xetra with
/// an early end to late trading (20:00 CEST), which is outside the 09:00–17:30
/// window encoded here, so they need no entry.
pub const XETRA_HOLIDAYS: &[Date] = &[
    Date::constant(2026, 1, 1),
    Date::constant(2026, 4, 3),
    Date::constant(2026, 4, 6),
    Date::constant(2026, 5, 1),
    Date::constant(2026, 12, 24),
    Date::constant(2026, 12, 25),
    Date::constant(2026, 12, 31),
    Date::constant(2027, 1, 1),
    Date::constant(2027, 3, 26),
    Date::constant(2027, 3, 29),
    Date::constant(2027, 5, 1),
    Date::constant(2027, 12, 24),
    Date::constant(2027, 12, 25),
    Date::constant(2027, 12, 26),
    Date::constant(2027, 12, 31),
];

/// Tokyo Stock Exchange non-trading days, 2026–2027, as published by JPX.
///
/// Beyond these dates the exchange also closes every Saturday, Sunday and
/// national holiday; the weekend part comes from the weekday mask, and no
/// national holiday outside this list is inferred.
pub const TSE_HOLIDAYS: &[Date] = &[
    Date::constant(2026, 1, 1),
    Date::constant(2026, 1, 2),
    Date::constant(2026, 1, 3),
    Date::constant(2026, 1, 12),
    Date::constant(2026, 2, 11),
    Date::constant(2026, 2, 23),
    Date::constant(2026, 3, 20),
    Date::constant(2026, 4, 29),
    Date::constant(2026, 5, 4),
    Date::constant(2026, 5, 5),
    Date::constant(2026, 5, 6),
    Date::constant(2026, 7, 20),
    Date::constant(2026, 8, 11),
    Date::constant(2026, 9, 21),
    Date::constant(2026, 9, 22),
    Date::constant(2026, 9, 23),
    Date::constant(2026, 10, 12),
    Date::constant(2026, 11, 3),
    Date::constant(2026, 11, 23),
    Date::constant(2026, 12, 31),
    Date::constant(2027, 1, 1),
    Date::constant(2027, 1, 2),
    Date::constant(2027, 1, 3),
    Date::constant(2027, 1, 11),
    Date::constant(2027, 2, 11),
    Date::constant(2027, 2, 23),
    Date::constant(2027, 3, 22),
    Date::constant(2027, 4, 29),
    Date::constant(2027, 5, 3),
    Date::constant(2027, 5, 4),
    Date::constant(2027, 5, 5),
    Date::constant(2027, 7, 19),
    Date::constant(2027, 8, 11),
    Date::constant(2027, 9, 20),
    Date::constant(2027, 9, 23),
    Date::constant(2027, 10, 11),
    Date::constant(2027, 11, 3),
    Date::constant(2027, 11, 23),
    Date::constant(2027, 12, 31),
];

/// The LSE opening auction call, `Europe/London`.
///
/// Documented for the adapter: the tradable continuous session encoded in
/// [`SessionId::LseEquities`] starts at 08:00, after this call.
pub const LSE_AUCTION_CALL: Time = Time::constant(7, 50, 0, 0);

/// ICE Brent's Sunday pre-open, `Europe/London`.
pub const ICE_SUNDAY_PRE_OPEN: Time = Time::constant(22, 0, 0, 0);

/// ICE Brent's Sunday open, `Europe/London`: the start of the trading week.
pub const ICE_SUNDAY_OPEN: Time = Time::constant(23, 0, 0, 0);

/// Whether `date` is a New York Stock Exchange holiday in the 2026–2027 table.
#[must_use]
pub fn is_nyse_holiday(date: Date) -> bool {
    NYSE_HOLIDAYS.contains(&date)
}

/// Whether `date` is a Federal Reserve holiday in the 2026–2027 table.
///
/// This is not an equity calendar: the Fed observes Columbus Day and Veterans
/// Day but not Good Friday, while the NYSE does the opposite.
#[must_use]
pub fn is_fed_holiday(date: Date) -> bool {
    FED_HOLIDAYS.contains(&date)
}

/// A count of bars as a float; a year has far fewer than `2^53` of them.
#[allow(clippy::cast_precision_loss)]
fn as_count(bars: i64) -> f64 {
    bars as f64
}

/// A venue's trading calendar: zone, weekly windows, holidays, early closes.
///
/// Construct one with [`SessionCalendar::new`]; every other method is infallible
/// because the definition is compiled in.
#[derive(Debug, Clone)]
pub struct SessionCalendar {
    id: SessionId,
    zone_name: &'static str,
    zone: TimeZone,
    continuous: bool,
    weekday_mask: WeekdayMask,
    week: &'static [&'static [SessionWindowSpec]; 7],
    holidays: &'static [Date],
    early_closes: &'static [EarlyClose],
    daily_break: Option<(Time, Time)>,
}

impl SessionCalendar {
    /// Resolves the compiled-in definition of `id`.
    ///
    /// # Errors
    ///
    /// Returns [`SessionCalendarError::UnknownZone`] when a compiled-in IANA zone
    /// name is not in the time-zone database. That can only happen if the bundled
    /// tzdb loses a zone, so it is a build problem rather than a caller problem.
    pub fn new(id: SessionId) -> Result<Self, SessionCalendarError> {
        let definition = definition(id);
        let zone =
            TimeZone::get(definition.zone).map_err(|_| SessionCalendarError::UnknownZone {
                calendar: id.as_str(),
                zone: definition.zone,
            })?;
        Ok(Self {
            id,
            zone_name: definition.zone,
            zone,
            continuous: definition.continuous,
            weekday_mask: definition.mask,
            week: definition.week,
            holidays: definition.holidays,
            early_closes: definition.early_closes,
            daily_break: definition.daily_break,
        })
    }

    /// The calendar that a series of bars from `venue` follows, for an instrument
    /// whose registry entry names `session_calendar`.
    ///
    /// The venue comes first. Hyperliquid, Kraken and Coinbase never close, so
    /// their EUR/USD trades at the weekend although the currency market does not.
    ///
    /// # Errors
    ///
    /// The errors of [`SessionId::from_registry_label`], and a build without the
    /// calendar's time zone.
    pub fn of_series(session_calendar: &str, venue: ProviderId) -> Result<Self, DataError> {
        let id = match venue {
            ProviderId::Hyperliquid | ProviderId::Kraken | ProviderId::Coinbase => {
                SessionId::Crypto24x7
            }
            _ => SessionId::from_registry_label(session_calendar)?,
        };
        Self::new(id).map_err(|error| DataError::InvalidRequest {
            field: "session_calendar",
            reason: error.to_string(),
        })
    }

    /// How many bars of `timeframe` the market has in a year, on average over 2026
    /// and 2027, the years the holiday tables cover.
    ///
    /// Bars are counted from each session's open, so a six and a half hour session
    /// has seven hourly bars, the last of them short. A daily bar is one trade date.
    /// A market that never closes has 365 days. Holidays a table does not have (see
    /// the module documentation) are counted as trading days, which overstates those
    /// calendars by up to 3%.
    #[must_use]
    pub fn bars_per_year(&self, timeframe: Timeframe) -> f64 {
        const FIRST: Date = Date::constant(2026, 1, 1);
        const DAYS: i32 = 730;
        let width = timeframe_millis(timeframe);
        if self.continuous {
            return as_count(365 * 86_400_000 / width);
        }
        let mut bars = 0_i64;
        for day in 0..DAYS {
            let Ok(date) = FIRST.checked_add(jiff::Span::new().days(day)) else {
                break;
            };
            let windows = self.windows_for(date);
            if timeframe == Timeframe::D1 {
                bars += i64::from(!windows.is_empty());
                continue;
            }
            for window in windows {
                let length = window
                    .close()
                    .as_millisecond()
                    .saturating_sub(window.open().as_millisecond());
                bars += length.div_euclid(width) + i64::from(length.rem_euclid(width) > 0);
            }
        }
        as_count(bars) / 2.0
    }

    /// The calendar's canonical id.
    #[must_use]
    pub const fn id(&self) -> SessionId {
        self.id
    }

    /// The IANA zone name the venue's wall clock runs in.
    #[must_use]
    pub const fn zone_name(&self) -> &'static str {
        self.zone_name
    }

    /// The resolved IANA zone, for callers that need to display venue time.
    #[must_use]
    pub const fn time_zone(&self) -> &TimeZone {
        &self.zone
    }

    /// Whether the venue trades continuously, as crypto venues do.
    #[must_use]
    pub const fn is_continuous(&self) -> bool {
        self.continuous
    }

    /// The weekdays that carry a trade date.
    #[must_use]
    pub const fn weekday_mask(&self) -> WeekdayMask {
        self.weekday_mask
    }

    /// The calendar's holiday table, as explicit civil dates.
    #[must_use]
    pub const fn holidays(&self) -> &'static [Date] {
        self.holidays
    }

    /// Whether `date` is a holiday for this venue.
    #[must_use]
    pub fn is_holiday(&self, date: Date) -> bool {
        self.holidays.contains(&date)
    }

    /// The early close on `date`, if the venue has a documented half day.
    #[must_use]
    pub fn early_close(&self, date: Date) -> Option<Time> {
        self.early_closes
            .iter()
            .find(|entry| entry.date == date)
            .map(|entry| entry.close)
    }

    /// The windows labelled with `trade_date`, in local-time order.
    ///
    /// Empty for a weekend, a holiday, or a weekday the calendar does not trade.
    /// The windows are the *scheduled* ones: a window on an unverified date (see
    /// the module documentation) is returned as if the venue traded, deliberately,
    /// because the alternative would be to invent a closure.
    #[must_use]
    pub fn windows_for(&self, trade_date: Date) -> Vec<SessionWindow> {
        self.resolved(trade_date).collect()
    }

    /// The window containing `instant`, if the venue is trading then.
    ///
    /// When windows overlap, a [`SessionPhase::Regular`] window wins: the regular
    /// session is what "the market is open" means when an extended window wraps
    /// around it. No shipped calendar overlaps its own windows, so the rule is
    /// defensive.
    #[must_use]
    pub fn window_containing(&self, instant: Timestamp) -> Option<SessionWindow> {
        let date = instant.to_zoned(self.zone.clone()).date();
        let mut found: Option<SessionWindow> = None;
        for offset in [-1, 0, 1] {
            let Some(trade_date) = shift_date(date, offset) else {
                continue;
            };
            for window in self.resolved(trade_date) {
                if !window.contains(instant) {
                    continue;
                }
                let prefer_regular = window.phase == SessionPhase::Regular
                    && found.is_some_and(|current| current.phase != SessionPhase::Regular);
                if found.is_none() || prefer_regular {
                    found = Some(window);
                }
            }
        }
        found
    }

    /// Whether the venue is trading at `instant`.
    #[must_use]
    pub fn is_open(&self, instant: Timestamp) -> bool {
        self.continuous || self.window_containing(instant).is_some()
    }

    /// The trade date `instant` belongs to, if the venue is trading then.
    #[must_use]
    pub fn trade_date(&self, instant: Timestamp) -> Option<Date> {
        self.window_containing(instant)
            .map(SessionWindow::trade_date)
    }

    /// The session state at `instant`.
    ///
    /// A continuous venue reports [`MarketSessionState::Open24x7`]; every closed
    /// period reports [`MarketSessionState::Closed`]. Use
    /// [`SessionCalendar::data_expectation`] to tell an expected closure from an
    /// outage.
    #[must_use]
    pub fn state(&self, instant: Timestamp) -> MarketSessionState {
        if self.continuous {
            return MarketSessionState::Open24x7;
        }
        match self.window_containing(instant) {
            Some(window) => window.phase.state(),
            None => MarketSessionState::Closed,
        }
    }

    /// The first session open strictly after `instant`.
    ///
    /// Inside a session this is the next session's open, not the current window's
    /// already-past open. Returns `None` for a continuous venue, which has no
    /// opens, and when nothing opens inside the 21-day search horizon.
    #[must_use]
    pub fn next_open(&self, instant: Timestamp) -> Option<Timestamp> {
        if self.continuous {
            return None;
        }
        let date = instant.to_zoned(self.zone.clone()).date();
        for offset in 0..=SEARCH_DAYS {
            let Some(trade_date) = shift_date(date, offset) else {
                break;
            };
            let open = self
                .resolved(trade_date)
                .map(SessionWindow::open)
                .filter(|open| *open > instant)
                .min();
            if open.is_some() {
                return open;
            }
        }
        None
    }

    /// The latest session close at or before `instant`.
    ///
    /// Returns `None` for a continuous venue, which never closes, and when no
    /// close happened inside the 21-day search horizon.
    #[must_use]
    pub fn previous_close(&self, instant: Timestamp) -> Option<Timestamp> {
        if self.continuous {
            return None;
        }
        let date = instant.to_zoned(self.zone.clone()).date();
        for offset in 0..=SEARCH_DAYS {
            let Some(trade_date) = shift_date(date, -offset) else {
                break;
            };
            let close = self
                .resolved(trade_date)
                .map(SessionWindow::close)
                .filter(|close| *close <= instant)
                .max();
            if close.is_some() {
                return close;
            }
        }
        None
    }

    /// Why the venue is closed at `instant`, or `None` when it is trading.
    ///
    /// The answer is always a *scheduled* closure: holidays, weekends, documented
    /// maintenance breaks and half days.
    #[must_use]
    pub fn closed_by_calendar(&self, instant: Timestamp) -> Option<ClosureKind> {
        if self.is_open(instant) {
            return None;
        }
        let local = instant.to_zoned(self.zone.clone());
        let date = local.date();
        if self.is_holiday(date) {
            return Some(ClosureKind::Holiday);
        }
        if !self.weekday_mask.contains(date.weekday()) {
            return Some(ClosureKind::Weekend);
        }
        if let Some((start, end)) = self.daily_break {
            let time = local.time();
            if start <= time && time < end {
                return Some(ClosureKind::MaintenanceBreak);
            }
        }
        if let Some(close) = self.early_close(date)
            && local.time() >= close
        {
            return Some(ClosureKind::EarlyClose);
        }
        Some(ClosureKind::OutsideSession)
    }

    /// Whether a missing bar at `instant` is an outage or an expected closure.
    ///
    /// This is the method the quality monitor needs: `DataDue` means the venue
    /// should be streaming, so silence is `no_data`; `ClosedByCalendar` means the
    /// gap was scheduled and must not raise `STALE` or `DISCONNECTED`.
    #[must_use]
    pub fn data_expectation(&self, instant: Timestamp) -> DataExpectation {
        match self.closed_by_calendar(instant) {
            None => DataExpectation::DataDue,
            Some(kind) => DataExpectation::ClosedByCalendar(kind),
        }
    }

    /// The resolved windows of `trade_date`, in local-time order.
    fn resolved(&self, trade_date: Date) -> impl Iterator<Item = SessionWindow> + '_ {
        let specs = self.specs_for(trade_date);
        specs
            .iter()
            .filter_map(move |spec| self.resolve_window(trade_date, *spec))
    }

    /// The window specs of `trade_date`; empty on a holiday or a non-trading day.
    fn specs_for(&self, trade_date: Date) -> &'static [SessionWindowSpec] {
        if !self.weekday_mask.contains(trade_date.weekday()) || self.is_holiday(trade_date) {
            return &[];
        }
        let index = usize::from(trade_date.weekday().to_sunday_zero_offset().cast_unsigned());
        self.week.get(index).copied().unwrap_or(&[])
    }

    /// Resolves one window spec onto the UTC timeline.
    fn resolve_window(&self, trade_date: Date, spec: SessionWindowSpec) -> Option<SessionWindow> {
        // A half day shortens the regular session only; extended windows keep
        // their published hours.
        let end_minute = match (spec.phase, self.early_close(trade_date)) {
            (SessionPhase::Regular, Some(close)) => minute_of_time(close),
            _ => spec.end_minute,
        };
        let open = self.resolve_wall_clock(trade_date, spec.start_minute)?;
        let close = self.resolve_wall_clock(trade_date, end_minute)?;
        (close > open).then_some(SessionWindow {
            trade_date,
            open,
            close,
            phase: spec.phase,
        })
    }

    /// Resolves a local wall time, given as minutes from the trade date's
    /// midnight, through the venue's IANA zone.
    ///
    /// A local time that does not exist (the spring-forward gap) resolves to the
    /// instant after the gap, and an ambiguous one (the autumn fold) to the first
    /// occurrence, which is RFC 5545's "compatible" disambiguation. No shipped
    /// window boundary falls in a gap.
    fn resolve_wall_clock(&self, trade_date: Date, minute: i16) -> Option<Timestamp> {
        let day_offset = minute.div_euclid(MINUTES_PER_DAY);
        let minute_of_day = minute.rem_euclid(MINUTES_PER_DAY);
        let date = shift_date(trade_date, day_offset)?;
        let hour = i8::try_from(minute_of_day / 60).ok()?;
        let minute = i8::try_from(minute_of_day % 60).ok()?;
        let datetime = date.at(hour, minute, 0, 0);
        let zoned = self.zone.to_ambiguous_zoned(datetime).compatible().ok()?;
        Some(zoned.timestamp())
    }
}

/// The compiled-in definition behind one [`SessionId`].
#[derive(Debug, Clone, Copy)]
struct Definition {
    zone: &'static str,
    continuous: bool,
    mask: WeekdayMask,
    week: &'static [&'static [SessionWindowSpec]; 7],
    holidays: &'static [Date],
    early_closes: &'static [EarlyClose],
    daily_break: Option<(Time, Time)>,
}

/// Resolves the compiled-in tables for `id`.
const fn definition(id: SessionId) -> Definition {
    match id {
        SessionId::Crypto24x7 => Definition {
            zone: "UTC",
            continuous: true,
            mask: WeekdayMask::ALL,
            week: &CRYPTO_WEEK,
            holidays: &[],
            early_closes: &[],
            daily_break: None,
        },
        SessionId::Fx24x5 => Definition {
            zone: "America/New_York",
            continuous: false,
            mask: WeekdayMask::WEEKDAYS,
            week: &FX_WEEK,
            holidays: &[],
            early_closes: &[],
            // The rollover pause: 17:00 to 17:05 New York.
            daily_break: Some((Time::constant(17, 0, 0, 0), Time::constant(17, 5, 0, 0))),
        },
        SessionId::UsEquities => Definition {
            zone: "America/New_York",
            continuous: false,
            mask: WeekdayMask::WEEKDAYS,
            week: &US_WEEK,
            holidays: NYSE_HOLIDAYS,
            early_closes: NYSE_EARLY_CLOSES,
            daily_break: None,
        },
        SessionId::UsEquitiesExtended => Definition {
            zone: "America/New_York",
            continuous: false,
            mask: WeekdayMask::WEEKDAYS,
            week: &US_EXTENDED_WEEK,
            holidays: NYSE_HOLIDAYS,
            early_closes: NYSE_EARLY_CLOSES,
            daily_break: None,
        },
        SessionId::LseEquities => Definition {
            zone: "Europe/London",
            continuous: false,
            mask: WeekdayMask::WEEKDAYS,
            week: &LSE_WEEK,
            holidays: LSE_HOLIDAYS,
            early_closes: LSE_EARLY_CLOSES,
            daily_break: None,
        },
        SessionId::XetraEquities => Definition {
            zone: "Europe/Berlin",
            continuous: false,
            mask: WeekdayMask::WEEKDAYS,
            week: &XETRA_WEEK,
            holidays: XETRA_HOLIDAYS,
            early_closes: &[],
            daily_break: None,
        },
        SessionId::TseEquities => Definition {
            zone: "Asia/Tokyo",
            continuous: false,
            mask: WeekdayMask::WEEKDAYS,
            week: &TSE_WEEK,
            holidays: TSE_HOLIDAYS,
            early_closes: &[],
            daily_break: None,
        },
        SessionId::CmeFutures | SessionId::ComexFutures | SessionId::NymexFutures => Definition {
            zone: "America/Chicago",
            continuous: false,
            mask: WeekdayMask::WEEKDAYS,
            week: &CME_WEEK,
            holidays: &[],
            early_closes: &[],
            // The 16:00–17:00 Chicago break between consecutive trading days.
            daily_break: Some((Time::constant(16, 0, 0, 0), Time::constant(17, 0, 0, 0))),
        },
        SessionId::IceFutures => Definition {
            zone: "Europe/London",
            continuous: false,
            mask: WeekdayMask::WEEKDAYS,
            week: &ICE_WEEK,
            holidays: &[],
            early_closes: &[],
            daily_break: None,
        },
        SessionId::CboeIndices => Definition {
            zone: "America/Chicago",
            continuous: false,
            mask: WeekdayMask::WEEKDAYS,
            week: &CBOE_WEEK,
            holidays: NYSE_HOLIDAYS,
            early_closes: &[],
            daily_break: None,
        },
    }
}

/// Minutes from local midnight for `hour:minute`.
#[allow(clippy::cast_lossless)] // `From::from` is not callable from a `const fn`.
const fn minute_of_day(hour: i8, minute: i8) -> i16 {
    (hour as i16) * 60 + (minute as i16)
}

/// The local time of day for a minute count that may be negative.
#[allow(clippy::cast_possible_truncation)] // Both results are in `0..=23` and `0..=59`.
const fn time_of_day(minute: i16) -> Time {
    let minute_of_day = minute.rem_euclid(MINUTES_PER_DAY);
    Time::constant((minute_of_day / 60) as i8, (minute_of_day % 60) as i8, 0, 0)
}

/// Minutes from local midnight for `time`.
fn minute_of_time(time: Time) -> i16 {
    minute_of_day(time.hour(), time.minute())
}

/// `date` shifted by `days` civil days.
fn shift_date(date: Date, days: i16) -> Option<Date> {
    date.checked_add(SignedDuration::from_hours(24 * i64::from(days)))
        .ok()
}

/// A window that covers a whole civil day, used by the continuous calendar.
const CRYPTO_DAY: &[SessionWindowSpec] = &[SessionWindowSpec::minutes(
    0,
    MINUTES_PER_DAY,
    SessionPhase::Regular,
)];

/// The United States regular session.
const US_REGULAR: &[SessionWindowSpec] = &[SessionWindowSpec::same_day(
    (9, 30),
    (16, 0),
    SessionPhase::Regular,
)];

/// The United States extended day: pre-market, regular, after-hours.
const US_EXTENDED_DAY: &[SessionWindowSpec] = &[
    SessionWindowSpec::same_day((4, 0), (9, 30), SessionPhase::PreMarket),
    SessionWindowSpec::same_day((9, 30), (16, 0), SessionPhase::Regular),
    SessionWindowSpec::same_day((16, 0), (20, 0), SessionPhase::AfterHours),
];

/// The LSE continuous session; the 07:50 call is not tradable time.
const LSE_DAY: &[SessionWindowSpec] = &[SessionWindowSpec::same_day(
    (8, 0),
    (16, 30),
    SessionPhase::Regular,
)];

/// The Xetra continuous session.
const XETRA_DAY: &[SessionWindowSpec] = &[SessionWindowSpec::same_day(
    (9, 0),
    (17, 30),
    SessionPhase::Regular,
)];

/// Tokyo: morning session, lunch, afternoon session.
const TSE_DAY: &[SessionWindowSpec] = &[
    SessionWindowSpec::same_day((9, 0), (11, 30), SessionPhase::Regular),
    SessionWindowSpec::same_day((12, 30), (15, 30), SessionPhase::Regular),
];

/// One futures trading day: opens 17:00 Chicago the previous evening, closes
/// 16:00 on the trade date, with the 16:00–17:00 break in between days.
const CME_DAY: &[SessionWindowSpec] = &[SessionWindowSpec::overnight(
    (17, 0),
    (16, 0),
    SessionPhase::Regular,
)];

/// The FX week's first session: Sunday 17:00 to Monday 17:00 New York.
const FX_MONDAY: &[SessionWindowSpec] = &[SessionWindowSpec::overnight(
    (17, 0),
    (17, 0),
    SessionPhase::Regular,
)];

/// Every later FX session: 17:05 the previous day to 17:00 New York.
const FX_DAY: &[SessionWindowSpec] = &[SessionWindowSpec::overnight(
    (17, 5),
    (17, 0),
    SessionPhase::Regular,
)];

/// ICE Brent's week opener: Sunday 23:00 to Monday 23:00 London.
const ICE_MONDAY: &[SessionWindowSpec] = &[SessionWindowSpec::overnight(
    (23, 0),
    (23, 0),
    SessionPhase::Regular,
)];

/// Every later ICE session: 01:00 to 23:00 London.
const ICE_DAY: &[SessionWindowSpec] = &[SessionWindowSpec::same_day(
    (1, 0),
    (23, 0),
    SessionPhase::Regular,
)];

/// Cboe's global trading hours and regular trading hours.
const CBOE_DAY: &[SessionWindowSpec] = &[
    SessionWindowSpec::same_day((2, 15), (8, 15), SessionPhase::PreMarket),
    SessionWindowSpec::same_day((8, 30), (15, 15), SessionPhase::Regular),
];

/// No trading windows, indexed by weekday.
const NO_WINDOWS: &[SessionWindowSpec] = &[];

/// Continuous calendar: a 00:00–24:00 window every day.
static CRYPTO_WEEK: [&[SessionWindowSpec]; 7] = [CRYPTO_DAY; 7];

/// United States regular session, Monday to Friday.
static US_WEEK: [&[SessionWindowSpec]; 7] = [
    NO_WINDOWS, US_REGULAR, US_REGULAR, US_REGULAR, US_REGULAR, US_REGULAR, NO_WINDOWS,
];

/// United States extended hours, Monday to Friday.
static US_EXTENDED_WEEK: [&[SessionWindowSpec]; 7] = [
    NO_WINDOWS,
    US_EXTENDED_DAY,
    US_EXTENDED_DAY,
    US_EXTENDED_DAY,
    US_EXTENDED_DAY,
    US_EXTENDED_DAY,
    NO_WINDOWS,
];

/// LSE, Monday to Friday.
static LSE_WEEK: [&[SessionWindowSpec]; 7] = [
    NO_WINDOWS, LSE_DAY, LSE_DAY, LSE_DAY, LSE_DAY, LSE_DAY, NO_WINDOWS,
];

/// Xetra, Monday to Friday.
static XETRA_WEEK: [&[SessionWindowSpec]; 7] = [
    NO_WINDOWS, XETRA_DAY, XETRA_DAY, XETRA_DAY, XETRA_DAY, XETRA_DAY, NO_WINDOWS,
];

/// Tokyo, Monday to Friday, two windows per day.
static TSE_WEEK: [&[SessionWindowSpec]; 7] = [
    NO_WINDOWS, TSE_DAY, TSE_DAY, TSE_DAY, TSE_DAY, TSE_DAY, NO_WINDOWS,
];

/// CME complex, trade dates Monday to Friday.
static CME_WEEK: [&[SessionWindowSpec]; 7] = [
    NO_WINDOWS, CME_DAY, CME_DAY, CME_DAY, CME_DAY, CME_DAY, NO_WINDOWS,
];

/// FX, trade dates Monday to Friday; Monday's session opens on Sunday evening.
static FX_WEEK: [&[SessionWindowSpec]; 7] = [
    NO_WINDOWS, FX_MONDAY, FX_DAY, FX_DAY, FX_DAY, FX_DAY, NO_WINDOWS,
];

/// ICE Brent, trade dates Monday to Friday; Monday's session opens Sunday 23:00.
static ICE_WEEK: [&[SessionWindowSpec]; 7] = [
    NO_WINDOWS, ICE_MONDAY, ICE_DAY, ICE_DAY, ICE_DAY, ICE_DAY, NO_WINDOWS,
];

/// Cboe index values, Monday to Friday, two windows per day.
static CBOE_WEEK: [&[SessionWindowSpec]; 7] = [
    NO_WINDOWS, CBOE_DAY, CBOE_DAY, CBOE_DAY, CBOE_DAY, CBOE_DAY, NO_WINDOWS,
];
