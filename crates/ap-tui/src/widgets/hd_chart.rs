//! High-resolution Unicode Braille (`2×4`) and half-block (`1×2`) charts.
//!
//! These widgets power the institutional visual layer in Markets and Research
//! while leaving [`super::chart`] untouched for `render/` fixture parity.
//! Every function here is pure: no clocks, no I/O, no panics, and full
//! `NO_COLOR` compatibility via [`ResolvedTheme`].

#![allow(clippy::module_name_repetitions)]
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use ap_strategy::IndicatorSnapshot;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::chart::{ChartCandle, format_chart_price, to_heikin_ashi};
use super::elide;
use crate::state::{ChartStyle, OverlayPreset};
use crate::theme::{ColorRole, ResolvedTheme};

/// Unicode Braille base codepoint (`U+2800`, blank pattern).
const BRAILLE_BASE: u32 = 0x2800;

/// Dot bit masks indexed by `[dx][dy]` for a 2×4 Braille cell.
const BRAILLE_BITS: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];

/// Volume ramp from lowest to highest bar.
const VOLUME_RAMP: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// A 2×4 sub-cell Unicode Braille canvas with per-cell priority styling.
#[derive(Debug, Clone)]
pub struct BrailleCanvas {
    width: usize,
    height: usize,
    bits: Vec<u8>,
    styles: Vec<Style>,
    priorities: Vec<u8>,
}

impl BrailleCanvas {
    /// Creates a blank canvas of `width` columns by `height` rows.
    #[must_use]
    pub fn new(width: usize, height: usize) -> Self {
        let len = width.saturating_mul(height);
        Self {
            width,
            height,
            bits: vec![0; len],
            styles: vec![Style::default(); len],
            priorities: vec![0; len],
        }
    }

    /// Width in sub-cell horizontal dots (`width * 2`).
    #[must_use]
    pub const fn dot_width(&self) -> usize {
        self.width.saturating_mul(2)
    }

    /// Height in sub-cell vertical dots (`height * 4`).
    #[must_use]
    pub const fn dot_height(&self) -> usize {
        self.height.saturating_mul(4)
    }

    /// Sets one sub-cell dot at `(px, py)` if in bounds.
    pub fn set_dot(&mut self, px: usize, py: usize, style: Style, priority: u8) {
        let cx = px / 2;
        let cy = py / 4;
        if cx >= self.width || cy >= self.height {
            return;
        }
        let index = cy * self.width + cx;
        let mask = BRAILLE_BITS[px % 2][py % 4];
        self.bits[index] |= mask;
        if priority >= self.priorities[index] {
            self.styles[index] = style;
            self.priorities[index] = priority;
        }
    }

    /// Draws an integer Bresenham line between two dot coordinates.
    pub fn draw_line(
        &mut self,
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
        style: Style,
        priority: u8,
    ) {
        let mut x = x0;
        let mut y = y0;
        let dx = x1.abs_diff(x0);
        let dy = y1.abs_diff(y0);
        let mut err = dx.cast_signed() - dy.cast_signed();
        let max_steps = dx + dy + 1;

        for _ in 0..max_steps {
            self.set_dot(x, y, style, priority);
            if x == x1 && y == y1 {
                break;
            }
            let e2 = err * 2;
            if e2 > -dy.cast_signed() {
                err -= dy.cast_signed();
                if x < x1 {
                    x += 1;
                } else if x > x1 {
                    x = x.saturating_sub(1);
                }
            }
            if e2 < dx.cast_signed() {
                err += dx.cast_signed();
                if y < y1 {
                    y += 1;
                } else if y > y1 {
                    y = y.saturating_sub(1);
                }
            }
        }
    }

    /// Shades dots vertically between `top_py` and `bottom_py` for area fills.
    pub fn fill_vertical(
        &mut self,
        px: usize,
        top_py: usize,
        bottom_py: usize,
        style: Style,
        priority: u8,
    ) {
        let (lo, hi) = if top_py <= bottom_py {
            (top_py, bottom_py)
        } else {
            (bottom_py, top_py)
        };
        let mut py = lo;
        while py <= hi {
            self.set_dot(px, py, style, priority);
            py = py.saturating_add(2);
        }
    }

    /// Draws a horizontal dotted baseline at dot row `py`.
    pub fn draw_dashed_hline(&mut self, py: usize, style: Style, priority: u8) {
        let max_px = self.dot_width();
        let mut px = 0;
        while px < max_px {
            self.set_dot(px, py, style, priority);
            px = px.saturating_add(3);
        }
    }

    /// Vertical highlight column applied when converting to spans.
    pub(crate) fn into_row_spans_with_crosshair(
        self,
        bg: Option<Color>,
        crosshair_col: Option<usize>,
        focus_style: Style,
    ) -> Vec<Vec<Span<'static>>> {
        let mut rows = Vec::with_capacity(self.height);
        for cy in 0..self.height {
            let mut spans = Vec::new();
            let mut run = String::new();
            let mut current_style: Option<Style> = None;

            for cx in 0..self.width {
                let index = cy * self.width + cx;
                let bits = self.bits[index];
                let is_cross = crosshair_col == Some(cx);
                let ch = if bits == 0 {
                    if is_cross { '┆' } else { ' ' }
                } else {
                    char::from_u32(BRAILLE_BASE + u32::from(bits)).unwrap_or(' ')
                };
                let mut cell_style = if bits == 0 {
                    if is_cross {
                        focus_style
                    } else {
                        Style::default()
                    }
                } else if is_cross {
                    self.styles[index].add_modifier(Modifier::REVERSED)
                } else {
                    self.styles[index]
                };
                if let Some(bg_color) = bg {
                    cell_style = cell_style.bg(bg_color);
                }
                if current_style != Some(cell_style) {
                    if let Some(prev) = current_style
                        && !run.is_empty()
                    {
                        spans.push(Span::styled(std::mem::take(&mut run), prev));
                    }
                    current_style = Some(cell_style);
                }
                run.push(ch);
            }
            if let Some(prev) = current_style
                && !run.is_empty()
            {
                spans.push(Span::styled(run, prev));
            }
            rows.push(spans);
        }
        rows
    }

    /// Converts each row of the canvas into run-length-compressed styled spans.
    #[must_use]
    pub fn into_row_spans(self, bg: Option<Color>) -> Vec<Vec<Span<'static>>> {
        self.into_row_spans_with_crosshair(bg, None, Style::default())
    }
}

/// Parameters for [`render_hd_market_chart`].
#[derive(Debug, Clone, Copy)]
pub struct HdChartParams<'a> {
    /// Full candle series, oldest first.
    pub candles: &'a [ChartCandle],
    /// Optional precomputed indicator snapshot aligned to `candles`.
    pub indicators: Option<&'a IndicatorSnapshot>,
    /// Visual chart style.
    pub style: ChartStyle,
    /// Overlay preset to plot over the price series.
    pub overlays: OverlayPreset,
    /// Available inner width in terminal cells.
    pub width: usize,
    /// Available inner height in terminal cells.
    pub height: usize,
    /// Bars panned left from the latest bar.
    pub pan_offset: usize,
    /// Decimal places for axis price labels.
    pub precision: usize,
    /// Optional synchronized crosshair timestamp (Unix ms).
    pub crosshair_time_ms: Option<i64>,
}

/// Finds the candle active at `time_ms` (latest candle with `time <= time_ms`).
#[must_use]
pub fn candle_at_time(candles: &[ChartCandle], time_ms: i64) -> Option<(usize, &ChartCandle)> {
    candles
        .iter()
        .rposition(|candle| candle.time <= time_ms)
        .map(|idx| (idx, &candles[idx]))
}

/// Columns the price axis occupies on the right of the plot.
pub const AXIS_WIDTH: usize = 11;

/// Renders an institutional high-resolution chart with right price axis,
/// last-price badge, optional technical overlays, volume strip, RSI sub-panel,
/// and UTC time axis.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_hd_market_chart(
    params: &HdChartParams<'_>,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    if params.candles.is_empty() || params.width < 26 || params.height < 6 {
        return Vec::new();
    }

    let axis_width = AXIS_WIDTH;
    let plot_width = params.width.saturating_sub(axis_width).max(12);
    let has_rsi = params.height >= 22
        && params
            .indicators
            .is_some_and(|snapshot| snapshot.rsi14.iter().any(Option::is_some));
    let reserved_bottom = 2 + if has_rsi { 4 } else { 0 };
    let plot_rows = params.height.saturating_sub(reserved_bottom).max(4);

    let source_owned;
    let series: &[ChartCandle] = if params.style == ChartStyle::HdHeikinAshi {
        source_owned = to_heikin_ashi(params.candles);
        &source_owned
    } else {
        params.candles
    };

    let end = series.len().saturating_sub(params.pan_offset);
    if end == 0 {
        return Vec::new();
    }
    let start = end.saturating_sub(plot_width);
    let visible = &series[start..end];
    if visible.is_empty() {
        return Vec::new();
    }

    let (min_price, max_price) =
        price_bounds(visible, params.indicators, start, end, params.overlays);
    let price_span = (max_price - min_price).max(1e-9);
    let bg = theme.surface_color();
    let crosshair_col = params
        .crosshair_time_ms
        .and_then(|target_ms| visible.iter().rposition(|candle| candle.time <= target_ms));

    let mut plot_lines: Vec<Vec<Span<'static>>> = match params.style {
        ChartStyle::HdCandle
        | ChartStyle::HdHeikinAshi
        | ChartStyle::PriceMatrix
        | ChartStyle::PriceRibbon => render_halfblock_candles(
            visible,
            params.indicators,
            start,
            params.overlays,
            plot_width,
            plot_rows,
            min_price,
            price_span,
            crosshair_col,
            theme,
        ),
        ChartStyle::BrailleLine | ChartStyle::BrailleArea => render_braille_price(
            visible,
            params.indicators,
            start,
            params.overlays,
            params.style == ChartStyle::BrailleArea,
            plot_width,
            plot_rows,
            min_price,
            price_span,
            crosshair_col,
            theme,
        ),
        ChartStyle::ClassicAscii => Vec::new(),
    };

    if plot_lines.is_empty() {
        return Vec::new();
    }

    let last_candle = &visible[visible.len() - 1];
    let last_up = last_candle.close >= last_candle.open;
    let last_row = map_price_to_row(last_candle.close, min_price, price_span, plot_rows);
    let label_stride = (plot_rows / 5).max(2);
    let surfaces = theme.surfaces();

    let mut out = Vec::with_capacity(params.height);
    for (row_idx, mut spans) in plot_lines.drain(..).enumerate() {
        let axis_label = if row_idx == last_row {
            let formatted = format_chart_price(last_candle.close, params.precision);
            let pill = format!(
                "◄{:>width$}",
                elide(&formatted, axis_width - 2),
                width = axis_width - 2
            );
            let pill_style = if last_up {
                theme.badge_style(surfaces.up_fg, theme.theme().get(ColorRole::Up))
            } else {
                theme.badge_style(surfaces.down_fg, theme.theme().get(ColorRole::Down))
            };
            Span::styled(format!(" {pill}"), pill_style)
        } else if row_idx == 0 || row_idx == plot_rows - 1 || row_idx % label_stride == 0 {
            let ratio = row_idx as f64 / (plot_rows.saturating_sub(1)).max(1) as f64;
            let price = max_price - ratio * price_span;
            let formatted = format_chart_price(price, params.precision);
            let padded = format!(
                "│ {:<width$}",
                elide(&formatted, axis_width - 2),
                width = axis_width - 2
            );
            Span::styled(padded, with_bg(theme.style(ColorRole::Muted), bg))
        } else {
            Span::styled(
                format!("│{}", " ".repeat(axis_width.saturating_sub(1))),
                with_bg(theme.style(ColorRole::Border), bg),
            )
        };
        spans.push(axis_label);
        out.push(Line::from(spans));
    }

    // Color-coded volume strip
    out.push(render_volume_line(
        visible,
        plot_width,
        axis_width,
        crosshair_col,
        theme,
    ));

    // Optional RSI(14) sub-oscillator. The snapshot can be shorter than the
    // candle slice (warmup bars are dropped, a symbol can carry fewer bars),
    // so the window is clamped rather than indexed directly; an empty window
    // draws nothing instead of panicking the whole frame.
    if has_rsi && let Some(snapshot) = params.indicators {
        let window = series_window(&snapshot.rsi14, start, end);
        if !window.is_empty() {
            out.extend(render_rsi_subpanel(window, plot_width, axis_width, theme));
        }
    }

    // UTC time axis
    let axis = format_time_axis(visible, plot_width);
    out.push(Line::from(Span::styled(
        elide(&axis, params.width),
        with_bg(theme.style(ColorRole::Muted), bg),
    )));

    out
}

/// Renders a high-resolution 2×4 Braille equity curve with initial-capital baseline,
/// benchmark overlay, and right-hand dollar axis.
#[must_use]
pub fn render_braille_equity_curve(
    equities: &[f64],
    benchmarks: &[f64],
    initial_capital: f64,
    width: usize,
    height: usize,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    if equities.len() < 2 || width < 22 || height < 3 {
        return Vec::new();
    }
    let axis_width = AXIS_WIDTH;
    let plot_width = width.saturating_sub(axis_width).max(10);
    let bg = theme.surface_color();

    let mut min_val = initial_capital;
    let mut max_val = initial_capital;
    for &val in equities {
        if val.is_finite() {
            min_val = min_val.min(val);
            max_val = max_val.max(val);
        }
    }
    for &val in benchmarks {
        if val.is_finite() {
            min_val = min_val.min(val);
            max_val = max_val.max(val);
        }
    }
    let raw_span = (max_val - min_val).max(1.0);
    min_val -= raw_span * 0.05;
    max_val += raw_span * 0.05;
    let span = (max_val - min_val).max(1.0);

    let mut canvas = BrailleCanvas::new(plot_width, height);
    let dot_w = canvas.dot_width();
    let dot_h = canvas.dot_height();

    let to_dot_y = |value: f64| -> usize {
        let norm = (value - min_val) / span;
        unit_to_inverted_index(norm, dot_h.saturating_sub(1))
    };

    // Baseline at initial capital
    let base_y = to_dot_y(initial_capital);
    canvas.draw_dashed_hline(base_y, theme.style(ColorRole::Border), 1);

    // Benchmark curve (muted dotted/thin line)
    if benchmarks.len() == equities.len() {
        let mut prev: Option<(usize, usize)> = None;
        for px in 0..dot_w {
            let idx = (px * (benchmarks.len() - 1)) / dot_w.saturating_sub(1).max(1);
            let py = to_dot_y(benchmarks[idx]);
            if let Some((x0, y0)) = prev {
                canvas.draw_line(x0, y0, px, py, theme.style(ColorRole::Muted), 2);
            }
            prev = Some((px, py));
        }
    }

    // Primary equity curve
    let final_eq = equities[equities.len() - 1];
    let up = final_eq >= initial_capital;
    let eq_role = if up { ColorRole::Up } else { ColorRole::Down };
    let eq_style = theme.style(eq_role).add_modifier(Modifier::BOLD);
    let fill_style = theme.style(eq_role);
    let mut prev: Option<(usize, usize)> = None;
    for px in 0..dot_w {
        let idx = (px * (equities.len() - 1)) / dot_w.saturating_sub(1).max(1);
        let py = to_dot_y(equities[idx]);
        if px % 2 == 0 {
            canvas.fill_vertical(px, py, base_y, fill_style, 2);
        }
        if let Some((x0, y0)) = prev {
            canvas.draw_line(x0, y0, px, py, eq_style, 4);
        }
        prev = Some((px, py));
    }

    attach_equity_axis(
        canvas.into_row_spans(bg),
        height,
        axis_width,
        to_dot_y(final_eq) / 4,
        final_eq,
        min_val,
        max_val,
        up,
        theme,
    )
}

#[allow(clippy::too_many_arguments)]
fn attach_equity_axis(
    rows: Vec<Vec<Span<'static>>>,
    height: usize,
    axis_width: usize,
    final_row: usize,
    final_eq: f64,
    min_val: f64,
    max_val: f64,
    up: bool,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let bg = theme.surface_color();
    let surfaces = theme.surfaces();
    let mut out = Vec::with_capacity(height);
    for (row_idx, mut spans) in rows.into_iter().enumerate() {
        let axis_span = if row_idx == final_row {
            let text = compact_dollar(final_eq);
            let pill = format!(
                "◄{:<width$}",
                elide(&text, axis_width - 2),
                width = axis_width - 2
            );
            let badge = if up {
                theme.badge_style(surfaces.up_fg, theme.theme().get(ColorRole::Up))
            } else {
                theme.badge_style(surfaces.down_fg, theme.theme().get(ColorRole::Down))
            };
            Span::styled(format!(" {pill}"), badge)
        } else if row_idx == 0 || row_idx == height - 1 {
            let val = if row_idx == 0 { max_val } else { min_val };
            let text = compact_dollar(val);
            Span::styled(
                format!(
                    "│ {:<width$}",
                    elide(&text, axis_width - 2),
                    width = axis_width - 2
                ),
                with_bg(theme.style(ColorRole::Muted), bg),
            )
        } else {
            Span::styled(
                format!("│{}", " ".repeat(axis_width.saturating_sub(1))),
                with_bg(theme.style(ColorRole::Border), bg),
            )
        };
        spans.push(axis_span);
        out.push(Line::from(spans));
    }
    out
}

/// Renders a high-resolution 2×4 Braille underwater drawdown area chart.
#[must_use]
pub fn render_braille_drawdown_curve(
    drawdowns: &[f64],
    width: usize,
    height: usize,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    if drawdowns.len() < 2 || width < 22 || height < 2 {
        return Vec::new();
    }
    let axis_width = AXIS_WIDTH;
    let plot_width = width.saturating_sub(axis_width).max(10);
    let bg = theme.surface_color();

    let max_dd = drawdowns
        .iter()
        .copied()
        .filter(|val| val.is_finite())
        .fold(0.0_f64, |acc, val| acc.max(val.abs()))
        .max(0.5);

    let mut canvas = BrailleCanvas::new(plot_width, height);
    let dot_w = canvas.dot_width();
    let dot_h = canvas.dot_height();
    let dd_style = theme.style(ColorRole::Down);

    canvas.draw_dashed_hline(0, theme.style(ColorRole::Border), 1);

    let mut prev: Option<(usize, usize)> = None;
    for px in 0..dot_w {
        let idx = (px * (drawdowns.len() - 1)) / dot_w.saturating_sub(1).max(1);
        let mag = drawdowns[idx].abs().clamp(0.0, max_dd);
        let norm = mag / max_dd;
        let py = unit_to_index(norm, dot_h.saturating_sub(1));
        canvas.fill_vertical(px, 0, py, dd_style, 2);
        if let Some((x0, y0)) = prev {
            canvas.draw_line(x0, y0, px, py, dd_style.add_modifier(Modifier::BOLD), 3);
        }
        prev = Some((px, py));
    }

    let rows = canvas.into_row_spans(bg);
    let mut out = Vec::with_capacity(height);
    for (row_idx, mut spans) in rows.into_iter().enumerate() {
        let axis_span = if row_idx == 0 {
            Span::styled(
                format!("│ {:<width$}", "0.0%", width = axis_width - 2),
                with_bg(theme.style(ColorRole::Muted), bg),
            )
        } else if row_idx == height - 1 {
            let label = format!("-{max_dd:.2}%");
            Span::styled(
                format!(
                    "│ {:<width$}",
                    elide(&label, axis_width - 2),
                    width = axis_width - 2
                ),
                with_bg(theme.style(ColorRole::Down), bg),
            )
        } else {
            Span::styled(
                format!("│{}", " ".repeat(axis_width.saturating_sub(1))),
                with_bg(theme.style(ColorRole::Border), bg),
            )
        };
        spans.push(axis_span);
        out.push(Line::from(spans));
    }
    out
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_halfblock_candles(
    visible: &[ChartCandle],
    indicators: Option<&IndicatorSnapshot>,
    start_idx: usize,
    overlays: OverlayPreset,
    plot_width: usize,
    plot_rows: usize,
    min_price: f64,
    price_span: f64,
    crosshair_col: Option<usize>,
    theme: &ResolvedTheme,
) -> Vec<Vec<Span<'static>>> {
    let sub_rows = plot_rows * 2;
    let max_sub = sub_rows.saturating_sub(1);
    let map_price_sub =
        |price: f64| -> usize { unit_to_inverted_index((price - min_price) / price_span, max_sub) };

    let bg = theme.surface_color();
    let up_style = with_bg(theme.style(ColorRole::Up), bg);
    let down_style = with_bg(theme.style(ColorRole::Down), bg);
    let grid_style = with_bg(theme.style(ColorRole::Border), bg);
    let ema20_style = with_bg(theme.info_style(), bg);
    let ema50_style = with_bg(theme.style(ColorRole::Warn), bg);
    let vwap_style = with_bg(theme.bright_style(), bg);
    let bb_style = with_bg(theme.style(ColorRole::Muted), bg);

    let label_stride = (plot_rows / 5).max(2);
    let pad_left = plot_width.saturating_sub(visible.len());

    let mut grid = vec![vec![(' ', Style::default()); plot_width]; plot_rows];
    for (row_idx, row_cells) in grid.iter_mut().enumerate() {
        if row_idx == 0 || row_idx == plot_rows - 1 || row_idx % label_stride == 0 {
            for (col_idx, cell) in row_cells.iter_mut().enumerate() {
                if col_idx % 2 == 0 {
                    *cell = ('┄', grid_style);
                }
            }
        }
    }

    // Paint technical overlays behind candlesticks
    if let Some(snapshot) = indicators {
        let show_ema = matches!(overlays, OverlayPreset::TrendEma | OverlayPreset::FullSuite);
        let show_bands = matches!(
            overlays,
            OverlayPreset::BandsVwap | OverlayPreset::FullSuite
        );

        for col in 0..visible.len() {
            let x = pad_left + col;
            let abs_idx = start_idx + col;
            if show_bands {
                if let Some(Some(upper)) = snapshot.bb_upper.get(abs_idx) {
                    let row = map_price_sub(*upper) / 2;
                    if row < plot_rows {
                        grid[row][x] = ('·', bb_style);
                    }
                }
                if let Some(Some(lower)) = snapshot.bb_lower.get(abs_idx) {
                    let row = map_price_sub(*lower) / 2;
                    if row < plot_rows {
                        grid[row][x] = ('·', bb_style);
                    }
                }
                if let Some(Some(vwap)) = snapshot.vwap.get(abs_idx) {
                    let row = map_price_sub(*vwap) / 2;
                    if row < plot_rows {
                        grid[row][x] = ('─', vwap_style);
                    }
                }
            }
            if show_ema {
                if let Some(Some(ema50)) = snapshot.ema50.get(abs_idx) {
                    let row = map_price_sub(*ema50) / 2;
                    if row < plot_rows {
                        grid[row][x] = ('─', ema50_style);
                    }
                }
                if let Some(Some(ema20)) = snapshot.ema20.get(abs_idx) {
                    let row = map_price_sub(*ema20) / 2;
                    if row < plot_rows {
                        grid[row][x] = ('─', ema20_style);
                    }
                }
            }
        }
    }

    // Paint half-block candlesticks
    for (col, candle) in visible.iter().enumerate() {
        let x = pad_left + col;
        let style = if candle.close >= candle.open {
            up_style
        } else {
            down_style
        };
        let high_sub = map_price_sub(candle.high);
        let low_sub = map_price_sub(candle.low);
        let open_sub = map_price_sub(candle.open);
        let close_sub = map_price_sub(candle.close);
        let body_top = open_sub.min(close_sub);
        let body_bot = open_sub.max(close_sub);

        let top_row = high_sub / 2;
        let bot_row = (low_sub / 2).min(plot_rows.saturating_sub(1));

        for (row, row_cells) in grid.iter_mut().enumerate().take(bot_row + 1).skip(top_row) {
            let s_top = row * 2;
            let s_bot = s_top + 1;
            let top_body = s_top >= body_top && s_top <= body_bot;
            let bot_body = s_bot >= body_top && s_bot <= body_bot;
            let top_wick = s_top >= high_sub && s_top <= low_sub;
            let bot_wick = s_bot >= high_sub && s_bot <= low_sub;

            let glyph = match (top_body, bot_body, top_wick, bot_wick) {
                (true, true, _, _) => '█',
                (true, false, _, false) => '▀',
                (false, true, false, _) => '▄',
                (true, false, _, true) | (false, true, true, _) => {
                    if body_top == body_bot {
                        '┼'
                    } else if top_body {
                        '▀'
                    } else {
                        '▄'
                    }
                }
                (false, false, true, true) => '│',
                (false, false, true, false) => '╵',
                (false, false, false, true) => '╷',
                _ => continue,
            };
            row_cells[x] = (glyph, style);
        }
    }

    if let Some(col) = crosshair_col {
        let x = pad_left + col;
        if x < plot_width {
            let cross_style = with_bg(theme.style(ColorRole::Focus), bg);
            for row_cells in &mut grid {
                let (glyph, style) = &mut row_cells[x];
                if *glyph == ' ' || *glyph == '┄' {
                    *glyph = '┆';
                    *style = cross_style;
                } else {
                    *style = style.add_modifier(Modifier::REVERSED);
                }
            }
        }
    }

    compress_grid(&grid, bg)
}

#[allow(clippy::too_many_arguments)]
fn render_braille_price(
    visible: &[ChartCandle],
    indicators: Option<&IndicatorSnapshot>,
    start_idx: usize,
    overlays: OverlayPreset,
    fill_area: bool,
    plot_width: usize,
    plot_rows: usize,
    min_price: f64,
    price_span: f64,
    crosshair_col: Option<usize>,
    theme: &ResolvedTheme,
) -> Vec<Vec<Span<'static>>> {
    let mut canvas = BrailleCanvas::new(plot_width, plot_rows);
    let dot_w = canvas.dot_width();
    let dot_h = canvas.dot_height();
    let max_dot_y = dot_h.saturating_sub(1);
    let pad_dots = dot_w.saturating_sub(visible.len() * 2);

    let price_to_dot = |price: f64| -> usize {
        unit_to_inverted_index((price - min_price) / price_span, max_dot_y)
    };

    // Subtle gridlines
    let label_stride = (plot_rows / 5).max(2);
    for row_idx in 0..plot_rows {
        if row_idx == 0 || row_idx == plot_rows - 1 || row_idx % label_stride == 0 {
            canvas.draw_dashed_hline(row_idx * 4 + 2, theme.style(ColorRole::Border), 1);
        }
    }

    // Overlays
    if let Some(snapshot) = indicators {
        let show_ema = matches!(overlays, OverlayPreset::TrendEma | OverlayPreset::FullSuite);
        let show_bands = matches!(
            overlays,
            OverlayPreset::BandsVwap | OverlayPreset::FullSuite
        );
        // Each overlay is clamped to its own series length: a warmup-truncated
        // or shorter series must never be indexed past its end (audit P0-9).
        let window_end = start_idx.saturating_add(visible.len());
        if show_bands {
            plot_optional_series(
                &mut canvas,
                series_window(&snapshot.bb_upper, start_idx, window_end),
                pad_dots,
                &price_to_dot,
                theme.style(ColorRole::Muted),
                2,
            );
            plot_optional_series(
                &mut canvas,
                series_window(&snapshot.bb_lower, start_idx, window_end),
                pad_dots,
                &price_to_dot,
                theme.style(ColorRole::Muted),
                2,
            );
            plot_optional_series(
                &mut canvas,
                series_window(&snapshot.vwap, start_idx, window_end),
                pad_dots,
                &price_to_dot,
                theme.bright_style(),
                3,
            );
        }
        if show_ema {
            plot_optional_series(
                &mut canvas,
                series_window(&snapshot.ema50, start_idx, window_end),
                pad_dots,
                &price_to_dot,
                theme.style(ColorRole::Warn),
                3,
            );
            plot_optional_series(
                &mut canvas,
                series_window(&snapshot.ema20, start_idx, window_end),
                pad_dots,
                &price_to_dot,
                theme.info_style(),
                4,
            );
        }
    }

    let first_close = visible[0].close;
    let last_close = visible[visible.len() - 1].close;
    let role = if last_close >= first_close {
        ColorRole::Up
    } else {
        ColorRole::Down
    };
    let line_style = theme.style(role).add_modifier(Modifier::BOLD);
    let area_style = theme.style(role);

    let mut prev: Option<(usize, usize)> = None;
    for (col, candle) in visible.iter().enumerate() {
        let px = pad_dots + col * 2 + 1;
        let py = price_to_dot(candle.close);
        if fill_area {
            canvas.fill_vertical(px, py, max_dot_y, area_style, 2);
        }
        if let Some((x0, y0)) = prev {
            canvas.draw_line(x0, y0, px, py, line_style, 5);
        }
        prev = Some((px, py));
    }

    let cross_x = crosshair_col.map(|col| (pad_dots / 2) + col);
    canvas.into_row_spans_with_crosshair(
        theme.surface_color(),
        cross_x,
        theme.style(ColorRole::Focus),
    )
}

fn plot_optional_series<F>(
    canvas: &mut BrailleCanvas,
    series: &[Option<f64>],
    pad_dots: usize,
    map_y: &F,
    style: Style,
    priority: u8,
) where
    F: Fn(f64) -> usize,
{
    let mut prev: Option<(usize, usize)> = None;
    for (col, point) in series.iter().enumerate() {
        let Some(val) = point.filter(|v| v.is_finite()) else {
            prev = None;
            continue;
        };
        let px = pad_dots + col * 2 + 1;
        let py = map_y(val);
        if let Some((x0, y0)) = prev {
            canvas.draw_line(x0, y0, px, py, style, priority);
        }
        prev = Some((px, py));
    }
}

fn render_volume_line(
    visible: &[ChartCandle],
    plot_width: usize,
    axis_width: usize,
    crosshair_col: Option<usize>,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let max_vol = visible
        .iter()
        .map(|candle| candle.volume)
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(0.0_f64, f64::max);
    let bg = theme.surface_color();
    let pad_left = plot_width.saturating_sub(visible.len());
    let mut spans = Vec::new();
    if pad_left > 0 {
        spans.push(Span::styled(
            " ".repeat(pad_left),
            with_bg(Style::default(), bg),
        ));
    }
    let up_style = with_bg(theme.style(ColorRole::Up), bg);
    let down_style = with_bg(theme.style(ColorRole::Down), bg);

    let mut run = String::new();
    let mut current_style: Option<Style> = None;
    for (col_idx, candle) in visible.iter().enumerate() {
        let ratio = if max_vol > 0.0 {
            (candle.volume / max_vol).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let idx = unit_to_index(ratio, VOLUME_RAMP.len().saturating_sub(1));
        let glyph = VOLUME_RAMP[idx];
        let is_up = candle.close >= candle.open;
        let mut cell_style = if is_up { up_style } else { down_style };
        if crosshair_col == Some(col_idx) {
            cell_style = cell_style.add_modifier(Modifier::REVERSED);
        }
        if current_style != Some(cell_style) {
            if let Some(prev_style) = current_style
                && !run.is_empty()
            {
                spans.push(Span::styled(std::mem::take(&mut run), prev_style));
            }
            current_style = Some(cell_style);
        }
        run.push(glyph);
    }
    if let Some(prev_style) = current_style
        && !run.is_empty()
    {
        spans.push(Span::styled(run, prev_style));
    }
    spans.push(Span::styled(
        format!("│ {:<width$}", "VOL", width = axis_width.saturating_sub(2)),
        with_bg(theme.style(ColorRole::Muted), bg),
    ));
    Line::from(spans)
}

fn render_rsi_subpanel(
    rsi_slice: &[Option<f64>],
    plot_width: usize,
    axis_width: usize,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let bg = theme.surface_color();
    let mut out = Vec::with_capacity(4);
    let sep = format!(
        "{}┼─ {:<w$}",
        "─".repeat(plot_width),
        "RSI(14)",
        w = axis_width.saturating_sub(3)
    );
    out.push(Line::from(Span::styled(
        sep,
        with_bg(theme.style(ColorRole::Border), bg),
    )));

    let sub_h = 3_usize;
    let mut canvas = BrailleCanvas::new(plot_width, sub_h);
    let dot_w = canvas.dot_width();
    let dot_h = canvas.dot_height();
    let max_y = dot_h.saturating_sub(1);
    let pad_dots = dot_w.saturating_sub(rsi_slice.len() * 2);

    let map_rsi =
        |val: f64| -> usize { unit_to_inverted_index(val.clamp(0.0, 100.0) / 100.0, max_y) };
    canvas.draw_dashed_hline(map_rsi(70.0), theme.style(ColorRole::Border), 1);
    canvas.draw_dashed_hline(map_rsi(30.0), theme.style(ColorRole::Border), 1);

    let mut latest_rsi = None;
    let mut prev: Option<(usize, usize)> = None;
    for (col, point) in rsi_slice.iter().enumerate() {
        let Some(val) = point.filter(|v| v.is_finite()) else {
            prev = None;
            continue;
        };
        latest_rsi = Some(val);
        let px = pad_dots + col * 2 + 1;
        let py = map_rsi(val);
        let role = if val >= 70.0 {
            ColorRole::Down
        } else if val <= 30.0 {
            ColorRole::Up
        } else {
            ColorRole::Accent
        };
        let style = theme.style(role);
        if let Some((x0, y0)) = prev {
            canvas.draw_line(x0, y0, px, py, style, 3);
        }
        prev = Some((px, py));
    }

    let rsi_text = latest_rsi.map_or_else(|| "--".to_owned(), |v| format!("{v:.1}"));
    for (row_idx, mut spans) in canvas.into_row_spans(bg).into_iter().enumerate() {
        let label = match row_idx {
            0 => "70".to_owned(),
            1 => rsi_text.clone(),
            _ => "30".to_owned(),
        };
        let style = if row_idx == 1 {
            theme.info_style()
        } else {
            theme.style(ColorRole::Muted)
        };
        spans.push(Span::styled(
            format!(
                "│ {:<w$}",
                elide(&label, axis_width.saturating_sub(2)),
                w = axis_width.saturating_sub(2)
            ),
            with_bg(style, bg),
        ));
        out.push(Line::from(spans));
    }
    out
}

/// Returns the `[start, end)` window of one indicator series, clamped to the
/// series' real length.
///
/// A snapshot can be shorter than the candle slice it decorates: indicators
/// warm up, a symbol can carry fewer bars, and the visible window is carved out
/// of the candle slice. Clamping both ends keeps the chart from indexing past
/// the series (audit P0-9); an empty result means "draw nothing".
fn series_window<T>(series: &[T], start: usize, end: usize) -> &[T] {
    let end = end.min(series.len());
    let start = start.min(end);
    series.get(start..end).unwrap_or(&[])
}

fn price_bounds(
    visible: &[ChartCandle],
    indicators: Option<&IndicatorSnapshot>,
    start_idx: usize,
    end_idx: usize,
    overlays: OverlayPreset,
) -> (f64, f64) {
    let mut min_p = f64::INFINITY;
    let mut max_p = f64::NEG_INFINITY;
    for candle in visible {
        if candle.low.is_finite() {
            min_p = min_p.min(candle.low);
        }
        if candle.high.is_finite() {
            max_p = max_p.max(candle.high);
        }
    }
    if let Some(snapshot) = indicators {
        let include_ema = matches!(overlays, OverlayPreset::TrendEma | OverlayPreset::FullSuite);
        let include_bands = matches!(
            overlays,
            OverlayPreset::BandsVwap | OverlayPreset::FullSuite
        );
        if include_ema {
            for val in series_window(&snapshot.ema20, start_idx, end_idx)
                .iter()
                .chain(series_window(&snapshot.ema50, start_idx, end_idx).iter())
                .flatten()
            {
                if val.is_finite() {
                    min_p = min_p.min(*val);
                    max_p = max_p.max(*val);
                }
            }
        }
        if include_bands {
            for val in series_window(&snapshot.bb_upper, start_idx, end_idx)
                .iter()
                .chain(series_window(&snapshot.bb_lower, start_idx, end_idx).iter())
                .chain(series_window(&snapshot.vwap, start_idx, end_idx).iter())
                .flatten()
            {
                if val.is_finite() {
                    min_p = min_p.min(*val);
                    max_p = max_p.max(*val);
                }
            }
        }
    }
    if !min_p.is_finite() || !max_p.is_finite() {
        return (0.0, 1.0);
    }
    let span = (max_p - min_p).max(1e-6);
    (min_p - span * 0.04, max_p + span * 0.04)
}

/// Clamps a unit fraction `[0.0, 1.0]` and maps it to `[0, max_idx]`.
#[allow(clippy::cast_sign_loss)]
fn unit_to_index(unit: f64, max_idx: usize) -> usize {
    let clamped = if unit.is_finite() {
        unit.clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((clamped * max_idx as f64).round().max(0.0) as usize).min(max_idx)
}

fn unit_to_inverted_index(unit: f64, max_idx: usize) -> usize {
    max_idx.saturating_sub(unit_to_index(unit, max_idx))
}

fn map_price_to_row(price: f64, min_price: f64, price_span: f64, plot_rows: usize) -> usize {
    unit_to_inverted_index(
        (price - min_price) / price_span,
        plot_rows.saturating_sub(1),
    )
}

fn compress_grid(grid: &[Vec<(char, Style)>], bg: Option<Color>) -> Vec<Vec<Span<'static>>> {
    let mut rows = Vec::with_capacity(grid.len());
    for row in grid {
        let mut spans = Vec::new();
        let mut run = String::new();
        let mut current: Option<Style> = None;
        for &(ch, raw_style) in row {
            let style = if ch == ' ' {
                with_bg(Style::default(), bg)
            } else {
                raw_style
            };
            if current != Some(style) {
                if let Some(prev) = current
                    && !run.is_empty()
                {
                    spans.push(Span::styled(std::mem::take(&mut run), prev));
                }
                current = Some(style);
            }
            run.push(ch);
        }
        if let Some(prev) = current
            && !run.is_empty()
        {
            spans.push(Span::styled(run, prev));
        }
        rows.push(spans);
    }
    rows
}

fn with_bg(style: Style, bg: Option<Color>) -> Style {
    match bg {
        Some(color) => style.bg(color),
        None => style,
    }
}

fn format_time_axis(visible: &[ChartCandle], plot_width: usize) -> String {
    let left = format_short_utc(visible[0].time);
    let right = format_short_utc(visible[visible.len() - 1].time);
    if plot_width < left.len() + right.len() + 6 {
        return format!("{left} → {right}");
    }
    let mid = format_short_utc(visible[visible.len() / 2].time);
    let total = left.len() + mid.len() + right.len();
    if plot_width >= total + 8 {
        let gap1 = (plot_width - total) / 2;
        let gap2 = plot_width - total - gap1;
        format!(
            "{left}{}{mid}{}{right} UTC",
            " ".repeat(gap1),
            " ".repeat(gap2)
        )
    } else {
        let gap = plot_width.saturating_sub(left.len() + right.len());
        format!("{left}{}{right} UTC", " ".repeat(gap))
    }
}

fn format_short_utc(millis: i64) -> String {
    let Ok(ts) = Timestamp::from_millisecond(millis) else {
        return "--/-- --:--".to_owned();
    };
    let zoned = ts.to_zoned(TimeZone::UTC);
    format!(
        "{:02}/{:02} {:02}:{:02}",
        zoned.month(),
        zoned.day(),
        zoned.hour(),
        zoned.minute()
    )
}

fn compact_dollar(value: f64) -> String {
    if !value.is_finite() {
        return "n/a".to_owned();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let abs = value.abs();
    if abs >= 1_000_000.0 {
        format!("{sign}${:.2}M", abs / 1_000_000.0)
    } else if abs >= 10_000.0 {
        format!("{sign}${:.1}k", abs / 1_000.0)
    } else {
        format!("{sign}${abs:.0}")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::theme::{ColorCapability, ResolveOptions, Theme, ThemeName, resolve};

    fn test_theme() -> ResolvedTheme {
        resolve(
            Theme::builtin(ThemeName::Obsidian),
            ResolveOptions::new(false, ColorCapability::TrueColor),
        )
    }

    fn sample_candles(count: usize) -> Vec<ChartCandle> {
        (0..count)
            .map(|i| {
                let base = 100.0 + (i as f64) * 0.4 + ((i % 7) as f64 - 3.0) * 0.8;
                ChartCandle {
                    time: 1_767_225_600_000 + i64::try_from(i).unwrap_or(0) * 3_600_000,
                    open: base - 0.3,
                    high: base + 1.1,
                    low: base - 1.1,
                    close: base + 0.4,
                    volume: 100.0 + (i as f64) * 5.0,
                }
            })
            .collect()
    }

    #[test]
    fn braille_canvas_draws_and_compresses_spans() {
        let mut canvas = BrailleCanvas::new(10, 4);
        canvas.draw_line(0, 15, 19, 0, Style::default(), 2);
        let rows = canvas.into_row_spans(None);
        assert_eq!(rows.len(), 4);
        let text: String = rows
            .iter()
            .flat_map(|r| r.iter().map(|s| s.content.as_ref()))
            .collect();
        assert!(text.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)));
    }

    #[test]
    fn hd_market_chart_renders_all_modes_and_handles_tiny_bounds() {
        let candles = sample_candles(60);
        let theme = test_theme();
        for style in [
            ChartStyle::HdCandle,
            ChartStyle::HdHeikinAshi,
            ChartStyle::BrailleLine,
            ChartStyle::BrailleArea,
        ] {
            let lines = render_hd_market_chart(
                &HdChartParams {
                    candles: &candles,
                    indicators: None,
                    style,
                    overlays: OverlayPreset::TrendEma,
                    width: 80,
                    height: 24,
                    pan_offset: 0,
                    precision: 2,
                    crosshair_time_ms: Some(candles[30].time),
                },
                &theme,
            );
            assert!(!lines.is_empty(), "{style:?} should render rows");
            let joined: String = lines
                .iter()
                .map(|l| {
                    l.spans
                        .iter()
                        .map(|s| s.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(joined.contains("VOL"), "volume row missing for {style:?}");
            assert!(joined.contains("UTC"), "time axis missing for {style:?}");
        }

        // Tiny degenerate sizes never panic and return empty cleanly.
        assert!(
            render_hd_market_chart(
                &HdChartParams {
                    candles: &candles,
                    indicators: None,
                    style: ChartStyle::HdCandle,
                    overlays: OverlayPreset::Clean,
                    width: 10,
                    height: 4,
                    pan_offset: 0,
                    precision: 2,
                    crosshair_time_ms: None,
                },
                &theme,
            )
            .is_empty()
        );
    }

    /// A snapshot whose series stop after `len` bars: indicators warm up, so
    /// their series are shorter than the candle history they decorate.
    fn short_snapshot(len: usize) -> IndicatorSnapshot {
        let series = |value: f64| vec![Some(value); len];
        IndicatorSnapshot {
            ema20: series(100.5),
            ema50: series(99.5),
            rsi14: series(55.0),
            macd_line: Vec::new(),
            macd_signal: Vec::new(),
            macd_hist: Vec::new(),
            bb_upper: series(102.0),
            bb_middle: series(100.0),
            bb_lower: series(98.0),
            atr14: Vec::new(),
            adx14: Vec::new(),
            vwap: series(100.0),
            volume_sma20: Vec::new(),
            donchian_upper: Vec::new(),
            donchian_lower: Vec::new(),
            keltner_upper: Vec::new(),
            keltner_lower: Vec::new(),
            hma20: Vec::new(),
            cmf20: Vec::new(),
            mfi14: Vec::new(),
            obv: Vec::new(),
            supertrend_dir: Vec::new(),
            ichimoku_tenkan: Vec::new(),
            ichimoku_kijun: Vec::new(),
            stoch_k: Vec::new(),
            roc12: Vec::new(),
        }
    }

    /// Paints rendered chart lines into a real `TestBackend` frame.
    fn render_lines(lines: Vec<Line<'static>>, width: u16, height: u16) -> String {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::widgets::Paragraph;

        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| frame.render_widget(Paragraph::new(lines), frame.area()))
            .expect("frame renders");
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn a_short_indicator_series_renders_instead_of_panicking() {
        let candles = sample_candles(60);
        let indicators = short_snapshot(4);
        let theme = test_theme();

        // pan 0: the visible window is longer than every indicator series, so
        // the RSI slice and the braille overlays run past their ends. pan 55:
        // the window starts past their ends, which used to panic in
        // `price_bounds` before the slice was clamped.
        for pan_offset in [0, 55] {
            let lines = render_hd_market_chart(
                &HdChartParams {
                    candles: &candles,
                    indicators: Some(&indicators),
                    style: ChartStyle::HdCandle,
                    overlays: OverlayPreset::FullSuite,
                    width: 100,
                    height: 30,
                    pan_offset,
                    precision: 2,
                    crosshair_time_ms: None,
                },
                &theme,
            );
            assert!(!lines.is_empty(), "pan {pan_offset}: the chart still draws");

            let text = render_lines(lines, 100, 30);
            assert!(text.contains("VOL"), "pan {pan_offset}: volume row drawn");
            assert!(text.contains("UTC"), "pan {pan_offset}: time axis drawn");
            assert!(
                text.chars()
                    .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c) || ('│'..='█').contains(&c)),
                "pan {pan_offset}: price glyphs drawn"
            );
        }

        // With the window inside the series the RSI sub-panel still appears.
        let lines = render_hd_market_chart(
            &HdChartParams {
                candles: &candles,
                indicators: Some(&short_snapshot(60)),
                style: ChartStyle::HdCandle,
                overlays: OverlayPreset::FullSuite,
                width: 100,
                height: 30,
                pan_offset: 0,
                precision: 2,
                crosshair_time_ms: None,
            },
            &theme,
        );
        let text = render_lines(lines, 100, 30);
        assert!(
            text.contains("RSI"),
            "the RSI sub-panel draws when data exists"
        );
    }

    #[test]
    fn an_empty_indicator_window_draws_nothing_extra() {
        let candles = sample_candles(60);
        let theme = test_theme();
        // A one-bar snapshot can never cover a 40-column window.
        let lines = render_hd_market_chart(
            &HdChartParams {
                candles: &candles,
                indicators: Some(&short_snapshot(1)),
                style: ChartStyle::HdCandle,
                overlays: OverlayPreset::FullSuite,
                width: 40,
                height: 30,
                pan_offset: 30,
                precision: 2,
                crosshair_time_ms: None,
            },
            &theme,
        );
        let text = render_lines(lines, 40, 30);
        assert!(
            !text.contains("RSI"),
            "an empty RSI window draws no sub-panel"
        );
        assert!(text.contains("VOL"), "the rest of the chart still draws");
    }

    #[test]
    fn braille_equity_and_drawdown_curves_render_axes() {
        let theme = test_theme();
        let eq = vec![100_000.0, 100_500.0, 99_800.0, 101_200.0, 102_500.0];
        let bm = vec![100_000.0, 100_100.0, 100_200.0, 100_300.0, 100_400.0];
        let eq_lines = render_braille_equity_curve(&eq, &bm, 100_000.0, 60, 8, &theme);
        assert_eq!(eq_lines.len(), 8);

        let dd = vec![0.0, 0.0, 0.7, 0.0, 0.0];
        let dd_lines = render_braille_drawdown_curve(&dd, 60, 4, &theme);
        assert_eq!(dd_lines.len(), 4);
    }
}
