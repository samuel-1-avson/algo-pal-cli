//! Research workspace body: the backtest runner, strategy lab, and report.
//!
//! [`render_pane_content`] is the workspace seam shared with Markets: the
//! generic renderer in [`crate::render`] owns pane borders, titles, focus,
//! zoom, and mouse geometry, and calls this module with a pane's inner
//! rectangle. Rendering is a pure function of [`AppState`] and
//! [`ResolvedTheme`]: it reads no clock, performs no I/O, and only samples an
//! already-loaded report for chart geometry.
//!
//! Panes:
//!
//! - `Backtest`: runner summary and run/awaiting state, with the cost
//!   assumptions of the last completed report;
//! - `Strategy Lab`: YAML DSL editor empty state with real keyboard hints and
//!   a validation placeholder (the editor itself lands with the Phase 5 DSL);
//! - `Report`: the loaded [`BacktestResult`] metrics plus equity and
//!   underwater-drawdown sections drawn by [`crate::widgets::chart`], with the
//!   optimizer and walk-forward views represented as explicit empty states.
//!
//! Output is deterministic: the same state and rectangle produce the same
//! cells, at both 80×24 and 200×60.

use std::fmt::Write as _;

use ap_backtest::BacktestResult;
use ap_core::enums::{ProviderId, Timeframe};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::state::{AppState, DataState, PaneState};
use crate::theme::{ColorRole, ResolvedTheme};
use crate::widgets::chart;
use crate::widgets::gauge::render_density_gauge;
use crate::widgets::hd_chart::{render_braille_drawdown_curve, render_braille_equity_curve};
use crate::widgets::{elide, truncate_to_width};

/// Width of the label column in key/value lines.
const FIELD_WIDTH: usize = 14;
/// Label width when two metric columns share the pane.
const METRIC_LABEL_WIDTH: usize = 15;
/// Label width when four metric columns share a wide hero pane.
const FOUR_COL_LABEL_WIDTH: usize = 11;
/// Panes at least this wide get a two-column metric grid.
const TWO_COLUMN_MIN_WIDTH: usize = 52;
/// Panes at least this wide get a four-column KPI metric grid.
const FOUR_COLUMN_MIN_WIDTH: usize = 96;
/// Width the chart label gutter consumes, including both `|` edges.
const CHART_LABEL_WIDTH: usize = 11;

/// Draws the body of one Research pane into `area`.
///
/// `area` must be the pane's inner rectangle: the caller draws the border,
/// title, focus style, and zoom marker. Pane titles the Research workspace does
/// not own are left untouched, so a caller may invoke this for every visible
/// pane of the workspace.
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
    let lines = match pane.title {
        "Backtest" => backtest_lines(state, area, theme),
        "Strategy Lab" => strategy_lab_lines(state, theme),
        "Report" => report_lines(state, area, theme),
        _ => return,
    };
    let width = usize::from(area.width);
    let mut lines: Vec<Line<'static>> = lines
        .into_iter()
        .map(|line| elide_line(line, width))
        .collect();
    apply_selection(&mut lines, pane, theme);
    frame.render_widget(
        Paragraph::new(lines)
            .style(theme.surface_style())
            .scroll((pane.scroll, 0)),
        area,
    );
}

/// Cuts one styled line to the pane width, ending with an ellipsis when cut.
///
/// Ratatui clips a `Paragraph` at the cell boundary without a marker, which
/// turns words into fragments such as `drawdow` in a narrow Report pane. This
/// preserves the span styles and makes the truncation explicit.
fn elide_line(line: Line<'static>, max: usize) -> Line<'static> {
    if max == 0 {
        return Line::default();
    }
    if line.width() <= max {
        return line;
    }

    // Keep whole spans while they fit in `max - 1` cells, cut the first span
    // that does not without a marker of its own, then spend the last cell on
    // exactly one ellipsis. (`elide` would add a second one.)
    let budget = max - 1;
    let mut used: usize = 0;
    let mut spans = Vec::new();
    let mut ellipsis_style = Style::default();
    for span in line.spans {
        ellipsis_style = span.style;
        let span_width = span.width();
        if used.saturating_add(span_width) <= budget {
            used += span_width;
            spans.push(span);
            continue;
        }
        let text = truncate_to_width(span.content.as_ref(), budget - used);
        if !text.is_empty() {
            spans.push(Span::styled(text, span.style));
        }
        break;
    }
    spans.push(Span::styled("…", ellipsis_style));
    Line::from(spans)
}

/// How the runner reports the state of the last or in-flight run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunState {
    /// No request is in flight and no report has been loaded.
    Awaiting,
    /// At least one API request is in flight.
    Running,
    /// The last run produced a report.
    Complete,
    /// The last request failed and no report is loaded.
    Failed,
}

impl RunState {
    /// The colour role carrying the state without relying on colour alone.
    const fn role(self) -> ColorRole {
        match self {
            Self::Awaiting => ColorRole::Muted,
            Self::Running => ColorRole::Warn,
            Self::Complete => ColorRole::Up,
            Self::Failed => ColorRole::Danger,
        }
    }

    /// The single-word status shown next to the `Status` label.
    const fn label(self) -> &'static str {
        match self {
            Self::Awaiting => "awaiting run",
            Self::Running => "running",
            Self::Complete => "complete",
            Self::Failed => "failed",
        }
    }
}

/// Derives the runner state from the only fields `DataState` exposes.
///
/// `pending_requests` counts every in-flight API call, not only backtests; the
/// runner shows the count on its own line so the word `running` is never the
/// only information on screen.
fn run_state(data: &DataState) -> RunState {
    if data.pending_requests > 0 {
        return RunState::Running;
    }
    if data.backtest.is_some() {
        return RunState::Complete;
    }
    if data.last_error.is_some() {
        return RunState::Failed;
    }
    RunState::Awaiting
}

/// The Backtest pane: configuration in use, run state, and cost assumptions.
fn backtest_lines(state: &AppState, area: Rect, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let data = state.data();
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let compact = height < 12 || width < 34;
    let label_width = if width < 32 { 11 } else { FIELD_WIDTH };
    let (strategy, symbol, timeframe) = runner_fields(data);

    let mut lines = vec![
        heading("Backtest runner", theme),
        status_line(run_state(data), theme),
        field_w("Strategy", strategy, label_width, theme),
        field_w("Symbol", symbol, label_width, theme),
        field_w("Timeframe", timeframe, label_width, theme),
    ];
    if data.pending_requests > 0 {
        let noun = if data.pending_requests == 1 {
            "request"
        } else {
            "requests"
        };
        lines.push(field_w(
            "In flight",
            format!("{} {noun}", data.pending_requests),
            label_width,
            theme,
        ));
    }

    if let Some(error) = &data.last_error
        && data.backtest.is_none()
    {
        lines.push(Line::from(vec![
            Span::styled(
                format!("{:<label_width$}", "Last error"),
                theme.style(ColorRole::Muted),
            ),
            Span::styled(elide(error, 80), theme.style(ColorRole::Danger)),
        ]));
    }

    match data.backtest.as_ref() {
        Some(result) => push_runner_result(&mut lines, result, compact, label_width, theme),
        None => push_runner_empty(&mut lines, data, label_width, theme),
    }

    if let Some(error) = &data.last_error
        && data.backtest.is_some()
    {
        lines.push(blank());
        lines.push(Line::from(vec![
            Span::styled("Last error  ", theme.style(ColorRole::Muted)),
            Span::styled(elide(error, 80), theme.style(ColorRole::Danger)),
        ]));
    }

    lines.push(blank());
    lines.push(Line::from(vec![
        Span::styled(":backtest", theme.style(ColorRole::Accent)),
        Span::styled(" runs · ", theme.style(ColorRole::Muted)),
        Span::styled("Ctrl+K", theme.style(ColorRole::Accent)),
        Span::styled(" palette · ", theme.style(ColorRole::Muted)),
        Span::styled("F1", theme.style(ColorRole::Accent)),
        Span::styled(" keys", theme.style(ColorRole::Muted)),
    ]));
    lines
}

/// The strategy, symbol, and timeframe the next run would use.
fn runner_fields(data: &DataState) -> (&str, &str, &'static str) {
    let result = data.backtest.as_ref();
    let strategy = result
        .map(|result| result.strategy_name.as_str())
        .or_else(|| {
            data.strategy_detail
                .as_ref()
                .map(|detail| detail.summary.name.as_str())
        })
        .unwrap_or("—");
    let (symbol, timeframe) = match (result, data.candles.as_ref()) {
        (Some(result), _) => (result.symbol.as_str(), timeframe_label(result.timeframe)),
        (None, Some(candles)) => (candles.symbol.as_str(), timeframe_label(candles.timeframe)),
        (None, None) => ("—", "—"),
    };
    (strategy, symbol, timeframe)
}

/// Appends the last report's identifiers and cost assumptions.
fn push_runner_result(
    lines: &mut Vec<Line<'static>>,
    result: &BacktestResult,
    compact: bool,
    label_width: usize,
    theme: &ResolvedTheme,
) {
    lines.push(field_w(
        "Venue",
        provider_label(result.provider),
        label_width,
        theme,
    ));
    if compact {
        lines.push(field_w(
            "Fills",
            result.assumptions.execution_model.clone(),
            label_width,
            theme,
        ));
        lines.push(field_w(
            "Fees",
            format!(
                "{:.0} bps · slip {:.0} bps",
                result.assumptions.fee_bps, result.assumptions.slippage_bps
            ),
            label_width,
            theme,
        ));
        lines.push(field_w(
            "Report",
            format!("{} · {} bars", result.id, result.candle_count),
            label_width,
            theme,
        ));
        return;
    }
    lines.push(field_w(
        "Window",
        format!(
            "{} → {} UTC",
            short_stamp(result.start_time),
            short_stamp(result.end_time)
        ),
        label_width,
        theme,
    ));
    lines.push(field_w(
        "Bars",
        result.candle_count.to_string(),
        label_width,
        theme,
    ));
    lines.push(field_w("Report", result.id.clone(), label_width, theme));
    lines.push(blank());
    lines.push(section("Assumptions", theme));
    lines.push(field_w(
        "Fees",
        format!(
            "{:.0} bps · slippage {:.0} bps",
            result.assumptions.fee_bps, result.assumptions.slippage_bps
        ),
        label_width,
        theme,
    ));
    lines.push(field_w(
        "Fills",
        result.assumptions.execution_model.clone(),
        label_width,
        theme,
    ));
    lines.push(field_w(
        "Annualization",
        result.assumptions.annualization_basis.clone(),
        label_width,
        theme,
    ));
    lines.push(field_w(
        "Disclaimer",
        result.assumptions.disclaimer.clone(),
        label_width,
        theme,
    ));
}

/// Appends the awaiting-run guidance when no report is loaded.
fn push_runner_empty(
    lines: &mut Vec<Line<'static>>,
    data: &DataState,
    label_width: usize,
    theme: &ResolvedTheme,
) {
    if let Some(candles) = &data.candles {
        lines.push(field_w(
            "Candles",
            format!("{} loaded", candles.candles.len()),
            label_width,
            theme,
        ));
    }
    lines.push(blank());
    lines.push(Line::from(Span::styled(
        "No report loaded.",
        theme.style(ColorRole::Muted),
    )));
    lines.push(Line::from(Span::raw("Run :backtest --strategy <id>")));
    lines.push(Line::from(Span::raw("    --symbol <symbol> --tf 1h")));
    lines.push(Line::from(Span::raw("    --from YYYY-MM-DD")));
}

fn field_w(
    label: &str,
    value: impl Into<String>,
    label_width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("{label:<label_width$}"),
            theme.style(ColorRole::Muted),
        ),
        Span::styled(value.into(), theme.style(ColorRole::Fg)),
    ])
}

/// The Strategy Lab pane: strategy metadata preview plus editor empty state.
fn strategy_lab_lines(state: &AppState, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let data = state.data();
    let mut lines = vec![heading("YAML strategy editor", theme)];
    if let Some(detail) = &data.strategy_detail {
        lines.push(Line::from(vec![
            Span::styled(
                detail.summary.id.to_string(),
                theme.style(ColorRole::Accent),
            ),
            Span::styled(" · ", theme.style(ColorRole::Muted)),
            Span::styled(detail.summary.name.clone(), theme.style(ColorRole::Fg)),
        ]));
        lines.push(Line::from(Span::styled(
            format!(
                "{} · {}",
                detail.summary.category, detail.summary.description
            ),
            theme.style(ColorRole::Muted),
        )));
        lines.push(blank());
        lines.push(section("Entry rules", theme));
        for rule in &detail.entry_rules {
            lines.push(bullet(rule, theme));
        }
        lines.push(section("Exit rules", theme));
        for rule in &detail.exit_rules {
            lines.push(bullet(rule, theme));
        }
        if !detail.assumptions.is_empty() {
            lines.push(section("Assumptions", theme));
            for item in &detail.assumptions {
                lines.push(bullet(item, theme));
            }
        }
        if !detail.parameters.is_empty() {
            lines.push(section("Parameters", theme));
            for param in &detail.parameters {
                lines.push(Line::from(vec![
                    Span::styled("· ", theme.style(ColorRole::Accent)),
                    Span::styled(format!("{:<16}", param.name), theme.style(ColorRole::Fg)),
                    Span::styled(
                        format!("default {}  [{}..{}]", param.default, param.min, param.max),
                        theme.style(ColorRole::Muted),
                    ),
                ]));
            }
        }
    } else {
        lines.push(Line::from(Span::styled(
            "No strategy open.",
            theme.style(ColorRole::Fg),
        )));
        lines.push(Line::from(Span::styled(
            "Load one with :strategy <id>.",
            theme.style(ColorRole::Muted),
        )));
        lines.push(blank());
    }
    lines.push(field("Validation", "not run · preview only", theme));
    lines.push(field("Editor", "empty · YAML v1", theme));
    lines.push(blank());
    lines.push(hint(":strategy <id>", "open a built-in", theme));
    lines.push(hint(":backtest ...", "run a report", theme));
    lines.push(hint("Ctrl+K", "fuzzy palette", theme));
    lines.push(hint("F1", "key reference", theme));
    lines
}

/// The Report pane: `DuckDB` SQL table when queried, or backtest report / empty state.
fn report_lines(state: &AppState, area: Rect, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    if let Some(sql) = &state.data().sql_result {
        return sql_report_lines(sql, state.data().backtest.is_some(), area, theme);
    }
    match &state.data().backtest {
        Some(result) => report_loaded(result, area, theme),
        None => report_empty(theme),
    }
}

/// Renders the interactive `DuckDB` `:sql` console table inside Research Report.
fn sql_report_lines(
    sql: &crate::state::SqlResultState,
    has_backtest: bool,
    area: Rect,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                "DUCKDB SQL CONSOLE",
                theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    " · {} row(s) · {} ms{}",
                    sql.response.rows.len(),
                    sql.response.elapsed_ms,
                    if sql.response.truncated {
                        " · capped"
                    } else {
                        ""
                    }
                ),
                theme.style(ColorRole::Up),
            ),
        ]),
        Line::from(Span::styled(
            elide(&format!("SQL> {}", sql.query), width),
            theme.style(ColorRole::Muted),
        )),
        blank(),
    ];

    append_sql_table(&mut lines, &sql.response, width, theme);

    lines.push(blank());
    let footer = if has_backtest {
        "Run :sql <SELECT ...> for a new query · :sql clear to restore backtest report"
    } else {
        "Run :sql <SELECT ... FROM candles> · :sql clear to reset"
    };
    lines.push(Line::from(Span::styled(
        footer,
        theme.style(ColorRole::Muted),
    )));
    lines
}

fn append_sql_table(
    lines: &mut Vec<Line<'static>>,
    response: &ap_api::SqlQueryResponse,
    width: usize,
    theme: &ResolvedTheme,
) {
    if response.columns.is_empty() {
        lines.push(Line::from(Span::styled(
            "Query completed with no columns.",
            theme.style(ColorRole::Muted),
        )));
        return;
    }

    let col_count = response.columns.len();
    let mut widths: Vec<usize> = response
        .columns
        .iter()
        .map(|c| c.chars().count().max(4))
        .collect();
    for row in &response.rows {
        for (idx, cell) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(idx) {
                *w = (*w).max(cell.chars().count());
            }
        }
    }
    let max_col =
        ((width.saturating_sub(col_count.saturating_sub(1) * 3)) / col_count.max(1)).max(8);
    for w in &mut widths {
        *w = (*w).min(max_col);
    }

    let header_cells: Vec<String> = response
        .columns
        .iter()
        .zip(&widths)
        .map(|(col, w)| format!("{:<w$}", elide(col, *w)))
        .collect();
    let divider_line = widths
        .iter()
        .map(|w| "─".repeat(*w))
        .collect::<Vec<_>>()
        .join("─┼─");

    lines.push(Line::from(Span::styled(
        header_cells.join(" │ "),
        theme.style(ColorRole::Focus).add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(Span::styled(
        divider_line,
        theme.style(ColorRole::Border),
    )));

    if response.rows.is_empty() {
        lines.push(Line::from(Span::styled(
            "(0 rows returned)",
            theme.style(ColorRole::Muted),
        )));
        return;
    }

    for (row_idx, row) in response.rows.iter().enumerate() {
        let formatted = widths
            .iter()
            .enumerate()
            .map(|(idx, w)| {
                let cell = row.get(idx).map_or("", String::as_str);
                format!("{:<w$}", elide(cell, *w))
            })
            .collect::<Vec<_>>()
            .join(" │ ");
        let row_style = if row_idx % 2 == 0 {
            theme.style(ColorRole::Fg)
        } else {
            theme.style(ColorRole::Muted)
        };
        lines.push(Line::from(Span::styled(formatted, row_style)));
    }
}

/// The Report pane before any backtest has completed.
fn report_empty(theme: &ResolvedTheme) -> Vec<Line<'static>> {
    vec![
        heading("Backtest report", theme),
        blank(),
        Line::from(Span::styled(
            "No backtest report yet.",
            theme.style(ColorRole::Muted),
        )),
        Line::from(Span::raw("Run a backtest from the : line:")),
        Line::from(Span::raw(":backtest --strategy <id>")),
        Line::from(Span::raw("  --symbol <sym> --tf 1h")),
        Line::from(Span::raw("  --from YYYY-MM-DD")),
        blank(),
        Line::from(Span::styled(
            "Metrics, equity and drawdown appear here.",
            theme.style(ColorRole::Muted),
        )),
        blank(),
        field("Optimizer", "not run", theme),
        field("Walk-forward", "not run", theme),
    ]
}

/// The Report pane for a loaded [`BacktestResult`].
fn report_loaded(result: &BacktestResult, area: Rect, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                result.id.clone(),
                theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                " · complete",
                theme.style(ColorRole::Up).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(Span::styled(
            result.strategy_name.clone(),
            theme.bright_style(),
        )),
        Line::from(Span::styled(
            format!(
                "{} · {} · {}",
                result.symbol,
                timeframe_label(result.timeframe),
                provider_label(result.provider)
            ),
            theme.style(ColorRole::Muted),
        )),
        blank(),
        section("Metrics", theme),
    ];
    let metrics = report_metrics(result, width >= FOUR_COLUMN_MIN_WIDTH);
    lines.extend(metric_lines(&metrics, width, theme));

    if width >= TWO_COLUMN_MIN_WIDTH {
        lines.push(gauge_strip(result, theme));
    }
    append_equity_and_drawdown(&mut lines, result, width, height, theme);
    lines.push(blank());
    lines.push(Line::from(Span::styled(
        format!(
            "{} → {} · {} bars",
            short_stamp(result.start_time),
            short_stamp(result.end_time),
            result.candle_count
        ),
        theme.style(ColorRole::Muted),
    )));
    lines.push(Line::from(vec![
        Span::styled(
            format!("{:<FIELD_WIDTH$}", "Capital"),
            theme.style(ColorRole::Muted),
        ),
        Span::styled(
            format!(
                "{} → {}",
                format_money(result.initial_capital),
                format_money(result.final_equity)
            ),
            theme.bright_style(),
        ),
    ]));
    lines.push(field("Optimizer", "not run", theme));
    lines.push(field("Walk-forward", "not run", theme));

    if !result.trades.is_empty() && height >= 34 && width >= 64 {
        append_recent_trades(&mut lines, &result.trades, theme);
    }
    lines
}

fn append_equity_and_drawdown(
    lines: &mut Vec<Line<'static>>,
    result: &BacktestResult,
    width: usize,
    height: usize,
    theme: &ResolvedTheme,
) {
    let use_braille = width >= 26 && height >= 16;
    let eq_height = if use_braille {
        (height / 5).clamp(5, 12)
    } else {
        (height / 6).clamp(3, 6)
    };
    let dd_height = if use_braille {
        (height / 8).clamp(3, 6)
    } else {
        (height / 6).clamp(3, 6)
    };
    let chart_width = width.saturating_sub(CHART_LABEL_WIDTH);
    let strict_ascii = !theme.colors_enabled();

    lines.push(blank());
    lines.push(section("Equity", theme));
    let mut eq_done = false;
    if use_braille {
        let eq_vals: Vec<f64> = result.equity_curve.iter().map(|p| p.equity).collect();
        let bm_vals: Vec<f64> = result.equity_curve.iter().map(|p| p.benchmark).collect();
        let braille = render_braille_equity_curve(
            &eq_vals,
            &bm_vals,
            result.initial_capital,
            width,
            eq_height,
            theme,
        );
        if !braille.is_empty() {
            lines.extend(braille);
            eq_done = true;
        }
    }
    if !eq_done {
        let equity: Vec<chart::EquityPoint> = result
            .equity_curve
            .iter()
            .map(|point| chart::EquityPoint {
                equity: point.equity,
                drawdown_pct: point.drawdown_pct,
            })
            .collect();
        for row in chart::render_equity_curve(&equity, chart_width, eq_height, strict_ascii) {
            lines.push(Line::from(Span::styled(row, theme.style(ColorRole::Fg))));
        }
    }

    lines.push(blank());
    lines.push(section("Drawdown", theme));
    let mut dd_done = false;
    if use_braille {
        let dd_vals: Vec<f64> = result.equity_curve.iter().map(|p| p.drawdown_pct).collect();
        let braille = render_braille_drawdown_curve(&dd_vals, width, dd_height, theme);
        if !braille.is_empty() {
            lines.extend(braille);
            dd_done = true;
        }
    }
    if !dd_done {
        let drawdown: Vec<chart::DrawdownPoint> = result
            .equity_curve
            .iter()
            .map(|point| chart::DrawdownPoint {
                drawdown_pct: point.drawdown_pct,
            })
            .collect();
        for row in chart::render_drawdown_curve(&drawdown, chart_width, dd_height, strict_ascii) {
            lines.push(Line::from(Span::styled(row, theme.style(ColorRole::Down))));
        }
    }
}

fn append_recent_trades(
    lines: &mut Vec<Line<'static>>,
    trades: &[ap_backtest::BacktestTrade],
    theme: &ResolvedTheme,
) {
    lines.push(blank());
    lines.push(section("Recent Trades", theme));
    lines.push(Line::styled(
        format!(
            "{:<8}{:>11}{:>11}{:>12}{:>9}  REASON",
            "ID", "ENTRY", "EXIT", "NET PNL", "RET"
        ),
        theme.surface_alt_style().add_modifier(Modifier::BOLD),
    ));
    for trade in trades.iter().rev().take(6) {
        let pnl_role = sign_role(trade.net_pnl);
        lines.push(Line::from(vec![
            Span::styled(format!("{:<8}", trade.id), theme.style(ColorRole::Muted)),
            Span::styled(
                format!("{:>11.2}", trade.entry_price),
                theme.style(ColorRole::Fg),
            ),
            Span::styled(
                format!("{:>11.2}", trade.exit_price),
                theme.style(ColorRole::Fg),
            ),
            Span::styled(
                format!("{:>12}", signed_money(trade.net_pnl)),
                theme.style(pnl_role),
            ),
            Span::styled(
                format!("{:>9}", signed_percent(trade.return_pct)),
                theme.style(pnl_role),
            ),
            Span::styled(
                format!("  {:?}", trade.exit_reason),
                theme.style(ColorRole::Muted),
            ),
        ]));
    }
}

/// Visual density gauges for Win Rate and Exposure.
fn gauge_strip(result: &BacktestResult, theme: &ResolvedTheme) -> Line<'static> {
    let m = &result.metrics;
    let win_bar = render_density_gauge(m.win_rate_pct, 100.0, 10, !theme.colors_enabled());
    let exp_bar = render_density_gauge(m.exposure_pct, 100.0, 10, !theme.colors_enabled());
    let dd_bar = render_density_gauge(m.max_drawdown_pct, 25.0, 10, !theme.colors_enabled());
    Line::from(vec![
        Span::styled("Win ", theme.style(ColorRole::Muted)),
        Span::styled(win_bar, theme.style(ColorRole::Up)),
        Span::styled("  Exp ", theme.style(ColorRole::Muted)),
        Span::styled(exp_bar, theme.info_style()),
        Span::styled("  DD ", theme.style(ColorRole::Muted)),
        Span::styled(dd_bar, theme.style(ColorRole::Down)),
    ])
}

/// The loaded backtest report as plain text, with the toast label (`y` on the
/// Report pane). One line per headline metric, the same rows the pane shows.
#[must_use]
pub fn copyable_report(state: &AppState) -> Option<(String, String)> {
    let result = state.data().backtest.as_ref()?;
    let mut text = String::from("Backtest report\n");
    for metric in report_metrics(result, true) {
        let _ = writeln!(text, "{:<10}{}", metric.label, metric.value);
    }
    Some(("backtest report".to_owned(), text))
}

/// One headline metric of a loaded report.
struct Metric {
    /// Short label in the grid's first column.
    label: &'static str,
    /// Preformatted value in the second column.
    value: String,
    /// Colour role for the value; the sign or unit always carries the meaning
    /// as well.
    role: ColorRole,
}

/// Headline metrics shown by the Report pane (16 in 4-col wide hero, 10 compact).
fn report_metrics(result: &BacktestResult, extended: bool) -> Vec<Metric> {
    let metrics = &result.metrics;
    let mut rows = vec![
        Metric {
            label: "Net PnL",
            value: signed_money(metrics.net_pnl),
            role: sign_role(metrics.net_pnl),
        },
        Metric {
            label: "Return",
            value: signed_percent(metrics.total_return_pct),
            role: sign_role(metrics.total_return_pct),
        },
        Metric {
            label: "Max DD",
            value: signed_down(metrics.max_drawdown_pct),
            role: ColorRole::Down,
        },
        Metric {
            label: "Avg DD",
            value: signed_down(metrics.avg_drawdown_pct),
            role: ColorRole::Down,
        },
        Metric {
            label: "Sharpe",
            value: ratio(metrics.sharpe_ratio),
            role: ColorRole::Fg,
        },
        Metric {
            label: "Sortino",
            value: ratio(metrics.sortino_ratio),
            role: ColorRole::Fg,
        },
        Metric {
            label: "Win rate",
            value: format!("{:.1}%", metrics.win_rate_pct),
            role: ColorRole::Fg,
        },
        Metric {
            label: "PF",
            value: profit_factor(metrics.profit_factor),
            role: ColorRole::Fg,
        },
        Metric {
            label: "Trades",
            value: metrics.total_trades.to_string(),
            role: ColorRole::Fg,
        },
        Metric {
            label: "Exposure",
            value: format!("{:.0}%", metrics.exposure_pct),
            role: ColorRole::Fg,
        },
    ];
    if extended {
        rows.extend([
            Metric {
                label: "CAGR",
                value: signed_percent(metrics.cagr_pct),
                role: sign_role(metrics.cagr_pct),
            },
            Metric {
                label: "Excess",
                value: signed_percent(metrics.excess_return_pct),
                role: sign_role(metrics.excess_return_pct),
            },
            Metric {
                label: "Calmar",
                value: ratio(metrics.calmar_ratio),
                role: ColorRole::Fg,
            },
            Metric {
                label: "Avg Win",
                value: signed_money(metrics.avg_win),
                role: ColorRole::Up,
            },
            Metric {
                label: "Avg Loss",
                value: signed_money(metrics.avg_loss),
                role: ColorRole::Down,
            },
            Metric {
                label: "Expect",
                value: signed_money(metrics.expectancy),
                role: sign_role(metrics.expectancy),
            },
        ]);
    }
    rows
}

/// Lays metrics out in one, two, or four columns depending on pane width.
fn metric_lines(metrics: &[Metric], width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    if width >= FOUR_COLUMN_MIN_WIDTH {
        let col_width = width.saturating_sub(6) / 4;
        let value_width = col_width.saturating_sub(FOUR_COL_LABEL_WIDTH);
        return metrics
            .chunks(4)
            .map(|row| {
                let mut spans = Vec::new();
                for (idx, metric) in row.iter().enumerate() {
                    if idx > 0 {
                        spans.push(Span::raw("  "));
                    }
                    let mut cell = metric_cell(metric, FOUR_COL_LABEL_WIDTH, value_width, theme);
                    let used: usize = cell.iter().map(Span::width).sum();
                    if used < col_width {
                        cell.push(Span::raw(" ".repeat(col_width - used)));
                    }
                    spans.extend(cell);
                }
                Line::from(spans)
            })
            .collect();
    }
    if width < TWO_COLUMN_MIN_WIDTH {
        return metrics
            .iter()
            .map(|metric| Line::from(metric_cell(metric, FIELD_WIDTH, 0, theme)))
            .collect();
    }

    let half = width.saturating_sub(2) / 2;
    let value_width = half.saturating_sub(METRIC_LABEL_WIDTH);
    metrics
        .chunks(2)
        .map(|pair| {
            let mut spans = metric_cell(&pair[0], METRIC_LABEL_WIDTH, value_width, theme);
            let used = spans.iter().map(Span::width).sum::<usize>().min(half);
            spans.push(Span::raw(" ".repeat(half.saturating_sub(used))));
            if let Some(second) = pair.get(1) {
                spans.push(Span::raw("  "));
                spans.extend(metric_cell(second, METRIC_LABEL_WIDTH, value_width, theme));
            }
            Line::from(spans)
        })
        .collect()
}

/// One metric as padded label and value spans.
fn metric_cell(
    metric: &Metric,
    label_width: usize,
    value_width: usize,
    theme: &ResolvedTheme,
) -> Vec<Span<'static>> {
    let label = format!("{:<width$}", metric.label, width = label_width);
    let value = if value_width == 0 {
        metric.value.clone()
    } else {
        format!(
            "{:<width$}",
            elide(&metric.value, value_width),
            width = value_width
        )
    };
    vec![
        Span::styled(label, theme.style(ColorRole::Muted)),
        Span::styled(value, theme.style(metric.role)),
    ]
}

/// Styles the line a mouse click selected, when it is visible in the pane.
fn apply_selection(lines: &mut [Line<'static>], pane: &PaneState, theme: &ResolvedTheme) {
    let Some(row) = pane.selected_row else {
        return;
    };
    let Some(line) = lines.get_mut(usize::from(row)) else {
        return;
    };
    let style = if theme.colors_enabled() {
        theme.selection_style()
    } else {
        Style::default().add_modifier(Modifier::REVERSED)
    };
    *line = line.clone().style(style);
}

/// A bold accent heading at the top of a pane.
fn heading(text: &str, theme: &ResolvedTheme) -> Line<'static> {
    Line::from(Span::styled(
        text.to_owned(),
        theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
    ))
}

/// A bold accent heading for a section inside a pane.
fn section(text: &str, theme: &ResolvedTheme) -> Line<'static> {
    Line::from(Span::styled(
        text.to_owned(),
        theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
    ))
}

/// A `label value` row with a fixed label column.
fn field(label_text: &str, value_text: impl Into<String>, theme: &ResolvedTheme) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("{label_text:<FIELD_WIDTH$}"),
            theme.style(ColorRole::Muted),
        ),
        Span::styled(value_text.into(), theme.style(ColorRole::Fg)),
    ])
}

/// A keyboard hint row with a fixed key column.
fn hint(key_text: &str, description: &str, theme: &ResolvedTheme) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{key_text:<16}"), theme.style(ColorRole::Accent)),
        Span::styled(description.to_owned(), theme.style(ColorRole::Muted)),
    ])
}

/// A bulleted metadata line in the Strategy Lab preview.
fn bullet(text: &str, theme: &ResolvedTheme) -> Line<'static> {
    Line::from(vec![
        Span::styled("· ", theme.style(ColorRole::Accent)),
        Span::styled(text.to_owned(), theme.style(ColorRole::Fg)),
    ])
}

/// An empty spacer row.
fn blank() -> Line<'static> {
    Line::default()
}

/// The `Status` row of the runner.
fn status_line(run: RunState, theme: &ResolvedTheme) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("{:<FIELD_WIDTH$}", "Status"),
            theme.style(ColorRole::Muted),
        ),
        Span::styled(
            run.label(),
            theme.style(run.role()).add_modifier(Modifier::BOLD),
        ),
    ])
}

/// The wire spelling of a timeframe, for compact display.
const fn timeframe_label(timeframe: Timeframe) -> &'static str {
    match timeframe {
        Timeframe::S1 => "1s",
        Timeframe::M1 => "1m",
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::H1 => "1h",
        Timeframe::H4 => "4h",
        Timeframe::D1 => "1d",
        _ => "?",
    }
}

/// The short display name of a market-data venue.
const fn provider_label(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Hyperliquid => "hyperliquid",
        ProviderId::Kraken => "kraken",
        ProviderId::YahooFinance => "yahoo",
        ProviderId::EcbFrankfurter => "ecb",
        ProviderId::OpenErApi => "open.er-api",
        ProviderId::FxReference => "fx reference",
        ProviderId::Coinbase => "coinbase",
        _ => "venue",
    }
}

/// Formats a timestamp as `MM/DD HH:MM` in UTC.
fn short_stamp(timestamp: Timestamp) -> String {
    let zoned = timestamp.to_zoned(TimeZone::UTC);
    format!(
        "{:02}/{:02} {:02}:{:02}",
        zoned.month(),
        zoned.day(),
        zoned.hour(),
        zoned.minute()
    )
}

/// The colour role of a signed value; the sign glyph is always rendered too.
fn sign_role(value: f64) -> ColorRole {
    if value < 0.0 {
        ColorRole::Down
    } else {
        ColorRole::Up
    }
}

/// A signed percentage, for returns and excess return.
fn signed_percent(value: f64) -> String {
    format!("{value:+.2}%")
}

/// A drawdown magnitude, always rendered with a leading minus.
fn signed_down(value: f64) -> String {
    format!("-{:.2}%", value.abs())
}

/// A ratio clamped to the reference's `[-9.99, 9.99]` display window.
fn ratio(value: f64) -> String {
    if value.is_finite() {
        format!("{:.2}", value.clamp(-9.99, 9.99))
    } else {
        "n/a".to_owned()
    }
}

/// A profit factor with the reference's `x` suffix and display cap.
///
/// A not-a-number or infinite factor is not an edge: `f64::min` would quietly
/// turn `NaN` and `+inf` into the `9.99` cap, which reads like a real result.
/// Those cases render as `--` / `INF` / `-INF` instead.
fn profit_factor(value: f64) -> String {
    if value.is_nan() {
        "--".to_owned()
    } else if value == f64::INFINITY {
        "INF".to_owned()
    } else if value == f64::NEG_INFINITY {
        "-INF".to_owned()
    } else {
        format!("{:.2}x", value.min(9.99))
    }
}

/// A dollar amount with grouped thousands and two decimals.
fn format_money(value: f64) -> String {
    if !value.is_finite() {
        return "n/a".to_owned();
    }
    let negative = value < 0.0;
    let text = format!("{:.2}", value.abs());
    let (integer, fraction) = match text.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (text.as_str(), "00"),
    };
    let grouped = group_thousands(integer);
    if negative {
        format!("-${grouped}.{fraction}")
    } else {
        format!("${grouped}.{fraction}")
    }
}

/// A dollar amount prefixed with `+` for zero and positive values.
fn signed_money(value: f64) -> String {
    if value < 0.0 {
        format_money(value)
    } else {
        format!("+{}", format_money(value))
    }
}

/// Inserts `,` between each group of three integer digits.
fn group_thousands(digits: &str) -> String {
    let length = digits.len();
    let mut grouped = String::with_capacity(length + length / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (length - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::profit_factor;

    #[test]
    fn a_non_finite_profit_factor_never_reads_as_a_real_edge() {
        // `f64::min(NaN, 9.99)` and `f64::min(inf, 9.99)` both return the cap,
        // which made a broken metric look like a perfect 9.99x edge.
        assert_eq!(profit_factor(f64::NAN), "--");
        assert_eq!(profit_factor(f64::INFINITY), "INF");
        assert_eq!(profit_factor(f64::NEG_INFINITY), "-INF");
    }

    #[test]
    fn a_finite_profit_factor_keeps_the_suffix_and_the_cap() {
        assert_eq!(profit_factor(0.0), "0.00x");
        assert_eq!(profit_factor(2.5), "2.50x");
        assert_eq!(profit_factor(12.0), "9.99x");
    }
}
