import test from 'node:test';
import assert from 'node:assert/strict';
import {
  calcEMA,
  calcRSI,
  calcSMA,
  calcBollingerBands,
  calcATR,
  calcPearsonCorrelation,
  computeIndicatorSnapshot,
} from './indicators';
import type { Candle } from '../types';

function makeSyntheticCandles(closes: number[]): Candle[] {
  return closes.map((c, i) => ({
    time: 1_700_000_000_000 + i * 900_000,
    open: i === 0 ? c : closes[i - 1],
    high: Math.max(c, i === 0 ? c : closes[i - 1]) * 1.005,
    low: Math.min(c, i === 0 ? c : closes[i - 1]) * 0.995,
    close: c,
    volume: 100 + (i % 5) * 20,
  }));
}

test('SMA computes exact rolling arithmetic mean with null warmup', () => {
  const sma = calcSMA([10, 20, 30, 40, 50], 3);
  assert.deepEqual(sma, [null, null, 20, 30, 40]);
});

test('EMA seeds with SMA and updates causally without look-ahead', () => {
  const values = [10, 12, 14, 16, 18, 20];
  const emaFull = calcEMA(values, 3);
  const emaTrunc = calcEMA(values.slice(0, 4), 3);
  assert.equal(emaFull[2], 12);
  assert.equal(emaFull[3], emaTrunc[3]); // No look-ahead from future points
});

test('RSI reaches 100 on monotonic uptrend and near 0 on monotonic downtrend', () => {
  const up = Array.from({ length: 30 }, (_, i) => 100 + i * 2);
  const down = Array.from({ length: 30 }, (_, i) => 200 - i * 2);
  const rsiUp = calcRSI(up, 14);
  const rsiDown = calcRSI(down, 14);
  assert.equal(rsiUp[rsiUp.length - 1], 100);
  assert.equal(rsiDown[rsiDown.length - 1], 0);
});

test('Bollinger Bands upper > middle > lower on non-constant series', () => {
  const closes = Array.from({ length: 30 }, (_, i) => 100 + Math.sin(i * 0.5) * 5);
  const bb = calcBollingerBands(closes, 20, 2);
  const last = closes.length - 1;
  assert.ok(bb.upper[last]! > bb.middle[last]!);
  assert.ok(bb.middle[last]! > bb.lower[last]!);
});

test('ATR and full IndicatorSnapshot classify strong uptrend as TRENDING_UP', () => {
  const closes = Array.from({ length: 70 }, (_, i) => 100 + i * 1.4 + (i % 2 === 0 ? 0.3 : -0.1));
  const candles = makeSyntheticCandles(closes);
  const atr = calcATR(candles, 14);
  assert.ok((atr[atr.length - 1] ?? 0) > 0);

  const snap = computeIndicatorSnapshot(candles);
  assert.equal(snap.regime.classification, 'TRENDING_UP');
  assert.ok(snap.latest.ema20! > snap.latest.ema50!);
  assert.equal(snap.structure.label, 'HEURISTIC_MARKET_STRUCTURE');
});

test('Pearson correlation equals +1 for identical series and -1 for inverse series', () => {
  const a = [1, 2, 3, 4, 5, 6, 7];
  const b = [2, 4, 6, 8, 10, 12, 14];
  const c = [14, 12, 10, 8, 6, 4, 2];
  assert.ok(Math.abs((calcPearsonCorrelation(a, b) ?? 0) - 1) < 1e-9);
  assert.ok(Math.abs((calcPearsonCorrelation(a, c) ?? 0) + 1) < 1e-9);
});
