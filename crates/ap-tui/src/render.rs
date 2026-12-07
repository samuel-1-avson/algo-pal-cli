//! Pure rendering: `AppState` → one ratatui frame, or linear plain text.
//!
//! The frame function only writes widgets into the frame's buffer. It performs
//! no I/O, takes no locks, reads no clock, and never waits, so it behaves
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
//!
//! [`render`] resolves the active [`crate::theme::Theme`] once from the
//! environment. [`render_with_theme`] is the fully injected seam used by tests
//! and by callers that already know their terminal capabilities. `NO_COLOR`
//! is enforced on every cell at the end of the pass, so even widgets that were
//! written before theming existed cannot leak colour.
//!
//! [`render_plain`] is the accessible `--plain` path: linear text, no box
//! drawing, and no ANSI escapes. It never depends on colour to carry meaning.

// The module and its central function intentionally share a name.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use crate::layout::PaneRect;
use crate::state::{AppState, PaneState, Workspace};
use crate::theme::{ColorRole, ResolvedTheme};
use crate::widgets::help::HelpView;
use crate::widgets::status::StatusBar;
use crate::widgets::{cmdline, palette, toast};
use crate::workspaces::{markets, research};

/// Environment variable that requests plain output when truthy.
pub const PLAIN_ENV: &str = "ALGO_PAL_PLAIN";

/// Draws the whole interface for `state` into `frame`.
pub fn render(frame: &mut Frame<'_>, state: &AppState) {
    render_with_theme(frame, state, crate::theme::active());
}

/// Draws the whole interface using an explicit resolved theme.
///
/// This is the pure seam: the caller supplies every terminal-dependent choice
/// and the function never consults the environment. When the theme has colour
/// disabled, every cell is reset to the terminal default at the end, including
/// cells painted by widgets that predate theming.
pub fn render_with_theme(frame: &mut Frame<'_>, state: &AppState, theme: &ResolvedTheme) {
    let regions = state.frame_regions();

    StatusBar::new(state).render(frame, regions.status);
    if let Some(tabs) = regions.tabs {
        render_tab_bar(frame, tabs, state, theme);
    }
    render_rail(frame, regions.rail, state.workspace(), theme);
    render_body(frame, state, theme);
    if state.command_line_visible() {
        cmdline::render(frame, regions.footer, state);
    } else {
        render_footer(frame, regions.footer, state, theme);
    }

    // Toasts sit above pane content but below the modal surfaces, so a toast
    // can never punch a hole through help or the palette.
    toast::render(frame, frame.area(), regions.footer, state.toasts());
    if state.help_visible() {
        HelpView::new(state.help_scroll()).render(frame, frame.area());
    }
    palette::render(frame, state);

    if !theme.colors_enabled() {
        strip_colors(frame);
    }
}

/// Clears foreground and background on every cell.
///
/// Modifiers (bold, reverse, underline) survive, so selection and focus remain
/// visible without colour. This is the `NO_COLOR` guarantee applied after all
/// widgets have drawn, including widgets that still use named colours.
fn strip_colors(frame: &mut Frame<'_>) {
    for cell in &mut frame.buffer_mut().content {
        cell.fg = Color::Reset;
        cell.bg = Color::Reset;
    }
}

/// The split tree: one bordered pane per solved pane rectangle.
fn render_body(frame: &mut Frame<'_>, state: &AppState, theme: &ResolvedTheme) {
    let geometry = state.geometry();
    for rect in &geometry.panes {
        let Some(pane) = state.pane(rect.pane) else {
            continue;
        };
        render_pane(
            frame,
            rect,
            pane,
            state.focus() == pane.id,
            state.zoomed(),
            theme,
            state,
        );
    }
}

/// One pane with a focused or unfocused border and workspace-specific content.
fn render_pane(
    frame: &mut Frame<'_>,
    rect: &PaneRect,
    pane: &PaneState,
    focused: bool,
    zoomed: bool,
    theme: &ResolvedTheme,
    state: &AppState,
) {
    let workspace = state.workspace();
    let (border, border_type) = if focused {
        (theme.style(ColorRole::Focus), BorderType::Thick)
    } else {
        (theme.style(ColorRole::Border), BorderType::Plain)
    };
    let title = if zoomed && focused {
        format!(" {} · zoom ", pane.title)
    } else {
        format!(" {} ", pane.title)
    };
    let block = Block::bordered()
        .border_type(border_type)
        .title(Line::from(title))
        .border_style(border);
    let inner = block.inner(rect.area);
    frame.render_widget(block, rect.area);

    match workspace {
        Workspace::Markets => {
            markets::render_pane_content(frame, inner, pane, state, theme);
        }
        Workspace::Research => {
            research::render_pane_content(frame, inner, pane, state, theme);
        }
        _ => render_placeholder(frame, inner, pane, theme),
    }
}

/// The generic placeholder body used by workspaces that do not have a custom
/// content adapter yet. It also keeps the tiling layer's scroll/row readout
/// visible for interaction tests.
fn render_placeholder(frame: &mut Frame<'_>, area: Rect, pane: &PaneState, theme: &ResolvedTheme) {
    let mut lines = vec![Line::from("pane placeholder").style(theme.style(ColorRole::Muted))];
    if pane.scroll > 0 {
        lines.push(Line::from(format!("scroll {}", pane.scroll)));
    }
    if let Some(row) = pane.selected_row {
        let selection = if theme.colors_enabled() {
            theme.selection_style()
        } else {
            Style::default().add_modifier(Modifier::REVERSED)
        };
        lines.push(Line::styled(format!("row {row}"), selection));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// The five workspace badges, with the active one highlighted.
fn render_rail(frame: &mut Frame<'_>, area: Rect, active: Workspace, theme: &ResolvedTheme) {
    let lines: Vec<Line<'_>> = Workspace::ALL
        .iter()
        .map(|workspace| {
            let style = if *workspace == active {
                active_badge_style(theme)
            } else {
                theme.style(ColorRole::Muted)
            };
            Line::styled(format!(" {} ", workspace.badge()), style)
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().border_style(theme.style(ColorRole::Border))),
        area,
    );
}

/// The workspace tab strip, rendered only when a workspace has several tabs.
fn render_tab_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState, theme: &ResolvedTheme) {
    let mut spans = Vec::with_capacity(state.tab_count() * 2);
    for index in 0..state.tab_count() {
        let name = state.tab_name_at(index).unwrap_or_default();
        let style = if index == state.active_tab() {
            active_badge_style(theme)
        } else {
            theme.style(ColorRole::Muted)
        };
        spans.push(Span::styled(format!(" {} {name} ", index + 1), style));
        spans.push(Span::raw(" "));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The bottom hint line.
fn render_footer(frame: &mut Frame<'_>, area: Rect, state: &AppState, theme: &ResolvedTheme) {
    let hint = if state.tab_count() > 1 {
        format!(
            " tab {} · z zoom · s swap · Alt+hjkl move · Ctrl+←→↑↓ resize · Ctrl+K palette · F1 help",
            state.tab_name()
        )
    } else {
        " : command   Ctrl+K palette   z zoom   s swap   Alt+hjkl move   F1 help".to_owned()
    };
    frame.render_widget(
        Paragraph::new(Line::from(hint)).style(theme.style(ColorRole::Muted)),
        area,
    );
}

/// The style for an active rail badge or tab.
///
/// Without colour the badge keeps a reverse-video modifier, so the active
/// workspace is never signalled by colour alone.
fn active_badge_style(theme: &ResolvedTheme) -> Style {
    let style = theme
        .style_with_bg(ColorRole::Bg, ColorRole::Focus)
        .add_modifier(Modifier::BOLD);
    if theme.colors_enabled() {
        style
    } else {
        style.add_modifier(Modifier::REVERSED)
    }
}

/// Whether a value requests plain output.
///
/// An absent, empty, `0`, `false`, `no`, or `off` value leaves the TUI on.
#[must_use]
pub fn plain_requested(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        let value = value.trim();
        !value.is_empty()
            && !matches!(
                value.to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
    })
}

/// Whether the process environment requests plain output.
///
/// The CLI maps its `--plain` flag to [`PLAIN_ENV`] before starting the shell;
/// callers that already parsed a flag can use [`plain_requested`] directly.
#[must_use]
pub fn plain_requested_from_env() -> bool {
    plain_requested(std::env::var(PLAIN_ENV).ok().as_deref())
}

/// Renders the current state as linear, screen-reader-friendly text.
///
/// The output contains no ANSI escapes, no colours, and no Unicode box-drawing
/// characters. It is a point-in-time snapshot of the same state the TUI draws:
/// status, workspace, tab, focus, panes, modal surfaces, and notifications.
/// A CLI `--plain` invocation prints the string and exits instead of entering
/// the alternate screen.
#[must_use]
pub fn render_plain(state: &AppState) -> String {
    let mut lines = Vec::new();
    lines.push(plain_status_line(state));
    lines.push(format!("Workspace: {}", state.workspace().label()));
    lines.push(format!(
        "Tab: {} ({}/{})",
        state.tab_name(),
        state.active_tab().saturating_add(1),
        state.tab_count()
    ));

    let focus = state.pane(state.focus()).map_or("none", |pane| pane.title);
    lines.push(format!("Focus: {focus}"));
    if state.zoomed() {
        lines.push("Zoom: focused pane fills the workspace".to_owned());
    }

    lines.push("Panes:".to_owned());
    for pane in state.panes() {
        let marker = if pane.id == state.focus() { ">" } else { "-" };
        let mut line = format!("  {marker} {}", pane.title);
        if pane.scroll > 0 {
            line.push_str(", scroll ");
            line.push_str(&pane.scroll.to_string());
        }
        if let Some(row) = pane.selected_row {
            line.push_str(", selected row ");
            line.push_str(&row.to_string());
        }
        lines.push(line);
    }

    if state.help_visible() {
        lines.push("Help overlay: open (F1 closes it)".to_owned());
    }
    if state.palette_visible() {
        lines.push("Command palette: open".to_owned());
    }
    if state.command_line_visible() {
        lines.push("Command line: open".to_owned());
    }
    for toast in state.toasts().visible() {
        lines.push(format!(
            "Notification [{}]: {}",
            toast.severity().label(),
            toast.message()
        ));
    }

    lines.push(
        "Keys: F1 help | : command line | Ctrl+K palette | z zoom | s swap | q quit".to_owned(),
    );

    let mut text = String::new();
    for line in lines {
        text.push_str(&plain_text(&line));
        text.push('\n');
    }
    text
}

/// Builds the plain status line with ASCII separators only.
fn plain_status_line(state: &AppState) -> String {
    let status = state.status();
    let mut fields = vec![
        "ALGO PAL".to_owned(),
        status.mode.badge().to_owned(),
        state.workspace().label().to_owned(),
    ];
    fields.push(
        status
            .api_version
            .as_deref()
            .map_or_else(|| "api ?".to_owned(), |version| format!("api {version}")),
    );
    fields.push(status.connection.label().to_owned());

    if !status.feeds.is_empty() {
        let feeds = status
            .feeds
            .iter()
            .map(|feed| format!("{} {}", feed.provider.tag(), feed.health.label()))
            .collect::<Vec<_>>()
            .join(", ");
        fields.push(format!("feeds {feeds}"));
    }
    let message = status.message.trim();
    if !message.is_empty() {
        fields.push(message.to_owned());
    }
    fields.join(" | ")
}

/// Replaces control characters and any box-drawing glyph with ASCII.
fn plain_text(text: &str) -> String {
    text.chars()
        .map(|character| {
            if is_box_drawing(character) {
                '-'
            } else if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// Whether `character` belongs to a Unicode box-drawing or block-element block.
fn is_box_drawing(character: char) -> bool {
    matches!(character, '\u{2500}'..='\u{259f}')
}
