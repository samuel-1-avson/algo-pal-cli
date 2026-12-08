//! Governance workspace body: live risk policy defaults, audit spec, and health.
//!
//! `Risk Policy` reads the real [`ap_core::types::RiskPolicy::default()`]
//! values and safety invariants; `Health` reads live status and feed metrics
//! from [`AppState`]; `Audit` surfaces the BLAKE3 hash-chain contract.

use ap_core::types::RiskPolicy;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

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
        "Risk Policy" => risk_policy_lines(width, theme),
        "Audit" => audit_lines(width, theme),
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
    let policy = RiskPolicy::default();
    let surfaces = theme.surfaces();
    let palette = theme.theme();

    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                " LIVE LOCKED ",
                theme.badge_style(surfaces.up_fg, palette.get(ColorRole::Up)),
            ),
            Span::raw(" "),
            Span::styled(
                elide(
                    "CORE RISK POLICY (ap-core defaults)",
                    width.saturating_sub(14),
                ),
                theme.bright_style(),
            ),
        ]),
        Line::default(),
        kv_colored(
            "Live Lock",
            if policy.live_trading_locked {
                "ENFORCED (true)"
            } else {
                "UNLOCKED"
            },
            ColorRole::Up,
            width,
            theme,
        ),
        kv_colored(
            "Kill Switch",
            if policy.kill_switch_active {
                "ACTIVE"
            } else {
                "OFF (HALT_NEW / FLATTEN / DISCONNECT)"
            },
            if policy.kill_switch_active {
                ColorRole::Danger
            } else {
                ColorRole::Up
            },
            width,
            theme,
        ),
        kv_colored(
            "Shorting",
            if policy.allow_shorting {
                "ALLOWED"
            } else {
                "DISABLED (allow_shorting = false)"
            },
            ColorRole::Warn,
            width,
            theme,
        ),
        Line::default(),
    ];
    lines.extend(risk_policy_cap_rows(&policy, width, theme));
    lines
}

fn risk_policy_cap_rows(
    policy: &RiskPolicy,
    width: usize,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    vec![
        kv_plain(
            "Max Notional",
            &format!("${}", policy.max_order_notional_usd),
            width,
            theme,
        ),
        kv_plain(
            "Daily Loss Cap",
            &format!("{:.1}%", policy.max_daily_loss_pct),
            width,
            theme,
        ),
        kv_plain(
            "Max Drawdown",
            &format!("{:.1}%", policy.max_account_drawdown_pct),
            width,
            theme,
        ),
        kv_plain(
            "Concentration",
            &format!("{:.1}%", policy.max_position_concentration_pct),
            width,
            theme,
        ),
        kv_plain(
            "Max Positions",
            &policy.max_open_positions.to_string(),
            width,
            theme,
        ),
        kv_plain(
            "Leverage Caps",
            &format!(
                "gross {:.1}x · net {:.1}x",
                policy.max_gross_leverage, policy.max_net_leverage
            ),
            width,
            theme,
        ),
        kv_plain(
            "Trading Day TZ",
            &policy.trading_day_time_zone,
            width,
            theme,
        ),
        kv_plain(
            "Spread / Age",
            &format!(
                "{:.0} bps · {} s",
                policy.max_spread_bps, policy.max_data_age_seconds
            ),
            width,
            theme,
        ),
        kv_plain(
            "Blackout Window",
            &format!(
                "{} (±{} m)",
                if policy.blackout_window_enabled {
                    "enabled"
                } else {
                    "disabled"
                },
                policy.blackout_minutes_before_after
            ),
            width,
            theme,
        ),
    ]
}

fn audit_lines(width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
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
                "Live daemon event stream connects to TUI in Phase 5b.",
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
        Line::styled(
            elide("MARKET FEEDS", width),
            theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
        ),
    ];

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
