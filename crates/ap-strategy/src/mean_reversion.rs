//! Mean-reversion strategies: Bollinger, VWAP, and the triple-confluence sniper.

use crate::dispatcher::BarContext;
use crate::signal::StrategySignal;

/// `bollinger_reversion`: reclaim the lower band, exit at the middle band.
pub(crate) fn bollinger_reversion(context: &BarContext<'_>) -> StrategySignal {
    let bb_lower = context.value(&context.snapshot.bb_lower);
    let previous_bb_lower = context.previous_value(&context.snapshot.bb_lower);
    let bb_middle = context.value(&context.snapshot.bb_middle);

    if let (Some(bb_lower), Some(previous_bb_lower), Some(bb_middle)) =
        (bb_lower, previous_bb_lower, bb_middle)
    {
        if context.previous.close < previous_bb_lower && context.candle.close >= bb_lower {
            return StrategySignal::Buy;
        }
        if context.candle.close >= bb_middle {
            return StrategySignal::Sell;
        }
    }
    StrategySignal::Hold
}

/// `vwap_reversion`: buy one ATR below VWAP while RSI turns up, exit at VWAP.
pub(crate) fn vwap_reversion(context: &BarContext<'_>) -> StrategySignal {
    let vwap = context.value(&context.snapshot.vwap);
    let atr = context.value(&context.snapshot.atr14);
    let rsi = context.value(&context.snapshot.rsi14);
    let previous_rsi = context.previous_value(&context.snapshot.rsi14);

    if let (Some(vwap), Some(atr), Some(rsi), Some(previous_rsi)) = (vwap, atr, rsi, previous_rsi) {
        if context.candle.close < vwap - atr && rsi > previous_rsi {
            return StrategySignal::Buy;
        }
        if context.candle.close >= vwap {
            return StrategySignal::Sell;
        }
    }
    StrategySignal::Hold
}

/// `mean_reversion_sniper`: oversold RSI/Stochastic turn at a lower envelope.
pub(crate) fn mean_reversion_sniper(context: &BarContext<'_>) -> StrategySignal {
    let rsi = context.value(&context.snapshot.rsi14);
    let previous_rsi = context.previous_value(&context.snapshot.rsi14);
    let bb_lower = context.value(&context.snapshot.bb_lower);
    let bb_middle = context.value(&context.snapshot.bb_middle);
    let atr = context.value(&context.snapshot.atr14);
    let stoch_k = context.value(&context.snapshot.stoch_k);
    let previous_stoch_k = context.previous_value(&context.snapshot.stoch_k);
    let mfi = context.value(&context.snapshot.mfi14);
    let keltner_lower = context.value(&context.snapshot.keltner_lower);
    let adx = context.value(&context.snapshot.adx14);
    let vwap = context.value(&context.snapshot.vwap);

    let near_lower_band = bb_lower
        .zip(atr)
        .is_some_and(|(band, average)| context.candle.low <= band + average * 0.35)
        || keltner_lower.is_some_and(|band| context.candle.low <= band);
    let rsi_turning = matches!(
        (rsi, previous_rsi),
        (Some(rsi), Some(previous_rsi)) if previous_rsi <= 38.0 && rsi >= previous_rsi
    );
    let stoch_turning = matches!(
        (stoch_k, previous_stoch_k),
        (Some(stoch), Some(previous_stoch)) if previous_stoch <= 35.0 && stoch >= previous_stoch
    );
    let not_vertical_crash =
        adx.is_none_or(|value| value < 36.0) || context.candle.close > context.candle.open;
    let flow_oversold = mfi.is_none_or(|value| value < 46.0);

    if near_lower_band && (rsi_turning || stoch_turning) && not_vertical_crash && flow_oversold {
        return StrategySignal::Buy;
    }

    let middle_target = bb_middle.is_some_and(|band| {
        context.candle.close >= band && context.candle.close >= context.candle.open
    });
    let vwap_target = vwap
        .zip(rsi)
        .is_some_and(|(average, strength)| context.candle.close >= average && strength >= 54.0);
    let overbought = rsi.is_some_and(|value| value >= 60.0);
    if middle_target || vwap_target || overbought {
        return StrategySignal::Sell;
    }
    StrategySignal::Hold
}
