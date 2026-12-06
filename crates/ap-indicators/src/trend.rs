//! Trend indicators: moving averages, Donchian channels, Supertrend, and Ichimoku.
//!
//! These functions port `calcSMA`, `calcEMA`, `calcWMA`, `calcHMA`,
//! `calcDonchian`, `calcSupertrend`, and `calcIchimoku` from
//! `lib/quant/indicators.ts`. Every function is strictly causal: output index
//! `i` uses only inputs `[0..=i]`, so the batch results are safe to replay bar
//! by bar. Values are `f64` because indicators are signals, never accounting
//! amounts.

use ap_core::types::Candle;

use crate::CandleView;

/// Direction of the active Supertrend band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrendDirection {
    /// The close is above the active band; the line tracks support.
    Up,
    /// The close is below the active band; the line tracks resistance.
    Down,
}

impl TrendDirection {
    /// Wire spelling used by the reference (`UP` or `DOWN`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Up => "UP",
            Self::Down => "DOWN",
        }
    }
}

/// Donchian channel: rolling highest high and lowest low.
#[derive(Debug, Clone, PartialEq)]
pub struct Donchian {
    /// Highest high of the trailing window, `None` during warm-up.
    pub upper: Vec<Option<f64>>,
    /// Lowest low of the trailing window, `None` during warm-up.
    pub lower: Vec<Option<f64>>,
}

/// Supertrend line and its direction per bar.
#[derive(Debug, Clone, PartialEq)]
pub struct Supertrend {
    /// Active band value, `None` until the ATR warm-up completes.
    pub line: Vec<Option<f64>>,
    /// Active trend direction, `None` until the ATR warm-up completes.
    pub dir: Vec<Option<TrendDirection>>,
}

/// Ichimoku conversion and base lines.
#[derive(Debug, Clone, PartialEq)]
pub struct Ichimoku {
    /// Conversion line (tenkan-sen), the 9-bar midpoint.
    pub tenkan: Vec<Option<f64>>,
    /// Base line (kijun-sen), the 26-bar midpoint.
    pub kijun: Vec<Option<f64>>,
}

/// Simple moving average over `period` inputs.
///
/// Returns one value per input. `period == 0` yields all `None`; a series
/// shorter than `period` also yields all `None`, matching the reference.
#[must_use]
pub fn sma(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    if period == 0 {
        return out;
    }
    let divisor = as_f64(period);
    let mut sum = 0.0_f64;
    for (index, value) in values.iter().enumerate() {
        sum += value;
        if index >= period {
            sum -= values[index - period];
        }
        if index >= period - 1 {
            out[index] = Some(sum / divisor);
        }
    }
    out
}

/// Exponential moving average seeded with the simple average of the first
/// `period` inputs and smoothed with `k = 2 / (period + 1)`.
///
/// Returns all `None` when `period == 0` or the series is shorter than
/// `period`.
#[must_use]
pub fn ema(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    if period == 0 || values.len() < period {
        return out;
    }
    let smoothing = 2.0 / (as_f64(period) + 1.0);
    let seed: f64 = values[..period].iter().sum();
    let mut previous = seed / as_f64(period);
    out[period - 1] = Some(previous);
    for (offset, value) in values.iter().skip(period).enumerate() {
        previous = value * smoothing + previous * (1.0 - smoothing);
        out[period + offset] = Some(previous);
    }
    out
}

/// Weighted moving average giving the newest input the highest weight
/// (`period`, then `period - 1`, ..., `1`).
///
/// Returns all `None` when `period == 0` or the series is shorter than
/// `period`.
#[must_use]
pub fn wma(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    if period == 0 || values.len() < period {
        return out;
    }
    let denominator = as_f64(period * (period + 1) / 2);
    for (index, slot) in out.iter_mut().enumerate().skip(period - 1) {
        let mut weighted = 0.0_f64;
        let window = &values[index + 1 - period..=index];
        for (offset, value) in window.iter().enumerate() {
            weighted += value * as_f64(offset + 1);
        }
        *slot = Some(weighted / denominator);
    }
    out
}

/// Hull moving average: `WMA(2 * WMA(n / 2) - WMA(n), sqrt(n))`.
///
/// The half period is `max(2, floor(period / 2))` and the smoothing period is
/// `max(2, round(sqrt(period)))`, exactly as in the reference. `period == 0`
/// yields all `None` because the inner weighted average rejects it.
#[must_use]
pub fn hma(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let half = period / 2;
    let half = if half < 2 { 2 } else { half };
    let smoothed = round_to_usize(as_f64(period).sqrt());
    let smoothed = if smoothed < 2 { 2 } else { smoothed };

    let half_average = wma(values, half);
    let full_average = wma(values, period);

    let mut raw_indices = Vec::new();
    let mut raw_values = Vec::new();
    for (index, (half_value, full_value)) in half_average.iter().zip(&full_average).enumerate() {
        if let (Some(half_value), Some(full_value)) = (half_value, full_value) {
            raw_indices.push(index);
            raw_values.push(2.0 * half_value - full_value);
        }
    }

    let smooth = wma(&raw_values, smoothed);
    let mut out = vec![None; values.len()];
    for (index, value) in raw_indices.into_iter().zip(smooth) {
        out[index] = value;
    }
    out
}

/// Donchian channel over the trailing `period` bars.
///
/// `period == 0` yields all `None`. The window includes the current bar, so
/// the channel is causal but not predictive.
#[must_use]
pub fn donchian(candles: &[Candle], period: usize) -> Donchian {
    let mut upper = vec![None; candles.len()];
    let mut lower = vec![None; candles.len()];
    if period == 0 {
        return Donchian { upper, lower };
    }
    let views = CandleView::series(candles);
    for index in period - 1..views.len() {
        let mut highest = f64::NEG_INFINITY;
        let mut lowest = f64::INFINITY;
        for view in &views[index + 1 - period..=index] {
            if view.high > highest {
                highest = view.high;
            }
            if view.low < lowest {
                lowest = view.low;
            }
        }
        upper[index] = Some(highest);
        lower[index] = Some(lowest);
    }
    Donchian { upper, lower }
}

/// Supertrend built on the Wilder ATR of the same period.
///
/// The first bar with an ATR value seeds both bands from the bar midpoint and
/// picks the direction from `close >= midpoint`. Later bars carry the tighter
/// band and flip direction when the close crosses it. Bars before the ATR
/// warm-up are `None`, as is every bar when `period` is zero.
#[allow(clippy::manual_midpoint)] // the reference's `(high + low) / 2` order is parity-critical
#[must_use]
pub fn supertrend(candles: &[Candle], period: usize, multiplier: f64) -> Supertrend {
    let averages = crate::volatility::atr(candles, period);
    let views = CandleView::series(candles);
    let mut line = vec![None; candles.len()];
    let mut dir = vec![None; candles.len()];
    let mut upper_band = 0.0_f64;
    let mut lower_band = 0.0_f64;
    let mut trend = TrendDirection::Up;

    for (index, view) in views.iter().enumerate() {
        let Some(average) = averages[index] else {
            continue;
        };
        let midpoint = (view.high + view.low) / 2.0;
        let basic_upper = midpoint + multiplier * average;
        let basic_lower = midpoint - multiplier * average;

        if index == 0 || line[index - 1].is_none() {
            upper_band = basic_upper;
            lower_band = basic_lower;
            trend = if view.close >= midpoint {
                TrendDirection::Up
            } else {
                TrendDirection::Down
            };
        } else {
            let previous_close = views[index - 1].close;
            if basic_upper < upper_band || previous_close > upper_band {
                upper_band = basic_upper;
            }
            if basic_lower > lower_band || previous_close < lower_band {
                lower_band = basic_lower;
            }
            if trend == TrendDirection::Up && view.close < lower_band {
                trend = TrendDirection::Down;
            } else if trend == TrendDirection::Down && view.close > upper_band {
                trend = TrendDirection::Up;
            }
        }

        dir[index] = Some(trend);
        line[index] = Some(if trend == TrendDirection::Up {
            lower_band
        } else {
            upper_band
        });
    }

    Supertrend { line, dir }
}

/// Ichimoku conversion and base lines with the reference's fixed periods
/// (9 and 26 bars).
///
/// Both lines are midpoints of the trailing high/low range, so a dataset
/// shorter than a period leaves that line entirely `None`.
#[must_use]
pub fn ichimoku(candles: &[Candle]) -> Ichimoku {
    let views = CandleView::series(candles);
    Ichimoku {
        tenkan: midpoint_high_low(&views, 9),
        kijun: midpoint_high_low(&views, 26),
    }
}

/// Rolling midpoint of the highest high and lowest low over `period` bars.
#[allow(clippy::manual_midpoint)] // the reference's `(high + low) / 2` order is parity-critical
fn midpoint_high_low(views: &[CandleView], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; views.len()];
    for index in period - 1..views.len() {
        let mut highest = f64::NEG_INFINITY;
        let mut lowest = f64::INFINITY;
        for view in &views[index + 1 - period..=index] {
            if view.high > highest {
                highest = view.high;
            }
            if view.low < lowest {
                lowest = view.low;
            }
        }
        out[index] = Some((highest + lowest) / 2.0);
    }
    out
}

/// Converts a count to `f64` for indicator math.
///
/// A count above `2^53` would lose precision, which no real series can reach;
/// the cast is allowed here once instead of at every call site.
#[allow(clippy::cast_precision_loss)]
fn as_f64(value: usize) -> f64 {
    value as f64
}

/// Rounds a non-negative float to a count.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn round_to_usize(value: f64) -> usize {
    value.round() as usize
}
