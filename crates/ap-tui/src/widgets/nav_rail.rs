//! The workspace navigation rail: compact (5 columns) or labelled (20).
//!
//! Ports the web `WorkspaceNavRail`. The compact rail shows the five
//! workspace letters; the expanded rail shows `1 Research` … `5 Governance`
//! with live counters, then the quick actions at the bottom:
//!
//! ```text
//! ╭ NAV ─────────────╮   ╭───╮
//! │▌1 Research       │   │▌R │
//! │ 2 Markets        │   │ M │
//! │ 3 Execution  2/1 │   │ E │
//! │ 4 Intelligence 3 │   │ I │
//! │ 5 Governance HALT│   │ G!│
//! │                  │   │   │
//! │ ^K Palette       │   │^K │
//! │ ^J AI Term    P6 │   │^J │
//! │ « collapse     b │   │ » │
//! ╰──────────────────╯   ╰───╯
//! ```
//!
//! Counters render only when a daemon reports them; an unattached source
//! shows nothing rather than a made-up zero. [`rail_layout`] is shared by the
//! render pass and the mouse hit-test, so a click always lands on the row
//! that is drawn under it.

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use crate::chrome::RailCounts;
use crate::state::{AppState, Workspace};
use crate::theme::{ColorRole, ResolvedTheme};
use crate::widgets::{elide, text_width};

/// Inner rows needed below the workspace rows for all three quick actions.
const QUICK_ROWS: u16 = 3;

/// Where each rail row sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RailLayout {
    /// Whether the labelled form is drawn.
    pub expanded: bool,
    /// One row per workspace, in [`Workspace::ALL`] order.
    pub workspaces: [Option<Rect>; 5],
    /// The `^K` palette action.
    pub palette: Option<Rect>,
    /// The `^J` AI-terminal action.
    pub ai: Option<Rect>,
    /// The expand/collapse toggle.
    pub toggle: Option<Rect>,
}

/// Solves the rail rows for `area`.
///
/// The bordered block owns the outer ring; workspace rows start at the first
/// inner row, quick actions sit on the last inner rows when there is room
/// for them plus a gap, and the toggle alone takes the last row otherwise.
#[must_use]
pub fn rail_layout(area: Rect, expanded: bool) -> RailLayout {
    let mut layout = RailLayout {
        expanded,
        workspaces: [None; 5],
        palette: None,
        ai: None,
        toggle: None,
    };
    if area.width < 3 || area.height < 3 {
        return layout;
    }
    let inner = Rect::new(area.x + 1, area.y + 1, area.width - 2, area.height - 2);
    let row = |offset: u16| Rect::new(inner.x, inner.y + offset, inner.width, 1);
    for (index, slot) in (0_u16..).zip(layout.workspaces.iter_mut()) {
        if index < inner.height {
            *slot = Some(row(index));
        }
    }
    let workspace_rows = 5_u16;
    if inner.height > workspace_rows + QUICK_ROWS {
        let bottom = inner.height - 1;
        layout.palette = Some(row(bottom - 2));
        layout.ai = Some(row(bottom - 1));
        layout.toggle = Some(row(bottom));
    } else if inner.height > workspace_rows {
        layout.toggle = Some(row(inner.height - 1));
    }
    layout
}

/// The labelled rail entry for one workspace.
const fn entry_label(workspace: Workspace) -> &'static str {
    match workspace {
        Workspace::Research => "Research",
        Workspace::Markets => "Markets",
        Workspace::Execution => "Execution",
        Workspace::Intelligence => "Intelligence",
        Workspace::Governance => "Governance",
    }
}

/// The counter text and role for one workspace, when a source reports it.
fn counter(workspace: Workspace, counts: RailCounts, halted: bool) -> Option<(String, ColorRole)> {
    match workspace {
        Workspace::Execution => match (counts.positions, counts.bots) {
            (Some(positions), Some(bots)) => Some((
                format!("{positions}/{bots}"),
                if bots > 0 {
                    ColorRole::Up
                } else {
                    ColorRole::Muted
                },
            )),
            (Some(positions), None) => Some((positions.to_string(), ColorRole::Muted)),
            _ => None,
        },
        Workspace::Governance if halted => Some(("HALT".to_owned(), ColorRole::Danger)),
        Workspace::Governance => counts
            .alerts
            .filter(|alerts| *alerts > 0)
            .map(|alerts| (alerts.to_string(), ColorRole::Warn)),
        _ => None,
    }
}

/// Draws the rail into `area`.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &AppState, theme: &ResolvedTheme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let expanded = state.rail_expanded();
    let layout = rail_layout(area, expanded);
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.style(ColorRole::Border))
        .style(theme.surface_alt_style());
    if expanded {
        block = block.title(Line::from(Span::styled(
            " NAV ",
            theme.style(ColorRole::Muted),
        )));
    }
    frame.render_widget(block, area);

    let chrome = state.chrome();
    for (workspace, slot) in Workspace::ALL.iter().zip(layout.workspaces) {
        let Some(row) = slot else {
            continue;
        };
        let active = *workspace == state.workspace();
        let line = if expanded {
            expanded_row(
                *workspace,
                active,
                row.width,
                chrome.counts,
                chrome.halted,
                theme,
            )
        } else {
            compact_row(*workspace, active, chrome.counts, chrome.halted, theme)
        };
        frame.render_widget(Paragraph::new(line), row);
    }

    let width = usize::from(layout.toggle.map_or(0, |row| row.width));
    let quick: [(Option<Rect>, &str, &str, &str); 3] = [
        (layout.palette, "^K", " Palette", ""),
        (layout.ai, "^J", " AI Term", "P6"),
        if expanded {
            (layout.toggle, "«", " collapse", "b")
        } else {
            (layout.toggle, "»", "", "")
        },
    ];
    for (slot, key, label, hint) in quick {
        let Some(row) = slot else {
            continue;
        };
        let line = if expanded {
            quick_row(key, label, hint, width, theme)
        } else {
            Line::from(Span::styled(
                format!("{key:^3}"),
                theme.style(ColorRole::Muted),
            ))
        };
        frame.render_widget(Paragraph::new(line), row);
    }
}

/// ` R ` with an accent bar when active; `G!` when halted. A count that asks for
/// nothing, such as open positions, is a dot and not an alarm.
fn compact_row(
    workspace: Workspace,
    active: bool,
    counts: RailCounts,
    halted: bool,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let flag = counter(workspace, counts, halted).map(|(_, role)| role);
    let marker = match flag {
        None => " ",
        Some(ColorRole::Warn | ColorRole::Danger) => "!",
        Some(_) => "•",
    };
    let base = if active {
        active_style(theme)
    } else {
        theme.style(ColorRole::Muted)
    };
    Line::from(vec![
        Span::styled(if active { "▌" } else { " " }, accent_bar(theme, active)),
        Span::styled(workspace.badge().to_string(), base),
        Span::styled(
            marker,
            flag.map_or(base, |role| theme.style(role).add_modifier(Modifier::BOLD)),
        ),
    ])
}

/// `▌1 Research` padded to the row, with the counter right-aligned.
fn expanded_row(
    workspace: Workspace,
    active: bool,
    width: u16,
    counts: RailCounts,
    halted: bool,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let width = usize::from(width);
    let number = workspace.index() + 1;
    let badge = counter(workspace, counts, halted);
    let badge_width = badge.as_ref().map_or(0, |(text, _)| text_width(text) + 1);
    let label_room = width.saturating_sub(1 + badge_width);
    let label = elide(&format!("{number} {}", entry_label(workspace)), label_room);
    let pad = label_room.saturating_sub(text_width(&label));
    let row_style = if active {
        active_style(theme)
    } else {
        theme.style(ColorRole::Fg)
    };
    let mut spans = vec![
        Span::styled(if active { "▌" } else { " " }, accent_bar(theme, active)),
        Span::styled(format!("{label}{}", " ".repeat(pad)), row_style),
    ];
    if let Some((text, role)) = badge {
        let style = if active {
            row_style
        } else {
            theme.style(role).add_modifier(Modifier::BOLD)
        };
        spans.push(Span::styled(format!(" {text}"), style));
    }
    Line::from(spans)
}

/// `^K Palette` with a dim right-aligned hint.
fn quick_row(
    key: &str,
    label: &str,
    hint: &str,
    width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let left = format!(" {key}{label}");
    let used = text_width(&left) + text_width(hint);
    let pad = width.saturating_sub(used + 1);
    Line::from(vec![
        Span::styled(format!(" {key}"), theme.keycap_style()),
        Span::styled(label.to_owned(), theme.style(ColorRole::Muted)),
        Span::raw(" ".repeat(pad)),
        Span::styled(hint.to_owned(), theme.style(ColorRole::Muted)),
    ])
}

/// The active row: accent foreground on the focus colour, reverse video
/// without colour so the active workspace never depends on colour alone.
fn active_style(theme: &ResolvedTheme) -> Style {
    let surfaces = theme.surfaces();
    theme
        .badge_style(surfaces.accent_fg, theme.theme().get(ColorRole::Focus))
        .add_modifier(Modifier::BOLD)
}

/// The one-cell accent bar left of the active row.
fn accent_bar(theme: &ResolvedTheme, active: bool) -> Style {
    if active {
        theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD)
    } else {
        theme.style(ColorRole::Muted)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use ratatui::layout::Rect;

    use super::{RailCounts, Workspace, counter, rail_layout};
    use crate::theme::ColorRole;

    #[test]
    fn layout_places_workspaces_on_top_and_actions_at_the_bottom() {
        let layout = rail_layout(Rect::new(0, 1, 20, 22), true);
        assert_eq!(layout.workspaces[0], Some(Rect::new(1, 2, 18, 1)));
        assert_eq!(layout.workspaces[4], Some(Rect::new(1, 6, 18, 1)));
        assert_eq!(layout.toggle, Some(Rect::new(1, 21, 18, 1)));
        assert_eq!(layout.ai, Some(Rect::new(1, 20, 18, 1)));
        assert_eq!(layout.palette, Some(Rect::new(1, 19, 18, 1)));

        // Seven inner rows: the toggle fits, the other actions do not.
        let short = rail_layout(Rect::new(0, 0, 5, 9), false);
        assert!(short.palette.is_none() && short.ai.is_none());
        assert_eq!(short.toggle, Some(Rect::new(1, 7, 3, 1)));

        // Too small for a border: nothing is clickable.
        let tiny = rail_layout(Rect::new(0, 0, 2, 2), false);
        assert!(tiny.workspaces.iter().all(Option::is_none));
    }

    #[test]
    fn a_collapsed_rail_marks_an_alarm_and_a_count_differently() {
        let theme = crate::theme::resolve(
            crate::theme::Theme::builtin(crate::theme::ThemeName::Obsidian),
            crate::theme::ResolveOptions::new(false, crate::theme::ColorCapability::TrueColor),
        );
        let trading = RailCounts {
            positions: Some(2),
            bots: Some(1),
            alerts: None,
        };
        for (workspace, halted, marker) in [
            (Workspace::Execution, false, "•"),
            (Workspace::Governance, true, "!"),
            (Workspace::Governance, false, " "),
        ] {
            let row = super::compact_row(workspace, false, trading, halted, &theme);
            assert_eq!(row.spans[2].content, marker, "{workspace:?}");
        }
    }

    #[test]
    fn counters_need_a_reporting_source() {
        let none = RailCounts::default();
        assert_eq!(counter(Workspace::Execution, none, false), None);
        assert_eq!(counter(Workspace::Intelligence, none, false), None);
        assert_eq!(counter(Workspace::Governance, none, false), None);
        assert_eq!(
            counter(Workspace::Governance, none, true),
            Some(("HALT".to_owned(), ColorRole::Danger))
        );
        let reported = RailCounts {
            positions: Some(2),
            bots: Some(1),
            alerts: Some(3),
        };
        assert_eq!(
            counter(Workspace::Execution, reported, false),
            Some(("2/1".to_owned(), ColorRole::Up))
        );
        assert_eq!(
            counter(Workspace::Governance, reported, false),
            Some(("3".to_owned(), ColorRole::Warn))
        );
        assert_eq!(counter(Workspace::Intelligence, reported, false), None);
        // A stopped account outranks whatever else is wrong with it.
        assert_eq!(
            counter(Workspace::Governance, reported, true),
            Some(("HALT".to_owned(), ColorRole::Danger))
        );
    }
}
