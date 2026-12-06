//! Ensemble strategies: the six-factor confluence score and the recursive
//! regime-weighted meta-ensemble.

use ap_indicators::trend::TrendDirection;

use crate::dispatcher::{BarContext, evaluate_strategy_at_bar};
use crate::id::StrategyId;
use crate::signal::StrategySignal;

/// `multi_factor_confluence`: six independent causal factors, buy at 4.
pub(crate) fn multi_factor_confluence(context: &BarContext<'_>) -> StrategySignal {
    let direction = context.direction();
    let hma = context.value(&context.snapshot.hma20);
    let cmf = context.value(&context.snapshot.cmf20);
    let mfi = context.value(&context.snapshot.mfi14);
    let tenkan = context.value(&context.snapshot.ichimoku_tenkan);
    let kijun = context.value(&context.snapshot.ichimoku_kijun);
    let macd_hist = context.value(&context.snapshot.macd_hist);
    let previous_macd_hist = context.previous_value(&context.snapshot.macd_hist);
    let bb_upper = context.value(&context.snapshot.bb_upper);
    let ema20 = context.value(&context.snapshot.ema20);
    let ema50 = context.value(&context.snapshot.ema50);
    let rsi = context.value(&context.snapshot.rsi14);
    let adx = context.value(&context.snapshot.adx14);
    let vwap = context.value(&context.snapshot.vwap);

    let mut score = 0_u8;

    // 1. Trend structure.
    if direction == Some(TrendDirection::Up)
        || matches!((ema20, ema50), (Some(fast), Some(slow)) if fast > slow)
    {
        score += 1;
    }
    // 2. Momentum: healthy bullish, not an overbought chase.
    if matches!(
        (rsi, macd_hist, previous_macd_hist),
        (Some(strength), Some(hist), Some(previous))
            if (42.0..=68.0).contains(&strength) && hist >= previous
    ) {
        score += 1;
    }
    // 3. Volume and money flow.
    if cmf.is_some_and(|value| value > 0.0)
        || mfi.is_some_and(|value| (48.0..=78.0).contains(&value))
    {
        score += 1;
    }
    // 4. Cloud structure.
    if matches!((tenkan, kijun), (Some(conversion), Some(base)) if conversion >= base)
        && kijun.is_some_and(|base| context.candle.close >= base)
    {
        score += 1;
    }
    // 5. Institutional price location.
    if vwap.is_some_and(|average| context.candle.close >= average)
        || hma.is_some_and(|average| context.candle.close >= average)
    {
        score += 1;
    }
    // 6. Volatility and extension health.
    if adx.is_none_or(|value| value >= 16.0)
        && bb_upper.is_none_or(|band| context.candle.close <= band * 1.005)
    {
        score += 1;
    }

    let trend_broken = direction == Some(TrendDirection::Down)
        && (ema20.is_none()
            || ema50.is_none()
            || matches!((ema20, ema50), (Some(fast), Some(slow)) if fast < slow)
            || hma.is_some_and(|average| context.candle.close < average));

    if score >= 4 && direction != Some(TrendDirection::Down) {
        return StrategySignal::Buy;
    }
    let overbought_rollover = matches!(
        (rsi, macd_hist, previous_macd_hist),
        (Some(strength), Some(hist), Some(previous)) if strength >= 76.0 && hist < previous
    );
    if score <= 1 || trend_broken || overbought_rollover {
        return StrategySignal::Sell;
    }
    StrategySignal::Hold
}

/// `ai_adaptive_ensemble`: regime-weighted vote across five sub-engines.
///
/// The reference calls `evaluateStrategyAtBar` recursively for the sub-engines;
/// this port does the same, so a sub-engine change automatically flows into the
/// meta-ensemble. Only the five sub-engines listed here are recursive; none of
/// them calls back into the ensemble, so the recursion depth is one.
pub(crate) fn ai_adaptive_ensemble(context: &BarContext<'_>) -> StrategySignal {
    let trend = evaluate_strategy_at_bar(
        StrategyId::SupertrendIchimokuFusion,
        context.candles,
        context.snapshot,
        context.index,
    );
    let sniper = evaluate_strategy_at_bar(
        StrategyId::MeanReversionSniper,
        context.candles,
        context.snapshot,
        context.index,
    );
    let squeeze = evaluate_strategy_at_bar(
        StrategyId::KeltnerSqueezeBreakout,
        context.candles,
        context.snapshot,
        context.index,
    );
    let flow = evaluate_strategy_at_bar(
        StrategyId::SmartMoneyFlow,
        context.candles,
        context.snapshot,
        context.index,
    );
    let confluence = evaluate_strategy_at_bar(
        StrategyId::MultiFactorConfluence,
        context.candles,
        context.snapshot,
        context.index,
    );

    let adx = context.value(&context.snapshot.adx14);
    let ema20 = context.value(&context.snapshot.ema20);
    let ema50 = context.value(&context.snapshot.ema50);
    let is_trending = adx.is_some_and(|value| value >= 21.0);
    let is_bull_trend =
        is_trending && matches!((ema20, ema50), (Some(fast), Some(slow)) if fast >= slow);
    let is_bear_trend =
        is_trending && matches!((ema20, ema50), (Some(fast), Some(slow)) if fast < slow);

    // Regime-adaptive weights, summing to 1.0.
    let weights = if is_bull_trend {
        Weights {
            trend: 0.30,
            confluence: 0.30,
            flow: 0.22,
            squeeze: 0.13,
            sniper: 0.05,
        }
    } else if is_bear_trend {
        Weights {
            trend: 0.25,
            confluence: 0.20,
            flow: 0.20,
            squeeze: 0.10,
            sniper: 0.25,
        }
    } else {
        Weights {
            trend: 0.12,
            confluence: 0.25,
            flow: 0.18,
            squeeze: 0.15,
            sniper: 0.30,
        }
    };

    // Addition order matches the reference so the floating-point sum is
    // identical.
    let weighted_vote = trend.as_vote() * weights.trend
        + confluence.as_vote() * weights.confluence
        + flow.as_vote() * weights.flow
        + squeeze.as_vote() * weights.squeeze
        + sniper.as_vote() * weights.sniper;

    // Suppress buys during a steep downtrend unless the sniper and flow both
    // confirm a capitulation bounce.
    if is_bear_trend && sniper != StrategySignal::Buy && weighted_vote < 0.55 {
        return if weighted_vote <= -0.22 {
            StrategySignal::Sell
        } else {
            StrategySignal::Hold
        };
    }
    if weighted_vote >= 0.38 {
        return StrategySignal::Buy;
    }
    if weighted_vote <= -0.24 {
        return StrategySignal::Sell;
    }
    StrategySignal::Hold
}

/// Regime weights of the meta-ensemble.
#[derive(Debug, Clone, Copy)]
struct Weights {
    /// Weight of the Supertrend/Ichimoku engine.
    trend: f64,
    /// Weight of the six-factor confluence engine.
    confluence: f64,
    /// Weight of the smart-money-flow engine.
    flow: f64,
    /// Weight of the squeeze-breakout engine.
    squeeze: f64,
    /// Weight of the mean-reversion sniper.
    sniper: f64,
}
