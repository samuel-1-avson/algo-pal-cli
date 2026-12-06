//! Pure rendering: `AppState` → one ratatui frame.
//!
//! The function only writes widgets into the frame's buffer. It performs no
//! I/O, takes no locks, and never waits, so it behaves identically under
//! `CrosstermBackend` and `TestBackend`.
//!
//! Every rectangle comes from `AppState::frame_regions` and
//! `AppState::geometry`, the same two functions the mouse hit-test uses
//! (`TARGET_ARCHITECTURE` §9.1). Layout for the foundation, top to bottom:
//!
//! ```text
//! status bar (1 row)
//! optional tab bar (1 row, only when the workspace has more than one tab)
//! nav rail (5 cols) │ split tree body
//! footer hints (1 row)
//! ```

// The module and its central function intentionally share a name.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use crate::layout::PaneRect;
use crate::state::{AppState, ConnectionState, Mode, PaneState, StatusState, Workspace};

/// Draws the whole interface for `state` into `frame`.
pub fn render(frame: &mut Frame<'_>, state: &AppState) {
    let regions = state.frame_regions();

    render_status_bar(frame, regions.status, state);
    if let Some(tabs) = regions.tabs {
        render_tab_bar(frame, tabs, state);
    }
    render_rail(frame, regions.rail, state.workspace());
    render_body(frame, state);
    render_footer(frame, regions.footer, state);

    if state.help_visible() {
        render_help(frame, frame.area());
    }
}

/// The split tree: one bordered pane per solved pane rectangle.
fn render_body(frame: &mut Frame<'_>, state: &AppState) {
    let geometry = state.geometry();
    for rect in &geometry.panes {
        let Some(pane) = state.pane(rect.pane) else {
            continue;
        };
        render_pane(frame, rect, pane, state.focus() == pane.id, state.zoomed());
    }
}

/// One placeholder pane with a focused or unfocused border.
fn render_pane(
    frame: &mut Frame<'_>,
    rect: &PaneRect,
    pane: &PaneState,
    focused: bool,
    zoomed: bool,
) {
    let border = if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let title = if zoomed && focused {
        format!(" {} · zoom ", pane.title)
    } else {
        format!(" {} ", pane.title)
    };
    let block = Block::bordered()
        .title(Line::from(title))
        .border_style(border);

    let mut lines =
        vec![Line::from("pane placeholder").style(Style::default().fg(Color::DarkGray))];
    if pane.scroll > 0 {
        lines.push(Line::from(format!("scroll {}", pane.scroll)));
    }
    if let Some(row) = pane.selected_row {
        lines.push(Line::styled(
            format!("row {row}"),
            Style::default().add_modifier(Modifier::REVERSED),
        ));
    }
    frame.render_widget(Paragraph::new(lines).block(block), rect.area);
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

/// The workspace tab strip, rendered only when a workspace has several tabs.
fn render_tab_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let mut spans = Vec::with_capacity(state.tab_count() * 2);
    for index in 0..state.tab_count() {
        let name = state.tab_name_at(index).unwrap_or_default();
        let style = if index == state.active_tab() {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        spans.push(Span::styled(format!(" {} {name} ", index + 1), style));
        spans.push(Span::raw(" "));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The single-line status bar: app name, workspace, mode badge, connection,
/// API version, zoom state, and the last status message.
fn render_status_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let status = state.status();
    let mut spans = vec![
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
    ];
    if state.zoomed() {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            "ZOOM",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::raw("   F1 help · q quit"));
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The bottom hint line.
fn render_footer(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let hint = if state.tab_count() > 1 {
        format!(
            " tab {} · z zoom · s swap · Alt+hjkl move · Ctrl+←→↑↓ resize · F1 help",
            state.tab_name()
        )
    } else {
        " : command   z zoom   s swap   Alt+hjkl move   Ctrl+←→↑↓ resize   F1 help".to_owned()
    };
    frame.render_widget(
        Paragraph::new(Line::from(hint)).style(Style::default().fg(Color::DarkGray)),
        area,
    );
}

/// A centred help overlay; Phase 4 task T03 grows this into the full help pane.
fn render_help(frame: &mut Frame<'_>, area: Rect) {
    let [_, middle, _] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(18),
        Constraint::Fill(1),
    ])
    .areas(area);
    let [_, popup, _] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(56),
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
        Line::from("  h/j/k/l           focus pane in a direction"),
        Line::from("  Tab / Shift+Tab   focus next / previous pane"),
        Line::from("  ] / [             next / previous workspace"),
        Line::from(""),
        Line::from("Tiling"),
        Line::from("  z                 zoom focused pane"),
        Line::from("  s                 swap with next pane"),
        Line::from("  Alt+h/j/k/l       move pane"),
        Line::from("  Ctrl+←→↑↓         resize split"),
        Line::from("  Ctrl+T / PgUp PgDn tabs"),
        Line::from(""),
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
