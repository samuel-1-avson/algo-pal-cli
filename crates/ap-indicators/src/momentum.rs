//! Momentum indicators: RSI, MACD, Stochastic, CCI, Williams %R, and ROC.
//!
//! Parity source: `lib/quant/indicators.ts`. Every function is strictly causal:
//! output index `i` uses only inputs `[0..=i]`. Values are dimensionless
//! signals computed in `f64`; prices and quantities stay exact elsewhere.
//!
//! Degenerate parameters are guarded instead of reproduced: a zero period
//! returns `None` at every index, because the reference's behavior for a zero
//! window is accidental (`NaN` for RSI and CCI, sentinel values for the other
//! oscillators) and no frozen fixture exercises it.

use ap_core::types::Candle;
use num_traits::ToPrimitive;

use crate::CandleView;

/// MACD line, signal line, and histogram, aligned with the input series.
#[derive(Debug, Clone, PartialEq)]
pub struct Macd {
    /// Difference between the fast and slow exponential moving averages.
    pub line: Vec<Option<f64>>,
    /// Signal-period EMA of the compacted non-null line, mapped back onto the
    /// input indices.
    pub signal: Vec<Option<f64>>,
    /// Line minus signal, where both are available.
    pub hist: Vec<Option<f64>>,
}

/// Stochastic oscillator slow line and its moving average.
#[derive(Debug, Clone, PartialEq)]
pub struct Stochastic {
    /// Raw `%K` oscillator.
    pub k: Vec<Option<f64>>,
    /// `%D` simple average of the last `d_period` non-null `%K` values.
    pub d: Vec<Option<f64>>,
}

/// Relative Strength Index over `closes` with Wilder smoothing.
///
/// The first value lands at index `period` and is seeded from the arithmetic
/// mean of the first `period` gains and losses. A zero average loss yields
/// `100.0`, matching the reference.
#[must_use]
pub fn rsi(closes: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; closes.len()];
    if period == 0 || closes.len() <= period {
        return out;
    }

    let period_f = period_as_f64(period);
    let decay = period_as_f64(period - 1);

    let mut avg_gain = 0.0;
    let mut avg_loss = 0.0;
    for index in 1..=period {
        let diff = closes[index] - closes[index - 1];
        if diff >= 0.0 {
            avg_gain += diff;
        } else {
            avg_loss += -diff;
        }
    }
    avg_gain /= period_f;
    avg_loss /= period_f;

    out[period] = Some(rsi_from_averages(avg_gain, avg_loss));

    for index in (period + 1)..closes.len() {
        let diff = closes[index] - closes[index - 1];
        let gain = if diff > 0.0 { diff } else { 0.0 };
        let loss = if diff < 0.0 { -diff } else { 0.0 };
        avg_gain = (avg_gain * decay + gain) / period_f;
        avg_loss = (avg_loss * decay + loss) / period_f;
        out[index] = Some(rsi_from_averages(avg_gain, avg_loss));
    }

    out
}

/// Moving Average Convergence Divergence.
///
/// The signal EMA is computed over the compacted non-null line and then mapped
/// back onto the original indices, exactly as the reference does. When the
/// compacted line is shorter than `signal_period`, every signal and histogram
/// value stays `None`.
#[must_use]
pub fn macd(closes: &[f64], fast: usize, slow: usize, signal_period: usize) -> Macd {
    let ema_fast = ema(closes, fast);
    let ema_slow = ema(closes, slow);

    let line: Vec<Option<f64>> = ema_fast
        .iter()
        .zip(&ema_slow)
        .map(|(fast_value, slow_value)| match (fast_value, slow_value) {
            (Some(fast_value), Some(slow_value)) => Some(fast_value - slow_value),
            _ => None,
        })
        .collect();

    let mut valid_indices = Vec::new();
    let mut valid_line = Vec::new();
    for (index, value) in line.iter().enumerate() {
        if let Some(value) = value {
            valid_indices.push(index);
            valid_line.push(*value);
        }
    }

    let compact_signal = ema(&valid_line, signal_period);
    let mut signal = vec![None; closes.len()];
    let mut hist = vec![None; closes.len()];

    for (compact_index, &index) in valid_indices.iter().enumerate() {
        let signal_value = compact_signal.get(compact_index).copied().flatten();
        signal[index] = signal_value;
        hist[index] = match (line[index], signal_value) {
            (Some(line_value), Some(signal_value)) => Some(line_value - signal_value),
            _ => None,
        };
    }

    Macd { line, signal, hist }
}

/// Stochastic oscillator `%K` and `%D`.
///
/// `%K` is `None` before `k_period - 1`. `%D` starts at
/// `k_period + d_period - 2` and requires exactly `d_period` non-null `%K`
/// values, matching the reference.
#[must_use]
pub fn stochastic(candles: &[Candle], k_period: usize, d_period: usize) -> Stochastic {
    let views = CandleView::series(candles);
    let mut k = vec![None; views.len()];

    if k_period == 0 || d_period == 0 {
        return Stochastic {
            k,
            d: vec![None; views.len()],
        };
    }

    for index in (k_period - 1)..views.len() {
        let start = index + 1 - k_period;
        let mut high = f64::NEG_INFINITY;
        let mut low = f64::INFINITY;
        for view in &views[start..=index] {
            if view.high > high {
                high = view.high;
            }
            if view.low < low {
                low = view.low;
            }
        }
        k[index] = Some(if high > low {
            (views[index].close - low) / (high - low) * 100.0
        } else {
            50.0
        });
    }

    let mut d = vec![None; views.len()];
    let first = k_period + d_period - 2;
    let d_period_f = period_as_f64(d_period);
    for index in first..views.len() {
        let start = index + 1 - d_period;
        let mut sum = 0.0;
        let mut count = 0_usize;
        for value in k[start..=index].iter().flatten() {
            sum += value;
            count += 1;
        }
        if count == d_period {
            d[index] = Some(sum / d_period_f);
        }
    }

    Stochastic { k, d }
}

/// Commodity Channel Index using mean absolute deviation.
///
/// `None` before `period - 1`. A zero mean absolute deviation (a flat window)
/// yields `0.0`, matching the reference.
#[must_use]
pub fn cci(candles: &[Candle], period: usize) -> Vec<Option<f64>> {
    let views = CandleView::series(candles);
    let mut out = vec![None; views.len()];
    if period == 0 || views.len() < period {
        return out;
    }

    let typical: Vec<f64> = views
        .iter()
        .map(|view| (view.high + view.low + view.close) / 3.0)
        .collect();
    let mean = sma(&typical, period);
    let period_f = period_as_f64(period);

    for index in (period - 1)..views.len() {
        let Some(mean_value) = mean[index] else {
            continue;
        };
        let start = index + 1 - period;
        let mut deviation = 0.0;
        for &value in &typical[start..=index] {
            deviation += (value - mean_value).abs();
        }
        deviation /= period_f;
        out[index] = Some(if deviation > 0.0 {
            (typical[index] - mean_value) / (0.015 * deviation)
        } else {
            0.0
        });
    }

    out
}

/// Williams %R, scaled to `-100..=0`.
///
/// A flat window (high equal to low) yields `-50.0`, matching the reference.
#[must_use]
pub fn williams_r(candles: &[Candle], period: usize) -> Vec<Option<f64>> {
    let views = CandleView::series(candles);
    let mut out = vec![None; views.len()];
    if period == 0 || views.len() < period {
        return out;
    }

    for index in (period - 1)..views.len() {
        let start = index + 1 - period;
        let mut high = f64::NEG_INFINITY;
        let mut low = f64::INFINITY;
        for view in &views[start..=index] {
            if view.high > high {
                high = view.high;
            }
            if view.low < low {
                low = view.low;
            }
        }
        out[index] = Some(if high > low {
            (high - views[index].close) / (high - low) * -100.0
        } else {
            -50.0
        });
    }

    out
}

/// Rate of change in percent over `period` bars.
///
/// The first value lands at index `period`. A non-positive base price yields
/// `0.0`, matching the reference.
#[must_use]
pub fn roc(closes: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; closes.len()];
    if period == 0 {
        return out;
    }

    for index in period..closes.len() {
        let previous = closes[index - period];
        out[index] = Some(if previous > 0.0 {
            (closes[index] - previous) / previous * 100.0
        } else {
            0.0
        });
    }

    out
}

/// Exponential moving average with the reference's simple-average seed.
///
/// Private because `trend` owns the public batch EMA; MACD needs the same
/// recurrence and must not depend on another family module compiling first.
fn ema(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    if period == 0 || values.len() < period {
        return out;
    }

    let period_f = period_as_f64(period);
    let k = 2.0 / (period_f + 1.0);
    let mut seed = 0.0;
    for &value in &values[..period] {
        seed += value;
    }
    let mut previous = seed / period_f;
    out[period - 1] = Some(previous);
    for (index, &value) in values.iter().enumerate().skip(period) {
        previous = value * k + previous * (1.0 - k);
        out[index] = Some(previous);
    }

    out
}

/// Simple moving average with the reference's running-sum recurrence.
fn sma(values: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; values.len()];
    if period == 0 {
        return out;
    }

    let period_f = period_as_f64(period);
    let mut sum = 0.0;
    for (index, &value) in values.iter().enumerate() {
        sum += value;
        if index >= period {
            sum -= values[index - period];
        }
        if index >= period - 1 {
            out[index] = Some(sum / period_f);
        }
    }

    out
}

/// RSI from the smoothed average gain and loss.
fn rsi_from_averages(avg_gain: f64, avg_loss: f64) -> f64 {
    if is_zero(avg_loss) {
        100.0
    } else {
        100.0 - 100.0 / (1.0 + avg_gain / avg_loss)
    }
}

/// Exact zero test mirroring the reference's `=== 0` checks.
///
/// An epsilon comparison would change the RSI of a series whose average loss
/// is nonzero but tiny, so the exact comparison is deliberate.
#[allow(clippy::float_cmp)]
fn is_zero(value: f64) -> bool {
    value == 0.0
}

/// Converts a window length into the dimensionless factor used by the
/// reference arithmetic.
fn period_as_f64(period: usize) -> f64 {
    period.to_f64().unwrap_or(f64::NAN)
}
