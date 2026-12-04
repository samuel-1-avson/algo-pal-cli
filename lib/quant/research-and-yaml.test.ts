import test from 'node:test';
import assert from 'node:assert/strict';
import type { Candle } from '../types';
import { computeIndicatorSnapshot } from './indicators';
import { backtestYamlStrategy, DEFAULT_CUSTOM_YAML, parseAndValidateYamlStrategy } from './yaml-strategy';
import {
  buildBacktestHtmlReport,
  runBlockBootstrapMonteCarlo,
  runParameterGridOptimization,
  runWalkForwardValidation,
} from './research';
import { runHistoricalBacktest } from './backtest';

function makeWaveCandles(count: number): Candle[] {
  const start = Date.UTC(2026, 0, 1, 0, 0, 0);
  const out: Candle[] = [];
  let px = 100;
  for (let i = 0; i < count; i++) {
    const drift = Math.sin(i / 8) * 2.2 + 0.15;
    const open = px;
    const close = Math.max(10, open + drift);
    const high = Math.max(open, close) + 1.1;
    const low = Math.min(open, close) - 1.1;
    out.push({
      time: start + i * 900_000,
      open,
      high,
      low,
      close,
      volume: 100 + (i % 11) * 18,
    });
    px = close;
  }
  return out;
}

test('computeIndicatorSnapshot produces causal expanded indicators (Supertrend, Ichimoku, Stoch, CCI, MFI, CMF, Fib)', () => {
  const candles = makeWaveCandles(120);
  const snap = computeIndicatorSnapshot(candles);
  assert.ok(snap.latest.wma20 !== null);
  assert.ok(snap.latest.hma20 !== null);
  assert.ok(snap.latest.supertrend !== null);
  assert.ok(snap.latest.supertrendDir === 'UP' || snap.latest.supertrendDir === 'DOWN');
  assert.ok(snap.latest.ichimokuTenkan !== null && snap.latest.ichimokuKijun !== null);
  assert.ok(snap.latest.stochK !== null && snap.latest.stochK >= 0 && snap.latest.stochK <= 100);
  assert.ok(snap.latest.cci20 !== null);
  assert.ok(snap.latest.williamsR14 !== null && snap.latest.williamsR14 <= 0 && snap.latest.williamsR14 >= -100);
  assert.ok(snap.latest.keltnerUpper !== null && snap.latest.keltnerLower !== null);
  assert.ok(snap.latest.mfi14 !== null && snap.latest.cmf20 !== null);
  assert.ok(snap.structure.fib382 !== null && snap.structure.fib618 !== null);
});

test('YAML strategy parser validates allowlisted rules and rejects arbitrary expressions', () => {
  const ok = parseAndValidateYamlStrategy(DEFAULT_CUSTOM_YAML);
  assert.equal(ok.valid, true);
  assert.ok(ok.strategy);

  const bad = parseAndValidateYamlStrategy(`name: exploit_test
entry:
  conditions:
    - process.exit(1)
exit:
  conditions:
    - supertrend_down
`);
  assert.equal(bad.valid, false);
  assert.ok(bad.errors.some((e) => e.includes('Unsupported condition')));
});

test('YAML causal backtest, Grid Optimization, Walk-Forward OOS, Monte Carlo & HTML export execute deterministically', () => {
  const candles = makeWaveCandles(160);
  const parsed = parseAndValidateYamlStrategy(DEFAULT_CUSTOM_YAML);
  assert.ok(parsed.strategy);

  const yRes = backtestYamlStrategy({
    strategy: parsed.strategy,
    symbol: 'BTC/USD',
    timeframe: '15m',
    candles,
    provider: 'HYPERLIQUID',
  });
  assert.equal(yRes.candleCount, 160);
  assert.ok(Number.isFinite(yRes.finalEquity));

  const opt = runParameterGridOptimization({
    symbol: 'BTC/USD',
    timeframe: '15m',
    strategyId: 'ema_crossover',
    candles,
    provider: 'HYPERLIQUID',
    initialCapital: 100_000,
    feeBps: 4,
    slippageBps: 3,
  });
  assert.equal(opt.trials.length, 16);
  assert.ok(opt.bestTrial !== null);

  const wf = runWalkForwardValidation({
    symbol: 'BTC/USD',
    timeframe: '15m',
    strategyId: 'ema_crossover',
    candles,
    provider: 'HYPERLIQUID',
    initialCapital: 100_000,
    feeBps: 4,
    slippageBps: 3,
  });
  assert.ok(wf.windows.length >= 2);
  assert.ok(['ROBUST', 'MODERATE', 'OVERFIT_WARNING'].includes(wf.verdict));

  const bt = runHistoricalBacktest(
    {
      symbol: 'BTC/USD',
      timeframe: '15m',
      strategyId: 'ema_crossover',
      initialCapital: 100_000,
      feeBps: 4,
      slippageBps: 3,
      riskPerTradePct: 1,
      stopLossAtrMult: 2,
    },
    candles,
    'HYPERLIQUID'
  );
  const mc1 = runBlockBootstrapMonteCarlo(bt, 150, 5);
  const mc2 = runBlockBootstrapMonteCarlo(bt, 150, 5);
  assert.equal(mc1.medianEquity, mc2.medianEquity, 'Seeded Monte Carlo must be reproducible');
  assert.ok(mc1.p05Equity <= mc1.medianEquity && mc1.medianEquity <= mc1.p95Equity);

  const html = buildBacktestHtmlReport(bt, mc1);
  assert.ok(html.includes('<!DOCTYPE html>') && html.includes('QUANT//OS HISTORICAL RESEARCH REPORT'));
});
