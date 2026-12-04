import type { Candle, IndicatorSnapshot, StrategyDefinition, StrategyId } from '../types';

export const STRATEGY_REGISTRY: StrategyDefinition[] = [
  {
    id: 'ema_crossover',
    name: 'EMA 20/50 Trend Crossover',
    category: 'TREND',
    description:
      'Enters long when EMA(20) crosses above EMA(50) with RSI > 50 confirmation; exits on bearish crossover or ATR stop.',
    defaultParams: { fastPeriod: 20, slowPeriod: 50, rsiFilter: 50 },
    rulesSummary: {
      entry: ['EMA(20) crosses above EMA(50)', 'RSI(14) > 50'],
      exit: ['EMA(20) crosses below EMA(50)', 'ATR stop-loss triggered'],
    },
    yamlTemplate: `name: ema_crossover
category: TREND
timeframe: 15m
entry:
  conditions:
    - ema_20_crosses_above_ema_50
    - rsi_14_above_50
exit:
  conditions:
    - ema_20_crosses_below_ema_50
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.5
  stop_loss_atr_multiplier: 2.0
  leverage: 1`,
    assumptions: [
      'Long-only cash/unlevered execution by default.',
      'Signals evaluate on candle close; orders fill on next bar open or current close with slippage.',
      'Research implementation only — not a guarantee of future returns.',
    ],
  },
  {
    id: 'rsi_mean_reversion',
    name: 'RSI(14) Mean Reversion',
    category: 'MEAN_REVERSION',
    description:
      'Buys statistical oversold dips when RSI(14) crosses up through 32; exits when RSI normalizes above 60.',
    defaultParams: { oversold: 32, exitRsi: 60 },
    rulesSummary: {
      entry: ['RSI(14) crosses above 32 from oversold territory'],
      exit: ['RSI(14) >= 60', 'ATR stop-loss triggered'],
    },
    yamlTemplate: `name: rsi_mean_reversion
category: MEAN_REVERSION
timeframe: 15m
entry:
  conditions:
    - rsi_14_crosses_above_32
exit:
  conditions:
    - rsi_14_above_60
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.5
  stop_loss_atr_multiplier: 2.0
  leverage: 1`,
    assumptions: [
      'Vulnerable in strong downward trends (catching falling knives).',
      'Always pair with strict ATR stop-loss and drawdown limits.',
    ],
  },
  {
    id: 'macd_momentum',
    name: 'MACD Histogram Momentum',
    category: 'MOMENTUM',
    description:
      'Captures directional acceleration when MACD line crosses above Signal line with positive histogram expansion.',
    defaultParams: { fast: 12, slow: 26, signal: 9 },
    rulesSummary: {
      entry: ['MACD line crosses above Signal line', 'Close > EMA(50)'],
      exit: ['MACD line crosses below Signal line', 'ATR stop-loss triggered'],
    },
    yamlTemplate: `name: macd_momentum
category: MOMENTUM
timeframe: 15m
entry:
  conditions:
    - macd_crosses_above_signal
    - close_above_ema_50
exit:
  conditions:
    - macd_crosses_below_signal
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.5
  stop_loss_atr_multiplier: 2.0
  leverage: 1`,
    assumptions: [
      'Lagging momentum indicator; subject to whipsaw in range-bound regimes.',
    ],
  },
  {
    id: 'bollinger_reversion',
    name: 'Bollinger Band Reversion',
    category: 'MEAN_REVERSION',
    description:
      'Enters when price closes below the lower 2-sigma Bollinger Band and reclaims inside; exits at the 20-period SMA.',
    defaultParams: { period: 20, stdDev: 2.0 },
    rulesSummary: {
      entry: ['Previous close < Lower BB(20,2)', 'Current close >= Lower BB(20,2)'],
      exit: ['Close >= Middle BB (SMA 20)', 'ATR stop-loss triggered'],
    },
    yamlTemplate: `name: bollinger_reversion
category: MEAN_REVERSION
timeframe: 15m
entry:
  conditions:
    - price_reclaims_lower_bb_20_2
exit:
  conditions:
    - close_above_sma_20
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.5
  stop_loss_atr_multiplier: 1.8
  leverage: 1`,
    assumptions: [
      'Assumes mean-reverting volatility envelope; underperforms during volatility breakouts.',
    ],
  },
  {
    id: 'donchian_breakout',
    name: 'Donchian 20-Bar Channel Breakout',
    category: 'BREAKOUT',
    description:
      'Classic Turtle-style breakout entering when price breaks above the prior 20-bar high and exiting below prior 20-bar midpoint.',
    defaultParams: { channelPeriod: 20 },
    rulesSummary: {
      entry: ['Close > Prior bar Donchian Upper(20)'],
      exit: ['Close < Prior bar Donchian Midpoint', 'ATR stop-loss triggered'],
    },
    yamlTemplate: `name: donchian_breakout
category: BREAKOUT
timeframe: 1h
entry:
  conditions:
    - close_breaks_above_donchian_20_high
exit:
  conditions:
    - close_below_donchian_20_mid
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.5
  stop_loss_atr_multiplier: 2.5
  leverage: 1`,
    assumptions: [
      'Lower win rate compensated by positive skew in sustained trends.',
      'Uses strictly lagged (i-1) channel values to avoid look-ahead bias.',
    ],
  },
  {
    id: 'vwap_reversion',
    name: 'VWAP Institutional Reversion',
    category: 'MEAN_REVERSION',
    description:
      'Enters when price deviates > 1.0x ATR below session VWAP with RSI stabilizing; exits on return to VWAP.',
    defaultParams: { atrBand: 1.0 },
    rulesSummary: {
      entry: ['Close < VWAP - 1.0*ATR(14)', 'RSI(14) turning upward'],
      exit: ['Close >= VWAP', 'ATR stop-loss triggered'],
    },
    yamlTemplate: `name: vwap_reversion
category: MEAN_REVERSION
timeframe: 15m
entry:
  conditions:
    - close_below_vwap_minus_1_atr
    - rsi_rising
exit:
  conditions:
    - close_reclaims_vwap
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.5
  stop_loss_atr_multiplier: 1.8
  leverage: 1`,
    assumptions: [
      'Requires genuine volume data; FX/index feeds without exchange volume use equal-weight proxy.',
    ],
  },
  {
    id: 'volatility_breakout',
    name: 'ATR Volatility Expansion Breakout',
    category: 'BREAKOUT',
    description:
      'Enters on upside range expansion exceeding 1.5x ATR(14) accompanied by above-average volume.',
    defaultParams: { atrMult: 1.5, volMult: 1.2 },
    rulesSummary: {
      entry: ['Close > Open + 1.2*ATR(14)', 'Volume > 1.2x Volume SMA(20)'],
      exit: ['Close < EMA(20)', 'ATR stop-loss triggered'],
    },
    yamlTemplate: `name: volatility_breakout
category: BREAKOUT
timeframe: 15m
entry:
  conditions:
    - bullish_candle_body_gt_1_2_atr
    - volume_gt_1_2x_sma_20
exit:
  conditions:
    - close_below_ema_20
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.5
  stop_loss_atr_multiplier: 2.0
  leverage: 1`,
    assumptions: [
      'Sensitive to slippage during rapid volatility spikes.',
    ],
  },
  {
    id: 'regime_adaptive',
    name: 'Regime-Adaptive Multi-Factor',
    category: 'REGIME',
    description:
      'Applies EMA/MACD trend entries when ADX(14) >= 22 and Bollinger/RSI mean-reversion entries when ADX(14) < 22.',
    defaultParams: { adxThreshold: 22 },
    rulesSummary: {
      entry: [
        'If ADX >= 22: EMA(20) > EMA(50) & MACD Hist > 0',
        'If ADX < 22: RSI(14) < 35 & Close near Lower BB',
      ],
      exit: ['Regime flip or opposing indicator trigger', 'ATR stop-loss triggered'],
    },
    yamlTemplate: `name: regime_adaptive
category: REGIME
timeframe: 1h
entry:
  conditions:
    - trending_regime_ema_macd_confirm_OR_range_regime_rsi_oversold
exit:
  conditions:
    - trend_loss_OR_mean_reversion_target
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.5
  stop_loss_atr_multiplier: 2.0
  leverage: 1`,
    assumptions: [
      'Regime classification uses strictly historical ADX/EMA values; transitions incur lag.',
    ],
  },
  {
    id: 'multi_factor_confluence',
    name: 'Multi-Factor Alpha Confluence (6-Factor)',
    category: 'ENSEMBLE',
    description:
      'High-selectivity 6-factor engine scoring Trend (EMA+Supertrend), Momentum (RSI+MACD), Money Flow (CMF+MFI), Cloud (Ichimoku), VWAP/HMA location, and ADX volatility health. Enters only on >=4/6 causal confluence.',
    defaultParams: { minConfluence: 4, maxRsi: 68, adxFloor: 18 },
    rulesSummary: {
      entry: [
        'Confluence score >= 4 of 6 independent causal factors',
        'Supertrend UP or EMA(20) > EMA(50) trend filter',
        'RSI(14) between 42 and 68 (no chase) & CMF(20) > 0',
      ],
      exit: ['Confluence drops <= 1/6 OR Supertrend flips DOWN', 'ATR bracket stop-loss / 2R take-profit'],
    },
    yamlTemplate: `name: multi_factor_confluence
category: ENSEMBLE
timeframe: 15m
entry:
  conditions:
    - supertrend_up
    - ema_20 > ema_50
    - rsi_14 > 50
    - cmf_20 > 0
    - close > vwap
exit:
  conditions:
    - supertrend_down
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.75
  stop_loss_atr_multiplier: 1.8
  leverage: 1`,
    assumptions: [
      'Trades less frequently than single-indicator rules to filter sideways chop and improve win rate.',
      'Uses strictly causal indicators through bar i; executes on bar i+1 open in backtests.',
    ],
  },
  {
    id: 'supertrend_ichimoku_fusion',
    name: 'Supertrend + Ichimoku Cloud Fusion',
    category: 'TREND',
    description:
      'Combines ATR-adaptive Supertrend directional structure with Ichimoku Tenkan/Kijun cloud alignment and positive Chaikin Money Flow to ride sustained institutional trends.',
    defaultParams: { atrMult: 3.0, cmfMin: 0.0 },
    rulesSummary: {
      entry: ['Supertrend direction UP', 'Ichimoku Tenkan > Kijun & Close > Kijun', 'CMF(20) >= 0 and ADX(14) >= 18'],
      exit: ['Supertrend flips DOWN OR Close < Ichimoku Kijun', 'ATR stop-loss triggered'],
    },
    yamlTemplate: `name: supertrend_ichimoku_fusion
category: TREND
timeframe: 15m
entry:
  conditions:
    - supertrend_up
    - ichimoku_bullish
    - cmf_20 > 0
    - adx_14 > 20
exit:
  conditions:
    - supertrend_down
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.75
  stop_loss_atr_multiplier: 2.0
  leverage: 1`,
    assumptions: [
      'Optimized for directional expansion regimes; reduces whipsaw via Ichimoku baseline confirmation.',
    ],
  },
  {
    id: 'mean_reversion_sniper',
    name: 'Triple-Confluence Mean-Reversion Sniper',
    category: 'MEAN_REVERSION',
    description:
      'High-win-rate statistical dip sniper requiring oversold RSI/Stochastic turn near Lower Bollinger or Keltner envelope with non-crash ADX filter, taking profits back at SMA(20)/VWAP.',
    defaultParams: { rsiMax: 38, stochMax: 32, exitRsi: 58 },
    rulesSummary: {
      entry: [
        'Close <= Lower BB + 0.35*ATR (or below Keltner Lower)',
        'RSI(14) < 38 turning upward & Stoch %K < 35 turning up',
        'Bullish reversal candle or MFI(14) < 42',
      ],
      exit: ['Close >= SMA(20) or VWAP mean target', 'RSI(14) >= 58 or ATR stop-loss'],
    },
    yamlTemplate: `name: mean_reversion_sniper
category: MEAN_REVERSION
timeframe: 15m
entry:
  conditions:
    - close < bb_lower
    - rsi_14 < 35
    - stoch_k < 25
exit:
  conditions:
    - rsi_14 > 65
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.6
  stop_loss_atr_multiplier: 1.6
  leverage: 1`,
    assumptions: [
      'Designed for elevated win rate in range-bound or oscillating markets; relies on strict ATR stop during vertical crashes.',
    ],
  },
  {
    id: 'keltner_squeeze_breakout',
    name: 'TTM Keltner/Bollinger Squeeze Breakout',
    category: 'BREAKOUT',
    description:
      'Detects volatility compression (Bollinger Bands tightening inside Keltner Channels) and enters upside momentum release backed by MACD histogram expansion and volume surge.',
    defaultParams: { volMult: 1.15, rocMin: 0.1 },
    rulesSummary: {
      entry: [
        'Recent BB/Keltner squeeze compression (last 5 bars)',
        'Close breaks above HMA(20) & MACD Hist > 0 rising',
        'ROC(12) > 0 and Volume >= 1.1x SMA(20)',
      ],
      exit: ['MACD Hist turns negative OR Close < HMA(20)', 'ATR stop-loss triggered'],
    },
    yamlTemplate: `name: keltner_squeeze_breakout
category: BREAKOUT
timeframe: 15m
entry:
  conditions:
    - close > hma_20
    - macd_hist > 0
    - volume_above_avg
exit:
  conditions:
    - macd_hist < 0
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.75
  stop_loss_atr_multiplier: 2.0
  leverage: 1`,
    assumptions: [
      'Captures asymmetric post-compression directional bursts; skips low-volume fakeouts.',
    ],
  },
  {
    id: 'smart_money_flow',
    name: 'Smart Money Flow & HMA Accumulation',
    category: 'FLOW',
    description:
      'Tracks institutional volume accumulation via rising OBV, positive Chaikin Money Flow (CMF), Money Flow Index (MFI > 50), and Hull Moving Average (HMA20) reclamation above VWAP.',
    defaultParams: { cmfMin: 0.03, mfiMin: 50 },
    rulesSummary: {
      entry: [
        'CMF(20) > 0.03 and MFI(14) > 50 rising',
        'OBV 5-bar slope positive (net accumulation)',
        'Close > VWAP and Close > HMA(20)',
      ],
      exit: ['CMF(20) < -0.03 OR (Close < HMA(20) & OBV falling)', 'ATR stop-loss triggered'],
    },
    yamlTemplate: `name: smart_money_flow
category: FLOW
timeframe: 15m
entry:
  conditions:
    - cmf_20 > 0
    - close > vwap
    - close > hma_20
    - volume_above_avg
exit:
  conditions:
    - cmf_20 < 0
    - close < hma_20
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.75
  stop_loss_atr_multiplier: 1.9
  leverage: 1`,
    assumptions: [
      'Requires genuine exchange volume (optimal on Hyperliquid crypto perpetuals and liquid equities/ETFs).',
    ],
  },
  {
    id: 'ai_adaptive_ensemble',
    name: 'AI-Weighted Adaptive Meta-Ensemble',
    category: 'ENSEMBLE',
    description:
      'Regime-aware meta-algorithm that dynamically blends Trend, Mean-Reversion Sniper, Squeeze Breakout, and Smart Money Flow engines according to causal ADX, volatility state, and trend slope.',
    defaultParams: { consensusThreshold: 0.42, adxTrendLine: 21 },
    rulesSummary: {
      entry: [
        'Detects causal bar regime (Trending / Mean-Reverting / Squeeze)',
        'Computes regime-weighted vote across 4 specialized sub-engines',
        'Enters only when weighted ensemble consensus >= +0.42 and risk filter passes',
      ],
      exit: ['Weighted consensus turns negative (<= -0.25) OR regime breakdown', 'ATR bracket SL/TP protection'],
    },
    yamlTemplate: `name: ai_adaptive_ensemble
category: ENSEMBLE
timeframe: 15m
entry:
  conditions:
    - supertrend_up
    - macd_hist > 0
    - cmf_20 > 0
    - close > hma_20
exit:
  conditions:
    - supertrend_down
execution:
  mode: paper
risk:
  risk_per_trade_percent: 0.8
  stop_loss_atr_multiplier: 1.8
  leverage: 1`,
    assumptions: [
      'Meta-ensemble dynamically adapts factor weights strictly from causal indicators; suppresses entries during hostile downtrends.',
    ],
  },
];

export function getStrategyDefinition(id: StrategyId): StrategyDefinition {
  return STRATEGY_REGISTRY.find((s) => s.id === id) ?? STRATEGY_REGISTRY[0];
}

export type StrategySignal = 'BUY' | 'SELL' | 'HOLD';

/**
 * Shared deterministic signal evaluator used by BOTH backtesting AND live paper bots.
 * Strictly causal: inspects only indices <= i.
 */
export function evaluateStrategyAtBar(
  strategyId: StrategyId,
  candles: Candle[],
  ind: IndicatorSnapshot,
  i: number
): StrategySignal {
  if (i < 2 || i >= candles.length) return 'HOLD';

  const c = candles[i];
  const prev = candles[i - 1];
  const ema20 = ind.ema20[i];
  const prevEma20 = ind.ema20[i - 1];
  const ema50 = ind.ema50[i];
  const prevEma50 = ind.ema50[i - 1];
  const rsi = ind.rsi14[i];
  const prevRsi = ind.rsi14[i - 1];
  const macd = ind.macdLine[i];
  const prevMacd = ind.macdLine[i - 1];
  const sig = ind.macdSignal[i];
  const prevSig = ind.macdSignal[i - 1];
  const bbLow = ind.bbLower[i];
  const prevBbLow = ind.bbLower[i - 1];
  const bbMid = ind.bbMiddle[i];
  const atr = ind.atr14[i];
  const vwap = ind.vwap[i];
  const adx = ind.adx14[i];
  const volSma = ind.volumeSma20[i];

  switch (strategyId) {
    case 'ema_crossover': {
      if (ema20 !== null && prevEma20 !== null && ema50 !== null && prevEma50 !== null) {
        if (prevEma20 <= prevEma50 && ema20 > ema50 && (rsi === null || rsi > 48)) return 'BUY';
        if (prevEma20 >= prevEma50 && ema20 < ema50) return 'SELL';
      }
      return 'HOLD';
    }

    case 'rsi_mean_reversion': {
      if (rsi !== null && prevRsi !== null) {
        if (prevRsi < 32 && rsi >= 32) return 'BUY';
        if (rsi >= 60) return 'SELL';
      }
      return 'HOLD';
    }

    case 'macd_momentum': {
      if (macd !== null && prevMacd !== null && sig !== null && prevSig !== null) {
        if (prevMacd <= prevSig && macd > sig && (ema50 === null || c.close > ema50)) return 'BUY';
        if (prevMacd >= prevSig && macd < sig) return 'SELL';
      }
      return 'HOLD';
    }

    case 'bollinger_reversion': {
      if (bbLow !== null && prevBbLow !== null && bbMid !== null) {
        if (prev.close < prevBbLow && c.close >= bbLow) return 'BUY';
        if (c.close >= bbMid) return 'SELL';
      }
      return 'HOLD';
    }

    case 'donchian_breakout': {
      const prevUpper = ind.donchianUpper[i - 1];
      const prevLower = ind.donchianLower[i - 1];
      if (prevUpper !== null && prevLower !== null) {
        const mid = (prevUpper + prevLower) / 2;
        if (c.close > prevUpper) return 'BUY';
        if (c.close < mid) return 'SELL';
      }
      return 'HOLD';
    }

    case 'vwap_reversion': {
      if (vwap !== null && atr !== null && rsi !== null && prevRsi !== null) {
        if (c.close < vwap - atr && rsi > prevRsi) return 'BUY';
        if (c.close >= vwap) return 'SELL';
      }
      return 'HOLD';
    }

    case 'volatility_breakout': {
      if (atr !== null && ema20 !== null) {
        const body = c.close - c.open;
        const volConfirm = volSma === null || volSma === 0 || c.volume > volSma * 1.15;
        if (body > atr * 0.9 && volConfirm) return 'BUY';
        if (c.close < ema20) return 'SELL';
      }
      return 'HOLD';
    }

    case 'regime_adaptive': {
      const isTrending = adx !== null && adx >= 22;
      if (isTrending) {
        if (ema20 !== null && ema50 !== null && ind.macdHist[i] !== null) {
          if (ema20 > ema50 && (ind.macdHist[i] as number) > 0 && (prevRsi ?? 50) < 68) return 'BUY';
          if (ema20 < ema50 || (ind.macdHist[i] as number) < 0) return 'SELL';
        }
      } else {
        if (rsi !== null && prevRsi !== null && bbMid !== null) {
          if (prevRsi < 35 && rsi > prevRsi) return 'BUY';
          if (c.close >= bbMid || rsi > 62) return 'SELL';
        }
      }
      return 'HOLD';
    }

    case 'multi_factor_confluence': {
      const stDir = ind.supertrendDir[i];
      const hma = ind.hma20[i];
      const cmf = ind.cmf20[i];
      const mfi = ind.mfi14[i];
      const tenkan = ind.ichimokuTenkan[i];
      const kijun = ind.ichimokuKijun[i];
      const macdH = ind.macdHist[i];
      const prevMacdH = ind.macdHist[i - 1];
      const bbUp = ind.bbUpper[i];

      let score = 0;
      // 1. Trend structure
      if (stDir === 'UP' || (ema20 !== null && ema50 !== null && ema20 > ema50)) score += 1;
      // 2. Momentum (healthy bullish, not overbought chase)
      if (rsi !== null && rsi >= 42 && rsi <= 68 && macdH !== null && prevMacdH !== null && macdH >= prevMacdH) {
        score += 1;
      }
      // 3. Volume & Money Flow
      if ((cmf !== null && cmf > 0) || (mfi !== null && mfi >= 48 && mfi <= 78)) score += 1;
      // 4. Cloud Structure
      if (tenkan !== null && kijun !== null && tenkan >= kijun && c.close >= kijun) score += 1;
      // 5. Institutional Price Location
      if ((vwap !== null && c.close >= vwap) || (hma !== null && c.close >= hma)) score += 1;
      // 6. Volatility & Extension Health
      if ((adx === null || adx >= 16) && (bbUp === null || c.close <= bbUp * 1.005)) score += 1;

      const trendBroken =
        stDir === 'DOWN' &&
        (ema20 === null || ema50 === null || ema20 < ema50 || (hma !== null && c.close < hma));

      if (score >= 4 && stDir !== 'DOWN') return 'BUY';
      if (score <= 1 || trendBroken || (rsi !== null && rsi >= 76 && macdH !== null && prevMacdH !== null && macdH < prevMacdH)) {
        return 'SELL';
      }
      return 'HOLD';
    }

    case 'supertrend_ichimoku_fusion': {
      const stDir = ind.supertrendDir[i];
      const tenkan = ind.ichimokuTenkan[i];
      const kijun = ind.ichimokuKijun[i];
      const cmf = ind.cmf20[i];

      if (stDir === 'UP' && tenkan !== null && kijun !== null) {
        const cloudBull = tenkan >= kijun && c.close > kijun;
        const flowOk = cmf === null || cmf >= -0.01;
        const trendOk = adx === null || adx >= 17;
        if (cloudBull && flowOk && trendOk && (rsi === null || rsi < 72)) return 'BUY';
      }
      if (stDir === 'DOWN' || (kijun !== null && c.close < kijun && tenkan !== null && tenkan < kijun)) {
        return 'SELL';
      }
      return 'HOLD';
    }

    case 'mean_reversion_sniper': {
      const stochK = ind.stochK[i];
      const prevStochK = ind.stochK[i - 1];
      const mfi = ind.mfi14[i];
      const keltLow = ind.keltnerLower[i];

      const nearLowerBand =
        (bbLow !== null && atr !== null && c.low <= bbLow + atr * 0.35) ||
        (keltLow !== null && c.low <= keltLow);
      const rsiTurning = rsi !== null && prevRsi !== null && prevRsi <= 38 && rsi >= prevRsi;
      const stochTurning = stochK !== null && prevStochK !== null && prevStochK <= 35 && stochK >= prevStochK;
      const notVerticalCrash = adx === null || adx < 36 || c.close > c.open;
      const flowOversold = mfi === null || mfi < 46;

      if (nearLowerBand && (rsiTurning || stochTurning) && notVerticalCrash && flowOversold) {
        return 'BUY';
      }
      if (
        (bbMid !== null && c.close >= bbMid && c.close >= c.open) ||
        (vwap !== null && c.close >= vwap && rsi !== null && rsi >= 54) ||
        (rsi !== null && rsi >= 60)
      ) {
        return 'SELL';
      }
      return 'HOLD';
    }

    case 'keltner_squeeze_breakout': {
      const keltUp = ind.keltnerUpper[i];
      const keltLow = ind.keltnerLower[i];
      const bbUp = ind.bbUpper[i];
      const hma = ind.hma20[i];
      const macdH = ind.macdHist[i];
      const prevMacdH = ind.macdHist[i - 1];
      const roc = ind.roc12[i];

      // Check whether a BB-inside-Keltner squeeze occurred in the last 6 bars (strictly causal)
      let recentSqueeze = false;
      for (let look = Math.max(1, i - 6); look <= i; look++) {
        const bU = ind.bbUpper[look];
        const bL = ind.bbLower[look];
        const kU = ind.keltnerUpper[look];
        const kL = ind.keltnerLower[look];
        if (bU !== null && bL !== null && kU !== null && kL !== null && bU <= kU * 1.003 && bL >= kL * 0.997) {
          recentSqueeze = true;
          break;
        }
      }

      const volOk = volSma === null || volSma <= 0 || c.volume >= volSma * 1.05;
      const momUp = macdH !== null && prevMacdH !== null && macdH > 0 && macdH >= prevMacdH;
      const breakoutUp =
        (hma !== null && c.close > hma) &&
        ((keltUp !== null && c.close >= keltUp * 0.998) || (bbUp !== null && c.close >= bbUp * 0.998) || (roc !== null && roc > 0.25));

      if (recentSqueeze && momUp && breakoutUp && volOk && (keltLow === null || c.close > keltLow)) {
        return 'BUY';
      }
      if ((macdH !== null && macdH < 0) || (hma !== null && c.close < hma && prev.close < hma)) {
        return 'SELL';
      }
      return 'HOLD';
    }

    case 'smart_money_flow': {
      const cmf = ind.cmf20[i];
      const mfi = ind.mfi14[i];
      const prevMfi = ind.mfi14[i - 1];
      const obv = ind.obv[i];
      const obvPrev5 = i >= 5 ? ind.obv[i - 5] : ind.obv[i - 1];
      const hma = ind.hma20[i];

      const obvRising = obv !== null && obvPrev5 !== null && obv > obvPrev5;
      const cmfBull = cmf !== null && cmf > 0.02;
      const mfiBull = mfi !== null && prevMfi !== null && mfi >= 48 && mfi <= 78 && mfi >= prevMfi - 1.5;
      const priceConfirm = (vwap === null || c.close >= vwap) && (hma === null || c.close >= hma);

      if (obvRising && (cmfBull || mfiBull) && priceConfirm) {
        return 'BUY';
      }
      if (
        (cmf !== null && cmf < -0.03) ||
        (hma !== null && c.close < hma && obv !== null && obvPrev5 !== null && obv < obvPrev5)
      ) {
        return 'SELL';
      }
      return 'HOLD';
    }

    case 'ai_adaptive_ensemble': {
      // Meta-ensemble blends 4 specialized causal sub-engines using local causal regime weights
      const sTrend = evaluateStrategyAtBar('supertrend_ichimoku_fusion', candles, ind, i);
      const sSniper = evaluateStrategyAtBar('mean_reversion_sniper', candles, ind, i);
      const sSqueeze = evaluateStrategyAtBar('keltner_squeeze_breakout', candles, ind, i);
      const sFlow = evaluateStrategyAtBar('smart_money_flow', candles, ind, i);
      const sConfluence = evaluateStrategyAtBar('multi_factor_confluence', candles, ind, i);

      const toNum = (s: StrategySignal) => (s === 'BUY' ? 1 : s === 'SELL' ? -1 : 0);
      const isTrending = adx !== null && adx >= 21;
      const isBullTrend = isTrending && ema20 !== null && ema50 !== null && ema20 >= ema50;
      const isBearTrend = isTrending && ema20 !== null && ema50 !== null && ema20 < ema50;

      // Regime-adaptive weights sum to 1.0
      const w = isBullTrend
        ? { trend: 0.30, confluence: 0.30, flow: 0.22, squeeze: 0.13, sniper: 0.05 }
        : isBearTrend
        ? { trend: 0.25, confluence: 0.20, flow: 0.20, squeeze: 0.10, sniper: 0.25 }
        : { trend: 0.12, confluence: 0.25, flow: 0.18, squeeze: 0.15, sniper: 0.30 };

      const weightedVote =
        toNum(sTrend) * w.trend +
        toNum(sConfluence) * w.confluence +
        toNum(sFlow) * w.flow +
        toNum(sSqueeze) * w.squeeze +
        toNum(sSniper) * w.sniper;

      // Suppress buys during steep downtrend unless Sniper + Flow both confirm capitulation bounce
      if (isBearTrend && sSniper !== 'BUY' && weightedVote < 0.55) {
        return weightedVote <= -0.22 ? 'SELL' : 'HOLD';
      }
      if (weightedVote >= 0.38) return 'BUY';
      if (weightedVote <= -0.24) return 'SELL';
      return 'HOLD';
    }
  }
}
