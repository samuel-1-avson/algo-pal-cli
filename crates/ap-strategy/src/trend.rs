//! Trend strategies: EMA crossover, MACD momentum, and Supertrend/Ichimoku.
//!
//! Each function is a branch of `evaluateStrategyAtBar` in
//! `lib/quant/strategies.ts`, kept in the same order so the two can be diffed.

use ap_indicators::trend::TrendDirection;

use crate::dispatcher::BarContext;
use crate::signal::StrategySignal;

/// `ema_crossover`: EMA(20) crossing EMA(50), filtered by RSI.
///
/// The reference's confirmation floor is a hard-coded 48, not the registry's
/// `rsiFilter` of 50 (DV-06: the reference ignores caller params).
pub(crate) fn ema_crossover(context: &BarContext<'_>) -> StrategySignal {
    let ema20 = context.value(&context.snapshot.ema20);
    let previous_ema20 = context.previous_value(&context.snapshot.ema20);
    let ema50 = context.value(&context.snapshot.ema50);
    let previous_ema50 = context.previous_value(&context.snapshot.ema50);
    let rsi = context.value(&context.snapshot.rsi14);

    if let (Some(ema20), Some(previous_ema20), Some(ema50), Some(previous_ema50)) =
        (ema20, previous_ema20, ema50, previous_ema50)
    {
        if previous_ema20 <= previous_ema50 && ema20 > ema50 && rsi.is_none_or(|value| value > 48.0)
        {
            return StrategySignal::Buy;
        }
        if previous_ema20 >= previous_ema50 && ema20 < ema50 {
            return StrategySignal::Sell;
        }
    }
    StrategySignal::Hold
}

/// `macd_momentum`: MACD line crossing its signal line above EMA(50).
pub(crate) fn macd_momentum(context: &BarContext<'_>) -> StrategySignal {
    let macd = context.value(&context.snapshot.macd_line);
    let previous_macd = context.previous_value(&context.snapshot.macd_line);
    let signal = context.value(&context.snapshot.macd_signal);
    let previous_signal = context.previous_value(&context.snapshot.macd_signal);
    let ema50 = context.value(&context.snapshot.ema50);

    if let (Some(macd), Some(previous_macd), Some(signal), Some(previous_signal)) =
        (macd, previous_macd, signal, previous_signal)
    {
        if previous_macd <= previous_signal
            && macd > signal
            && ema50.is_none_or(|value| context.candle.close > value)
        {
            return StrategySignal::Buy;
        }
        if previous_macd >= previous_signal && macd < signal {
            return StrategySignal::Sell;
        }
    }
    StrategySignal::Hold
}

/// `supertrend_ichimoku_fusion`: Supertrend direction plus Ichimoku alignment.
pub(crate) fn supertrend_ichimoku_fusion(context: &BarContext<'_>) -> StrategySignal {
    let direction = context.direction();
    let tenkan = context.value(&context.snapshot.ichimoku_tenkan);
    let kijun = context.value(&context.snapshot.ichimoku_kijun);
    let cmf = context.value(&context.snapshot.cmf20);
    let adx = context.value(&context.snapshot.adx14);
    let rsi = context.value(&context.snapshot.rsi14);

    if direction == Some(TrendDirection::Up)
        && let (Some(tenkan), Some(kijun)) = (tenkan, kijun)
    {
        let cloud_bull = tenkan >= kijun && context.candle.close > kijun;
        let flow_ok = cmf.is_none_or(|value| value >= -0.01);
        let trend_ok = adx.is_none_or(|value| value >= 17.0);
        if cloud_bull && flow_ok && trend_ok && rsi.is_none_or(|value| value < 72.0) {
            return StrategySignal::Buy;
        }
    }

    let bearish_cloud = match (tenkan, kijun) {
        (Some(tenkan), Some(kijun)) => context.candle.close < kijun && tenkan < kijun,
        _ => false,
    };
    if direction == Some(TrendDirection::Down) || bearish_cloud {
        return StrategySignal::Sell;
    }
    StrategySignal::Hold
}
