//! The `:` command-line view.
//!
//! The line replaces the footer hint while it is open, so it is always visible
//! without taking a pane or a row from the body.

// The module is named after its central view.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::state::AppState;
use crate::theme::{ColorRole, ResolvedTheme, active as active_theme};

/// Paints the command line in the footer row when it is open using the process theme.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    render_with_theme(frame, area, state, active_theme());
}

/// Paints the command line in the footer row using an explicit [`ResolvedTheme`].
pub fn render_with_theme(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    theme: &ResolvedTheme,
) {
    if !state.command_line_visible() || area.height == 0 {
        return;
    }

    let line = state.command_line();
    let surfaces = theme.surfaces();
    let mut spans = vec![
        Span::styled(
            " : ",
            theme.badge_style(surfaces.accent_fg, theme.theme().get(ColorRole::Focus)),
        ),
        Span::styled(line.input().to_owned(), theme.bright_style()),
        Span::styled("█", theme.style(ColorRole::Focus)),
    ];
    if let Some(error) = line.error() {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            error.to_owned(),
            theme.style(ColorRole::Danger),
        ));
    } else {
        spans.push(Span::styled(
            "  ↵ run · Esc close",
            theme.style(ColorRole::Muted),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(theme.surface_alt_style()),
        area,
    );
}
