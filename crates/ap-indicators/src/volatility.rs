//! Volatility indicators: Bollinger Bands, ATR, Keltner Channels, and ADX.
//!
//! These functions port `calcBollingerBands`, `calcATR`, `calcKeltnerChannels`,
//! and `calcADX` from `lib/quant/indicators.ts`. Every function is strictly
//! causal: output index `i` uses only inputs `[0..=i]`. `f64` is used only for
//! indicator math, never for money or order quantities.

use ap_core::types::Candle;

use crate::CandleView;
use crate::trend::{ema, sma};

/// Bollinger Bands around a simple moving average.
#[derive(Debug, Clone, PartialEq)]
pub struct BollingerBands {
    /// Upper band: the middle band plus `stdDevMult` population standard
    /// deviations.
    pub upper: Vec<Option<f64>>,
    /// Middle band: the simple moving average.
    pub middle: Vec<Option<f64>>,
    /// Lower band: the middle band minus `stdDevMult` population standard
    /// deviations.
    pub lower: Vec<Option<f64>>,
}

/// Keltner Channels around an exponential moving average.
#[derive(Debug, Clone, PartialEq)]
pub struct KeltnerChannels {
    /// Upper channel: the EMA plus `atrMult` average true ranges.
    pub upper: Vec<Option<f64>>,
    /// Lower channel: the EMA minus `atrMult` average true ranges.
    pub lower: Vec<Option<f64>>,
}

/// Bollinger Bands over the trailing `period` inputs.
///
/// The standard deviation is the population form (`sumSq / period`), matching
/// the reference. `period == 0` or a series shorter than `period` yields all
/// `None`.
#[must_use]
pub fn bollinger(values: &[f64], period: usize, std_dev_multiplier: f64) -> BollingerBands {
    let middle = sma(values, period);
    let mut upper = vec![None; values.len()];
    let mut lower = vec![None; values.len()];
    if period == 0 {
        return BollingerBands {
            upper,
            middle,
            lower,
        };
    }
    for (index, slot) in middle.iter().enumerate().skip(period - 1) {
        let Some(mean) = slot else {
            continue;
        };
        let mut sum_of_squares = 0.0_f64;
        for value in &values[index + 1 - period..=index] {
            let delta = value - mean;
            sum_of_squares += delta * delta;
        }
        let deviation = (sum_of_squares / as_f64(period)).sqrt();
        upper[index] = Some(mean + std_dev_multiplier * deviation);
        lower[index] = Some(mean - std_dev_multiplier * deviation);
    }
    BollingerBands {
        upper,
        middle,
        lower,
    }
}

/// Average True Range with Wilder smoothing.
///
/// The first value appears at index `period` and is the simple mean of the
/// true ranges of bars `1..=period`; later values use
/// `(previous * (period - 1) + tr) / period`. A series with `period` bars or
/// fewer yields all `None`, and so does `period == 0`.
#[must_use]
pub fn atr(candles: &[Candle], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; candles.len()];
    if period == 0 || candles.len() <= period {
        return out;
    }
    let views = CandleView::series(candles);

    let mut true_ranges = Vec::with_capacity(views.len());
    for (index, view) in views.iter().enumerate() {
        if index == 0 {
            true_ranges.push(view.high - view.low);
        } else {
            let previous_close = views[index - 1].close;
            let high_low = view.high - view.low;
            let high_close = (view.high - previous_close).abs();
            let low_close = (view.low - previous_close).abs();
            true_ranges.push(high_low.max(high_close).max(low_close));
        }
    }

    let seed: f64 = true_ranges[1..=period].iter().sum();
    let mut average = seed / as_f64(period);
    out[period] = Some(average);
    for (index, true_range) in true_ranges.iter().enumerate().skip(period + 1) {
        average = (average * as_f64(period - 1) + true_range) / as_f64(period);
        out[index] = Some(average);
    }
    out
}

/// Keltner Channels: an EMA of the closes with ATR-scaled bands.
///
/// A bar is `None` until both the EMA and the ATR have a value there, matching
/// the reference's element-wise combination.
#[must_use]
pub fn keltner(candles: &[Candle], period: usize, atr_multiplier: f64) -> KeltnerChannels {
    let closes: Vec<f64> = CandleView::series(candles)
        .iter()
        .map(|view| view.close)
        .collect();
    let averages = ema(&closes, period);
    let true_ranges = atr(candles, period);

    let mut upper = vec![None; candles.len()];
    let mut lower = vec![None; candles.len()];
    for (index, (average, true_range)) in averages.iter().zip(&true_ranges).enumerate() {
        if let (Some(average), Some(true_range)) = (average, true_range) {
            upper[index] = Some(average + atr_multiplier * true_range);
            lower[index] = Some(average - atr_multiplier * true_range);
        }
    }
    KeltnerChannels { upper, lower }
}

/// Average Directional Index with Wilder smoothing of `TR`, `+DM`, and `-DM`.
///
/// The first value appears at index `2 * period - 1` and the reference skips
/// any series shorter than `2 * period + 1`. `period == 0` yields all `None`
/// instead of the reference's undefined zero-length average.
#[allow(clippy::similar_names)] // `+DM`/`-DM`/`+DI`/`-DI` names come from the reference
#[must_use]
pub fn adx(candles: &[Candle], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; candles.len()];
    if period == 0 || candles.len() < period.saturating_mul(2).saturating_add(1) {
        return out;
    }
    let views = CandleView::series(candles);

    let mut plus_dm = vec![0.0_f64];
    let mut minus_dm = vec![0.0_f64];
    let mut true_ranges = vec![views[0].high - views[0].low];
    for index in 1..views.len() {
        let up_move = views[index].high - views[index - 1].high;
        let down_move = views[index - 1].low - views[index].low;
        plus_dm.push(if up_move > down_move && up_move > 0.0 {
            up_move
        } else {
            0.0
        });
        minus_dm.push(if down_move > up_move && down_move > 0.0 {
            down_move
        } else {
            0.0
        });
        let previous_close = views[index - 1].close;
        let high_low = views[index].high - views[index].low;
        let high_close = (views[index].high - previous_close).abs();
        let low_close = (views[index].low - previous_close).abs();
        true_ranges.push(high_low.max(high_close).max(low_close));
    }

    let mut smooth_tr = 0.0_f64;
    let mut smooth_plus = 0.0_f64;
    let mut smooth_minus = 0.0_f64;
    for index in 1..=period {
        smooth_tr += true_ranges[index];
        smooth_plus += plus_dm[index];
        smooth_minus += minus_dm[index];
    }

    let mut dx_values: Vec<f64> = Vec::new();
    for index in period..views.len() {
        if index > period {
            smooth_tr = smooth_tr - smooth_tr / as_f64(period) + true_ranges[index];
            smooth_plus = smooth_plus - smooth_plus / as_f64(period) + plus_dm[index];
            smooth_minus = smooth_minus - smooth_minus / as_f64(period) + minus_dm[index];
        }
        let plus_di = if smooth_tr > 0.0 {
            100.0 * smooth_plus / smooth_tr
        } else {
            0.0
        };
        let minus_di = if smooth_tr > 0.0 {
            100.0 * smooth_minus / smooth_tr
        } else {
            0.0
        };
        let denominator = plus_di + minus_di;
        let current_dx = if denominator > 0.0 {
            100.0 * (plus_di - minus_di).abs() / denominator
        } else {
            0.0
        };
        dx_values.push(current_dx);
        if dx_values.len() == period {
            out[index] = Some(dx_values.iter().sum::<f64>() / as_f64(period));
        } else if dx_values.len() > period {
            let previous = out[index - 1].unwrap_or(current_dx);
            out[index] = Some((previous * as_f64(period - 1) + current_dx) / as_f64(period));
        }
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
