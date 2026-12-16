//! The paper order ticket modal (AP-023 T-04a).
//!
//! A pure projection of [`crate::state::AppState`]. Keys are routed by
//! [`crate::ticket::ticket_action`]; this module mutates nothing.

use ap_api::TicketAnswer;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::state::AppState;
use crate::theme::{ColorRole, ResolvedTheme};
use crate::ticket::{CONFIRM_WORD, FIELD_LABELS, Stage, TicketControl};

const MAX_WIDTH: u16 = 76;
const MARGIN_X: u16 = 2;

/// The ticket box, centred in `viewport` with a generous fixed height.
#[must_use]
pub fn area(viewport: Rect) -> Rect {
    let width = viewport.width.saturating_sub(MARGIN_X * 2).min(MAX_WIDTH);
    let height = viewport.height.saturating_sub(2).min(22);
    if width == 0 || height == 0 {
        return viewport;
    }
    Rect::new(
        viewport.x + (viewport.width - width) / 2,
        viewport.y + (viewport.height - height) / 2,
        width,
        height,
    )
}

fn answer_lines(answer: &TicketAnswer, theme: &ResolvedTheme, lines: &mut Vec<Line<'static>>) {
    let ok = theme.style(ColorRole::Accent);
    let bad = theme.style(ColorRole::Danger);
    let muted = theme.style(ColorRole::Muted);
    match answer {
        TicketAnswer::Done(data) => {
            if let Some(order) = data["orderId"].as_str() {
                lines.push(Line::styled(
                    format!(" Order {order} submitted (paper)"),
                    ok,
                ));
            } else if let Some(order) = data["order"]["id"].as_str() {
                lines.push(Line::styled(format!(" Order {order} recorded (paper)"), ok));
            } else if data["outcome"].is_string() {
                lines.push(Line::styled(
                    format!(" Result: {}", data["outcome"].as_str().unwrap_or("done")),
                    ok,
                ));
            } else {
                lines.push(Line::styled(" Done (paper)".to_owned(), ok));
            }
        }
        TicketAnswer::Blocked(data) => {
            lines.push(Line::styled(
                " BLOCKED by risk or state checks".to_owned(),
                bad,
            ));
            if let Some(reasons) = data["blockedReasons"].as_array() {
                for reason in reasons.iter().filter_map(|r| r.as_str()) {
                    lines.push(Line::styled(format!("  {reason}"), bad));
                }
            }
        }
        TicketAnswer::Refused(why) => {
            lines.push(Line::styled(format!(" REFUSED: {why}"), bad));
        }
        TicketAnswer::Unreachable(why) => {
            lines.push(Line::styled(format!(" UNREACHABLE: {why}"), bad));
        }
        TicketAnswer::Unknown(why) => {
            lines.push(Line::styled(format!(" UNKNOWN outcome: {why}"), bad));
            lines.push(Line::styled(
                " Check the blotter before retrying: the request may still land.".to_owned(),
                muted,
            ));
        }
    }
}

fn preview_lines(ticket: &TicketControl, theme: &ResolvedTheme, lines: &mut Vec<Line<'static>>) {
    let fg = theme.style(ColorRole::Fg);
    let ok = theme.style(ColorRole::Accent);
    let bad = theme.style(ColorRole::Danger);
    let muted = theme.style(ColorRole::Muted);
    let Some(data) = ticket.preview() else {
        return;
    };
    if let Some(answer) = ticket.answer()
        && !matches!(answer, TicketAnswer::Done(_))
    {
        answer_lines(answer, theme, lines);
        return;
    }
    let symbol = data["symbol"].as_str().unwrap_or("?");
    let side = data["side"].as_str().unwrap_or("?");
    let order_type = data["orderType"].as_str().unwrap_or("?");
    let qty = data["qty"].as_str().unwrap_or("?");
    let ref_price = data["referencePrice"].as_str().unwrap_or("?");
    let intent = data["intentId"].as_str().unwrap_or("?");
    lines.push(Line::styled(
        format!(" Intent {intent}: {side} {qty} {symbol} {order_type} @ {ref_price}"),
        fg,
    ));
    if let Some(estimates) = data.get("estimates") {
        let notional = estimates["notionalUsd"].as_str().unwrap_or("?");
        let fee = estimates["feeUsd"].as_str().unwrap_or("?");
        let slip = estimates["slippageUsd"].as_str().unwrap_or("?");
        lines.push(Line::styled(
            format!(" Est. notional ${notional} · fee ${fee} · slippage ${slip}"),
            muted,
        ));
    }
    let approved = data["approved"].as_bool().unwrap_or(false);
    lines.push(Line::styled(
        if approved {
            " APPROVED — Enter to continue to confirmation".to_owned()
        } else {
            " NOT APPROVED — this intent cannot be confirmed".to_owned()
        },
        if approved { ok } else { bad },
    ));
    if let Some(checks) = data["checks"].as_array() {
        for check in checks {
            let passed = check["passed"].as_bool().unwrap_or(false);
            let rule = check["rule"].as_str().unwrap_or("rule");
            let detail = check["detail"].as_str().unwrap_or("");
            let style = if passed { muted } else { bad };
            lines.push(Line::styled(
                format!(
                    "  {} {rule}: {detail}",
                    if passed { "PASS" } else { "BLOCK" }
                ),
                style,
            ));
        }
    }
    if let Some(reasons) = data["blockedReasons"].as_array() {
        for reason in reasons.iter().filter_map(|r| r.as_str()) {
            lines.push(Line::styled(format!("  {reason}"), bad));
        }
    }
}

/// Draws the ticket when it is open.
#[allow(clippy::too_many_lines)]
pub fn render(frame: &mut Frame<'_>, state: &AppState, theme: &ResolvedTheme) {
    let ticket = state.ticket();
    if !ticket.visible() {
        return;
    }
    let screen = frame.area();
    let popup = area(screen);
    if popup.is_empty() {
        return;
    }
    let fg = theme.style(ColorRole::Fg);
    let muted = theme.style(ColorRole::Muted);
    let warn = theme.style(ColorRole::Warn);
    let accent = theme.style(ColorRole::Accent);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let ledger = state.daemon().ledger().map_or_else(
        || "no daemon ledger".to_owned(),
        |ledger| ledger.path.display().to_string(),
    );
    lines.push(Line::styled(
        format!(" PAPER ONLY · MANUAL · {ledger}"),
        muted,
    ));

    match ticket.stage() {
        Stage::Form => {
            lines.push(Line::styled(
                " Up/Down field · Left/Right buy/sell or market/limit · Enter preview".to_owned(),
                muted,
            ));
            for (index, label) in FIELD_LABELS.iter().enumerate() {
                let focused = ticket.field() == index;
                let mut value = ticket.fields()[index].clone();
                if ticket.fields()[index].is_empty() {
                    value = if index == 4 {
                        "(none)".to_owned()
                    } else {
                        "_".to_owned()
                    };
                }
                let marker = if focused { ">" } else { " " };
                let style = if focused {
                    accent.add_modifier(Modifier::BOLD)
                } else {
                    fg
                };
                let hint = match index {
                    1 | 2 => "  (Left/Right)",
                    4 => "  (blank = market reference)",
                    _ => "",
                };
                lines.push(Line::styled(
                    format!(
                        " {marker} {label:<7} {value}{}",
                        if focused { "_" } else { "" }
                    ),
                    style,
                ));
                if focused && !hint.is_empty() {
                    lines.push(Line::styled(format!("           {hint}"), muted));
                }
            }
            lines.push(Line::styled(
                " F2 cancel a working order · Esc close".to_owned(),
                muted,
            ));
        }
        Stage::SendingPreview => {
            lines.push(Line::styled(
                " Sending preview to the daemon…".to_owned(),
                warn,
            ));
        }
        Stage::Preview => {
            preview_lines(ticket, theme, &mut lines);
            lines.push(Line::styled(
                " Enter approved preview → confirm · F2 cancel order · Esc close".to_owned(),
                muted,
            ));
        }
        Stage::Confirm => {
            preview_lines(ticket, theme, &mut lines);
            lines.push(Line::styled(
                format!(" Type {CONFIRM_WORD} and press Enter to submit this paper order:"),
                theme.bright_style(),
            ));
            lines.push(Line::styled(
                format!("  {}_", ticket.word()),
                theme.style(ColorRole::Danger).add_modifier(Modifier::BOLD),
            ));
        }
        Stage::SendingConfirm => {
            lines.push(Line::styled(
                " Confirming the paper order…".to_owned(),
                warn,
            ));
        }
        Stage::Done | Stage::CancelDone => {
            if let Some(answer) = ticket.answer() {
                answer_lines(answer, theme, &mut lines);
            }
            lines.push(Line::styled(" Enter or Esc close".to_owned(), muted));
        }
        Stage::CancelId => {
            lines.push(Line::styled(
                " Working order id to cancel (paper):".to_owned(),
                theme.bright_style(),
            ));
            lines.push(Line::styled(
                format!("  {}_", ticket.word()),
                accent.add_modifier(Modifier::BOLD),
            ));
            lines.push(Line::styled(
                " Enter send cancel · Esc close".to_owned(),
                muted,
            ));
        }
        Stage::SendingCancel => {
            lines.push(Line::styled(
                " Sending cancel to the daemon…".to_owned(),
                warn,
            ));
        }
        Stage::Closed => {}
    }
    if let Some(message) = ticket.message() {
        lines.push(Line::styled(
            format!(" ! {message}"),
            theme.style(ColorRole::Danger),
        ));
    }
    // Keep the bottom border visible on short terminals.
    let visible_rows = usize::from(popup.height.saturating_sub(2));
    if lines.len() > visible_rows {
        lines.truncate(visible_rows);
    }
    let block = Block::bordered()
        .border_type(BorderType::Double)
        .title(Line::from(Span::styled(
            " PAPER ORDER TICKET ",
            accent.add_modifier(Modifier::BOLD),
        )))
        .title_bottom(Line::from(Span::styled(
            " Esc close · app tier: preview / confirm / cancel only ",
            muted,
        )))
        .border_style(theme.style(ColorRole::Accent))
        .style(theme.surface_alt_style());
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    if !inner.is_empty() {
        frame.render_widget(
            Paragraph::new(lines).style(theme.surface_alt_style()),
            inner,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_WIDTH, area};
    use ratatui::layout::Rect;

    #[test]
    fn order_ticket_box_fits_eighty_by_twenty_four() {
        let box_area = area(Rect::new(0, 0, 80, 24));
        assert_eq!(box_area.x, (80 - MAX_WIDTH) / 2);
        assert_eq!(box_area.width, MAX_WIDTH);
        assert!(box_area.height <= 22);
        assert!(box_area.y >= 1);
    }
}
