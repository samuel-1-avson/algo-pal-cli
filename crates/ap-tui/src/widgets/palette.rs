//! The modal command-palette view (`Ctrl+K`).
//!
//! The view is a pure projection of [`crate::palette`]: filtering and ranking
//! happen there, while this module only lays out the popup and paints the
//! selected row. Nothing here mutates state or reads a clock.

// The module is named after its central view.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use crate::palette::{self, Entry};
use crate::state::AppState;

/// Paints the palette when it is open.
pub fn render(frame: &mut Frame<'_>, state: &AppState) {
    if !state.palette_visible() {
        return;
    }

    let screen = frame.area();
    let width = screen
        .width
        .saturating_sub(4)
        .clamp(1, 96)
        .min(screen.width.max(1));
    let height = screen
        .height
        .saturating_sub(4)
        .clamp(1, 24)
        .min(screen.height.max(1));
    let popup = Rect::new(
        screen.x + screen.width.saturating_sub(width) / 2,
        screen.y + 2,
        width,
        height,
    );

    let block = Block::bordered()
        .title(Line::from(" Command Palette · Ctrl+K "))
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));
    frame.render_widget(Clear, popup);

    let entries = palette::filtered(state);
    let selected = state
        .palette()
        .selected()
        .min(entries.len().saturating_sub(1));
    let (lines, selected_line) = if entries.is_empty() {
        (
            vec![Line::styled(
                " No matches. Try a workspace, pane, action, or strategy name.",
                Style::default().fg(Color::DarkGray),
            )],
            0,
        )
    } else {
        entry_lines(&entries, selected)
    };
    let visible = usize::from(height.saturating_sub(2));
    let scroll = selected_line.saturating_sub(visible.saturating_sub(1));
    let scroll = u16::try_from(scroll).unwrap_or(u16::MAX);

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .style(Style::default().bg(Color::Black))
            .scroll((scroll, 0)),
        popup,
    );
}

/// Builds the visible rows, inserting one group heading per section.
///
/// Returns the lines and the index of the selected entry's row so the caller
/// can scroll the popup without letting the highlight leave the viewport.
fn entry_lines(entries: &[Entry], selected: usize) -> (Vec<Line<'static>>, usize) {
    let mut lines = Vec::with_capacity(entries.len() + 8);
    let mut group = "";
    let mut selected_line = 0;
    for (index, entry) in entries.iter().enumerate() {
        if entry.group != group {
            group = entry.group;
            lines.push(Line::styled(
                format!(" {group}"),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if index == selected {
            selected_line = lines.len();
        }
        let style = if index == selected {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(entry.label.clone(), style),
            Span::styled(
                format!("  {}", entry.detail),
                if index == selected {
                    style
                } else {
                    Style::default().fg(Color::DarkGray)
                },
            ),
        ]));
    }
    lines.push(Line::styled(
        " ↑↓ select · Enter run · Esc close",
        Style::default().fg(Color::DarkGray),
    ));
    (lines, selected_line)
}
