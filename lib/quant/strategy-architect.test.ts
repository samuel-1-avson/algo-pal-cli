import assert from 'node:assert/strict';
import test from 'node:test';
import type { Candle } from '../types';
import { computeIndicatorSnapshot } from './indicators';
import {
  backtestYamlStrategy,
  evaluateYamlStrategyAtBar,
  parseAndValidateYamlStrategy,
  serializeYamlStrategy,
} from './yaml-strategy';
import {
  renderArchitectAsciiTable,
  runStrategyEnhancementPipeline,
  sanitizeConditionList,
} from './strategy-architect';

function buildSyntheticCandles(count = 160): Candle[] {
  const candles: Candle[] = [];
  let price = 100;
  const baseTime = Date.UTC(2026, 0, 1, 0, 0, 0);
  for (let i = 0; i < count; i++) {
    // Deterministic multi-cycle trend + pullback waves so both trend and reversion triggers fire
    const wave = Math.sin(i / 7) * 2.4 + Math.cos(i / 17) * 1.5;
    const drift = i < 55 ? 0.35 : i < 95 ? -0.22 : 0.42;
    const open = price;
    const close = Math.max(20, open + drift + wave * 0.45);
    const high = Math.max(open, close) + 1.1 + Math.abs(Math.sin(i * 0.7)) * 0.8;
    const low = Math.max(10, Math.min(open, close) - 1.0 - Math.abs(Math.cos(i * 0.5)) * 0.7);
    const volume = 1000 + Math.round(Math.abs(Math.sin(i / 4)) * 900);
    candles.push({
      time: baseTime + i * 15 * 60_000,
      open: Number(open.toFixed(4)),
      high: Number(high.toFixed(4)),
      low: Number(low.toFixed(4)),
      close: Number(close.toFixed(4)),
      volume,
    });
    price = close;
  }
  return candles;
}

test('YAML parser validates extended risk controls and round-trips via serializeYamlStrategy', () => {
  const yaml = `name: momentum_alpha
description: "User baseline: breakout with trailing stop and cooldown"
entry:
  conditions:
    - ema_20 > ema_50
    - adx_14 > 25
    - roc_12 > 0
exit:
  conditions:
    - close < ema_50
risk:
  risk_per_trade_percent: 1.25
  stop_loss_atr_multiplier: 1.8
  take_profit_rr: 2.5
  trailing_stop_atr_multiplier: 1.6
  cooldown_bars: 3
  leverage: 5
`;
  const parsed = parseAndValidateYamlStrategy(yaml);
  assert.equal(parsed.valid, true);
  assert.ok(parsed.strategy);
  assert.equal(parsed.strategy.takeProfitRR, 2.5);
  assert.equal(parsed.strategy.trailingStopAtrMult, 1.6);
  assert.equal(parsed.strategy.cooldownBars, 3);
  assert.ok(parsed.strategy.warnings.some((w) => w.includes('clamped to 1x')));

  const roundTripped = parseAndValidateYamlStrategy(serializeYamlStrategy(parsed.strategy));
  assert.equal(roundTripped.valid, true);
  assert.deepEqual(roundTripped.strategy?.entryConditions, parsed.strategy.entryConditions);
  assert.equal(roundTripped.strategy?.takeProfitRR, 2.5);
  assert.equal(roundTripped.strategy?.trailingStopAtrMult, 1.6);
  assert.equal(roundTripped.strategy?.cooldownBars, 3);
});

test('evaluateYamlStrategyAtBar is strictly causal and produces valid signals', () => {
  const candles = buildSyntheticCandles(140);
  const ind = computeIndicatorSnapshot(candles);
  const parsed = parseAndValidateYamlStrategy(`name: simple_trend
entry:
  conditions:
    - close > ema_20
exit:
  conditions:
    - close < ema_20
risk:
  risk_per_trade_percent: 1.0
  stop_loss_atr_multiplier: 2.0
`);
  assert.equal(parsed.valid, true);
  let buys = 0;
  let sells = 0;
  for (let i = 0; i < candles.length; i++) {
    const sig = evaluateYamlStrategyAtBar(parsed.strategy!, candles, ind, i);
    if (i < 25) assert.equal(sig, 'HOLD');
    if (sig === 'BUY') buys++;
    if (sig === 'SELL') sells++;
  }
  assert.ok(buys > 0, 'Expected at least one BUY signal');
  assert.ok(sells > 0, 'Expected at least one SELL signal');
});

test('sanitizeConditionList drops unsupported/unsafe rules and preserves allowlisted predicates', () => {
  const cleaned = sanitizeConditionList(
    ['EMA_20 > EMA_50', 'eval(process.exit())', 'rsi_14 < 38', 'rsi_14 < 38', 'close > vwap'],
    ['supertrend_up']
  );
  assert.deepEqual(cleaned, ['ema_20 > ema_50', 'rsi_14 < 38', 'close > vwap']);
});

test('runStrategyEnhancementPipeline evaluates baseline vs enhanced variants with uniform-width ASCII table', () => {
  const candles = buildSyntheticCandles(160);
  const baseParsed = parseAndValidateYamlStrategy(`name: user_pullback
description: User baseline trend entry
entry:
  conditions:
    - close > ema_20
exit:
  conditions:
    - close < ema_20
risk:
  risk_per_trade_percent: 1.0
  stop_loss_atr_multiplier: 2.0
`);
  assert.equal(baseParsed.valid, true);

  const aiParsed = parseAndValidateYamlStrategy(`name: user_pullback_ai
description: AI upgraded pullback with trend & money flow filter
entry:
  conditions:
    - close > ema_20
    - ema_20 > ema_50
    - cmf_20 > 0
exit:
  conditions:
    - close < ema_20
risk:
  risk_per_trade_percent: 1.0
  stop_loss_atr_multiplier: 1.8
  take_profit_rr: 2.5
  trailing_stop_atr_multiplier: 1.8
  cooldown_bars: 2
`);
  assert.equal(aiParsed.valid, true);

  const report = runStrategyEnhancementPipeline({
    baseline: baseParsed.strategy!,
    aiUpgraded: aiParsed.strategy!,
    candles,
    symbol: 'BTC/USD',
    timeframe: '15m',
    provider: 'HYPERLIQUID',
    goal: 'BALANCED',
  });

  assert.equal(report.candleCount, 160);
  assert.ok(report.oosCandleCount >= 38);
  assert.ok(report.candidates.length >= 2);
  assert.ok(report.winner.compositeScore >= report.baseline.compositeScore);

  // Verify backtestYamlStrategy runs cleanly on the winning serialized YAML
  const winnerReparsed = parseAndValidateYamlStrategy(report.winner.yamlSource);
  assert.equal(winnerReparsed.valid, true);
  const reBt = backtestYamlStrategy({
    strategy: winnerReparsed.strategy!,
    symbol: 'BTC/USD',
    timeframe: '15m',
    candles,
    provider: 'HYPERLIQUID',
  });
  assert.equal(reBt.metrics.totalTrades, report.winner.backtest.metrics.totalTrades);

  // Verify uniform-width ASCII table in both Unicode and Strict ASCII modes
  for (const strictAscii of [false, true]) {
    const table = renderArchitectAsciiTable(report, { strictAscii });
    const lines = table.split('\n');
    assert.ok(lines.length >= 7);
    const width = lines[0].length;
    for (const line of lines) {
      assert.equal(line.length, width, `Line width mismatch (strict=${strictAscii}): ${line}`);
    }
    if (strictAscii) {
      assert.match(table, /^[\x20-\x7E\n]+$/);
    }
  }
});
