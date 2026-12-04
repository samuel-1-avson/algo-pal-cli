import test from 'node:test';
import assert from 'node:assert/strict';
import type { PaperOrder, PaperPosition, TradingBot } from '../types';
import type { BotCausalMetrics } from './strategy-manager';
import {
  buildExecutionLogEvents,
  computeExecutionLogSummary,
  filterExecutionLogEvents,
  renderExecutionLogAsciiTable,
} from './execution-log';

function makeBot(overrides: Partial<TradingBot>): TradingBot {
  return {
    id: 'BOT-01',
    name: 'ai-meta-btc-15m',
    strategyId: 'ai_adaptive_ensemble',
    symbol: 'BTC/USD',
    timeframe: '15m',
    mode: 'PAPER',
    allocatedCapitalUsd: 15000,
    riskPerTradePct: 0.75,
    stopLossAtrMult: 1.8,
    status: 'PAPER_TRADING',
    lastSignal: 'BUY',
    lastEvaluatedAt: 1_764_600_000_000,
    lastPrice: 92000,
    tradesExecuted: 2,
    winCount: 1,
    lossCount: 0,
    realizedPnlUsd: 185.5,
    heartbeatAt: 1_764_600_000_000,
    logs: [],
    createdAt: 1_764_590_000_000,
    ...overrides,
  };
}

test('buildExecutionLogEvents merges live BUY/SELL orders, live MTM positions, and causal trades with active-bot scoping', () => {
  const activeBot = makeBot({ id: 'BOT-ACT', name: 'ai-meta-btc-15m', status: 'PAPER_TRADING' });
  const pausedBot = makeBot({ id: 'BOT-PAU', name: 'eth-rsi-paused', symbol: 'ETH/USD', status: 'PAUSED' });

  const orders: PaperOrder[] = [
    {
      id: 'ORD-1001',
      intentId: 'INT-1',
      clientOrderId: 'CL-1',
      symbol: 'BTC/USD',
      side: 'BUY',
      orderType: 'BRACKET',
      qty: 0.05,
      filledQty: 0.05,
      requestedPrice: 91000,
      fillPrice: 91020,
      stopLossPrice: 89500,
      takeProfitPrice: 94000,
      feeUsd: 1.82,
      slippageUsd: 1.0,
      status: 'FILLED',
      mode: 'PAPER',
      provider: 'HYPERLIQUID',
      botId: 'BOT-ACT',
      reduceOnly: false,
      createdAt: 1_764_600_100_000,
      updatedAt: 1_764_600_100_000,
    },
    {
      id: 'ORD-1002',
      intentId: 'INT-2',
      clientOrderId: 'CL-2',
      symbol: 'BTC/USD',
      side: 'SELL',
      orderType: 'LIMIT',
      qty: 0.05,
      filledQty: 0.05,
      requestedPrice: 94000,
      fillPrice: 94000,
      feeUsd: 1.88,
      slippageUsd: 0,
      status: 'FILLED',
      mode: 'PAPER',
      provider: 'HYPERLIQUID',
      botId: 'BOT-ACT',
      reduceOnly: true,
      realizedPnlUsd: 147.12,
      exitReason: 'BRACKET_TP',
      createdAt: 1_764_600_500_000,
      updatedAt: 1_764_600_500_000,
    },
    {
      id: 'ORD-PAUSED',
      intentId: 'INT-3',
      clientOrderId: 'CL-3',
      symbol: 'ETH/USD',
      side: 'BUY',
      orderType: 'MARKET',
      qty: 1,
      filledQty: 1,
      requestedPrice: 3200,
      fillPrice: 3200,
      feeUsd: 1.28,
      slippageUsd: 0,
      status: 'FILLED',
      mode: 'PAPER',
      provider: 'HYPERLIQUID',
      botId: 'BOT-PAU',
      reduceOnly: false,
      createdAt: 1_764_600_600_000,
      updatedAt: 1_764_600_600_000,
    },
  ];

  const positions: PaperPosition[] = [
    {
      symbol: 'BTC/USD',
      qty: 0.03,
      avgEntryPrice: 91500,
      markPrice: 92200,
      marketValueUsd: 2766,
      unrealizedPnlUsd: 21.0,
      unrealizedPnlPct: 0.76,
      realizedPnlUsd: 0,
      feesPaidUsd: 1.1,
      botId: 'BOT-ACT',
      openedAt: 1_764_600_700_000,
      updatedAt: 1_764_600_800_000,
    },
  ];

  const metricsByBotId: Record<string, BotCausalMetrics> = {
    'BOT-ACT': {
      botId: 'BOT-ACT',
      symbol: 'BTC/USD',
      timeframe: '15m',
      strategyId: 'ai_adaptive_ensemble',
      provider: 'HYPERLIQUID',
      candleCount: 180,
      predictionAccuracyPct: 61.5,
      directionalHits: 16,
      directionalSamples: 26,
      causalWinRatePct: 60.0,
      causalTrades: 5,
      profitFactor: 1.85,
      liveSignal: 'BUY',
      recentTrades: [
        {
          id: 'TR-1',
          entryTime: 1_764_595_000_000,
          exitTime: 1_764_598_000_000,
          side: 'LONG',
          entryPrice: 90100,
          exitPrice: 90950,
          qty: 0.04,
          grossPnl: 34.0,
          fees: 2.8,
          slippageCost: 1.2,
          netPnl: 30.0,
          returnPct: 0.83,
          exitReason: 'SIGNAL',
        },
      ],
    },
  };

  // Active bots only -> excludes pausedBot's order
  const activeEvents = buildExecutionLogEvents({
    bots: [activeBot, pausedBot],
    orders,
    positions,
    metricsByBotId,
    activeBotsOnly: true,
  });

  assert.equal(activeEvents.some((e) => e.botId === 'BOT-PAU'), false);
  // Expect 1 live BUY ENTRY + 1 live SELL EXIT + 1 live SELL PNL + 1 live MTM PNL + 3 causal events = 7
  assert.equal(activeEvents.length, 7);
  // Newest event should be the MTM PNL at 1_764_600_800_000
  assert.equal(activeEvents[0].id, 'LIVE-MTM-BOT-ACT-BTC/USD');
  assert.equal(activeEvents[0].kind, 'PNL');
  assert.equal(activeEvents[0].source, 'LIVE');

  const summary = computeExecutionLogSummary(activeEvents, 1);
  assert.equal(summary.entryCount, 2);
  assert.equal(summary.exitCount, 2);
  assert.equal(summary.pnlCount, 3);
  assert.equal(summary.liveEvents, 4);
  assert.equal(summary.causalEvents, 3);
  assert.equal(summary.netPnlUsd, 198.12); // 147.12 + 21.00 + 30.00
  assert.equal(summary.winEvents, 3);
  assert.equal(summary.lossEvents, 0);

  // Including paused bots brings in ORD-PAUSED
  const allEvents = buildExecutionLogEvents({
    bots: [activeBot, pausedBot],
    orders,
    positions,
    metricsByBotId,
    activeBotsOnly: false,
  });
  assert.equal(allEvents.some((e) => e.botId === 'BOT-PAU'), true);
});

test('filterExecutionLogEvents filters accurately by event kind and bot ID', () => {
  const botA = makeBot({ id: 'BOT-A', name: 'bot-a' });
  const botB = makeBot({ id: 'BOT-B', name: 'bot-b', symbol: 'SOL/USD' });
  const metricsByBotId: Record<string, BotCausalMetrics> = {
    'BOT-A': {
      botId: 'BOT-A',
      symbol: 'BTC/USD',
      timeframe: '15m',
      strategyId: 'ai_adaptive_ensemble',
      provider: 'HYPERLIQUID',
      candleCount: 180,
      predictionAccuracyPct: 58,
      directionalHits: 10,
      directionalSamples: 17,
      causalWinRatePct: 60,
      causalTrades: 1,
      profitFactor: 1.5,
      liveSignal: 'HOLD',
      recentTrades: [
        {
          id: 'A1',
          entryTime: 1_764_500_000_000,
          exitTime: 1_764_505_000_000,
          side: 'LONG',
          entryPrice: 90000,
          exitPrice: 89500,
          qty: 0.05,
          grossPnl: -25,
          fees: 2,
          slippageCost: 1,
          netPnl: -28,
          returnPct: -0.62,
          exitReason: 'STOP_LOSS',
        },
      ],
    },
    'BOT-B': {
      botId: 'BOT-B',
      symbol: 'SOL/USD',
      timeframe: '15m',
      strategyId: 'keltner_squeeze_breakout',
      provider: 'HYPERLIQUID',
      candleCount: 180,
      predictionAccuracyPct: 62,
      directionalHits: 12,
      directionalSamples: 19,
      causalWinRatePct: 66.7,
      causalTrades: 1,
      profitFactor: 2.1,
      liveSignal: 'BUY',
      recentTrades: [
        {
          id: 'B1',
          entryTime: 1_764_510_000_000,
          exitTime: 1_764_515_000_000,
          side: 'LONG',
          entryPrice: 180,
          exitPrice: 186,
          qty: 10,
          grossPnl: 60,
          fees: 1.5,
          slippageCost: 0.5,
          netPnl: 58,
          returnPct: 3.22,
          exitReason: 'SIGNAL',
        },
      ],
    },
  };

  const events = buildExecutionLogEvents({
    bots: [botA, botB],
    orders: [],
    positions: [],
    metricsByBotId,
    activeBotsOnly: true,
  });

  const onlyExits = filterExecutionLogEvents(events, 'EXIT', 'ALL');
  assert.equal(onlyExits.length, 2);
  assert.ok(onlyExits.every((e) => e.kind === 'EXIT'));

  const onlyBotBPnl = filterExecutionLogEvents(events, 'PNL', 'BOT-B');
  assert.equal(onlyBotBPnl.length, 1);
  assert.equal(onlyBotBPnl[0].botId, 'BOT-B');
  assert.equal(onlyBotBPnl[0].pnlUsd, 58);
});

test('renderExecutionLogAsciiTable enforces strictly uniform line widths in Unicode and strict 7-bit ASCII modes', () => {
  const bot = makeBot({ id: 'BOT-A', name: 'ai-meta-btc-15m' });
  const events = buildExecutionLogEvents({
    bots: [bot],
    orders: [
      {
        id: 'ORD-AA11',
        intentId: 'INT-1',
        clientOrderId: 'CL-1',
        symbol: 'BTC/USD',
        side: 'BUY',
        orderType: 'BRACKET',
        qty: 0.045,
        filledQty: 0.045,
        requestedPrice: 92400,
        fillPrice: 92410.25,
        stopLossPrice: 91000,
        takeProfitPrice: 95200,
        feeUsd: 1.66,
        slippageUsd: 0.45,
        status: 'FILLED',
        mode: 'PAPER',
        provider: 'HYPERLIQUID',
        botId: 'BOT-A',
        reduceOnly: false,
        createdAt: 1_764_600_123_000,
        updatedAt: 1_764_600_123_000,
      },
    ],
    positions: [],
    metricsByBotId: {},
    activeBotsOnly: true,
  });

  const summary = computeExecutionLogSummary(events, 1);
  const unicodeTable = renderExecutionLogAsciiTable(events, summary, { strictAscii: false });
  const unicodeLines = unicodeTable.split('\n');
  assert.ok(unicodeLines.length >= 6);
  const uWidth = unicodeLines[0].length;
  for (const line of unicodeLines) {
    assert.equal(line.length, uWidth, `Line width mismatch: ${line}`);
  }
  assert.ok(unicodeTable.includes('+ENTRY'));
  assert.ok(unicodeTable.includes('ai-meta-btc-15m'));

  const strictTable = renderExecutionLogAsciiTable(events, summary, { strictAscii: true });
  const strictLines = strictTable.split('\n');
  const sWidth = strictLines[0].length;
  for (const line of strictLines) {
    assert.equal(line.length, sWidth);
    assert.equal(/^[\x20-\x7E]+$/.test(line), true, `Non-7-bit ASCII char found: ${line}`);
  }

  // Empty state also preserves uniform width
  const emptyTable = renderExecutionLogAsciiTable([], computeExecutionLogSummary([], 0), {
    strictAscii: false,
    activeBotsOnly: true,
  });
  const emptyLines = emptyTable.split('\n');
  const eWidth = emptyLines[0].length;
  for (const line of emptyLines) {
    assert.equal(line.length, eWidth);
  }
});
