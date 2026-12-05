import test from 'node:test';
import assert from 'node:assert/strict';
import {
  extractYamlBlockFromMarkdown,
  normalizeImbalanceToBidShare,
  parseAiFollowUps,
  renderAsciiMarketSummaryTable,
  renderAsciiProgressBar,
  renderAsciiSparkline,
  renderAsciiTelemetryCard,
  renderCompactAsciiLogo,
  renderQuantOsBanner,
} from './ascii-art';

test('ASCII banner and compact logo maintain uniform line widths and 7-bit ASCII compliance', () => {
  for (const strict of [true, false]) {
    const banner = renderQuantOsBanner(strict);
    const lines = banner.split('\n');
    const widths = new Set(lines.map((l) => l.length));
    assert.equal(widths.size, 1, `Banner lines must have identical width (strict=${strict})`);
    assert.ok(banner.includes('QUANT TERMINAL'));
    assert.ok(/^[\x20-\x7E\n]+$/.test(banner));
  }

  const logo = renderCompactAsciiLogo(true);
  assert.ok(/^[\x20-\x7E\n]+$/.test(logo), 'Compact logo must contain only printable 7-bit ASCII');
});

test('ASCII progress bar, sparkline, and L2 imbalance normalization scale deterministically', () => {
  assert.equal(renderAsciiProgressBar(50, 0, 100, 10, true), '[#####.....]');
  assert.equal(renderAsciiProgressBar(0, 0, 100, 8, true), '[........]');
  assert.equal(renderAsciiProgressBar(100, 0, 100, 8, true), '[########]');

  assert.equal(normalizeImbalanceToBidShare(0), 0.5);
  assert.equal(normalizeImbalanceToBidShare(-1), 0);
  assert.equal(normalizeImbalanceToBidShare(1), 1);
  assert.equal(Math.round(normalizeImbalanceToBidShare(-0.8) * 100), 10);

  const spark = renderAsciiSparkline([10, 20, 30, 40, 50], true);
  assert.equal(spark.length, 5);
  assert.equal(spark[0], '.');
  assert.equal(spark[4], '#');
});

test('renderAsciiTelemetryCard renders perfectly aligned borders and normalized bid share', () => {
  const card = renderAsciiTelemetryCard({
    symbol: 'BTC/USD',
    timeframe: '15m',
    quote: {
      symbol: 'BTC/USD',
      name: 'Bitcoin Perpetual',
      assetClass: 'CRYPTO',
      instrumentType: 'PERPETUAL',
      exchange: 'Hyperliquid',
      price: 60125.5,
      bid: 60125,
      ask: 60126,
      prevClose: 58850,
      change24h: 1275.5,
      changePct24h: 2.15,
      high24h: 61000,
      low24h: 58500,
      volume24h: 1200000,
      fundingRate: 0.0001,
      openInterest: 35000,
      provider: 'HYPERLIQUID',
      status: 'LIVE',
      sessionState: 'OPEN_24_7',
      timestamp: Date.now(),
      receivedAt: Date.now(),
      latencyMs: 120,
      dataQualityScore: 99,
      tradableInPaper: true,
    },
    indicators: null,
    orderBook: {
      symbol: 'BTC/USD',
      provider: 'HYPERLIQUID',
      status: 'LIVE',
      timestamp: Date.now(),
      receivedAt: Date.now(),
      latencyMs: 120,
      bestBid: 60125,
      bestAsk: 60126,
      spreadAbs: 1,
      spreadBps: 0.17,
      imbalanceRatio: -0.8,
      bids: [],
      asks: [],
    },
    portfolio: null,
    strictAscii: true,
  });

  const lines = card.split('\n');
  const widths = new Set(lines.map((l) => l.length));
  assert.equal(widths.size, 1, 'Every row in telemetry card must have identical character width');
  assert.ok(card.includes('LIVE TELEMETRY // BTC/USD (15m) [HYPERLIQUID]'));
  assert.ok(card.includes('10%B'), 'Negative imbalanceRatio (-0.8) must display 10%B, never negative %B');
  assert.ok(/^[\x20-\x7E\n]+$/.test(card));

  const table = renderAsciiMarketSummaryTable([], true);
  assert.ok(table.includes('SYMBOL'));
});

test('extractYamlBlockFromMarkdown and parseAiFollowUps parse structured AI responses cleanly', () => {
  const sample = `### Regime Read
BTC/USD is trending up with RSI 58.2.

\`\`\`yaml
name: ai_trend_pullback
entry:
  conditions:
    - supertrend_up
    - rsi_14 > 50
exit:
  conditions:
    - supertrend_down
risk:
  risk_per_trade_percent: 1.0
  stop_loss_atr_multiplier: 2.0
  leverage: 1
\`\`\`

### FOLLOW_UP_QUESTIONS
- How does this setup behave during high ATR regimes?
- What happens if we tighten the stop to 1.5x ATR?
- Check order book spread and macro blackout risks for BTC/USD`;

  const yaml = extractYamlBlockFromMarkdown(sample);
  assert.ok(yaml);
  assert.ok(yaml.includes('name: ai_trend_pullback'));
  assert.ok(yaml.includes('supertrend_up'));

  const parsed = parseAiFollowUps(sample);
  assert.equal(parsed.followUps.length, 3);
  assert.equal(parsed.followUps[0], 'How does this setup behave during high ATR regimes?');
  assert.ok(!parsed.body.includes('FOLLOW_UP_QUESTIONS'));
  assert.ok(parsed.body.includes('### Regime Read'));
});
