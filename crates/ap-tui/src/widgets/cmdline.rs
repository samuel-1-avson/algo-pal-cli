//! The `quant@os:~$` command footer and the exec-log drawer.
//!
//! Ports the web `CommandBar`: the prompt is always on screen. While the
//! line is closed the footer shows the prompt plus the context key hints;
//! while it is open it shows the input, a block cursor, the muted ghost
//! completion that `Tab` accepts, and either the parse error or the key
//! legend. Long input scrolls so the cursor never leaves the row.
//!
//! The `^O` drawer lists the last commands and notifications above the
//! footer, over the panes, so opening it never resizes the layout.

// The module is named after its central view.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::state::{AppState, Workspace};
use crate::theme::{ColorRole, ResolvedTheme, active as active_theme};
use crate::widgets::toast::ToastSeverity;
use crate::widgets::{elide, sanitize, text_width};

/// The shell prompt.
pub const PROMPT: &str = "quant@os:~$";
/// Rows of history the drawer shows at most.
const DRAWER_MAX_ROWS: u16 = 10;

/// Paints the command line in the footer row when it is open using the process theme.
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    render_with_theme(frame, area, state, active_theme());
}

/// Paints the open command line in the footer row using an explicit [`ResolvedTheme`].
pub fn render_with_theme(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    theme: &ResolvedTheme,
) {
    if !state.command_line_visible() || area.height == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new(open_line(state, area.width, theme)).style(theme.surface_alt_style()),
        area,
    );
}

/// Paints the closed footer: prompt plus context key hints.
pub fn render_idle(frame: &mut Frame<'_>, area: Rect, state: &AppState, theme: &ResolvedTheme) {
    if area.height == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new(idle_line(state, area.width, theme)).style(theme.surface_alt_style()),
        area,
    );
}

/// The open command line at `width` cells. Pure.
#[must_use]
pub fn open_line(state: &AppState, width: u16, theme: &ResolvedTheme) -> Line<'static> {
    let width = usize::from(width);
    let line = state.command_line();
    let prompt_width = PROMPT.len() + 2;
    let input = sanitize(line.input());
    let ghost = sanitize(line.ghost());
    let (tail, tail_role) = match line.error() {
        Some(error) => (format!("  {error}"), ColorRole::Danger),
        None if !ghost.is_empty() => ("  Tab accept".to_owned(), ColorRole::Muted),
        None => (
            "  ↵ run · ↑/↓ history · ? ask · Esc".to_owned(),
            ColorRole::Muted,
        ),
    };

    // Keep the cursor on screen: show the tail of a long input.
    let room = width.saturating_sub(prompt_width + 1);
    let shown = if text_width(&input) > room {
        let mut kept: Vec<char> = Vec::new();
        let mut used = 1; // the `…` marker
        for character in input.chars().rev() {
            let cell = text_width(&character.to_string());
            if used + cell > room {
                break;
            }
            used += cell;
            kept.push(character);
        }
        let mut text = String::from("…");
        text.extend(kept.into_iter().rev());
        text
    } else {
        input
    };
    let mut spans = prompt_spans(theme);
    let mut used = prompt_width + text_width(&shown) + 1;
    spans.push(Span::styled(shown, theme.bright_style()));
    spans.push(Span::styled("█", theme.style(ColorRole::Focus)));
    if !ghost.is_empty() {
        let ghost = elide(&ghost, width.saturating_sub(used));
        used += text_width(&ghost);
        spans.push(Span::styled(
            ghost,
            theme.style(ColorRole::Muted).add_modifier(Modifier::ITALIC),
        ));
    }
    let tail_text = elide(&tail, width.saturating_sub(used));
    if text_width(&tail_text) >= 6 || line.error().is_some() {
        spans.push(Span::styled(tail_text, theme.style(tail_role)));
    }
    let line = Line::from(spans);
    if line.width() > width {
        // Below the prompt's own width: keep only what fits of the prompt.
        return Line::from(Span::styled(
            elide(&format!(" {PROMPT}"), width),
            theme.style(ColorRole::Accent),
        ));
    }
    line
}

/// `quant@os:~$ ` in the accent colour.
fn prompt_spans(theme: &ResolvedTheme) -> Vec<Span<'static>> {
    vec![
        Span::raw(" "),
        Span::styled(
            PROMPT,
            theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ]
}

/// The closed footer at `width` cells: prompt, then as many key hints as fit
/// (highest priority first, shown in reading order), then the log counter.
#[must_use]
pub fn idle_line(state: &AppState, width: u16, theme: &ResolvedTheme) -> Line<'static> {
    let width = usize::from(width);
    let key_style = theme.keycap_style();
    let desc_style = theme.style(ColorRole::Muted);

    let focused = state.pane(state.focus()).map_or("", |pane| pane.title);
    // (priority, key, description): lower priority numbers survive longer.
    let mut hints: Vec<(u8, &str, &str)> = vec![(0, ":", "cmd"), (2, "^K", "palette")];
    match (state.workspace(), focused) {
        (Workspace::Markets, "Chart") => {
            hints.extend([
                (3, "c", "style"),
                (5, "o", "overlay"),
                (6, "PgUp/Dn", "pan"),
            ]);
        }
        (Workspace::Markets, "Watchlist") | (Workspace::Intelligence, "Strategies") => {
            hints.extend([(3, "↑/↓", "row"), (4, "↵", "open")]);
        }
        _ => hints.extend([(3, "z", "zoom"), (5, "s", "swap")]),
    }
    hints.extend([
        (7, "t", "theme"),
        (8, "b", "rail"),
        (9, "v", "venue"),
        (1, "F1", "help"),
    ]);
    let log = format!("Exec Log ({})", state.chrome().log.len());
    let log_width = text_width(&log) + 6; // " ^O " keycap plus padding

    let tab_prefix = (state.tab_count() > 1).then(|| format!(" tab {} ·", state.tab_name()));
    let mut used = PROMPT.len() + 2 + tab_prefix.as_deref().map_or(0, text_width);
    let hint_width = |key: &str, desc: &str| text_width(key) + text_width(desc) + 4;
    let show_log = used + log_width <= width;
    if show_log {
        used += log_width;
    }
    let mut order: Vec<usize> = (0..hints.len()).collect();
    order.sort_by_key(|index| hints[*index].0);
    let mut keep = vec![false; hints.len()];
    for index in order {
        let (_, key, desc) = hints[index];
        let cost = hint_width(key, desc);
        if used + cost <= width {
            used += cost;
            keep[index] = true;
        }
    }

    let mut spans = prompt_spans(theme);
    if let Some(prefix) = tab_prefix {
        spans.insert(0, Span::styled(prefix, theme.bright_style()));
    }
    for (index, (_, key, desc)) in hints.iter().enumerate() {
        if keep[index] {
            spans.push(Span::styled(format!(" {key} "), key_style));
            spans.push(Span::styled(format!(" {desc} "), desc_style));
        }
    }
    if show_log {
        let drawn: usize = spans.iter().map(Span::width).sum();
        spans.push(Span::raw(
            " ".repeat(width.saturating_sub(drawn + log_width)),
        ));
        spans.push(Span::styled(" ^O ", key_style));
        let log_style = if state.chrome().log_open {
            theme.bright_style()
        } else {
            desc_style
        };
        spans.push(Span::styled(format!(" {log} "), log_style));
    }
    let line = Line::from(spans);
    if line.width() > width {
        // Below the prompt's own width: keep only what fits of the prompt.
        return Line::from(Span::styled(
            elide(&format!(" {PROMPT}"), width),
            theme.style(ColorRole::Accent),
        ));
    }
    line
}

/// The drawer rectangle: above the footer, over the body, never resizing it.
#[must_use]
pub fn drawer_area(viewport: Rect, footer: Rect, entries: usize) -> Option<Rect> {
    if footer.height == 0 || viewport.width < 20 {
        return None;
    }
    let wanted = u16::try_from(entries.max(1))
        .unwrap_or(DRAWER_MAX_ROWS)
        .min(DRAWER_MAX_ROWS)
        .saturating_add(2);
    let room = footer.y.saturating_sub(viewport.y.saturating_add(2));
    let height = wanted.min(room);
    (height >= 3).then(|| {
        let width = viewport.width.min(100);
        Rect::new(viewport.x, footer.y.saturating_sub(height), width, height)
    })
}

/// Paints the `^O` exec-log drawer when it is open.
pub fn render_drawer(
    frame: &mut Frame<'_>,
    viewport: Rect,
    footer: Rect,
    state: &AppState,
    theme: &ResolvedTheme,
) {
    let chrome = state.chrome();
    if !chrome.log_open {
        return;
    }
    let Some(area) = drawer_area(viewport, footer, chrome.log.len()) else {
        return;
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.style(ColorRole::Focus))
        .title(Line::from(Span::styled(
            format!(" EXEC LOG · {} ", chrome.log.len()),
            theme.bright_style(),
        )))
        .title_bottom(
            Line::from(Span::styled(" ^O close ", theme.style(ColorRole::Muted))).right_aligned(),
        )
        .style(theme.surface_style());
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);

    let rows = usize::from(inner.height);
    let width = usize::from(inner.width);
    let lines: Vec<Line<'static>> = if chrome.log.is_empty() {
        vec![Line::from(Span::styled(
            "No commands or notifications yet.",
            theme.style(ColorRole::Muted),
        ))]
    } else {
        let skip = chrome.log.len().saturating_sub(rows);
        chrome
            .log
            .iter()
            .skip(skip)
            .map(|entry| {
                let (tag, role) = match entry.severity {
                    None => ("CMD ", ColorRole::Accent),
                    Some(ToastSeverity::Error) => ("ERR ", ColorRole::Danger),
                    Some(ToastSeverity::Warning) => ("WARN", ColorRole::Warn),
                    Some(ToastSeverity::Success) => ("OK  ", ColorRole::Up),
                    Some(_) => ("INFO", ColorRole::Muted),
                };
                Line::from(vec![
                    Span::styled(format!("{tag} "), theme.style(role)),
                    Span::styled(
                        elide(&entry.text, width.saturating_sub(5)),
                        theme.style(ColorRole::Fg),
                    ),
                ])
            })
            .collect()
    };
    frame.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use ratatui::layout::Rect;

    use super::{drawer_area, idle_line, open_line};
    use crate::action::Action;
    use crate::reduce::reduce;
    use crate::state::AppState;
    use crate::theme::{ColorCapability, ResolveOptions, Theme, ThemeName, resolve};

    fn theme() -> crate::theme::ResolvedTheme {
        resolve(
            Theme::builtin(ThemeName::Obsidian),
            ResolveOptions::new(false, ColorCapability::TrueColor),
        )
    }

    fn text(line: &ratatui::text::Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn the_idle_footer_keeps_the_prompt_and_help_at_eighty_columns() {
        let state = AppState::new();
        for width in [5_u16, 12, 40, 80, 120, 200] {
            let line = idle_line(&state, width, &theme());
            assert!(
                line.width() <= usize::from(width),
                "{width}: {}",
                text(&line)
            );
        }
        for width in [40_u16, 80, 200] {
            let rendered = text(&idle_line(&state, width, &theme()));
            assert!(rendered.contains("quant@os:~$"), "{width}: {rendered}");
        }
        let eighty = text(&idle_line(&state, 80, &theme()));
        assert!(eighty.contains("F1") && eighty.contains("cmd"), "{eighty}");
        let wide = text(&idle_line(&state, 200, &theme()));
        assert!(wide.contains("Exec Log (0)"), "{wide}");
    }

    #[test]
    fn the_open_line_shows_ghost_text_and_scrolls_long_input() {
        let mut state = AppState::new();
        let _ = reduce(&mut state, Action::OpenCommandLine);
        for character in "the".chars() {
            let _ = reduce(&mut state, Action::CommandLineInput(character));
        }
        let rendered = text(&open_line(&state, 80, &theme()));
        assert!(
            rendered.contains("quant@os:~$ the█me obsidian"),
            "{rendered}"
        );
        assert!(rendered.contains("Tab accept"), "{rendered}");

        for _ in 0..120 {
            let _ = reduce(&mut state, Action::CommandLineInput('x'));
        }
        let long = open_line(&state, 80, &theme());
        assert!(long.width() <= 80, "{}", text(&long));
        assert!(text(&long).contains("x█"), "the cursor stays visible");
    }

    #[test]
    fn the_drawer_sits_above_the_footer_and_is_bounded() {
        let viewport = Rect::new(0, 0, 200, 60);
        let footer = Rect::new(0, 59, 200, 1);
        assert_eq!(
            drawer_area(viewport, footer, 3),
            Some(Rect::new(0, 54, 100, 5))
        );
        assert_eq!(
            drawer_area(viewport, footer, 80),
            Some(Rect::new(0, 47, 100, 12))
        );
        assert_eq!(
            drawer_area(Rect::new(0, 0, 80, 4), Rect::new(0, 3, 80, 1), 3),
            None
        );
    }
}
