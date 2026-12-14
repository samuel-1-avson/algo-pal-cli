//! The kill confirmation (D-112): what a halt does, on which ledger, and the
//! word that confirms it.
//!
//! A pure projection of [`crate::state::AppState`], drawn above everything
//! else. Keys are routed by [`crate::kill::kill_confirm_action`]; this module
//! mutates nothing.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::daemon::DaemonLink;
use crate::kill::CONFIRM_WORD;
use crate::state::AppState;
use crate::theme::{ColorRole, ResolvedTheme};
use crate::widgets::{text_width, wrap_text};

/// Widest the box grows.
const MAX_WIDTH: u16 = 64;
/// Tallest the box grows, borders included. A long ledger path wraps inside
/// the box until this height; anything past it is clipped at the bottom.
const MAX_HEIGHT: u16 = 16;
/// Height with a short ledger: two borders and six rows.
const BASE_HEIGHT: u16 = 8;
/// Horizontal margin kept on each side of the box.
const MARGIN_X: u16 = 2;

/// The block title.
const TITLE: &str = " STOP TRADING · KILL SWITCH ";
/// The key hints along the bottom border.
const FOOTER: &str = " Esc cancel · clear later: algopal kill off ";

/// The box with a short ledger, centred in `viewport`.
#[must_use]
pub fn area(viewport: Rect) -> Rect {
    area_for(viewport, BASE_HEIGHT)
}

/// The box for `rows` total rows (borders included), centred and capped at
/// [`MAX_HEIGHT`].
fn area_for(viewport: Rect, rows: u16) -> Rect {
    let width = viewport.width.saturating_sub(MARGIN_X * 2).min(MAX_WIDTH);
    let height = rows.min(MAX_HEIGHT).min(viewport.height);
    if width == 0 || height == 0 {
        return viewport;
    }
    Rect::new(
        viewport.x.saturating_add((viewport.width - width) / 2),
        viewport.y.saturating_add((viewport.height - height) / 2),
        width,
        height,
    )
}

/// Wraps one body line at `width` cells, keeping its style. A line that fits
/// is returned untouched so its spacing stays exactly as written.
fn wrapped_line(text: &str, width: usize, style: ratatui::style::Style) -> Vec<Line<'static>> {
    if width == 0 || text_width(text) <= width {
        return vec![Line::styled(text.to_owned(), style)];
    }
    // Keep a one-cell left margin on every wrapped row.
    let usable = width.saturating_sub(1).max(1);
    wrap_text(text.trim_start(), usable)
        .into_iter()
        .map(|line| Line::styled(format!(" {line}"), style))
        .collect()
}

/// Draws the confirmation when it is open.
pub fn render(frame: &mut Frame<'_>, state: &AppState, theme: &ResolvedTheme) {
    let Some(typed) = state.kill().typed() else {
        return;
    };
    let screen = frame.area();
    let width = screen.width.saturating_sub(MARGIN_X * 2).min(MAX_WIDTH);
    if width == 0 || screen.height < 2 {
        return;
    }
    let fg = theme.style(ColorRole::Fg);
    let muted = theme.style(ColorRole::Muted);
    let warn = theme.style(ColorRole::Warn);

    let ledger = state
        .daemon()
        .ledger()
        .map_or_else(String::new, |ledger| ledger.path.display().to_string());
    let inner_width = usize::from(width.saturating_sub(2));
    let mut lines = Vec::new();
    lines.extend(wrapped_line(
        " Halt: the daemon opens no new positions until",
        inner_width,
        fg,
    ));
    lines.extend(wrapped_line(" the switch is cleared.", inner_width, fg));
    lines.extend(wrapped_line(
        &format!(" Ledger  {ledger}"),
        inner_width,
        muted,
    ));
    if let DaemonLink::Lost { why, .. } = state.daemon_link() {
        lines.extend(wrapped_line(
            &format!(" Not answering: {why}"),
            inner_width,
            warn,
        ));
    } else {
        lines.push(Line::default());
    }
    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled(
            format!(" Type {CONFIRM_WORD} and press Enter: "),
            theme.bright_style(),
        ),
        Span::styled(
            format!("{typed}_"),
            theme.style(ColorRole::Danger).add_modifier(Modifier::BOLD),
        ),
    ]));

    let rows = u16::try_from(lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let popup = area_for(screen, rows);
    if popup.is_empty() {
        return;
    }
    let surface = theme.surface_alt_style();
    let block = Block::bordered()
        .border_type(BorderType::Double)
        .title(Line::from(Span::styled(
            TITLE,
            theme.style(ColorRole::Danger).add_modifier(Modifier::BOLD),
        )))
        .title_bottom(Line::from(Span::styled(
            FOOTER,
            theme.style(ColorRole::Muted),
        )))
        .border_style(theme.style(ColorRole::Danger))
        .style(surface);
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    if inner.is_empty() {
        return;
    }
    frame.render_widget(Paragraph::new(lines).style(surface), inner);
}

#[cfg(test)]
mod tests {
    use ratatui::layout::Rect;

    use super::area;

    #[test]
    fn the_box_is_centred_and_fits_eighty_by_twenty_four() {
        assert_eq!(area(Rect::new(0, 0, 80, 24)), Rect::new(8, 8, 64, 8));
        assert_eq!(area(Rect::new(0, 0, 40, 10)), Rect::new(2, 1, 36, 8));
    }
}
