//! The `F4` display modal: theme picker with live preview, display toggles, and
//! the venue clock switcher.
//!
//! The modal is a pure projection of [`crate::state::AppState`]. Session text is
//! evaluated from the instant the shell injected into the chrome state, never
//! from a clock read here, so a frame stays reproducible. Keys are routed by
//! [`crate::event::theme_modal_action`]; this module mutates nothing.

// The module is named after its central view.
#![allow(clippy::module_name_repetitions)]

use jiff::Timestamp;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::chrome::{HEADER_CLOCK_MIN, MarketClockReading, TelemetryMode};
use crate::state::{AppState, ThemeModalState};
use crate::theme::{ColorRole, ResolvedTheme, Theme, ThemeName};
use crate::widgets::clock::MarketVenue;
use crate::widgets::{elide, text_width};

/// Widest the modal grows, so it stays readable on an ultrawide terminal.
const MAX_WIDTH: u16 = 96;
/// Tallest the modal grows. Its content is exactly 20 rows, so the whole modal
/// fits an 80×24 terminal with one row of margin above and below.
const MAX_HEIGHT: u16 = 22;
/// Horizontal margin kept on each side of the modal.
const MARGIN_X: u16 = 2;
/// Vertical margin kept above and below the modal.
const MARGIN_Y: u16 = 1;

/// The block title.
const TITLE: &str = " ◈ Display · F4 ";
/// The key hints along the bottom border.
const FOOTER: &str = " ←→ theme · ↵ keep · Esc revert · a g h · v 1-3 venue ";
/// One theme's swatch strip, painted in that theme's accent colour.
const SWATCH: &str = "████████";

/// The modal rectangle for a viewport: centred, at most 96 by 22 cells.
///
/// Degenerate viewports fall back to the whole area, as the help overlay does.
#[must_use]
pub fn area(viewport: Rect) -> Rect {
    let width = viewport
        .width
        .saturating_sub(MARGIN_X.saturating_mul(2))
        .min(MAX_WIDTH);
    let height = viewport
        .height
        .saturating_sub(MARGIN_Y.saturating_mul(2))
        .min(MAX_HEIGHT);
    if width == 0 || height == 0 {
        return viewport;
    }
    Rect::new(
        viewport.x.saturating_add((viewport.width - width) / 2),
        viewport.y.saturating_add((viewport.height - height) / 2),
        width,
        height,
    )
}

/// Draws the modal over the viewport when it is open.
///
/// `theme` is the already-previewed theme, so the modal itself previews live.
/// The modal is painted last, above the palette, on an opaque surface.
pub fn render_with_theme(frame: &mut Frame<'_>, state: &AppState, theme: &ResolvedTheme) {
    let Some(modal) = state.theme_modal() else {
        return;
    };
    let popup = area(frame.area());
    if popup.is_empty() {
        return;
    }

    let bg_style = theme.surface_alt_style();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(Line::from(Span::styled(TITLE, theme.bright_style())))
        .title_bottom(Line::from(Span::styled(
            FOOTER,
            theme.style(ColorRole::Muted),
        )))
        .border_style(theme.style(ColorRole::Focus))
        .style(bg_style);
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    if inner.is_empty() {
        return;
    }

    let lines = content_lines(state, modal, usize::from(inner.width), theme);
    frame.render_widget(Paragraph::new(lines).style(bg_style), inner);
}

/// The modal's rows, top to bottom: themes, display toggles, then venues.
fn content_lines(
    state: &AppState,
    modal: ThemeModalState,
    width: usize,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let chrome = state.chrome();
    let viewport = state.viewport();
    let mut lines = Vec::with_capacity(20);

    lines.push(heading(" Theme", theme));
    lines.extend(
        ThemeName::ALL
            .iter()
            .map(|&name| theme_line(name, modal, theme)),
    );
    lines.push(Line::default());

    let telemetry_on = chrome.telemetry.visible_at(viewport.height);
    let telemetry_note = match chrome.telemetry {
        TelemetryMode::Auto => "auto · shows at 30+ rows",
        TelemetryMode::On => "forced on · shows at 12+ rows",
        TelemetryMode::Off => "forced off",
    };
    let header_fits =
        viewport.width >= HEADER_CLOCK_MIN.0 && viewport.height >= HEADER_CLOCK_MIN.1;
    let header_note = match (chrome.header_clock, header_fits) {
        (false, _) => "hidden",
        (true, true) => "block clock",
        (true, false) => "needs a 160x44 terminal",
    };
    lines.push(heading(" Display", theme));
    lines.push(toggle_line(
        "a",
        "Strict ASCII glyphs",
        chrome.ascii,
        "7-bit output",
        theme,
    ));
    lines.push(toggle_line(
        "g",
        "Telemetry strip",
        telemetry_on,
        telemetry_note,
        theme,
    ));
    lines.push(toggle_line(
        "h",
        "Header block clock",
        chrome.header_clock,
        header_note,
        theme,
    ));
    lines.push(Line::default());

    lines.push(heading(" Clock · venue", theme));
    for (index, venue) in MarketVenue::ALL.iter().copied().enumerate() {
        lines.push(venue_line(
            index,
            venue,
            chrome.venue,
            chrome.instant,
            width,
            theme,
        ));
    }
    lines.push(Line::styled(
        " ● status bar venue · 1 2 3 switch venue",
        theme.style(ColorRole::Muted),
    ));
    lines
}

/// A section heading in the accent colour.
fn heading(text: &'static str, theme: &ResolvedTheme) -> Line<'static> {
    Line::styled(
        text,
        theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
    )
}

/// One theme row: the cursor marker, the label, an accent swatch, and a
/// `current` tag on the theme the modal opened with.
fn theme_line(name: ThemeName, modal: ThemeModalState, theme: &ResolvedTheme) -> Line<'static> {
    let selected = name == modal.cursor;
    let accent = Theme::builtin(name).get(ColorRole::Accent);
    let swatch = theme
        .resolve_rgb(accent)
        .map_or_else(Style::default, |color| Style::default().fg(color));
    let label_style = if selected {
        theme.bright_style().add_modifier(Modifier::BOLD)
    } else {
        theme.style(ColorRole::Fg)
    };
    let current = if name == modal.original {
        "  current"
    } else {
        ""
    };
    Line::from(vec![
        Span::styled(
            if selected { "▸ " } else { "  " },
            theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("{:<18}", name.label()), label_style),
        Span::styled(SWATCH, swatch),
        Span::styled(current, theme.style(ColorRole::Muted)),
    ])
}

/// One on/off row: a key hint, the setting, its state, and a short note.
fn toggle_line(
    key: &str,
    label: &str,
    on: bool,
    note: &str,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let (word, word_style) = if on {
        (
            "ON ",
            theme.style(ColorRole::Up).add_modifier(Modifier::BOLD),
        )
    } else {
        ("OFF", theme.style(ColorRole::Muted))
    };
    Line::from(vec![
        Span::styled(format!("  [{key}] {label:<22}"), theme.style(ColorRole::Fg)),
        Span::styled(word, word_style),
        Span::styled(format!("  {note}"), theme.style(ColorRole::Muted)),
    ])
}

/// One venue row: the status-bar marker, the switch key, the venue, and its
/// local time, session status, regular hours, and session detail.
///
/// The clock comes only from the instant the shell injected. With no instant the
/// row reads `SYNC` rather than a guessed time.
fn venue_line(
    index: usize,
    venue: MarketVenue,
    current: MarketVenue,
    instant: Option<Timestamp>,
    width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let is_current = venue == current;
    let head = format!(
        "{} [{}] {:<5}",
        if is_current { "●" } else { " " },
        index + 1,
        venue.id()
    );
    let body = instant
        .and_then(|now| MarketClockReading::evaluate(now, venue))
        .map_or_else(
            || "--:--  SYNC".to_owned(),
            |reading| {
                format!(
                    "{}  {:<6} {}  {}",
                    reading.local.hhmm(),
                    reading.session.status.short_label(),
                    venue.regular_hours(),
                    reading.session.detail
                )
            },
        );
    let body = elide(&body, width.saturating_sub(text_width(&head) + 1));
    let head_style = if is_current {
        theme.bright_style()
    } else {
        theme.style(ColorRole::Fg)
    };
    Line::from(vec![
        Span::styled(head, head_style),
        Span::styled(format!(" {body}"), theme.style(ColorRole::Muted)),
    ])
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use ratatui::layout::Rect;

    use super::area;

    #[test]
    fn the_modal_is_centred_and_fits_eighty_by_twenty_four() {
        assert_eq!(area(Rect::new(0, 0, 80, 24)), Rect::new(2, 1, 76, 22));
        assert_eq!(area(Rect::new(0, 0, 200, 60)), Rect::new(52, 19, 96, 22));

        // Degenerate viewports fall back to the whole area.
        assert_eq!(area(Rect::new(0, 0, 1, 1)), Rect::new(0, 0, 1, 1));
    }
}
