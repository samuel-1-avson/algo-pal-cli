import type {
  BacktestTrade,
  BotLifecycleStatus,
  Candle,
  ProviderId,
  StrategyId,
  TradingBot,
} from '../types';
import { computeIndicatorSnapshot } from '../quant/indicators';
import {
  evaluateStrategyAtBar,
  STRATEGY_REGISTRY,
} from '../quant/strategies';
import { runHistoricalBacktest } from '../quant/backtest';
import {
  backtestYamlStrategy,
  evaluateYamlStrategyAtBar,
  parseAndValidateYamlStrategy,
} from '../quant/yaml-strategy';

export interface BotCausalMetrics {
  botId: string;
  symbol: string;
  timeframe: string;
  strategyId: StrategyId;
  provider: string;
  candleCount: number;
  /** Strictly causal directional prediction hit-rate over forward H-bar horizon */
  predictionAccuracyPct: number | null;
  directionalHits: number;
  directionalSamples: number;
  /** Strictly causal historical closed-trade win rate over live trailing bars */
  causalWinRatePct: number | null;
  causalTrades: number;
  profitFactor: number;
  liveSignal: 'BUY' | 'SELL' | 'HOLD';
  /** Recent verified causal closed trades from trailing live candles */
  recentTrades?: BacktestTrade[];
}

export interface StrategyManagerRow {
  id: string;
  name: string;
  symbol: string;
  timeframe: string;
  strategyId: StrategyId;
  strategyLabel: string;
  status: BotLifecycleStatus;
  isActive: boolean;
  liveSignal: 'BUY' | 'SELL' | 'HOLD';
  predictionAccuracyPct: number | null;
  directionalHits: number;
  directionalSamples: number;
  cumulativeWinRatePct: number | null;
  winRateSource: 'LIVE' | 'CAUSAL' | 'NONE';
  winCount: number;
  lossCount: number;
  totalTrades: number;
  realizedPnlUsd: number;
  allocatedCapitalUsd: number;
}

export interface StrategyManagerSummary {
  totalBots: number;
  activeBots: number;
  pausedBots: number;
  avgPredictionAccuracyPct: number | null;
  cumulativeWinRatePct: number | null;
  totalLiveWins: number;
  totalLiveLosses: number;
  totalTrades: number;
  totalRealizedPnlUsd: number;
}

export type StrategyFilterMode = 'ACTIVE' | 'ALL' | 'PAUSED';
export type StrategySortKey = 'STATUS' | 'ACCURACY' | 'WIN_RATE' | 'PNL' | 'NAME';

export interface AsciiTableOptions {
  strictAscii?: boolean;
  showBars?: boolean;
}

/**
 * Evaluates a strategy causally across trailing live OHLCV candles to produce:
 *  - Directional Prediction Accuracy (% of BUY/SELL signals whose H-bar forward return matched signal direction)
 *  - Causal Historical Win Rate (% of closed backtest trades with netPnl > 0)
 * Strictly causal: signal at bar i only uses candles[0..i], then evaluated out-of-sample at i + horizonBars.
 */
export function computeCausalBotMetrics(
  bot: Pick<
    TradingBot,
    | 'id'
    | 'symbol'
    | 'timeframe'
    | 'strategyId'
    | 'allocatedCapitalUsd'
    | 'riskPerTradePct'
    | 'stopLossAtrMult'
    | 'customYaml'
    | 'customStrategyName'
  >,
  candles: Candle[],
  provider: string,
  horizonBars = 3
): BotCausalMetrics {
  const safeHorizon = Math.max(1, Math.min(12, Math.round(horizonBars)));
  if (candles.length < 36) {
    return {
      botId: bot.id,
      symbol: bot.symbol,
      timeframe: bot.timeframe,
      strategyId: bot.strategyId,
      provider,
      candleCount: candles.length,
      predictionAccuracyPct: null,
      directionalHits: 0,
      directionalSamples: 0,
      causalWinRatePct: null,
      causalTrades: 0,
      profitFactor: 0,
      liveSignal: 'HOLD',
      recentTrades: [],
    };
  }

  const parsedCustom = bot.customYaml ? parseAndValidateYamlStrategy(bot.customYaml) : null;
  const activeCustom =
    parsedCustom && parsedCustom.valid && parsedCustom.strategy ? parsedCustom.strategy : null;

  const ind = computeIndicatorSnapshot(candles);
  let directionalHits = 0;
  let directionalSamples = 0;
  const startBar = Math.min(35, Math.floor(candles.length * 0.25));
  const endBar = candles.length - 1 - safeHorizon;

  for (let i = startBar; i <= endBar; i++) {
    const sig = activeCustom
      ? evaluateYamlStrategyAtBar(activeCustom, candles, ind, i)
      : evaluateStrategyAtBar(bot.strategyId, candles, ind, i);
    if (sig === 'HOLD') continue;
    const entryClose = candles[i].close;
    const futureClose = candles[i + safeHorizon].close;
    if (!Number.isFinite(entryClose) || !Number.isFinite(futureClose) || entryClose <= 0) {
      continue;
    }
    directionalSamples++;
    if (sig === 'BUY' && futureClose > entryClose) {
      directionalHits++;
    } else if (sig === 'SELL' && futureClose < entryClose) {
      directionalHits++;
    }
  }

  const predictionAccuracyPct =
    directionalSamples > 0
      ? Number(((directionalHits / directionalSamples) * 100).toFixed(1))
      : null;

  const liveSignal = activeCustom
    ? evaluateYamlStrategyAtBar(activeCustom, candles, ind, candles.length - 1)
    : evaluateStrategyAtBar(bot.strategyId, candles, ind, candles.length - 1);

  let causalWinRatePct: number | null = null;
  let causalTrades = 0;
  let profitFactor = 0;
  let recentTrades: BacktestTrade[] = [];
  try {
    const bt = activeCustom
      ? backtestYamlStrategy({
          strategy: activeCustom,
          symbol: bot.symbol,
          timeframe: bot.timeframe,
          candles,
          provider: provider as ProviderId,
          initialCapital: Math.max(5000, bot.allocatedCapitalUsd || 10000),
          feeBps: 4,
          slippageBps: 3,
        })
      : runHistoricalBacktest(
          {
            symbol: bot.symbol,
            timeframe: bot.timeframe,
            strategyId: bot.strategyId,
            initialCapital: Math.max(5000, bot.allocatedCapitalUsd || 10000),
            feeBps: 4,
            slippageBps: 3,
            riskPerTradePct: bot.riskPerTradePct || 0.75,
            stopLossAtrMult: bot.stopLossAtrMult || 1.8,
          },
          candles,
          provider as ProviderId
        );
    causalTrades = bt.metrics.totalTrades;
    causalWinRatePct =
      causalTrades > 0 ? Number(bt.metrics.winRatePct.toFixed(1)) : null;
    profitFactor = Number(Math.min(9.99, bt.metrics.profitFactor).toFixed(2));
    recentTrades = bt.trades.slice(-6);
  } catch {
    causalTrades = 0;
    causalWinRatePct = null;
    recentTrades = [];
  }

  return {
    botId: bot.id,
    symbol: bot.symbol,
    timeframe: bot.timeframe,
    strategyId: bot.strategyId,
    provider,
    candleCount: candles.length,
    predictionAccuracyPct,
    directionalHits,
    directionalSamples,
    causalWinRatePct,
    causalTrades,
    profitFactor,
    liveSignal,
    recentTrades,
  };
}

/**
 * Merges active/paused TradingBot records with their real-time causal metrics
 * into normalized StrategyManagerRow entries and computes fleet-wide aggregates.
 */
export function buildStrategyManagerRows(
  bots: TradingBot[],
  metricsByBotId: Record<string, BotCausalMetrics | undefined>
): { rows: StrategyManagerRow[]; summary: StrategyManagerSummary } {
  const stratNames = new Map<StrategyId, string>(
    STRATEGY_REGISTRY.map((s) => [s.id, s.name])
  );

  const rows: StrategyManagerRow[] = bots.map((bot) => {
    const metrics = metricsByBotId[bot.id];
    const liveWins = bot.winCount ?? 0;
    const liveLosses = bot.lossCount ?? 0;
    const liveClosed = liveWins + liveLosses;

    let cumulativeWinRatePct: number | null = null;
    let winRateSource: 'LIVE' | 'CAUSAL' | 'NONE' = 'NONE';
    if (liveClosed > 0) {
      cumulativeWinRatePct = Number(((liveWins / liveClosed) * 100).toFixed(1));
      winRateSource = 'LIVE';
    } else if (metrics?.causalWinRatePct !== null && metrics?.causalWinRatePct !== undefined) {
      cumulativeWinRatePct = metrics.causalWinRatePct;
      winRateSource = 'CAUSAL';
    }

    const predictionAccuracyPct =
      metrics?.predictionAccuracyPct !== null && metrics?.predictionAccuracyPct !== undefined
        ? metrics.predictionAccuracyPct
        : typeof bot.lastConfidence === 'number' && Number.isFinite(bot.lastConfidence)
        ? Number(bot.lastConfidence.toFixed(1))
        : null;

    const fullStratName = bot.customYaml
      ? `AI-YAML: ${bot.customStrategyName ?? bot.name}`
      : stratNames.get(bot.strategyId) ?? bot.strategyId;
    const compactStratName = fullStratName
      .replace(' (6-Factor)', '')
      .replace('Triple-Confluence ', '')
      .replace('TTM Keltner/Bollinger ', 'TTM ')
      .replace('AI-Weighted Adaptive Meta-Ensemble', 'AI Adaptive Ensemble')
      .replace('Multi-Factor Alpha ', 'Alpha ')
      .replace('Supertrend + Ichimoku ', 'ST+Ichi ')
      .replace('EMA 20/50 Trend Crossover', 'EMA 20/50 Crossover');

    return {
      id: bot.id,
      name: bot.name,
      symbol: bot.symbol,
      timeframe: bot.timeframe,
      strategyId: bot.strategyId,
      strategyLabel: compactStratName,
      status: bot.status,
      isActive: bot.status === 'PAPER_TRADING',
      liveSignal: metrics?.liveSignal ?? bot.lastSignal,
      predictionAccuracyPct,
      directionalHits: metrics?.directionalHits ?? 0,
      directionalSamples: metrics?.directionalSamples ?? 0,
      cumulativeWinRatePct,
      winRateSource,
      winCount: liveWins,
      lossCount: liveLosses,
      totalTrades: liveClosed > 0 ? liveClosed : metrics?.causalTrades ?? bot.tradesExecuted,
      realizedPnlUsd: bot.realizedPnlUsd,
      allocatedCapitalUsd: bot.allocatedCapitalUsd,
    };
  });

  return {
    rows,
    summary: computeStrategySummary(rows, rows),
  };
}

export function computeStrategySummary(
  targetRows: StrategyManagerRow[],
  allRows: StrategyManagerRow[] = targetRows
): StrategyManagerSummary {
  const activeBots = allRows.filter((r) => r.isActive).length;
  const pausedBots = allRows.filter((r) => r.status === 'PAUSED').length;

  const accValues = targetRows
    .map((r) => r.predictionAccuracyPct)
    .filter((v): v is number => v !== null && Number.isFinite(v));
  const avgPredictionAccuracyPct =
    accValues.length > 0
      ? Number((accValues.reduce((a, b) => a + b, 0) / accValues.length).toFixed(1))
      : null;

  const totalLiveWins = targetRows.reduce((a, r) => a + r.winCount, 0);
  const totalLiveLosses = targetRows.reduce((a, r) => a + r.lossCount, 0);
  const totalLiveClosed = totalLiveWins + totalLiveLosses;

  let cumulativeWinRatePct: number | null = null;
  if (totalLiveClosed > 0) {
    cumulativeWinRatePct = Number(((totalLiveWins / totalLiveClosed) * 100).toFixed(1));
  } else {
    const wrRows = targetRows.filter((r) => r.cumulativeWinRatePct !== null);
    if (wrRows.length > 0) {
      const weightedSum = wrRows.reduce(
        (acc, r) => acc + (r.cumulativeWinRatePct ?? 0) * Math.max(1, r.totalTrades),
        0
      );
      const weightTotal = wrRows.reduce((acc, r) => acc + Math.max(1, r.totalTrades), 0);
      cumulativeWinRatePct = Number((weightedSum / weightTotal).toFixed(1));
    }
  }

  return {
    totalBots: allRows.length,
    activeBots,
    pausedBots,
    avgPredictionAccuracyPct,
    cumulativeWinRatePct,
    totalLiveWins,
    totalLiveLosses,
    totalTrades: targetRows.reduce((a, r) => a + r.totalTrades, 0),
    totalRealizedPnlUsd: Number(
      targetRows.reduce((a, r) => a + r.realizedPnlUsd, 0).toFixed(2)
    ),
  };
}

export function filterAndSortStrategyRows(
  rows: StrategyManagerRow[],
  filter: StrategyFilterMode,
  sortBy: StrategySortKey
): StrategyManagerRow[] {
  const filtered = rows.filter((r) => {
    if (filter === 'ACTIVE') return r.isActive;
    if (filter === 'PAUSED') return !r.isActive;
    return true;
  });

  const statusRank = (s: BotLifecycleStatus): number => {
    if (s === 'PAPER_TRADING') return 0;
    if (s === 'PAUSED') return 1;
    if (s === 'STOPPED') return 2;
    return 3;
  };

  return [...filtered].sort((a, b) => {
    if (sortBy === 'ACCURACY') {
      return (b.predictionAccuracyPct ?? -1) - (a.predictionAccuracyPct ?? -1);
    }
    if (sortBy === 'WIN_RATE') {
      return (b.cumulativeWinRatePct ?? -1) - (a.cumulativeWinRatePct ?? -1);
    }
    if (sortBy === 'PNL') {
      return b.realizedPnlUsd - a.realizedPnlUsd;
    }
    if (sortBy === 'NAME') {
      return a.name.localeCompare(b.name);
    }
    const diff = statusRank(a.status) - statusRank(b.status);
    if (diff !== 0) return diff;
    return (b.cumulativeWinRatePct ?? -1) - (a.cumulativeWinRatePct ?? -1);
  });
}

function fitText(text: string, width: number, align: 'left' | 'right' = 'left'): string {
  const clean = text.replace(/\s+/g, ' ').trim();
  const clipped =
    clean.length > width
      ? width >= 4
        ? `${clean.slice(0, width - 1)}~`
        : clean.slice(0, width)
      : clean;
  return align === 'right' ? clipped.padStart(width, ' ') : clipped.padEnd(width, ' ');
}

/**
 * Renders a compact 1ch-uniform ASCII meter (e.g. "[===..]" or "#####") for a percentage in [0, 100].
 * Uses pure native monospace glyphs so box-drawing borders align to 0px across all fonts/OSes.
 */
export function renderAsciiPctBar(
  pct: number | null,
  width = 5,
  strictAscii = false
): string {
  const full = strictAscii ? '#' : '=';
  const half = strictAscii ? ':' : '-';
  const empty = '.';
  if (pct === null || !Number.isFinite(pct)) {
    return `[${empty.repeat(width)}]`;
  }
  const clamped = Math.max(0, Math.min(100, pct));
  const scaled = (clamped / 100) * width;
  const fullCells = Math.floor(scaled);
  const rem = scaled - fullCells;
  let bar = '';
  for (let i = 0; i < width; i++) {
    if (i < fullCells) bar += full;
    else if (i === fullCells && rem >= 0.35) bar += half;
    else bar += empty;
  }
  return `[${bar}]`;
}

export function formatPctCell(
  pct: number | null,
  suffix = '',
  showBars = true,
  strictAscii = false
): string {
  const numStr = pct === null || !Number.isFinite(pct) ? ' --.-%' : `${pct.toFixed(1).padStart(5, ' ')}%`;
  const tag = suffix ? ` ${suffix}` : '';
  if (!showBars) return `${numStr}${tag}`;
  return `${renderAsciiPctBar(pct, 5, strictAscii)} ${numStr}${tag}`;
}

export function formatCompactStatus(status: BotLifecycleStatus): string {
  if (status === 'PAPER_TRADING') return 'ACTIVE';
  if (status === 'PAUSED') return 'PAUSED';
  if (status === 'STOPPED') return 'STOPPD';
  return status.slice(0, 6);
}

/**
 * Renders the full Strategy Manager ASCII table with strictly uniform row widths,
 * supporting both crisp Unicode box-drawing and strict 7-bit ASCII modes.
 */
export function renderStrategyManagerAsciiTable(
  rows: StrategyManagerRow[],
  summary: StrategyManagerSummary,
  options: AsciiTableOptions = {}
): string {
  const strict = Boolean(options.strictAscii);
  const showBars = options.showBars ?? true;

  const ch = strict
    ? { tl: '+', tr: '+', bl: '+', br: '+', h: '-', v: '|', tm: '+', bm: '+', ml: '+', mr: '+', cx: '+' }
    : { tl: '┌', tr: '┐', bl: '└', br: '┘', h: '─', v: '│', tm: '┬', bm: '┴', ml: '├', mr: '┤', cx: '┼' };

  const cols: { key: string; header: string; width: number; align: 'left' | 'right' }[] = [
    { key: 'name', header: 'AI TRADING BOT', width: 20, align: 'left' },
    { key: 'market', header: 'MARKET', width: 11, align: 'left' },
    { key: 'strategy', header: 'ALGORITHM', width: 22, align: 'left' },
    { key: 'status', header: 'STATUS', width: 6, align: 'left' },
    { key: 'signal', header: 'SIG', width: 4, align: 'left' },
    { key: 'predAcc', header: 'PRED ACCURACY', width: showBars ? 15 : 8, align: 'right' },
    { key: 'winRate', header: 'CUM. WIN RATE', width: showBars ? 19 : 12, align: 'right' },
    { key: 'trades', header: 'TRD', width: 4, align: 'right' },
    { key: 'pnl', header: 'REALIZED PNL', width: 12, align: 'right' },
  ];

  const makeRule = (left: string, mid: string, right: string) =>
    left + cols.map((c) => ch.h.repeat(c.width + 2)).join(mid) + right;

  const makeRow = (cells: string[]) =>
    ch.v +
    cols
      .map((c, idx) => ` ${fitText(cells[idx] ?? '', c.width, c.align)} `)
      .join(ch.v) +
    ch.v;

  const lines: string[] = [];
  lines.push(makeRule(ch.tl, ch.tm, ch.tr));
  lines.push(makeRow(cols.map((c) => c.header)));
  lines.push(makeRule(ch.ml, ch.cx, ch.mr));

  if (rows.length === 0) {
    const innerWidth = cols.reduce((acc, c) => acc + c.width + 2, 0) + (cols.length - 1);
    const msg = 'No AI trading bots match the current filter. Deploy the 4-Bot AI Fleet or start a bot.';
    lines.push(`${ch.v}${fitText(` ${msg}`, innerWidth, 'left')}${ch.v}`);
  } else {
    for (const r of rows) {
      const wrTag = r.winRateSource === 'LIVE' ? 'L' : r.winRateSource === 'CAUSAL' ? 'C' : '-';
      const pnlStr = `${r.realizedPnlUsd >= 0 ? '+' : '-'}$${Math.abs(r.realizedPnlUsd).toFixed(2)}`;
      lines.push(
        makeRow([
          r.name,
          `${r.symbol} ${r.timeframe}`,
          r.strategyLabel,
          formatCompactStatus(r.status),
          r.liveSignal,
          formatPctCell(r.predictionAccuracyPct, '', showBars, strict),
          formatPctCell(r.cumulativeWinRatePct, `[${wrTag}]`, showBars, strict),
          String(r.totalTrades),
          pnlStr,
        ])
      );
    }
  }

  lines.push(makeRule(ch.ml, ch.cx, ch.mr));
  const summaryPnl = `${summary.totalRealizedPnlUsd >= 0 ? '+' : '-'}$${Math.abs(
    summary.totalRealizedPnlUsd
  ).toFixed(2)}`;
  lines.push(
    makeRow([
      `FLEET (${summary.activeBots}/${summary.totalBots} ACT)`,
      'MULTI-MKT',
      '14-ALGO PAPER ENGINE',
      summary.activeBots > 0 ? 'LIVE' : 'IDLE',
      '---',
      formatPctCell(summary.avgPredictionAccuracyPct, '', showBars, strict),
      formatPctCell(summary.cumulativeWinRatePct, '[F]', showBars, strict),
      String(summary.totalTrades),
      summaryPnl,
    ])
  );
  lines.push(makeRule(ch.bl, ch.bm, ch.br));

  return lines.join('\n');
}
