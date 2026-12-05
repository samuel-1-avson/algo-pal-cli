import test from 'node:test';
import assert from 'node:assert/strict';
import type { OrderIntent, PaperOrder } from '@/lib/types';
import {
  STRICT_ASCII_DENSITY_RAMP,
  UNICODE_DENSITY_RAMP,
  classifyTelemetryBand,
  computeOrderThroughput,
  formatTelemetrySnapshotAscii,
  renderDensityGauge,
  renderDensitySparkTape,
  valueToDensityChar,
} from './ascii-telemetry';

test('valueToDensityChar maps [0..1] cleanly across ░▒▓█ and strict ASCII .:#@', () => {
  assert.equal(valueToDensityChar(0, false), UNICODE_DENSITY_RAMP[0]);
  assert.equal(valueToDensityChar(0.3, false), '▒');
  assert.equal(valueToDensityChar(0.6, false), '▓');
  assert.equal(valueToDensityChar(0.95, false), '█');
  assert.equal(valueToDensityChar(1, false), '█');
  assert.equal(valueToDensityChar(-2, false), '░');

  assert.equal(valueToDensityChar(0, true), STRICT_ASCII_DENSITY_RAMP[0]);
  assert.equal(valueToDensityChar(0.6, true), '#');
  assert.equal(valueToDensityChar(1, true), '@');
});

test('renderDensityGauge maintains exact character width and shaded frontier progression', () => {
  const zero = renderDensityGauge(0, 100, 10, false);
  assert.equal(zero, '░░░░░░░░░░');

  const full = renderDensityGauge(100, 100, 10, false);
  assert.equal(full, '██████████');

  const half = renderDensityGauge(50, 100, 10, false);
  assert.equal(half, '█████░░░░░');

  const partial = renderDensityGauge(35, 100, 10, false);
  assert.equal(partial.length, 10);
  assert.equal(partial.slice(0, 3), '███');
  assert.ok(['▒', '▓'].includes(partial[3]));
  assert.equal(partial.slice(4), '░░░░░░');

  const asciiGauge = renderDensityGauge(65, 100, 8, true);
  assert.equal(asciiGauge.length, 8);
  assert.equal(/[^\x20-\x7E]/.test(asciiGauge), false);
});

test('renderDensitySparkTape left-pads short histories and clamps to exact width', () => {
  const shortTape = renderDensitySparkTape([10, 50, 90], 100, 6, false);
  assert.equal(shortTape.length, 6);
  assert.equal(shortTape.slice(0, 3), '░░░');
  assert.equal(shortTape[5], '█');

  const fullTape = renderDensitySparkTape([0, 30, 60, 95, 20, 80], 100, 4, true);
  assert.equal(fullTape.length, 4);
  assert.equal(/[^\x20-\x7E]/.test(fullTape), false);
});

test('classifyTelemetryBand returns explicit accessible status levels', () => {
  assert.equal(classifyTelemetryBand(0.2), 'NOMINAL');
  assert.equal(classifyTelemetryBand(0.55), 'ELEVATED');
  assert.equal(classifyTelemetryBand(0.85), 'CRITICAL');
});

test('computeOrderThroughput counts trailing 60s OMS orders, fills, working orders, and WS tick rate', () => {
  const now = 1_760_000_120_000;
  const orders: PaperOrder[] = [
    {
      id: 'ORD-1',
      intentId: 'INT-1',
      clientOrderId: 'CL-ORD-1',
      symbol: 'BTC/USD',
      side: 'BUY',
      orderType: 'MARKET',
      timeInForce: 'GTC',
      qty: 0.1,
      filledQty: 0.1,
      requestedPrice: 60000,
      fillPrice: 60000,
      feeUsd: 2.4,
      slippageUsd: 1.8,
      reduceOnly: false,
      status: 'FILLED',
      mode: 'PAPER',
      provider: 'HYPERLIQUID',
      createdAt: now - 15_000,
      updatedAt: now - 15_000,
    },
    {
      id: 'ORD-2',
      intentId: 'INT-2',
      clientOrderId: 'CL-ORD-2',
      symbol: 'ETH/USD',
      side: 'BUY',
      orderType: 'LIMIT',
      timeInForce: 'GTC',
      qty: 1,
      filledQty: 0,
      requestedPrice: 1600,
      fillPrice: null,
      feeUsd: 0,
      slippageUsd: 0,
      reduceOnly: false,
      status: 'ACKNOWLEDGED',
      mode: 'PAPER',
      provider: 'HYPERLIQUID',
      createdAt: now - 120_000, // older than 60s window
      updatedAt: now - 120_000,
    },
  ];
  const intents: OrderIntent[] = [];

  const metrics = computeOrderThroughput(orders, intents, 15, 3, now);
  assert.equal(metrics.ordersLast60s, 1);
  assert.equal(metrics.ordersPerMin, 1);
  assert.equal(metrics.filledCount, 1);
  assert.equal(metrics.workingCount, 1);
  assert.equal(metrics.ticksPerSec, 5);
  assert.ok(metrics.loadRatio > 0 && metrics.loadRatio <= 1);
});

test('formatTelemetrySnapshotAscii renders uniform-width aligned box in strict ASCII mode', () => {
  const out = formatTelemetrySnapshotAscii(
    {
      cpuPct: 24.5,
      eventLoopLagMs: 1.4,
      heapUsedMb: 120,
      heapTotalMb: 256,
      apiRttMs: 18,
      providerLatencyMs: 210,
      ordersPerMin: 3,
      ticksPerSec: 6.4,
      filledCount: 4,
      workingCount: 1,
      wsConnectedCount: 2,
    },
    true
  );
  const lines = out.split('\n');
  const expectedLen = lines[0].length;
  for (const line of lines) {
    assert.equal(line.length, expectedLen);
    assert.equal(/[^\x20-\x7E]/.test(line), false);
  }
});
