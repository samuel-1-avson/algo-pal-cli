//! ASCII market charts, equity/drawdown curves, and sparkline geometry.
//!
//! Ports the pure renderers in `lib/terminal/ascii-chart.ts`:
//!
//! - [`render_market_chart`] (`renderAsciiMarketChart`) for candle,
//!   Heikin-Ashi, line and area modes with every overlay the reference draws;
//! - [`render_equity_curve`] (`renderAsciiEquityCurve`);
//! - [`render_drawdown_curve`] (`renderAsciiDrawdownCurve`);
//! - [`render_sparkline`] lives in [`super::spark`] and is re-used by callers.
//!
//! Geometry is computed here, never in a ratatui `render` pass, and every
//! number is `f64` because the reference's chart math is IEEE double. Prices in
//! the trading path stay exact; these are display coordinates.
//!
//! The port is deliberately literal: arithmetic order, glyph sets, label
//! stride, and the `Math.round`/`toFixed` text rules are the reference's, so
//! the frozen `fixtures/golden/render/**` strings reproduce byte for byte.

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]
// Chart geometry converts dimensions to f64 and floors them into indices; the
// values are bounded by the 110x26 clamp, so the casts cannot lose precision.
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use super::numfmt::{floor_index, round_index, to_fixed};

/// Columns of chart history, before the clamp to `[20, 110]`.
const MIN_COLUMNS: usize = 20;
/// Columns of chart history, after the clamp.
const MAX_COLUMNS: usize = 110;
/// Rows of price, before the clamp to `[10, 26]`.
const MIN_ROWS: usize = 10;
/// Rows of price, after the clamp.
const MAX_ROWS: usize = 26;

/// Colour/meaning of one rendered cell.
///
/// The names match the reference's `tone` strings, which the golden fixtures
/// compare exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    /// Empty cell or an unstyled marker.
    Neutral,
    /// Bullish candle or volume bar.
    Up,
    /// Bearish candle or volume bar.
    Down,
    /// EMA 20 overlay.
    Ema20,
    /// EMA 50 overlay.
    Ema50,
    /// VWAP overlay.
    Vwap,
    /// Bollinger Band edge.
    Bb,
    /// Supertrend overlay.
    Supertrend,
    /// Ichimoku overlay.
    Ichimoku,
    /// Keltner Channel edge.
    Keltner,
    /// Support/resistance row.
    Axis,
    /// Crosshair column.
    Cursor,
    /// Open-position entry row.
    Entry,
}

/// One character cell of a chart row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    /// The glyph drawn in the cell.
    pub ch: char,
    /// What the glyph stands for.
    pub tone: Tone,
}

impl Cell {
    /// An empty, unstyled cell.
    pub const BLANK: Self = Self {
        ch: ' ',
        tone: Tone::Neutral,
    };
}

/// One price row: an optional left-axis label and the row's cells.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartRow {
    /// Formatted price for this row, or the empty string when the row is
    /// unlabelled.
    pub price_label: String,
    /// One cell per visible candle column.
    pub cells: Vec<Cell>,
}

/// One candle in display coordinates.
///
/// The reference chart receives JavaScript numbers; these fields are the same
/// IEEE doubles, including the Heikin-Ashi values computed by
/// [`to_heikin_ashi`], so fixture output round-trips exactly.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ChartCandle {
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
}

/// Which price series the chart draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartMode {
    /// Standard candlesticks.
    Candle,
    /// Heikin-Ashi candles derived from the same input.
    HeikinAshi,
    /// A close-only line.
    Line,
    /// A close-only line with the area below it filled.
    Area,
}

/// Which overlay series the chart draws.
///
/// The reference's optional overlays (`supertrend`, `ichimoku`, `keltner`) are
/// plain booleans here; `bool::default()` is `false` for all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)] // mirrors the reference's overlay flags
pub struct ChartOverlays {
    /// Draw the 20-bar EMA.
    pub ema20: bool,
    /// Draw the 50-bar EMA.
    pub ema50: bool,
    /// Draw the cumulative VWAP.
    pub vwap: bool,
    /// Draw the Bollinger Band edges.
    pub bbands: bool,
    /// Draw the pivot support/resistance rows.
    pub sr_levels: bool,
    /// Draw the Supertrend line.
    pub supertrend: bool,
    /// Draw the Ichimoku conversion and base lines.
    pub ichimoku: bool,
    /// Draw the Keltner Channel edges.
    pub keltner: bool,
}

/// Direction of the active Supertrend band, as drawn by the chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupertrendBias {
    /// The close is above the band; the overlay draws `▲` (`+` in strict ASCII).
    Up,
    /// The close is below the band; the overlay draws `▼` (`x` in strict ASCII).
    Down,
}

/// Indicator series aligned to the chart's full candle input.
///
/// Every series is indexed by absolute candle index, not by visible column.
/// A missing or shorter series reads as `None`, which is what the reference
/// sees for a `null` entry.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChartIndicators {
    /// EMA 20 series.
    pub ema20: Vec<Option<f64>>,
    /// EMA 50 series.
    pub ema50: Vec<Option<f64>>,
    /// Cumulative VWAP series.
    pub vwap: Vec<Option<f64>>,
    /// Upper Bollinger Band.
    pub bb_upper: Vec<Option<f64>>,
    /// Lower Bollinger Band.
    pub bb_lower: Vec<Option<f64>>,
    /// Upper Keltner Channel.
    pub keltner_upper: Vec<Option<f64>>,
    /// Lower Keltner Channel.
    pub keltner_lower: Vec<Option<f64>>,
    /// Supertrend line.
    pub supertrend: Vec<Option<f64>>,
    /// Supertrend direction.
    pub supertrend_dir: Vec<Option<SupertrendBias>>,
    /// Ichimoku conversion line.
    pub ichimoku_tenkan: Vec<Option<f64>>,
    /// Ichimoku base line.
    pub ichimoku_kijun: Vec<Option<f64>>,
    /// Pivot support/resistance levels for the horizontal reference rows.
    pub structure: ChartStructure,
}

/// Heuristic floor-pivot levels drawn as support/resistance rows.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ChartStructure {
    /// First resistance level (`R1`).
    pub r1: Option<f64>,
    /// First support level (`S1`).
    pub s1: Option<f64>,
}

/// The view scales a chart column can represent, in source bars.
///
/// The series timeframe says what the data is; the scale says how much of it
/// one column shows. `1` is the reference renderer's one-bar-per-column
/// behaviour, so an unset scale changes nothing.
pub const CHART_SCALES: [usize; 5] = [1, 2, 5, 15, 60];

/// How many source bars one chart column represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ChartScale(usize);

impl ChartScale {
    /// One bar per column: the reference renderer's behaviour.
    pub const ONE: Self = Self(1);

    /// Snaps `bars` down to the nearest ladder step, never below one.
    #[must_use]
    pub fn snap(bars: usize) -> Self {
        let mut best = 1;
        for step in CHART_SCALES {
            if bars >= step {
                best = step;
            }
        }
        Self(best)
    }

    /// The number of source bars per column.
    #[must_use]
    pub const fn bars(self) -> usize {
        self.0
    }

    /// The next coarser step, saturating at the coarsest.
    #[must_use]
    pub fn wider(self) -> Self {
        let next = CHART_SCALES
            .iter()
            .copied()
            .find(|step| *step > self.0)
            .unwrap_or(self.0);
        Self(next)
    }

    /// The next finer step, saturating at one bar per column.
    #[must_use]
    pub fn finer(self) -> Self {
        let next = CHART_SCALES
            .iter()
            .rev()
            .copied()
            .find(|step| *step < self.0)
            .unwrap_or(self.0);
        Self(next)
    }

    /// `×5`, `×60`, …
    #[must_use]
    pub fn label(self) -> String {
        format!("×{}", self.0)
    }

    /// Parses an exact ladder value (`:zoom 15`); `None` for anything else.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let bars: usize = raw.trim().parse().ok()?;
        CHART_SCALES.contains(&bars).then_some(Self(bars))
    }
}

impl std::fmt::Display for ChartScale {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "×{}", self.0)
    }
}

/// Aggregates `candles` into columns of `per_column` bars.
///
/// Columns start at the series' first bar, so the tail column is partial when
/// the length does not divide evenly — a live series always has one, and the
/// renderer draws it from the bars that exist. Open is the bucket's first
/// open, high/low are its extremes, close is its last close, and volume is the
/// sum.
#[must_use]
pub fn aggregate_columns(candles: &[ChartCandle], per_column: usize) -> Vec<ChartCandle> {
    if per_column <= 1 {
        return candles.to_vec();
    }
    candles
        .chunks(per_column)
        .map(|chunk| {
            let mut high = f64::NEG_INFINITY;
            let mut low = f64::INFINITY;
            let mut volume = 0.0_f64;
            for candle in chunk {
                high = high.max(candle.high);
                low = low.min(candle.low);
                volume += candle.volume;
            }
            ChartCandle {
                time: chunk[0].time,
                open: chunk[0].open,
                high,
                low,
                close: chunk[chunk.len() - 1].close,
                volume,
            }
        })
        .collect()
}

/// Keeps the last value of each column so a series stays aligned to the
/// aggregated candles it is drawn over.
#[must_use]
pub fn resample_series(series: &[Option<f64>], per_column: usize) -> Vec<Option<f64>> {
    if per_column <= 1 {
        return series.to_vec();
    }
    series
        .chunks(per_column)
        .map(|chunk| chunk.iter().rev().find_map(|value| *value))
        .collect()
}

impl ChartIndicators {
    /// The same series described in aggregated columns rather than source
    /// bars, for a chart drawing `per_column` bars per column.
    #[must_use]
    pub fn resampled(&self, per_column: usize) -> Self {
        if per_column <= 1 {
            return self.clone();
        }
        let direction = |series: &[Option<SupertrendBias>]| {
            series
                .chunks(per_column)
                .map(|chunk| chunk.iter().rev().find_map(|value| *value))
                .collect()
        };
        Self {
            ema20: resample_series(&self.ema20, per_column),
            ema50: resample_series(&self.ema50, per_column),
            vwap: resample_series(&self.vwap, per_column),
            bb_upper: resample_series(&self.bb_upper, per_column),
            bb_lower: resample_series(&self.bb_lower, per_column),
            keltner_upper: resample_series(&self.keltner_upper, per_column),
            keltner_lower: resample_series(&self.keltner_lower, per_column),
            supertrend: resample_series(&self.supertrend, per_column),
            supertrend_dir: direction(&self.supertrend_dir),
            ichimoku_tenkan: resample_series(&self.ichimoku_tenkan, per_column),
            ichimoku_kijun: resample_series(&self.ichimoku_kijun, per_column),
            structure: self.structure,
        }
    }
}

/// Inputs to [`render_market_chart`].
#[derive(Debug, Clone, Copy)]
pub struct MarketChartParams<'a> {
    /// Full candle history, oldest first.
    pub candles: &'a [ChartCandle],
    /// Indicator series aligned to `candles`.
    pub indicators: &'a ChartIndicators,
    /// Price series to draw.
    pub mode: ChartMode,
    /// Overlay series to draw.
    pub overlays: ChartOverlays,
    /// Use strict ASCII glyphs instead of block/box glyphs.
    pub strict_ascii: bool,
    /// Requested width in columns; clamped to `[20, 110]`.
    pub width_cols: usize,
    /// Requested height in rows; clamped to `[10, 26]`.
    pub height_rows: usize,
    /// Candles to drop from the right edge; `0` shows the latest history.
    pub pan_offset: usize,
    /// Source bars aggregated into one column; `1` draws one bar per column.
    pub bars_per_column: usize,
    /// Decimal places requested for axis labels (the reference caps them).
    pub precision: usize,
    /// Crosshair column, if a cursor is active.
    pub cursor_col: Option<usize>,
    /// Entry price of the open position, if one is visible.
    pub entry_price: Option<f64>,
}

/// A rendered ASCII market chart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderedChart {
    /// Price rows, top to bottom.
    pub rows: Vec<ChartRow>,
    /// One volume glyph per visible candle.
    pub volume_row: Vec<Cell>,
    /// Compact left/middle/right time axis.
    pub time_axis: String,
    /// The candles the chart actually drew, oldest first.
    pub visible_candles: Vec<ChartCandle>,
    /// Lower bound of the padded price range.
    pub min_price: f64,
    /// Upper bound of the padded price range.
    pub max_price: f64,
    /// Index of the first visible candle in the mode's source series.
    pub start_index: usize,
}

impl RenderedChart {
    /// The reference's empty-chart result.
    fn empty() -> Self {
        Self {
            rows: Vec::new(),
            volume_row: Vec::new(),
            time_axis: String::new(),
            visible_candles: Vec::new(),
            min_price: 0.0,
            max_price: 0.0,
            start_index: 0,
        }
    }
}

/// One equity point of a curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EquityPoint {
    /// Account equity at the point.
    pub equity: f64,
    /// Drawdown from peak, in percent.
    pub drawdown_pct: f64,
}

/// One drawdown point of a curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawdownPoint {
    /// Drawdown from peak, in percent.
    pub drawdown_pct: f64,
}

/// Converts candles into Heikin-Ashi candles, in input order.
///
/// `close` is the four-price mean, `open` the prior Heikin-Ashi midpoint, and
/// the high/low envelope the extremes of the source range and the two derived
/// prices. The first candle seeds `open` with the source midpoint.
#[must_use]
#[allow(clippy::manual_midpoint)] // the reference's summation order is parity-critical
pub fn to_heikin_ashi(candles: &[ChartCandle]) -> Vec<ChartCandle> {
    let mut converted: Vec<ChartCandle> = Vec::with_capacity(candles.len());
    for candle in candles {
        let close = (candle.open + candle.high + candle.low + candle.close) / 4.0;
        let open = match converted.last() {
            Some(previous) => (previous.open + previous.close) / 2.0,
            None => (candle.open + candle.close) / 2.0,
        };
        let high = candle.high.max(open).max(close);
        let low = candle.low.min(open).min(close);
        converted.push(ChartCandle {
            time: candle.time,
            open,
            high,
            low,
            close,
            volume: candle.volume,
        });
    }
    converted
}

/// Formats an axis price the way `formatChartPrice` does.
///
/// Values of 1000 or more keep one decimal place, smaller values up to five;
/// `precision` caps both. A non-finite value renders as `---`.
#[must_use]
pub fn format_chart_price(value: f64, precision: usize) -> String {
    if !value.is_finite() {
        return "---".to_owned();
    }
    let digits = if value.abs() >= 1000.0 {
        precision.min(1)
    } else {
        precision.min(5)
    };
    to_fixed(value, digits)
}

/// Renders the market chart.
#[must_use]
#[allow(clippy::too_many_lines)] // one literal port of a single reference function
#[allow(clippy::many_single_char_names)] // `x`/`r`/`c` are the reference's names
#[allow(clippy::float_cmp)] // `range === 0` and `ch === ' '` are exact by design
pub fn render_market_chart(params: &MarketChartParams<'_>) -> RenderedChart {
    let columns = params.width_cols.clamp(MIN_COLUMNS, MAX_COLUMNS);
    let rows = params.height_rows.clamp(MIN_ROWS, MAX_ROWS);

    // The view scale comes first: one column is one aggregated bucket, so
    // Heikin-Ashi is applied to what is drawn and the overlays are resampled
    // to the same column count before any geometry reads them.
    let per_column = params.bars_per_column.max(1);
    let aggregated = aggregate_columns(params.candles, per_column);
    let resampled;
    let indicators = if per_column > 1 {
        resampled = params.indicators.resampled(per_column);
        &resampled
    } else {
        params.indicators
    };
    let source: Cow<'_, [ChartCandle]> = if matches!(params.mode, ChartMode::HeikinAshi) {
        Cow::Owned(to_heikin_ashi(&aggregated))
    } else {
        Cow::Borrowed(&aggregated)
    };
    let end_index = source.len().saturating_sub(params.pan_offset);
    let start_index = end_index.saturating_sub(columns);
    let visible = &source[start_index..end_index];
    if visible.is_empty() {
        return RenderedChart::empty();
    }

    let mut min_price = f64::INFINITY;
    let mut max_price = f64::NEG_INFINITY;
    let mut max_volume = 0.0_f64;
    for (offset, candle) in visible.iter().enumerate() {
        min_price = min_price.min(candle.low);
        max_price = max_price.max(candle.high);
        max_volume = max_volume.max(candle.volume);

        let absolute = start_index + offset;
        if params.overlays.bbands {
            if let Some(upper) = series_at(&indicators.bb_upper, absolute) {
                max_price = max_price.max(upper);
            }
            if let Some(lower) = series_at(&indicators.bb_lower, absolute) {
                min_price = min_price.min(lower);
            }
        }
        if params.overlays.keltner {
            if let Some(upper) = series_at(&indicators.keltner_upper, absolute) {
                max_price = max_price.max(upper);
            }
            if let Some(lower) = series_at(&indicators.keltner_lower, absolute) {
                min_price = min_price.min(lower);
            }
        }
        if params.overlays.supertrend
            && let Some(line) = series_at(&indicators.supertrend, absolute)
        {
            max_price = max_price.max(line);
            min_price = min_price.min(line);
        }
    }

    let entry_price = params
        .entry_price
        .filter(|price| *price != 0.0 && price.is_finite());
    if let Some(entry) = entry_price
        && entry >= min_price * 0.92
        && entry <= max_price * 1.08
    {
        min_price = min_price.min(entry);
        max_price = max_price.max(entry);
    }

    let raw_range = max_price - min_price;
    let range = if raw_range == 0.0 || raw_range.is_nan() {
        (max_price * 0.01).max(1e-6)
    } else {
        raw_range
    };
    min_price -= range * 0.04;
    max_price += range * 0.04;
    let total_range = max_price - min_price;

    let mut grid = vec![vec![Cell::BLANK; visible.len()]; rows];

    if params.overlays.sr_levels {
        let level_char = if params.strict_ascii { '-' } else { '┈' };
        for level in [indicators.structure.r1, indicators.structure.s1] {
            let level = level.filter(|value| *value >= min_price && *value <= max_price);
            if let Some(level) = level {
                let row = price_to_row(level, rows, max_price, total_range);
                grid[row].fill(Cell {
                    ch: level_char,
                    tone: Tone::Axis,
                });
            }
        }
    }

    if let Some(entry) = entry_price
        && entry >= min_price
        && entry <= max_price
    {
        let row = price_to_row(entry, rows, max_price, total_range);
        let entry_char = if params.strict_ascii { '=' } else { '┄' };
        grid[row].fill(Cell {
            ch: entry_char,
            tone: Tone::Entry,
        });
    }

    for (column, _) in visible.iter().enumerate() {
        let absolute = start_index + column;
        if params.overlays.bbands {
            let bb_char = if params.strict_ascii { ':' } else { '·' };
            if let Some(upper) = series_at(&indicators.bb_upper, absolute) {
                let row = price_to_row(upper, rows, max_price, total_range);
                grid[row][column] = Cell {
                    ch: bb_char,
                    tone: Tone::Bb,
                };
            }
            if let Some(lower) = series_at(&indicators.bb_lower, absolute) {
                let row = price_to_row(lower, rows, max_price, total_range);
                grid[row][column] = Cell {
                    ch: bb_char,
                    tone: Tone::Bb,
                };
            }
        }
        if params.overlays.keltner {
            if let Some(upper) = series_at(&indicators.keltner_upper, absolute) {
                let row = price_to_row(upper, rows, max_price, total_range);
                grid[row][column] = Cell {
                    ch: '^',
                    tone: Tone::Keltner,
                };
            }
            if let Some(lower) = series_at(&indicators.keltner_lower, absolute) {
                let row = price_to_row(lower, rows, max_price, total_range);
                grid[row][column] = Cell {
                    ch: 'v',
                    tone: Tone::Keltner,
                };
            }
        }
        if params.overlays.ichimoku {
            if let Some(kijun) = series_at(&indicators.ichimoku_kijun, absolute) {
                let row = price_to_row(kijun, rows, max_price, total_range);
                grid[row][column] = Cell {
                    ch: '=',
                    tone: Tone::Ichimoku,
                };
            }
            if let Some(tenkan) = series_at(&indicators.ichimoku_tenkan, absolute) {
                let row = price_to_row(tenkan, rows, max_price, total_range);
                grid[row][column] = Cell {
                    ch: '+',
                    tone: Tone::Ichimoku,
                };
            }
        }
        if params.overlays.supertrend
            && let Some(line) = series_at(&indicators.supertrend, absolute)
        {
            let up = params
                .indicators
                .supertrend_dir
                .get(absolute)
                .copied()
                .flatten()
                == Some(SupertrendBias::Up);
            let ch = match (up, params.strict_ascii) {
                (true, true) => '+',
                (true, false) => '▲',
                (false, true) => 'x',
                (false, false) => '▼',
            };
            let row = price_to_row(line, rows, max_price, total_range);
            grid[row][column] = Cell {
                ch,
                tone: Tone::Supertrend,
            };
        }
        if params.overlays.ema50
            && let Some(value) = series_at(&indicators.ema50, absolute)
        {
            let row = price_to_row(value, rows, max_price, total_range);
            grid[row][column] = Cell {
                ch: '~',
                tone: Tone::Ema50,
            };
        }
        if params.overlays.ema20
            && let Some(value) = series_at(&indicators.ema20, absolute)
        {
            let row = price_to_row(value, rows, max_price, total_range);
            grid[row][column] = Cell {
                ch: if params.strict_ascii { '.' } else { '•' },
                tone: Tone::Ema20,
            };
        }
        if params.overlays.vwap
            && let Some(value) = series_at(&indicators.vwap, absolute)
        {
            let row = price_to_row(value, rows, max_price, total_range);
            grid[row][column] = Cell {
                ch: '*',
                tone: Tone::Vwap,
            };
        }
    }

    let bull_body = if params.strict_ascii { '#' } else { '█' };
    let bear_body = if params.strict_ascii { '@' } else { '▓' };
    let doji_char = if params.strict_ascii { '-' } else { '─' };
    let wick_char = if params.strict_ascii { '|' } else { '│' };
    let line_char = if params.strict_ascii { '*' } else { '●' };
    let area_char = if params.strict_ascii { ':' } else { '░' };

    for (column, candle) in visible.iter().enumerate() {
        let is_up = candle.close >= candle.open;
        let tone = if is_up { Tone::Up } else { Tone::Down };
        if matches!(params.mode, ChartMode::Line | ChartMode::Area) {
            let close_row = price_to_row(candle.close, rows, max_price, total_range);
            if matches!(params.mode, ChartMode::Area) {
                for row in grid.iter_mut().skip(close_row + 1) {
                    if row[column].ch == ' ' {
                        row[column] = Cell {
                            ch: area_char,
                            tone,
                        };
                    }
                }
            }
            grid[close_row][column] = Cell {
                ch: line_char,
                tone,
            };
        } else {
            let high_row = price_to_row(candle.high, rows, max_price, total_range);
            let low_row = price_to_row(candle.low, rows, max_price, total_range);
            let open_row = price_to_row(candle.open, rows, max_price, total_range);
            let close_row = price_to_row(candle.close, rows, max_price, total_range);
            let body_top = open_row.min(close_row);
            let body_bottom = open_row.max(close_row);

            for row in &mut grid[high_row..=low_row] {
                row[column] = Cell {
                    ch: wick_char,
                    tone,
                };
            }
            for row in &mut grid[body_top..=body_bottom] {
                let body = if body_top == body_bottom
                    && (candle.close - candle.open).abs() < total_range * 0.008
                {
                    doji_char
                } else if is_up {
                    bull_body
                } else {
                    bear_body
                };
                row[column] = Cell { ch: body, tone };
            }
        }
    }

    if let Some(cursor) = params.cursor_col.filter(|column| *column < visible.len()) {
        let cursor_char = if params.strict_ascii { '|' } else { '┆' };
        for row in &mut grid {
            if row[cursor].ch == ' ' {
                row[cursor] = Cell {
                    ch: cursor_char,
                    tone: Tone::Cursor,
                };
            }
        }
    }

    let label_stride = (rows / 5).max(2);
    let rendered_rows = grid
        .into_iter()
        .enumerate()
        .map(|(index, cells)| {
            let row_price = max_price - (index as f64 / (rows - 1).max(1) as f64) * total_range;
            let show_label = index == 0 || index == rows - 1 || index % label_stride == 0;
            ChartRow {
                price_label: if show_label {
                    format_chart_price(row_price, params.precision)
                } else {
                    String::new()
                },
                cells,
            }
        })
        .collect();

    let volume_glyphs: [char; 5] = if params.strict_ascii {
        ['_', '.', ':', '=', '#']
    } else {
        ['▁', '▂', '▄', '▆', '█']
    };
    let volume_row = visible
        .iter()
        .map(|candle| {
            let ratio = if max_volume > 0.0 {
                candle.volume / max_volume
            } else {
                0.0
            };
            let index =
                floor_index(ratio * volume_glyphs.len() as f64).min(volume_glyphs.len() - 1);
            Cell {
                ch: volume_glyphs[index],
                tone: if candle.close >= candle.open {
                    Tone::Up
                } else {
                    Tone::Down
                },
            }
        })
        .collect();

    let left_time = format_axis_time(visible[0].time);
    let middle_time = format_axis_time(visible[visible.len() / 2].time);
    let right_time = format_axis_time(visible[visible.len() - 1].time);
    let time_axis = format!("{left_time}  ───  {middle_time}  ───  {right_time} UTC");

    RenderedChart {
        rows: rendered_rows,
        volume_row,
        time_axis,
        visible_candles: visible.to_vec(),
        min_price,
        max_price,
        start_index,
    }
}

/// Renders the equity curve as labelled text rows.
///
/// At least two points are required; fewer returns the reference's
/// "Insufficient equity curve points." row. `width` samples the series evenly,
/// `height` rows span the equity range. A zero width or height yields no rows.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::float_cmp
)]
#[allow(clippy::many_single_char_names)] // `x`/`r`/`y` are the reference's names
pub fn render_equity_curve(
    points: &[EquityPoint],
    width: usize,
    height: usize,
    strict_ascii: bool,
) -> Vec<String> {
    if points.len() < 2 {
        return vec!["Insufficient equity curve points.".to_owned()];
    }
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let mut sampled = Vec::with_capacity(width);
    for column in 0..width {
        let index = round_index(
            (column as f64 / width.saturating_sub(1).max(1) as f64) * (points.len() - 1) as f64,
        )
        .min(points.len() - 1);
        sampled.push(points[index].equity);
    }

    let minimum = sampled.iter().copied().fold(f64::INFINITY, f64::min);
    let maximum = sampled.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let raw_range = maximum - minimum;
    let range = if raw_range == 0.0 { 1.0 } else { raw_range };
    let mut grid = vec![vec![' '; width]; height];
    let dot = if strict_ascii { '*' } else { '█' };
    let fill = if strict_ascii { '.' } else { '░' };

    for (column, value) in sampled.iter().enumerate() {
        let row = round_index(((maximum - value) / range) * height.saturating_sub(1).max(1) as f64)
            .min(height - 1);
        grid[row][column] = dot;
        for cell in grid.iter_mut().skip(row + 1) {
            cell[column] = fill;
        }
    }

    grid.iter()
        .enumerate()
        .map(|(row, cells)| {
            let value = maximum - (row as f64 / height.saturating_sub(1).max(1) as f64) * range;
            let label = if row == 0 || row == height - 1 || row == height / 2 {
                format!("${}", super::numfmt::pad_start(&to_fixed(value, 0), 7, ' '))
            } else {
                "        ".to_owned()
            };
            format!("{label} |{}|", cells.iter().collect::<String>())
        })
        .collect()
}

/// Renders the drawdown curve as labelled text rows.
///
/// At least two points are required; fewer returns the reference's
/// "No drawdown series yet." row. Depths are clamped to zero, and a series
/// whose maximum drawdown is below one percent is scaled against one percent.
/// A zero width or height yields no rows.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::float_cmp
)]
#[allow(clippy::many_single_char_names)] // `x`/`r`/`y` are the reference's names
pub fn render_drawdown_curve(
    points: &[DrawdownPoint],
    width: usize,
    height: usize,
    strict_ascii: bool,
) -> Vec<String> {
    if points.len() < 2 {
        return vec!["No drawdown series yet.".to_owned()];
    }
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let mut sampled = Vec::with_capacity(width);
    for column in 0..width {
        let index = round_index(
            (column as f64 / width.saturating_sub(1).max(1) as f64) * (points.len() - 1) as f64,
        )
        .min(points.len() - 1);
        sampled.push(points[index].drawdown_pct.max(0.0));
    }

    let max_drawdown = sampled.iter().copied().fold(1.0_f64, f64::max);
    let mut grid = vec![vec![' '; width]; height];
    let fill = if strict_ascii { 'v' } else { '▓' };
    let flat = if strict_ascii { '-' } else { '─' };
    for (column, value) in sampled.iter().enumerate() {
        let depth = round_index((value / max_drawdown) * height.saturating_sub(1).max(1) as f64);
        for row in &mut grid[..=depth.min(height.saturating_sub(1))] {
            row[column] = if *value > 0.01 { fill } else { flat };
        }
    }

    grid.iter()
        .enumerate()
        .map(|(row, cells)| {
            let value = (row as f64 / height.saturating_sub(1).max(1) as f64) * max_drawdown;
            let label = if row == 0 || row == height - 1 {
                format!(
                    "-{}%",
                    super::numfmt::pad_start(&to_fixed(value, 1), 5, ' ')
                )
            } else {
                "       ".to_owned()
            };
            format!("{label} |{}|", cells.iter().collect::<String>())
        })
        .collect()
}

/// Reads one indicator value by absolute candle index.
fn series_at(series: &[Option<f64>], index: usize) -> Option<f64> {
    series.get(index).copied().flatten()
}

/// Maps a price to a row, top row zero.
#[allow(clippy::float_cmp)] // clamping at the exact bounds is intended
fn price_to_row(price: f64, rows: usize, max_price: f64, total_range: f64) -> usize {
    let normalized = (max_price - price) / total_range;
    round_index(normalized * (rows - 1) as f64).min(rows - 1)
}

/// Formats a bar time as `MM/DD HH:MM` in UTC.
fn format_axis_time(timestamp_ms: i64) -> String {
    match jiff::Timestamp::from_millisecond(timestamp_ms) {
        Ok(timestamp) => {
            let zoned = timestamp.to_zoned(jiff::tz::TimeZone::UTC);
            format!(
                "{:02}/{:02} {:02}:{:02}",
                zoned.month(),
                zoned.day(),
                zoned.hour(),
                zoned.minute()
            )
        }
        Err(_) => "--/-- --:--".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    #![allow(clippy::float_cmp)] // exact hand-computed geometry values

    use super::{
        CHART_SCALES, ChartCandle, ChartIndicators, ChartMode, ChartOverlays, ChartScale,
        ChartStructure, DrawdownPoint, EquityPoint, MarketChartParams, SupertrendBias,
        aggregate_columns, format_chart_price, render_drawdown_curve, render_equity_curve,
        render_market_chart, resample_series, to_heikin_ashi,
    };

    fn candle(open: f64, high: f64, low: f64, close: f64) -> ChartCandle {
        ChartCandle {
            time: 1_767_225_600_000,
            open,
            high,
            low,
            close,
            volume: 10.0,
        }
    }

    fn params<'a>(
        candles: &'a [ChartCandle],
        indicators: &'a ChartIndicators,
    ) -> MarketChartParams<'a> {
        MarketChartParams {
            candles,
            indicators,
            mode: ChartMode::Candle,
            overlays: ChartOverlays::default(),
            strict_ascii: false,
            width_cols: 20,
            height_rows: 10,
            pan_offset: 0,
            bars_per_column: 1,
            precision: 2,
            cursor_col: None,
            entry_price: None,
        }
    }

    /// A candle with an explicit volume, for the aggregation tests.
    fn sized(close: f64, volume: f64) -> ChartCandle {
        ChartCandle {
            volume,
            ..candle(close, close + 1.0, close - 1.0, close)
        }
    }

    #[test]
    fn one_bar_per_column_is_the_identity() {
        let candles = [sized(10.0, 1.0), sized(12.0, 2.0)];
        assert_eq!(aggregate_columns(&candles, 1), candles);
        assert!(aggregate_columns(&[], 5).is_empty());
        assert!(resample_series(&[], 5).is_empty());
        let series = [Some(1.0), None, Some(3.0)];
        assert_eq!(resample_series(&series, 1), series);
    }

    #[test]
    fn a_gap_keeps_bucketing_by_position_and_the_tail_by_what_exists() {
        // Three bars, an hour apart then a four-hour gap: buckets are counted
        // in bars, not in wall clock, so a gap never fabricates a column.
        let mut candles = [sized(10.0, 1.0), sized(11.0, 1.0), sized(12.0, 1.0)];
        candles[1].time += 3_600_000;
        candles[2].time += 4 * 3_600_000;

        let columns = aggregate_columns(&candles, 2);
        assert_eq!(columns.len(), 2);
        assert_eq!(columns[0].close, 11.0);
        assert_eq!(
            columns[1].close, 12.0,
            "the last column is one bar and closes on it"
        );
        assert_eq!(columns[1].open, 12.0);
    }

    #[test]
    fn a_column_takes_its_open_high_low_close_and_summed_volume() {
        let candles = [
            sized(10.0, 1.0),
            sized(12.0, 2.0),
            sized(5.0, 4.0),
            sized(7.0, 8.0),
        ];
        let columns = aggregate_columns(&candles, 2);
        assert_eq!(columns.len(), 2);
        assert_eq!(columns[0].open, 10.0);
        assert_eq!(columns[0].high, 13.0, "the bucket high is its tallest bar");
        assert_eq!(columns[0].low, 9.0, "the bucket low is its lowest bar");
        assert_eq!(columns[0].close, 12.0, "the bucket closes on its last bar");
        assert_eq!(columns[0].volume, 3.0, "volume sums");
        assert_eq!(
            columns[0].time, candles[0].time,
            "a column is stamped with its first bar"
        );
        assert_eq!(columns[1].open, 5.0);
        assert_eq!(columns[1].close, 7.0);
        assert_eq!(columns[1].volume, 12.0);
    }

    #[test]
    fn the_tail_column_is_partial_when_the_length_does_not_divide() {
        let candles: Vec<ChartCandle> = (0..5).map(|i| sized(10.0 + f64::from(i), 1.0)).collect();
        let columns = aggregate_columns(&candles, 2);
        assert_eq!(
            columns.len(),
            3,
            "5 bars at 2 per column is 2 full and 1 partial"
        );
        assert_eq!(columns[2].open, 14.0, "the partial tail keeps its own bars");
        assert_eq!(columns[2].close, 14.0);
    }

    #[test]
    fn one_bar_per_column_changes_nothing() {
        let candles = [sized(10.0, 1.0), sized(11.0, 2.0)];
        assert_eq!(aggregate_columns(&candles, 1), candles);
        assert_eq!(
            aggregate_columns(&candles, 0),
            candles,
            "zero means no scale"
        );
    }

    #[test]
    fn an_indicator_series_keeps_the_last_value_of_each_column() {
        let series = [Some(1.0), Some(2.0), None, Some(4.0), Some(5.0)];
        assert_eq!(
            resample_series(&series, 2),
            vec![Some(2.0), Some(4.0), Some(5.0)],
            "the tail bucket reports the newest value it has"
        );
    }

    #[test]
    fn the_scale_ladder_is_closed_and_saturating() {
        assert_eq!(ChartScale::parse("15").map(ChartScale::bars), Some(15));
        assert_eq!(ChartScale::parse("3"), None, "3 is not on the ladder");
        assert_eq!(ChartScale::parse("0"), None);
        assert_eq!(ChartScale::parse("x"), None);
        assert_eq!(ChartScale::snap(3).bars(), 2);
        assert_eq!(ChartScale::snap(0).bars(), 1);
        assert_eq!(ChartScale::snap(100).bars(), 60);
        assert_eq!(ChartScale::ONE.finer().bars(), 1, "finer than one is one");
        assert_eq!(
            ChartScale::snap(60).wider().bars(),
            60,
            "wider than sixty is sixty"
        );
        assert_eq!(ChartScale::ONE.wider().bars(), 2);
        assert_eq!(ChartScale::snap(5).finer().bars(), 2);
        assert_eq!(ChartScale::snap(5).label(), "×5");
        assert_eq!(CHART_SCALES, [1, 2, 5, 15, 60]);
    }

    #[test]
    fn a_scaled_chart_draws_its_columns_and_stays_inside_the_box() {
        let candles: Vec<ChartCandle> = (0..60).map(|i| sized(100.0 + f64::from(i), 1.0)).collect();
        let indicators = ChartIndicators::default();
        let mut scaled = params(&candles, &indicators);
        scaled.bars_per_column = 5;
        let rendered = render_market_chart(&scaled);
        assert!(!rendered.rows.is_empty());
        assert_eq!(
            rendered.rows.len(),
            scaled.height_rows,
            "the plot keeps the requested row count"
        );
        // 60 bars at 5 per column is 12 columns, which is narrower than the
        // 20-column box, so the plot is 12 cells wide — not the box width.
        let columns = aggregate_columns(&candles, 5).len();
        assert_eq!(columns, 12);
        for row in &rendered.rows {
            assert_eq!(
                row.cells.len(),
                columns.min(scaled.width_cols),
                "a scaled plot is exactly as wide as the columns it draws"
            );
        }
    }

    fn rows_as_text(rendered: &super::RenderedChart) -> Vec<String> {
        rendered
            .rows
            .iter()
            .map(|row| row.cells.iter().map(|cell| cell.ch).collect())
            .collect()
    }

    #[test]
    fn heikin_ashi_uses_prior_ha_prices_for_the_open() {
        let source = [
            candle(10.0, 14.0, 8.0, 12.0),
            candle(12.0, 16.0, 10.0, 14.0),
        ];
        let converted = to_heikin_ashi(&source);
        assert_eq!(converted[0].close, 11.0);
        assert_eq!(converted[0].open, 11.0);
        assert_eq!(converted[0].high, 14.0);
        assert_eq!(converted[0].low, 8.0);
        assert_eq!(converted[1].close, 13.0);
        assert_eq!(converted[1].open, 11.0);
        assert_eq!(converted[1].high, 16.0);
        assert_eq!(converted[1].low, 10.0);
    }

    #[test]
    fn chart_price_labels_cap_precision_like_the_reference() {
        assert_eq!(format_chart_price(63_694.348, 2), "63694.3");
        assert_eq!(format_chart_price(999.125, 2), "999.13");
        assert_eq!(format_chart_price(0.123_456, 9), "0.12346");
        assert_eq!(format_chart_price(f64::NAN, 2), "---");
    }

    #[test]
    fn an_empty_visible_window_renders_the_empty_chart() {
        let indicators = ChartIndicators::default();
        let rendered = render_market_chart(&params(&[], &indicators));
        assert!(rendered.rows.is_empty());
        assert!(rendered.volume_row.is_empty());
        assert_eq!(rendered.min_price, 0.0);
        assert_eq!(rendered.max_price, 0.0);
        assert_eq!(rendered.start_index, 0);
    }

    #[test]
    fn a_short_indicator_series_renders_without_panicking() {
        let source: Vec<ChartCandle> = (0..30)
            .map(|index| {
                let base = 100.0 + f64::from(index);
                candle(base, base + 1.0, base - 1.0, base + 0.5)
            })
            .collect();
        // One value per series while the window covers far more candles: the
        // warmup-truncated case that used to be indexed past its end.
        let short = vec![Some(101.0)];
        let indicators = ChartIndicators {
            ema20: short.clone(),
            ema50: short.clone(),
            vwap: short.clone(),
            bb_upper: short.clone(),
            bb_lower: short,
            ..ChartIndicators::default()
        };
        let mut request = params(&source, &indicators);
        request.width_cols = 60;
        request.height_rows = 18;
        request.pan_offset = 20;
        request.overlays = ChartOverlays {
            ema20: true,
            ema50: true,
            vwap: true,
            bbands: true,
            ..ChartOverlays::default()
        };

        let rendered = render_market_chart(&request);
        assert!(!rendered.rows.is_empty(), "the price rows still draw");
        assert!(
            rendered
                .rows
                .iter()
                .any(|row| row.cells.iter().any(|cell| cell.ch != ' ')),
            "the chart draws glyphs"
        );
    }

    #[test]
    fn candle_rows_draw_wicks_and_bodies() {
        let source = [candle(10.0, 12.0, 8.0, 11.0), candle(11.0, 13.0, 9.0, 10.0)];
        let rendered = render_market_chart(&params(&source, &ChartIndicators::default()));
        let rows = rows_as_text(&rendered);
        assert_eq!(rows.len(), 10);
        assert!(!rendered.rows[0].price_label.is_empty());
        assert_eq!(rendered.rows[1].price_label, "");
        assert!(rows.iter().all(|row| row.chars().count() == 2));
        // The bullish body uses '█' and the bearish body uses '▓';
        // wicks are '│'.
        let text = rows.join("");
        assert!(text.contains('█'), "bullish body missing");
        assert!(text.contains('▓'), "bearish body missing");
        assert!(text.contains('│'), "wick missing");
    }

    #[test]
    fn line_area_cursor_and_entry_share_one_geometry() {
        let source = [candle(10.0, 12.0, 8.0, 11.0), candle(11.0, 13.0, 9.0, 10.0)];
        let indicators = ChartIndicators {
            structure: ChartStructure {
                r1: Some(12.0),
                s1: Some(9.0),
            },
            ..ChartIndicators::default()
        };
        let mut area = params(&source, &indicators);
        area.mode = ChartMode::Area;
        area.strict_ascii = true;
        area.overlays.sr_levels = true;
        area.cursor_col = Some(1);
        let rendered = render_market_chart(&area);
        let rows = rows_as_text(&rendered);
        assert!(rows.iter().any(|row| row.contains(':')));
        assert!(rows.iter().any(|row| row.contains('-')));
        assert!(rows.iter().any(|row| row.contains('|')));
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one table row per reference overlay glyph
    fn every_overlay_draws_its_own_glyph() {
        // Two candles far apart leave the middle rows clear: the overlay under
        // test lands between their wicks, so the candle pass cannot hide it.
        let source = [
            candle(10.0, 10.2, 9.8, 10.0),
            candle(11.0, 11.2, 10.8, 11.0),
        ];
        let indicators = ChartIndicators {
            ema20: vec![Some(10.5), Some(10.5)],
            ema50: vec![Some(10.5), Some(10.5)],
            vwap: vec![Some(10.5), Some(10.5)],
            bb_upper: vec![Some(12.5), Some(12.5)],
            bb_lower: vec![Some(8.5), Some(8.5)],
            keltner_upper: vec![Some(12.2), Some(12.2)],
            keltner_lower: vec![Some(8.2), Some(8.2)],
            supertrend: vec![Some(10.5), Some(10.5)],
            supertrend_dir: vec![Some(SupertrendBias::Up), Some(SupertrendBias::Down)],
            ichimoku_tenkan: vec![Some(10.7), Some(10.7)],
            ichimoku_kijun: vec![Some(10.3), Some(10.3)],
            ..ChartIndicators::default()
        };
        let cases: [(ChartOverlays, char); 10] = [
            (
                ChartOverlays {
                    ema20: true,
                    ..ChartOverlays::default()
                },
                '.',
            ),
            (
                ChartOverlays {
                    ema50: true,
                    ..ChartOverlays::default()
                },
                '~',
            ),
            (
                ChartOverlays {
                    vwap: true,
                    ..ChartOverlays::default()
                },
                '*',
            ),
            (
                ChartOverlays {
                    bbands: true,
                    ..ChartOverlays::default()
                },
                ':',
            ),
            (
                ChartOverlays {
                    keltner: true,
                    ..ChartOverlays::default()
                },
                '^',
            ),
            (
                ChartOverlays {
                    keltner: true,
                    ..ChartOverlays::default()
                },
                'v',
            ),
            (
                ChartOverlays {
                    ichimoku: true,
                    ..ChartOverlays::default()
                },
                '=',
            ),
            (
                ChartOverlays {
                    ichimoku: true,
                    ..ChartOverlays::default()
                },
                '+',
            ),
            (
                ChartOverlays {
                    supertrend: true,
                    ..ChartOverlays::default()
                },
                '+',
            ),
            (
                ChartOverlays {
                    supertrend: true,
                    ..ChartOverlays::default()
                },
                'x',
            ),
        ];
        for (overlays, expected) in cases {
            let mut request = params(&source, &indicators);
            request.overlays = overlays;
            request.strict_ascii = true;
            let rendered = render_market_chart(&request);
            let glyphs: String = rows_as_text(&rendered).join("");
            assert!(
                glyphs.contains(expected),
                "missing overlay glyph {expected:?} in {glyphs:?}"
            );
        }
    }

    #[test]
    fn equity_and_drawdown_curves_short_series_fall_back() {
        assert_eq!(
            render_equity_curve(
                &[EquityPoint {
                    equity: 1.0,
                    drawdown_pct: 0.0
                }],
                4,
                2,
                false
            ),
            vec!["Insufficient equity curve points.".to_owned()]
        );
        assert_eq!(
            render_drawdown_curve(&[DrawdownPoint { drawdown_pct: 0.0 }], 4, 2, false),
            vec!["No drawdown series yet.".to_owned()]
        );
    }
}
