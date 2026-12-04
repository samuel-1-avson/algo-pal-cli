import test from 'node:test';
import assert from 'node:assert/strict';
import type { Candle } from '../types';
import { computeIndicatorSnapshot } from './indicators';
import { parseAndValidateYamlStrategy } from './yaml-strategy';
import {
  YAML_STRATEGY_PRESETS,
  appendYamlCondition,
  buildIndicatorVisualizerSeries,
  renderAsciiOscillatorSparkline,
} from './visualizer-data';

function makeDeterministicCandles(count: number): Candle[] {
  const out: Candle[] = [];
  let price = 100;
  for (let i = 0; i < count; i++) {
    const wave = Math.sin(i / 6) * 2.2 + 0.15;
    const open = price;
    const close = Math.max(10, open + wave);
    const high = Math.max(open, close) + 0.9;
    const low = Math.min(open, close) - 0.8;
    out.push({
      time: 1_700_000_000_000 + i * 900_000,
      open,
      high,
      low,
      close,
      volume: 120 + (i % 7) * 25,
    });
    price = close;
  }
  return out;
}

test('All built-in YAML strategy presets pass strict zero-eval schema validation', () => {
  assert.ok(YAML_STRATEGY_PRESETS.length >= 4);
  for (const preset of YAML_STRATEGY_PRESETS) {
    const res = parseAndValidateYamlStrategy(preset.yaml);
    assert.equal(res.valid, true, `Preset ${preset.id} failed: ${res.errors.join(', ')}`);
    assert.ok(res.strategy);
    assert.ok(res.strategy.entryConditions.length >= 1);
    assert.ok(res.strategy.exitConditions.length >= 1);
  }
});

test('appendYamlCondition inserts new rules cleanly and deduplicates existing conditions', () => {
  const base = YAML_STRATEGY_PRESETS[0].yaml;
  const withAdded = appendYamlCondition(base, 'entry', 'adx_14 > 20');
  const parsed1 = parseAndValidateYamlStrategy(withAdded);
  assert.equal(parsed1.valid, true);
  assert.ok(parsed1.strategy?.entryConditions.includes('adx_14 > 20'));

  const deduped = appendYamlCondition(withAdded, 'entry', 'adx_14 > 20');
  const parsed2 = parseAndValidateYamlStrategy(deduped);
  assert.equal(
    parsed2.strategy?.entryConditions.filter((c) => c === 'adx_14 > 20').length,
    1
  );

  const withExit = appendYamlCondition(deduped, 'exit', 'rsi_14 > 70');
  const parsed3 = parseAndValidateYamlStrategy(withExit);
  assert.equal(parsed3.valid, true);
  assert.ok(parsed3.strategy?.exitConditions.includes('rsi_14 > 70'));
});

test('buildIndicatorVisualizerSeries computes causal RSI, MACD, Stochastic, and Volatility/Flow series', () => {
  const candles = makeDeterministicCandles(90);
  const snapshot = computeIndicatorSnapshot(candles);
  const bundle = buildIndicatorVisualizerSeries(candles, snapshot, 60);

  assert.ok(bundle);
  assert.equal(bundle.barCount, 60);
  assert.equal(bundle.rsi.points.length, 60);
  assert.equal(bundle.macd.points.length, 60);
  assert.equal(bundle.stoch.points.length, 60);
  assert.equal(bundle.volFlow.points.length, 60);

  assert.ok(bundle.rsi.latest !== null && bundle.rsi.latest >= 0 && bundle.rsi.latest <= 100);
  assert.ok(bundle.macd.latestHist !== null && Number.isFinite(bundle.macd.latestHist));
  assert.ok(bundle.stoch.latestK !== null && bundle.stoch.latestK >= 0 && bundle.stoch.latestK <= 100);
  assert.ok(bundle.volFlow.latestAtrPct !== null && bundle.volFlow.latestAtrPct > 0);
});

test('renderAsciiOscillatorSparkline outputs strict 7-bit ASCII when strictAscii=true', () => {
  const ascii = renderAsciiOscillatorSparkline([10, 30, 50, 70, 90], 20, 0, 100, true);
  assert.equal(ascii.length, 20);
  assert.match(ascii, /^[\x20-\x7E]+$/);
});
