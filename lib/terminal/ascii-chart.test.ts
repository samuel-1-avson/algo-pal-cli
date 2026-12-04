import test from 'node:test';
import assert from 'node:assert/strict';
import { renderAsciiMarketChart, renderAsciiEquityCurve, toHeikinAshi } from './ascii-chart';
import { parseQuantCommand } from './cli-parser';
import { computeIndicatorSnapshot } from '../quant/indicators';
import type { Candle } from '../types';

test('ASCII chart renders strict ASCII characters when strictAscii=true', () => {
  const candles: Candle[] = Array.from({ length: 40 }, (_, i) => ({
    time: 1_700_000_000_000 + i * 900_000,
    open: 100 + i * 0.5,
    high: 101.5 + i * 0.5,
    low: 99 + i * 0.5,
    close: 100.8 + i * 0.5,
    volume: 120 + i * 3,
  }));
  const ind = computeIndicatorSnapshot(candles);
  const rendered = renderAsciiMarketChart({
    candles,
    indicators: ind,
    mode: 'CANDLE',
    overlays: { ema20: true, ema50: false, vwap: true, bbands: true, srLevels: false },
    strictAscii: true,
    widthCols: 40,
    heightRows: 12,
    panOffset: 0,
    precision: 2,
  });

  assert.equal(rendered.rows.length, 12);
  assert.equal(rendered.volumeRow.length, 40);
  // Every cell character in strict ASCII mode must be printable ASCII (0x20-0x7E)
  for (const row of rendered.rows) {
    for (const cell of row.cells) {
      const code = cell.ch.charCodeAt(0);
      assert.ok(code >= 32 && code <= 126, `Non-ASCII char found: ${cell.ch} (${code})`);
    }
  }

  const ha = toHeikinAshi(candles);
  assert.equal(ha.length, candles.length);

  const eq = renderAsciiEquityCurve(
    [{ equity: 100_000, drawdownPct: 0 }, { equity: 101_500, drawdownPct: 0 }, { equity: 100_800, drawdownPct: 0.7 }],
    24,
    6,
    true
  );
  assert.equal(eq.length, 6);
});

test('CLI command parser handles quant commands with flags and quoted prompts', () => {
  assert.deepEqual(parseQuantCommand('quant chart BTC/USD --timeframe 1h'), {
    type: 'CHART',
    symbol: 'BTC/USD',
    timeframe: '1h',
  });
  assert.deepEqual(parseQuantCommand('trade preview ETH/USD --side buy --qty 0.5'), {
    type: 'TRADE_PREVIEW',
    symbol: 'ETH/USD',
    side: 'BUY',
    qty: 0.5,
    reduceOnly: false,
  });
  assert.deepEqual(parseQuantCommand('kill-switch activate'), {
    type: 'KILL_SWITCH',
    action: 'activate',
  });
  assert.deepEqual(parseQuantCommand('ai ask "Analyze BTC regime"'), {
    type: 'AI_ASK',
    prompt: 'Analyze BTC regime',
  });
});
