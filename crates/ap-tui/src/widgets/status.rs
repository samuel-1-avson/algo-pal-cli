//! The always-visible, single-line status bar.
//!
//! Field order follows `TARGET_ARCHITECTURE` §9.1: identity, mode badge,
//! workspace, feed health, API health, the equity/risk/agent placeholders, and
//! the UTC clock at the right edge.
//!
//! Every field has a drop priority. The identity, mode badge, and workspace are
//! mandatory; the rest are included only while they fit, so the bar stays one
//! readable line from 200 columns down to a narrow terminal. The clock is
//! always reserved at the right edge when there is room for it.
//!
//! The bar reads no clock: [`UtcClock`] is injected into state by the shell and
//! rendered here verbatim, so a frame is reproducible in a test.

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::state::{AppState, ConnectionState, Mode, StatusState};
use crate::theme::{ColorRole, ResolvedTheme, active as active_theme};
use crate::widgets::{elide, sanitize, text_width};

/// A UTC wall-clock reading for the right edge of the status bar.
///
/// The shell injects one into [`crate::state::StatusState`]; rendering never
/// reads a clock itself. `--:--:-- UTC` is shown until the first tick arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UtcClock {
    hour: u8,
    minute: u8,
    second: u8,
}

impl UtcClock {
    /// Builds a reading, or `None` when a component is out of range.
    #[must_use]
    pub const fn new(hour: u8, minute: u8, second: u8) -> Option<Self> {
        if hour < 24 && minute < 60 && second < 60 {
            Some(Self {
                hour,
                minute,
                second,
            })
        } else {
            None
        }
    }

    /// Builds a reading from seconds since UTC midnight, or `None` past 24 h.
    #[must_use]
    pub fn from_seconds_of_day(seconds: u32) -> Option<Self> {
        if seconds >= 86_400 {
            return None;
        }
        let hour = u8::try_from(seconds / 3_600).ok()?;
        let minute = u8::try_from((seconds % 3_600) / 60).ok()?;
        let second = u8::try_from(seconds % 60).ok()?;
        Self::new(hour, minute, second)
    }

    /// `14:32:07 UTC`, zero-padded.
    #[must_use]
    pub fn label(self) -> String {
        format!("{:02}:{:02}:{:02} UTC", self.hour, self.minute, self.second)
    }
}

/// A market-data provider shown in the status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FeedProvider {
    /// Hyperliquid perpetuals and spot.
    Hyperliquid,
    /// Kraken spot.
    Kraken,
    /// FX rates for the reporting currency.
    Oanda,
    /// Yahoo Finance, behind the unofficial-sources feature.
    Yahoo,
}

impl FeedProvider {
    /// Every provider, in display order.
    pub const ALL: [Self; 4] = [Self::Hyperliquid, Self::Kraken, Self::Oanda, Self::Yahoo];

    /// The two-letter tag used in the bar (`HL`, `KR`, `FX`, `YF`).
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Hyperliquid => "HL",
            Self::Kraken => "KR",
            Self::Oanda => "FX",
            Self::Yahoo => "YF",
        }
    }

    /// The provider's full name, for help text and future panes.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hyperliquid => "Hyperliquid",
            Self::Kraken => "Kraken",
            Self::Oanda => "OANDA",
            Self::Yahoo => "Yahoo Finance",
        }
    }
}

/// Last known reachability of one feed.
///
/// Each state has its own glyph, so the bar never relies on colour alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FeedHealth {
    /// Receiving data normally.
    Live,
    /// Receiving data, but late.
    Stale,
    /// Not receiving data.
    Down,
    /// No probe has reported yet.
    Unknown,
}

impl FeedHealth {
    /// The single-cell indicator: `●` live, `◐` stale, `○` down, `◌` unknown.
    #[must_use]
    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Live => "●",
            Self::Stale => "◐",
            Self::Down => "○",
            Self::Unknown => "◌",
        }
    }

    /// The word, used by tests and future panes.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Stale => "stale",
            Self::Down => "down",
            Self::Unknown => "unknown",
        }
    }

    /// The semantic role paired with [`Self::glyph`].
    const fn role(self) -> ColorRole {
        match self {
            Self::Live => ColorRole::Up,
            Self::Stale => ColorRole::Warn,
            Self::Down => ColorRole::Down,
            Self::Unknown => ColorRole::Muted,
        }
    }
}

/// One provider and its last known health.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeedStatus {
    /// Which provider this status belongs to.
    pub provider: FeedProvider,
    /// Its last known health.
    pub health: FeedHealth,
}

impl FeedStatus {
    /// Every provider, all unknown.
    #[must_use]
    pub fn unknown_all() -> Vec<Self> {
        FeedProvider::ALL
            .iter()
            .map(|provider| Self {
                provider: *provider,
                health: FeedHealth::Unknown,
            })
            .collect()
    }
}

/// The status bar view over one [`AppState`].
#[derive(Debug, Clone, Copy)]
pub struct StatusBar<'a> {
    state: &'a AppState,
}

impl<'a> StatusBar<'a> {
    /// Wraps a state reference.
    #[must_use]
    pub const fn new(state: &'a AppState) -> Self {
        Self { state }
    }

    /// Draws the bar into `area` using the process-active theme.
    ///
    /// The line always fills `area.width`, so stale cells from a previous
    /// frame cannot show through.
    pub fn render(&self, frame: &mut Frame<'_>, area: Rect) {
        self.render_themed(frame, area, active_theme());
    }

    /// Draws the bar into `area` using an explicit [`ResolvedTheme`].
    pub fn render_themed(&self, frame: &mut Frame<'_>, area: Rect, theme: &ResolvedTheme) {
        frame.render_widget(
            Paragraph::new(self.line_themed(area.width, theme)).style(theme.surface_alt_style()),
            area,
        );
    }

    /// Builds the bar at exactly `width` cells using the process-active theme.
    ///
    /// Pure: this is what the render pass draws and what the tests assert on.
    #[must_use]
    pub fn line(&self, width: u16) -> Line<'static> {
        self.line_themed(width, active_theme())
    }

    /// Builds the bar at exactly `width` cells using an explicit [`ResolvedTheme`].
    #[must_use]
    pub fn line_themed(&self, width: u16, theme: &ResolvedTheme) -> Line<'static> {
        if width == 0 {
            return Line::default();
        }

        let clock = self.clock_segment(theme);
        let clock_width = clock.width;
        // Keep the clock at the right edge, with at least one gap, whenever the
        // bar is wide enough for it to be worth reserving.
        let reserve = if clock_width.saturating_add(4) <= width {
            clock_width.saturating_add(1)
        } else {
            0
        };
        let budget = width.saturating_sub(reserve);

        let fields = self.fields(theme);
        let mut included = vec![true; fields.len()];
        let width_of = |included: &[bool]| {
            let mut used = 0_u16;
            let mut count = 0_u8;
            for (index, (_, segment)) in fields.iter().enumerate() {
                if !included[index] {
                    continue;
                }
                if count > 0 {
                    used = used.saturating_add(SEPARATOR_WIDTH);
                }
                used = used.saturating_add(segment.width);
                count = count.saturating_add(1);
            }
            used
        };
        // Drop the lowest-priority optional field first, regardless of where it
        // sits in the display order. A long workspace label must not evict
        // health while leaving lower-value placeholders behind.
        loop {
            if width_of(&included) <= budget {
                break;
            }
            let victim = fields
                .iter()
                .enumerate()
                .filter(|(index, (priority, _))| included[*index] && *priority > PRIORITY_MANDATORY)
                .max_by_key(|(_, (priority, _))| *priority)
                .map(|(index, _)| index);
            let Some(victim) = victim else {
                break;
            };
            included[victim] = false;
        }

        let used = width_of(&included);
        let mut chosen: Vec<Segment> = fields
            .into_iter()
            .enumerate()
            .filter_map(|(index, (_, segment))| included[index].then_some(segment))
            .collect();

        let message = sanitize(self.state.status().message.trim());
        if !message.is_empty() {
            let separator = if chosen.is_empty() {
                0
            } else {
                SEPARATOR_WIDTH
            };
            let remaining = budget.saturating_sub(used).saturating_sub(separator);
            if remaining >= MIN_MESSAGE_WIDTH {
                let text = elide(&message, usize::from(remaining));
                if !text.is_empty() {
                    chosen.push(Segment::styled(text, message_style(theme)));
                }
            }
        }

        let bar_bg = theme.surface_alt_style();
        let mut spans = join(&chosen, bar_bg);
        let available = if reserve == 0 { width } else { budget };
        if spans_width(&spans) > usize::from(available) {
            spans = truncate_spans(spans, available);
        }

        let body_width = u16::try_from(spans_width(&spans)).unwrap_or(available);
        if reserve == 0 {
            if let Some(padding) = width.checked_sub(body_width) {
                push_padding(&mut spans, padding, bar_bg);
            }
        } else {
            let gap = width.saturating_sub(body_width).saturating_sub(clock_width);
            push_padding(&mut spans, gap, bar_bg);
            spans.extend(clock.spans);
        }

        let mut line = Line::from(spans);
        if line.width() > usize::from(width) {
            line = Line::from(truncate_spans(line.spans, width));
        }
        line
    }

    /// Every structured field, in display order, with its drop priority.
    fn fields(self, theme: &ResolvedTheme) -> Vec<(u8, Segment)> {
        let status = self.state.status();
        let mut fields = Vec::with_capacity(8);

        let mut identity = vec![Span::styled(" ALGO PAL ", app_style(theme))];
        identity.push(Span::styled(" ", theme.surface_alt_style()));
        identity.push(Span::styled(
            format!(" {} ", status.mode.badge()),
            mode_style(status.mode, theme),
        ));
        fields.push((PRIORITY_MANDATORY, Segment::new(identity)));

        fields.push((
            PRIORITY_MANDATORY,
            Segment::styled(self.state.workspace().label(), workspace_style(theme)),
        ));

        if self.state.zoomed() {
            fields.push((PRIORITY_ZOOM, Segment::styled("ZOOM", zoom_style(theme))));
        }

        if !status.feeds.is_empty() {
            fields.push((PRIORITY_FEEDS, feeds_segment(status, theme)));
        }
        fields.push((PRIORITY_HEALTH, health_segment(status, theme)));
        fields.push((
            PRIORITY_EQUITY,
            Segment::styled(EQUITY_PLACEHOLDER, placeholder_style(theme)),
        ));
        fields.push((
            PRIORITY_RISK,
            Segment::styled(RISK_PLACEHOLDER, placeholder_style(theme)),
        ));
        fields.push((
            PRIORITY_AGENTS,
            Segment::styled(AGENTS_PLACEHOLDER, placeholder_style(theme)),
        ));
        fields
    }

    /// The UTC clock, or its unset placeholder.
    fn clock_segment(self, theme: &ResolvedTheme) -> Segment {
        let label = self
            .state
            .status()
            .clock
            .map_or_else(|| UNSET_CLOCK.to_owned(), UtcClock::label);
        Segment::styled(label, clock_style(theme))
    }
}

/// The equity placeholder, shown until the OMS feeds real equity (P5).
const EQUITY_PLACEHOLDER: &str = "EQ —";
/// The risk placeholder, shown until the risk engine reports usage (P5).
const RISK_PLACEHOLDER: &str = "RISK —";
/// The agent/approval placeholder, shown until the agent runtime lands (P6).
const AGENTS_PLACEHOLDER: &str = "AGENTS —";
/// The clock placeholder before the shell injects a reading.
const UNSET_CLOCK: &str = "--:--:-- UTC";

/// Separator between fields.
const SEPARATOR: &str = " │ ";
/// Width of [`SEPARATOR`] in cells.
const SEPARATOR_WIDTH: u16 = 3;
/// Smallest leftover worth spending on the free-text status message.
const MIN_MESSAGE_WIDTH: u16 = 8;

/// Fields with this priority are never dropped; they are truncated instead.
const PRIORITY_MANDATORY: u8 = 0;
/// Zoom marker: kept ahead of the optional fields.
const PRIORITY_ZOOM: u8 = 1;
/// API version and connection state.
const PRIORITY_HEALTH: u8 = 2;
/// Per-provider feed health.
const PRIORITY_FEEDS: u8 = 3;
/// Equity placeholder.
const PRIORITY_EQUITY: u8 = 4;
/// Risk placeholder.
const PRIORITY_RISK: u8 = 5;
/// Agent/approval placeholder.
const PRIORITY_AGENTS: u8 = 6;

/// One field of the bar.
#[derive(Debug, Clone)]
struct Segment {
    spans: Vec<Span<'static>>,
    width: u16,
}

impl Segment {
    fn new(spans: Vec<Span<'static>>) -> Self {
        let width = spans_width(&spans);
        Self {
            spans,
            width: u16::try_from(width).unwrap_or(u16::MAX),
        }
    }

    fn styled(text: impl Into<String>, style: Style) -> Self {
        Self::new(vec![Span::styled(text.into(), style)])
    }
}

/// Joins segments with [`SEPARATOR`].
fn join(segments: &[Segment], bar_bg: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(SEPARATOR, bar_bg));
        }
        spans.extend(segment.spans.iter().cloned());
    }
    spans
}

/// Total cell width of a span list.
fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// Appends `padding` spaces.
fn push_padding(spans: &mut Vec<Span<'static>>, padding: u16, bar_bg: Style) {
    if padding > 0 {
        spans.push(Span::styled(" ".repeat(usize::from(padding)), bar_bg));
    }
}

/// Cuts styled spans to `max` cells, between characters, ending in `…`.
///
/// Only reached when the mandatory fields alone overflow a very narrow
/// terminal. The cut never splits a multi-byte character or a grapheme that
/// ratatui would have written as one cell.
fn truncate_spans(spans: Vec<Span<'static>>, max: u16) -> Vec<Span<'static>> {
    let limit = usize::from(max);
    if limit == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut used = 0;
    for span in spans {
        let mut cut = String::new();
        for character in span.content.chars() {
            cut.push(character);
            if used + text_width(&cut) > limit.saturating_sub(1) {
                cut.pop();
                break;
            }
        }
        if cut.is_empty() {
            continue;
        }
        used += text_width(&cut);
        out.push(Span::styled(cut, span.style));
    }
    if let Some(last) = out.last_mut() {
        last.content.to_mut().push('…');
    }
    out
}

/// The health field: API schema version plus the connection word.
fn health_segment(status: &StatusState, theme: &ResolvedTheme) -> Segment {
    let version = status
        .api_version
        .as_deref()
        .map_or_else(|| "api ?".to_owned(), |version| format!("api {version}"));
    Segment::new(vec![
        Span::styled(version, version_style(theme)),
        Span::styled(" ", theme.surface_alt_style()),
        Span::styled(
            status.connection.label(),
            connection_style(status.connection, theme),
        ),
    ])
}

/// The feed field: one glyph-plus-tag chip per provider.
fn feeds_segment(status: &StatusState, theme: &ResolvedTheme) -> Segment {
    let mut spans = Vec::with_capacity(status.feeds.len() * 2);
    let bg = theme.surface_alt_color();
    for (index, feed) in status.feeds.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" ", theme.surface_alt_style()));
        }
        let mut style = theme.style(feed.health.role());
        if let Some(bg_color) = bg {
            style = style.bg(bg_color);
        }
        spans.push(Span::styled(
            format!("{}{}", feed.health.glyph(), feed.provider.tag()),
            style,
        ));
    }
    Segment::new(spans)
}

/// The app-name plate.
fn app_style(theme: &ResolvedTheme) -> Style {
    let surfaces = theme.surfaces();
    theme.badge_style(surfaces.accent_fg, theme.theme().get(ColorRole::Accent))
}

/// The workspace name.
fn workspace_style(theme: &ResolvedTheme) -> Style {
    let mut style = theme.bright_style();
    if let Some(bg) = theme.surface_alt_color() {
        style = style.bg(bg);
    }
    style
}

/// The mode badge.
///
/// The badge always spells the mode out, so colour is never the only signal.
/// `LIVE` renders in reverse video red and only exists in a build compiled
/// with the gated `live` feature.
fn mode_style(mode: Mode, theme: &ResolvedTheme) -> Style {
    let surfaces = theme.surfaces();
    let palette = theme.theme();
    match mode {
        Mode::Paper => theme.badge_style(surfaces.up_fg, palette.get(ColorRole::Up)),
        Mode::Testnet => theme.badge_style(surfaces.warn_fg, palette.get(ColorRole::Warn)),
        #[cfg(feature = "live")]
        Mode::Live => theme
            .style(ColorRole::Danger)
            .add_modifier(Modifier::REVERSED | Modifier::BOLD),
    }
}

/// The `online`/`offline` word.
fn connection_style(connection: ConnectionState, theme: &ResolvedTheme) -> Style {
    let role = match connection {
        ConnectionState::Online => ColorRole::Up,
        ConnectionState::Offline => ColorRole::Danger,
    };
    let mut style = theme.style(role);
    if let Some(bg) = theme.surface_alt_color() {
        style = style.bg(bg);
    }
    style
}

/// The API version.
fn version_style(theme: &ResolvedTheme) -> Style {
    placeholder_style(theme)
}

/// The zoom marker.
fn zoom_style(theme: &ResolvedTheme) -> Style {
    let surfaces = theme.surfaces();
    theme.badge_style(surfaces.accent_fg, theme.theme().get(ColorRole::Focus))
}

/// The not-yet-populated placeholders.
fn placeholder_style(theme: &ResolvedTheme) -> Style {
    let mut style = theme.style(ColorRole::Muted);
    if let Some(bg) = theme.surface_alt_color() {
        style = style.bg(bg);
    }
    style
}

/// The free-text status message.
fn message_style(theme: &ResolvedTheme) -> Style {
    placeholder_style(theme)
}

/// The UTC clock.
fn clock_style(theme: &ResolvedTheme) -> Style {
    workspace_style(theme)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{FeedHealth, FeedProvider, StatusBar, UtcClock};
    use crate::state::{AppState, Mode};

    fn text_of(line: &ratatui::text::Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn the_clock_formats_as_zero_padded_utc() {
        let clock = UtcClock::new(14, 32, 7).expect("valid clock");
        assert_eq!(clock.label(), "14:32:07 UTC");
        assert_eq!(
            UtcClock::from_seconds_of_day(7).map(UtcClock::label),
            Some("00:00:07 UTC".to_owned())
        );
        assert_eq!(UtcClock::new(24, 0, 0), None);
        assert_eq!(UtcClock::new(0, 60, 0), None);
        assert_eq!(UtcClock::from_seconds_of_day(86_400), None);
    }

    #[test]
    fn the_line_is_always_exactly_the_requested_width() {
        let mut state = AppState::new();
        state.mark_clean();
        for width in [0u16, 1, 4, 12, 20, 40, 80, 120, 200] {
            let line = StatusBar::new(&state).line(width);
            assert_eq!(line.width(), usize::from(width), "width {width}");
        }
        assert_eq!(StatusBar::new(&state).line(0).width(), 0);
    }

    #[test]
    fn narrow_widths_truncate_mandatory_fields_between_characters() {
        let state = AppState::new();
        let line = StatusBar::new(&state).line(10);
        assert_eq!(line.width(), 10);
        let text = text_of(&line);
        assert!(
            text.contains('…'),
            "narrow bars end in an ellipsis: {text:?}"
        );
        assert!(!text.is_empty());
    }

    #[test]
    fn paper_and_testnet_are_spelled_out_with_distinct_badges() {
        let mut state = AppState::new();
        state.apply_health(&ap_api::HealthResponse::ready(
            "algopal",
            ap_core::enums::OperationalMode::Paper,
        ));
        let text = text_of(&StatusBar::new(&state).line(200));
        assert!(text.contains("PAPER"), "{text}");
        assert!(!text.contains("TESTNET"), "{text}");
        assert!(!text.contains("LIVE"), "{text}");

        state.apply_health(&ap_api::HealthResponse::ready(
            "algopal",
            ap_core::enums::OperationalMode::Testnet,
        ));
        let text = text_of(&StatusBar::new(&state).line(200));
        assert!(text.contains("TESTNET"), "{text}");
        assert!(!text.contains("PAPER"), "{text}");
        assert_eq!(state.status().mode, Mode::Testnet);
    }

    #[test]
    fn every_feed_state_has_a_distinct_glyph() {
        let glyphs: Vec<&str> = [
            FeedHealth::Live,
            FeedHealth::Stale,
            FeedHealth::Down,
            FeedHealth::Unknown,
        ]
        .iter()
        .map(|health| health.glyph())
        .collect();
        let mut deduped = glyphs.clone();
        deduped.sort_unstable();
        deduped.dedup();
        assert_eq!(glyphs.len(), deduped.len(), "glyphs must be distinct");
        assert_eq!(FeedProvider::ALL.len(), 4);
    }
}
