//! Multi-row fractional-block price matrix and single-row Ribbon, ported from
//! `lib/terminal/ascii-price-visualizer.ts`.
//!
//! The maths is a straight port: `valueToBlockChar` (ramp index by rounded
//! normalised value), `buildColumnBlockStack` (full blocks under a fractional
//! crest, with a guaranteed bottom sliver), the live-quote fold into the
//! trailing candle, and the deterministic model that feeds the sparkline,
//! aligned volume strip, Y-axis labels and the copyable ASCII export.
//!
//! Deliberate divergence: the TypeScript formatter uses `toLocaleString('en-US')`
//! for prices at or above 1000, so it groups thousands and prints 1-2 decimals.
//! [`format_matrix_price`] groups thousands but always prints one decimal there;
//! nothing in the ported tests asserts the formatted text, and the golden
//! snapshots are the authority for what is drawn.
//!
//! Every function is pure: no clocks, no I/O, no panics, `NO_COLOR` safe.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::similar_names
)]

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::chart::ChartCandle;
use crate::theme::{ColorRole, ResolvedTheme};

/// Unicode block ramp, lowest to highest.
pub const UNICODE_BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Strict 7-bit ramp, lowest to highest.
pub const STRICT_ASCII_BLOCKS: [char; 7] = ['.', '_', '-', '=', '+', '*', '#'];

/// How the price history is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MatrixMode {
    /// Multi-row fractional block histogram.
    #[default]
    Matrix,
    /// Single-row sparkline ribbon.
    Ribbon,
}

impl MatrixMode {
    /// Cycles to the other mode.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Matrix => Self::Ribbon,
            Self::Ribbon => Self::Matrix,
        }
    }

    /// Short uppercase badge label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Matrix => "MATRIX",
            Self::Ribbon => "RIBBON",
        }
    }
}

/// Trailing window of bars shown by the matrix.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MatrixWindow {
    /// 24 bars.
    Bars24,
    /// 48 bars (default).
    #[default]
    Bars48,
    /// 72 bars.
    Bars72,
}

impl MatrixWindow {
    /// Number of bars in the window.
    #[must_use]
    pub const fn bars(self) -> usize {
        match self {
            Self::Bars24 => 24,
            Self::Bars48 => 48,
            Self::Bars72 => 72,
        }
    }

    /// Cycles 24B -> 48B -> 72B -> 24B.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Bars24 => Self::Bars48,
            Self::Bars48 => Self::Bars72,
            Self::Bars72 => Self::Bars24,
        }
    }

    /// Short badge label (`24B`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bars24 => "24B",
            Self::Bars48 => "48B",
            Self::Bars72 => "72B",
        }
    }
}

/// One bar of the matrix, with its pre-computed glyphs.
#[derive(Debug, Clone)]
pub struct MatrixColumn {
    /// Position in the window from oldest (0) to newest.
    pub index: usize,
    /// Bar open time in Unix milliseconds.
    pub time: i64,
    /// Opening price.
    pub open: f64,
    /// Highest price.
    pub high: f64,
    /// Lowest price.
    pub low: f64,
    /// Closing price.
    pub close: f64,
    /// Traded volume.
    pub volume: f64,
    /// Close at or above the previous close (first bar: its open).
    pub is_up: bool,
    /// Percent change against the previous close.
    pub bar_delta_pct: f64,
    /// Percent change against the window's first close.
    pub from_start_pct: f64,
    /// Position in the window's price range, `[0, 1]`.
    pub normalized: f64,
    /// Ramp glyph for the closed price ("ribbon" cell).
    pub spark_char: char,
    /// Ramp glyph for the bar's volume.
    pub volume_char: char,
    /// Top-to-bottom glyph per matrix row; length equals the row count.
    pub row_chars: Vec<char>,
}

/// Deterministic model for one matrix render.
#[derive(Debug, Clone)]
pub struct PriceMatrixModel {
    /// Instrument symbol, for the export header.
    pub symbol: String,
    /// Timeframe label, for the export header.
    pub timeframe: String,
    /// Matrix row count.
    pub rows: usize,
    /// Bars in the window, oldest first.
    pub columns: Vec<MatrixColumn>,
    /// Single-row sparkline of every column.
    pub sparkline: String,
    /// Aligned volume ramp of every column.
    pub volume_line: String,
    /// Lowest close in the window.
    pub min_price: f64,
    /// Highest close in the window.
    pub max_price: f64,
    /// Midpoint of the window's range.
    pub mid_price: f64,
    /// Mean close in the window.
    pub mean_price: f64,
    /// First close in the window.
    pub start_price: f64,
    /// Last close in the window.
    pub end_price: f64,
    /// Percent change across the window.
    pub window_change_pct: f64,
    /// Range as a percent of the low.
    pub range_pct: f64,
    /// One label per matrix row, top to bottom.
    pub y_axis_labels: Vec<String>,
    /// Box-aligned plain-text export.
    pub copyable_ascii: String,
}

/// Formats a price the way the reference does: grouped with one decimal above
/// 1000, four decimals above 1, five below.
#[must_use]
pub fn format_matrix_price(price: f64) -> String {
    if !price.is_finite() {
        return "--".to_owned();
    }
    let abs = price.abs();
    if abs >= 1000.0 {
        let text = format!("{price:.1}");
        let (sign, body) = text
            .strip_prefix('-')
            .map_or(("", text.as_str()), |b| ("-", b));
        let (whole, frac) = body.split_once('.').unwrap_or((body, "0"));
        let mut grouped = String::new();
        for (i, ch) in whole.chars().enumerate() {
            if i > 0 && (whole.len() - i) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(ch);
        }
        format!("{sign}{grouped}.{frac}")
    } else if abs >= 1.0 {
        format!("{price:.4}")
    } else {
        format!("{price:.5}")
    }
}

/// Maps a normalised value in `[0, 1]` to one ramp glyph.
#[must_use]
pub fn value_to_block_char(normalized: f64, strict_ascii: bool) -> char {
    let ramp: &[char] = if strict_ascii {
        &STRICT_ASCII_BLOCKS
    } else {
        &UNICODE_BLOCKS
    };
    let clamped = if normalized.is_finite() {
        normalized.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let last = ramp.len() - 1;
    let idx = ((clamped * last as f64).round() as usize).min(last);
    ramp[idx]
}

/// Folds a live quote into the trailing candle, returning a new vector. A
/// non-finite, non-positive or unchanged price leaves the series untouched.
#[must_use]
pub fn merge_live_quote(candles: &[ChartCandle], live_price: Option<f64>) -> Vec<ChartCandle> {
    let mut out = candles.to_vec();
    let Some(price) = live_price else {
        return out;
    };
    if !price.is_finite() || price <= 0.0 {
        return out;
    }
    let Some(last) = out.last_mut() else {
        return out;
    };
    if (last.close - price).abs() < f64::EPSILON {
        return out;
    }
    last.close = price;
    last.high = last.high.max(price);
    last.low = last.low.min(price);
    out
}

/// Builds the per-row glyph stack for one column: full blocks beneath the
/// crest, a fractional block cell at the crest, and a guaranteed bottom sliver.
#[must_use]
pub fn build_column_block_stack(normalized: f64, rows: usize, strict_ascii: bool) -> Vec<char> {
    let safe_rows = rows.clamp(1, 12);
    let ramp: &[char] = if strict_ascii {
        &STRICT_ASCII_BLOCKS
    } else {
        &UNICODE_BLOCKS
    };
    let full = ramp[ramp.len() - 1];
    let clamped = if normalized.is_finite() {
        normalized.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let min_units = 1.0 / ramp.len() as f64;
    let scaled = (clamped * safe_rows as f64).max(min_units);

    let mut cells = vec![' '; safe_rows];
    for from_bottom in 0..safe_rows {
        let row_top = safe_rows - 1 - from_bottom;
        let fill = scaled - from_bottom as f64;
        if fill >= 1.0 {
            cells[row_top] = full;
        } else if fill > 0.0 {
            let idx = ((fill * ramp.len() as f64).floor() as usize).min(ramp.len() - 1);
            cells[row_top] = ramp[idx];
        }
    }
    cells
}

/// Builds the full model. `None` only when there are no candles; a flat series
/// yields a valid model with zero change and zero range.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn build_price_matrix_model(
    symbol: &str,
    timeframe: &str,
    candles: &[ChartCandle],
    live_price: Option<f64>,
    window_bars: usize,
    rows: usize,
    strict_ascii: bool,
) -> Option<PriceMatrixModel> {
    let window = window_bars.clamp(8, 120);
    let rows = rows.clamp(2, 8);
    let merged = merge_live_quote(candles, live_price);
    if merged.is_empty() {
        return None;
    }
    let start_at = merged.len().saturating_sub(window);
    let sliced = &merged[start_at..];

    let closes: Vec<f64> = sliced.iter().map(|c| c.close).collect();
    let min_price = closes.iter().copied().fold(f64::INFINITY, f64::min);
    let max_price = closes.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = max_price - min_price;
    let mid_price = f64::midpoint(min_price, max_price);
    let mean_price = closes.iter().sum::<f64>() / closes.len() as f64;
    let start_price = closes[0];
    let end_price = closes[closes.len() - 1];
    let window_change_pct = if start_price > 0.0 {
        (end_price - start_price) / start_price * 100.0
    } else {
        0.0
    };
    let range_pct = if min_price > 0.0 {
        (max_price - min_price) / min_price * 100.0
    } else {
        0.0
    };
    let max_vol = sliced
        .iter()
        .map(|c| c.volume.max(0.0))
        .fold(1e-9_f64, f64::max);

    let columns: Vec<MatrixColumn> = sliced
        .iter()
        .enumerate()
        .map(|(i, candle)| {
            let prev_close = if i > 0 {
                sliced[i - 1].close
            } else {
                candle.open
            };
            let normalized = if span == 0.0 {
                0.5
            } else {
                (candle.close - min_price) / span
            };
            let vol_norm = if candle.volume > 0.0 {
                (candle.volume / max_vol).min(1.0)
            } else {
                0.0
            };
            let bar_delta_pct = if prev_close > 0.0 {
                (candle.close - prev_close) / prev_close * 100.0
            } else {
                0.0
            };
            let from_start_pct = if start_price > 0.0 {
                (candle.close - start_price) / start_price * 100.0
            } else {
                0.0
            };
            MatrixColumn {
                index: i,
                time: candle.time,
                open: candle.open,
                high: candle.high,
                low: candle.low,
                close: candle.close,
                volume: candle.volume,
                is_up: candle.close >= prev_close,
                bar_delta_pct,
                from_start_pct,
                normalized,
                spark_char: value_to_block_char(normalized, strict_ascii),
                volume_char: value_to_block_char(vol_norm, strict_ascii),
                row_chars: build_column_block_stack(normalized, rows, strict_ascii),
            }
        })
        .collect();

    let sparkline: String = columns.iter().map(|c| c.spark_char).collect();
    let volume_line: String = columns.iter().map(|c| c.volume_char).collect();

    let y_axis_labels: Vec<String> = (0..rows)
        .map(|r| {
            let frac = if rows == 1 {
                0.5
            } else {
                1.0 - r as f64 / (rows - 1) as f64
            };
            format_matrix_price(min_price + frac * span)
        })
        .collect();

    let copyable_ascii = build_copyable_ascii(
        symbol,
        timeframe,
        &columns,
        &y_axis_labels,
        &volume_line,
        min_price,
        max_price,
        mean_price,
        range_pct,
        window_change_pct,
        end_price,
    );

    Some(PriceMatrixModel {
        symbol: symbol.to_owned(),
        timeframe: timeframe.to_owned(),
        rows,
        columns,
        sparkline,
        volume_line,
        min_price,
        max_price,
        mid_price,
        mean_price,
        start_price,
        end_price,
        window_change_pct,
        range_pct,
        y_axis_labels,
        copyable_ascii,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_copyable_ascii(
    symbol: &str,
    timeframe: &str,
    columns: &[MatrixColumn],
    y_axis_labels: &[String],
    volume_line: &str,
    min_price: f64,
    max_price: f64,
    mean_price: f64,
    range_pct: f64,
    window_change_pct: f64,
    end_price: f64,
) -> String {
    let label_width = y_axis_labels
        .iter()
        .map(String::len)
        .chain(std::iter::once(9))
        .max()
        .unwrap_or(9);
    let chart_width = columns.len();
    let inner_width = (chart_width + label_width + 3).max(52);
    let border = format!("+{}+", "-".repeat(inner_width + 2));
    let sign = if window_change_pct >= 0.0 { "+" } else { "" };
    let header = format!(
        "{symbol} ({timeframe}) | LAST {} | {sign}{window_change_pct:.2}% | {}B",
        format_matrix_price(end_price),
        columns.len()
    );
    let mut lines = vec![
        border.clone(),
        pad_row(&header, inner_width),
        border.clone(),
    ];
    for (row_idx, label) in y_axis_labels.iter().enumerate() {
        let glyphs: String = columns
            .iter()
            .map(|c| c.row_chars.get(row_idx).copied().unwrap_or(' '))
            .collect();
        lines.push(pad_row(
            &format!("{label:>label_width$} | {glyphs}"),
            inner_width,
        ));
    }
    lines.push(pad_row(
        &format!("{:>label_width$} | {volume_line}", "VOL"),
        inner_width,
    ));
    lines.push(border.clone());
    lines.push(pad_row(
        &format!(
            "HI {}  LO {}  MEAN {}  RNG {range_pct:.2}%",
            format_matrix_price(max_price),
            format_matrix_price(min_price),
            format_matrix_price(mean_price)
        ),
        inner_width,
    ));
    lines.push(border);
    lines.join("\n")
}

fn pad_row(content: &str, inner_width: usize) -> String {
    let len = content.chars().count();
    let padded = if len >= inner_width {
        content.chars().take(inner_width).collect::<String>()
    } else {
        format!("{content}{}", " ".repeat(inner_width - len))
    };
    format!("| {padded} |")
}

/// Render options for one matrix frame.
#[derive(Debug, Clone, Copy)]
pub struct MatrixRender {
    /// Matrix or ribbon.
    pub mode: MatrixMode,
    /// Draw the aligned volume strip under the matrix.
    pub show_volume: bool,
    /// Inspected column (newest when `None`).
    pub cursor: Option<usize>,
}

/// Renders the matrix into box-free lines that fill `width` columns.
///
/// The newest bars win when the pane is narrower than the window; the oldest
/// are dropped, never squeezed.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_price_matrix(
    model: &PriceMatrixModel,
    width: usize,
    height: usize,
    opts: MatrixRender,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if width < 12 || height == 0 {
        return lines;
    }
    let label_width = model
        .y_axis_labels
        .iter()
        .map(String::len)
        .max()
        .unwrap_or(4)
        .min(width / 3);
    let plot_width = width.saturating_sub(label_width + 2);
    let visible = plot_width.min(model.columns.len());
    let start = model.columns.len().saturating_sub(visible);
    let columns = &model.columns[start..];
    let last_index = model.columns.len().saturating_sub(1);
    let cursor = opts
        .cursor
        .map_or(last_index, |c| c.clamp(start, last_index));

    let body_rows = if opts.mode == MatrixMode::Ribbon {
        1
    } else {
        model.rows
    };
    let volume_rows = usize::from(opts.show_volume && height > body_rows + 1);
    let used = body_rows + volume_rows;
    if height < used {
        return lines;
    }

    if opts.mode == MatrixMode::Ribbon {
        let mut spans = vec![Span::styled(
            format!("{:>label_width$} ", format_matrix_price(model.end_price)),
            theme.style(ColorRole::Muted),
        )];
        for (offset, column) in columns.iter().enumerate() {
            let absolute = start + offset;
            let style = if absolute == cursor {
                theme.style(ColorRole::Accent)
            } else if column.is_up {
                theme.style(ColorRole::Up)
            } else {
                theme.style(ColorRole::Down)
            };
            spans.push(Span::styled(column.spark_char.to_string(), style));
        }
        lines.push(Line::from(spans));
    } else {
        for row_idx in 0..body_rows {
            let label = model
                .y_axis_labels
                .get(row_idx)
                .cloned()
                .unwrap_or_default();
            let mut spans = vec![Span::styled(
                format!("{label:>label_width$} "),
                theme.style(ColorRole::Muted),
            )];
            for (offset, column) in columns.iter().enumerate() {
                let absolute = start + offset;
                let glyph = column.row_chars.get(row_idx).copied().unwrap_or(' ');
                let style = column_style(absolute == cursor, column.is_up, theme);
                spans.push(Span::styled(glyph.to_string(), style));
            }
            lines.push(Line::from(spans));
        }
    }

    if volume_rows == 1 {
        let mut spans = vec![Span::styled(
            format!("{:>label_width$} ", "VOL"),
            theme.style(ColorRole::Muted),
        )];
        for (offset, column) in columns.iter().enumerate() {
            let absolute = start + offset;
            let style = if absolute == cursor {
                theme.style(ColorRole::Accent)
            } else {
                theme.style(ColorRole::Fg)
            };
            spans.push(Span::styled(column.volume_char.to_string(), style));
        }
        lines.push(Line::from(spans));
    }

    if height > lines.len() {
        let sign = if model.window_change_pct >= 0.0 {
            "+"
        } else {
            ""
        };
        let inspected = model.columns.get(cursor);
        let detail = inspected.map_or_else(
            || format!("{sign}{:.2}%", model.window_change_pct),
            |c| {
                format!(
                    "#{} O {} H {} L {} C {} V {:.0} {:+.2}%",
                    c.index + 1,
                    format_matrix_price(c.open),
                    format_matrix_price(c.high),
                    format_matrix_price(c.low),
                    format_matrix_price(c.close),
                    c.volume,
                    c.bar_delta_pct
                )
            },
        );
        lines.push(Line::from(vec![
            Span::styled(
                format!(
                    "HI {}  LO {}  RNG {:.2}%  ",
                    format_matrix_price(model.max_price),
                    format_matrix_price(model.min_price),
                    model.range_pct
                ),
                theme.style(ColorRole::Muted),
            ),
            Span::styled(detail, theme.style(ColorRole::Fg)),
        ]));
    }
    lines
}

fn column_style(selected: bool, is_up: bool, theme: &ResolvedTheme) -> Style {
    if selected {
        theme.style(ColorRole::Accent)
    } else if is_up {
        theme.style(ColorRole::Up)
    } else {
        theme.style(ColorRole::Down)
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::float_cmp
    )]

    use super::*;

    fn make_one(close: f64) -> ChartCandle {
        ChartCandle {
            time: 0,
            open: close,
            high: close,
            low: close,
            close,
            volume: 1.0,
        }
    }

    fn make_candles(closes: &[f64]) -> Vec<ChartCandle> {
        let base_time = 1_760_000_000_000_i64;
        closes
            .iter()
            .enumerate()
            .map(|(idx, &close)| {
                let open = if idx == 0 { close } else { closes[idx - 1] };
                ChartCandle {
                    time: base_time + idx as i64 * 15 * 60_000,
                    open,
                    high: open.max(close) * 1.002,
                    low: open.min(close) * 0.998,
                    close,
                    volume: 100.0 + idx as f64 * 25.0,
                }
            })
            .collect()
    }

    #[test]
    fn block_char_maps_extremes_and_clamps() {
        assert_eq!(value_to_block_char(0.0, false), UNICODE_BLOCKS[0]);
        assert_eq!(value_to_block_char(1.0, false), UNICODE_BLOCKS[7]);
        assert_eq!(value_to_block_char(0.0, true), STRICT_ASCII_BLOCKS[0]);
        assert_eq!(value_to_block_char(1.0, true), STRICT_ASCII_BLOCKS[6]);
        assert_eq!(value_to_block_char(-5.0, false), '▁');
        assert_eq!(value_to_block_char(99.0, false), '█');
        assert_eq!(
            value_to_block_char(f64::NAN, false),
            value_to_block_char(0.5, false)
        );
    }

    #[test]
    fn block_stack_matches_the_reference_vectors() {
        assert_eq!(
            build_column_block_stack(1.0, 5, false),
            vec!['█', '█', '█', '█', '█']
        );
        let min_stack = build_column_block_stack(0.0, 5, false);
        assert_eq!(min_stack.len(), 5);
        assert_eq!(min_stack[4], '▂');
        assert_eq!(min_stack[0], ' ');
        let mid_stack = build_column_block_stack(0.5, 4, false);
        assert_eq!(mid_stack, vec![' ', ' ', '█', '█']);
    }

    #[test]
    fn live_quote_updates_only_the_trailing_candle() {
        let candles = make_candles(&[100.0, 102.0, 101.0]);
        let merged = merge_live_quote(&candles, Some(110.0));
        assert_eq!(candles[2].close, 101.0, "input stays untouched");
        assert_eq!(merged[2].close, 110.0);
        assert_eq!(merged[2].high, 110.0);
        assert_eq!(merge_live_quote(&candles, None).len(), 3);
        assert_eq!(merge_live_quote(&[], Some(1.0)).len(), 0);
    }

    #[test]
    fn model_builds_matrix_sparkline_and_aligned_export() {
        let closes = [
            100.0, 101.0, 103.0, 102.0, 105.0, 108.0, 107.0, 111.0, 115.0, 114.0, 118.0, 120.0,
        ];
        let candles = make_candles(&closes);
        let model = build_price_matrix_model("BTC/USD", "15m", &candles, None, 12, 5, false)
            .expect("model");
        assert_eq!(model.columns.len(), 12);
        assert_eq!(model.sparkline.chars().count(), 12);
        assert_eq!(model.volume_line.chars().count(), 12);
        assert_eq!(model.y_axis_labels.len(), 5);
        assert_eq!(model.sparkline.chars().next(), Some('▁'));
        assert_eq!(model.sparkline.chars().last(), Some('█'));
        assert!(model.window_change_pct > 19.9 && model.window_change_pct < 20.1);

        let ascii = build_price_matrix_model("BTC/USD", "15m", &candles, None, 12, 4, true)
            .expect("ascii model");
        let lines: Vec<&str> = ascii.copyable_ascii.split('\n').collect();
        let first = lines[0].chars().count();
        for line in &lines {
            assert_eq!(line.chars().count(), first, "uniform width: {line:?}");
            assert!(line.is_ascii(), "7-bit only: {line:?}");
        }
    }

    #[test]
    fn empty_and_flat_series_are_handled() {
        assert!(build_price_matrix_model("BTC/USD", "15m", &[], None, 48, 5, false).is_none());
        let flat = make_candles(&[1.1; 8]);
        let model = build_price_matrix_model("EUR/USD", "1h", &flat, None, 8, 4, false)
            .expect("flat model");
        assert!(model.window_change_pct.abs() < 1e-9);
        assert!(model.range_pct.abs() < 1e-9);
        assert_eq!(model.columns.len(), 8);
    }

    #[test]
    fn window_and_rows_are_clamped() {
        let candles: Vec<ChartCandle> = (0..200).map(|i| make_one(100.0 + f64::from(i))).collect();
        let model =
            build_price_matrix_model("X", "1m", &candles, None, 500, 99, false).expect("model");
        assert_eq!(model.columns.len(), 120, "window clamps to 120 bars");
        assert_eq!(model.rows, 8, "rows clamp to 8");
        let tiny = build_price_matrix_model("X", "1m", &candles, None, 1, 0, false).expect("model");
        assert_eq!(tiny.columns.len(), 8, "window floor is 8 bars");
        assert_eq!(tiny.rows, 2, "row floor is 2");
    }
}
