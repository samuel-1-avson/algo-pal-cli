import type {
  AlgoBenchmarkRow,
  AlgoFactorScore,
  Candle,
  IndicatorSnapshot,
  MarketPredictionBrief,
  OrderBookSnapshot,
  ProviderId,
  StrategyId,
  Timeframe,
  TradeExecutionBlueprint,
} from '../types';
import { runHistoricalBacktest } from './backtest';
import { computeIndicatorSnapshot } from './indicators';
import { STRATEGY_REGISTRY, evaluateStrategyAtBar } from './strategies';

function clamp(v: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, v));
}

function scoreToBias(score: number): 'BULLISH' | 'BEARISH' | 'NEUTRAL' {
  if (score >= 18) return 'BULLISH';
  if (score <= -18) return 'BEARISH';
  return 'NEUTRAL';
}

/**
 * Computes 6 transparent, strictly causal market intelligence factors (-100 to +100).
 */
export function computeSixFactorScores(
  candles: Candle[],
  ind: IndicatorSnapshot,
  orderBook?: OrderBookSnapshot | null
): AlgoFactorScore[] {
  const n = candles.length;
  const last = candles[n - 1];
  const prev = n >= 2 ? candles[n - 2] : last;
  const L = ind.latest;

  // 1. Trend Structure
  let trend = 0;
  const trendNotes: string[] = [];
  if (L.ema20 !== null && L.ema50 !== null && L.ema50 > 0) {
    const spreadPct = ((L.ema20 - L.ema50) / L.ema50) * 100;
    trend += clamp(spreadPct * 28, -40, 40);
    trendNotes.push(L.ema20 >= L.ema50 ? 'EMA20>50' : 'EMA20<50');
  }
  if (L.supertrendDir === 'UP') {
    trend += 30;
    trendNotes.push('ST UP');
  } else if (L.supertrendDir === 'DOWN') {
    trend -= 30;
    trendNotes.push('ST DOWN');
  }
  if (L.ichimokuTenkan !== null && L.ichimokuKijun !== null) {
    trend += L.ichimokuTenkan >= L.ichimokuKijun ? 18 : -18;
    trendNotes.push(L.ichimokuTenkan >= L.ichimokuKijun ? 'Cloud Bull' : 'Cloud Bear');
  }
  if (L.hma20 !== null) {
    trend += last.close >= L.hma20 ? 12 : -12;
  }
  trend = Math.round(clamp(trend, -100, 100));

  // 2. Momentum Impulse
  let momentum = 0;
  const momNotes: string[] = [];
  if (L.rsi14 !== null) {
    // Healthy bullish momentum 50..68, extreme >75 cools slightly
    if (L.rsi14 >= 50 && L.rsi14 <= 72) momentum += (L.rsi14 - 50) * 1.9;
    else if (L.rsi14 > 72) momentum += 25;
    else if (L.rsi14 < 50 && L.rsi14 >= 30) momentum -= (50 - L.rsi14) * 1.9;
    else momentum -= 25;
    momNotes.push(`RSI ${L.rsi14.toFixed(1)}`);
  }
  const macdNow = ind.macdHist[n - 1];
  const macdPrev = n >= 2 ? ind.macdHist[n - 2] : null;
  if (macdNow !== null) {
    momentum += macdNow > 0 ? 22 : -22;
    if (macdPrev !== null) {
      momentum += macdNow > macdPrev ? 16 : -16;
    }
    momNotes.push(macdNow >= 0 ? 'MACD+' : 'MACD-');
  }
  if (L.roc12 !== null) {
    momentum += clamp(L.roc12 * 14, -22, 22);
    momNotes.push(`ROC ${L.roc12 >= 0 ? '+' : ''}${L.roc12.toFixed(2)}%`);
  }
  momentum = Math.round(clamp(momentum, -100, 100));

  // 3. Volume & Smart Money Flow
  let flow = 0;
  const flowNotes: string[] = [];
  if (L.cmf20 !== null) {
    flow += clamp(L.cmf20 * 240, -45, 45);
    flowNotes.push(`CMF ${L.cmf20 >= 0 ? '+' : ''}${L.cmf20.toFixed(2)}`);
  }
  if (L.mfi14 !== null) {
    flow += clamp((L.mfi14 - 50) * 1.2, -30, 30);
    flowNotes.push(`MFI ${L.mfi14.toFixed(0)}`);
  }
  const obvNow = ind.obv[n - 1];
  const obvPrev5 = n >= 6 ? ind.obv[n - 6] : ind.obv[0];
  if (obvNow !== null && obvPrev5 !== null && obvNow !== obvPrev5) {
    flow += obvNow > obvPrev5 ? 20 : -20;
    flowNotes.push(obvNow > obvPrev5 ? 'OBV Accum' : 'OBV Dist');
  }
  if (L.volumeRatio !== null && L.volumeRatio > 1.2) {
    flow += last.close >= prev.close ? 10 : -10;
    flowNotes.push(`Vol ${L.volumeRatio.toFixed(1)}x`);
  }
  flow = Math.round(clamp(flow, -100, 100));

  // 4. Volatility & Squeeze State
  let volScore = 0;
  const volNotes: string[] = [];
  const inSqueeze =
    L.bbUpper !== null &&
    L.bbLower !== null &&
    L.keltnerUpper !== null &&
    L.keltnerLower !== null &&
    L.bbUpper <= L.keltnerUpper * 1.003 &&
    L.bbLower >= L.keltnerLower * 0.997;

  if (L.adx14 !== null) {
    const dirSign = L.ema20 !== null && L.ema50 !== null && L.ema20 < L.ema50 ? -1 : 1;
    if (L.adx14 >= 22) {
      volScore += dirSign * clamp((L.adx14 - 16) * 2.2, 15, 55);
      volNotes.push(`ADX ${L.adx14.toFixed(0)} Strong`);
    } else {
      volNotes.push(`ADX ${L.adx14.toFixed(0)} Range`);
    }
  }
  if (inSqueeze) {
    volScore += momentum >= 0 ? 22 : -22;
    volNotes.push('TTM Squeeze');
  } else if (L.atrPct !== null) {
    volNotes.push(`ATR ${L.atrPct.toFixed(2)}%`);
  }
  volScore = Math.round(clamp(volScore, -100, 100));

  // 5. Mean-Reversion / Location Edge
  let meanRev = 0;
  const mrNotes: string[] = [];
  if (L.zScore20 !== null) {
    // Oversold negative Z-score leans bullish reversion; overextended positive Z leans cautious
    meanRev += clamp(-L.zScore20 * 28, -55, 55);
    mrNotes.push(`Z ${L.zScore20 >= 0 ? '+' : ''}${L.zScore20.toFixed(2)}σ`);
  }
  if (L.vwap !== null && L.atr14 !== null && L.atr14 > 0) {
    const vwapDistAtr = (last.close - L.vwap) / L.atr14;
    if (vwapDistAtr < -1.0) meanRev += 22;
    else if (vwapDistAtr > 1.8) meanRev -= 22;
    else meanRev += vwapDistAtr >= 0 ? 8 : -8;
    mrNotes.push(last.close >= L.vwap ? '>VWAP' : '<VWAP');
  }
  if (L.stochK !== null) {
    if (L.stochK < 25) meanRev += 20;
    else if (L.stochK > 80) meanRev -= 20;
    mrNotes.push(`Stoch ${L.stochK.toFixed(0)}`);
  }
  meanRev = Math.round(clamp(meanRev, -100, 100));

  // 6. Live Order Book Microstructure
  let obScore = 0;
  let obSummary = 'L2 unavailable · candle-only';
  if (orderBook && orderBook.status === 'LIVE' && orderBook.imbalanceRatio !== null) {
    obScore = Math.round(clamp(orderBook.imbalanceRatio * 100, -100, 100));
    const bidPct = Math.round(((orderBook.imbalanceRatio + 1) / 2) * 100);
    const spreadStr =
      orderBook.spreadBps !== null ? `${orderBook.spreadBps.toFixed(1)}bps` : '--';
    obSummary = `Bids ${bidPct}% · Spread ${spreadStr}`;
  }

  return [
    {
      id: 'TREND',
      label: 'Trend Structure',
      score: trend,
      bias: scoreToBias(trend),
      summary: trendNotes.slice(0, 3).join(' · ') || 'Neutral trend',
    },
    {
      id: 'MOMENTUM',
      label: 'Momentum Impulse',
      score: momentum,
      bias: scoreToBias(momentum),
      summary: momNotes.slice(0, 3).join(' · ') || 'Flat impulse',
    },
    {
      id: 'FLOW',
      label: 'Smart Money Flow',
      score: flow,
      bias: scoreToBias(flow),
      summary: flowNotes.slice(0, 3).join(' · ') || 'Balanced flow',
    },
    {
      id: 'VOLATILITY',
      label: 'Volatility & Squeeze',
      score: volScore,
      bias: scoreToBias(volScore),
      summary: volNotes.slice(0, 2).join(' · ') || 'Normal vol',
    },
    {
      id: 'MEAN_REVERSION',
      label: 'Location & Reversion',
      score: meanRev,
      bias: scoreToBias(meanRev),
      summary: mrNotes.slice(0, 3).join(' · ') || 'At mean',
    },
    {
      id: 'ORDERBOOK',
      label: 'L2 Order Book',
      score: obScore,
      bias: scoreToBias(obScore),
      summary: obSummary,
    },
  ];
}

/**
 * Computes a transparent 0-100 composite edge score for ranking an algorithm on historical candles.
 * Rewards genuine win rate, profit factor, risk-adjusted return (Sharpe), low drawdown, and statistical trade activity.
 */
export function computeAlgoCompositeScore(metrics: {
  winRatePct: number;
  profitFactor: number;
  sharpeRatio: number;
  totalReturnPct: number;
  maxDrawdownPct: number;
  totalTrades: number;
}): number {
  if (metrics.totalTrades === 0) {
    // Neutral low-conviction score when an algo stayed 100% flat in this regime
    return 32;
  }

  const winComponent = clamp(metrics.winRatePct / 100, 0, 1) * 34; // up to 34 pts
  const pfClamped = clamp(Math.min(metrics.profitFactor, 4.0) / 2.5, 0, 1);
  const pfComponent = pfClamped * 24; // up to 24 pts
  const sharpeComponent = clamp((metrics.sharpeRatio + 1) / 4, 0, 1) * 20; // up to 20 pts
  const returnComponent = clamp((metrics.totalReturnPct + 5) / 15, 0, 1) * 12; // up to 12 pts
  const ddPenalty = clamp(metrics.maxDrawdownPct * 1.4, 0, 20); // up to -20 pts
  const sampleConfidence = metrics.totalTrades >= 3 ? 10 : metrics.totalTrades * 3; // up to 10 pts

  return Math.round(
    clamp(winComponent + pfComponent + sharpeComponent + returnComponent + sampleConfidence - ddPenalty, 5, 98)
  );
}

/**
 * Runs a full causal tournament across ALL 14 built-in algorithms on the provided market candles.
 */
export function evaluateAllAlgorithmsOnMarket(params: {
  symbol: string;
  timeframe: Timeframe;
  candles: Candle[];
  provider: ProviderId;
  indicators?: IndicatorSnapshot;
}): AlgoBenchmarkRow[] {
  const { symbol, timeframe, candles, provider } = params;
  const ind = params.indicators ?? computeIndicatorSnapshot(candles);
  const lastIdx = candles.length - 1;

  const rows: AlgoBenchmarkRow[] = STRATEGY_REGISTRY.map((strat) => {
    const liveSignal = evaluateStrategyAtBar(strat.id, candles, ind, lastIdx);
    const bt = runHistoricalBacktest(
      {
        symbol,
        timeframe,
        strategyId: strat.id,
        initialCapital: 100_000,
        feeBps: 4,
        slippageBps: 3,
        riskPerTradePct: 0.75,
        stopLossAtrMult: 1.8,
      },
      candles,
      provider
    );

    const m = bt.metrics;
    const compositeScore = computeAlgoCompositeScore(m);
    const conviction =
      liveSignal === 'HOLD'
        ? Math.round(clamp(compositeScore * 0.55, 15, 65))
        : Math.round(clamp(compositeScore * 0.8 + (m.winRatePct >= 50 ? 15 : 5), 25, 95));

    const rationale =
      m.totalTrades === 0
        ? `Stayed flat (0 setups) in ${ind.regime.classification.replace(/_/g, ' ').toLowerCase()} regime.`
        : `${m.winRatePct.toFixed(0)}% win rate over ${m.totalTrades} causal trade${m.totalTrades === 1 ? '' : 's'} (PF ${Math.min(9.99, m.profitFactor).toFixed(2)}, DD ${m.maxDrawdownPct.toFixed(1)}%).`;

    return {
      strategyId: strat.id,
      name: strat.name,
      category: strat.category,
      liveSignal,
      conviction,
      winRatePct: Number(m.winRatePct.toFixed(1)),
      profitFactor: Number(Math.min(9.99, m.profitFactor).toFixed(2)),
      totalReturnPct: Number(m.totalReturnPct.toFixed(2)),
      sharpeRatio: Number(clamp(m.sharpeRatio, -9.99, 9.99).toFixed(2)),
      maxDrawdownPct: Number(m.maxDrawdownPct.toFixed(2)),
      totalTrades: m.totalTrades,
      expectancyUsd: Number(m.expectancy.toFixed(2)),
      compositeScore,
      rationale,
    };
  });

  // Sort by highest verified composite edge score, then win rate, then Sharpe
  return rows.sort(
    (a, b) =>
      b.compositeScore - a.compositeScore ||
      b.winRatePct - a.winRatePct ||
      b.sharpeRatio - a.sharpeRatio
  );
}

/**
 * Generates an actionable, strictly causal Market Prediction Brief & Bracket Trade Blueprint
 * synthesizing all 14 algorithms, 6 market factors, and live order-book microstructure.
 */
export function generateMarketPrediction(params: {
  symbol: string;
  timeframe: Timeframe;
  candles: Candle[];
  provider: ProviderId;
  orderBook?: OrderBookSnapshot | null;
}): MarketPredictionBrief {
  const { symbol, timeframe, candles, provider, orderBook } = params;
  if (candles.length < 35) {
    throw new Error(
      `Insufficient candles for ${symbol} ${timeframe} (${candles.length} received, minimum 35 required).`
    );
  }

  const ind = computeIndicatorSnapshot(candles);
  const factors = computeSixFactorScores(candles, ind, orderBook);
  const algorithms = evaluateAllAlgorithmsOnMarket({
    symbol,
    timeframe,
    candles,
    provider,
    indicators: ind,
  });

  const lastPrice = candles[candles.length - 1].close;
  const atr14 = ind.latest.atr14 ?? lastPrice * 0.012;

  // Regime-aware weighted 14-algo consensus:
  // In trending regimes, mean-reversion take-profit SELL exits carry reduced weight vs Trend/Flow/Ensemble engines;
  // in range/mean-reverting regimes, Mean-Reversion & Ensemble engines lead.
  const isTrendRegime =
    ind.regime.classification === 'TRENDING_UP' ||
    ind.regime.classification === 'TRENDING_DOWN';
  const isRangeRegime =
    ind.regime.classification === 'RANGE_BOUND' ||
    ind.regime.classification === 'MEAN_REVERTING';

  let buyCount = 0;
  let sellCount = 0;
  let holdCount = 0;
  let weightedSum = 0;
  let totalWeight = 0;

  for (const row of algorithms) {
    const baseW = Math.max(0.25, row.compositeScore / 50);
    let regimeFit = 1.0;
    if (isTrendRegime && row.category === 'MEAN_REVERSION') {
      regimeFit = 0.25;
    } else if (isRangeRegime && row.category === 'MEAN_REVERSION') {
      regimeFit = 1.25;
    } else if (isRangeRegime && row.category === 'TREND') {
      regimeFit = 0.55;
    } else if (row.category === 'ENSEMBLE') {
      regimeFit = 1.25;
    }

    const w = baseW * regimeFit;
    totalWeight += w;
    if (row.liveSignal === 'BUY') {
      buyCount++;
      weightedSum += w;
    } else if (row.liveSignal === 'SELL') {
      sellCount++;
      weightedSum -= w;
    } else {
      holdCount++;
    }
  }
  const weightedConsensus = totalWeight > 0 ? weightedSum / totalWeight : 0; // -1..+1

  // Blend continuous 6-factor market state (68%) with regime-weighted 14-algo consensus (32%)
  const hasOrderBook = orderBook?.status === 'LIVE' && orderBook.imbalanceRatio !== null;
  const factorWeights: Record<AlgoFactorScore['id'], number> = hasOrderBook
    ? { TREND: 0.28, MOMENTUM: 0.23, FLOW: 0.20, VOLATILITY: 0.10, MEAN_REVERSION: 0.09, ORDERBOOK: 0.10 }
    : { TREND: 0.30, MOMENTUM: 0.25, FLOW: 0.22, VOLATILITY: 0.12, MEAN_REVERSION: 0.11, ORDERBOOK: 0 };

  const factorComposite = factors.reduce(
    (acc, f) => acc + f.score * (factorWeights[f.id] ?? 0),
    0
  ); // -100..+100

  const compositeScore = Math.round(
    clamp(factorComposite * 0.68 + weightedConsensus * 100 * 0.32, -100, 100)
  );

  const direction: MarketPredictionBrief['direction'] =
    compositeScore >= 16 ? 'BULLISH' : compositeScore <= -16 ? 'BEARISH' : 'NEUTRAL';

  // Calibrated confidence: aligned factors + consensus strength, capped honestly at 90%
  const alignedFactors = factors.filter(
    (f) => (direction === 'BULLISH' && f.score > 10) || (direction === 'BEARISH' && f.score < -10)
  ).length;
  const rawConfidence =
    direction === 'NEUTRAL'
      ? 48 - Math.abs(compositeScore) * 0.4
      : 46 + Math.abs(compositeScore) * 0.38 + alignedFactors * 3.2;
  const confidencePct = Math.round(clamp(rawConfidence, 32, 90));

  // ATR-calibrated Bracket Trade Blueprint
  const stopDist = Math.max(atr14 * 1.8, lastPrice * 0.004);
  const action: TradeExecutionBlueprint['action'] =
    direction === 'BULLISH' && confidencePct >= 56
      ? 'BUY'
      : direction === 'BEARISH' && confidencePct >= 56
      ? 'SELL'
      : 'WAIT';

  const isLongPlan = action !== 'SELL';
  const stopLossPrice = isLongPlan
    ? Math.max(0.000001, lastPrice - stopDist)
    : lastPrice + stopDist;
  const takeProfit1Price = isLongPlan
    ? lastPrice + stopDist * 1.5
    : Math.max(0.000001, lastPrice - stopDist * 1.5);
  const takeProfit2Price = isLongPlan
    ? lastPrice + stopDist * 2.5
    : Math.max(0.000001, lastPrice - stopDist * 2.5);

  const suggestedRiskPct = confidencePct >= 74 ? 1.0 : confidencePct >= 62 ? 0.75 : 0.5;
  const topAlgorithm = algorithms[0];

  const invalidationNote = isLongPlan
    ? `Bullish thesis invalidates on close below ${stopLossPrice.toFixed(lastPrice < 10 ? 4 : 2)} (1.8x ATR stop) or Supertrend flip DOWN.`
    : `Bearish thesis invalidates on reclaim above ${stopLossPrice.toFixed(lastPrice < 10 ? 4 : 2)} (1.8x ATR) or CMF turning strongly positive.`;

  return {
    symbol,
    timeframe,
    provider,
    candleCount: candles.length,
    lastPrice,
    direction,
    confidencePct,
    compositeScore,
    regime: ind.regime.classification,
    consensus: {
      buyCount,
      sellCount,
      holdCount,
      weightedScore: Number(weightedConsensus.toFixed(3)),
    },
    factors,
    algorithms,
    topAlgorithm,
    blueprint: {
      action,
      entryPrice: lastPrice,
      stopLossPrice,
      takeProfit1Price,
      takeProfit2Price,
      riskRewardRatio: 2.5,
      atr14,
      suggestedRiskPct,
      invalidationNote,
    },
    generatedAt: Date.now(),
  };
}

/**
 * Helper to look up a recommended preset fleet of 4 complementary institutional bots.
 */
export const RECOMMENDED_BOT_FLEET: {
  name: string;
  strategyId: StrategyId;
  symbol: string;
  timeframe: Timeframe;
  allocatedCapitalUsd: number;
  riskPerTradePct: number;
  stopLossAtrMult: number;
}[] = [
  {
    name: 'btc-ai-ensemble',
    strategyId: 'ai_adaptive_ensemble',
    symbol: 'BTC/USD',
    timeframe: '15m',
    allocatedCapitalUsd: 20_000,
    riskPerTradePct: 0.75,
    stopLossAtrMult: 1.8,
  },
  {
    name: 'eth-alpha-confluence',
    strategyId: 'multi_factor_confluence',
    symbol: 'ETH/USD',
    timeframe: '15m',
    allocatedCapitalUsd: 15_000,
    riskPerTradePct: 0.75,
    stopLossAtrMult: 1.8,
  },
  {
    name: 'sol-squeeze-breakout',
    strategyId: 'keltner_squeeze_breakout',
    symbol: 'SOL/USD',
    timeframe: '15m',
    allocatedCapitalUsd: 12_000,
    riskPerTradePct: 0.75,
    stopLossAtrMult: 2.0,
  },
  {
    name: 'xau-reversion-sniper',
    strategyId: 'mean_reversion_sniper',
    symbol: 'XAU/USD',
    timeframe: '1h',
    allocatedCapitalUsd: 12_000,
    riskPerTradePct: 0.6,
    stopLossAtrMult: 1.6,
  },
];
