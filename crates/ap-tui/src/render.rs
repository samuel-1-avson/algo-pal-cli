//! Pure rendering: `AppState` → one ratatui frame.
//!
//! The function only writes widgets into the frame's buffer. It performs no
//! I/O, takes no locks, reads no clock, and never waits, so it behaves
//! identically under `CrosstermBackend` and `TestBackend`.
//!
//! Every rectangle comes from `AppState::frame_regions` and
//! `AppState::geometry`, the same two functions the mouse hit-test uses
//! (`TARGET_ARCHITECTURE` §9.1). Layout for the foundation, top to bottom:
//!
//! ```text
//! status bar (1 row)          widgets::status
//! optional tab bar (1 row, only when the workspace has more than one tab)
//! nav rail (5 cols) │ split tree body
//! footer hints (1 row)
//! toasts (up to 3 rows, bottom right, above the footer)
//! help overlay (modal, painted last)
//! ```

// The module and its central function intentionally share a name.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use crate::layout::PaneRect;
use crate::state::{AppState, PaneState, Workspace};
use crate::widgets::help::HelpView;
use crate::widgets::status::StatusBar;
use crate::widgets::{cmdline, palette, toast};

/// Draws the whole interface for `state` into `frame`.
pub fn render(frame: &mut Frame<'_>, state: &AppState) {
    let regions = state.frame_regions();

    StatusBar::new(state).render(frame, regions.status);
    if let Some(tabs) = regions.tabs {
        render_tab_bar(frame, tabs, state);
    }
    render_rail(frame, regions.rail, state.workspace());
    render_body(frame, state);
    if state.command_line_visible() {
        cmdline::render(frame, regions.footer, state);
    } else {
        render_footer(frame, regions.footer, state);
    }

    // Toasts sit above pane content but below the modal surfaces, so a toast
    // can never punch a hole through help or the palette.
    toast::render(frame, frame.area(), regions.footer, state.toasts());
    if state.help_visible() {
        HelpView::new(state.help_scroll()).render(frame, frame.area());
    }
    palette::render(frame, state);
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

/// The bottom hint line.
fn render_footer(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let hint = if state.tab_count() > 1 {
        format!(
            " tab {} · z zoom · s swap · Alt+hjkl move · Ctrl+←→↑↓ resize · Ctrl+K palette · F1 help",
            state.tab_name()
        )
    } else {
        " : command   Ctrl+K palette   z zoom   s swap   Alt+hjkl move   F1 help".to_owned()
    };
    frame.render_widget(
        Paragraph::new(Line::from(hint)).style(Style::default().fg(Color::DarkGray)),
        area,
    );
}
