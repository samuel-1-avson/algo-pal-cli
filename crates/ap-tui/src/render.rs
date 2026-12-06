//! Pure rendering: `AppState` → one ratatui frame.
//!
//! The function only writes widgets into the frame's buffer. It performs no
//! I/O, takes no locks, and never waits, so it behaves identically under
//! `CrosstermBackend` and `TestBackend`.
//!
//! Layout for the foundation (`TARGET_ARCHITECTURE` §9.1, simplified):
//!
//! ```text
//! status bar (1 row)
//! nav rail (5 cols) │ main pane (62%) │ side column (38%, two panes)
//! footer hints (1 row)
//! ```

// The module and its central function intentionally share a name.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use crate::state::{AppState, ConnectionState, Mode, PaneState, StatusState, Workspace};

/// Draws the whole interface for `state` into `frame`.
pub fn render(frame: &mut Frame<'_>, state: &AppState) {
    let area = frame.area();
    let [status_area, body_area, footer_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(area);

    render_status_bar(frame, status_area, state);
    render_body(frame, body_area, state);
    render_footer(frame, footer_area);

    if state.help_visible() {
        render_help(frame, area);
    }
}

/// The navigation rail plus the three panes.
fn render_body(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let [rail_area, pane_area] =
        Layout::horizontal([Constraint::Length(5), Constraint::Min(0)]).areas(area);
    render_rail(frame, rail_area, state.workspace());

    let [main_area, side_area] =
        Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)])
            .areas(pane_area);
    let [side_top, side_bottom] =
        Layout::vertical([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(side_area);

    let panes = state.panes();
    if let Some(pane) = panes.first() {
        render_pane(frame, main_area, pane, state.focus() == pane.id);
    }
    if let Some(pane) = panes.get(1) {
        render_pane(frame, side_top, pane, state.focus() == pane.id);
    }
    if let Some(pane) = panes.get(2) {
        render_pane(frame, side_bottom, pane, state.focus() == pane.id);
    }
}

/// One placeholder pane with a focused or unfocused border.
fn render_pane(frame: &mut Frame<'_>, area: Rect, pane: &PaneState, focused: bool) {
    let border = if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let block = Block::bordered()
        .title(Line::from(format!(" {} ", pane.title)))
        .border_style(border);
    let body = Paragraph::new("pane placeholder").style(Style::default().fg(Color::DarkGray));
    frame.render_widget(body.block(block), area);
}

/// The five workspace badges, with the active one highlighted.
fn render_rail(frame: &mut Frame<'_>, area: Rect, active: Workspace) {
    let lines: Vec<Line<'_>> = Workspace::ALL
        .iter()
        .map(|workspace| {
            let style = if *workspace == active {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            Line::styled(format!(" {} ", workspace.badge()), style)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines).block(Block::bordered()), area);
}

/// The single-line status bar: app name, workspace, mode badge, connection,
/// API version, and the last status message.
fn render_status_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let status = state.status();
    let line = Line::from(vec![
        Span::styled(
            " ALGO PAL ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            state.workspace().label(),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(status.mode.badge(), mode_style(status.mode)),
        Span::raw("  "),
        Span::styled(
            status.connection.label(),
            connection_style(status.connection),
        ),
        Span::raw("  "),
        Span::raw(version_label(status)),
        Span::raw("  "),
        Span::raw(status.message.as_str()),
        Span::raw("   F1 help · q quit"),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

/// The bottom hint line.
fn render_footer(frame: &mut Frame<'_>, area: Rect) {
    let line = Line::from(" : command line   ? ask   Ctrl+K palette   F1 help");
    frame.render_widget(
        Paragraph::new(line).style(Style::default().fg(Color::DarkGray)),
        area,
    );
}

/// A centred help overlay; Phase 4 task T03 grows this into the full help pane.
fn render_help(frame: &mut Frame<'_>, area: Rect) {
    let [_, middle, _] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(13),
        Constraint::Fill(1),
    ])
    .areas(area);
    let [_, popup, _] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(54),
        Constraint::Fill(1),
    ])
    .areas(middle);

    frame.render_widget(Clear, popup);
    let lines = vec![
        Line::from("Workspaces"),
        Line::from("  r research   m markets   e execution"),
        Line::from("  i intelligence   g governance"),
        Line::from(""),
        Line::from("Navigation"),
        Line::from("  Tab / Shift+Tab   focus next / previous pane"),
        Line::from("  ] / [             next / previous workspace"),
        Line::from("  F1 or ?           toggle this help"),
        Line::from("  Esc               dismiss"),
        Line::from("  q or Ctrl+C       quit"),
    ];
    let block = Block::bordered()
        .title(Line::from(" Help "))
        .style(Style::default().bg(Color::Black));
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

/// The mode badge style; colour is never the only signal because the badge
/// spells the mode out.
fn mode_style(mode: Mode) -> Style {
    match mode {
        Mode::Paper => Style::default()
            .fg(Color::Black)
            .bg(Color::Green)
            .add_modifier(Modifier::BOLD),
        Mode::Testnet => Style::default()
            .fg(Color::Black)
            .bg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    }
}

/// The connection indicator style.
fn connection_style(connection: ConnectionState) -> Style {
    match connection {
        ConnectionState::Online => Style::default().fg(Color::Green),
        ConnectionState::Offline => Style::default().fg(Color::Red),
    }
}

/// `api <version>`, or `api ?` before the first health response.
fn version_label(status: &StatusState) -> String {
    status
        .api_version
        .as_deref()
        .map_or_else(|| "api ?".to_owned(), |version| format!("api {version}"))
}
