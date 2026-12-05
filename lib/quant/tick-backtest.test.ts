import assert from 'node:assert/strict';
import test from 'node:test';
import {
  aggregateTicksToCandles,
  exportTradesToCsv,
  extractDrawdownEpisodes,
  MAX_TICK_FILE_BYTES,
  normalizeTickTimestamp,
  parseHistoricalTickText,
  runTickBacktest,
} from './tick-backtest';
import { DEFAULT_CUSTOM_YAML } from './yaml-strategy';

/**
 * Test-local copy of the deterministic sample tick generator removed from the
 * library in 1689d0f; keeps the parser tests independent of the UI helper.
 */
function generateSampleTickCsv(
  symbol = 'BTC/USD',
  basePrice = 84_500,
  barCount = 220,
  ticksPerBar = 10
): { filename: string; csv: string; tickCount: number } {
  const safeSym = symbol.replace(/[^a-zA-Z0-9]/g, '_').toLowerCase();
  const filename = `${safeSym}_historical_ticks_sample.csv`;

  let seed = 0x51a7c391;
  const rand = () => {
    seed |= 0;
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };

  const rows: string[] = ['timestamp,price,volume,bid,ask'];
  const barStepMs = 15 * 60_000;
  const startMs = Date.UTC(2026, 2, 10, 0, 0, 0);
  let price = basePrice;

  for (let b = 0; b < barCount; b++) {
    let drift = 0;
    let volScale = 0.0012;
    if (b < 24) {
      drift = 0.0004;
      volScale = 0.0010;
    } else if (b < 62) {
      drift = 0.0022;
      volScale = 0.0013;
    } else if (b < 84) {
      drift = -0.0019;
      volScale = 0.0018;
    } else if (b < 126) {
      drift = 0.0024;
      volScale = 0.0014;
    } else if (b < 152) {
      drift = -0.0025;
      volScale = 0.0021;
    } else if (b < 194) {
      drift = 0.0026;
      volScale = 0.0015;
    } else {
      drift = -0.0012;
      volScale = 0.0016;
    }

    for (let k = 0; k < ticksPerBar; k++) {
      const tickTime = startMs + b * barStepMs + Math.floor((k * barStepMs) / ticksPerBar) + 2000;
      const shock = (rand() - 0.5) * 2 * volScale + drift / ticksPerBar;
      price = Math.max(basePrice * 0.65, price * (1 + shock));
      const spread = price * (0.0001 + rand() * 0.00014);
      const bid = price - spread / 2;
      const ask = price + spread / 2;
      const vol = Number(
        (0.25 + rand() * 2.2 + (drift > 0.001 ? 1.4 : 0) + (Math.abs(shock) > volScale * 0.7 ? 2.0 : 0)).toFixed(4)
      );
      rows.push(
        `${new Date(tickTime).toISOString()},${price.toFixed(2)},${vol},${bid.toFixed(2)},${ask.toFixed(2)}`
      );
    }
  }

  return {
    filename,
    csv: rows.join(String.fromCharCode(10)),
    tickCount: barCount * ticksPerBar,
  };
}

test('normalizeTickTimestamp handles ISO strings, Unix seconds, ms, us, and ns', () => {
  const isoMs = normalizeTickTimestamp('2026-03-10T12:00:00Z');
  assert.equal(isoMs, Date.UTC(2026, 2, 10, 12, 0, 0));
  assert.equal(normalizeTickTimestamp(Math.floor(isoMs! / 1000)), isoMs);
  assert.equal(normalizeTickTimestamp(isoMs!), isoMs);
  assert.equal(normalizeTickTimestamp(isoMs! * 1000), isoMs);
  assert.equal(normalizeTickTimestamp(isoMs! * 1_000_000), isoMs);
  assert.equal(normalizeTickTimestamp('not-a-timestamp'), null);
});

test('parseHistoricalTickText parses CSV, JSON, NDJSON, bid/ask midpoints and rejects invalid inputs', () => {
  const sample = generateSampleTickCsv('BTC/USD', 85000, 60, 4);
  const csvRes = parseHistoricalTickText(sample.csv, sample.filename);
  assert.equal(csvRes.valid, true);
  assert.equal(csvRes.ticks.length, 240);
  assert.ok(csvRes.summary);
  assert.equal(csvRes.summary.format, 'CSV');
  assert.ok(csvRes.summary.avgSpreadBps !== null && csvRes.summary.avgSpreadBps > 0);

  // JSON array with bid/ask midpoint fallback and out-of-order sorting
  const baseTs = Date.UTC(2026, 2, 10, 0, 0, 0);
  const jsonItems = Array.from({ length: 45 }, (_, i) => ({
    ts: baseTs + (44 - i) * 60_000,
    bid: 100 + i * 0.5,
    ask: 100.2 + i * 0.5,
    size: 2.5,
  }));
  const jsonRes = parseHistoricalTickText(JSON.stringify(jsonItems), 'eth_ticks.json');
  assert.equal(jsonRes.valid, true);
  assert.equal(jsonRes.summary?.format, 'JSON');
  assert.equal(jsonRes.summary?.wasSorted, true);
  assert.ok(jsonRes.ticks[0].time < jsonRes.ticks[jsonRes.ticks.length - 1].time);
  assert.ok(Math.abs(jsonRes.ticks[0].price - 122.1) < 0.01);

  // NDJSON support
  const ndjson = jsonItems.map((row) => JSON.stringify(row)).join('\n');
  const ndRes = parseHistoricalTickText(ndjson, 'tape.jsonl');
  assert.equal(ndRes.valid, true);
  assert.equal(ndRes.summary?.format, 'NDJSON');

  // Empty & oversized rejection
  assert.equal(parseHistoricalTickText('', 'empty.csv').valid, false);
  const badCsv = parseHistoricalTickText('col_a,col_b\nfoo,bar\nbaz,qux', 'bad.csv');
  assert.equal(badCsv.valid, false);
  const huge = 'a'.repeat(MAX_TICK_FILE_BYTES + 16);
  assert.equal(parseHistoricalTickText(huge, 'huge.csv').valid, false);
});

test('aggregateTicksToCandles computes exact OHLCV bars', () => {
  const t0 = Date.UTC(2026, 2, 10, 0, 0, 0);
  const candles = aggregateTicksToCandles(
    [
      { time: t0 + 1000, price: 100, volume: 2 },
      { time: t0 + 15000, price: 105, volume: 3 },
      { time: t0 + 30000, price: 98, volume: 1.5 },
      { time: t0 + 50000, price: 103, volume: 2.5 },
      { time: t0 + 65000, price: 104, volume: 4 },
    ],
    '1m'
  );

  assert.equal(candles.length, 2);
  assert.equal(candles[0].open, 100);
  assert.equal(candles[0].high, 105);
  assert.equal(candles[0].low, 98);
  assert.equal(candles[0].close, 103);
  assert.equal(candles[0].volume, 9);
  assert.equal(candles[0].trades, 4);
  assert.equal(candles[1].open, 104);
  assert.equal(candles[1].volume, 4);
});

test('extractDrawdownEpisodes identifies peak, trough, depth, and recovery accurately', () => {
  const curve = [
    { time: 1, equity: 100_000, drawdownPct: 0, benchmark: 100_000 },
    { time: 2, equity: 110_000, drawdownPct: 0, benchmark: 102_000 },
    { time: 3, equity: 99_000, drawdownPct: 10, benchmark: 98_000 },
    { time: 4, equity: 104_000, drawdownPct: 5.45, benchmark: 101_000 },
    { time: 5, equity: 112_000, drawdownPct: 0, benchmark: 105_000 },
    { time: 6, equity: 106_400, drawdownPct: 5, benchmark: 103_000 },
  ];
  const eps = extractDrawdownEpisodes(curve);
  assert.equal(eps.length, 2);
  assert.equal(eps[0].rank, 1);
  assert.equal(eps[0].recovered, true);
  assert.ok(Math.abs(eps[0].depthPct - 10) < 0.01);
  assert.equal(eps[0].barsToRecovery, 3);
  assert.equal(eps[1].recovered, false);
  assert.ok(Math.abs(eps[1].depthPct - 5) < 0.01);
});

test('runTickBacktest executes validated YAML strategy on tick data and rejects unsafe YAML', () => {
  const sample = generateSampleTickCsv('BTC/USD', 84500, 140, 10);
  const parsed = parseHistoricalTickText(sample.csv, sample.filename);
  assert.equal(parsed.valid, true);

  const res = runTickBacktest({
    ticks: parsed.ticks,
    yamlSource: DEFAULT_CUSTOM_YAML,
    symbolLabel: 'BTC/USD',
    timeframe: '15m',
    initialCapital: 100_000,
    feeBps: 4,
    slippageBps: 3,
  });

  assert.equal(res.ok, true);
  assert.ok(res.report);
  assert.equal(res.report.inputTickCount, 1400);
  assert.equal(res.report.aggregatedBarCount, 140);
  assert.equal(res.report.backtest.equityCurve.length, 140);
  assert.ok(Number.isFinite(res.report.backtest.metrics.sharpeRatio));
  assert.ok(Number.isFinite(res.report.extendedMetrics.ulcerIndex));

  // Unsafe arbitrary expression in YAML must be rejected
  const unsafeYaml = `name: bad_eval
entry:
  conditions:
    - process.exit(1)
exit:
  conditions:
    - supertrend_down
`;
  const unsafeRes = runTickBacktest({
    ticks: parsed.ticks,
    yamlSource: unsafeYaml,
    symbolLabel: 'BTC/USD',
    timeframe: '5m',
    initialCapital: 100_000,
    feeBps: 4,
    slippageBps: 3,
  });
  assert.equal(unsafeRes.ok, false);
  assert.ok(unsafeRes.errors.some((e) => e.includes('Unsupported condition')));

  // CSV formula neutralization on export
  const csvOut = exportTradesToCsv([
    {
      id: '=CMD|1',
      entryTime: 1700000000000,
      exitTime: 1700003600000,
      side: 'LONG',
      entryPrice: 100,
      exitPrice: 105,
      qty: 1,
      grossPnl: 5,
      fees: 0.1,
      slippageCost: 0.05,
      netPnl: 4.85,
      returnPct: 5,
      exitReason: 'SIGNAL',
    },
  ]);
  assert.ok(csvOut.includes("'=CMD|1"));
});
