//! Intelligence workspace body: bots, live 14-strategy manager, and agent console.
//!
//! `Strategies` renders the real [`ap_strategy::StrategyRegistry`] (all 14
//! built-in strategies with category badges, parameter counts, and `Enter` to
//! inspect inside Research). `Bots` and `Agent Console` show honest structured
//! views until Phase 5b (`ap-engine`) and Phase 6 (`ap-ai`) connect.

use ap_strategy::{StrategyCategory, StrategyRegistry};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::state::{AppState, PaneState};
use crate::theme::{ColorRole, ResolvedTheme};
use crate::widgets::{elide, text_width};

/// Draws one Intelligence pane body inside `area`.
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
    let height = usize::from(area.height);
    let focused = state.focus() == pane.id;

    let lines = match pane.title {
        "Bots" => bots_lines(width, theme),
        "Strategies" => strategies_lines(pane, width, height, focused, theme),
        "Agent Console" => agent_console_lines(width, theme),
        _ => vec![Line::styled(
            elide("Intelligence pane", width),
            theme.style(ColorRole::Muted),
        )],
    };
    let lines: Vec<Line<'static>> = lines.into_iter().take(height).collect();
    frame.render_widget(Paragraph::new(lines).style(theme.surface_style()), area);
}

fn bots_lines(width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let header_style = theme.surface_alt_style().add_modifier(Modifier::BOLD);
    vec![
        Line::styled(
            elide("BOT FLEET · GUARDED LIFECYCLE", width),
            theme.bright_style(),
        ),
        Line::styled(
            elide("DRAFT → VALIDATED → BACKTESTED → PAPER_TRADING", width),
            theme.style(ColorRole::Accent),
        ),
        Line::styled(
            format!(
                "{:<width$}",
                elide(
                    "BOT_ID     STRATEGY          SYMBOL    STATE     ALLOC     PNL",
                    width
                ),
                width = width
            ),
            header_style,
        ),
        Line::styled("─".repeat(width), theme.style(ColorRole::Border)),
        Line::default(),
        Line::styled(
            elide("No paper bots running.", width),
            theme.style(ColorRole::Muted),
        ),
        Line::styled(
            elide(
                "Closed-bar bot runners & scheduler arrive in Phase 5b (ap-engine).",
                width,
            ),
            theme.info_style(),
        ),
    ]
}

fn strategies_lines(
    pane: &PaneState,
    width: usize,
    height: usize,
    focused: bool,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let defs = StrategyRegistry::definitions();
    let scroll = usize::from(pane.scroll).min(defs.len().saturating_sub(1));
    let mut lines = Vec::with_capacity(defs.len() + 5);

    lines.push(Line::styled(
        elide(
            &format!("BUILT-IN STRATEGIES · {} REGISTERED", defs.len()),
            width,
        ),
        theme.bright_style(),
    ));
    if height >= 3 {
        let header = if width >= 54 {
            format!(
                "  {:<22}{:<24}{:<11}{:>6}",
                "ID", "NAME", "CATEGORY", "PARAMS"
            )
        } else if width >= 34 {
            format!("  {:<18}{:<10}{:>4}", "ID", "CATEGORY", "PRM")
        } else {
            "  STRATEGY".to_owned()
        };
        lines.push(Line::styled(
            format!("{:<width$}", elide(&header, width), width = width),
            theme.surface_alt_style().add_modifier(Modifier::BOLD),
        ));
    }

    let footer_rows = usize::from(focused);
    for (index, def) in defs.iter().enumerate().skip(scroll) {
        if lines.len() >= height.saturating_sub(footer_rows) {
            break;
        }
        let selected = pane.selected_row == u16::try_from(index).ok();
        lines.push(strategy_row_line(def, selected, width, theme));
    }

    if focused && height > lines.len() {
        lines.push(Line::styled(
            elide("focused · ↑/↓ select · Enter open in Strategy Lab", width),
            theme.style(ColorRole::Muted),
        ));
    }
    lines
}

fn strategy_row_line(
    def: &ap_strategy::StrategyDefinition,
    selected: bool,
    width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let selection = if theme.colors_enabled() {
        theme.selection_style().add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    };
    let surfaces = theme.surfaces();
    let marker = if selected { "▸ " } else { "  " };
    let marker_style = if selected {
        theme.badge_style(surfaces.accent_fg, theme.theme().get(ColorRole::Focus))
    } else {
        theme.style(ColorRole::Muted)
    };
    let cat_style = if selected {
        selection
    } else {
        category_style(def.category, theme)
    };
    let base_style = if selected {
        selection
    } else {
        theme.style(ColorRole::Fg)
    };
    let muted_style = if selected {
        selection
    } else {
        theme.style(ColorRole::Muted)
    };
    let fill_style = if selected {
        selection
    } else {
        Style::default()
    };

    if width >= 54 {
        let id_col = format!("{:<22}", elide(def.id.as_str(), 21));
        let name_col = format!("{:<24}", elide(def.name, 23));
        let cat_col = format!("{:<11}", elide(def.category.as_str(), 10));
        let prm_col = format!("{:>6}", def.params.len());
        let used = text_width(marker)
            + text_width(&id_col)
            + text_width(&name_col)
            + text_width(&cat_col)
            + text_width(&prm_col);
        Line::from(vec![
            Span::styled(marker, marker_style),
            Span::styled(id_col, base_style),
            Span::styled(name_col, muted_style),
            Span::styled(cat_col, cat_style),
            Span::styled(prm_col, muted_style),
            Span::styled(" ".repeat(width.saturating_sub(used)), fill_style),
        ])
    } else if width >= 34 {
        let id_col = format!("{:<18}", elide(def.id.as_str(), 17));
        let cat_col = format!("{:<10}", elide(def.category.as_str(), 9));
        let prm_col = format!("{:>4}", def.params.len());
        let used =
            text_width(marker) + text_width(&id_col) + text_width(&cat_col) + text_width(&prm_col);
        Line::from(vec![
            Span::styled(marker, marker_style),
            Span::styled(id_col, base_style),
            Span::styled(cat_col, cat_style),
            Span::styled(prm_col, muted_style),
            Span::styled(" ".repeat(width.saturating_sub(used)), fill_style),
        ])
    } else {
        Line::from(vec![
            Span::styled(marker, marker_style),
            Span::styled(elide(def.id.as_str(), width.saturating_sub(2)), base_style),
        ])
    }
}

fn agent_console_lines(width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let agents: [(&str, &str, &str); 8] = [
        (
            "Market Analyst",
            "T0",
            "Regime read, levels & scanner setups",
        ),
        ("Risk Officer", "T1", "Exposure audits & policy proposals"),
        (
            "Quant Researcher",
            "T1",
            "DSL v2 synthesis, CPCV/DSR validation",
        ),
        ("News & Macro", "T0", "Catalyst briefs & blackout windows"),
        (
            "Portfolio Mgr",
            "T1",
            "Drift guard, risk parity & rebalances",
        ),
        (
            "Execution Trader",
            "T2",
            "Paper order intents awaiting approval",
        ),
        (
            "Journal Coach",
            "T0",
            "Fill attribution & post-trade reviews",
        ),
        ("Supervisor", "T2", "Multi-step research orchestration"),
    ];

    let mut lines = vec![
        Line::styled(
            elide("AGENT CONSOLE · 8 TIERED ROLES", width),
            theme.bright_style(),
        ),
        Line::styled(
            elide("Phase 6 runtime (ap-ai) · T4 live never autonomous", width),
            theme.info_style(),
        ),
        Line::default(),
    ];

    for (name, tier, desc) in agents {
        let tier_style = match tier {
            "T0" => theme.style(ColorRole::Up),
            "T1" => theme.style(ColorRole::Warn),
            _ => theme.style(ColorRole::Accent),
        };
        let used = 2 + text_width(tier) + 2 + 18;
        let desc_budget = width.saturating_sub(used);
        lines.push(Line::from(vec![
            Span::styled("· ", theme.style(ColorRole::Muted)),
            Span::styled(
                format!("[{tier}] "),
                tier_style.add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{name:<18}"), theme.style(ColorRole::Fg)),
            Span::styled(elide(desc, desc_budget), theme.style(ColorRole::Muted)),
        ]));
    }
    lines
}

fn category_style(category: StrategyCategory, theme: &ResolvedTheme) -> Style {
    match category {
        StrategyCategory::Trend => theme.style(ColorRole::Accent),
        StrategyCategory::Momentum => theme.info_style(),
        StrategyCategory::MeanReversion => theme.style(ColorRole::Warn),
        StrategyCategory::Breakout => theme.style(ColorRole::Up),
        _ => theme.bright_style(),
    }
}
