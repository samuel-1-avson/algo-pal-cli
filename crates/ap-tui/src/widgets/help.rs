//! The scrollable `F1` / `?` help overlay.
//!
//! The overlay is the single place that documents the key map. It lists every
//! action reachable from the T01/T02 reducer, tiling, and mouse layers, and it
//! is scrollable because the list is longer than a 24-row terminal.
//!
//! Rendering clears the whole popup rectangle before drawing, so no pane text
//! can show through the overlay. The scroll offset lives in
//! [`crate::state::AppState`] and is clamped here to the content that exists at
//! the current height, never the other way round.

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::items_after_test_module)]

use std::sync::LazyLock;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::theme::{ColorRole, ResolvedTheme, active as active_theme};

/// The block title.
const TITLE: &str = " Help · F1 / ? / Esc close ";

/// Widest the overlay grows, so it stays readable on an ultrawide terminal.
const MAX_WIDTH: u16 = 96;
/// Tallest the overlay grows; the full content fits at this height.
const MAX_HEIGHT: u16 = 50;
/// Horizontal margin from the viewport edge.
const MARGIN_X: u16 = 2;
/// Vertical margin from the viewport edge.
const MARGIN_Y: u16 = 1;

static CONTENT: LazyLock<Vec<Line<'static>>> = LazyLock::new(build);

/// The overlay content, one entry per line.
#[must_use]
pub fn content() -> &'static [Line<'static>] {
    &CONTENT
}

/// Number of content lines.
#[must_use]
pub fn line_count() -> usize {
    CONTENT.len()
}

/// Largest scroll offset the content allows, in lines.
///
/// State clamps to this; rendering clamps further to the visible height, which
/// is only known once the frame is being drawn.
#[must_use]
pub fn max_scroll() -> u16 {
    u16::try_from(line_count().saturating_sub(1)).unwrap_or(u16::MAX)
}

/// The popup rectangle for a viewport: centred, with margins, capped in size.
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

/// The help overlay at one scroll offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelpView {
    scroll: u16,
}

impl HelpView {
    /// Wraps a scroll offset.
    #[must_use]
    pub const fn new(scroll: u16) -> Self {
        Self { scroll }
    }

    /// Draws the overlay over the whole viewport using the active theme.
    ///
    /// The popup is cleared first, then painted with an opaque background, so
    /// the panes underneath cannot leak into it.
    pub fn render(&self, frame: &mut Frame<'_>, viewport: Rect) {
        self.render_with_theme(frame, viewport, active_theme());
    }

    /// Draws the overlay over the whole viewport using an explicit [`ResolvedTheme`].
    pub fn render_with_theme(&self, frame: &mut Frame<'_>, viewport: Rect, theme: &ResolvedTheme) {
        let popup = area(viewport);
        if popup.is_empty() {
            return;
        }
        let bg_style = theme.surface_alt_style();
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(Line::from(Span::styled(TITLE, theme.bright_style())))
            .border_style(theme.style(ColorRole::Focus))
            .style(bg_style);
        let inner_height = usize::from(block.inner(popup).height);
        let scroll = usize::from(self.scroll).min(line_count().saturating_sub(inner_height));
        let offset = u16::try_from(scroll).unwrap_or(u16::MAX);

        frame.render_widget(Clear, popup);
        let paragraph = Paragraph::new(Text::from(CONTENT.to_vec()))
            .block(block)
            .style(bg_style)
            .scroll((offset, 0));
        frame.render_widget(paragraph, popup);
    }
}

/// The overlay geometry at the two reference terminal sizes.
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{area, content, line_count, max_scroll};
    use ratatui::layout::Rect;

    #[test]
    fn the_overlay_is_centred_and_capped() {
        let small = area(Rect::new(0, 0, 80, 24));
        assert_eq!(small, Rect::new(2, 1, 76, 22));

        let large = area(Rect::new(0, 0, 200, 60));
        assert_eq!(large, Rect::new(52, 5, 96, 50));

        // Degenerate viewports fall back to the whole area instead of
        // producing a zero-sized popup.
        assert_eq!(area(Rect::new(0, 0, 1, 1)), Rect::new(0, 0, 1, 1));
        assert_eq!(area(Rect::new(0, 0, 0, 0)), Rect::new(0, 0, 0, 0));
    }

    #[test]
    fn the_content_documents_every_layer_and_fits_the_large_overlay() {
        let text: String = content()
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");

        for needle in [
            "focus next / previous pane",
            "zoom the focused pane",
            "swap with the next pane",
            "resize the nearest split",
            "next tab",
            "scroll the focused pane",
            "mouse drag",
            "refresh health",
            "toggle this help",
            "quit",
        ] {
            assert!(text.contains(needle), "help is missing {needle:?}");
        }
        assert_eq!(line_count(), content().len());
        assert!(max_scroll() >= 1);
    }

    #[test]
    fn the_content_fits_inside_the_large_overlay() {
        let inner_height = usize::from(area(Rect::new(0, 0, 200, 60)).height) - 2;
        assert!(
            line_count() <= inner_height,
            "the whole help should fit at 200x60 without scrolling"
        );
    }

    #[test]
    fn every_line_fits_the_small_overlay_width() {
        let inner_width = usize::from(area(Rect::new(0, 0, 80, 24)).width) - 2;
        for line in content() {
            assert!(
                line.width() <= inner_width,
                "help line too wide for 80 columns: {:?}",
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            );
        }
    }
}

/// Builds the static help text.
fn build() -> Vec<Line<'static>> {
    let mut lines = Vec::with_capacity(40);
    lines.push(Line::styled(
        " QUANT//OS · keyboard reference",
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    ));
    lines.push(Line::styled(
        " Esc closes · q quit · Ctrl+K palette · : command line",
        Style::default().fg(Color::DarkGray),
    ));

    section(&mut lines, " Workspaces");
    entry(
        &mut lines,
        "r/m/e/i/g",
        "research / markets / exec / intel / gov",
    );
    entry(&mut lines, "] / [", "next / previous workspace");

    section(&mut lines, " Focus");
    entry(&mut lines, "h j k l", "focus left / down / up / right");
    entry(&mut lines, "Left / Right", "focus left / right");
    entry(&mut lines, "Tab / Shift+Tab", "focus next / previous pane");

    section(&mut lines, " Tiling");
    entry(&mut lines, "z", "zoom the focused pane");
    entry(&mut lines, "s", "swap with the next pane");
    entry(&mut lines, "Alt+h j k l", "move the focused pane");
    entry(&mut lines, "Ctrl+arrows", "resize the nearest split");
    entry(&mut lines, "Ctrl+T", "open a new tab");
    entry(&mut lines, "Ctrl+PgUp/PgDn", "previous / next tab");

    section(&mut lines, " Panes");
    entry(&mut lines, "PgUp / PgDn", "scroll the focused pane");
    entry(&mut lines, "Up / Down", "select the previous / next row");
    entry(&mut lines, "mouse click", "focus a pane and select its row");
    entry(&mut lines, "mouse drag", "resize a split");
    entry(&mut lines, "wheel", "scroll the pane under the cursor");

    section(&mut lines, " Data and overlays");
    entry(&mut lines, "F5", "refresh health");
    entry(&mut lines, "F1 or ?", "toggle this help");
    entry(
        &mut lines,
        "Enter, :candles",
        "load history · ,/. crosshair · :sql",
    );
    entry(
        &mut lines,
        "t/c/o/p/f",
        "theme / chart / overlays / layout / MTF",
    );
    entry(
        &mut lines,
        "F4 or :theme",
        "display modal: theme, toggles, venues",
    );
    entry(&mut lines, ":theme save", "write the theme to tui.toml");
    entry(
        &mut lines,
        "Alt+f/o/b",
        "strategies: filter / sort / bars (Intelligence)",
    );
    entry(&mut lines, "q or Ctrl+C", "quit");

    section(&mut lines, " Markets");
    entry(
        &mut lines,
        "Alt+g",
        "watchlist filter: all / crypto / fx / cmd / eq",
    );
    entry(&mut lines, "n / d", "star the row / show starred rows only");
    entry(&mut lines, "y", "copy the chart, report, or log");

    section(&mut lines, " Shell chrome");
    entry(
        &mut lines,
        "b / v / F2",
        "nav rail / venue clock / telemetry",
    );
    entry(
        &mut lines,
        "Ctrl+O / Ctrl+J",
        "exec log / AI terminal (Phase 6)",
    );
    entry(
        &mut lines,
        ": then Tab / Up",
        "complete the ghost text / history",
    );
    entry(
        &mut lines,
        ":header :ascii",
        "block-clock header / 7-bit glyphs",
    );

    lines.push(Line::styled(
        " Scroll with PgUp / PgDn, Up / Down or the wheel · Esc closes",
        Style::default().fg(Color::DarkGray),
    ));
    lines
}

/// Adds a blank line and a styled section heading.
fn section(lines: &mut Vec<Line<'static>>, title: &'static str) {
    lines.push(Line::default());
    lines.push(Line::styled(
        title,
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ));
}

/// Adds one key/description row with an aligned key column.
fn entry(lines: &mut Vec<Line<'static>>, keys: &'static str, description: &'static str) {
    lines.push(Line::from(vec![
        Span::raw("   "),
        Span::styled(format!("{keys:<16}"), Style::default().fg(Color::Yellow)),
        Span::styled(description, Style::default().fg(Color::Gray)),
    ]));
}
