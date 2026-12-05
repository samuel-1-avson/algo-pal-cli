import assert from 'node:assert/strict';
import test from 'node:test';
import {
  buildPortfolioIntelligenceReport,
  classifyCandleRegime,
  computeCorrelationAndRiskParity,
  computePostTradeAnalytics,
  computeRegimeDetectorAndRouter,
  computeStrategyDriftMonitor,
} from './portfolio-intelligence';
import type { Candle, PaperOrder, RiskPolicy, TradingBot } from '../types';

function makeTrendingCandles(count: number, startPrice: number, stepPct: number): Candle[] {
  const candles: Candle[] = [];
  let px = startPrice;
  const t0 = 1700000000000;
  for (let i = 0; i < count; i++) {
    const open = px;
    const wave = Math.sin(i * 0.45) * 0.002;
    const close = open * (1 + stepPct + wave);
    const high = Math.max(open, close) * 1.003;
    const low = Math.min(open, close) * 0.997;
    candles.push({
      time: t0 + i * 15 * 60_000,
      open,
      high,
      low,
      close,
      volume: 1000 + i * 10,
    });
    px = close;
  }
  return candles;
}

function makeChoppyCandles(count: number, basePrice: number, ampPct: number): Candle[] {
  const candles: Candle[] = [];
  const t0 = 1700000000000;
  for (let i = 0; i < count; i++) {
    const dir = i % 2 === 0 ? 1 : -1;
    const open = basePrice * (1 - dir * ampPct * 0.5);
    const close = basePrice * (1 + dir * ampPct * 0.5);
    candles.push({
      time: t0 + i * 15 * 60_000,
      open,
      high: Math.max(open, close) * (1 + ampPct * 0.2),
      low: Math.min(open, close) * (1 - ampPct * 0.2),
      close,
      volume: 800,
    });
  }
  return candles;
}

function makeBot(overrides: Partial<TradingBot>): TradingBot {
  return {
    id: 'BOT-1',
    name: 'btc-ema-trend',
    strategyId: 'ema_crossover',
    symbol: 'BTC/USD',
    timeframe: '15m',
    mode: 'PAPER',
    allocatedCapitalUsd: 15_000,
    riskPerTradePct: 0.5,
    stopLossAtrMult: 2.0,
    status: 'PAPER_TRADING',
    lastSignal: 'HOLD',
    lastEvaluatedAt: 1700000000000,
    lastPrice: 80000,
    tradesExecuted: 4,
    winCount: 2,
    lossCount: 2,
    realizedPnlUsd: 0,
    heartbeatAt: 1700000000000,
    logs: [],
    createdAt: 1700000000000,
    ...overrides,
  };
}

const baseRisk: RiskPolicy = {
  maxOrderNotionalUsd: 25_000,
  maxPositionConcentrationPct: 25,
  maxDailyLossPct: 5,
  maxAccountDrawdownPct: 12,
  maxLeverage: 1,
  maxSpreadBps: 25,
  maxDataAgeSeconds: 120,
  maxOpenPositions: 10,
  killSwitchActive: false,
  freezeNewPositions: false,
  reduceOnlyMode: false,
  liveTradingLocked: true,
  blackoutWindowEnabled: true,
  blackoutMinutesBeforeAfter: 15,
};

test('classifyCandleRegime distinguishes bull trend from choppy range and routes bots', () => {
  const bullCandles = makeTrendingCandles(140, 50_000, 0.0025);
  const chopCandles = makeChoppyCandles(140, 3_000, 0.003);

  const bullSnap = classifyCandleRegime('BTC/USD', '15m', 'HYPERLIQUID', bullCandles);
  const chopSnap = classifyCandleRegime('ETH/USD', '15m', 'HYPERLIQUID', chopCandles);

  assert.equal(bullSnap.regime, 'TRENDING_BULL');
  assert.ok(chopSnap.regime === 'MEAN_REVERTING' || chopSnap.regime === 'LOW_VOL_CHOP');

  const trendBot = makeBot({ id: 'BOT-T', symbol: 'BTC/USD', strategyId: 'ema_crossover', status: 'PAUSED' });
  const chopTrendBot = makeBot({ id: 'BOT-C', symbol: 'ETH/USD', strategyId: 'ema_crossover', status: 'PAPER_TRADING' });

  const map = new Map([
    ['BTC/USD::15m', { candles: bullCandles, provider: 'HYPERLIQUID' }],
    ['ETH/USD::15m', { candles: chopCandles, provider: 'HYPERLIQUID' }],
  ]);
  const router = computeRegimeDetectorAndRouter([trendBot, chopTrendBot], map, baseRisk);
  const btcRoute = router.routes.find((r) => r.botId === 'BOT-T');
  assert.ok(btcRoute);
  assert.equal(btcRoute.alignment, 'OPTIMAL');
  assert.equal(btcRoute.recommendedOp, 'start');
});

test('computeCorrelationAndRiskParity produces symmetric matrix, VaR > 0, and inverse-vol weights summing to 100%', () => {
  // BTC & ETH move closely together; XAU moves with lower vol and different phase
  const btcCandles = makeTrendingCandles(120, 60_000, 0.002);
  const ethCandles = btcCandles.map((c, idx) => ({
    ...c,
    open: c.open * 0.05 * (1 + Math.sin(idx) * 0.001),
    high: c.high * 0.05 * (1 + Math.sin(idx) * 0.001),
    low: c.low * 0.05 * (1 + Math.sin(idx) * 0.001),
    close: c.close * 0.05 * (1 + Math.sin(idx) * 0.001),
  }));
  const xauCandles = makeChoppyCandles(120, 2_400, 0.0015);

  const bots = [
    makeBot({ id: 'B1', name: 'btc-bot', symbol: 'BTC/USD', allocatedCapitalUsd: 20_000 }),
    makeBot({ id: 'B2', name: 'eth-bot', symbol: 'ETH/USD', allocatedCapitalUsd: 20_000 }),
    makeBot({ id: 'B3', name: 'xau-bot', symbol: 'XAU/USD', allocatedCapitalUsd: 10_000 }),
  ];

  const report = computeCorrelationAndRiskParity(
    bots,
    new Map([
      ['BTC/USD', btcCandles],
      ['ETH/USD', ethCandles],
      ['XAU/USD', xauCandles],
    ]),
    null
  );

  assert.equal(report.symbols.length, 3);
  assert.equal(report.matrix[0][0], 1);
  assert.equal(report.matrix[0][1], report.matrix[1][0]);
  assert.ok(report.matrix[0][1] > 0.75, `expected high BTC-ETH correlation, got ${report.matrix[0][1]}`);
  assert.ok(report.highCorrPairs.length >= 1);
  assert.ok(report.var95DailyUsd > 0);
  assert.ok(report.cvar95DailyUsd >= report.var95DailyUsd);

  const weightSum = report.allocations.reduce((s, a) => s + a.targetWeightPct, 0);
  assert.ok(Math.abs(weightSum - 100) < 0.5, `expected weights ~100%, got ${weightSum}`);
  const xauAlloc = report.allocations.find((a) => a.symbol === 'XAU/USD')!;
  const btcAlloc = report.allocations.find((a) => a.symbol === 'BTC/USD')!;
  assert.ok(xauAlloc.targetWeightPct > btcAlloc.targetWeightPct, 'lower-vol uncorrelated asset gets higher risk-parity weight');
});

test('computeStrategyDriftMonitor flags critical drift on losing live OMS fills and TCA computes excursions', () => {
  const btcCandles = makeTrendingCandles(140, 60_000, 0.0015);
  const bot = makeBot({ id: 'BOT-DRIFT', symbol: 'BTC/USD', allocatedCapitalUsd: 10_000 });

  const losingOrders: PaperOrder[] = [1, 2, 3, 4].map((idx) => ({
    id: `ORD-${idx}`,
    intentId: `INT-${idx}`,
    clientOrderId: `cli-${idx}`,
    symbol: 'BTC/USD',
    side: 'SELL',
    orderType: 'MARKET',
    qty: 0.1,
    filledQty: 0.1,
    requestedPrice: 60_000,
    fillPrice: 59_500,
    feeUsd: 6,
    slippageUsd: 18,
    status: 'FILLED',
    mode: 'PAPER',
    provider: 'HYPERLIQUID',
    botId: 'BOT-DRIFT',
    reduceOnly: true,
    realizedPnlUsd: -140,
    exitReason: 'STOP_LOSS',
    createdAt: btcCandles[80 + idx * 5].time,
    updatedAt: btcCandles[82 + idx * 5].time,
  }));

  const map = new Map([['BTC/USD::15m', { candles: btcCandles, provider: 'HYPERLIQUID' }]]);
  const { summary, causalTradesByBotId } = computeStrategyDriftMonitor([bot], losingOrders, map);

  assert.equal(summary.rows.length, 1);
  assert.equal(summary.rows[0].dataSource, 'LIVE_OMS');
  assert.equal(summary.rows[0].observedWinRatePct, 0);
  assert.ok(
    summary.rows[0].health === 'DEGRADED' || summary.rows[0].health === 'CRITICAL_DRIFT',
    `expected drift alert, got ${summary.rows[0].health}`
  );

  const tca = computePostTradeAnalytics([bot], losingOrders, map, causalTradesByBotId);
  assert.ok(tca.liveTradeCount === 4);
  assert.ok(tca.avgSlippageBps > 0);
  assert.equal(tca.bySession.length, 3);
  assert.equal(tca.byVolatility.length, 3);

  const full = buildPortfolioIntelligenceReport({
    bots: [bot],
    orders: losingOrders,
    portfolio: null,
    riskPolicy: baseRisk,
    candlesByBotKey: map,
    computedAt: 1700009999000,
  });
  assert.equal(full.computedAt, 1700009999000);
  assert.equal(full.drift.rows.length, 1);
  assert.equal(full.regimeRouter.routes.length, 1);
});
