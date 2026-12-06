//! Momentum and regime strategies: RSI mean reversion and the ADX regime blend.

use crate::dispatcher::BarContext;
use crate::signal::StrategySignal;

/// `rsi_mean_reversion`: buy the RSI cross up through 32, exit at 60.
pub(crate) fn rsi_mean_reversion(context: &BarContext<'_>) -> StrategySignal {
    let rsi = context.value(&context.snapshot.rsi14);
    let previous_rsi = context.previous_value(&context.snapshot.rsi14);

    if let (Some(rsi), Some(previous_rsi)) = (rsi, previous_rsi) {
        if previous_rsi < 32.0 && rsi >= 32.0 {
            return StrategySignal::Buy;
        }
        if rsi >= 60.0 {
            return StrategySignal::Sell;
        }
    }
    StrategySignal::Hold
}

/// `regime_adaptive`: trend entries above ADX 22, mean reversion below it.
///
/// The reference treats a `None` ADX as the range regime, so this branch is
/// also taken during the ADX warm-up.
pub(crate) fn regime_adaptive(context: &BarContext<'_>) -> StrategySignal {
    let adx = context.value(&context.snapshot.adx14);
    let is_trending = adx.is_some_and(|value| value >= 22.0);

    if is_trending {
        let ema20 = context.value(&context.snapshot.ema20);
        let ema50 = context.value(&context.snapshot.ema50);
        let macd_hist = context.value(&context.snapshot.macd_hist);
        let previous_rsi = context.previous_value(&context.snapshot.rsi14);
        if let (Some(ema20), Some(ema50), Some(macd_hist)) = (ema20, ema50, macd_hist) {
            if ema20 > ema50 && macd_hist > 0.0 && previous_rsi.unwrap_or(50.0) < 68.0 {
                return StrategySignal::Buy;
            }
            if ema20 < ema50 || macd_hist < 0.0 {
                return StrategySignal::Sell;
            }
        }
        return StrategySignal::Hold;
    }

    let rsi = context.value(&context.snapshot.rsi14);
    let previous_rsi = context.previous_value(&context.snapshot.rsi14);
    let bb_middle = context.value(&context.snapshot.bb_middle);
    if let (Some(rsi), Some(previous_rsi), Some(bb_middle)) = (rsi, previous_rsi, bb_middle) {
        if previous_rsi < 35.0 && rsi > previous_rsi {
            return StrategySignal::Buy;
        }
        if context.candle.close >= bb_middle || rsi > 62.0 {
            return StrategySignal::Sell;
        }
    }
    StrategySignal::Hold
}
