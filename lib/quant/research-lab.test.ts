import assert from 'node:assert/strict';
import test from 'node:test';
import {
  buildResearchLabPrompt,
  createDefaultResearchLabInput,
  normalizeResearchLabInput,
  renderResearchLabAsciiSummary,
  validateResearchLabStep,
} from './research-lab';
import { parseAndValidateYamlStrategy } from './yaml-strategy';

test('validateResearchLabStep catches invalid step inputs and accepts complete blueprints', () => {
  const valid = createDefaultResearchLabInput('ETH/USD', '1h');
  assert.equal(validateResearchLabStep(1, valid).valid, true);
  assert.equal(validateResearchLabStep(2, valid).valid, true);
  assert.equal(validateResearchLabStep(3, valid).valid, true);

  const badStep1 = { ...valid, strategyName: 'ab', thesis: 'short' };
  assert.equal(validateResearchLabStep(1, badStep1).valid, false);
  assert.ok(validateResearchLabStep(1, badStep1).errors.length >= 2);

  const badStep2 = { ...valid, selectedIndicators: [] };
  assert.equal(validateResearchLabStep(2, badStep2).valid, false);

  const badStep3 = { ...valid, riskPerTradePct: 9.5, stopLossAtrMult: 0.1 };
  assert.equal(validateResearchLabStep(3, badStep3).valid, false);
});

test('normalizeResearchLabInput clamps risk parameters and sanitizes indicator/strategy fields', () => {
  const res = normalizeResearchLabInput({
    strategyName: 'My Super Strategy!! #1',
    symbol: 'sol/usd',
    timeframe: '4h',
    style: 'MOMENTUM_BREAKOUT',
    thesis: 'Buy strong breakout moves above Keltner channels with rising ADX and volume confirmation.',
    selectedIndicators: ['KELTNER', 'ADX_14', 'INVALID_IND', 'VOLUME'],
    riskAppetite: 'AGGRESSIVE',
    riskPerTradePct: 99,
    stopLossAtrMult: 0.1,
    takeProfitRR: 15,
    trailingStopAtrMult: 12,
    cooldownBars: 50,
  });

  assert.equal(res.valid, true);
  assert.ok(res.data);
  assert.equal(res.data.strategyName, 'my_super_strategy_1');
  assert.equal(res.data.symbol, 'SOL/USD');
  assert.deepEqual(res.data.selectedIndicators, ['KELTNER', 'ADX_14', 'VOLUME']);
  assert.equal(res.data.riskPerTradePct, 2.5);
  assert.equal(res.data.stopLossAtrMult, 0.8);
  assert.equal(res.data.takeProfitRR, 6.0);
  assert.equal(res.data.trailingStopAtrMult, 4.5);
  assert.equal(res.data.cooldownBars, 8);
});

test('buildResearchLabPrompt and renderResearchLabAsciiSummary produce structured uniform-width output', () => {
  const input = createDefaultResearchLabInput('BTC/USD', '15m');
  const prompt = buildResearchLabPrompt(input);
  assert.ok(prompt.includes('BTC/USD (15m)'));
  assert.ok(prompt.includes('EMA 20 / 50 Trend'));
  assert.ok(prompt.includes('RISK_APPETITE: MODERATE'));

  const parsed = parseAndValidateYamlStrategy(`name: ema_rsi_pullback_lab
description: "Test strategy"
entry:
  conditions:
    - ema_20 > ema_50
    - rsi_14 < 45
exit:
  conditions:
    - close < ema_20
risk:
  risk_per_trade_percent: 1.0
  stop_loss_atr_multiplier: 2.0
  leverage: 1
`);
  assert.equal(parsed.valid, true);

  const ascii = renderResearchLabAsciiSummary(input, parsed.strategy);
  const lines = ascii.split('\n');
  assert.ok(lines.length >= 10);
  const width = lines[0].length;
  for (const line of lines) {
    assert.equal(line.length, width, `ASCII line width mismatch: ${line}`);
  }
  assert.match(ascii, /^[\x20-\x7E\n]+$/);
});
