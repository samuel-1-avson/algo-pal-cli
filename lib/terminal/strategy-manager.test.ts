import test from 'node:test';
import assert from 'node:assert/strict';
import type { Candle, TradingBot } from '@/lib/types';
import {
  buildStrategyManagerRows,
  computeCausalBotMetrics,
  filterAndSortStrategyRows,
  renderAsciiPctBar,
  renderStrategyManagerAsciiTable,
} from './strategy-manager';

function makeSyntheticCandles(count: number, drift = 12): Candle[] {
  const out: Candle[] = [];
  let price = 1000;
  const start = Date.now() - count * 15 * 60_000;
  for (let i = 0; i < count; i++) {
    const wave = Math.sin(i * 0.45) * 28 + Math.cos(i * 0.17) * 14;
    const open = price;
    const close = Math.max(100, price + drift + wave * 0.25);
    const high = Math.max(open, close) + 12 + Math.abs(Math.sin(i)) * 8;
    const low = Math.min(open, close) - 12 - Math.abs(Math.cos(i)) * 8;
    out.push({
      time: start + i * 15 * 60_000,
      open,
      high,
      low,
      close,
      volume: 1000 + (i % 7) * 250,
    });
    price = close;
  }
  return out;
}

function makeBot(partial: Partial<TradingBot> & { id: string; name: string }): TradingBot {
  return {
    strategyId: 'ai_adaptive_ensemble',
    symbol: 'BTC/USD',
    timeframe: '15m',
    mode: 'PAPER',
    allocatedCapitalUsd: 15000,
    riskPerTradePct: 0.75,
    stopLossAtrMult: 1.8,
    status: 'PAPER_TRADING',
    lastSignal: 'BUY',
    lastConfidence: 74,
    lastEvaluatedAt: Date.now(),
    lastPrice: 60200,
    tradesExecuted: 0,
    winCount: 0,
    lossCount: 0,
    realizedPnlUsd: 0,
    heartbeatAt: Date.now(),
    logs: [],
    createdAt: Date.now(),
    ...partial,
  };
}

test('computeCausalBotMetrics produces bounded prediction accuracy and causal win rate', () => {
  const candles = makeSyntheticCandles(160, 8);
  const bot = makeBot({ id: 'bot-1', name: 'btc-ai-ensemble', strategyId: 'multi_factor_confluence' });
  const metrics = computeCausalBotMetrics(bot, candles, 'HYPERLIQUID', 3);

  assert.equal(metrics.botId, 'bot-1');
  assert.equal(metrics.candleCount, 160);
  if (metrics.predictionAccuracyPct !== null) {
    assert.ok(metrics.predictionAccuracyPct >= 0 && metrics.predictionAccuracyPct <= 100);
  }
  if (metrics.causalWinRatePct !== null) {
    assert.ok(metrics.causalWinRatePct >= 0 && metrics.causalWinRatePct <= 100);
  }
  assert.ok(['BUY', 'SELL', 'HOLD'].includes(metrics.liveSignal));
});

test('buildStrategyManagerRows prioritizes LIVE closed-trade win rate over causal backtest win rate', () => {
  const liveBot = makeBot({
    id: 'bot-live',
    name: 'btc-ai-ensemble',
    status: 'PAPER_TRADING',
    winCount: 3,
    lossCount: 1,
    tradesExecuted: 4,
    realizedPnlUsd: 420.5,
  });
  const freshBot = makeBot({
    id: 'bot-fresh',
    name: 'eth-alpha-confluence',
    symbol: 'ETH/USD',
    strategyId: 'multi_factor_confluence',
    status: 'PAUSED',
    winCount: 0,
    lossCount: 0,
    realizedPnlUsd: 0,
  });

  const { rows, summary } = buildStrategyManagerRows([liveBot, freshBot], {
    'bot-live': {
      botId: 'bot-live',
      symbol: 'BTC/USD',
      timeframe: '15m',
      strategyId: 'ai_adaptive_ensemble',
      provider: 'HYPERLIQUID',
      candleCount: 180,
      predictionAccuracyPct: 71.4,
      directionalHits: 10,
      directionalSamples: 14,
      causalWinRatePct: 55.0,
      causalTrades: 6,
      profitFactor: 1.65,
      liveSignal: 'BUY',
    },
    'bot-fresh': {
      botId: 'bot-fresh',
      symbol: 'ETH/USD',
      timeframe: '15m',
      strategyId: 'multi_factor_confluence',
      provider: 'HYPERLIQUID',
      candleCount: 180,
      predictionAccuracyPct: 62.5,
      directionalHits: 5,
      directionalSamples: 8,
      causalWinRatePct: 66.7,
      causalTrades: 3,
      profitFactor: 2.1,
      liveSignal: 'SELL',
    },
  });

  assert.equal(rows[0].winRateSource, 'LIVE');
  assert.equal(rows[0].cumulativeWinRatePct, 75.0);
  assert.equal(rows[0].predictionAccuracyPct, 71.4);

  assert.equal(rows[1].winRateSource, 'CAUSAL');
  assert.equal(rows[1].cumulativeWinRatePct, 66.7);
  assert.equal(rows[1].predictionAccuracyPct, 62.5);

  assert.equal(summary.totalBots, 2);
  assert.equal(summary.activeBots, 1);
  assert.equal(summary.pausedBots, 1);
  assert.equal(summary.avgPredictionAccuracyPct, 67.0);
  assert.equal(summary.cumulativeWinRatePct, 75.0);
  assert.equal(summary.totalRealizedPnlUsd, 420.5);
});

test('filterAndSortStrategyRows filters active vs paused and sorts by accuracy & win rate', () => {
  const b1 = makeBot({ id: 'b1', name: 'alpha', status: 'PAPER_TRADING', winCount: 2, lossCount: 2 });
  const b2 = makeBot({ id: 'b2', name: 'beta', status: 'PAUSED', winCount: 4, lossCount: 1 });
  const b3 = makeBot({ id: 'b3', name: 'gamma', status: 'PAPER_TRADING', winCount: 3, lossCount: 0 });
  const { rows } = buildStrategyManagerRows([b1, b2, b3], {
    b1: {
      botId: 'b1', symbol: 'BTC/USD', timeframe: '15m', strategyId: 'ema_crossover',
      provider: 'HYPERLIQUID', candleCount: 180, predictionAccuracyPct: 80.0,
      directionalHits: 8, directionalSamples: 10, causalWinRatePct: 50, causalTrades: 4, profitFactor: 1.2, liveSignal: 'BUY',
    },
    b2: {
      botId: 'b2', symbol: 'ETH/USD', timeframe: '15m', strategyId: 'rsi_mean_reversion',
      provider: 'HYPERLIQUID', candleCount: 180, predictionAccuracyPct: 55.0,
      directionalHits: 11, directionalSamples: 20, causalWinRatePct: 80, causalTrades: 5, profitFactor: 2.0, liveSignal: 'HOLD',
    },
    b3: {
      botId: 'b3', symbol: 'SOL/USD', timeframe: '15m', strategyId: 'smart_money_flow',
      provider: 'HYPERLIQUID', candleCount: 180, predictionAccuracyPct: 68.0,
      directionalHits: 17, directionalSamples: 25, causalWinRatePct: 100, causalTrades: 3, profitFactor: 3.0, liveSignal: 'SELL',
    },
  });

  const activeOnly = filterAndSortStrategyRows(rows, 'ACTIVE', 'ACCURACY');
  assert.equal(activeOnly.length, 2);
  assert.equal(activeOnly[0].id, 'b1');
  assert.equal(activeOnly[1].id, 'b3');

  const byWinRate = filterAndSortStrategyRows(rows, 'ALL', 'WIN_RATE');
  assert.deepEqual(
    byWinRate.map((r) => r.id),
    ['b3', 'b2', 'b1']
  );
});

test('renderStrategyManagerAsciiTable produces strictly uniform-width lines in Unicode and strict 7-bit ASCII', () => {
  const bot = makeBot({ id: 'b1', name: 'btc-ai-ensemble', winCount: 3, lossCount: 1, realizedPnlUsd: 315.25 });
  const { rows, summary } = buildStrategyManagerRows([bot], {
    b1: {
      botId: 'b1', symbol: 'BTC/USD', timeframe: '15m', strategyId: 'ai_adaptive_ensemble',
      provider: 'HYPERLIQUID', candleCount: 180, predictionAccuracyPct: 72.5,
      directionalHits: 29, directionalSamples: 40, causalWinRatePct: 66.7, causalTrades: 6, profitFactor: 2.1, liveSignal: 'BUY',
    },
  });

  const unicodeTable = renderStrategyManagerAsciiTable(rows, summary, { strictAscii: false, showBars: true });
  const unicodeLines = unicodeTable.split('\n');
  assert.ok(unicodeLines.length >= 6);
  const expectedUnicodeWidth = unicodeLines[0].length;
  for (const line of unicodeLines) {
    assert.equal(line.length, expectedUnicodeWidth, `Line width mismatch: ${line}`);
  }
  assert.ok(unicodeTable.includes('AI TRADING BOT'));
  assert.ok(unicodeTable.includes('PRED ACCURACY'));
  assert.ok(unicodeTable.includes('CUM. WIN RATE'));
  assert.ok(unicodeTable.includes('72.5%'));
  assert.ok(unicodeTable.includes('75.0%'));

  const strictTable = renderStrategyManagerAsciiTable(rows, summary, { strictAscii: true, showBars: true });
  const strictLines = strictTable.split('\n');
  const expectedStrictWidth = strictLines[0].length;
  for (const line of strictLines) {
    assert.equal(line.length, expectedStrictWidth, `Strict ASCII width mismatch: ${line}`);
    assert.ok(/^[\x20-\x7E]+$/.test(line), `Non-ASCII char found in strict mode: ${line}`);
  }
  assert.equal(renderAsciiPctBar(100, 5, true), '[#####]');
  assert.equal(renderAsciiPctBar(0, 5, true), '[.....]');
});
