import test from 'node:test';
import assert from 'node:assert/strict';
import type { Candle, MarketQuote } from '@/lib/types';
import {
  STRICT_ASCII_BLOCKS,
  UNICODE_BLOCKS,
  buildAsciiPriceVisualizerModel,
  buildColumnBlockStack,
  mergeLiveQuoteIntoCandles,
  valueToBlockChar,
} from './ascii-price-visualizer';

function makeCandles(closes: number[]): Candle[] {
  const baseTime = 1_760_000_000_000;
  return closes.map((close, idx) => {
    const open = idx === 0 ? close : closes[idx - 1];
    return {
      time: baseTime + idx * 15 * 60_000,
      open,
      high: Math.max(open, close) * 1.002,
      low: Math.min(open, close) * 0.998,
      close,
      volume: 100 + idx * 25,
    };
  });
}

test('valueToBlockChar maps extremes and midpoints across Unicode and strict ASCII ramps', () => {
  assert.equal(valueToBlockChar(0, false), UNICODE_BLOCKS[0]);
  assert.equal(valueToBlockChar(1, false), UNICODE_BLOCKS[UNICODE_BLOCKS.length - 1]);
  assert.equal(valueToBlockChar(0, true), STRICT_ASCII_BLOCKS[0]);
  assert.equal(valueToBlockChar(1, true), STRICT_ASCII_BLOCKS[STRICT_ASCII_BLOCKS.length - 1]);
  // Out-of-bounds clamping
  assert.equal(valueToBlockChar(-5, false), '▁');
  assert.equal(valueToBlockChar(99, false), '█');
});

test('buildColumnBlockStack generates exact row height with fractional crest and full base', () => {
  const fullStack = buildColumnBlockStack(1, 5, false);
  assert.equal(fullStack.length, 5);
  assert.deepEqual(fullStack, ['█', '█', '█', '█', '█']);

  const minStack = buildColumnBlockStack(0, 5, false);
  assert.equal(minStack.length, 5);
  assert.equal(minStack[4], '▂'); // minimum baseline sliver stays visible on bottom row
  assert.equal(minStack[0], ' ');

  const midStack = buildColumnBlockStack(0.5, 4, false);
  assert.equal(midStack.length, 4);
  assert.equal(midStack[3], '█');
  assert.equal(midStack[2], '█');
  assert.equal(midStack[1], ' ');
  assert.equal(midStack[0], ' ');
});

test('mergeLiveQuoteIntoCandles updates trailing candle close/high/low immutably', () => {
  const candles = makeCandles([100, 102, 101]);
  const quote: MarketQuote = {
    symbol: 'BTC/USD',
    name: 'Bitcoin',
    assetClass: 'CRYPTO',
    instrumentType: 'PERPETUAL',
    exchange: 'Hyperliquid',
    price: 110,
    bid: 109.9,
    ask: 110.1,
    prevClose: 100,
    change24h: 10,
    changePct24h: 10,
    high24h: 112,
    low24h: 98,
    volume24h: 50000,
    provider: 'HYPERLIQUID',
    status: 'LIVE',
    sessionState: 'OPEN_24_7',
    timestamp: Date.now(),
    receivedAt: Date.now(),
    latencyMs: 25,
    dataQualityScore: 99,
    tradableInPaper: true,
    tradableNote: '',
  };

  const merged = mergeLiveQuoteIntoCandles(candles, quote);
  assert.notEqual(merged, candles);
  assert.equal(candles[2].close, 101); // original array untouched
  assert.equal(merged[2].close, 110);
  assert.equal(merged[2].high, 110);
});

test('buildAsciiPriceVisualizerModel produces valid multi-row matrix, sparkline, and aligned export', () => {
  const closes = [100, 101, 103, 102, 105, 108, 107, 111, 115, 114, 118, 120];
  const candles = makeCandles(closes);

  const model = buildAsciiPriceVisualizerModel({
    symbol: 'BTC/USD',
    timeframe: '15m',
    candles,
    windowBars: 12,
    rows: 5,
    strictAscii: false,
  });

  assert.ok(model);
  assert.equal(model.columns.length, 12);
  assert.equal(model.sparkline.length, 12);
  assert.equal(model.volumeLine.length, 12);
  assert.equal(model.yAxisLabels.length, 5);
  assert.equal(model.sparkline[0], '▁');
  assert.equal(model.sparkline[11], '█');
  assert.ok(model.windowChangePct > 19.9 && model.windowChangePct < 20.1);

  // Strict ASCII mode guarantees 7-bit clean characters across copyable export
  const asciiModel = buildAsciiPriceVisualizerModel({
    symbol: 'BTC/USD',
    timeframe: '15m',
    candles,
    windowBars: 12,
    rows: 4,
    strictAscii: true,
  });
  assert.ok(asciiModel);
  const lines = asciiModel.copyableAscii.split('\n');
  const firstLen = lines[0].length;
  for (const l of lines) {
    assert.equal(l.length, firstLen);
    assert.equal(/[^\x20-\x7E]/.test(l), false);
  }
});

test('buildAsciiPriceVisualizerModel handles empty candles and flat prices gracefully', () => {
  assert.equal(
    buildAsciiPriceVisualizerModel({
      symbol: 'BTC/USD',
      timeframe: '15m',
      candles: [],
    }),
    null
  );

  const flat = buildAsciiPriceVisualizerModel({
    symbol: 'EUR/USD',
    timeframe: '1h',
    candles: makeCandles([1.1, 1.1, 1.1, 1.1, 1.1, 1.1, 1.1, 1.1]),
    windowBars: 8,
    rows: 4,
  });
  assert.ok(flat);
  assert.equal(flat.windowChangePct, 0);
  assert.equal(flat.rangePct, 0);
  assert.equal(flat.columns.length, 8);
});
