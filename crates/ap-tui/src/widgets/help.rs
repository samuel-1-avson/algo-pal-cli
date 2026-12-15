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

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::theme::{ColorRole, ResolvedTheme, active as active_theme};

/// The block title.
const TITLE: &str = " Help · F1 / ? / Esc close ";

/// Widest the overlay grows, so it stays readable on an ultrawide terminal.
const MAX_WIDTH: u16 = 96;
/// Tallest the overlay grows; the full content fits at this height.
const MAX_HEIGHT: u16 = 52;
/// Horizontal margin from the viewport edge.
const MARGIN_X: u16 = 2;
/// Vertical margin from the viewport edge.
const MARGIN_Y: u16 = 1;

/// One row of the reference, before it is painted with a theme.
enum Row {
    /// The overlay headline.
    Title(&'static str),
    /// A de-emphasised hint line.
    Hint(&'static str),
    /// A blank spacer followed by a section heading.
    Section(&'static str),
    /// An aligned key column and its description.
    Entry(&'static str, &'static str),
}

/// The reference's text, in reading order.
static LAYOUT: &[Row] = &[
    Row::Title(" QUANT//OS · keyboard reference"),
    Row::Hint(" Esc closes · q quit · Ctrl+K palette · : command line"),
    Row::Section(" Workspaces"),
    Row::Entry("r/m/e/i/g", "research / markets / exec / intel / gov"),
    Row::Entry("] / [", "next / previous workspace"),
    Row::Section(" Focus"),
    Row::Entry("h j k l", "focus left / down / up / right"),
    Row::Entry("Left / Right", "focus left / right"),
    Row::Entry("Tab / Shift+Tab", "focus next / previous pane"),
    Row::Section(" Tiling"),
    Row::Entry("z", "zoom the focused pane"),
    Row::Entry("s", "swap with the next pane"),
    Row::Entry("Alt+h j k l", "move the focused pane"),
    Row::Entry("Ctrl+arrows", "resize the nearest split"),
    Row::Entry("Ctrl+T", "open a new tab"),
    Row::Entry("Ctrl+PgUp/PgDn", "previous / next tab"),
    Row::Section(" Panes"),
    Row::Entry("PgUp / PgDn", "scroll the focused pane"),
    Row::Entry("Up / Down", "select the previous / next row"),
    Row::Entry("mouse click", "focus a pane and select its row"),
    Row::Entry("mouse drag", "resize a split"),
    Row::Entry("wheel", "scroll the pane under the cursor"),
    Row::Section(" Data and overlays"),
    Row::Entry("F5 / F7", "refresh health / export HTML tearsheet"),
    Row::Entry("F1 or ?", "toggle this help"),
    Row::Entry("Enter, :candles", "load history · ,/. crosshair · :sql"),
    Row::Entry("t/c/o/p/f", "theme / chart / overlays / layout / MTF"),
    Row::Entry("1-5", "chart timeframe: 1m / 5m / 15m / 1h / 1d"),
    Row::Entry("Shift+↑/↓", "chart timeframe: longer / shorter"),
    Row::Entry("F4 or :theme", "display modal: theme, toggles, venues"),
    Row::Entry(":theme save", "write the theme to tui.toml"),
    Row::Entry(
        "Alt+f/o/b",
        "strategies: filter / sort / bars (Intelligence)",
    ),
    Row::Entry("q or Ctrl+C", "quit"),
    Row::Section(" Markets"),
    Row::Entry("Alt+g", "watchlist filter: all / crypto / fx / cmd / eq"),
    Row::Entry("n / d", "star the row / show starred rows only"),
    Row::Entry("y", "copy the chart, report, or log"),
    Row::Section(" Shell chrome"),
    Row::Entry("b / v / F2", "nav rail / venue clock / telemetry"),
    Row::Entry("Ctrl+O / Ctrl+J", "exec log / AI terminal (Phase 6)"),
    Row::Entry(": then Tab / Up", "complete the ghost text / history"),
    Row::Entry(":header :ascii", "block-clock header / 7-bit glyphs"),
    Row::Hint(" Scroll with PgUp / PgDn, Up / Down or the wheel · Esc closes"),
];

/// The overlay content, one entry per line, painted with `theme`.
///
/// Styles are resolved here rather than cached, so the overlay follows the
/// active theme and the terminal's colour capability.
#[must_use]
pub fn content(theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let mut lines = Vec::with_capacity(line_count());
    for row in LAYOUT {
        match row {
            Row::Title(text) => lines.push(Line::styled(*text, theme.bright_style())),
            Row::Hint(text) => lines.push(Line::styled(*text, theme.style(ColorRole::Muted))),
            Row::Section(title) => {
                lines.push(Line::default());
                lines.push(Line::styled(
                    *title,
                    theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
                ));
            }
            Row::Entry(keys, description) => lines.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(format!("{keys:<16}"), theme.keycap_style()),
                Span::styled(*description, theme.style(ColorRole::Fg)),
            ])),
        }
    }
    lines
}

/// Number of content lines.
#[must_use]
pub fn line_count() -> usize {
    LAYOUT
        .iter()
        .map(|row| match row {
            Row::Section(_) => 2,
            Row::Title(_) | Row::Hint(_) | Row::Entry(_, _) => 1,
        })
        .sum()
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
        let lines = content(theme);
        let scroll = usize::from(self.scroll).min(lines.len().saturating_sub(inner_height));
        let offset = u16::try_from(scroll).unwrap_or(u16::MAX);

        frame.render_widget(Clear, popup);
        let paragraph = Paragraph::new(Text::from(lines))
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
    use crate::theme::{ResolveOptions, ResolvedTheme, Theme, ThemeName, resolve};
    use ratatui::layout::Rect;

    /// Any fully coloured theme: the text itself is style-independent.
    fn test_theme() -> ResolvedTheme {
        resolve(
            Theme::builtin(ThemeName::Obsidian),
            ResolveOptions::default(),
        )
    }

    #[test]
    fn the_overlay_is_centred_and_capped() {
        let small = area(Rect::new(0, 0, 80, 24));
        assert_eq!(small, Rect::new(2, 1, 76, 22));

        let large = area(Rect::new(0, 0, 200, 60));
        assert_eq!(large, Rect::new(52, 4, 96, 52));

        // Degenerate viewports fall back to the whole area instead of
        // producing a zero-sized popup.
        assert_eq!(area(Rect::new(0, 0, 1, 1)), Rect::new(0, 0, 1, 1));
        assert_eq!(area(Rect::new(0, 0, 0, 0)), Rect::new(0, 0, 0, 0));
    }

    #[test]
    fn the_content_documents_every_layer_and_fits_the_large_overlay() {
        let theme = test_theme();
        let lines = content(&theme);
        let text: String = lines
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
        assert_eq!(line_count(), lines.len());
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
        let theme = test_theme();
        let inner_width = usize::from(area(Rect::new(0, 0, 80, 24)).width) - 2;
        for line in content(&theme) {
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
