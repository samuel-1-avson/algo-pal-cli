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
use crate::widgets::elide;

/// Widest the box grows.
const MAX_WIDTH: u16 = 64;
/// The box's height: two borders and six rows.
const HEIGHT: u16 = 8;

/// The block title.
const TITLE: &str = " STOP TRADING · KILL SWITCH ";
/// The key hints along the bottom border.
const FOOTER: &str = " Esc cancel · clear later: algopal kill off ";

/// The box, centred in `viewport`.
#[must_use]
pub fn area(viewport: Rect) -> Rect {
    let width = viewport.width.saturating_sub(4).min(MAX_WIDTH);
    let height = HEIGHT.min(viewport.height);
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

/// Draws the confirmation when it is open.
pub fn render(frame: &mut Frame<'_>, state: &AppState, theme: &ResolvedTheme) {
    let Some(typed) = state.kill().typed() else {
        return;
    };
    let popup = area(frame.area());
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

    let width = usize::from(inner.width);
    let ledger = state
        .daemon()
        .ledger()
        .map_or_else(String::new, |ledger| ledger.path.display().to_string());
    let mut lines = vec![
        Line::styled(
            elide(" Halt: the daemon opens no new positions until", width),
            theme.style(ColorRole::Fg),
        ),
        Line::styled(
            elide(" the switch is cleared.", width),
            theme.style(ColorRole::Fg),
        ),
        Line::styled(
            elide(&format!(" Ledger  {ledger}"), width),
            theme.style(ColorRole::Muted),
        ),
    ];
    if let DaemonLink::Lost { why, .. } = state.daemon_link() {
        lines.push(Line::styled(
            elide(&format!(" Not answering: {why}"), width),
            theme.style(ColorRole::Warn),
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
