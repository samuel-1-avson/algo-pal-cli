//! The multi-row price visualizer model.
//!
//! Ports `buildAsciiPriceVisualizerModel` and its helpers from
//! `lib/terminal/ascii-price-visualizer.ts`: a fractional-block price history,
//! an aligned volume strip, per-column inspection telemetry, Y-axis labels, and
//! the copyable framed ASCII export. The model is pure data; a later pane can
//! paint it with the theme's tones, while the export string stays byte-identical
//! to the reference.

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]
// The visualizer's geometry converts bounded bar counts and row counts to f64.
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use serde::{Deserialize, Serialize};

use super::chart::ChartCandle;
use super::numfmt::{floor_index, pad_end, pad_start, round_index, to_fixed, to_locale_string};

/// Eight-level Unicode block ramp, shortest first.
pub const UNICODE_BLOCK_RAMP: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Seven-level strict ASCII block ramp, shortest first.
pub const STRICT_ASCII_BLOCK_RAMP: [char; 7] = ['.', '_', '-', '=', '+', '*', '#'];

/// One price column of the visualizer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceColumn {
    /// Zero-based position in the visible window.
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
    /// Whether the close is at or above the previous close (or the open for the
    /// first column).
    pub is_up: bool,
    /// Change from the previous close, in percent.
    pub bar_delta_pct: f64,
    /// Change from the window's first close, in percent.
    pub from_start_pct: f64,
    /// Close position in the window's price range, in `[0, 1]`.
    pub normalized: f64,
    /// Single-glyph sparkline character for the close.
    pub spark_char: char,
    /// Single-glyph block character for the volume.
    pub volume_char: char,
    /// Top-to-bottom block glyphs for the multi-row histogram.
    pub row_chars: Vec<char>,
}

/// The complete deterministic visualizer model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceVisualizerModel {
    /// Instrument symbol.
    pub symbol: String,
    /// Bar interval label.
    pub timeframe: String,
    /// Number of histogram rows.
    pub rows: usize,
    /// One column per visible bar, oldest first.
    pub columns: Vec<PriceColumn>,
    /// Close sparkline across the window.
    pub sparkline: String,
    /// Volume block strip across the window.
    pub volume_line: String,
    /// Lowest close in the window.
    pub min_price: f64,
    /// Highest close in the window.
    pub max_price: f64,
    /// Midpoint of the close range.
    pub mid_price: f64,
    /// Mean close.
    pub mean_price: f64,
    /// First close in the window.
    pub start_price: f64,
    /// Last close in the window.
    pub end_price: f64,
    /// Change from first to last close, in percent.
    pub window_change_pct: f64,
    /// High-to-low close range, in percent of the low.
    pub range_pct: f64,
    /// Top-to-bottom Y-axis price labels.
    pub y_axis_labels: Vec<String>,
    /// Pixel-aligned framed text export.
    pub copyable_ascii: String,
}

/// Inputs to [`build_price_visualizer_model`].
#[derive(Debug, Clone, Copy)]
pub struct PriceVisualizerOptions<'a> {
    /// Instrument symbol, copied into the model.
    pub symbol: &'a str,
    /// Bar interval label, copied into the model.
    pub timeframe: &'a str,
    /// Full candle history, oldest first.
    pub candles: &'a [ChartCandle],
    /// Latest quote price to fold into the trailing candle, when live.
    pub quote_price: Option<f64>,
    /// Requested window length; clamped to `[8, 120]`, default 48.
    pub window_bars: Option<usize>,
    /// Requested histogram rows; clamped to `[2, 8]`, default 5.
    pub rows: Option<usize>,
    /// Use strict ASCII glyphs instead of block glyphs.
    pub strict_ascii: bool,
}

/// Formats a price the way `formatTerminalPrice` does.
///
/// Values of 1000 or more use grouped thousands with one or two fraction
/// digits, values from 1 to 1000 use four fraction digits, smaller values five.
/// A missing or non-finite price renders as `--`.
#[must_use]
pub fn format_terminal_price(price: Option<f64>) -> String {
    let Some(price) = price else {
        return "--".to_owned();
    };
    if !price.is_finite() {
        return "--".to_owned();
    }
    let magnitude = price.abs();
    if magnitude >= 1000.0 {
        to_locale_string(price, 1, 2)
    } else if magnitude >= 1.0 {
        to_fixed(price, 4)
    } else {
        to_fixed(price, 5)
    }
}

/// Maps a normalised value in `[0, 1]` to one block glyph.
///
/// The index is `round(normalized * (levels - 1))`, matching the reference's
/// `valueToBlockChar`; non-finite input is treated as `0.5`.
#[must_use]
pub fn value_to_block_char(normalized: f64, strict_ascii: bool) -> char {
    let ramp: &[char] = if strict_ascii {
        &STRICT_ASCII_BLOCK_RAMP
    } else {
        &UNICODE_BLOCK_RAMP
    };
    let clamped = if normalized.is_finite() {
        normalized.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let index = round_index(clamped * (ramp.len() - 1) as f64).min(ramp.len() - 1);
    ramp[index]
}

/// Folds a live quote price into the trailing candle.
///
/// Returns the input unchanged when the quote is missing, non-positive, or
/// already equal to the last close. Otherwise the last candle's close becomes
/// the quote price and its high/low envelope widens to include it.
#[must_use]
#[allow(clippy::float_cmp)] // the reference skips the rebuild only on an exact equal close
pub fn merge_live_quote_into_candles(
    candles: &[ChartCandle],
    quote_price: Option<f64>,
) -> Vec<ChartCandle> {
    if candles.is_empty() {
        return Vec::new();
    }
    let Some(price) = quote_price else {
        return candles.to_vec();
    };
    if !price.is_finite() || price <= 0.0 {
        return candles.to_vec();
    }
    let last = candles[candles.len() - 1];
    if last.close == price {
        return candles.to_vec();
    }
    let mut merged = candles.to_vec();
    let updated = ChartCandle {
        close: price,
        high: last.high.max(price),
        low: last.low.min(price),
        ..last
    };
    merged[candles.len() - 1] = updated;
    merged
}

/// Builds the top-to-bottom block stack for one column.
///
/// Each cell is a full block under the crest and a fractional glyph at it; a
/// minimum sliver keeps the shortest bars visible. `rows` is clamped to
/// `[1, 12]`.
#[must_use]
pub fn build_column_block_stack(normalized: f64, rows: usize, strict_ascii: bool) -> Vec<char> {
    let safe_rows = rows.clamp(1, 12);
    let ramp: &[char] = if strict_ascii {
        &STRICT_ASCII_BLOCK_RAMP
    } else {
        &UNICODE_BLOCK_RAMP
    };
    let full_block = ramp[ramp.len() - 1];
    let clamped = if normalized.is_finite() {
        normalized.clamp(0.0, 1.0)
    } else {
        0.5
    };

    let minimum_units: f64 = 1.0 / ramp.len() as f64;
    let scaled_units = minimum_units.max(clamped * safe_rows as f64);

    let mut cells = vec![' '; safe_rows];
    for row_from_bottom in 0..safe_rows {
        let row_top_index = safe_rows - 1 - row_from_bottom;
        let fill_in_row = scaled_units - row_from_bottom as f64;
        cells[row_top_index] = if fill_in_row >= 1.0 {
            full_block
        } else if fill_in_row > 0.0 {
            let index = floor_index(fill_in_row * ramp.len() as f64).min(ramp.len() - 1);
            ramp[index]
        } else {
            ' '
        };
    }
    cells
}

/// Builds the complete visualizer model, or `None` when there are no candles.
#[must_use]
#[allow(clippy::too_many_lines)] // one literal port of a single reference function
#[allow(clippy::float_cmp)] // `span === 0` is the reference's exact check
#[allow(clippy::manual_midpoint)] // the reference's summation order is parity-critical
#[allow(clippy::similar_names)] // `min_price`/`mid_price` are the reference's names
pub fn build_price_visualizer_model(
    options: &PriceVisualizerOptions<'_>,
) -> Option<PriceVisualizerModel> {
    let window_bars = options.window_bars.unwrap_or(48).clamp(8, 120);
    let rows = options.rows.unwrap_or(5).clamp(2, 8);
    let strict_ascii = options.strict_ascii;

    let merged = merge_live_quote_into_candles(options.candles, options.quote_price);
    let start = merged.len().saturating_sub(window_bars);
    let sliced = &merged[start..];
    if sliced.is_empty() {
        return None;
    }

    let closes: Vec<f64> = sliced.iter().map(|candle| candle.close).collect();
    let volumes: Vec<f64> = sliced.iter().map(|candle| candle.volume.max(0.0)).collect();

    let min_price = closes.iter().copied().fold(f64::INFINITY, f64::min);
    let max_price = closes.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = max_price - min_price;
    let mid_price = (min_price + max_price) / 2.0;
    let mean_price = closes.iter().sum::<f64>() / closes.len() as f64;
    let start_price = closes[0];
    let end_price = closes[closes.len() - 1];
    let window_change_pct = if start_price > 0.0 {
        ((end_price - start_price) / start_price) * 100.0
    } else {
        0.0
    };
    let range_pct = if min_price > 0.0 {
        ((max_price - min_price) / min_price) * 100.0
    } else {
        0.0
    };
    let max_volume = volumes.iter().copied().fold(1e-9_f64, f64::max);

    let mut columns = Vec::with_capacity(sliced.len());
    for (index, candle) in sliced.iter().enumerate() {
        let previous_close = if index > 0 {
            sliced[index - 1].close
        } else {
            candle.open
        };
        let normalized = if span == 0.0 {
            0.5
        } else {
            (candle.close - min_price) / span
        };
        let volume_normalized = if candle.volume > 0.0 {
            (candle.volume / max_volume).min(1.0)
        } else {
            0.0
        };
        let bar_delta_pct = if previous_close > 0.0 {
            ((candle.close - previous_close) / previous_close) * 100.0
        } else {
            0.0
        };
        let from_start_pct = if start_price > 0.0 {
            ((candle.close - start_price) / start_price) * 100.0
        } else {
            0.0
        };
        columns.push(PriceColumn {
            index,
            time: candle.time,
            open: candle.open,
            high: candle.high,
            low: candle.low,
            close: candle.close,
            volume: candle.volume,
            is_up: candle.close >= previous_close,
            bar_delta_pct,
            from_start_pct,
            normalized,
            spark_char: value_to_block_char(normalized, strict_ascii),
            volume_char: value_to_block_char(volume_normalized, strict_ascii),
            row_chars: build_column_block_stack(normalized, rows, strict_ascii),
        });
    }

    let sparkline: String = columns.iter().map(|column| column.spark_char).collect();
    let volume_line: String = columns.iter().map(|column| column.volume_char).collect();

    let mut y_axis_labels = Vec::with_capacity(rows);
    for row in 0..rows {
        let fraction = if rows == 1 {
            0.5
        } else {
            1.0 - row as f64 / (rows - 1) as f64
        };
        y_axis_labels.push(format_terminal_price(Some(min_price + fraction * span)));
    }

    let label_width = y_axis_labels
        .iter()
        .map(|label| label.chars().count())
        .max()
        .unwrap_or(0)
        .max(9);
    let chart_width = columns.len();
    let inner_width = (chart_width + label_width + 3).max(52);
    let border = format!("+{}+", "-".repeat(inner_width + 2));
    let change_text = format!(
        "{}{}%",
        if window_change_pct >= 0.0 { "+" } else { "" },
        to_fixed(window_change_pct, 2)
    );
    let header_text = format!(
        "{} ({}) | LAST {} | {} | {}B",
        options.symbol,
        options.timeframe,
        format_terminal_price(Some(end_price)),
        change_text,
        columns.len()
    );

    let mut lines = Vec::with_capacity(rows + 6);
    lines.push(border.clone());
    lines.push(format!("| {} |", pad_end(&header_text, inner_width, ' ')));
    lines.push(border.clone());
    for (row_index, label) in y_axis_labels.iter().enumerate() {
        let glyphs: String = columns
            .iter()
            .map(|column| column.row_chars[row_index])
            .collect();
        let content = format!("{} | {}", pad_start(label, label_width, ' '), glyphs);
        lines.push(format!("| {} |", pad_end(&content, inner_width, ' ')));
    }
    let volume_content = format!("{} | {}", pad_start("VOL", label_width, ' '), volume_line);
    lines.push(format!(
        "| {} |",
        pad_end(&volume_content, inner_width, ' ')
    ));
    lines.push(border.clone());
    let footer_text = format!(
        "HI {}  LO {}  MEAN {}  RNG {}%",
        format_terminal_price(Some(max_price)),
        format_terminal_price(Some(min_price)),
        format_terminal_price(Some(mean_price)),
        to_fixed(range_pct, 2)
    );
    lines.push(format!("| {} |", pad_end(&footer_text, inner_width, ' ')));
    lines.push(border);

    Some(PriceVisualizerModel {
        symbol: options.symbol.to_owned(),
        timeframe: options.timeframe.to_owned(),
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
        copyable_ascii: lines.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    #![allow(clippy::float_cmp)] // exact hand-computed geometry values

    use super::{
        PriceVisualizerOptions, build_column_block_stack, build_price_visualizer_model,
        format_terminal_price, merge_live_quote_into_candles, value_to_block_char,
    };
    use crate::widgets::chart::ChartCandle;

    fn candle(close: f64) -> ChartCandle {
        ChartCandle {
            time: 1_767_225_600_000,
            open: close,
            high: close + 1.0,
            low: close - 1.0,
            close,
            volume: 10.0,
        }
    }

    #[test]
    fn terminal_price_text_matches_the_reference() {
        assert_eq!(format_terminal_price(Some(44_412.0)), "44,412.0");
        assert_eq!(format_terminal_price(Some(48_251.666)), "48,251.67");
        assert_eq!(format_terminal_price(Some(1.234_56)), "1.2346");
        assert_eq!(format_terminal_price(Some(0.123_456)), "0.12346");
        assert_eq!(format_terminal_price(None), "--");
        assert_eq!(format_terminal_price(Some(f64::NAN)), "--");
    }

    #[test]
    fn block_glyphs_use_both_ramps() {
        assert_eq!(value_to_block_char(0.0, false), '▁');
        assert_eq!(value_to_block_char(1.0, false), '█');
        assert_eq!(value_to_block_char(0.5, false), '▅');
        assert_eq!(value_to_block_char(0.0, true), '.');
        assert_eq!(value_to_block_char(1.0, true), '#');
        assert_eq!(
            build_column_block_stack(0.5, 4, false),
            vec![' ', ' ', '█', '█']
        );
        assert_eq!(
            build_column_block_stack(0.0, 4, true),
            vec![' ', ' ', ' ', '_']
        );
    }

    #[test]
    fn live_quote_widens_only_the_trailing_candle() {
        let candles = [candle(10.0), candle(12.0)];
        let merged = merge_live_quote_into_candles(&candles, Some(20.0));
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0], candles[0]);
        assert_eq!(merged[1].close, 20.0);
        assert_eq!(merged[1].high, 20.0);
        assert_eq!(merged[1].low, 11.0);
        assert_eq!(
            merge_live_quote_into_candles(&candles, None),
            candles.to_vec()
        );
        assert_eq!(
            merge_live_quote_into_candles(&candles, Some(12.0)),
            candles.to_vec()
        );
        assert_eq!(
            merge_live_quote_into_candles(&candles, Some(0.0)),
            candles.to_vec()
        );
        assert!(merge_live_quote_into_candles(&[], Some(1.0)).is_empty());
    }

    #[test]
    fn model_requires_a_candle_and_frames_its_export() {
        assert!(
            build_price_visualizer_model(&PriceVisualizerOptions {
                symbol: "BTC/USD",
                timeframe: "1h",
                candles: &[],
                quote_price: None,
                window_bars: None,
                rows: None,
                strict_ascii: false,
            })
            .is_none()
        );
        let candles: Vec<ChartCandle> = (0..24)
            .map(|index| candle(10_000.0 + f64::from(index) * 10.0))
            .collect();
        let model = build_price_visualizer_model(&PriceVisualizerOptions {
            symbol: "BTC/USD",
            timeframe: "1h",
            candles: &candles,
            quote_price: None,
            window_bars: Some(8),
            rows: Some(2),
            strict_ascii: true,
        })
        .unwrap();
        assert_eq!(model.columns.len(), 8);
        assert_eq!(model.rows, 2);
        assert_eq!(model.y_axis_labels.len(), 2);
        let lines: Vec<&str> = model.copyable_ascii.lines().collect();
        assert_eq!(lines.len(), model.rows + 7);
        assert!(lines[0].starts_with('+'));
        assert!(lines[1].starts_with('|'));
        assert!(lines[1].contains("BTC/USD (1h)"));
    }
}
