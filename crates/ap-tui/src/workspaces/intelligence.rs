//! Intelligence workspace body: bots, live 14-strategy manager, and agent console.
//!
//! `Strategies` renders the real [`ap_strategy::StrategyRegistry`] (all 14
//! built-in strategies with category badges, parameter counts, and `Enter` to
//! inspect inside Research). `Bots` lists the bots of the watched ledger's daemon
//! ([`super::daemon_panes`]), or says that no daemon is connected, and `Agent
//! Console` waits for Phase 6 (`ap-ai`).

#![allow(clippy::items_after_test_module)]

use ap_strategy::{StrategyCategory, StrategyRegistry};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::daemon_panes;
use crate::state::{AppState, PaneState};
use crate::theme::{ColorRole, ResolvedTheme};
use crate::widgets::strategy_table::{self, Accuracy, StrategyFilter, StrategyRow};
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
        "Bots" => daemon_panes::bots(state, pane, width, theme)
            .unwrap_or_else(|| bots_lines(width, theme)),
        "Strategies" => strategies_lines(pane, state, width, height, focused, theme),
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
            elide("Not connected to the daemon: bots are not shown.", width),
            theme.style(ColorRole::Warn),
        ),
        Line::styled(
            elide("CLI: algopal bots list | engine status", width),
            theme.info_style(),
        ),
    ]
}

fn strategies_lines(
    pane: &PaneState,
    state: &AppState,
    width: usize,
    height: usize,
    focused: bool,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let view = state.strategy_view();
    let rows = strategy_table::view_rows(state);
    let total = StrategyRegistry::definitions().len();
    let layout = layout_for(width, view.bars);
    let mut lines = Vec::with_capacity(rows.len() + 4);

    lines.push(Line::styled(
        elide(
            &format!(
                "BUILT-IN STRATEGIES · {total} REGISTERED · FILTER {} · SORT {} · BARS {}",
                view.filter.label(),
                view.sort.label(),
                if view.bars { "ON" } else { "OFF" },
            ),
            width,
        ),
        theme.bright_style(),
    ));
    if height >= 3 {
        lines.push(header_line(&layout, width, theme));
    }
    if rows.is_empty() {
        lines.push(Line::styled(
            elide(
                empty_message(view.filter, state.daemon_link().live().is_some()),
                width,
            ),
            theme.style(ColorRole::Muted),
        ));
    }

    let footer_rows = usize::from(focused);
    let selected = pane.selected_row.map(usize::from);
    let scroll = usize::from(pane.scroll).min(rows.len().saturating_sub(1));
    for (index, row) in rows.iter().enumerate().skip(scroll) {
        if lines.len() >= height.saturating_sub(footer_rows) {
            break;
        }
        lines.push(row_line(
            row,
            &layout,
            selected == Some(index),
            width,
            theme,
        ));
    }

    if focused && height > lines.len() {
        lines.push(Line::styled(
            elide(
                "focused · ↑/↓ select · Enter open · Alt+f filter · Alt+o sort · Alt+b bars",
                width,
            ),
            theme.style(ColorRole::Muted),
        ));
    }
    lines
}

/// One Strategies column, in draw order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Name,
    Category,
    Status,
    Accuracy,
    WinRate,
    Trades,
    Pnl,
}

/// Every column, in the order they are drawn.
const ALL_COLUMNS: [Column; 7] = [
    Column::Name,
    Column::Category,
    Column::Status,
    Column::Accuracy,
    Column::WinRate,
    Column::Trades,
    Column::Pnl,
];

/// Columns dropped first when the pane is too narrow, most expendable first.
const DROP_ORDER: [Column; 5] = [
    Column::Category,
    Column::Pnl,
    Column::Trades,
    Column::Status,
    Column::WinRate,
];

/// Width of the selection marker that precedes every row.
const MARKER_WIDTH: usize = 2;

impl Column {
    fn header(self) -> &'static str {
        match self {
            Self::Name => "STRATEGY",
            Self::Category => "CATEGORY",
            Self::Status => "STATUS",
            Self::Accuracy => "ACCURACY",
            Self::WinRate => "WIN RATE",
            Self::Trades => "TRD",
            Self::Pnl => "NET PNL",
        }
    }

    /// Cell width. A metric column with bars is a 5-cell bar, a space, and a percentage.
    fn width(self, bars: bool) -> usize {
        match self {
            Self::Name => 22,
            Self::Category => 10,
            Self::Status => 6,
            Self::Accuracy | Self::WinRate => {
                if bars {
                    14
                } else {
                    6
                }
            }
            Self::Trades => 4,
            Self::Pnl => 11,
        }
    }

    fn right_aligned(self) -> bool {
        matches!(
            self,
            Self::Accuracy | Self::WinRate | Self::Trades | Self::Pnl
        )
    }
}

/// The narrowest the name column is drawn. A shorter name is still readable.
const NAME_MIN: usize = 14;

/// The Strategies columns for one pane width: which columns are drawn, whether
/// the metric cells draw bars, and how wide the name column is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Layout {
    columns: Vec<Column>,
    bars: bool,
    name_width: usize,
}

impl Layout {
    /// The drawn width of one column under this layout.
    fn width_of(&self, column: Column) -> usize {
        if column == Column::Name {
            self.name_width
        } else {
            column.width(self.bars)
        }
    }

    /// The total drawn width: the marker, every column, and the gaps between them.
    fn span(&self) -> usize {
        MARKER_WIDTH
            + self
                .columns
                .iter()
                .map(|column| self.width_of(*column))
                .sum::<usize>()
            + self.columns.len().saturating_sub(1)
    }
}

/// Whether `columns` fit `width` with the name column at its narrowest.
fn fits(columns: &[Column], width: usize, bars: bool) -> bool {
    let others: usize = columns
        .iter()
        .filter(|column| **column != Column::Name)
        .map(|column| column.width(bars))
        .sum();
    MARKER_WIDTH + NAME_MIN + others + columns.len().saturating_sub(1) <= width
}

/// The layout for `width`. Columns drop in [`DROP_ORDER`] until the table fits.
/// With bars, the layout falls back to plain percentages when fewer than four
/// columns remain or even the narrowest name does not fit.
fn layout_for(width: usize, bars: bool) -> Layout {
    let mut columns = ALL_COLUMNS.to_vec();
    for dropped in DROP_ORDER {
        if fits(&columns, width, bars) {
            break;
        }
        columns.retain(|column| *column != dropped);
    }
    if bars && (columns.len() < 4 || !fits(&columns, width, bars)) {
        return layout_for(width, false);
    }
    let others: usize = columns
        .iter()
        .filter(|column| **column != Column::Name)
        .map(|column| column.width(bars))
        .sum();
    let gaps = columns.len().saturating_sub(1);
    let name_width = width
        .saturating_sub(MARKER_WIDTH + others + gaps)
        .clamp(NAME_MIN, Column::Name.width(bars));
    Layout {
        columns,
        bars,
        name_width,
    }
}

/// Clips `text` to `width` and pads it, right-aligned for numbers.
fn fit(text: &str, width: usize, right: bool) -> String {
    let clipped = elide(text, width);
    if right {
        format!("{clipped:>width$}")
    } else {
        format!("{clipped:<width$}")
    }
}

fn header_line(layout: &Layout, width: usize, theme: &ResolvedTheme) -> Line<'static> {
    let mut text = String::from("  ");
    for (index, column) in layout.columns.iter().enumerate() {
        if index > 0 {
            text.push(' ');
        }
        text.push_str(&fit(
            column.header(),
            layout.width_of(*column),
            column.right_aligned(),
        ));
    }
    Line::styled(
        format!("{text:<width$}"),
        theme.surface_alt_style().add_modifier(Modifier::BOLD),
    )
}

/// The text of one cell. An unknown metric reads `--`.
fn cell(row: &StrategyRow, column: Column, bars: bool) -> String {
    match column {
        Column::Name => row.name.to_owned(),
        Column::Category => row.category.as_str().to_owned(),
        Column::Status => row.status.label().to_owned(),
        Column::Accuracy => accuracy_cell(row.accuracy, bars),
        Column::WinRate => metric_cell(row.win_rate_pct, bars),
        Column::Trades => row
            .trades
            .map_or_else(|| "--".to_owned(), |count| count.to_string()),
        Column::Pnl => strategy_table::format_pnl(row.net_pnl),
    }
}

/// The rate, or how many signals there were when they are too few for one.
fn accuracy_cell(accuracy: Option<Accuracy>, bars: bool) -> String {
    match accuracy {
        Some(few) if few.pct().is_none() => match (few.signals, bars) {
            (1, true) => "1 signal".to_owned(),
            (count, true) => format!("{count} signals"),
            (count, false) => format!("{count} sig"),
        },
        known => metric_cell(known.and_then(Accuracy::pct), bars),
    }
}

fn metric_cell(pct: Option<f64>, bars: bool) -> String {
    if bars {
        format!(
            "{} {}",
            strategy_table::pct_bar(pct, 5, false),
            strategy_table::format_pct(pct)
        )
    } else {
        strategy_table::format_pct(pct)
    }
}

fn row_line(
    row: &StrategyRow,
    layout: &Layout,
    selected: bool,
    width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let selection = if theme.colors_enabled() {
        theme.selection_style().add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    };
    let marker = if selected { "▸ " } else { "  " };
    let marker_style = if selected {
        theme.badge_style(
            theme.surfaces().accent_fg,
            theme.theme().get(ColorRole::Focus),
        )
    } else {
        theme.style(ColorRole::Muted)
    };
    let mut spans = vec![Span::styled(marker, marker_style)];
    for (index, column) in layout.columns.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" ", fill_style(selected, selection)));
        }
        let style = if selected {
            selection
        } else {
            cell_style(row, *column, theme)
        };
        let text = fit(
            &cell(row, *column, layout.bars),
            layout.width_of(*column),
            column.right_aligned(),
        );
        spans.push(Span::styled(text, style));
    }
    let used = layout.span();
    spans.push(Span::styled(
        " ".repeat(width.saturating_sub(used)),
        fill_style(selected, selection),
    ));
    Line::from(spans)
}

fn fill_style(selected: bool, selection: Style) -> Style {
    if selected {
        selection
    } else {
        Style::default()
    }
}

fn cell_style(row: &StrategyRow, column: Column, theme: &ResolvedTheme) -> Style {
    match column {
        Column::Accuracy if row.accuracy.and_then(Accuracy::pct).is_none() => {
            theme.style(ColorRole::Muted)
        }
        Column::Name | Column::Accuracy | Column::WinRate => theme.style(ColorRole::Fg),
        Column::Category => category_style(row.category, theme),
        Column::Status | Column::Trades => theme.style(ColorRole::Muted),
        Column::Pnl => match row.net_pnl {
            Some(value) if value > 0.0 => theme.style(ColorRole::Up),
            Some(value) if value < 0.0 => theme.style(ColorRole::Warn),
            _ => theme.style(ColorRole::Muted),
        },
    }
}

/// What the pane says when the filter leaves no rows.
fn empty_message(filter: StrategyFilter, connected: bool) -> &'static str {
    match filter {
        StrategyFilter::All => "No built-in strategies are registered.",
        StrategyFilter::Active if connected => {
            "No running bot trades a built-in strategy. Alt+f shows the next filter."
        }
        StrategyFilter::Paused if connected => "No strategy has only paused bots. Alt+f shows ALL.",
        StrategyFilter::Active | StrategyFilter::Paused => {
            "Not connected to the daemon, so this list cannot show running bots. CLI: algopal bots list. Alt+f shows ALL."
        }
    }
}

#[cfg(test)]
mod layout_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{Column, NAME_MIN, layout_for};

    #[test]
    fn a_narrow_pane_keeps_the_name_and_accuracy_and_drops_bars() {
        let layout = layout_for(25, true);
        assert!(!layout.bars, "bars need four columns; this pane fits two");
        assert!(layout.columns.contains(&Column::Name));
        assert!(layout.columns.contains(&Column::Accuracy));
        assert!(
            layout.span() <= 25,
            "the table fits the pane: {}",
            layout.span()
        );
    }

    #[test]
    fn a_wide_pane_keeps_every_column_and_the_bars() {
        let layout = layout_for(200, true);
        assert!(layout.bars);
        assert_eq!(layout.columns.len(), 7);
        assert_eq!(layout.name_width, 22);
    }

    #[test]
    fn bars_are_never_drawn_with_fewer_than_four_columns() {
        for width in 10..=200 {
            let layout = layout_for(width, true);
            assert!(
                !layout.bars || layout.columns.len() >= 4,
                "width {width}: {} columns with bars",
                layout.columns.len()
            );
        }
    }

    #[test]
    fn the_name_column_never_shrinks_below_its_minimum() {
        for width in 10..=200 {
            let layout = layout_for(width, false);
            assert!(layout.name_width >= NAME_MIN, "width {width}");
        }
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
