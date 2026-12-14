//! The always-visible, single-line status bar: three zones, one row.
//!
//! ```text
//!  ◈ QUANT//OS  PAPER │ Markets │ BTC/USD 115.25 ▲+2.41% 24h │ ●HL ◐KR │ api 0.1.0 online   [Obsidian] │ NY 09:32 ● OPEN │ 14:32:07 UTC [KILL]
//! └──────────────── left: identity · mode · context ─────────────────┘   └──────────── right: theme · venue · UTC · kill ────────┘
//! ```
//!
//! Ports the web `TopStatusBar`: identity plate and mode badge on the left,
//! symbol pulse, provider dots and health in the middle, and the dual
//! UTC + venue clock with the session tag on the right. `[KILL]` is pinned to
//! the last six cells at every width from 24 columns up; the web bar clips it
//! at 1280 px, this one never does (`TUI_WEB_PARITY_PLUS_PLAN` §1).
//!
//! Every field has a drop priority shared across both zones. Identity, mode,
//! and workspace are mandatory; the rest are dropped highest-number first
//! until the line fits, so the bar stays one readable line from 240 columns
//! down to a narrow terminal and the right edge never clips.
//!
//! The bar reads no clock: [`UtcClock`] and the venue reading are injected
//! into state by the shell and evaluated by the reducer, so a frame is
//! reproducible in a test.

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::state::{AppState, ConnectionState, Mode, StatusState};
use crate::theme::{ColorRole, Movement, ResolvedTheme, active as active_theme};
use crate::widgets::clock::MarketSessionStatus;
use crate::widgets::{elide, sanitize, text_width};
use crate::workspaces::daemon_panes::usd;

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
    /// The merged public tape (`algopal tape`, `--live --universe`).
    Tape,
    /// FX rates for the reporting currency.
    Oanda,
    /// Yahoo Finance, behind the unofficial-sources feature.
    Yahoo,
}

impl FeedProvider {
    /// Every provider, in display order.
    pub const ALL: [Self; 5] = [
        Self::Hyperliquid,
        Self::Kraken,
        Self::Tape,
        Self::Oanda,
        Self::Yahoo,
    ];

    /// The two-letter tag used in the bar (`HL`, `KR`, `FX`, `YF`).
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Hyperliquid => "HL",
            Self::Kraken => "KR",
            Self::Tape => "TP",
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
            Self::Tape => "Public tape",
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

/// Width of the pinned kill-switch control.
pub const KILL_WIDTH: u16 = 6;
/// Narrowest bar that still reserves the kill-switch control.
pub const KILL_MIN_BAR_WIDTH: u16 = 24;

/// The cells of the pinned `[KILL]` control inside `status`, if drawn.
///
/// The render pass and the mouse hit-test both use this, so a click on the
/// visible control always lands.
#[must_use]
pub fn kill_switch_area(status: Rect) -> Option<Rect> {
    (status.width >= KILL_MIN_BAR_WIDTH && status.height > 0).then(|| {
        Rect::new(
            status.right().saturating_sub(KILL_WIDTH),
            status.y,
            KILL_WIDTH,
            1,
        )
    })
}

/// Which side of the bar a field belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Zone {
    Left,
    Right,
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
        let bar_bg = theme.surface_alt_style();
        let kill = kill_switch_area(Rect::new(0, 0, width, 1)).map(|_| kill_segment(theme));
        // The control plus one gap cell in front of it.
        let reserve = kill.as_ref().map_or(0, |kill| kill.width.saturating_add(1));
        let budget = width.saturating_sub(reserve);

        let fields = self.fields(theme);
        let level = fit(&fields, budget);

        let (left_width, right_width, used) = zone_widths(&fields, &level);
        let mut left: Vec<Segment> = Vec::new();
        let mut right: Vec<Segment> = Vec::new();
        for (index, field) in fields.into_iter().enumerate() {
            let Some(variant) = level[index] else {
                continue;
            };
            let Some(segment) = field.variants.into_iter().nth(variant) else {
                continue;
            };
            match field.zone {
                Zone::Left => left.push(segment),
                Zone::Right => right.push(segment),
            }
        }

        // The free-text status message takes what is left in the gap.
        let message = sanitize(self.state.status().message.trim());
        let mut left_width = left_width;
        if !message.is_empty() {
            let separator = if left.is_empty() { 0 } else { SEPARATOR_WIDTH };
            let remaining = budget
                .saturating_sub(used)
                .saturating_sub(separator)
                .saturating_sub(1);
            if remaining >= MIN_MESSAGE_WIDTH {
                let text = elide(&message, usize::from(remaining));
                if !text.is_empty() {
                    let segment = Segment::styled(text, message_style(theme));
                    left_width = left_width
                        .saturating_add(separator)
                        .saturating_add(segment.width);
                    left.push(segment);
                }
            }
        }

        let mut spans = join(&left, theme);
        let available = if right.is_empty() {
            budget
        } else {
            budget.saturating_sub(right_width).saturating_sub(1)
        };
        if left_width > available {
            spans = truncate_spans(spans, available);
        }
        let left_drawn = u16::try_from(spans_width(&spans)).unwrap_or(available);
        let right_spans = join(&right, theme);
        let right_drawn = u16::try_from(spans_width(&right_spans)).unwrap_or(0);
        let gap = budget
            .saturating_sub(left_drawn)
            .saturating_sub(right_drawn);
        push_padding(&mut spans, gap, bar_bg);
        spans.extend(right_spans);
        if let Some(kill) = kill {
            push_padding(&mut spans, 1, bar_bg);
            spans.extend(kill.spans);
        }

        let mut line = Line::from(spans);
        if line.width() > usize::from(width) {
            line = Line::from(truncate_spans(line.spans, width));
        }
        let drawn = u16::try_from(line.width()).unwrap_or(width);
        if drawn < width {
            let mut spans = line.spans;
            push_padding(&mut spans, width - drawn, bar_bg);
            line = Line::from(spans);
        }
        line
    }

    /// Every structured field with its zone, drop priority, and its forms
    /// from widest to most compact, left to right within each zone.
    ///
    /// A flat list of declarations in display order; splitting it would
    /// scatter the bar's reading order across helpers.
    #[allow(clippy::too_many_lines)]
    fn fields(self, theme: &ResolvedTheme) -> Vec<Field> {
        let status = self.state.status();
        let chrome = self.state.chrome();
        let mut fields = Vec::with_capacity(14);

        let identity = |plate: &'static str| {
            let mut spans = vec![Span::styled(plate, app_style(theme))];
            spans.push(Span::styled(" ", theme.surface_alt_style()));
            spans.push(Span::styled(
                format!(" {} ", status.mode.badge()),
                mode_style(status.mode, theme),
            ));
            if chrome.halted {
                spans.push(Span::styled(" ", theme.surface_alt_style()));
                spans.push(Span::styled(" HALTED ", halted_style(theme)));
            }
            Segment::new(spans)
        };
        fields.push(Field::new(
            Zone::Left,
            PRIORITY_MANDATORY,
            vec![identity(IDENTITY), identity(IDENTITY_COMPACT)],
        ));
        let workspace = self.state.workspace();
        fields.push(Field::new(
            Zone::Left,
            PRIORITY_MANDATORY,
            vec![
                Segment::styled(workspace.label(), workspace_style(theme)),
                Segment::styled(workspace.badge().to_string(), workspace_style(theme)),
            ],
        ));
        if self.state.zoomed() {
            fields.push(Field::one(
                Zone::Left,
                PRIORITY_ZOOM,
                Segment::styled("ZOOM", zoom_style(theme)),
            ));
        }
        if let Some(variants) = self.pulse_variants(theme) {
            fields.push(Field::new(Zone::Left, PRIORITY_PULSE, variants));
        }
        if !status.feeds.is_empty() {
            fields.push(Field::new(
                Zone::Left,
                PRIORITY_FEEDS,
                vec![
                    feeds_segment(status, theme, true),
                    feeds_segment(status, theme, false),
                ],
            ));
        }
        fields.push(Field::new(
            Zone::Left,
            PRIORITY_HEALTH,
            vec![
                health_segment(status, theme, true),
                health_segment(status, theme, false),
            ],
        ));
        fields.push(Field::one(
            Zone::Left,
            PRIORITY_EQUITY,
            self.equity_segment(theme),
        ));
        fields.push(Field::one(
            Zone::Left,
            PRIORITY_RISK,
            Segment::styled(RISK_PLACEHOLDER, placeholder_style(theme)),
        ));
        fields.push(Field::one(
            Zone::Left,
            PRIORITY_AGENTS,
            Segment::styled(AGENTS_PLACEHOLDER, placeholder_style(theme)),
        ));

        fields.push(Field::one(
            Zone::Right,
            PRIORITY_THEME,
            Segment::styled(
                format!("[{}]", theme.theme().label()),
                placeholder_style(theme),
            ),
        ));
        fields.push(Field::new(
            Zone::Right,
            PRIORITY_VENUE,
            self.venue_variants(theme),
        ));
        if let Some(reading) = chrome
            .clock
            .as_ref()
            .filter(|reading| reading.venue == chrome.venue)
        {
            fields.push(Field::one(
                Zone::Right,
                PRIORITY_SESSION_DETAIL,
                Segment::styled(reading.session.detail.clone(), placeholder_style(theme)),
            ));
        }
        fields.push(Field::one(
            Zone::Right,
            PRIORITY_CLOCK,
            self.clock_segment(theme),
        ));
        fields
    }

    /// The account's equity while the daemon reports it.
    fn equity_segment(self, theme: &ResolvedTheme) -> Segment {
        let link = self.state.daemon_link();
        match link.live().map(|daemon| &daemon.risk) {
            Some(Ok(risk)) => {
                Segment::styled(format!("EQ {}", usd(risk.equity)), workspace_style(theme))
            }
            _ => Segment::styled(EQUITY_PLACEHOLDER, placeholder_style(theme)),
        }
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

    /// `NY 09:32 ● OPEN` then `NY ● OPEN`, or `NY --:-- ◌ SYNC` before the
    /// first reading.
    fn venue_variants(self, theme: &ResolvedTheme) -> Vec<Segment> {
        let chrome = self.state.chrome();
        let code = chrome.venue.short_code();
        let Some(reading) = chrome
            .clock
            .as_ref()
            .filter(|reading| reading.venue == chrome.venue)
        else {
            return vec![
                Segment::new(vec![
                    Span::styled(format!("{code} --:-- "), clock_style(theme)),
                    Span::styled("◌ SYNC", placeholder_style(theme)),
                ]),
                Segment::new(vec![
                    Span::styled(format!("{code} "), clock_style(theme)),
                    Span::styled("◌ SYNC", placeholder_style(theme)),
                ]),
            ];
        };
        let (glyph, role) = session_mark(reading.session.status);
        let tag = Span::styled(
            format!("{glyph} {}", reading.session.status.short_label()),
            on_bar(theme, theme.style(role)),
        );
        vec![
            Segment::new(vec![
                Span::styled(
                    format!("{code} {} ", reading.local.hhmm()),
                    clock_style(theme),
                ),
                tag.clone(),
            ]),
            Segment::new(vec![
                Span::styled(format!("{code} "), clock_style(theme)),
                tag,
            ]),
        ]
    }

    /// `BTC/USD 115.25 ▲+2.41% 24h`, then `BTC/USD ▲+2.41%`, for the active
    /// symbol when one exists.
    fn pulse_variants(self, theme: &ResolvedTheme) -> Option<Vec<Segment>> {
        let pulse = self.state.chrome().pulse.as_ref()?;
        let symbol = Span::styled(pulse.symbol.clone(), workspace_style(theme));
        let change = pulse.change_pct.map(|change| {
            let movement = movement_of(change);
            Span::styled(
                format!(" {}{:+.2}%", movement.glyph(), change),
                on_bar(theme, theme.style(movement.role())),
            )
        });
        let mut full = vec![symbol.clone()];
        if let Some(last) = pulse.last {
            full.push(Span::styled(
                format!(" {last}"),
                on_bar(theme, theme.style(ColorRole::Fg)),
            ));
        }
        if let Some(change) = change.clone() {
            full.push(change);
            full.push(Span::styled(
                format!(" {}", pulse.change_window),
                placeholder_style(theme),
            ));
        }
        let mut compact = vec![symbol];
        compact.extend(change);
        Some(vec![Segment::new(full), Segment::new(compact)])
    }
}

/// One bar field: its zone, drop priority, and forms from widest to most
/// compact.
struct Field {
    zone: Zone,
    priority: u8,
    variants: Vec<Segment>,
}

impl Field {
    fn new(zone: Zone, priority: u8, variants: Vec<Segment>) -> Self {
        Self {
            zone,
            priority,
            variants,
        }
    }

    fn one(zone: Zone, priority: u8, segment: Segment) -> Self {
        Self::new(zone, priority, vec![segment])
    }
}

/// Widths of the left zone, the right zone, and the whole line (with the
/// one-cell gap) for the chosen variants.
fn zone_widths(fields: &[Field], level: &[Option<usize>]) -> (u16, u16, u16) {
    let zone_width = |zone: Zone| {
        let mut used = 0_u16;
        let mut count = 0_u16;
        for (field, variant) in fields.iter().zip(level) {
            let Some(variant) = variant else {
                continue;
            };
            if field.zone != zone {
                continue;
            }
            if count > 0 {
                used = used.saturating_add(SEPARATOR_WIDTH);
            }
            used = used.saturating_add(field.variants[*variant].width);
            count += 1;
        }
        used
    };
    let left = zone_width(Zone::Left);
    let right = zone_width(Zone::Right);
    let gap = u16::from(right > 0);
    (left, right, left.saturating_add(gap).saturating_add(right))
}

/// Chooses each field's form so the line fits `budget` cells.
///
/// `level[i]` is the variant in use (0 = full form); `None` = dropped. The
/// lowest-priority optional field degrades first, wherever it sits: it
/// switches to its next compact form and is dropped only when it has none
/// left, so a long workspace label cannot evict health or the clock while
/// lower-value placeholders stay behind. With every optional field gone,
/// mandatory fields compact from the right (workspace before identity) but
/// are never dropped: the mode badge always stays on screen.
fn fit(fields: &[Field], budget: u16) -> Vec<Option<usize>> {
    let mut level: Vec<Option<usize>> = vec![Some(0); fields.len()];
    while zone_widths(fields, &level).2 > budget {
        let optional = fields
            .iter()
            .enumerate()
            .filter(|(index, field)| level[*index].is_some() && field.priority > PRIORITY_MANDATORY)
            .max_by_key(|(_, field)| field.priority)
            .map(|(index, _)| index);
        let mandatory = || {
            fields
                .iter()
                .enumerate()
                .rev()
                .find(|(index, field)| {
                    field.priority == PRIORITY_MANDATORY
                        && level[*index].is_some_and(|variant| variant + 1 < field.variants.len())
                })
                .map(|(index, _)| index)
        };
        let Some(victim) = optional.or_else(mandatory) else {
            break;
        };
        level[victim] = level[victim]
            .map(|variant| variant + 1)
            .filter(|next| *next < fields[victim].variants.len());
    }
    level
}

/// The identity plate.
const IDENTITY: &str = " ◈ QUANT//OS ";
/// The identity plate on a very narrow bar.
const IDENTITY_COMPACT: &str = " ◈ ";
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
/// The UTC clock: the last optional field to go.
const PRIORITY_CLOCK: u8 = 5;
/// API version and connection state (compacts to the connection word).
const PRIORITY_HEALTH: u8 = 10;
/// Zoom marker.
const PRIORITY_ZOOM: u8 = 15;
/// Per-provider feed health (compacts to the four glyphs, provider order).
const PRIORITY_FEEDS: u8 = 30;
/// The venue clock and session tag (compacts to the tag).
const PRIORITY_VENUE: u8 = 40;
/// The active symbol's price and change (compacts to the change).
const PRIORITY_PULSE: u8 = 45;
/// The active theme tag.
const PRIORITY_THEME: u8 = 60;
/// Equity placeholder.
const PRIORITY_EQUITY: u8 = 70;
/// Risk placeholder.
const PRIORITY_RISK: u8 = 80;
/// The venue session countdown.
const PRIORITY_SESSION_DETAIL: u8 = 85;
/// Agent/approval placeholder.
const PRIORITY_AGENTS: u8 = 90;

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
fn join(segments: &[Segment], theme: &ResolvedTheme) -> Vec<Span<'static>> {
    let separator = on_bar(theme, theme.style(ColorRole::Border));
    let mut spans = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(SEPARATOR, separator));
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

/// The direction of a percent change; anything that rounds to `0.00` is flat.
fn movement_of(change: f64) -> Movement {
    if change >= 0.005 {
        Movement::Up
    } else if change <= -0.005 {
        Movement::Down
    } else {
        Movement::Flat
    }
}

/// The `[KILL]` control.
fn kill_segment(theme: &ResolvedTheme) -> Segment {
    Segment::styled("[KILL]", kill_style(theme))
}

/// The session glyph and colour role: never colour alone, the label follows.
const fn session_mark(status: MarketSessionStatus) -> (&'static str, ColorRole) {
    match status {
        MarketSessionStatus::Open => ("●", ColorRole::Up),
        MarketSessionStatus::PreMarket => ("◐", ColorRole::Warn),
        MarketSessionStatus::AfterHours => ("◑", ColorRole::Warn),
        _ => ("○", ColorRole::Muted),
    }
}

/// The health field: API schema version plus the connection word, or the
/// connection word alone in its compact form.
fn health_segment(status: &StatusState, theme: &ResolvedTheme, full: bool) -> Segment {
    let connection = Span::styled(
        status.connection.label(),
        connection_style(status.connection, theme),
    );
    if !full {
        return Segment::new(vec![connection]);
    }
    let version = status
        .api_version
        .as_deref()
        .map_or_else(|| "api ?".to_owned(), |version| format!("api {version}"));
    Segment::new(vec![
        Span::styled(version, version_style(theme)),
        Span::styled(" ", theme.surface_alt_style()),
        connection,
    ])
}

/// The feed field: one glyph-plus-tag chip per provider, or the glyphs
/// alone (fixed provider order, distinct shapes) in its compact form.
fn feeds_segment(status: &StatusState, theme: &ResolvedTheme, full: bool) -> Segment {
    let mut spans = Vec::with_capacity(status.feeds.len() * 2);
    for (index, feed) in status.feeds.iter().enumerate() {
        if index > 0 && full {
            spans.push(Span::styled(" ", theme.surface_alt_style()));
        }
        let text = if full {
            format!("{}{}", feed.health.glyph(), feed.provider.tag())
        } else {
            feed.health.glyph().to_owned()
        };
        spans.push(Span::styled(
            text,
            on_bar(theme, theme.style(feed.health.role())),
        ));
    }
    if full && let Some((from, to)) = status.failover {
        spans.push(Span::styled(" ", theme.surface_alt_style()));
        spans.push(Span::styled(
            format!("{}->{}", from.tag(), to.tag()),
            on_bar(theme, theme.style(ColorRole::Warn)),
        ));
    }
    Segment::new(spans)
}

/// Puts `style` on the bar's background.
fn on_bar(theme: &ResolvedTheme, style: Style) -> Style {
    match theme.surface_alt_color() {
        Some(bg) => style.bg(bg),
        None => style,
    }
}

/// The app-name plate.
fn app_style(theme: &ResolvedTheme) -> Style {
    let surfaces = theme.surfaces();
    theme
        .badge_style(surfaces.accent_fg, theme.theme().get(ColorRole::Accent))
        .add_modifier(Modifier::BOLD)
}

/// The workspace name.
fn workspace_style(theme: &ResolvedTheme) -> Style {
    on_bar(theme, theme.bright_style())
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
        Mode::Paper => theme.badge_style(surfaces.warn_fg, palette.get(ColorRole::Warn)),
        Mode::Testnet => theme.badge_style(surfaces.accent_fg, palette.get(ColorRole::Focus)),
        #[cfg(feature = "live")]
        Mode::Live => theme
            .style(ColorRole::Danger)
            .add_modifier(Modifier::REVERSED | Modifier::BOLD),
    }
}

/// The `HALTED` badge.
fn halted_style(theme: &ResolvedTheme) -> Style {
    let surfaces = theme.surfaces();
    theme
        .badge_style(surfaces.down_fg, theme.theme().get(ColorRole::Danger))
        .add_modifier(Modifier::BOLD)
}

/// The `[KILL]` control: danger text on the bar, bold, never colour alone.
fn kill_style(theme: &ResolvedTheme) -> Style {
    on_bar(theme, theme.style(ColorRole::Danger)).add_modifier(Modifier::BOLD)
}

/// The `online`/`offline` word.
fn connection_style(connection: ConnectionState, theme: &ResolvedTheme) -> Style {
    let role = match connection {
        ConnectionState::Online => ColorRole::Up,
        ConnectionState::Offline => ColorRole::Danger,
    };
    on_bar(theme, theme.style(role))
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
    on_bar(theme, theme.style(ColorRole::Muted))
}

/// The free-text status message.
fn message_style(theme: &ResolvedTheme) -> Style {
    placeholder_style(theme)
}

/// The clocks.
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
    fn a_switch_appears_on_the_bar_as_from_then_to() {
        let mut state = AppState::new();
        state.set_feed_health(FeedProvider::Hyperliquid, FeedHealth::Down);
        state.set_feed_health(FeedProvider::Kraken, FeedHealth::Live);
        state.set_feed_failover(FeedProvider::Hyperliquid, FeedProvider::Kraken);
        let text = text_of(&StatusBar::new(&state).line(200));
        assert!(
            text.contains("HL->KR"),
            "the bar must name the pair that switched: {text}"
        );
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
        assert!(text.contains("QUANT//OS"), "{text}");
        assert!(text.trim_end().ends_with("[KILL]"), "{text}");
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
        assert_eq!(FeedProvider::ALL.len(), 5);
    }
}
