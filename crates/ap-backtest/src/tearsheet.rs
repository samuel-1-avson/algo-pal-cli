//! Offline, self-contained HTML tearsheet for a backtest result.
//!
//! The generated document embeds every style and chart inline: no script, no
//! web font, no external image, and no network URL of any kind. It is safe to
//! open from disk, attach to a research note, or archive alongside a paper
//! ledger. Every piece of text that originates from a strategy, instrument,
//! trade, or reality-check report is HTML-escaped before it is written.
//!
//! The page contains:
//!
//! - headline metrics and the run's cost/execution assumptions;
//! - an inline SVG equity curve with the buy-and-hold benchmark;
//! - an inline SVG underwater drawdown curve;
//! - a monthly return heatmap computed from the equity curve;
//! - an inline SVG MAE/MFE scatter, with excursions measured from the bars, or
//!   the reason they could not be measured;
//! - the realized trade table (capped for size);
//! - the Reality-Check verdict, checks, cost stress, and assumptions.
//!
//! Output is bounded for very long runs: curves are sampled to at most
//! [`MAX_CURVE_POINTS`] points, the scatter and trade table are capped, and
//! the whole document stays comfortably below the 500 KB artifact budget.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::format_push_string,
    clippy::too_many_lines,
    clippy::manual_let_else,
    clippy::items_after_statements
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_indicators::CandleView;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::model::{BacktestResult, BacktestTrade, EquityPoint, ExitReason, TradeSide};
use crate::reality_check::{
    RealityCheckAction, RealityCheckCheck, RealityCheckCheckCode, RealityCheckCheckStatus,
    RealityCheckReport, RealityCheckVerdict,
};

/// Maximum number of points drawn in each line chart.
pub const MAX_CURVE_POINTS: usize = 1000;

/// Maximum number of trades plotted in the MAE/MFE scatter.
pub const MAX_SCATTER_TRADES: usize = 500;

/// Maximum number of rows written to the trade table.
pub const MAX_TABLE_ROWS: usize = 200;

/// Hard size budget for one tearsheet, in bytes.
pub const MAX_TEARSHEET_BYTES: usize = 500 * 1024;

/// Reality-check section passed to [`render_html`].
#[derive(Debug, Clone, Copy)]
pub enum RealityCheckSection<'a> {
    /// A completed Reality-Check report.
    Report(&'a RealityCheckReport),
    /// The check could not be run; the reason is shown in the report.
    Unavailable {
        /// Plain-language reason, already safe for display.
        reason: &'a str,
    },
}

/// Inputs of one tearsheet render.
#[derive(Debug, Clone, Copy)]
pub struct TearsheetInput<'a> {
    /// The completed historical backtest.
    pub result: &'a BacktestResult,
    /// The same closed bars the backtest consumed, for MAE/MFE excursions.
    ///
    /// Without them, or with others, the page says that excursions are
    /// unavailable and why.
    pub candles: &'a [Candle],
    /// Reality-check outcome to show.
    pub reality_check: RealityCheckSection<'a>,
    /// How much of the window that was asked for the bars cover, in words, or
    /// `None` when that is not known.
    ///
    /// The page names the bars it used. Only this tells a reader that some of
    /// the window was not there.
    pub coverage: Option<&'a str>,
}

/// What [`write_tearsheet`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TearsheetExport {
    /// Number of bytes written.
    pub size_bytes: u64,
}

/// Safe default file name for a tearsheet, derived from the run identity.
///
/// Every non-ASCII or separator character is folded to `-`, so the result can
/// be joined to any directory without escaping it.
#[must_use]
pub fn suggested_file_name(result: &BacktestResult) -> String {
    let symbol = slug(&result.symbol);
    let symbol = if symbol.is_empty() { "run" } else { &symbol };
    let timeframe = timeframe_label(result.timeframe);
    let strategy = slug(result.strategy_id.as_str());
    let strategy = if strategy.is_empty() {
        "strategy"
    } else {
        &strategy
    };
    let run_id = slug(&result.id);
    let run_id = if run_id.is_empty() {
        "backtest"
    } else {
        &run_id
    };
    format!("tearsheet-{symbol}-{timeframe}-{strategy}-{run_id}.html")
}

/// Lowercase ASCII slug with `-` separators; never contains path punctuation.
fn slug(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == '_' || ch == '-' || ch == '/' || ch.is_whitespace())
            && !out.ends_with('-')
            && !out.is_empty()
        {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_owned()
}

/// Renders the complete, self-contained HTML document.
#[must_use]
pub fn render_html(input: &TearsheetInput<'_>) -> String {
    let result = input.result;
    let title = format!(
        "{} · {} · {} tearsheet",
        result.symbol,
        result.strategy_name,
        timeframe_label(result.timeframe)
    );
    let mut out = String::with_capacity(96 * 1024);
    out.push_str("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    out.push_str(&format!("<title>{}</title>\n", esc(&title)));
    out.push_str("<style>\n");
    out.push_str(CSS);
    out.push_str("</style>\n</head>\n<body>\n<main>\n");
    write_header(&mut out, result, input.candles.len(), input.coverage);
    write_kpis(&mut out, result);
    write_equity(&mut out, result);
    write_drawdown(&mut out, result);
    write_monthly(&mut out, result);
    write_excursions(&mut out, result, input.candles);
    write_trades(&mut out, result);
    write_reality_check(&mut out, input.reality_check);
    write_assumptions(&mut out, result);
    out.push_str("<footer><p>Generated ");
    out.push_str(&esc(&utc_time(result.generated_at)));
    out.push_str(" · Offline, self-contained tearsheet · no external resources · research only, paper trading only.</p></footer>\n");
    out.push_str("</main>\n</body>\n</html>\n");
    out
}

/// Writes the tearsheet to `path`, creating parent directories as needed.
///
/// # Errors
///
/// Returns the underlying I/O error when a directory cannot be created or the
/// file cannot be written.
pub fn write_tearsheet(path: &Path, input: &TearsheetInput<'_>) -> io::Result<TearsheetExport> {
    let html = render_html(input);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, html.as_bytes())?;
    Ok(TearsheetExport {
        size_bytes: html.len() as u64,
    })
}

/// Escapes text for HTML content and attribute use.
fn esc(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Stable label of a timeframe.
fn timeframe_label(timeframe: Timeframe) -> &'static str {
    match timeframe {
        Timeframe::S1 => "1s",
        Timeframe::M1 => "1m",
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::H1 => "1h",
        Timeframe::H4 => "4h",
        Timeframe::D1 => "1d",
        _ => "unknown",
    }
}

/// Formats an instant as UTC date and time.
fn utc_time(time: Timestamp) -> String {
    time.to_zoned(TimeZone::UTC)
        .strftime("%Y-%m-%d %H:%M UTC")
        .to_string()
}

/// Formats a finite number; non-finite values render as `n/a`.
fn num(value: f64, digits: usize) -> String {
    if value.is_finite() {
        format!("{value:.digits$}")
    } else {
        "n/a".to_owned()
    }
}

/// Formats a signed percentage, for example `+12.34%`.
fn signed_pct(value: f64, digits: usize) -> String {
    if !value.is_finite() {
        return "n/a".to_owned();
    }
    let sign = if value > 0.0 { "+" } else { "" };
    format!("{sign}{value:.digits$}%")
}

/// Formats a percentage without a forced plus sign.
fn plain_pct(value: f64, digits: usize) -> String {
    if value.is_finite() {
        format!("{value:.digits$}%")
    } else {
        "n/a".to_owned()
    }
}

/// Formats a money amount with thousands separators.
fn money(value: f64) -> String {
    if !value.is_finite() {
        return "n/a".to_owned();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let fixed = format!("{:.2}", value.abs());
    let (whole, cents) = fixed.split_once('.').unwrap_or((fixed.as_str(), "00"));
    let mut grouped = String::with_capacity(whole.len() + whole.len() / 3);
    for (index, ch) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    format!("{sign}${grouped}.{cents}")
}

/// Compact money label for chart axes.
fn money_compact(value: f64) -> String {
    if !value.is_finite() {
        return "n/a".to_owned();
    }
    let magnitude = value.abs();
    if magnitude >= 1_000_000.0 {
        format!("${:.2}M", value / 1_000_000.0)
    } else if magnitude >= 1_000.0 {
        format!("${:.1}k", value / 1_000.0)
    } else {
        format!("${value:.0}")
    }
}

/// Formats a drawdown percentage on an axis.
fn dd_compact(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.1}%")
    } else {
        "n/a".to_owned()
    }
}

/// A metric tile.
struct Tile<'a> {
    label: &'static str,
    value: String,
    class: &'static str,
    hint: &'a str,
}

fn write_header(
    out: &mut String,
    result: &BacktestResult,
    candle_len: usize,
    coverage: Option<&str>,
) {
    out.push_str("<header class=\"hero\">\n<div class=\"hero-top\">\n");
    out.push_str("<div>\n<div class=\"eyebrow\">QUANT//OS · research tearsheet</div>\n");
    out.push_str(&format!(
        "<h1>{} <span class=\"sym\">{}</span></h1>\n",
        esc(&result.strategy_name),
        esc(&result.symbol)
    ));
    out.push_str(&format!(
        "<p class=\"sub\">{} · {} · {} bars · {} → {}</p>\n",
        esc(result.strategy_id.as_str()),
        esc(timeframe_label(result.timeframe)),
        result.candle_count,
        esc(&utc_time(result.start_time)),
        esc(&utc_time(result.end_time))
    ));
    if let Some(coverage) = coverage {
        out.push_str(&format!("<p class=\"sub\">{}</p>\n", esc(coverage)));
    }
    out.push_str("</div>\n<div class=\"run-meta\">\n");
    out.push_str(&format!(
        "<div><span>Run</span><strong>{}</strong></div>\n",
        esc(&result.id)
    ));
    out.push_str(&format!(
        "<div><span>Venue</span><strong>{}</strong></div>\n",
        esc(provider_label(result.provider))
    ));
    out.push_str(&format!(
        "<div><span>Generated</span><strong>{}</strong></div>\n",
        esc(&utc_time(result.generated_at))
    ));
    out.push_str("</div>\n</div>\n");
    out.push_str("<div class=\"chips\">\n");
    out.push_str(&format!(
        "<span class=\"chip\">{} bars</span>",
        if candle_len == 0 {
            "no candles supplied".to_owned()
        } else {
            format!("{candle_len} candles")
        }
    ));
    out.push_str(&format!(
        "<span class=\"chip\">fees {} bps</span>",
        num(result.assumptions.fee_bps, 2)
    ));
    out.push_str(&format!(
        "<span class=\"chip\">slippage {} bps</span>",
        num(result.assumptions.slippage_bps, 2)
    ));
    out.push_str(&format!(
        "<span class=\"chip\">{} annualization</span>",
        esc(&result.assumptions.annualization_basis)
    ));
    out.push_str("</div>\n</header>\n");
}

fn provider_label(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Coinbase => "Coinbase",
        ProviderId::Kraken => "Kraken",
        ProviderId::Hyperliquid => "Hyperliquid",
        ProviderId::YahooFinance => "Yahoo Finance",
        ProviderId::EcbFrankfurter => "ECB / Frankfurter",
        ProviderId::OpenErApi => "Open ER API",
        ProviderId::FxReference => "FX reference",
        _ => "Unknown",
    }
}

fn write_kpis(out: &mut String, result: &BacktestResult) {
    let m = &result.metrics;
    let return_class = if m.total_return_pct >= 0.0 {
        "pos"
    } else {
        "neg"
    };
    let pnl_class = if m.net_pnl >= 0.0 { "pos" } else { "neg" };
    let tiles = [
        Tile {
            label: "Total return",
            value: signed_pct(m.total_return_pct, 2),
            class: return_class,
            hint: "compounded, net of fees",
        },
        Tile {
            label: "Net P&L",
            value: money(m.net_pnl),
            class: pnl_class,
            hint: "realized",
        },
        Tile {
            label: "CAGR",
            value: signed_pct(m.cagr_pct, 2),
            class: if m.cagr_pct >= 0.0 { "pos" } else { "neg" },
            hint: "annualized",
        },
        Tile {
            label: "Sharpe",
            value: num(m.sharpe_ratio, 2),
            class: "neutral",
            hint: "annualized, rf = 0",
        },
        Tile {
            label: "Sortino",
            value: num(m.sortino_ratio, 2),
            class: "neutral",
            hint: "downside deviation",
        },
        Tile {
            label: "Max drawdown",
            value: plain_pct(-m.max_drawdown_pct.abs(), 2),
            class: "neg",
            hint: "peak to trough",
        },
        Tile {
            label: "Profit factor",
            value: num(m.profit_factor, 2),
            class: "neutral",
            hint: "gross win / loss",
        },
        Tile {
            label: "Win rate",
            value: plain_pct(m.win_rate_pct, 1),
            class: "neutral",
            hint: &format!("{} closed trades", m.total_trades),
        },
        Tile {
            label: "Expectancy",
            value: money(m.expectancy),
            class: if m.expectancy >= 0.0 { "pos" } else { "neg" },
            hint: "per trade",
        },
        Tile {
            label: "Buy & hold",
            value: signed_pct(m.benchmark_buy_hold_pct, 2),
            class: if m.benchmark_buy_hold_pct >= 0.0 {
                "pos"
            } else {
                "neg"
            },
            hint: "same bars",
        },
        Tile {
            label: "Excess return",
            value: signed_pct(m.excess_return_pct, 2),
            class: if m.excess_return_pct >= 0.0 {
                "pos"
            } else {
                "neg"
            },
            hint: "vs buy & hold",
        },
        Tile {
            label: "Exposure",
            value: plain_pct(m.exposure_pct, 1),
            class: "neutral",
            hint: "bars in market",
        },
    ];

    out.push_str(
        "<section id=\"summary\" class=\"panel\">\n<h2>Summary</h2>\n<div class=\"kpis\">\n",
    );
    for tile in &tiles {
        out.push_str("<div class=\"kpi\">\n");
        out.push_str(&format!(
            "<span class=\"kpi-label\">{}</span>\n",
            tile.label
        ));
        out.push_str(&format!(
            "<strong class=\"kpi-value {}\">{}</strong>\n",
            tile.class,
            esc(&tile.value)
        ));
        out.push_str(&format!(
            "<span class=\"kpi-hint\">{}</span>\n",
            esc(tile.hint)
        ));
        out.push_str("</div>\n");
    }
    out.push_str("</div>\n");
    out.push_str(&format!(
        "<p class=\"fine\">Final equity {} · initial capital {} · benchmark {} · avg drawdown {} · VaR95 {} · ES95 {}</p>\n",
        money(result.final_equity),
        money(result.initial_capital),
        money(m.benchmark_buy_hold_pct / 100.0 * result.initial_capital + result.initial_capital),
        plain_pct(m.avg_drawdown_pct.abs(), 2),
        plain_pct(m.var95_pct, 2),
        plain_pct(m.expected_shortfall95_pct, 2)
    ));
    out.push_str("</section>\n");
}

/// Picks at most `max_points` indices, evenly spread, that always include the
/// first, the last and every index in `extra` (the deepest drawdown and the
/// highest equity). Room for `extra` is set aside before the rest is spread,
/// so a point that matters is never thinned out again.
fn sampled_indices(len: usize, max_points: usize, extra: &[usize]) -> Vec<usize> {
    if len <= max_points {
        return (0..len).collect();
    }
    let slots = max_points.saturating_sub(extra.len()).max(2);
    let step = (len - 1) as f64 / (slots - 1) as f64;
    let mut indices: Vec<usize> = (0..slots)
        .map(|slot| ((slot as f64 * step).round() as usize).min(len - 1))
        .chain(extra.iter().copied().filter(|&index| index < len))
        .collect();
    indices.sort_unstable();
    indices.dedup();
    indices
}

/// A bar's drawdown as the underwater chart draws it: zero at a peak and
/// negative below it. `None` when the bar has no finite value.
///
/// The simulator records the loss as a positive percentage, and the metrics,
/// the golden fixtures and the JSON output all rely on that. The sign changes
/// here, for display, and nowhere else.
fn underwater_pct(point: &EquityPoint) -> Option<f64> {
    point
        .drawdown_pct
        .is_finite()
        .then(|| -point.drawdown_pct.abs())
}

/// Index and value of the first bar at the deepest drawdown; `None` when the
/// curve never falls below its peak.
fn deepest_drawdown(curve: &[EquityPoint]) -> Option<(usize, f64)> {
    let mut deepest: Option<(usize, f64)> = None;
    for (index, point) in curve.iter().enumerate() {
        if let Some(value) = underwater_pct(point)
            && value < deepest.map_or(0.0, |(_, worst)| worst)
        {
            deepest = Some((index, value));
        }
    }
    deepest
}

/// Builds an SVG polyline path through `points`.
fn polyline(points: &[(f64, f64)]) -> String {
    let mut path = String::with_capacity(points.len() * 14);
    for (index, (x, y)) in points.iter().enumerate() {
        if index == 0 {
            let _ = write!(path, "M{x:.1},{y:.1}");
        } else {
            let _ = write!(path, " L{x:.1},{y:.1}");
        }
    }
    path
}

fn write_equity(out: &mut String, result: &BacktestResult) {
    out.push_str("<section id=\"equity-curve\" class=\"panel\">\n");
    out.push_str("<div class=\"panel-head\"><h2>Equity curve</h2><p>Mark-to-market equity with the buy-and-hold benchmark.</p></div>\n");
    let curve = &result.equity_curve;
    if curve.is_empty() {
        out.push_str("<div class=\"empty\">No equity points were recorded.</div>\n</section>\n");
        return;
    }
    let mut max_equity = f64::NEG_INFINITY;
    let mut min_equity = f64::INFINITY;
    let mut best_equity_index = 0usize;
    for (index, point) in curve.iter().enumerate() {
        if point.equity.is_finite() {
            if point.equity > max_equity {
                max_equity = point.equity;
                best_equity_index = index;
            }
            if point.equity < min_equity {
                min_equity = point.equity;
            }
        }
    }
    let worst_dd_index = deepest_drawdown(curve).map_or(0, |(index, _)| index);
    let mut max_value = max_equity.max(result.initial_capital);
    let mut min_value = min_equity.min(result.initial_capital);
    if !max_value.is_finite() || !min_value.is_finite() {
        max_value = 1.0;
        min_value = 0.0;
    }
    if (max_value - min_value).abs() < f64::EPSILON {
        max_value += 1.0;
        min_value -= 1.0;
    }
    let pad = (max_value - min_value) * 0.06;
    let max_value = max_value + pad;
    let min_value = min_value - pad;

    const W: f64 = 1000.0;
    const H: f64 = 320.0;
    const LEFT: f64 = 72.0;
    const RIGHT: f64 = 18.0;
    const TOP: f64 = 18.0;
    const BOTTOM: f64 = 34.0;
    let plot_w = W - LEFT - RIGHT;
    let plot_h = H - TOP - BOTTOM;
    let x_at = |index: usize| -> f64 {
        if curve.len() <= 1 {
            LEFT
        } else {
            LEFT + (index as f64 / (curve.len() - 1) as f64) * plot_w
        }
    };
    let y_at =
        |value: f64| -> f64 { TOP + ((max_value - value) / (max_value - min_value)) * plot_h };

    let indices = sampled_indices(
        curve.len(),
        MAX_CURVE_POINTS,
        &[best_equity_index, worst_dd_index],
    );
    let equity_points: Vec<(f64, f64)> = indices
        .iter()
        .map(|&index| {
            let value = if curve[index].equity.is_finite() {
                curve[index].equity
            } else {
                0.0
            };
            (x_at(index), y_at(value))
        })
        .collect();
    let benchmark_points: Vec<(f64, f64)> = indices
        .iter()
        .map(|&index| {
            let value = if curve[index].benchmark.is_finite() {
                curve[index].benchmark
            } else {
                0.0
            };
            (x_at(index), y_at(value))
        })
        .collect();

    out.push_str("<div class=\"chart-wrap\"><svg viewBox=\"0 0 1000 320\" role=\"img\" aria-label=\"Equity curve and buy-and-hold benchmark\">\n");
    out.push_str("<g class=\"grid\">");
    for tick in 0..=4 {
        let value = min_value + (max_value - min_value) * (f64::from(tick) / 4.0);
        let y = y_at(value);
        out.push_str(&format!(
            "<line x1=\"{LEFT:.0}\" y1=\"{y:.1}\" x2=\"{:.0}\" y2=\"{y:.1}\"/>",
            W - RIGHT
        ));
        out.push_str(&format!(
            "<text x=\"{:.0}\" y=\"{:.1}\" text-anchor=\"end\" class=\"axis\">{}</text>",
            LEFT - 8.0,
            y + 4.0,
            esc(&money_compact(value))
        ));
    }
    out.push_str("</g>\n");
    // Benchmark line.
    out.push_str(&format!(
        "<path class=\"benchmark\" d=\"{}\"/>",
        polyline(&benchmark_points)
    ));
    // Equity area and line.
    if let (Some(first), Some(last)) = (equity_points.first(), equity_points.last()) {
        let baseline = y_at(result.initial_capital);
        out.push_str(&format!(
            "<path class=\"area\" d=\"{} L{:.1},{:.1} L{:.1},{:.1} Z\"/>",
            polyline(&equity_points),
            last.0,
            baseline,
            first.0,
            baseline
        ));
    }
    out.push_str(&format!(
        "<path class=\"equity\" d=\"{}\"/>",
        polyline(&equity_points)
    ));
    out.push_str(&format!(
        "<line class=\"initial\" x1=\"{LEFT:.0}\" y1=\"{:.1}\" x2=\"{:.0}\" y2=\"{:.1}\"/>",
        y_at(result.initial_capital),
        W - RIGHT,
        y_at(result.initial_capital)
    ));
    out.push_str(&format!(
        "<text x=\"{:.0}\" y=\"{:.1}\" class=\"axis\" text-anchor=\"start\">{}</text>",
        LEFT,
        H - 10.0,
        esc(&utc_time(result.start_time))
    ));
    out.push_str(&format!(
        "<text x=\"{:.0}\" y=\"{:.1}\" class=\"axis\" text-anchor=\"end\">{}</text>",
        W - RIGHT,
        H - 10.0,
        esc(&utc_time(result.end_time))
    ));
    out.push_str("</svg></div>\n");
    out.push_str("<div class=\"legend\"><span class=\"key equity-key\">Strategy</span><span class=\"key benchmark-key\">Buy &amp; hold</span><span class=\"key initial-key\">Initial capital</span>");
    if curve.len() > MAX_CURVE_POINTS {
        out.push_str(&format!(
            "<span class=\"note\">curve sampled to {} points</span>",
            indices.len()
        ));
    }
    out.push_str("</div>\n</section>\n");
}

fn write_drawdown(out: &mut String, result: &BacktestResult) {
    out.push_str("<section id=\"drawdown\" class=\"panel\">\n");
    out.push_str("<div class=\"panel-head\"><h2>Drawdown</h2><p>Underwater curve: decline from the running equity peak, in percent.</p></div>\n");
    let curve = &result.equity_curve;
    let missing = curve
        .iter()
        .filter(|point| underwater_pct(point).is_none())
        .count();
    if missing == curve.len() {
        out.push_str("<div class=\"empty\">No drawdown points were recorded.</div>\n</section>\n");
        return;
    }
    let deepest = deepest_drawdown(curve);
    // At least one percent, so that a loss too small for the axis labels does
    // not fall the whole height of the chart.
    let floor = deepest.map_or(-1.0, |(_, worst)| (worst * 1.12).min(-1.0));

    const W: f64 = 1000.0;
    const H: f64 = 240.0;
    const LEFT: f64 = 72.0;
    const RIGHT: f64 = 18.0;
    const TOP: f64 = 16.0;
    const BOTTOM: f64 = 30.0;
    let plot_w = W - LEFT - RIGHT;
    let plot_h = H - TOP - BOTTOM;
    let x_at = |index: usize| -> f64 {
        if curve.len() <= 1 {
            LEFT
        } else {
            LEFT + (index as f64 / (curve.len() - 1) as f64) * plot_w
        }
    };
    let y_at = |value: f64| -> f64 { TOP + (value.abs() / floor.abs()) * plot_h };
    let indices = sampled_indices(
        curve.len(),
        MAX_CURVE_POINTS,
        deepest.map(|(index, _)| index).as_slice(),
    );
    // A bar without a value is left out: drawing it at zero would claim that
    // nothing was lost there.
    let points: Vec<(f64, f64)> = indices
        .iter()
        .filter_map(|&index| Some((x_at(index), y_at(underwater_pct(&curve[index])?))))
        .collect();

    out.push_str("<div class=\"chart-wrap\"><svg viewBox=\"0 0 1000 240\" role=\"img\" aria-label=\"Underwater drawdown curve\">\n");
    out.push_str("<g class=\"grid\">");
    for tick in 0..=4 {
        let value = floor * (f64::from(tick) / 4.0);
        let y = y_at(value);
        out.push_str(&format!(
            "<line x1=\"{LEFT:.0}\" y1=\"{y:.1}\" x2=\"{:.0}\" y2=\"{y:.1}\"/>",
            W - RIGHT
        ));
        out.push_str(&format!(
            "<text x=\"{:.0}\" y=\"{:.1}\" text-anchor=\"end\" class=\"axis\">{}</text>",
            LEFT - 8.0,
            y + 4.0,
            esc(&dd_compact(value))
        ));
    }
    out.push_str("</g>\n");
    if let (Some(first), Some(last)) = (points.first(), points.last()) {
        out.push_str(&format!(
            "<path class=\"dd-area\" d=\"{} L{:.1},{:.1} L{:.1},{:.1} Z\"/>",
            polyline(&points),
            last.0,
            y_at(0.0),
            first.0,
            y_at(0.0)
        ));
    }
    out.push_str(&format!(
        "<path class=\"dd-line\" d=\"{}\"/>",
        polyline(&points)
    ));
    out.push_str(&format!(
        "<text x=\"{:.0}\" y=\"{:.1}\" class=\"axis\" text-anchor=\"start\">{}</text>",
        LEFT,
        H - 9.0,
        esc(&utc_time(result.start_time))
    ));
    out.push_str(&format!(
        "<text x=\"{:.0}\" y=\"{:.1}\" class=\"axis\" text-anchor=\"end\">{}</text>",
        W - RIGHT,
        H - 9.0,
        esc(&utc_time(result.end_time))
    ));
    out.push_str("</svg></div>\n");
    let worst_time = deepest.map_or_else(
        || "none".to_owned(),
        |(index, _)| utc_time(curve[index].time),
    );
    let left_out = match missing {
        0 => String::new(),
        1 => " · 1 bar without a drawdown value left out".to_owned(),
        count => format!(" · {count} bars without a drawdown value left out"),
    };
    out.push_str(&format!(
        "<p class=\"fine\">Max drawdown {} · average drawdown {} · worst point {}{left_out}</p>\n",
        plain_pct(result.metrics.max_drawdown_pct.abs(), 2),
        plain_pct(result.metrics.avg_drawdown_pct.abs(), 2),
        esc(&worst_time)
    ));
    out.push_str("</section>\n");
}

/// One month's mark-to-market return.
struct MonthGrid {
    year: i16,
    months: [Option<f64>; 12],
    ytd: Option<f64>,
}

fn build_monthly_grid(result: &BacktestResult) -> Vec<MonthGrid> {
    let mut month_end: BTreeMap<(i16, i8), f64> = BTreeMap::new();
    for point in &result.equity_curve {
        if !point.equity.is_finite() {
            continue;
        }
        let local = point.time.to_zoned(TimeZone::UTC);
        month_end.insert((local.year(), local.month()), point.equity);
    }
    let mut by_year: BTreeMap<i16, [Option<f64>; 12]> = BTreeMap::new();
    for ((year, month), equity) in month_end {
        let slot = usize::try_from(month - 1).unwrap_or(0).min(11);
        by_year.entry(year).or_insert([None; 12])[slot] = Some(equity);
    }

    let mut rows = Vec::with_capacity(by_year.len());
    let mut previous = result.initial_capital;
    for (year, closes) in by_year {
        let start = previous;
        let mut months = [None; 12];
        let mut month_prev = previous;
        for (slot, close) in closes.into_iter().enumerate() {
            if let Some(equity) = close {
                let pct = if month_prev.abs() > f64::EPSILON {
                    (equity / month_prev - 1.0) * 100.0
                } else {
                    0.0
                };
                months[slot] = pct.map_finite();
                month_prev = equity;
            }
        }
        let ytd = if start.abs() > f64::EPSILON && (month_prev - start).abs() > f64::EPSILON {
            Some((month_prev / start - 1.0) * 100.0).filter(|value| value.is_finite())
        } else {
            None
        };
        previous = month_prev;
        rows.push(MonthGrid { year, months, ytd });
    }
    rows
}

/// Small extension so a percentage is never rendered when non-finite.
trait FiniteExt {
    fn map_finite(self) -> Option<f64>;
}

impl FiniteExt for f64 {
    fn map_finite(self) -> Option<f64> {
        if self.is_finite() { Some(self) } else { None }
    }
}

fn heat_class(pct: f64) -> &'static str {
    if !pct.is_finite() || pct == 0.0 {
        return "heat-flat";
    }
    let bucket = ((pct.abs() / 5.0).ceil() as usize).clamp(1, 5);
    if pct > 0.0 {
        match bucket {
            1 => "heat-up-1",
            2 => "heat-up-2",
            3 => "heat-up-3",
            4 => "heat-up-4",
            _ => "heat-up-5",
        }
    } else {
        match bucket {
            1 => "heat-down-1",
            2 => "heat-down-2",
            3 => "heat-down-3",
            4 => "heat-down-4",
            _ => "heat-down-5",
        }
    }
}

fn write_monthly(out: &mut String, result: &BacktestResult) {
    out.push_str("<section id=\"monthly-returns\" class=\"panel\">\n");
    out.push_str("<div class=\"panel-head\"><h2>Monthly returns</h2><p>Month-end mark-to-market return, in percent; YTD compounds within each calendar year.</p></div>\n");
    let rows = build_monthly_grid(result);
    if rows.is_empty() {
        out.push_str(
            "<div class=\"empty\">No monthly observations were recorded.</div>\n</section>\n",
        );
        return;
    }
    out.push_str("<div class=\"table-scroll\"><table class=\"heat\">\n<thead><tr><th>Year</th>");
    for month in [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ] {
        out.push_str(&format!("<th>{month}</th>"));
    }
    out.push_str("<th>YTD</th></tr></thead>\n<tbody>\n");
    for row in rows {
        out.push_str(&format!("<tr><th scope=\"row\">{}</th>", row.year));
        for cell in row.months {
            if let Some(pct) = cell {
                out.push_str(&format!(
                    "<td class=\"{}\">{}</td>",
                    heat_class(pct),
                    esc(&signed_pct(pct, 2))
                ));
            } else {
                out.push_str("<td class=\"heat-empty\">·</td>");
            }
        }
        if let Some(ytd) = row.ytd {
            out.push_str(&format!(
                "<td class=\"ytd {}\">{}</td>",
                if ytd >= 0.0 { "pos" } else { "neg" },
                esc(&signed_pct(ytd, 2))
            ));
        } else {
            out.push_str("<td class=\"heat-empty\">·</td>");
        }
        out.push_str("</tr>\n");
    }
    out.push_str("</tbody>\n</table></div>\n</section>\n");
}

/// A trade's maximum adverse and favorable excursion, in percent of entry.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Excursion {
    mae_pct: f64,
    mfe_pct: f64,
}

/// Measures how far the price went against a trade and in its favor.
///
/// A bar held to its close counts in full. A bar left earlier counts only the
/// exit fill: after a next-open exit nothing is held, and a stop fills on the
/// way to the bar's extreme, before it. `None` when a price is unusable or the
/// trade's bars are not in `candles`.
fn trade_excursion(trade: &BacktestTrade, candles: &[Candle]) -> Option<Excursion> {
    let (entry, exit) = (trade.entry_price, trade.exit_price);
    if !entry.is_finite() || entry <= 0.0 || !exit.is_finite() {
        return None;
    }
    let bar_at = |time: Timestamp| candles.binary_search_by_key(&time, |bar| bar.time).ok();
    let (first, last) = (bar_at(trade.entry_time)?, bar_at(trade.exit_time)?);
    // The end of the data is the only exit at a bar's close.
    let held_to = if trade.exit_reason == ExitReason::EndOfData {
        last + 1
    } else {
        last
    };
    let (mut low, mut high) = (exit, exit);
    for bar in candles.get(first..held_to)? {
        let bar = CandleView::from_candle(bar);
        low = low.min(bar.low);
        high = high.max(bar.high);
    }
    let (against, in_favor) = match trade.side {
        TradeSide::Long => (low / entry - 1.0, high / entry - 1.0),
        TradeSide::Short => (1.0 - high / entry, 1.0 - low / entry),
    };
    Some(Excursion {
        mae_pct: (against * 100.0).min(0.0),
        mfe_pct: (in_favor * 100.0).max(0.0),
    })
}

/// Why `candles` are not the bars `result` replayed, or `None` when they are.
///
/// The equity curve has one point per replayed bar, with the bar's time and a
/// benchmark that follows its close. A bar with another time or close is
/// recognized; one that differs only in its high or low is not.
fn bars_problem(result: &BacktestResult, candles: &[Candle]) -> Option<String> {
    let Some(first) = candles.first() else {
        return Some("This page was exported without the price bars of this study. Entry and exit prices alone do not show what a trade went through.".to_owned());
    };
    let (supplied, replayed) = (candles.len(), result.equity_curve.len());
    if supplied != replayed {
        return Some(format!(
            "{supplied} bars were supplied and this study replayed {replayed}."
        ));
    }
    let first_close = CandleView::from_candle(first).close;
    let (_, stranger) = candles
        .iter()
        .zip(&result.equity_curve)
        .find(|(bar, point)| {
            let benchmark =
                result.initial_capital * (CandleView::from_candle(bar).close / first_close);
            bar.time != point.time
                || (benchmark - point.benchmark).abs() > point.benchmark.abs() * 1e-9
        })?;
    Some(format!(
        "The bar at {} is not the one this study replayed.",
        utc_time(stranger.time)
    ))
}

fn write_excursions(out: &mut String, result: &BacktestResult, candles: &[Candle]) {
    out.push_str("<section id=\"mae-mfe\" class=\"panel\">\n");
    out.push_str("<div class=\"panel-head\"><h2>MAE / MFE</h2><p>Maximum adverse and favorable excursion per trade, in percent of entry fill.");
    let trades = &result.trades;
    if trades.is_empty() {
        out.push_str(
            "</p></div>\n<div class=\"empty\">No closed trades to scatter.</div>\n</section>\n",
        );
        return;
    }
    let plotted: Vec<(&BacktestTrade, Excursion)> = trades
        .iter()
        .take(MAX_SCATTER_TRADES)
        .filter_map(|trade| Some((trade, trade_excursion(trade, candles)?)))
        .collect();
    let problem = bars_problem(result, candles).or_else(|| {
        plotted
            .is_empty()
            .then(|| "No trade has a usable entry and exit on the bars of this study.".to_owned())
    });
    if let Some(reason) = problem {
        out.push_str(&format!(
            "</p></div>\n<div class=\"callout warn\"><strong>UNAVAILABLE</strong><span>{}</span></div>\n</section>\n",
            esc(&reason)
        ));
        return;
    }
    out.push_str(" A bar held to its close counts in full. A bar left earlier counts only the exit fill, because its other prices can come after the exit.</p></div>\n");
    let min_mae = plotted
        .iter()
        .map(|(_, e)| e.mae_pct)
        .fold(0.0_f64, f64::min)
        .min(-1.0);
    let max_mfe = plotted
        .iter()
        .map(|(_, e)| e.mfe_pct)
        .fold(0.0_f64, f64::max)
        .max(1.0);

    const W: f64 = 1000.0;
    const H: f64 = 340.0;
    const LEFT: f64 = 72.0;
    const RIGHT: f64 = 18.0;
    const TOP: f64 = 18.0;
    const BOTTOM: f64 = 38.0;
    let plot_w = W - LEFT - RIGHT;
    let plot_h = H - TOP - BOTTOM;
    let x_min = min_mae * 1.1;
    let y_max = max_mfe * 1.1;
    let x_at = |mae: f64| -> f64 { LEFT + ((mae - x_min) / (0.0 - x_min)) * plot_w };
    let y_at = |mfe: f64| -> f64 { TOP + (1.0 - mfe / y_max) * plot_h };

    out.push_str("<div class=\"chart-wrap\"><svg viewBox=\"0 0 1000 340\" role=\"img\" aria-label=\"MAE and MFE scatter by trade\">\n");
    out.push_str("<g class=\"grid\">");
    for tick in 0..=4 {
        let frac = f64::from(tick) / 4.0;
        let mae = x_min * (1.0 - frac);
        let x = x_at(mae);
        out.push_str(&format!(
            "<line x1=\"{x:.1}\" y1=\"{TOP:.0}\" x2=\"{x:.1}\" y2=\"{:.0}\"/>",
            H - BOTTOM
        ));
        out.push_str(&format!(
            "<text x=\"{x:.1}\" y=\"{:.1}\" text-anchor=\"middle\" class=\"axis\">{}</text>",
            H - BOTTOM + 18.0,
            esc(&plain_pct(mae, 1))
        ));
        let mfe = y_max * frac;
        let y = y_at(mfe);
        out.push_str(&format!(
            "<line x1=\"{LEFT:.0}\" y1=\"{y:.1}\" x2=\"{:.0}\" y2=\"{y:.1}\"/>",
            W - RIGHT
        ));
        out.push_str(&format!(
            "<text x=\"{:.0}\" y=\"{:.1}\" text-anchor=\"end\" class=\"axis\">{}</text>",
            LEFT - 8.0,
            y + 4.0,
            esc(&plain_pct(mfe, 1))
        ));
    }
    out.push_str("</g>\n");
    out.push_str(&format!(
        "<line class=\"zero\" x1=\"{:.1}\" y1=\"{TOP:.0}\" x2=\"{:.1}\" y2=\"{:.0}\"/>",
        x_at(0.0),
        x_at(0.0),
        H - BOTTOM
    ));
    out.push_str(&format!(
        "<line class=\"zero\" x1=\"{LEFT:.0}\" y1=\"{:.1}\" x2=\"{:.0}\" y2=\"{:.1}\"/>",
        y_at(0.0),
        W - RIGHT,
        y_at(0.0)
    ));
    out.push_str(&format!(
        "<text x=\"{:.1}\" y=\"{:.0}\" text-anchor=\"middle\" class=\"axis title\">MAE (% of entry)</text>",
        LEFT + plot_w / 2.0,
        H - 6.0
    ));
    out.push_str(&format!(
        "<text x=\"{:.1}\" y=\"{:.0}\" text-anchor=\"middle\" class=\"axis title\" transform=\"rotate(-90 {:.1} {:.1})\">MFE (% of entry)</text>",
        16.0,
        TOP + plot_h / 2.0,
        16.0,
        TOP + plot_h / 2.0
    ));
    for (trade, excursion) in &plotted {
        let x = x_at(excursion.mae_pct);
        let y = y_at(excursion.mfe_pct);
        let class = if trade.net_pnl >= 0.0 {
            "dot-win"
        } else {
            "dot-loss"
        };
        out.push_str(&format!(
            "<circle class=\"{class}\" cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"3.6\"><title>{} {}: MAE {} / MFE {} / net {}</title></circle>",
            esc(&trade.id),
            side_label(trade.side),
            esc(&signed_pct(excursion.mae_pct, 2)),
            esc(&signed_pct(excursion.mfe_pct, 2)),
            esc(&money(trade.net_pnl))
        ));
    }
    out.push_str("</svg></div>\n");
    out.push_str("<div class=\"legend\"><span class=\"key win-key\">Winning trade</span><span class=\"key loss-key\">Losing trade</span>");
    if trades.len() > MAX_SCATTER_TRADES {
        out.push_str(&format!(
            "<span class=\"note\">showing the first {} of {} trades</span>",
            MAX_SCATTER_TRADES,
            trades.len()
        ));
    }
    let unmeasured = trades.len().min(MAX_SCATTER_TRADES) - plotted.len();
    if unmeasured > 0 {
        out.push_str(&format!(
            "<span class=\"note\">{unmeasured} trade{} could not be measured</span>",
            if unmeasured == 1 { "" } else { "s" }
        ));
    }
    out.push_str("</div>\n</section>\n");
}

fn side_label(side: TradeSide) -> &'static str {
    match side {
        TradeSide::Short => "Short",
        _ => "Long",
    }
}

fn exit_label(reason: ExitReason) -> &'static str {
    match reason {
        ExitReason::Signal => "Signal",
        ExitReason::StopLoss => "Stop loss",
        ExitReason::EndOfData => "End of data",
        ExitReason::Liquidation => "Liquidation",
    }
}

fn write_trades(out: &mut String, result: &BacktestResult) {
    out.push_str("<section id=\"trades\" class=\"panel\">\n");
    out.push_str("<div class=\"panel-head\"><h2>Trades</h2><p>Realized round trips in close order, net of fees and slippage.</p></div>\n");
    let trades = &result.trades;
    if trades.is_empty() {
        out.push_str("<div class=\"empty\">No closed trades.</div>\n</section>\n");
        return;
    }
    let skipped = trades.len().saturating_sub(MAX_TABLE_ROWS);
    let visible = &trades[skipped..];
    if skipped > 0 {
        out.push_str(&format!(
            "<p class=\"fine\">Showing the latest {} of {} trades.</p>\n",
            visible.len(),
            trades.len()
        ));
    }
    out.push_str("<div class=\"table-scroll\"><table class=\"trades\">\n<thead><tr>");
    for heading in [
        "ID",
        "Side",
        "Entry (UTC)",
        "Exit (UTC)",
        "Entry",
        "Exit",
        "Qty",
        "Net P&L",
        "Return",
        "Exit reason",
    ] {
        out.push_str(&format!("<th>{heading}</th>"));
    }
    out.push_str("</tr></thead>\n<tbody>\n");
    for trade in visible {
        out.push_str("<tr>");
        out.push_str(&format!("<td class=\"mono\">{}</td>", esc(&trade.id)));
        out.push_str(&format!("<td>{}</td>", side_label(trade.side)));
        out.push_str(&format!(
            "<td class=\"mono\">{}</td>",
            esc(&utc_time(trade.entry_time))
        ));
        out.push_str(&format!(
            "<td class=\"mono\">{}</td>",
            esc(&utc_time(trade.exit_time))
        ));
        out.push_str(&format!(
            "<td class=\"num\">{}</td>",
            esc(&money(trade.entry_price))
        ));
        out.push_str(&format!(
            "<td class=\"num\">{}</td>",
            esc(&money(trade.exit_price))
        ));
        out.push_str(&format!(
            "<td class=\"num\">{}</td>",
            esc(&format_qty(trade.qty))
        ));
        out.push_str(&format!(
            "<td class=\"num {}\">{}</td>",
            if trade.net_pnl >= 0.0 { "pos" } else { "neg" },
            esc(&money(trade.net_pnl))
        ));
        out.push_str(&format!(
            "<td class=\"num {}\">{}</td>",
            if trade.return_pct >= 0.0 {
                "pos"
            } else {
                "neg"
            },
            esc(&signed_pct(trade.return_pct, 2))
        ));
        out.push_str(&format!("<td>{}</td>", exit_label(trade.exit_reason)));
        out.push_str("</tr>\n");
    }
    out.push_str("</tbody>\n</table></div>\n</section>\n");
}

/// Formats a trade quantity with up to six significant fractional digits.
fn format_qty(value: f64) -> String {
    if !value.is_finite() {
        return "n/a".to_owned();
    }
    let fixed = format!("{value:.6}");
    let trimmed = fixed.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-" {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn verdict_label(verdict: RealityCheckVerdict) -> (&'static str, &'static str) {
    match verdict {
        RealityCheckVerdict::Pass => ("PASS", "badge-pass"),
        RealityCheckVerdict::Warn => ("WARN", "badge-warn"),
        RealityCheckVerdict::Fail => ("FAIL", "badge-fail"),
    }
}

fn action_label(action: RealityCheckAction) -> &'static str {
    match action {
        RealityCheckAction::ProceedToPaper => "Proceed to paper",
        RealityCheckAction::Review => "Review before paper",
        RealityCheckAction::Reject => "Reject strategy",
    }
}

fn check_status_label(status: RealityCheckCheckStatus) -> (&'static str, &'static str) {
    match status {
        RealityCheckCheckStatus::Pass => ("PASS", "badge-pass"),
        RealityCheckCheckStatus::Warn => ("WARN", "badge-warn"),
        RealityCheckCheckStatus::Fail => ("FAIL", "badge-fail"),
    }
}

/// Stable readable label of a criterion code.
fn check_code_label(code: RealityCheckCheckCode) -> &'static str {
    match code {
        RealityCheckCheckCode::OverfittingPbo => "Overfitting PBO",
        RealityCheckCheckCode::DeflatedSharpe => "Deflated Sharpe",
        RealityCheckCheckCode::ProbabilisticSharpe => "Probabilistic Sharpe",
        RealityCheckCheckCode::OutOfSampleDecay => "Out-of-sample decay",
        RealityCheckCheckCode::MinimumTrackRecordLength => "Minimum track record",
        RealityCheckCheckCode::CombinedOutOfSampleReturn => "Out-of-sample return",
        RealityCheckCheckCode::CostStressDouble => "Cost stress 2x",
        RealityCheckCheckCode::CostStressTriple => "Cost stress 3x",
    }
}

/// Stable reason-code string for a criterion.
fn check_code_wire(code: RealityCheckCheckCode) -> &'static str {
    match code {
        RealityCheckCheckCode::OverfittingPbo => "OVERFITTING_PBO",
        RealityCheckCheckCode::DeflatedSharpe => "DEFLATED_SHARPE",
        RealityCheckCheckCode::ProbabilisticSharpe => "PROBABILISTIC_SHARPE",
        RealityCheckCheckCode::OutOfSampleDecay => "OUT_OF_SAMPLE_DECAY",
        RealityCheckCheckCode::MinimumTrackRecordLength => "MINIMUM_TRACK_RECORD_LENGTH",
        RealityCheckCheckCode::CombinedOutOfSampleReturn => "COMBINED_OUT_OF_SAMPLE_RETURN",
        RealityCheckCheckCode::CostStressDouble => "COST_STRESS_DOUBLE",
        RealityCheckCheckCode::CostStressTriple => "COST_STRESS_TRIPLE",
    }
}

fn write_check_row(out: &mut String, check: &RealityCheckCheck) {
    let (status, status_class) = check_status_label(check.status);
    out.push_str(&format!(
        "<tr><td>{}</td><td><span class=\"badge {status_class}\">{status}</span></td><td class=\"num\">{}</td><td class=\"num\">{}</td><td>{}</td></tr>\n",
        esc(check_code_label(check.code)),
        esc(&num(check.value, 3)),
        esc(&num(check.threshold, 3)),
        esc(&check.message)
    ));
}

fn write_reality_check(out: &mut String, section: RealityCheckSection<'_>) {
    out.push_str("<section id=\"reality-check\" class=\"panel\">\n");
    out.push_str("<div class=\"panel-head\"><h2>Reality Check</h2><p>Out-of-sample and cost-stress verdict; no strategy advances on a failed check.</p></div>\n");
    match section {
        RealityCheckSection::Unavailable { reason } => {
            out.push_str(&format!(
                "<div class=\"callout warn\"><strong>NOT RUN</strong><span>{}</span></div>\n",
                esc(reason)
            ));
            out.push_str("</section>\n");
        }
        RealityCheckSection::Report(report) => {
            let (verdict, verdict_class) = verdict_label(report.verdict);
            out.push_str(&format!(
                "<div class=\"verdict-row\"><span class=\"badge big {verdict_class}\">{verdict}</span><div><strong>{} · {}</strong><p>Suggested action: {}</p></div><div class=\"verdict-meta\"><span>Trials</span><strong>{}</strong><p>OOS bars {}</p></div></div>\n",
                esc(&report.symbol),
                esc(timeframe_label(report.timeframe)),
                esc(action_label(report.suggested_action)),
                report.assumptions.trial_count,
                report.oos_observations
            ));
            out.push_str("<div class=\"kpis four\">\n");
            let stats = [
                ("DSR", num(report.dsr, 3)),
                ("PSR", num(report.psr, 3)),
                ("PBO", num(report.pbo, 3)),
                ("Decay", format!("{:.2}x", report.oos_decay)),
                ("IS Sharpe", num(report.avg_in_sample_sharpe, 2)),
                ("OOS Sharpe", num(report.avg_out_of_sample_sharpe, 2)),
                ("OOS return", signed_pct(report.combined_oos_return_pct, 2)),
                (
                    "MinTRL",
                    report.min_track_record_length.map_or_else(
                        || "not reached".to_owned(),
                        |bars| format!("{bars:.0} bars"),
                    ),
                ),
            ];
            for (label, value) in stats {
                out.push_str(&format!(
                    "<div class=\"kpi\"><span class=\"kpi-label\">{label}</span><strong class=\"kpi-value neutral\">{}</strong></div>\n",
                    esc(&value)
                ));
            }
            out.push_str("</div>\n");

            out.push_str("<h3>Criteria</h3>\n<div class=\"table-scroll\"><table class=\"checks\">\n<thead><tr><th>Criterion</th><th>Status</th><th>Measured</th><th>Threshold</th><th>Evidence</th></tr></thead>\n<tbody>\n");
            for check in &report.checks {
                write_check_row(out, check);
            }
            out.push_str("</tbody>\n</table></div>\n");

            if !report.reason_codes.is_empty() {
                out.push_str("<div class=\"reasons\"><span>Reason codes</span>");
                for code in &report.reason_codes {
                    out.push_str(&format!("<code>{}</code>", check_code_wire(*code)));
                }
                out.push_str("</div>\n");
            }

            out.push_str("<h3>Cost stress</h3>\n<div class=\"table-scroll\"><table class=\"checks\">\n<thead><tr><th>Multiplier</th><th>Fee (bps)</th><th>Slippage (bps)</th><th>OOS return</th><th>Sharpe</th><th>Max DD</th><th>Trades</th></tr></thead>\n<tbody>\n");
            for stress in &report.cost_stress {
                out.push_str(&format!(
                    "<tr><td>{:.1}x</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num {}\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>\n",
                    stress.multiplier,
                    esc(&num(stress.fee_bps, 2)),
                    esc(&num(stress.slippage_bps, 2)),
                    if stress.total_return_pct >= 0.0 { "pos" } else { "neg" },
                    esc(&signed_pct(stress.total_return_pct, 2)),
                    esc(&num(stress.sharpe_ratio, 2)),
                    esc(&plain_pct(stress.max_drawdown_pct.abs(), 2)),
                    stress.total_trades
                ));
            }
            out.push_str("</tbody>\n</table></div>\n");

            let config = &report.assumptions.cpcv;
            out.push_str(&format!(
                "<p class=\"fine\">CPCV {} groups / {} test groups / purge {} / embargo {} · base fee {} bps · base slippage {} bps · fee multipliers {} · generated {}</p>\n",
                config.groups,
                config.test_groups,
                config.purge_bars,
                config.embargo_bars,
                num(report.assumptions.base_fee_bps, 2),
                num(report.assumptions.base_slippage_bps, 2),
                report
                    .assumptions
                    .fee_multipliers
                    .iter()
                    .map(|m| format!("{m:.0}x"))
                    .collect::<Vec<_>>()
                    .join(", "),
                esc(&utc_time(report.generated_at))
            ));
            out.push_str("</section>\n");
        }
    }
}

fn write_assumptions(out: &mut String, result: &BacktestResult) {
    out.push_str("<section id=\"assumptions\" class=\"panel\">\n");
    out.push_str("<div class=\"panel-head\"><h2>Assumptions &amp; disclaimer</h2><p>Everything needed to reproduce this report and the limits of what it means.</p></div>\n");
    out.push_str("<dl class=\"assumptions\">\n");
    out.push_str(&format!(
        "<dt>Strategy</dt><dd>{} ({})</dd>\n",
        esc(&result.strategy_name),
        esc(result.strategy_id.as_str())
    ));
    out.push_str(&format!(
        "<dt>Instrument</dt><dd>{} · {} · {}</dd>\n",
        esc(&result.symbol),
        esc(timeframe_label(result.timeframe)),
        esc(provider_label(result.provider))
    ));
    out.push_str(&format!(
        "<dt>Execution model</dt><dd>{}</dd>\n",
        esc(&result.assumptions.execution_model)
    ));
    out.push_str(&format!(
        "<dt>Costs</dt><dd>{} bps taker fee · {} bps slippage</dd>\n",
        num(result.assumptions.fee_bps, 2),
        num(result.assumptions.slippage_bps, 2)
    ));
    out.push_str(&format!(
        "<dt>Annualization</dt><dd>{}</dd>\n",
        esc(&result.assumptions.annualization_basis)
    ));
    out.push_str(&format!(
        "<dt>Sample</dt><dd>{} bars · {} → {}</dd>\n",
        result.candle_count,
        esc(&utc_time(result.start_time)),
        esc(&utc_time(result.end_time))
    ));
    out.push_str(&format!(
        "<dt>Disclaimer</dt><dd>{}</dd>\n",
        esc(&result.assumptions.disclaimer)
    ));
    out.push_str("</dl>\n</section>\n");
}

/// Self-contained stylesheet (no imports, no URLs, no external fonts).
const CSS: &str = r#"
:root {
  color-scheme: dark;
  --bg: #080d17;
  --panel: #0f172a;
  --panel-2: #111c33;
  --line: #1e293b;
  --text: #e2e8f0;
  --muted: #94a3b8;
  --accent: #38bdf8;
  --green: #22c55e;
  --red: #f87171;
  --amber: #fbbf24;
  --mono: ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace;
  --sans: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
}
* { box-sizing: border-box; }
html, body { margin: 0; padding: 0; background: var(--bg); color: var(--text); font-family: var(--sans); line-height: 1.45; }
body { padding: 28px 18px 40px; }
main { max-width: 1120px; margin: 0 auto; display: grid; grid-template-columns: minmax(0, 1fr); gap: 18px; }
.hero { background: linear-gradient(135deg, #0f1f3a 0%, #0b1220 70%); border: 1px solid var(--line); border-radius: 16px; padding: 24px 26px; }
.hero-top { display: flex; flex-wrap: wrap; justify-content: space-between; gap: 20px; }
.eyebrow { color: var(--accent); font-size: 11px; letter-spacing: 0.14em; text-transform: uppercase; font-weight: 700; }
h1 { margin: 6px 0 4px; font-size: 30px; letter-spacing: -0.02em; line-height: 1.15; }
h1 .sym { color: var(--muted); font-weight: 500; }
.sub { margin: 0; color: var(--muted); font-size: 13px; }
.run-meta { display: flex; flex-wrap: wrap; gap: 14px; align-items: flex-start; }
.run-meta > div { min-width: 150px; background: rgba(2, 6, 23, 0.55); border: 1px solid var(--line); border-radius: 10px; padding: 9px 12px; }
.run-meta span { display: block; color: var(--muted); font-size: 10px; text-transform: uppercase; letter-spacing: 0.08em; }
.run-meta strong { font-family: var(--mono); font-size: 12px; font-weight: 600; }
.chips { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 18px; }
.chip { background: rgba(56, 189, 248, 0.1); border: 1px solid rgba(56, 189, 248, 0.3); color: #bae6fd; font-size: 11px; padding: 4px 9px; border-radius: 999px; font-family: var(--mono); }
.panel { background: var(--panel); border: 1px solid var(--line); border-radius: 14px; padding: 20px 22px; min-width: 0; }
.panel-head { margin-bottom: 14px; }
h2 { margin: 0; font-size: 18px; letter-spacing: -0.01em; }
h3 { margin: 20px 0 8px; font-size: 13px; color: var(--muted); text-transform: uppercase; letter-spacing: 0.08em; }
.panel-head p { margin: 4px 0 0; color: var(--muted); font-size: 12px; }
.kpis { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 10px; }
.kpis.four { grid-template-columns: repeat(4, minmax(0, 1fr)); margin-top: 14px; }
.kpi { background: var(--panel-2); border: 1px solid var(--line); border-radius: 10px; padding: 11px 12px; min-width: 0; }
.kpi-label { display: block; color: var(--muted); font-size: 10px; text-transform: uppercase; letter-spacing: 0.07em; }
.kpi-value { display: block; font-size: 20px; letter-spacing: -0.02em; margin-top: 2px; overflow-wrap: anywhere; }
.kpi-hint { display: block; color: var(--muted); font-size: 10px; margin-top: 2px; }
.pos { color: var(--green); }
.neg { color: var(--red); }
.neutral { color: var(--text); }
.fine { color: var(--muted); font-size: 11px; margin: 12px 0 0; }
.empty { color: var(--muted); font-size: 13px; padding: 20px; text-align: center; border: 1px dashed var(--line); border-radius: 10px; }
.chart-wrap { background: #0a1120; border: 1px solid var(--line); border-radius: 10px; padding: 6px; overflow: hidden; }
svg { display: block; width: 100%; height: auto; }
svg .grid line { stroke: #1e293b; stroke-width: 1; }
svg .axis { fill: #94a3b8; font-family: var(--sans); font-size: 11px; }
svg .axis.title { font-size: 12px; font-weight: 600; fill: #cbd5e1; }
svg .equity { fill: none; stroke: #38bdf8; stroke-width: 2.4; stroke-linejoin: round; stroke-linecap: round; }
svg .area { fill: rgba(56, 189, 248, 0.1); stroke: none; }
svg .benchmark { fill: none; stroke: #94a3b8; stroke-width: 1.5; stroke-dasharray: 5 5; stroke-linejoin: round; }
svg .initial { stroke: #64748b; stroke-width: 1; stroke-dasharray: 3 5; }
svg .dd-line { fill: none; stroke: #f87171; stroke-width: 2; stroke-linejoin: round; stroke-linecap: round; }
svg .dd-area { fill: rgba(248, 113, 113, 0.16); stroke: none; }
svg .zero { stroke: #334155; stroke-width: 1; }
svg .dot-win { fill: rgba(34, 197, 94, 0.75); stroke: #86efac; stroke-width: 0.7; }
svg .dot-loss { fill: rgba(248, 113, 113, 0.75); stroke: #fecaca; stroke-width: 0.7; }
.legend { display: flex; flex-wrap: wrap; gap: 14px; margin-top: 10px; font-size: 11px; color: var(--muted); align-items: center; }
.key::before { content: ""; display: inline-block; width: 12px; height: 3px; margin-right: 5px; vertical-align: middle; border-radius: 2px; }
.equity-key::before { background: #38bdf8; }
.benchmark-key::before { background: #94a3b8; }
.initial-key::before { background: #64748b; height: 1px; }
.win-key::before { background: #22c55e; height: 8px; width: 8px; border-radius: 50%; }
.loss-key::before { background: #f87171; height: 8px; width: 8px; border-radius: 50%; }
.note { margin-left: auto; font-size: 10px; color: var(--muted); }
.table-scroll { overflow-x: auto; border: 1px solid var(--line); border-radius: 10px; }
table { width: 100%; border-collapse: collapse; font-size: 12px; }
th, td { padding: 7px 9px; border-bottom: 1px solid var(--line); text-align: left; white-space: nowrap; }
thead th { color: var(--muted); font-size: 10px; text-transform: uppercase; letter-spacing: 0.06em; background: #0b1426; position: sticky; top: 0; }
tbody tr:last-child td, tbody tr:last-child th { border-bottom: 0; }
td.num, th.num { text-align: right; font-variant-numeric: tabular-nums; font-family: var(--mono); }
td.mono { font-family: var(--mono); font-size: 11px; }
table.heat th, table.heat td { text-align: center; min-width: 46px; padding: 6px 5px; font-family: var(--mono); font-size: 11px; }
table.heat tbody th { text-align: left; font-weight: 600; padding-left: 12px; }
table.heat td.ytd { font-weight: 700; border-left: 1px solid #334155; }
.heat-empty { color: #475569; }
.heat-flat { color: var(--muted); background: rgba(148, 163, 184, 0.06); }
.heat-up-1 { background: rgba(34, 197, 94, 0.12); color: #86efac; }
.heat-up-2 { background: rgba(34, 197, 94, 0.22); color: #86efac; }
.heat-up-3 { background: rgba(34, 197, 94, 0.34); color: #bbf7d0; }
.heat-up-4 { background: rgba(34, 197, 94, 0.48); color: #dcfce7; }
.heat-up-5 { background: rgba(34, 197, 94, 0.64); color: #f0fdf4; }
.heat-down-1 { background: rgba(248, 113, 113, 0.12); color: #fca5a5; }
.heat-down-2 { background: rgba(248, 113, 113, 0.22); color: #fca5a5; }
.heat-down-3 { background: rgba(248, 113, 113, 0.34); color: #fecaca; }
.heat-down-4 { background: rgba(248, 113, 113, 0.48); color: #fee2e2; }
.heat-down-5 { background: rgba(248, 113, 113, 0.64); color: #fef2f2; }
.badge { display: inline-block; padding: 2px 8px; border-radius: 999px; font-size: 10px; font-weight: 700; letter-spacing: 0.06em; border: 1px solid transparent; }
.badge.big { font-size: 15px; padding: 7px 14px; }
.badge-pass { background: rgba(34, 197, 94, 0.16); color: #86efac; border-color: rgba(34, 197, 94, 0.4); }
.badge-warn { background: rgba(251, 191, 36, 0.16); color: #fcd34d; border-color: rgba(251, 191, 36, 0.4); }
.badge-fail { background: rgba(248, 113, 113, 0.16); color: #fca5a5; border-color: rgba(248, 113, 113, 0.4); }
.verdict-row { display: flex; flex-wrap: wrap; align-items: center; gap: 16px; background: var(--panel-2); border: 1px solid var(--line); border-radius: 10px; padding: 14px 16px; }
.verdict-row > div strong { font-size: 14px; }
.verdict-row p { margin: 2px 0 0; color: var(--muted); font-size: 12px; }
.verdict-meta { margin-left: auto; text-align: right; }
.verdict-meta span { display: block; color: var(--muted); font-size: 10px; text-transform: uppercase; letter-spacing: 0.07em; }
.callout { border-radius: 10px; padding: 14px 16px; display: flex; gap: 12px; align-items: baseline; font-size: 13px; }
.callout.warn { background: rgba(251, 191, 36, 0.1); border: 1px solid rgba(251, 191, 36, 0.35); color: #fde68a; }
.reasons { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; margin-top: 12px; font-size: 11px; color: var(--muted); }
.reasons code { background: rgba(248, 113, 113, 0.12); border: 1px solid rgba(248, 113, 113, 0.3); color: #fca5a5; border-radius: 6px; padding: 2px 6px; font-family: var(--mono); font-size: 10px; }
dl.assumptions { display: grid; grid-template-columns: 150px 1fr; gap: 7px 16px; margin: 0; font-size: 12px; }
dl.assumptions dt { color: var(--muted); }
dl.assumptions dd { margin: 0; overflow-wrap: anywhere; }
footer { color: var(--muted); font-size: 11px; text-align: center; padding: 4px 0 10px; }
@media (max-width: 760px) {
  body { padding: 14px 10px 26px; }
  .kpis, .kpis.four { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .hero { padding: 18px; }
  h1 { font-size: 23px; }
  dl.assumptions { grid-template-columns: 1fr; gap: 2px; }
  dl.assumptions dt { margin-top: 8px; }
}
@media print {
  :root { color-scheme: light; --bg: #fff; --panel: #fff; --panel-2: #f8fafc; --line: #cbd5e1; --text: #0f172a; --muted: #475569; }
  body { padding: 0; }
  .panel, .hero { break-inside: avoid; }
}
"#;
