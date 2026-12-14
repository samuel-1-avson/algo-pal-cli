//! Execution workspace body: order ticket, blotter, and positions.
//!
//! Renders structured institutional layouts with the active paper-mode safety
//! invariants (`Intent → Confirm`, 120 s TTL, 16-rule pre-trade risk gate).
//! The blotter and the positions come from the daemon of the watched ledger
//! ([`super::daemon_panes`]). Until one answers they say that they are not
//! connected: an empty table would read as "you hold nothing", which this screen
//! cannot know then (AP-012). The ticket sends nothing either way.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::daemon_panes;
use crate::state::{AppState, PaneState};
use crate::theme::{ColorRole, ResolvedTheme};
use crate::widgets::elide;

/// Draws one Execution pane body inside `area`.
pub fn render_pane_content(
    frame: &mut Frame<'_>,
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = usize::from(area.width);
    let from_daemon = match pane.title {
        "Blotter" => daemon_panes::blotter(state, pane, width, theme),
        "Positions" => daemon_panes::positions(state, pane, width, theme),
        _ => None,
    };
    let lines = from_daemon.unwrap_or_else(|| {
        let mut lines = match pane.title {
            "Order Ticket" => order_ticket_lines(state, width, theme),
            "Blotter" => blotter_lines(width, theme),
            "Positions" => positions_lines(width, theme),
            _ => vec![Line::styled(
                elide("Execution pane", width),
                theme.style(ColorRole::Muted),
            )],
        };
        append_pane_telemetry(&mut lines, pane, width, theme);
        lines
    });
    let lines: Vec<Line<'static>> = lines.into_iter().take(usize::from(area.height)).collect();
    frame.render_widget(Paragraph::new(lines).style(theme.surface_style()), area);
}

fn order_ticket_lines(state: &AppState, width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let surfaces = theme.surfaces();
    let palette = theme.theme();
    let active_symbol = state
        .data()
        .candles
        .as_ref()
        .map_or("BTC/USD", |candles| candles.symbol.as_str());
    let active_close = state
        .data()
        .candles
        .as_ref()
        .and_then(|candles| candles.candles.last())
        .map_or_else(|| "--".to_owned(), |candle| candle.close.to_string());

    vec![
        Line::from(vec![
            Span::styled(
                " PAPER ",
                theme.badge_style(surfaces.up_fg, palette.get(ColorRole::Up)),
            ),
            Span::raw(" "),
            Span::styled(
                elide("INTENT → CONFIRM (120s TTL)", width.saturating_sub(8)),
                theme.bright_style(),
            ),
        ]),
        Line::default(),
        kv_line("Symbol", active_symbol, width, theme),
        kv_line("Mark / Close", &active_close, width, theme),
        kv_line(
            "Order Types",
            "MARKET · LIMIT · STOP · STOP_LIMIT · BRACKET · TWAP",
            width,
            theme,
        ),
        kv_line(
            "Time In Force",
            "GTC · IOC · FOK · POST_ONLY · GTD",
            width,
            theme,
        ),
        kv_line("Live Gate", "LOCKED (compile-time off)", width, theme),
        Line::default(),
        Line::styled(
            elide("PRE-TRADE RISK GATE (16 CHECKS)", width),
            theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            elide("· Intent checked on preview & re-checked on confirm", width),
            theme.style(ColorRole::Fg),
        ),
        Line::styled(
            elide(
                "· Blackout, spread, staleness, leverage & loss breakers",
                width,
            ),
            theme.style(ColorRole::Muted),
        ),
        Line::default(),
        Line::styled(
            elide(
                if state.daemon_link().live().is_some() {
                    "This app only reads the daemon: this ticket sends nothing."
                } else {
                    "Not connected to the daemon: this ticket sends nothing."
                },
                width,
            ),
            theme.info_style(),
        ),
        Line::styled(
            elide(
                "CLI: algopal order preview|confirm · kill halt|flatten",
                width,
            ),
            theme.style(ColorRole::Muted),
        ),
    ]
}

fn blotter_lines(width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let header_style = theme.surface_alt_style().add_modifier(Modifier::BOLD);
    vec![
        Line::styled(
            elide("ORDER BLOTTER · PAPER VENUE", width),
            theme.bright_style(),
        ),
        Line::styled(
            format!(
                "{:<width$}",
                elide(
                    "ID         SYMBOL    SIDE  TYPE    QTY      PRICE      STATUS   ACTOR",
                    width
                ),
                width = width
            ),
            header_style,
        ),
        Line::styled("─".repeat(width), theme.style(ColorRole::Border)),
        Line::default(),
        Line::styled(
            elide("Not connected to the daemon: orders are not shown.", width),
            theme.style(ColorRole::Warn),
        ),
        Line::styled(
            elide("CLI: algopal orders | fills | order cancel <id>", width),
            theme.style(ColorRole::Muted),
        ),
    ]
}

fn positions_lines(width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let header_style = theme.surface_alt_style().add_modifier(Modifier::BOLD);
    vec![
        Line::styled(
            elide("OPEN POSITIONS · PER-BOT SUB-ACCOUNTS", width),
            theme.bright_style(),
        ),
        Line::styled(
            elide("Cash —  ·  Equity —  ·  uPnL —  ·  Margin —", width),
            theme.style(ColorRole::Muted),
        ),
        Line::styled(
            format!(
                "{:<width$}",
                elide(
                    "SYMBOL    BOOK       QTY        ENTRY      MARK       uPNL      LIQ",
                    width
                ),
                width = width
            ),
            header_style,
        ),
        Line::styled("─".repeat(width), theme.style(ColorRole::Border)),
        Line::default(),
        Line::styled(
            elide(
                "Not connected to the daemon: positions are not shown.",
                width,
            ),
            theme.style(ColorRole::Warn),
        ),
        Line::styled(
            elide("CLI: algopal positions | risk show", width),
            theme.style(ColorRole::Muted),
        ),
    ]
}

fn kv_line(label: &str, value: &str, width: usize, theme: &ResolvedTheme) -> Line<'static> {
    let label_col = format!("{label:<15}");
    let remaining = width.saturating_sub(15);
    Line::from(vec![
        Span::styled(label_col, theme.style(ColorRole::Muted)),
        Span::styled(elide(value, remaining), theme.style(ColorRole::Fg)),
    ])
}

fn append_pane_telemetry(
    lines: &mut Vec<Line<'static>>,
    pane: &PaneState,
    width: usize,
    theme: &ResolvedTheme,
) {
    if pane.scroll > 0 {
        lines.push(Line::styled(
            elide(&format!("scroll {}", pane.scroll), width),
            theme.style(ColorRole::Muted),
        ));
    }
    if let Some(row) = pane.selected_row {
        let selection = if theme.colors_enabled() {
            theme.selection_style()
        } else {
            Style::default().add_modifier(Modifier::REVERSED)
        };
        lines.push(Line::styled(elide(&format!("row {row}"), width), selection));
    }
}
