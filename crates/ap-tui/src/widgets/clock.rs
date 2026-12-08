//! Block-digit clocks, venue clocks, and market-session status.
//!
//! Ports `lib/terminal/ascii-clock.ts`:
//!
//! - [`render_compact_block_time`]: the three-row compact font used in the
//!   status bar (`renderCompactBlockTime`), byte-identical to the reference.
//! - [`render_large_block_time`]: the five-row `LARGE_BLOCK_FONT`
//!   (`renderLargeBlockTime`), byte-identical to the reference.
//! - [`MarketVenue`]: the reference's `MARKET_VENUES` (`NYSE`, `LSE`, `TSE`)
//!   with their short codes and labels.
//! - [`evaluate_market_session`]: the `OPEN` / `PRE` / `AFTER` / `CLOSED`
//!   classification (`evaluateMarketSession`).
//! - [`format_ascii_clock_snapshot`]: the copyable dual clock
//!   (`formatAsciiClockSnapshot`).
//!
//! The session evaluator deliberately does **not** port the reference's
//! hard-coded hour ranges. It asks the verified exchange calendars in
//! [`ap_data::session`] instead, so holidays, early closes, the Tokyo lunch
//! break and Tokyo's 15:30 close (the reference still says 15:00) are right.
//! The labels and the detail wording follow the reference.
//!
//! Everything here is pure: callers inject the instant. The reducer evaluates
//! a reading once per wall-clock second and the renderer only copies strings.

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]

use std::sync::LazyLock;

use ap_core::enums::MarketSessionState;
use ap_data::session::{ClosureKind, SessionCalendar, SessionId, SessionPhase};
use jiff::Timestamp;
use jiff::civil::Weekday;
use jiff::tz::TimeZone;

/// Three-row compact font using half and full blocks.
const COMPACT_UNICODE_FONT: [(char, [&str; 3]); 13] = [
    ('0', ["█▀█", "█ █", "█▄█"]),
    ('1', ["▄█ ", " █ ", "▄█▄"]),
    ('2', ["▀▀█", "█▀▀", "█▄▄"]),
    ('3', ["▀▀█", " ▀█", "▄▄█"]),
    ('4', ["█ █", "▀▀█", "  █"]),
    ('5', ["█▀▀", "▀▀█", "▄▄█"]),
    ('6', ["█▀▀", "█▀█", "█▄█"]),
    ('7', ["▀▀█", "  █", "  █"]),
    ('8', ["█▀█", "█▀█", "█▄█"]),
    ('9', ["█▀█", "▀▀█", "▄▄█"]),
    (':', ["▄", " ", "▀"]),
    ('-', ["   ", "▀▀▀", "   "]),
    (' ', [" ", " ", " "]),
];

/// Three-row compact font using only `#`, `.` and spaces.
const COMPACT_ASCII_FONT: [(char, [&str; 3]); 13] = [
    ('0', ["###", "# #", "###"]),
    ('1', [" # ", " # ", "###"]),
    ('2', ["###", " ##", "###"]),
    ('3', ["###", " ##", "###"]),
    ('4', ["# #", "###", "  #"]),
    ('5', ["###", "## ", "###"]),
    ('6', ["#  ", "###", "###"]),
    ('7', ["###", "  #", "  #"]),
    ('8', ["###", "###", "###"]),
    ('9', ["###", "###", "  #"]),
    (':', [".", " ", "."]),
    ('-', ["   ", "---", "   "]),
    (' ', [" ", " ", " "]),
];

/// Five-row large font: five cells per digit, one for `:`, full blocks only.
const LARGE_BLOCK_FONT: [(char, [&str; 5]); 13] = [
    ('0', ["█████", "█   █", "█   █", "█   █", "█████"]),
    ('1', ["  ██ ", " ███ ", "  ██ ", "  ██ ", "█████"]),
    ('2', ["█████", "    █", "█████", "█    ", "█████"]),
    ('3', ["█████", "    █", "█████", "    █", "█████"]),
    ('4', ["█   █", "█   █", "█████", "    █", "    █"]),
    ('5', ["█████", "█    ", "█████", "    █", "█████"]),
    ('6', ["█████", "█    ", "█████", "█   █", "█████"]),
    ('7', ["█████", "    █", "   █ ", "  █  ", "  █  "]),
    ('8', ["█████", "█   █", "█████", "█   █", "█████"]),
    ('9', ["█████", "█   █", "█████", "    █", "█████"]),
    (':', [" ", "█", " ", "█", " "]),
    ('-', ["     ", "     ", "█████", "     ", "     "]),
    (' ', ["  ", "  ", "  ", "  ", "  "]),
];

/// Renders a three-row compact block-digit string such as `14:28`.
///
/// Rows are joined with `\n`; glyphs within a row are separated by one space,
/// so the output width is `4 * chars - 1` cells for the fixture's font.
#[must_use]
pub fn render_compact_block_time(text: &str, strict_ascii: bool) -> String {
    compact_block_rows(text, strict_ascii).join("\n")
}

/// The three rows of [`render_compact_block_time`], without joining them.
#[must_use]
pub fn compact_block_rows(text: &str, strict_ascii: bool) -> [String; 3] {
    let font = if strict_ascii {
        &COMPACT_ASCII_FONT
    } else {
        &COMPACT_UNICODE_FONT
    };
    let dash = glyph(font, '-').unwrap_or(["   ", "   ", "   "]);
    let rows = text.chars().fold(
        [Vec::new(), Vec::new(), Vec::new()],
        |mut rows, character| {
            let glyph = glyph(font, character).unwrap_or(dash);
            for (row, segment) in rows.iter_mut().zip(glyph) {
                row.push(segment);
            }
            rows
        },
    );
    rows.map(|row| row.join(" "))
}

/// Renders a five-row large block-digit string such as `14:28:09`.
///
/// Every row has the same width. `strict_ascii` swaps `█` for `#`; a hidden
/// colon keeps its one-cell slot so the digits do not jump when it blinks.
/// An unknown character falls back to the dash glyph, like the reference.
#[must_use]
pub fn render_large_block_time(text: &str, strict_ascii: bool, show_colon: bool) -> String {
    let dash = large_glyph('-').unwrap_or(["     "; 5]);
    let mut rows: [Vec<String>; 5] = Default::default();
    for character in text.chars() {
        let mut glyph = large_glyph(character).unwrap_or(dash);
        if character == ':' && !show_colon {
            glyph = [" "; 5];
        }
        for (row, segment) in rows.iter_mut().zip(glyph) {
            row.push(if strict_ascii {
                segment.replace('█', "#")
            } else {
                segment.to_owned()
            });
        }
    }
    rows.map(|row| row.join(" ")).join("\n")
}

/// Looks one character up in a three-row font table.
fn glyph<'a>(font: &[(char, [&'a str; 3])], character: char) -> Option<[&'a str; 3]> {
    font.iter()
        .find(|(key, _)| *key == character)
        .map(|(_, glyph)| *glyph)
}

/// Looks one character up in the five-row font table.
fn large_glyph(character: char) -> Option<[&'static str; 5]> {
    LARGE_BLOCK_FONT
        .iter()
        .find(|(key, _)| *key == character)
        .map(|(_, glyph)| *glyph)
}

// ---------------------------------------------------------------------------
// Venues and sessions
// ---------------------------------------------------------------------------

/// One of the three exchange clocks the status bar can pair with UTC.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MarketVenue {
    /// New York Stock Exchange, `America/New_York`.
    #[default]
    Nyse,
    /// London Stock Exchange, `Europe/London`.
    Lse,
    /// Tokyo Stock Exchange, `Asia/Tokyo`.
    Tse,
}

impl MarketVenue {
    /// Every venue in the reference's switcher order.
    pub const ALL: [Self; 3] = [Self::Nyse, Self::Lse, Self::Tse];

    /// The reference id (`NYSE`, `LSE`, `TSE`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Nyse => "NYSE",
            Self::Lse => "LSE",
            Self::Tse => "TSE",
        }
    }

    /// The status-bar short code (`NY`, `LDN`, `TYO`).
    #[must_use]
    pub const fn short_code(self) -> &'static str {
        match self {
            Self::Nyse => "NY",
            Self::Lse => "LDN",
            Self::Tse => "TYO",
        }
    }

    /// The long label (`NYSE · New York`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Nyse => "NYSE · New York",
            Self::Lse => "LSE · London",
            Self::Tse => "TSE · Tokyo",
        }
    }

    /// The IANA time zone of the venue.
    #[must_use]
    pub const fn time_zone(self) -> &'static str {
        match self {
            Self::Nyse => "America/New_York",
            Self::Lse => "Europe/London",
            Self::Tse => "Asia/Tokyo",
        }
    }

    /// The regular session in local time, as `ap-data` defines it.
    #[must_use]
    pub const fn regular_hours(self) -> &'static str {
        match self {
            Self::Nyse => "09:30–16:00",
            Self::Lse => "08:00–16:30",
            Self::Tse => "09:00–15:30",
        }
    }

    /// The next venue in switcher order, wrapping.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Nyse => Self::Lse,
            Self::Lse => Self::Tse,
            Self::Tse => Self::Nyse,
        }
    }

    /// Parses a venue id, short code, or city, case-insensitively.
    #[must_use]
    pub fn parse_id(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "nyse" | "ny" | "nyc" | "new-york" | "newyork" | "us" => Some(Self::Nyse),
            "lse" | "ldn" | "london" | "uk" => Some(Self::Lse),
            "tse" | "tyo" | "tokyo" | "jpx" | "jp" => Some(Self::Tse),
            _ => None,
        }
    }

    /// Position in [`Self::ALL`].
    const fn index(self) -> usize {
        match self {
            Self::Nyse => 0,
            Self::Lse => 1,
            Self::Tse => 2,
        }
    }

    /// The calendar of the regular session.
    const fn regular_session(self) -> SessionId {
        match self {
            Self::Nyse => SessionId::UsEquities,
            Self::Lse => SessionId::LseEquities,
            Self::Tse => SessionId::TseEquities,
        }
    }

    /// The calendar that also covers pre-market and after-hours, if any.
    const fn extended_session(self) -> Option<SessionId> {
        match self {
            Self::Nyse => Some(SessionId::UsEquitiesExtended),
            Self::Lse | Self::Tse => None,
        }
    }

    /// The venue's resolved time zone, cached for the process.
    fn zone(self) -> Option<&'static TimeZone> {
        static ZONES: LazyLock<[Option<TimeZone>; 3]> =
            LazyLock::new(|| MarketVenue::ALL.map(|venue| TimeZone::get(venue.time_zone()).ok()));
        ZONES[self.index()].as_ref()
    }
}

/// The compiled-in calendar of one session, cached for the process.
///
/// `None` only when the bundled time-zone database lacks the zone, which is a
/// build problem; the clock then shows `SYNC` instead of guessing.
fn calendar(id: SessionId) -> Option<&'static SessionCalendar> {
    static CALENDARS: LazyLock<Vec<(SessionId, SessionCalendar)>> = LazyLock::new(|| {
        [
            SessionId::UsEquities,
            SessionId::UsEquitiesExtended,
            SessionId::LseEquities,
            SessionId::TseEquities,
        ]
        .into_iter()
        .filter_map(|id| SessionCalendar::new(id).ok().map(|calendar| (id, calendar)))
        .collect()
    });
    CALENDARS
        .iter()
        .find(|(key, _)| *key == id)
        .map(|(_, calendar)| calendar)
}

/// Session status of one venue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MarketSessionStatus {
    /// Regular session.
    Open,
    /// Pre-market session.
    PreMarket,
    /// After-hours session.
    AfterHours,
    /// Not trading.
    Closed,
}

impl MarketSessionStatus {
    /// The reference's `status` spelling (`PRE_MARKET`, …).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::PreMarket => "PRE_MARKET",
            Self::AfterHours => "AFTER_HOURS",
            Self::Closed => "CLOSED",
        }
    }

    /// The reference's `shortLabel` (`OPEN`, `PRE`, `AFTER`, `CLOSED`).
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::PreMarket => "PRE",
            Self::AfterHours => "AFTER",
            Self::Closed => "CLOSED",
        }
    }
}

/// One venue's session status and its explanation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketSessionInfo {
    /// Classification.
    pub status: MarketSessionStatus,
    /// One-line explanation, for example `Closes in 5h 28m`.
    pub detail: String,
}

/// Wall-clock parts of one instant in one time zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockTimeParts {
    /// Hour, `0..24`.
    pub hour: u8,
    /// Minute, `0..60`.
    pub minute: u8,
    /// Second, `0..60`.
    pub second: u8,
    /// Day of week.
    pub weekday: Weekday,
    /// `Wed, Jul 15 2026`, the reference's `dateLabel`.
    pub date_label: String,
}

impl ClockTimeParts {
    /// `14:32`.
    #[must_use]
    pub fn hhmm(&self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    /// `14:32:07`.
    #[must_use]
    pub fn hhmmss(&self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }

    /// Minutes since local midnight.
    #[must_use]
    pub fn total_minutes(&self) -> u16 {
        u16::from(self.hour) * 60 + u16::from(self.minute)
    }

    /// Whether the local day is Saturday or Sunday.
    #[must_use]
    pub const fn is_weekend(&self) -> bool {
        matches!(self.weekday, Weekday::Saturday | Weekday::Sunday)
    }
}

/// Splits `instant` into wall-clock parts in `zone` (DST-correct).
#[must_use]
pub fn clock_time_parts(instant: Timestamp, zone: &TimeZone) -> ClockTimeParts {
    let local = instant.to_zoned(zone.clone());
    let date = local.date();
    let weekday = date.weekday();
    ClockTimeParts {
        hour: u8::try_from(local.hour()).unwrap_or(0),
        minute: u8::try_from(local.minute()).unwrap_or(0),
        second: u8::try_from(local.second()).unwrap_or(0),
        weekday,
        date_label: format!(
            "{}, {} {:02} {}",
            weekday_short(weekday),
            month_short(date.month()),
            date.day(),
            date.year()
        ),
    }
}

/// UTC wall-clock parts of `instant`.
#[must_use]
pub fn utc_time_parts(instant: Timestamp) -> ClockTimeParts {
    clock_time_parts(instant, &TimeZone::UTC)
}

/// Venue-local wall-clock parts, or `None` if the zone is unavailable.
#[must_use]
pub fn venue_time_parts(instant: Timestamp, venue: MarketVenue) -> Option<ClockTimeParts> {
    venue.zone().map(|zone| clock_time_parts(instant, zone))
}

/// Classifies `venue`'s session at `instant` from its exchange calendar.
///
/// Returns `None` only if the bundled calendar could not be resolved.
#[must_use]
pub fn evaluate_market_session(
    venue: MarketVenue,
    instant: Timestamp,
) -> Option<MarketSessionInfo> {
    let regular = calendar(venue.regular_session())?;
    let state = venue
        .extended_session()
        .and_then(calendar)
        .unwrap_or(regular)
        .state(instant);
    let info = match state {
        MarketSessionState::Regular | MarketSessionState::Open24x7 => {
            let close = regular
                .window_containing(instant)
                .filter(|window| window.phase() == SessionPhase::Regular)
                .map(ap_data::session::SessionWindow::close);
            MarketSessionInfo {
                status: MarketSessionStatus::Open,
                detail: close.map_or_else(
                    || "Regular session".to_owned(),
                    |close| format!("Closes in {}", countdown(instant, close)),
                ),
            }
        }
        MarketSessionState::PreMarket => MarketSessionInfo {
            status: MarketSessionStatus::PreMarket,
            detail: regular.next_open(instant).map_or_else(
                || format!("Pre-market · Regular {}", venue.regular_hours()),
                |open| format!("Opens in {}", countdown(instant, open)),
            ),
        },
        MarketSessionState::AfterHours => MarketSessionInfo {
            status: MarketSessionStatus::AfterHours,
            detail: format!("Extended session · Regular {}", venue.regular_hours()),
        },
        _ => MarketSessionInfo {
            status: MarketSessionStatus::Closed,
            detail: closed_detail(venue, regular, instant),
        },
    };
    Some(info)
}

/// The explanation for a closed venue: why, and when it opens next.
fn closed_detail(venue: MarketVenue, regular: &SessionCalendar, instant: Timestamp) -> String {
    let reason = match regular.closed_by_calendar(instant) {
        Some(ClosureKind::Holiday) => Some("Holiday"),
        Some(ClosureKind::Weekend) => Some("Weekend"),
        Some(ClosureKind::EarlyClose) => Some("Early close"),
        _ => None,
    };
    let next_open = regular.next_open(instant);
    match (reason, next_open) {
        (Some(reason), Some(open)) => {
            format!("{reason} · opens {}", local_day_time(venue, open))
        }
        (Some(reason), None) => format!("{reason} · Regular {} local", venue.regular_hours()),
        (None, Some(open)) if open.duration_since(instant).as_secs() < 86_400 => {
            format!("Opens in {}", countdown(instant, open))
        }
        (None, Some(open)) => format!("Opens {}", local_day_time(venue, open)),
        (None, None) => format!("Regular session {} local", venue.regular_hours()),
    }
}

/// `5h 28m` from `from` until `to`, rounding partial minutes up.
///
/// The reference subtracts whole local minutes; rounding the exact gap up is
/// the same number for every instant inside a minute.
fn countdown(from: Timestamp, to: Timestamp) -> String {
    let seconds = to.duration_since(from).as_secs().max(0);
    let minutes = seconds.div_euclid(60) + i64::from(seconds.rem_euclid(60) > 0);
    format!("{}h {:02}m", minutes / 60, minutes % 60)
}

/// `Mon 09:30` in the venue's local time.
fn local_day_time(venue: MarketVenue, instant: Timestamp) -> String {
    venue_time_parts(instant, venue).map_or_else(
        || "--".to_owned(),
        |parts| format!("{} {}", weekday_short(parts.weekday), parts.hhmm()),
    )
}

/// The English three-letter weekday, as `Intl` prints it for `en-US`.
const fn weekday_short(weekday: Weekday) -> &'static str {
    match weekday {
        Weekday::Monday => "Mon",
        Weekday::Tuesday => "Tue",
        Weekday::Wednesday => "Wed",
        Weekday::Thursday => "Thu",
        Weekday::Friday => "Fri",
        Weekday::Saturday => "Sat",
        Weekday::Sunday => "Sun",
    }
}

/// The English three-letter month, as `Intl` prints it for `en-US`.
const fn month_short(month: i8) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
    }
}

/// Pads `text` with spaces to `width` characters, or cuts it, like the
/// reference's `padRight`.
fn pad_right(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count >= width {
        text.chars().take(width).collect()
    } else {
        format!("{text}{}", " ".repeat(width - count))
    }
}

/// The copyable dual-clock frame (`formatAsciiClockSnapshot`).
///
/// Every line has the same width; with `strict_ascii` the output is 7-bit
/// ASCII. Returns `None` only when the venue zone or calendar is unavailable.
#[must_use]
pub fn format_ascii_clock_snapshot(
    instant: Timestamp,
    venue: MarketVenue,
    strict_ascii: bool,
) -> Option<String> {
    let utc = utc_time_parts(instant);
    let market = venue_time_parts(instant, venue)?;
    let session = evaluate_market_session(venue, instant)?;

    let utc_block = render_large_block_time(&utc.hhmmss(), strict_ascii, true);
    let market_block = render_large_block_time(&market.hhmmss(), strict_ascii, true);
    let first_width = utc_block
        .lines()
        .next()
        .map_or(0, |line| line.chars().count());
    let inner_width = first_width.saturating_add(2).max(46);
    let border = format!("+{}+", "-".repeat(inner_width + 2));
    let row = |text: &str| format!("| {} |", pad_right(text, inner_width));
    let venue_header = if strict_ascii {
        venue.label().replace('·', "-")
    } else {
        venue.label().to_owned()
    };

    let mut lines = vec![
        border.clone(),
        row(&format!("UTC SYSTEM CLOCK // {}", utc.date_label)),
        border.clone(),
    ];
    lines.extend(utc_block.lines().map(row));
    lines.push(border.clone());
    lines.push(row(&format!(
        "{venue_header} [{}] // {}",
        session.status.short_label(),
        market.date_label
    )));
    lines.push(border.clone());
    lines.extend(market_block.lines().map(row));
    lines.push(border);
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{
        MarketSessionStatus, MarketVenue, evaluate_market_session, format_ascii_clock_snapshot,
        render_compact_block_time, render_large_block_time, utc_time_parts, venue_time_parts,
    };

    fn at(text: &str) -> jiff::Timestamp {
        text.parse().expect("valid instant")
    }

    fn status(venue: MarketVenue, instant: &str) -> MarketSessionStatus {
        evaluate_market_session(venue, at(instant))
            .expect("bundled calendar")
            .status
    }

    #[test]
    fn compact_clock_matches_the_reference_fonts() {
        assert_eq!(
            render_compact_block_time("12:34", false),
            "▄█  ▀▀█ ▄ ▀▀█ █ █\n █  █▀▀    ▀█ ▀▀█\n▄█▄ █▄▄ ▀ ▄▄█   █"
        );
        assert_eq!(
            render_compact_block_time("12:34", true),
            " #  ### . ### # #\n #   ##    ## ###\n### ### . ###   #"
        );
    }

    #[test]
    fn unknown_characters_fall_back_to_the_dash_glyph() {
        let fallback = render_compact_block_time("x", true);
        assert_eq!(fallback, render_compact_block_time("-", true));
        assert_eq!(fallback.lines().count(), 3);
    }

    // Mirrors `ascii-clock.test.ts`: five uniform rows, colon toggle, ASCII.
    #[test]
    fn large_clock_rows_are_uniform_and_strict_ascii_is_seven_bit() {
        let big = render_large_block_time("14:28:09", false, true);
        let lines: Vec<&str> = big.lines().collect();
        assert_eq!(lines.len(), 5);
        let width = lines[0].chars().count();
        assert!(lines.iter().all(|line| line.chars().count() == width));
        assert_eq!(width, 39, "six digits, two colons, seven gaps");

        let dim: Vec<String> = render_large_block_time("14:28:09", false, false)
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(dim.len(), 5);
        assert_eq!(dim[0].chars().count(), width);
        assert!(!dim[1].contains("█ █████"), "the colon cell is blank");

        let strict = render_large_block_time("0123456789:", true, true);
        assert!(strict.lines().all(str::is_ascii));
        assert_eq!(
            render_large_block_time("1", true, true),
            "  ## \n ### \n  ## \n  ## \n#####"
        );
    }

    #[test]
    fn utc_and_new_york_parts_follow_the_reference_example() {
        // 2026-07-15 14:30:45 UTC is 10:30:45 EDT.
        let instant = at("2026-07-15T14:30:45Z");
        let utc = utc_time_parts(instant);
        let new_york = venue_time_parts(instant, MarketVenue::Nyse).expect("zone");
        assert_eq!(utc.hhmmss(), "14:30:45");
        assert_eq!(new_york.hhmmss(), "10:30:45");
        assert!(!new_york.is_weekend());
        assert_eq!(utc.date_label, "Wed, Jul 15 2026");
        // Winter: EST is UTC-5.
        let winter = venue_time_parts(at("2026-01-15T14:30:00Z"), MarketVenue::Nyse).unwrap();
        assert_eq!(winter.hhmm(), "09:30");
        assert_eq!(winter.total_minutes(), 570);
    }

    #[test]
    fn nyse_sessions_match_the_reference_cases() {
        assert_eq!(
            status(MarketVenue::Nyse, "2026-07-15T15:00:00Z"),
            MarketSessionStatus::Open
        );
        assert_eq!(
            status(MarketVenue::Nyse, "2026-07-15T12:00:00Z"),
            MarketSessionStatus::PreMarket
        );
        assert_eq!(
            status(MarketVenue::Nyse, "2026-07-15T21:30:00Z"),
            MarketSessionStatus::AfterHours
        );
        assert_eq!(
            status(MarketVenue::Nyse, "2026-07-18T15:00:00Z"),
            MarketSessionStatus::Closed
        );
    }

    #[test]
    fn details_count_down_in_hours_and_minutes() {
        let open = evaluate_market_session(MarketVenue::Nyse, at("2026-07-15T15:00:00Z")).unwrap();
        assert_eq!(open.detail, "Closes in 5h 00m");
        let pre = evaluate_market_session(MarketVenue::Nyse, at("2026-07-15T12:00:00Z")).unwrap();
        assert_eq!(pre.detail, "Opens in 1h 30m");
        let after = evaluate_market_session(MarketVenue::Nyse, at("2026-07-15T21:30:00Z")).unwrap();
        assert_eq!(after.detail, "Extended session · Regular 09:30–16:00");
        let weekend =
            evaluate_market_session(MarketVenue::Nyse, at("2026-07-18T15:00:00Z")).unwrap();
        assert_eq!(weekend.detail, "Weekend · opens Mon 09:30");
    }

    // Intentional divergences from the reference's hard-coded hours.
    #[test]
    fn exchange_calendars_beat_the_reference_hours() {
        // Tokyo closes at 15:30 JST (06:30 UTC); the reference says 15:00.
        assert_eq!(
            status(MarketVenue::Tse, "2026-07-15T06:15:00Z"),
            MarketSessionStatus::Open
        );
        // Tokyo's lunch break, 11:30–12:30 JST.
        assert_eq!(
            status(MarketVenue::Tse, "2026-07-15T03:00:00Z"),
            MarketSessionStatus::Closed
        );
        // Independence Day observed: Friday 2026-07-03 is an NYSE holiday.
        let holiday =
            evaluate_market_session(MarketVenue::Nyse, at("2026-07-03T15:00:00Z")).unwrap();
        assert_eq!(holiday.status, MarketSessionStatus::Closed);
        assert!(holiday.detail.starts_with("Holiday"), "{}", holiday.detail);
        // London is open at 09:00 BST on a weekday.
        assert_eq!(
            status(MarketVenue::Lse, "2026-07-15T08:00:00Z"),
            MarketSessionStatus::Open
        );
    }

    #[test]
    fn the_clock_snapshot_is_aligned_and_strict_ascii_clean() {
        let snapshot =
            format_ascii_clock_snapshot(at("2026-07-15T15:00:00Z"), MarketVenue::Nyse, true)
                .expect("snapshot");
        let lines: Vec<&str> = snapshot.lines().collect();
        let width = lines[0].len();
        assert_eq!(width, 50, "46 inner cells plus borders and padding");
        for line in &lines {
            assert_eq!(line.len(), width, "{line:?}");
            assert!(line.is_ascii(), "{line:?}");
        }
        assert!(snapshot.contains("UTC SYSTEM CLOCK // Wed, Jul 15 2026"));
        assert!(snapshot.contains("NYSE - New York [OPEN] // Wed, Jul 15 2026"));
    }

    #[test]
    fn venues_parse_and_cycle() {
        assert_eq!(MarketVenue::parse_id("LDN"), Some(MarketVenue::Lse));
        assert_eq!(MarketVenue::parse_id("tokyo"), Some(MarketVenue::Tse));
        assert_eq!(MarketVenue::parse_id("paris"), None);
        assert_eq!(MarketVenue::Tse.next(), MarketVenue::Nyse);
        assert_eq!(
            MarketVenue::ALL.map(MarketVenue::short_code),
            ["NY", "LDN", "TYO"]
        );
    }
}
