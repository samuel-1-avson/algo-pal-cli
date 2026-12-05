import test from 'node:test';
import assert from 'node:assert/strict';
import type { Candle, MarketQuote } from '@/lib/types';
import { computeIndicatorSnapshot } from '@/lib/quant/indicators';
import { buildProChartGeometry } from './pro-chart-geometry';

function makeSeries(count = 70): Candle[] {
  const base = 1_760_000_000_000;
  const candles: Candle[] = [];
  let price = 60000;
  for (let i = 0; i < count; i++) {
    const wave = Math.sin(i * 0.25) * 180 + i * 12;
    const open = price;
    const close = 60000 + wave;
    const high = Math.max(open, close) + 85;
    const low = Math.min(open, close) - 75;
    candles.push({
      time: base + i * 15 * 60_000,
      open,
      high,
      low,
      close,
      volume: 120 + (i % 10) * 35,
    });
    price = close;
  }
  return candles;
}

test('buildProChartGeometry computes valid candlestick, volume, and Y/X axis coordinates', () => {
  const candles = makeSeries(80);
  const indicators = computeIndicatorSnapshot(candles);
  const geom = buildProChartGeometry({
    candles,
    indicators,
    mode: 'CANDLE',
    overlays: {
      ema20: true,
      ema50: true,
      vwap: true,
      bbands: true,
      srLevels: true,
      supertrend: true,
      ichimoku: true,
      keltner: true,
    },
    visibleBars: 60,
    panOffset: 0,
    precision: 2,
  });

  assert.ok(geom);
  assert.equal(geom.bars.length, 60);
  assert.equal(geom.yTicks.length, 5);
  assert.equal(geom.xTicks.length, 5);

  // Descending Y-axis prices from top to bottom
  assert.ok(geom.yTicks[0].price > geom.yTicks[4].price);

  // Every bar has valid wick/body geometry
  for (const bar of geom.bars) {
    assert.ok(bar.wickTopY <= bar.bodyTopY + 0.01);
    assert.ok(bar.bodyHeight >= 1.5);
    assert.ok(bar.wickBotY >= bar.bodyTopY);
    assert.ok(bar.volHeight >= 1);
  }

  // Overlays and area paths populated
  assert.ok(geom.linePath.startsWith('M'));
  assert.ok(geom.areaPath.endsWith('Z'));
  assert.ok(geom.ema20Path.startsWith('M'));
  assert.ok(geom.bbCloudPath.endsWith('Z'));
  assert.ok(geom.supertrendSegments.length >= 1);

  // Round-trip price/Y conversion accuracy
  const midPrice = (geom.minPrice + geom.maxPrice) / 2;
  const roundTrip = geom.yToPrice(geom.priceToY(midPrice));
  assert.ok(Math.abs(roundTrip - midPrice) < 0.05);
});

test('buildProChartGeometry folds live WebSocket quote into trailing candle when not replaying', () => {
  const candles = makeSeries(40);
  const indicators = computeIndicatorSnapshot(candles);
  const quote: MarketQuote = {
    symbol: 'BTC/USD',
    name: 'Bitcoin',
    assetClass: 'CRYPTO',
    instrumentType: 'PERPETUAL',
    exchange: 'Hyperliquid',
    price: 62500,
    bid: 62499,
    ask: 62501,
    prevClose: 61300,
    change24h: 1200,
    changePct24h: 2.0,
    high24h: 62600,
    low24h: 59000,
    volume24h: 100000,
    provider: 'HYPERLIQUID',
    status: 'LIVE',
    sessionState: 'OPEN_24_7',
    timestamp: Date.now(),
    receivedAt: Date.now(),
    latencyMs: 30,
    dataQualityScore: 99,
    tradableInPaper: true,
    tradableNote: '',
  };

  const liveGeom = buildProChartGeometry({
    candles,
    indicators,
    mode: 'CANDLE',
    overlays: { ema20: false, ema50: false, vwap: false, bbands: false, srLevels: false },
    visibleBars: 40,
    panOffset: 0,
    precision: 1,
    liveQuote: quote,
    replayActive: false,
  });
  assert.ok(liveGeom);
  assert.equal(liveGeom.lastPrice, 62500);

  const replayGeom = buildProChartGeometry({
    candles,
    indicators,
    mode: 'CANDLE',
    overlays: { ema20: false, ema50: false, vwap: false, bbands: false, srLevels: false },
    visibleBars: 40,
    panOffset: 0,
    precision: 1,
    liveQuote: quote,
    replayActive: true,
  });
  assert.ok(replayGeom);
  assert.notEqual(replayGeom.lastPrice, 62500);
});

test('buildProChartGeometry handles empty candles safely', () => {
  const res = buildProChartGeometry({
    candles: [],
    indicators: null,
    mode: 'CANDLE',
    overlays: { ema20: true, ema50: true, vwap: false, bbands: false, srLevels: false },
    visibleBars: 48,
    panOffset: 0,
    precision: 2,
  });
  assert.equal(res, null);
});
