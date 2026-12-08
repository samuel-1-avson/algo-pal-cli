//! The modal command-palette view (`Ctrl+K`).
//!
//! The view is a pure projection of [`crate::palette`]: filtering and ranking
//! happen there, while this module lays out the popup with a pinned search
//! input header and scrollable grouped entries. Nothing here mutates state or
//! reads a clock.

// The module is named after its central view.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::palette::{self, Entry};
use crate::state::AppState;
use crate::theme::{ColorRole, ResolvedTheme, active as active_theme};
use crate::widgets::{elide, text_width};

/// Paints the palette when it is open using the process-active theme.
pub fn render(frame: &mut Frame<'_>, state: &AppState) {
    render_with_theme(frame, state, active_theme());
}

/// Paints the palette when it is open using an explicit [`ResolvedTheme`].
pub fn render_with_theme(frame: &mut Frame<'_>, state: &AppState, theme: &ResolvedTheme) {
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
        .clamp(1, 26)
        .min(screen.height.max(1));
    let popup = Rect::new(
        screen.x + screen.width.saturating_sub(width) / 2,
        screen.y + 2,
        width,
        height,
    );

    let bg_style = theme.surface_alt_style();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(Line::from(Span::styled(
            " ◈ Command Palette · Ctrl+K ",
            theme.bright_style(),
        )))
        .title_bottom(Line::from(Span::styled(
            " ↑↓ select · ↵ run · Esc close ",
            theme.style(ColorRole::Muted),
        )))
        .border_style(theme.style(ColorRole::Focus))
        .style(bg_style);
    frame.render_widget(Clear, popup);

    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let all_count = palette::entries(state).len();
    let entries = palette::filtered(state);
    let selected = state
        .palette()
        .selected()
        .min(entries.len().saturating_sub(1));

    // Pinned search input + divider when there are at least 3 inner rows.
    let list_area = if inner.height >= 3 {
        let search_area = Rect::new(inner.x, inner.y, inner.width, 1);
        let divider_area = Rect::new(inner.x, inner.y + 1, inner.width, 1);
        frame.render_widget(
            Paragraph::new(search_line(
                state.palette().query(),
                entries.len(),
                all_count,
                usize::from(inner.width),
                theme,
            ))
            .style(bg_style),
            search_area,
        );
        let divider_style = theme.border_strong_color().map_or_else(
            || theme.style(ColorRole::Border),
            |fg| Style::default().fg(fg),
        );
        frame.render_widget(
            Paragraph::new(Line::styled(
                "─".repeat(usize::from(inner.width)),
                divider_style,
            ))
            .style(bg_style),
            divider_area,
        );
        Rect::new(
            inner.x,
            inner.y + 2,
            inner.width,
            inner.height.saturating_sub(2),
        )
    } else {
        inner
    };

    let (lines, selected_line) = if entries.is_empty() {
        (
            vec![Line::styled(
                " No matches. Try a workspace, pane, action, strategy, or theme.",
                theme.style(ColorRole::Muted),
            )],
            0,
        )
    } else {
        entry_lines(&entries, selected, usize::from(list_area.width), theme)
    };
    let visible = usize::from(list_area.height).max(1);
    let scroll = selected_line.saturating_sub(visible.saturating_sub(1));
    let scroll = u16::try_from(scroll).unwrap_or(u16::MAX);

    frame.render_widget(
        Paragraph::new(lines).style(bg_style).scroll((scroll, 0)),
        list_area,
    );
}

/// Builds the pinned search input line with live match counter.
fn search_line(
    query: &str,
    matched: usize,
    total: usize,
    width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let badge = format!(" {matched}/{total} ");
    let badge_width = text_width(&badge);
    let prefix = " ❯ ";
    let prefix_width = text_width(prefix);
    let body_budget = width.saturating_sub(prefix_width + badge_width + 1);

    let (query_span, cursor_span) = if query.is_empty() {
        (
            Span::styled(
                elide(
                    "Search workspaces, panes, actions, strategies, themes…",
                    body_budget,
                ),
                theme.style(ColorRole::Muted),
            ),
            Span::styled("█", theme.style(ColorRole::Focus)),
        )
    } else {
        (
            Span::styled(
                elide(query, body_budget.saturating_sub(1)),
                theme.bright_style(),
            ),
            Span::styled("█", theme.style(ColorRole::Focus)),
        )
    };

    let used = prefix_width + query_span.width() + cursor_span.width();
    let pad = width.saturating_sub(used + badge_width);
    Line::from(vec![
        Span::styled(
            prefix,
            theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
        ),
        query_span,
        cursor_span,
        Span::raw(" ".repeat(pad)),
        Span::styled(badge, theme.style(ColorRole::Muted)),
    ])
}

/// Builds the visible rows, inserting one group heading per section.
fn entry_lines(
    entries: &[Entry],
    selected: usize,
    width: usize,
    theme: &ResolvedTheme,
) -> (Vec<Line<'static>>, usize) {
    let mut lines = Vec::with_capacity(entries.len() + 8);
    let mut group = "";
    let mut selected_line = 0;
    let surfaces = theme.surfaces();
    let selection = if theme.colors_enabled() {
        theme.selection_style().add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    };

    for (index, entry) in entries.iter().enumerate() {
        if entry.group != group {
            group = entry.group;
            lines.push(Line::styled(
                format!(" {group}"),
                theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
            ));
        }
        if index == selected {
            selected_line = lines.len();
        }
        let is_selected = index == selected;
        let marker = if is_selected { "▸ " } else { "  " };
        let label_style = if is_selected {
            selection
        } else {
            theme.style(ColorRole::Fg)
        };
        let detail_style = if is_selected {
            selection
        } else {
            theme.style(ColorRole::Muted)
        };
        let marker_style = if is_selected {
            theme.badge_style(surfaces.accent_fg, theme.theme().get(ColorRole::Focus))
        } else {
            theme.style(ColorRole::Muted)
        };
        let detail_text = format!("  {}", entry.detail);
        let used = text_width(marker) + text_width(&entry.label) + text_width(&detail_text);
        let pad = width.saturating_sub(used);
        lines.push(Line::from(vec![
            Span::styled(marker, marker_style),
            Span::styled(entry.label.clone(), label_style),
            Span::styled(detail_text, detail_style),
            Span::styled(
                " ".repeat(pad),
                if is_selected {
                    selection
                } else {
                    Style::default()
                },
            ),
        ]));
    }
    (lines, selected_line)
}
