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
use crate::widgets::{elide, truncate_to_width};

/// Width of the label column in key/value lines.
const FIELD_WIDTH: usize = 14;
/// Label width when two metric columns share the pane.
const METRIC_LABEL_WIDTH: usize = 15;
/// Panes at least this wide get a two-column metric grid.
const TWO_COLUMN_MIN_WIDTH: usize = 52;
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
        "Backtest" => backtest_lines(state, theme),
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
    frame.render_widget(Paragraph::new(lines).scroll((pane.scroll, 0)), area);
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
fn backtest_lines(state: &AppState, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let data = state.data();
    let (strategy, symbol, timeframe) = runner_fields(data);

    let mut lines = vec![
        heading("Backtest runner", theme),
        status_line(run_state(data), theme),
        field("Strategy", strategy, theme),
        field("Symbol", symbol, theme),
        field("Timeframe", timeframe, theme),
    ];
    if data.pending_requests > 0 {
        let noun = if data.pending_requests == 1 {
            "request"
        } else {
            "requests"
        };
        lines.push(field(
            "In flight",
            format!("{} {noun}", data.pending_requests),
            theme,
        ));
    }

    match data.backtest.as_ref() {
        Some(result) => push_runner_result(&mut lines, result, theme),
        None => push_runner_empty(&mut lines, data, theme),
    }

    if let Some(error) = &data.last_error {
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
    theme: &ResolvedTheme,
) {
    lines.push(field("Venue", provider_label(result.provider), theme));
    lines.push(field(
        "Window",
        format!(
            "{} → {} UTC",
            short_stamp(result.start_time),
            short_stamp(result.end_time)
        ),
        theme,
    ));
    lines.push(field("Bars", result.candle_count.to_string(), theme));
    lines.push(field("Report", result.id.clone(), theme));
    lines.push(blank());
    lines.push(section("Assumptions", theme));
    lines.push(field(
        "Fees",
        format!(
            "{:.0} bps · slippage {:.0} bps",
            result.assumptions.fee_bps, result.assumptions.slippage_bps
        ),
        theme,
    ));
    lines.push(field(
        "Fills",
        result.assumptions.execution_model.clone(),
        theme,
    ));
    lines.push(field(
        "Annualization",
        result.assumptions.annualization_basis.clone(),
        theme,
    ));
    lines.push(field(
        "Disclaimer",
        result.assumptions.disclaimer.clone(),
        theme,
    ));
}

/// Appends the awaiting-run guidance when no report is loaded.
fn push_runner_empty(lines: &mut Vec<Line<'static>>, data: &DataState, theme: &ResolvedTheme) {
    if let Some(candles) = &data.candles {
        lines.push(field(
            "Candles",
            format!("{} loaded", candles.candles.len()),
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
            lines.push(field(
                "Parameters",
                detail.parameters.len().to_string(),
                theme,
            ));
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

/// The Report pane: empty state, or metrics plus equity/drawdown sections.
fn report_lines(state: &AppState, area: Rect, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    match &state.data().backtest {
        Some(result) => report_loaded(result, area, theme),
        None => report_empty(theme),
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
            theme.style(ColorRole::Fg),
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
    let metrics = report_metrics(result);
    lines.extend(metric_lines(&metrics, width, theme));

    let chart_width = width.saturating_sub(CHART_LABEL_WIDTH);
    let chart_height = (height / 6).clamp(3, 6);
    let strict_ascii = !theme.colors_enabled();

    lines.push(blank());
    lines.push(section("Equity", theme));
    let equity: Vec<chart::EquityPoint> = result
        .equity_curve
        .iter()
        .map(|point| chart::EquityPoint {
            equity: point.equity,
            drawdown_pct: point.drawdown_pct,
        })
        .collect();
    for row in chart::render_equity_curve(&equity, chart_width, chart_height, strict_ascii) {
        lines.push(Line::from(Span::styled(row, theme.style(ColorRole::Fg))));
    }

    lines.push(blank());
    lines.push(section("Drawdown", theme));
    let drawdown: Vec<chart::DrawdownPoint> = result
        .equity_curve
        .iter()
        .map(|point| chart::DrawdownPoint {
            drawdown_pct: point.drawdown_pct,
        })
        .collect();
    for row in chart::render_drawdown_curve(&drawdown, chart_width, chart_height, strict_ascii) {
        lines.push(Line::from(Span::styled(row, theme.style(ColorRole::Down))));
    }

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
            theme.style(ColorRole::Fg),
        ),
    ]));
    lines.push(field("Optimizer", "not run", theme));
    lines.push(field("Walk-forward", "not run", theme));
    lines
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

/// The ten headline metrics shown by the Report pane.
fn report_metrics(result: &BacktestResult) -> Vec<Metric> {
    let metrics = &result.metrics;
    vec![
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
            value: format!("{:.2}x", metrics.profit_factor.min(9.99)),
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
    ]
}

/// Lays metrics out in one column, or two when the pane is wide enough.
fn metric_lines(metrics: &[Metric], width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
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
