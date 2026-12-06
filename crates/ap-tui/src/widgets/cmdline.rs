//! The `:` command-line view.
//!
//! The line replaces the footer hint while it is open, so it is always visible
//! without taking a pane or a row from the body.

// The module is named after its central view.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::state::AppState;

/// Paints the command line in the footer row when it is open.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    if !state.command_line_visible() || area.height == 0 {
        return;
    }

    let line = state.command_line();
    let mut spans = vec![
        Span::styled(
            " : ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(line.input().to_owned()),
    ];
    if let Some(error) = line.error() {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            error.to_owned(),
            Style::default().fg(Color::Red),
        ));
    } else {
        spans.push(Span::styled(
            "  Enter run · Esc close",
            Style::default().fg(Color::DarkGray),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().fg(Color::White)),
        area,
    );
}
