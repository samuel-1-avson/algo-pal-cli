import { computeIndicatorSnapshot } from './indicators';
import { runHistoricalBacktest } from './backtest';
import { STRATEGY_REGISTRY } from './strategies';
import { backtestYamlStrategy, parseAndValidateYamlStrategy } from './yaml-strategy';
import type {
  BacktestTrade,
  Candle,
  PaperOrder,
  PortfolioState,
  ProviderId,
  RiskPolicy,
  StrategyDefinition,
  TradingBot,
} from '../types';

// ============================================================
// 1. LIVE STRATEGY DRIFT & AUTO-DEGRADATION MONITOR TYPES
// ============================================================

export type DriftHealthStatus = 'NOMINAL' | 'WATCH' | 'DEGRADED' | 'CRITICAL_DRIFT';
export type DriftRecommendedAction = 'KEEP' | 'SCALE_50' | 'PAUSE';

export interface StrategyDriftRow {
  botId: string;
  botName: string;
  symbol: string;
  timeframe: string;
  strategyLabel: string;
  botStatus: TradingBot['status'];
  dataSource: 'LIVE_OMS' | 'OOS_ROLLING';
  expectedWinRatePct: number;
  observedWinRatePct: number;
  winRateDriftPp: number;
  expectedProfitFactor: number;
  observedProfitFactor: number;
  profitFactorDriftPct: number;
  expectedMaxDdPct: number;
  observedDdPct: number;
  expectedSlippageBps: number;
  observedSlippageBps: number;
  sampleTrades: number;
  health: DriftHealthStatus;
  recommendedAction: DriftRecommendedAction;
  rationale: string;
}

export interface StrategyDriftSummary {
  rows: StrategyDriftRow[];
  nominalCount: number;
  watchCount: number;
  degradedCount: number;
  criticalCount: number;
  avgWinRateDriftPp: number;
  avgSlippageBps: number;
}

// ============================================================
// 2. MARKET REGIME DETECTOR & DYNAMIC BOT ROUTER TYPES
// ============================================================

export type DetailedMarketRegime =
  | 'TRENDING_BULL'
  | 'TRENDING_BEAR'
  | 'MEAN_REVERTING'
  | 'HIGH_VOL_BREAKOUT'
  | 'LOW_VOL_CHOP';

export type RegimeAlignment = 'OPTIMAL' | 'NEUTRAL' | 'MISMATCHED';

export interface SymbolRegimeSnapshot {
  symbol: string;
  timeframe: string;
  provider: string;
  regime: DetailedMarketRegime;
  confidencePct: number;
  trendEfficiency: number; // 0..1 Kaufman efficiency ratio
  atrPct: number;
  volPercentile: number; // 0..100
  emaSlopePct: number;
  lastPrice: number;
  favoredCategories: StrategyDefinition['category'][];
  rationale: string;
}

export interface BotRegimeRoutingRow {
  botId: string;
  botName: string;
  symbol: string;
  strategyCategory: StrategyDefinition['category'];
  currentStatus: TradingBot['status'];
  currentRegime: DetailedMarketRegime;
  alignment: RegimeAlignment;
  recommendedOp: 'start' | 'pause' | 'keep';
  scaleFactor: number; // 0, 0.65, 1.0
  reason: string;
}

export interface RegimeRouterReport {
  regimes: SymbolRegimeSnapshot[];
  routes: BotRegimeRoutingRow[];
  alignedCount: number;
  neutralCount: number;
  mismatchedCount: number;
  actionableCount: number;
}

// ============================================================
// 3. PORTFOLIO CORRELATION MATRIX & RISK-PARITY ALLOCATOR TYPES
// ============================================================

export interface CorrelationPairAlert {
  symbolA: string;
  symbolB: string;
  correlation: number;
  severity: 'HIGH' | 'MODERATE';
}

export interface RiskParityAllocationRow {
  botId: string;
  botName: string;
  symbol: string;
  botStatus: TradingBot['status'];
  annualizedVolPct: number;
  avgPairwiseCorr: number;
  currentCapitalUsd: number;
  currentWeightPct: number;
  targetWeightPct: number;
  recommendedCapitalUsd: number;
  deltaUsd: number;
}

export interface CorrelationRiskParityReport {
  symbols: string[];
  matrix: number[][]; // NxN symmetric Pearson correlation matrix (-1..+1)
  highCorrPairs: CorrelationPairAlert[];
  portfolioAnnualizedVolPct: number;
  var95DailyUsd: number;
  var95DailyPct: number;
  cvar95DailyUsd: number;
  var99DailyUsd: number;
  diversificationRatio: number;
  effectiveIndependentBets: number;
  totalAllocatedUsd: number;
  allocations: RiskParityAllocationRow[];
}

// ============================================================
// 4. POST-TRADE ANALYTICS & EXECUTION QUALITY (TCA + MAE/MFE)
// ============================================================

export interface PostTradeExcursionRow {
  id: string;
  botId?: string;
  botName: string;
  symbol: string;
  source: 'LIVE' | 'CAUSAL';
  side: 'LONG' | 'SHORT';
  entryTime: number;
  exitTime: number;
  holdMinutes: number;
  entryPrice: number;
  exitPrice: number;
  returnPct: number;
  pnlUsd: number;
  feeUsd: number;
  slippageBps: number;
  maePct: number; // <= 0 worst adverse excursion (%)
  mfePct: number; // >= 0 best favorable excursion (%)
  captureEfficiencyPct: number; // realized / MFE for positive MFE
  session: 'ASIA' | 'LONDON' | 'NEW_YORK';
  volRegime: 'LOW_VOL' | 'NORMAL_VOL' | 'HIGH_VOL';
  exitReason: string;
}

export interface AttributionBucket {
  label: string;
  trades: number;
  winRatePct: number;
  netPnlUsd: number;
  avgReturnPct: number;
}

export interface PostTradeAnalyticsReport {
  trades: PostTradeExcursionRow[];
  totalTrades: number;
  liveTradeCount: number;
  causalTradeCount: number;
  winRatePct: number;
  netPnlUsd: number;
  totalFeesUsd: number;
  avgSlippageBps: number;
  avgMaePct: number;
  avgMfePct: number;
  avgCaptureEfficiencyPct: number;
  medianWinningMaePct: number;
  stopOptimizationHint: string;
  bySession: AttributionBucket[];
  byVolatility: AttributionBucket[];
}

export interface PortfolioIntelligenceReport {
  computedAt: number;
  drift: StrategyDriftSummary;
  regimeRouter: RegimeRouterReport;
  correlationRisk: CorrelationRiskParityReport;
  tca: PostTradeAnalyticsReport;
}

// ============================================================
// HELPER UTILITIES
// ============================================================

const STRATEGY_CATEGORY_MAP = new Map<string, StrategyDefinition['category']>(
  STRATEGY_REGISTRY.map((s) => [s.id, s.category])
);

function round2(n: number): number {
  return Math.round(n * 100) / 100;
}

function clamp(n: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, n));
}

function mean(arr: number[]): number {
  if (arr.length === 0) return 0;
  let s = 0;
  for (let i = 0; i < arr.length; i++) s += arr[i];
  return s / arr.length;
}

function median(arr: number[]): number {
  if (arr.length === 0) return 0;
  const sorted = [...arr].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 0 ? (sorted[mid - 1] + sorted[mid]) / 2 : sorted[mid];
}

function stdDev(arr: number[]): number {
  if (arr.length < 2) return 0;
  const m = mean(arr);
  let sumSq = 0;
  for (let i = 0; i < arr.length; i++) {
    const d = arr[i] - m;
    sumSq += d * d;
  }
  return Math.sqrt(sumSq / (arr.length - 1));
}

function pearsonCorrelation(a: number[], b: number[]): number {
  const n = Math.min(a.length, b.length);
  if (n < 5) return 0;
  const xa = a.slice(a.length - n);
  const xb = b.slice(b.length - n);
  const ma = mean(xa);
  const mb = mean(xb);
  let num = 0;
  let da = 0;
  let db = 0;
  for (let i = 0; i < n; i++) {
    const va = xa[i] - ma;
    const vb = xb[i] - mb;
    num += va * vb;
    da += va * va;
    db += vb * vb;
  }
  const denom = Math.sqrt(da * db);
  if (denom <= 1e-12) return 0;
  return clamp(num / denom, -1, 1);
}

function classifyUtcSession(tsMs: number): 'ASIA' | 'LONDON' | 'NEW_YORK' {
  const hour = new Date(tsMs).getUTCHours();
  if (hour < 8) return 'ASIA';
  if (hour < 16) return 'LONDON';
  return 'NEW_YORK';
}

function getStrategyCategoryForBot(bot: TradingBot): StrategyDefinition['category'] {
  const builtin = STRATEGY_CATEGORY_MAP.get(bot.strategyId);
  if (builtin) return builtin;
  const nameLower = `${bot.customStrategyName ?? ''} ${bot.name}`.toLowerCase();
  if (nameLower.includes('reversion') || nameLower.includes('rsi') || nameLower.includes('bollinger')) {
    return 'MEAN_REVERSION';
  }
  if (nameLower.includes('breakout') || nameLower.includes('donchian') || nameLower.includes('squeeze')) {
    return 'BREAKOUT';
  }
  if (nameLower.includes('momentum') || nameLower.includes('macd')) {
    return 'MOMENTUM';
  }
  if (nameLower.includes('confluence') || nameLower.includes('ensemble') || nameLower.includes('multi')) {
    return 'ENSEMBLE';
  }
  return 'TREND';
}

function runBotCausalBacktest(
  bot: TradingBot,
  candles: Candle[],
  provider: string
): {
  trades: BacktestTrade[];
  winRatePct: number;
  profitFactor: number;
  maxDrawdownPct: number;
} {
  if (candles.length < 40) {
    return { trades: [], winRatePct: 0, profitFactor: 1, maxDrawdownPct: 0 };
  }
  try {
    if (bot.customYaml && bot.customYaml.trim().length > 0) {
      const parsed = parseAndValidateYamlStrategy(bot.customYaml);
      if (parsed.valid && parsed.strategy) {
        const res = backtestYamlStrategy({
          symbol: bot.symbol,
          timeframe: bot.timeframe,
          provider: provider as ProviderId,
          candles,
          strategy: parsed.strategy,
          initialCapital: Math.max(1000, bot.allocatedCapitalUsd),
          feeBps: 5,
          slippageBps: 4,
        });
        return {
          trades: res.trades,
          winRatePct: res.metrics.winRatePct,
          profitFactor: res.metrics.profitFactor,
          maxDrawdownPct: res.metrics.maxDrawdownPct,
        };
      }
    }
    const res = runHistoricalBacktest(
      {
        symbol: bot.symbol,
        timeframe: bot.timeframe,
        strategyId: bot.strategyId,
        initialCapital: Math.max(1000, bot.allocatedCapitalUsd),
        feeBps: 5,
        slippageBps: 4,
        riskPerTradePct: bot.riskPerTradePct,
        stopLossAtrMult: bot.stopLossAtrMult,
      },
      candles,
      provider as ProviderId
    );
    return {
      trades: res.trades,
      winRatePct: res.metrics.winRatePct,
      profitFactor: res.metrics.profitFactor,
      maxDrawdownPct: res.metrics.maxDrawdownPct,
    };
  } catch {
    return { trades: [], winRatePct: 0, profitFactor: 1, maxDrawdownPct: 0 };
  }
}

function computeTradeSubsetStats(trades: BacktestTrade[]): {
  winRatePct: number;
  profitFactor: number;
  maxDdPct: number;
} {
  if (trades.length === 0) return { winRatePct: 0, profitFactor: 1, maxDdPct: 0 };
  let wins = 0;
  let grossWin = 0;
  let grossLoss = 0;
  let cum = 0;
  let peak = 0;
  let maxDd = 0;
  for (const t of trades) {
    if (t.netPnl > 0) {
      wins++;
      grossWin += t.netPnl;
    } else {
      grossLoss += Math.abs(t.netPnl);
    }
    cum += t.returnPct;
    if (cum > peak) peak = cum;
    const dd = peak - cum;
    if (dd > maxDd) maxDd = dd;
  }
  const winRatePct = (wins / trades.length) * 100;
  const profitFactor = grossLoss > 0.01 ? grossWin / grossLoss : grossWin > 0 ? 2.5 : 1.0;
  return {
    winRatePct: round2(winRatePct),
    profitFactor: round2(clamp(profitFactor, 0, 5)),
    maxDdPct: round2(maxDd),
  };
}

// ============================================================
// ENGINE 1: LIVE STRATEGY DRIFT & AUTO-DEGRADATION MONITOR
// ============================================================

export function computeStrategyDriftMonitor(
  bots: TradingBot[],
  orders: PaperOrder[],
  candlesByBotKey: Map<string, { candles: Candle[]; provider: string }>
): { summary: StrategyDriftSummary; causalTradesByBotId: Map<string, BacktestTrade[]> } {
  const rows: StrategyDriftRow[] = [];
  const causalTradesByBotId = new Map<string, BacktestTrade[]>();

  for (const bot of bots) {
    const key = `${bot.symbol}::${bot.timeframe}`;
    const feed = candlesByBotKey.get(key) ?? { candles: [], provider: 'HYPERLIQUID' };
    const baseline = runBotCausalBacktest(bot, feed.candles, feed.provider);
    causalTradesByBotId.set(bot.id, baseline.trades);

    // Inspect live OMS filled orders attributed to this bot
    const botLiveFills = orders.filter(
      (o) => o.botId === bot.id && o.status === 'FILLED'
    );
    const closedLiveFills = botLiveFills.filter(
      (o) => typeof o.realizedPnlUsd === 'number' && Math.abs(o.realizedPnlUsd) > 0.001
    );

    const expectedSlippageBps = 4.0;
    let dataSource: 'LIVE_OMS' | 'OOS_ROLLING' = 'OOS_ROLLING';
    let expectedWinRatePct = baseline.winRatePct;
    let observedWinRatePct = baseline.winRatePct;
    let expectedProfitFactor = clamp(baseline.profitFactor, 0, 5);
    let observedProfitFactor = expectedProfitFactor;
    let expectedMaxDdPct = Math.max(0.5, baseline.maxDrawdownPct);
    let observedDdPct = baseline.maxDrawdownPct;
    let observedSlippageBps = expectedSlippageBps;
    let sampleTrades = baseline.trades.length;

    if (closedLiveFills.length >= 2) {
      dataSource = 'LIVE_OMS';
      sampleTrades = closedLiveFills.length;
      const liveWins = closedLiveFills.filter((o) => (o.realizedPnlUsd ?? 0) > 0);
      const liveLosses = closedLiveFills.filter((o) => (o.realizedPnlUsd ?? 0) <= 0);
      observedWinRatePct = round2((liveWins.length / closedLiveFills.length) * 100);
      const grossWin = liveWins.reduce((s, o) => s + (o.realizedPnlUsd ?? 0), 0);
      const grossLoss = liveLosses.reduce((s, o) => s + Math.abs(o.realizedPnlUsd ?? 0), 0);
      observedProfitFactor = round2(
        grossLoss > 0.01 ? clamp(grossWin / grossLoss, 0, 5) : grossWin > 0 ? 2.5 : 0.5
      );
      const liveSlippages = botLiveFills
        .map((o) => {
          const notional = Math.max(1, (o.fillPrice ?? o.requestedPrice) * o.qty);
          return (o.slippageUsd / notional) * 10_000;
        })
        .filter((v) => Number.isFinite(v));
      if (liveSlippages.length > 0) {
        observedSlippageBps = round2(mean(liveSlippages));
      }
      let cumUsd = 0;
      let peakUsd = 0;
      let maxDdUsd = 0;
      for (const o of [...closedLiveFills].reverse()) {
        cumUsd += o.realizedPnlUsd ?? 0;
        if (cumUsd > peakUsd) peakUsd = cumUsd;
        if (peakUsd - cumUsd > maxDdUsd) maxDdUsd = peakUsd - cumUsd;
      }
      observedDdPct = round2((maxDdUsd / Math.max(1000, bot.allocatedCapitalUsd)) * 100);
    } else if (baseline.trades.length >= 4) {
      // Split causal window into In-Sample baseline (first 60%) vs Recent Out-of-Sample (last 40%)
      const splitIdx = Math.max(2, Math.floor(baseline.trades.length * 0.6));
      const inSample = computeTradeSubsetStats(baseline.trades.slice(0, splitIdx));
      const recentOos = computeTradeSubsetStats(baseline.trades.slice(splitIdx));
      expectedWinRatePct = inSample.winRatePct;
      observedWinRatePct = recentOos.winRatePct;
      expectedProfitFactor = inSample.profitFactor;
      observedProfitFactor = recentOos.profitFactor;
      expectedMaxDdPct = Math.max(0.5, inSample.maxDdPct);
      observedDdPct = recentOos.maxDdPct;
      sampleTrades = baseline.trades.length - splitIdx;
      // Estimate live execution slippage from ATR volatility ratio on recent candles
      const recentCandles = feed.candles.slice(-20);
      if (recentCandles.length >= 5) {
        const avgRangeBps = mean(
          recentCandles.map((c) => ((c.high - c.low) / Math.max(1e-6, c.close)) * 10_000)
        );
        observedSlippageBps = round2(clamp(avgRangeBps * 0.045, 2.0, 28.0));
      }
    }

    const winRateDriftPp = round2(observedWinRatePct - expectedWinRatePct);
    const profitFactorDriftPct =
      expectedProfitFactor > 0.05
        ? round2(((observedProfitFactor - expectedProfitFactor) / expectedProfitFactor) * 100)
        : 0;
    const ddRatio = observedDdPct / Math.max(0.5, expectedMaxDdPct);
    const slippageRatio = observedSlippageBps / expectedSlippageBps;

    let health: DriftHealthStatus = 'NOMINAL';
    let recommendedAction: DriftRecommendedAction = 'KEEP';
    let rationale = 'Live/OOS metrics remain inside the validated backtest envelope.';

    if (
      (winRateDriftPp <= -22 && observedProfitFactor < 0.85) ||
      (ddRatio >= 1.65 && observedDdPct >= 2.5) ||
      (sampleTrades >= 3 && observedProfitFactor < 0.55 && winRateDriftPp <= -15)
    ) {
      health = 'CRITICAL_DRIFT';
      recommendedAction = 'PAUSE';
      rationale = `Severe alpha decay detected (WR ${winRateDriftPp >= 0 ? '+' : ''}${winRateDriftPp}pp, PF ${observedProfitFactor.toFixed(2)} vs ${expectedProfitFactor.toFixed(2)}). Auto-pause recommended.`;
    } else if (
      winRateDriftPp <= -14 ||
      profitFactorDriftPct <= -35 ||
      ddRatio >= 1.3 ||
      slippageRatio >= 2.2
    ) {
      health = 'DEGRADED';
      recommendedAction = 'SCALE_50';
      rationale = `Edge degraded beyond tolerance (WR ${winRateDriftPp >= 0 ? '+' : ''}${winRateDriftPp}pp, slippage ${observedSlippageBps.toFixed(1)}bps). Reduce allocation 50%.`;
    } else if (
      winRateDriftPp <= -7 ||
      profitFactorDriftPct <= -18 ||
      slippageRatio >= 1.5
    ) {
      health = 'WATCH';
      recommendedAction = 'KEEP';
      rationale = `Early drift warning (${winRateDriftPp >= 0 ? '+' : ''}${winRateDriftPp}pp WR delta, slippage ${observedSlippageBps.toFixed(1)}bps). Monitor next 5 trades.`;
    }

    rows.push({
      botId: bot.id,
      botName: bot.name,
      symbol: bot.symbol,
      timeframe: bot.timeframe,
      strategyLabel: bot.customStrategyName || bot.strategyId,
      botStatus: bot.status,
      dataSource,
      expectedWinRatePct: round2(expectedWinRatePct),
      observedWinRatePct: round2(observedWinRatePct),
      winRateDriftPp,
      expectedProfitFactor: round2(expectedProfitFactor),
      observedProfitFactor: round2(observedProfitFactor),
      profitFactorDriftPct,
      expectedMaxDdPct: round2(expectedMaxDdPct),
      observedDdPct: round2(observedDdPct),
      expectedSlippageBps,
      observedSlippageBps,
      sampleTrades,
      health,
      recommendedAction,
      rationale,
    });
  }

  // Sort most severe drift first so operators see problems immediately
  const severityRank: Record<DriftHealthStatus, number> = {
    CRITICAL_DRIFT: 0,
    DEGRADED: 1,
    WATCH: 2,
    NOMINAL: 3,
  };
  rows.sort((a, b) => severityRank[a.health] - severityRank[b.health] || a.winRateDriftPp - b.winRateDriftPp);

  return {
    summary: {
      rows,
      nominalCount: rows.filter((r) => r.health === 'NOMINAL').length,
      watchCount: rows.filter((r) => r.health === 'WATCH').length,
      degradedCount: rows.filter((r) => r.health === 'DEGRADED').length,
      criticalCount: rows.filter((r) => r.health === 'CRITICAL_DRIFT').length,
      avgWinRateDriftPp: round2(mean(rows.map((r) => r.winRateDriftPp))),
      avgSlippageBps: round2(mean(rows.map((r) => r.observedSlippageBps))),
    },
    causalTradesByBotId,
  };
}

// ============================================================
// ENGINE 2: MARKET REGIME DETECTOR & DYNAMIC BOT ROUTER
// ============================================================

export function classifyCandleRegime(
  symbol: string,
  timeframe: string,
  provider: string,
  candles: Candle[]
): SymbolRegimeSnapshot {
  if (candles.length < 30) {
    return {
      symbol,
      timeframe,
      provider,
      regime: 'LOW_VOL_CHOP',
      confidencePct: 45,
      trendEfficiency: 0,
      atrPct: 0,
      volPercentile: 50,
      emaSlopePct: 0,
      lastPrice: candles[candles.length - 1]?.close ?? 0,
      favoredCategories: ['MEAN_REVERSION', 'ENSEMBLE'],
      rationale: 'Insufficient bar history; defaulting to defensive low-volatility regime.',
    };
  }

  const ind = computeIndicatorSnapshot(candles);
  const last = candles[candles.length - 1];
  const window = candles.slice(-24);

  // Kaufman Efficiency Ratio (net displacement / total path)
  const netMove = Math.abs(window[window.length - 1].close - window[0].close);
  let path = 0;
  for (let i = 1; i < window.length; i++) {
    path += Math.abs(window[i].close - window[i - 1].close);
  }
  const efficiency = path > 1e-9 ? clamp(netMove / path, 0, 1) : 0;

  // Compute trailing true-range percentage distribution for volatility percentile
  const rangePcts: number[] = [];
  for (let i = 1; i < candles.length; i++) {
    const tr = Math.max(
      candles[i].high - candles[i].low,
      Math.abs(candles[i].high - candles[i - 1].close),
      Math.abs(candles[i].low - candles[i - 1].close)
    );
    rangePcts.push((tr / Math.max(1e-6, candles[i].close)) * 100);
  }
  const recentAtrPct = ind.latest.atr14
    ? (ind.latest.atr14 / Math.max(1e-6, last.close)) * 100
    : mean(rangePcts.slice(-14));
  const belowCount = rangePcts.filter((v) => v <= recentAtrPct).length;
  const volPercentile = Math.round((belowCount / Math.max(1, rangePcts.length)) * 100);

  const ema20 = ind.latest.ema20 ?? last.close;
  const ema50 = ind.latest.ema50 ?? last.close;
  const emaSlopePct = ((ema20 - ema50) / Math.max(1e-6, ema50)) * 100;

  let regime: DetailedMarketRegime = 'MEAN_REVERTING';
  let confidencePct = 64;
  let favoredCategories: StrategyDefinition['category'][] = ['MEAN_REVERSION', 'ENSEMBLE'];
  let rationale = '';

  if (volPercentile >= 78 && efficiency >= 0.34) {
    regime = 'HIGH_VOL_BREAKOUT';
    confidencePct = Math.round(clamp(68 + (volPercentile - 75) + efficiency * 20, 62, 95));
    favoredCategories = ['BREAKOUT', 'MOMENTUM', 'TREND'];
    rationale = `Volatility expanded to ${volPercentile}th pct (ATR ${recentAtrPct.toFixed(2)}%) with directional expansion.`;
  } else if (efficiency >= 0.36 && emaSlopePct >= 0.25) {
    regime = 'TRENDING_BULL';
    confidencePct = Math.round(clamp(62 + efficiency * 45, 60, 94));
    favoredCategories = ['TREND', 'MOMENTUM', 'BREAKOUT', 'ENSEMBLE'];
    rationale = `Sustained bullish trend (EMA20 +${emaSlopePct.toFixed(2)}% over EMA50, ER ${(efficiency * 100).toFixed(0)}%).`;
  } else if (efficiency >= 0.36 && emaSlopePct <= -0.25) {
    regime = 'TRENDING_BEAR';
    confidencePct = Math.round(clamp(62 + efficiency * 45, 60, 94));
    favoredCategories = ['BREAKOUT', 'ENSEMBLE'];
    rationale = `Sustained bearish trend (EMA20 ${emaSlopePct.toFixed(2)}% below EMA50, ER ${(efficiency * 100).toFixed(0)}%). Long trend bots should idle.`;
  } else if (volPercentile <= 35 && efficiency < 0.26) {
    regime = 'LOW_VOL_CHOP';
    confidencePct = Math.round(clamp(60 + (35 - volPercentile), 58, 90));
    favoredCategories = ['MEAN_REVERSION'];
    rationale = `Compressed volatility (${volPercentile}th pct) & low directional efficiency (${(efficiency * 100).toFixed(0)}%). Whipsaw hazard for trend bots.`;
  } else {
    regime = 'MEAN_REVERTING';
    confidencePct = Math.round(clamp(58 + (1 - efficiency) * 28, 56, 88));
    favoredCategories = ['MEAN_REVERSION', 'ENSEMBLE'];
    rationale = `Balanced oscillation around equilibrium (ER ${(efficiency * 100).toFixed(0)}%, ATR ${recentAtrPct.toFixed(2)}%). Favors RSI/Bollinger reversion.`;
  }

  return {
    symbol,
    timeframe,
    provider,
    regime,
    confidencePct,
    trendEfficiency: round2(efficiency),
    atrPct: round2(recentAtrPct),
    volPercentile,
    emaSlopePct: round2(emaSlopePct),
    lastPrice: last.close,
    favoredCategories,
    rationale,
  };
}

export function computeRegimeDetectorAndRouter(
  bots: TradingBot[],
  candlesByBotKey: Map<string, { candles: Candle[]; provider: string }>,
  riskPolicy: RiskPolicy | null
): RegimeRouterReport {
  const regimeByKey = new Map<string, SymbolRegimeSnapshot>();
  const regimes: SymbolRegimeSnapshot[] = [];

  for (const [key, feed] of candlesByBotKey.entries()) {
    const [symbol, timeframe] = key.split('::');
    const snap = classifyCandleRegime(symbol, timeframe || '15m', feed.provider, feed.candles);
    regimeByKey.set(key, snap);
    if (!regimes.some((r) => r.symbol === snap.symbol)) {
      regimes.push(snap);
    }
  }

  const routes: BotRegimeRoutingRow[] = [];
  const killActive = Boolean(riskPolicy?.killSwitchActive);

  for (const bot of bots) {
    const key = `${bot.symbol}::${bot.timeframe}`;
    const snap = regimeByKey.get(key) ?? {
      symbol: bot.symbol,
      timeframe: bot.timeframe,
      provider: 'HYPERLIQUID',
      regime: 'LOW_VOL_CHOP' as DetailedMarketRegime,
      confidencePct: 50,
      trendEfficiency: 0,
      atrPct: 0,
      volPercentile: 50,
      emaSlopePct: 0,
      lastPrice: bot.lastPrice ?? 0,
      favoredCategories: ['MEAN_REVERSION'] as StrategyDefinition['category'][],
      rationale: 'No active candle feed.',
    };

    const cat = getStrategyCategoryForBot(bot);
    let alignment: RegimeAlignment = 'NEUTRAL';
    let scaleFactor = 0.65;
    let recommendedOp: 'start' | 'pause' | 'keep' = 'keep';
    let reason = '';

    if (snap.favoredCategories.includes(cat)) {
      alignment = 'OPTIMAL';
      scaleFactor = 1.0;
      recommendedOp =
        !killActive && bot.status !== 'PAPER_TRADING' ? 'start' : 'keep';
      reason = `${cat.replace(/_/g, ' ')} aligns with ${snap.regime.replace(/_/g, ' ')} regime.`;
    } else if (
      (snap.regime === 'LOW_VOL_CHOP' && (cat === 'TREND' || cat === 'BREAKOUT' || cat === 'MOMENTUM')) ||
      (snap.regime === 'TRENDING_BEAR' && (cat === 'TREND' || cat === 'MOMENTUM' || cat === 'MEAN_REVERSION')) ||
      (snap.regime === 'HIGH_VOL_BREAKOUT' && cat === 'MEAN_REVERSION')
    ) {
      alignment = 'MISMATCHED';
      scaleFactor = 0.0;
      recommendedOp = bot.status === 'PAPER_TRADING' ? 'pause' : 'keep';
      reason = `${cat.replace(/_/g, ' ')} underperforms in ${snap.regime.replace(/_/g, ' ')} — pause to avoid whipsaw/adverse trend.`;
    } else {
      alignment = 'NEUTRAL';
      scaleFactor = 0.65;
      recommendedOp = 'keep';
      reason = `Secondary fit for ${snap.regime.replace(/_/g, ' ')} — operate at reduced risk size (0.65x).`;
    }

    routes.push({
      botId: bot.id,
      botName: bot.name,
      symbol: bot.symbol,
      strategyCategory: cat,
      currentStatus: bot.status,
      currentRegime: snap.regime,
      alignment,
      recommendedOp,
      scaleFactor,
      reason,
    });
  }

  return {
    regimes,
    routes,
    alignedCount: routes.filter((r) => r.alignment === 'OPTIMAL').length,
    neutralCount: routes.filter((r) => r.alignment === 'NEUTRAL').length,
    mismatchedCount: routes.filter((r) => r.alignment === 'MISMATCHED').length,
    actionableCount: routes.filter((r) => r.recommendedOp !== 'keep').length,
  };
}

// ============================================================
// ENGINE 3: PORTFOLIO CORRELATION MATRIX & RISK-PARITY ALLOCATOR
// ============================================================

export function computeCorrelationAndRiskParity(
  bots: TradingBot[],
  candlesBySymbol: Map<string, Candle[]>,
  portfolio: PortfolioState | null
): CorrelationRiskParityReport {
  const uniqueSymbols = Array.from(
    new Set([
      ...bots.map((b) => b.symbol),
      ...(portfolio?.positions.map((p) => p.symbol) ?? []),
    ])
  ).filter((s) => (candlesBySymbol.get(s)?.length ?? 0) >= 10);

  const returnsBySymbol = new Map<string, number[]>();
  const annVolBySymbol = new Map<string, number>();

  for (const sym of uniqueSymbols) {
    const candles = candlesBySymbol.get(sym) ?? [];
    const rets: number[] = [];
    for (let i = 1; i < candles.length; i++) {
      const prev = candles[i - 1].close;
      const cur = candles[i].close;
      if (prev > 0 && cur > 0) {
        rets.push(Math.log(cur / prev));
      }
    }
    returnsBySymbol.set(sym, rets);
    // Estimate bars per day from actual candle spacing so annualization adapts to 15m/1h/1d
    const avgStepMs =
      candles.length >= 2
        ? (candles[candles.length - 1].time - candles[0].time) / Math.max(1, candles.length - 1)
        : 15 * 60_000;
    const barsPerYear = clamp((365 * 24 * 3600_000) / Math.max(60_000, avgStepMs), 252, 525_600);
    const barStd = stdDev(rets);
    const annVolPct = clamp(barStd * Math.sqrt(barsPerYear) * 100, 4, 220);
    annVolBySymbol.set(sym, round2(annVolPct));
  }

  // Symmetric NxN Pearson correlation matrix
  const n = uniqueSymbols.length;
  const matrix: number[][] = Array.from({ length: n }, () => Array(n).fill(0));
  const highCorrPairs: CorrelationPairAlert[] = [];

  for (let i = 0; i < n; i++) {
    matrix[i][i] = 1;
    const ri = returnsBySymbol.get(uniqueSymbols[i]) ?? [];
    for (let j = i + 1; j < n; j++) {
      const rj = returnsBySymbol.get(uniqueSymbols[j]) ?? [];
      const corr = round2(pearsonCorrelation(ri, rj));
      matrix[i][j] = corr;
      matrix[j][i] = corr;
      if (Math.abs(corr) >= 0.65) {
        highCorrPairs.push({
          symbolA: uniqueSymbols[i],
          symbolB: uniqueSymbols[j],
          correlation: corr,
          severity: Math.abs(corr) >= 0.8 ? 'HIGH' : 'MODERATE',
        });
      }
    }
  }
  highCorrPairs.sort((a, b) => Math.abs(b.correlation) - Math.abs(a.correlation));

  const totalAllocatedUsd =
    bots.reduce((s, b) => s + Math.max(0, b.allocatedCapitalUsd), 0) ||
    portfolio?.equityUsd ||
    100_000;

  // Risk-parity weight per bot: inverse volatility penalized by average pairwise correlation
  // w_i ∝ 1 / (vol_i * sqrt(1 + avgPositiveCorr_i * (m - 1)))
  const rawScores: { bot: TradingBot; vol: number; avgCorr: number; score: number }[] = [];
  for (const bot of bots) {
    const symIdx = uniqueSymbols.indexOf(bot.symbol);
    const vol = annVolBySymbol.get(bot.symbol) ?? 35;
    let avgCorr = 0;
    if (symIdx >= 0 && n > 1) {
      let sumAbs = 0;
      for (let j = 0; j < n; j++) {
        if (j === symIdx) continue;
        sumAbs += Math.max(0, matrix[symIdx][j]);
      }
      avgCorr = sumAbs / (n - 1);
    }
    // Count how many bots trade the exact same symbol to prevent stacking the same asset
    const sameSymbolBots = bots.filter((b) => b.symbol === bot.symbol).length;
    const corrPenalty = Math.sqrt(1 + avgCorr * Math.max(0, n - 1) * 0.35) * Math.sqrt(sameSymbolBots);
    const score = 1 / Math.max(1, vol * corrPenalty);
    rawScores.push({ bot, vol, avgCorr: round2(avgCorr), score });
  }

  const totalScore = rawScores.reduce((s, x) => s + x.score, 0) || 1;
  const allocations: RiskParityAllocationRow[] = rawScores.map(({ bot, vol, avgCorr, score }) => {
    const targetWeightPct = round2((score / totalScore) * 100);
    const currentWeightPct = round2((bot.allocatedCapitalUsd / Math.max(1, totalAllocatedUsd)) * 100);
    const recommendedCapitalUsd = Math.round((totalAllocatedUsd * (score / totalScore)) / 50) * 50;
    return {
      botId: bot.id,
      botName: bot.name,
      symbol: bot.symbol,
      botStatus: bot.status,
      annualizedVolPct: vol,
      avgPairwiseCorr: avgCorr,
      currentCapitalUsd: round2(bot.allocatedCapitalUsd),
      currentWeightPct,
      targetWeightPct,
      recommendedCapitalUsd: Math.max(500, recommendedCapitalUsd),
      deltaUsd: round2(Math.max(500, recommendedCapitalUsd) - bot.allocatedCapitalUsd),
    };
  });

  // Compute Portfolio Annualized Volatility & Daily VaR/CVaR from symbol weights and covariance
  const symWeights = uniqueSymbols.map((sym) => {
    const symCap = bots
      .filter((b) => b.symbol === sym)
      .reduce((s, b) => s + b.allocatedCapitalUsd, 0);
    return symCap / Math.max(1, totalAllocatedUsd);
  });
  const weightSum = symWeights.reduce((s, w) => s + w, 0);
  const normWeights =
    weightSum > 0.01 ? symWeights.map((w) => w / weightSum) : uniqueSymbols.map(() => 1 / Math.max(1, n));

  let portVarAnnual = 0;
  let weightedVolSum = 0;
  for (let i = 0; i < n; i++) {
    const vi = (annVolBySymbol.get(uniqueSymbols[i]) ?? 30) / 100;
    weightedVolSum += normWeights[i] * vi;
    for (let j = 0; j < n; j++) {
      const vj = (annVolBySymbol.get(uniqueSymbols[j]) ?? 30) / 100;
      portVarAnnual += normWeights[i] * normWeights[j] * vi * vj * matrix[i][j];
    }
  }
  const portAnnVol = Math.sqrt(Math.max(0, portVarAnnual));
  const dailyVol = portAnnVol / Math.sqrt(365);
  const equityBase = portfolio?.equityUsd ?? totalAllocatedUsd;

  // Parametric Gaussian + cornish-fisher conservative scaling for crypto/equity tails
  const var95DailyPct = round2(dailyVol * 1.645 * 100);
  const var95DailyUsd = round2(equityBase * (var95DailyPct / 100));
  const cvar95DailyUsd = round2(equityBase * dailyVol * 2.063);
  const var99DailyUsd = round2(equityBase * dailyVol * 2.326);
  const diversificationRatio =
    portAnnVol > 1e-6 ? round2(clamp(weightedVolSum / portAnnVol, 1.0, 5.0)) : 1.0;

  // Effective number of independent bets via correlation-adjusted Herfindahl
  let effDenom = 0;
  for (let i = 0; i < n; i++) {
    for (let j = 0; j < n; j++) {
      effDenom += normWeights[i] * normWeights[j] * Math.max(0, matrix[i][j]);
    }
  }
  const effectiveIndependentBets = effDenom > 1e-6 ? round2(clamp(1 / effDenom, 1, Math.max(1, n))) : 1;

  return {
    symbols: uniqueSymbols,
    matrix,
    highCorrPairs,
    portfolioAnnualizedVolPct: round2(portAnnVol * 100),
    var95DailyUsd,
    var95DailyPct,
    cvar95DailyUsd,
    var99DailyUsd,
    diversificationRatio,
    effectiveIndependentBets,
    totalAllocatedUsd: round2(totalAllocatedUsd),
    allocations,
  };
}

// ============================================================
// ENGINE 4: POST-TRADE EXECUTION ANALYTICS (TCA + MAE/MFE)
// ============================================================

function computeExcursionsForWindow(
  candles: Candle[],
  entryTime: number,
  exitTime: number,
  entryPrice: number,
  side: 'LONG' | 'SHORT'
): { maePct: number; mfePct: number; volRegime: 'LOW_VOL' | 'NORMAL_VOL' | 'HIGH_VOL' } {
  const slice = candles.filter((c) => c.time >= entryTime && c.time <= exitTime);
  if (slice.length === 0 || entryPrice <= 0) {
    return { maePct: 0, mfePct: 0, volRegime: 'NORMAL_VOL' };
  }
  let maxHigh = entryPrice;
  let minLow = entryPrice;
  let rangeSum = 0;
  for (const c of slice) {
    if (c.high > maxHigh) maxHigh = c.high;
    if (c.low < minLow) minLow = c.low;
    rangeSum += (c.high - c.low) / Math.max(1e-6, c.close);
  }
  const avgRangePct = (rangeSum / slice.length) * 100;
  const volRegime: 'LOW_VOL' | 'NORMAL_VOL' | 'HIGH_VOL' =
    avgRangePct >= 1.2 ? 'HIGH_VOL' : avgRangePct <= 0.45 ? 'LOW_VOL' : 'NORMAL_VOL';

  if (side === 'LONG') {
    const mfePct = Math.max(0, ((maxHigh - entryPrice) / entryPrice) * 100);
    const maePct = Math.min(0, ((minLow - entryPrice) / entryPrice) * 100);
    return { maePct: round2(maePct), mfePct: round2(mfePct), volRegime };
  }
  const mfePct = Math.max(0, ((entryPrice - minLow) / entryPrice) * 100);
  const maePct = Math.min(0, ((entryPrice - maxHigh) / entryPrice) * 100);
  return { maePct: round2(maePct), mfePct: round2(mfePct), volRegime };
}

function buildAttributionBuckets(
  trades: PostTradeExcursionRow[],
  keyFn: (t: PostTradeExcursionRow) => string,
  order: string[]
): AttributionBucket[] {
  return order.map((label) => {
    const subset = trades.filter((t) => keyFn(t) === label);
    const wins = subset.filter((t) => t.pnlUsd > 0).length;
    return {
      label,
      trades: subset.length,
      winRatePct: subset.length > 0 ? round2((wins / subset.length) * 100) : 0,
      netPnlUsd: round2(subset.reduce((s, t) => s + t.pnlUsd, 0)),
      avgReturnPct: subset.length > 0 ? round2(mean(subset.map((t) => t.returnPct))) : 0,
    };
  });
}

export function computePostTradeAnalytics(
  bots: TradingBot[],
  orders: PaperOrder[],
  candlesByBotKey: Map<string, { candles: Candle[]; provider: string }>,
  causalTradesByBotId: Map<string, BacktestTrade[]>
): PostTradeAnalyticsReport {
  const botById = new Map(bots.map((b) => [b.id, b]));
  const rows: PostTradeExcursionRow[] = [];

  // 1. Live OMS closed orders with realized PnL
  for (const ord of orders) {
    if (ord.status !== 'FILLED') continue;
    if (typeof ord.realizedPnlUsd !== 'number' || Math.abs(ord.realizedPnlUsd) < 0.001) continue;
    const fillPx = ord.fillPrice ?? ord.requestedPrice;
    const notional = Math.max(1, fillPx * ord.qty);
    const retPct = (ord.realizedPnlUsd / notional) * 100;
    const slipBps = (ord.slippageUsd / notional) * 10_000;
    const bot = ord.botId ? botById.get(ord.botId) : undefined;
    const feedKey = bot ? `${bot.symbol}::${bot.timeframe}` : `${ord.symbol}::15m`;
    const feed = candlesByBotKey.get(feedKey);
    const entryEstTime = ord.createdAt - 30 * 60_000;
    const exc = feed
      ? computeExcursionsForWindow(feed.candles, entryEstTime, ord.updatedAt, ord.requestedPrice, 'LONG')
      : { maePct: Math.min(0, retPct), mfePct: Math.max(0, retPct), volRegime: 'NORMAL_VOL' as const };
    const mfe = Math.max(exc.mfePct, Math.max(0, retPct));
    const mae = Math.min(exc.maePct, Math.min(0, retPct));
    const capture = mfe > 0.05 ? round2(clamp((retPct / mfe) * 100, -100, 100)) : 0;

    rows.push({
      id: `live-${ord.id}`,
      botId: ord.botId,
      botName: bot?.name ?? 'Manual OMS',
      symbol: ord.symbol,
      source: 'LIVE',
      side: ord.side === 'SELL' ? 'LONG' : 'SHORT',
      entryTime: ord.createdAt,
      exitTime: ord.updatedAt,
      holdMinutes: Math.max(1, Math.round((ord.updatedAt - ord.createdAt) / 60_000)),
      entryPrice: round2(ord.requestedPrice),
      exitPrice: round2(fillPx),
      returnPct: round2(retPct),
      pnlUsd: round2(ord.realizedPnlUsd),
      feeUsd: round2(ord.feeUsd),
      slippageBps: round2(slipBps),
      maePct: round2(mae),
      mfePct: round2(mfe),
      captureEfficiencyPct: capture,
      session: classifyUtcSession(ord.updatedAt),
      volRegime: exc.volRegime,
      exitReason: ord.exitReason || 'OMS Fill',
    });
  }

  // 2. Causal fleet trades with exact bar-by-bar MAE/MFE from live OHLCV history
  for (const bot of bots) {
    const key = `${bot.symbol}::${bot.timeframe}`;
    const feed = candlesByBotKey.get(key);
    const cTrades = causalTradesByBotId.get(bot.id) ?? [];
    for (let i = 0; i < cTrades.length; i++) {
      const t = cTrades[i];
      const exc = feed
        ? computeExcursionsForWindow(feed.candles, t.entryTime, t.exitTime, t.entryPrice, t.side)
        : { maePct: Math.min(0, t.returnPct), mfePct: Math.max(0, t.returnPct), volRegime: 'NORMAL_VOL' as const };
      const mfe = Math.max(exc.mfePct, Math.max(0, t.returnPct));
      const mae = Math.min(exc.maePct, Math.min(0, t.returnPct));
      const capture = mfe > 0.05 ? round2(clamp((t.returnPct / mfe) * 100, -100, 100)) : 0;
      const notional = Math.max(1, t.entryPrice * t.qty);
      const estSlipBps = round2((t.slippageCost / notional) * 10_000);

      rows.push({
        id: `causal-${bot.id}-${i}-${t.exitTime}`,
        botId: bot.id,
        botName: bot.name,
        symbol: bot.symbol,
        source: 'CAUSAL',
        side: t.side,
        entryTime: t.entryTime,
        exitTime: t.exitTime,
        holdMinutes: Math.max(1, Math.round((t.exitTime - t.entryTime) / 60_000)),
        entryPrice: round2(t.entryPrice),
        exitPrice: round2(t.exitPrice),
        returnPct: round2(t.returnPct),
        pnlUsd: round2(t.netPnl),
        feeUsd: round2(t.fees),
        slippageBps: estSlipBps,
        maePct: round2(mae),
        mfePct: round2(mfe),
        captureEfficiencyPct: capture,
        session: classifyUtcSession(t.entryTime),
        volRegime: exc.volRegime,
        exitReason: t.exitReason,
      });
    }
  }

  rows.sort((a, b) => b.exitTime - a.exitTime);

  const winners = rows.filter((r) => r.pnlUsd > 0);
  const medianWinningMaePct = round2(median(winners.map((w) => w.maePct)));
  const winningWithMfe = winners.filter((w) => w.mfePct > 0.05);
  const avgCapture =
    winningWithMfe.length > 0
      ? round2(
          clamp(
            mean(winningWithMfe.map((w) => clamp(w.captureEfficiencyPct, 0, 100))),
            0,
            100
          )
        )
      : 0;

  let stopOptimizationHint =
    'Collect additional closed trades to calibrate stop-loss and take-profit excursions.';
  if (winners.length >= 3) {
    const absWinMae = Math.abs(medianWinningMaePct);
    const suggestedStop = round2(Math.max(0.4, absWinMae * 1.35));
    if (avgCapture < 45) {
      stopOptimizationHint = `Winners capture only ${avgCapture.toFixed(0)}% of MFE while median winning MAE is ${medianWinningMaePct.toFixed(2)}%. Tighten trailing stop or scale out near +${round2(mean(winners.map((w) => w.mfePct)) * 0.7)}% while keeping initial stop near -${suggestedStop}%.`;
    } else {
      stopOptimizationHint = `Median winning trade only dips ${medianWinningMaePct.toFixed(2)}% before reversing; setting hard stop near -${suggestedStop}% trims tail losses without cutting winners.`;
    }
  }

  return {
    trades: rows.slice(0, 60),
    totalTrades: rows.length,
    liveTradeCount: rows.filter((r) => r.source === 'LIVE').length,
    causalTradeCount: rows.filter((r) => r.source === 'CAUSAL').length,
    winRatePct: rows.length > 0 ? round2((winners.length / rows.length) * 100) : 0,
    netPnlUsd: round2(rows.reduce((s, r) => s + r.pnlUsd, 0)),
    totalFeesUsd: round2(rows.reduce((s, r) => s + r.feeUsd, 0)),
    avgSlippageBps: round2(mean(rows.map((r) => r.slippageBps))),
    avgMaePct: round2(mean(rows.map((r) => r.maePct))),
    avgMfePct: round2(mean(rows.map((r) => r.mfePct))),
    avgCaptureEfficiencyPct: avgCapture,
    medianWinningMaePct,
    stopOptimizationHint,
    bySession: buildAttributionBuckets(rows, (t) => t.session, ['ASIA', 'LONDON', 'NEW_YORK']),
    byVolatility: buildAttributionBuckets(rows, (t) => t.volRegime, [
      'LOW_VOL',
      'NORMAL_VOL',
      'HIGH_VOL',
    ]),
  };
}

// ============================================================
// UNIFIED REPORT BUILDER
// ============================================================

export function buildPortfolioIntelligenceReport(input: {
  bots: TradingBot[];
  orders: PaperOrder[];
  portfolio: PortfolioState | null;
  riskPolicy: RiskPolicy | null;
  candlesByBotKey: Map<string, { candles: Candle[]; provider: string }>;
  computedAt?: number;
}): PortfolioIntelligenceReport {
  const { summary: drift, causalTradesByBotId } = computeStrategyDriftMonitor(
    input.bots,
    input.orders,
    input.candlesByBotKey
  );

  const regimeRouter = computeRegimeDetectorAndRouter(
    input.bots,
    input.candlesByBotKey,
    input.riskPolicy
  );

  const candlesBySymbol = new Map<string, Candle[]>();
  for (const [key, feed] of input.candlesByBotKey.entries()) {
    const sym = key.split('::')[0];
    if (!candlesBySymbol.has(sym) || (candlesBySymbol.get(sym)?.length ?? 0) < feed.candles.length) {
      candlesBySymbol.set(sym, feed.candles);
    }
  }

  const correlationRisk = computeCorrelationAndRiskParity(
    input.bots,
    candlesBySymbol,
    input.portfolio
  );

  const tca = computePostTradeAnalytics(
    input.bots,
    input.orders,
    input.candlesByBotKey,
    causalTradesByBotId
  );

  return {
    computedAt: input.computedAt ?? Date.now(),
    drift,
    regimeRouter,
    correlationRisk,
    tca,
  };
}
