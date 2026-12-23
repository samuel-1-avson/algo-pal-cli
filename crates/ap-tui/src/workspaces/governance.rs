//! Governance workspace body: what governs trading, audit spec, and health.
//!
//! `Risk Policy` shows the kill switch and the limits the daemon of the watched
//! ledger enforces ([`super::daemon_panes`]). Until one answers it says that they
//! are unknown here and names the commands that read them. It used to print the
//! built-in defaults, which are not the limits the daemon enforces (AP-012).
//! `Health` reads live status, the daemon's state and feed metrics from
//! [`AppState`]; `Audit` surfaces the BLAKE3 hash-chain contract.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::daemon_panes;
use crate::state::{AppState, ConnectionState, PaneState};
use crate::theme::{ColorRole, ResolvedTheme, detect_image_protocol_from_env};
use crate::widgets::elide;
use crate::widgets::status::FeedHealth;

/// Draws one Governance pane body inside `area`.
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
    let scroll = pane.scroll;
    let lines = match pane.title {
        "Risk Policy" => daemon_panes::limits(state, width, theme).unwrap_or_else(|| {
            let mut lines = risk_policy_lines(width, theme);
            // Below the commands, which must stay in sight on a small screen.
            lines.extend(daemon_panes::no_connection(state, width, theme));
            lines
        }),
        "Audit" => audit_lines(state, width, theme),
        "Health" => health_lines(state, width, theme),
        _ => vec![Line::styled(
            elide("Governance pane", width),
            theme.style(ColorRole::Muted),
        )],
    };
    let lines: Vec<Line<'static>> = lines
        .into_iter()
        .skip(usize::from(scroll))
        .take(usize::from(area.height))
        .collect();
    frame.render_widget(Paragraph::new(lines).style(theme.surface_style()), area);
}

fn risk_policy_lines(width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    const UNKNOWN: &str = "unknown here";
    let surfaces = theme.surfaces();
    let palette = theme.theme();

    vec![
        Line::from(vec![
            Span::styled(
                " LIVE LOCKED ",
                theme.badge_style(surfaces.up_fg, palette.get(ColorRole::Up)),
            ),
            Span::raw(" "),
            Span::styled(
                elide("RISK POLICY", width.saturating_sub(14)),
                theme.bright_style(),
            ),
        ]),
        Line::default(),
        kv_colored(
            "Live Lock",
            "ENFORCED (not in this build)",
            ColorRole::Up,
            width,
            theme,
        ),
        kv_colored("Kill Switch", UNKNOWN, ColorRole::Warn, width, theme),
        kv_colored("Risk Limits", UNKNOWN, ColorRole::Warn, width, theme),
        Line::default(),
        Line::styled(
            elide("Not connected to the daemon.", width),
            theme.style(ColorRole::Warn),
        ),
        Line::styled(
            elide("What is in force, from a shell:", width),
            theme.style(ColorRole::Muted),
        ),
        kv_plain("Kill switch", "algopal kill status", width, theme),
        kv_plain("Limits, P&L", "algopal risk show", width, theme),
        kv_plain("Stop trading", "algopal kill halt", width, theme),
        kv_plain("Close all", "algopal kill flatten", width, theme),
    ]
}

fn audit_lines(state: &AppState, width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    vec![
        Line::styled(
            elide("APPEND-ONLY HASH-CHAINED AUDIT LOG", width),
            theme.bright_style(),
        ),
        Line::default(),
        kv_plain(
            "Chain Hash",
            "BLAKE3(prev_hash[32] || seq[u64 BE] || canonical_payload)",
            width,
            theme,
        ),
        kv_plain(
            "SQLite Guards",
            "WAL + synchronous=FULL + triggers reject UPDATE/DELETE",
            width,
            theme,
        ),
        kv_plain(
            "Account Resets",
            "PaperAccountReset opens new Epoch (history never wiped)",
            width,
            theme,
        ),
        kv_plain(
            "Attribution",
            "Every event carries typed Actor (Operator/Bot/Agent/Mcp)",
            width,
            theme,
        ),
        Line::default(),
        Line::styled(
            elide("CLI: algopal audit verify | tail", width),
            theme.info_style(),
        ),
        Line::styled(
            elide(
                if state.daemon_link().live().is_some() {
                    "This app does not list the daemon's events."
                } else {
                    "Not connected to the daemon: no events here."
                },
                width,
            ),
            theme.style(ColorRole::Muted),
        ),
    ]
}

fn health_lines(state: &AppState, width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let status = state.status();
    let conn_role = match status.connection {
        ConnectionState::Online => ColorRole::Up,
        ConnectionState::Offline => ColorRole::Danger,
    };
    let mut lines = vec![
        Line::styled(
            elide("SYSTEM HEALTH & TERMINAL CAPABILITIES", width),
            theme.bright_style(),
        ),
        Line::default(),
    ];
    let mut daemon = daemon_panes::health(state, width, theme);
    // Without a connection the daemon comes first: some layouts give this pane
    // few rows, and what to do about it is at the end of the reason.
    if state.daemon_link().live().is_none() {
        lines.append(&mut daemon);
    }
    lines.extend([
        kv_colored(
            "API Endpoint",
            status.connection.label(),
            conn_role,
            width,
            theme,
        ),
        kv_plain(
            "API Schema",
            status.api_version.as_deref().unwrap_or("unknown"),
            width,
            theme,
        ),
        kv_plain("Mode", status.mode.badge(), width, theme),
        kv_plain("Theme", theme.theme().label(), width, theme),
        kv_plain("Colour Depth", theme.capability().name(), width, theme),
        kv_plain(
            "Image Proto",
            detect_image_protocol_from_env().name(),
            width,
            theme,
        ),
        kv_plain("Render Cap", "30 fps (dirty-flag gated)", width, theme),
        Line::default(),
    ]);
    lines.append(&mut daemon);
    lines.push(Line::styled(
        elide("MARKET FEEDS", width),
        theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
    ));

    for feed in &status.feeds {
        let role = match feed.health {
            FeedHealth::Live => ColorRole::Up,
            FeedHealth::Stale => ColorRole::Warn,
            FeedHealth::Down => ColorRole::Down,
            FeedHealth::Unknown => ColorRole::Muted,
        };
        lines.push(kv_colored(
            feed.provider.name(),
            &format!("{} {}", feed.health.glyph(), feed.health.label()),
            role,
            width,
            theme,
        ));
    }
    lines
}

fn kv_plain(label: &str, value: &str, width: usize, theme: &ResolvedTheme) -> Line<'static> {
    kv_colored(label, value, ColorRole::Fg, width, theme)
}

fn kv_colored(
    label: &str,
    value: &str,
    role: ColorRole,
    width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let label_col = format!("{label:<16}");
    let remaining = width.saturating_sub(16);
    Line::from(vec![
        Span::styled(label_col, theme.style(ColorRole::Muted)),
        Span::styled(elide(value, remaining), theme.style(role)),
    ])
}
