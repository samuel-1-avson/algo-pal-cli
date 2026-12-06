//! Breakout strategies: Donchian channel, ATR range expansion, and the
//! Keltner/Bollinger squeeze release.

use crate::dispatcher::{BarContext, value_at};
use crate::signal::StrategySignal;

/// `donchian_breakout`: break the prior bar's channel extremes.
#[allow(clippy::manual_midpoint)] // the reference's `(upper + lower) / 2` order is parity-critical
pub(crate) fn donchian_breakout(context: &BarContext<'_>) -> StrategySignal {
    let previous_upper = context.previous_value(&context.snapshot.donchian_upper);
    let previous_lower = context.previous_value(&context.snapshot.donchian_lower);

    if let (Some(previous_upper), Some(previous_lower)) = (previous_upper, previous_lower) {
        let midpoint = (previous_upper + previous_lower) / 2.0;
        if context.candle.close > previous_upper {
            return StrategySignal::Buy;
        }
        if context.candle.close < midpoint {
            return StrategySignal::Sell;
        }
    }
    StrategySignal::Hold
}

/// `volatility_breakout`: an up candle larger than 0.9 ATR on above-average
/// volume, exiting back below EMA(20).
pub(crate) fn volatility_breakout(context: &BarContext<'_>) -> StrategySignal {
    let atr = context.value(&context.snapshot.atr14);
    let ema20 = context.value(&context.snapshot.ema20);
    let volume_sma = context.value(&context.snapshot.volume_sma20);

    if let (Some(atr), Some(ema20)) = (atr, ema20) {
        let body = context.candle.close - context.candle.open;
        let volume_confirmed = volume_sma
            .is_none_or(|average| is_zero(average) || context.candle.volume > average * 1.15);
        if body > atr * 0.9 && volume_confirmed {
            return StrategySignal::Buy;
        }
        if context.candle.close < ema20 {
            return StrategySignal::Sell;
        }
    }
    StrategySignal::Hold
}

/// `keltner_squeeze_breakout`: a squeeze in the last six bars, then an upside
/// release confirmed by MACD histogram, volume, and location above HMA(20).
pub(crate) fn keltner_squeeze_breakout(context: &BarContext<'_>) -> StrategySignal {
    let keltner_upper = context.value(&context.snapshot.keltner_upper);
    let keltner_lower = context.value(&context.snapshot.keltner_lower);
    let bb_upper = context.value(&context.snapshot.bb_upper);
    let hma = context.value(&context.snapshot.hma20);
    let macd_hist = context.value(&context.snapshot.macd_hist);
    let previous_macd_hist = context.previous_value(&context.snapshot.macd_hist);
    let roc = context.value(&context.snapshot.roc12);
    let volume_sma = context.value(&context.snapshot.volume_sma20);

    // Reference: `for (look = Math.max(1, i - 6); look <= i; look++)`, so the
    // window is seven bars including the current one, and bar 0 is never read.
    let mut recent_squeeze = false;
    let first = context.index.saturating_sub(6).max(1);
    for look in first..=context.index {
        let band_upper = value_at(&context.snapshot.bb_upper, look);
        let band_lower = value_at(&context.snapshot.bb_lower, look);
        let channel_upper = value_at(&context.snapshot.keltner_upper, look);
        let channel_lower = value_at(&context.snapshot.keltner_lower, look);
        if let (Some(band_upper), Some(band_lower), Some(channel_upper), Some(channel_lower)) =
            (band_upper, band_lower, channel_upper, channel_lower)
            && band_upper <= channel_upper * 1.003
            && band_lower >= channel_lower * 0.997
        {
            recent_squeeze = true;
            break;
        }
    }

    let volume_confirmed =
        volume_sma.is_none_or(|average| average <= 0.0 || context.candle.volume >= average * 1.05);
    let momentum_up = matches!(
        (macd_hist, previous_macd_hist),
        (Some(hist), Some(previous)) if hist > 0.0 && hist >= previous
    );
    let breakout_up = hma.is_some_and(|average| context.candle.close > average)
        && (keltner_upper.is_some_and(|band| context.candle.close >= band * 0.998)
            || bb_upper.is_some_and(|band| context.candle.close >= band * 0.998)
            || roc.is_some_and(|value| value > 0.25));

    if recent_squeeze
        && momentum_up
        && breakout_up
        && volume_confirmed
        && keltner_lower.is_none_or(|band| context.candle.close > band)
    {
        return StrategySignal::Buy;
    }

    let momentum_broken = macd_hist.is_some_and(|value| value < 0.0);
    let location_broken = hma
        .is_some_and(|average| context.candle.close < average && context.previous.close < average);
    if momentum_broken || location_broken {
        return StrategySignal::Sell;
    }
    StrategySignal::Hold
}

/// Exact zero test mirroring the reference's `volSma === 0` check.
///
/// An epsilon comparison would change which bars confirm volume when the SMA is
/// tiny but nonzero, so the exact test is deliberate.
#[allow(clippy::float_cmp)]
fn is_zero(value: f64) -> bool {
    value == 0.0
}
