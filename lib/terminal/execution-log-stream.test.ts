import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ALL_LOG_SEVERITIES,
  buildExecutionLogStream,
  computeExecutionLogCounts,
  exportExecutionLogsText,
  filterExecutionLogs,
  formatExecutionLogLine,
} from './execution-log-stream';
import type { PaperOrder, RiskPolicy } from '../types';

function makeOrder(overrides: Partial<PaperOrder>): PaperOrder {
  return {
    id: 'ORD-1',
    intentId: 'INT-1',
    clientOrderId: 'cli-1',
    symbol: 'BTC/USD',
    side: 'BUY',
    orderType: 'MARKET',
    qty: 0.25,
    filledQty: 0.25,
    requestedPrice: 85000,
    fillPrice: 85012,
    feeUsd: 8.5,
    slippageUsd: 3.0,
    status: 'FILLED',
    mode: 'PAPER',
    provider: 'HYPERLIQUID',
    reduceOnly: false,
    realizedPnlUsd: 142.5,
    createdAt: 1700000010000,
    updatedAt: 1700000011000,
    ...overrides,
  };
}

const baseRiskPolicy: RiskPolicy = {
  maxOrderNotionalUsd: 25000,
  maxPositionConcentrationPct: 20,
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

test('buildExecutionLogStream merges trades, system alerts, and engine updates with accurate severities', () => {
  const stream = buildExecutionLogStream({
    orders: [
      makeOrder({ id: 'ORD-1', status: 'FILLED' }),
      makeOrder({
        id: 'ORD-2',
        status: 'REJECTED',
        rejectionReason: 'Insufficient cash',
        updatedAt: 1700000012000,
      }),
    ],
    intents: [],
    bots: [],
    auditLog: [
      {
        id: 'AUD-1',
        timestamp: 1700000005000,
        category: 'BACKTEST',
        action: 'BACKTEST_COMPLETE',
        actor: 'USER',
        status: 'OK',
        details: 'BTC/USD 15m finished',
      },
    ],
    alertEvents: [
      {
        id: 'AL-1',
        ruleId: 'R-1',
        symbol: 'BTC/USD',
        severity: 'CRITICAL',
        message: 'Drawdown breach threshold crossed',
        observedValue: 12.5,
        threshold: 12.0,
        triggeredAt: 1700000015000,
      },
    ],
    scannerAlerts: [
      {
        id: 'SC-1',
        symbol: 'ETH/USD',
        provider: 'KRAKEN',
        price: 3200,
        signalType: 'HIGH_VOLATILITY',
        direction: 'NEUTRAL',
        metricLabel: 'ATR 4.2%',
        score: 84,
        rationale: 'Realized volatility expanded',
        timestamp: 1700000009000,
      },
    ],
    blackoutStatus: null,
    riskPolicy: { ...baseRiskPolicy, killSwitchActive: true },
    portfolio: null,
    providers: [
      {
        provider: 'HYPERLIQUID',
        totalInstruments: 6,
        connectedInstruments: 6,
        status: 'LIVE',
        avgLatencyMs: 42,
      },
      {
        provider: 'YAHOO_FINANCE',
        totalInstruments: 8,
        connectedInstruments: 0,
        status: 'UNAVAILABLE',
        avgLatencyMs: 0,
      },
    ],
    wsConnectedCount: 2,
    wsTicks: 512,
    marketError: null,
    cliLogs: [],
    nowMs: 1700000020000,
  });

  // Verify chronological ordering
  for (let i = 1; i < stream.length; i++) {
    assert.ok(stream[i].timestamp >= stream[i - 1].timestamp);
  }

  const counts = computeExecutionLogCounts(stream);
  assert.equal(counts.total, stream.length);
  assert.ok(counts.byCategory.TRADE >= 2);
  assert.ok(counts.byCategory.ALERT >= 3); // critical alert + scanner warn + kill switch
  assert.ok(counts.byCategory.ENGINE >= 3); // audit + 2 providers + ws
  assert.ok(counts.bySeverity.CRITICAL >= 2);
  assert.ok(counts.bySeverity.ERROR >= 2);
  assert.ok(counts.bySeverity.WARN >= 1);
  assert.ok(counts.bySeverity.SUCCESS >= 3);
});

test('filterExecutionLogs filters accurately by category, severity, query, and clear watermark', () => {
  const stream = buildExecutionLogStream({
    orders: [makeOrder({ id: 'ORD-1', symbol: 'SOL/USD', updatedAt: 1700000010000 })],
    intents: [],
    bots: [],
    auditLog: [],
    alertEvents: [
      {
        id: 'AL-2',
        ruleId: 'R-2',
        symbol: 'BTC/USD',
        severity: 'WARN',
        message: 'RSI exceeded 70',
        observedValue: 74.2,
        threshold: 70,
        triggeredAt: 1700000020000,
      },
    ],
    scannerAlerts: [],
    blackoutStatus: null,
    riskPolicy: baseRiskPolicy,
    portfolio: null,
    providers: [],
    wsConnectedCount: 1,
    wsTicks: 100,
    marketError: null,
    cliLogs: [],
    nowMs: 1700000030000,
  });

  const onlyTrades = filterExecutionLogs(stream, {
    category: 'TRADE',
    severities: ALL_LOG_SEVERITIES,
    query: '',
  });
  assert.equal(onlyTrades.length, 1);
  assert.equal(onlyTrades[0].symbol, 'SOL/USD');

  const onlyWarn = filterExecutionLogs(stream, {
    category: 'ALL',
    severities: ['WARN'],
    query: '',
  });
  assert.equal(onlyWarn.length, 1);
  assert.equal(onlyWarn[0].category, 'ALERT');

  const queryMatch = filterExecutionLogs(stream, {
    category: 'ALL',
    severities: ALL_LOG_SEVERITIES,
    query: 'rsi exceeded',
  });
  assert.equal(queryMatch.length, 1);

  const afterClear = filterExecutionLogs(stream, {
    category: 'ALL',
    severities: ALL_LOG_SEVERITIES,
    query: '',
    sinceTimestamp: 1700000025000,
  });
  assert.equal(afterClear.length, 1); // only WS stream at 1700000029500

  const line = formatExecutionLogLine(onlyTrades[0]);
  assert.ok(line.includes('[SUCCESS ]'));
  assert.ok(line.includes('[TRADE ]'));
  assert.ok(line.includes('[SOL/USD]'));

  const exported = exportExecutionLogsText(stream);
  assert.ok(exported.includes('# QUANT//OS Real-Time Execution Log Export'));
  assert.ok(exported.includes('SOL/USD'));
});
