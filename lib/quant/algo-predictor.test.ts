import test from 'node:test';
import assert from 'node:assert/strict';
import type { Candle, OrderBookSnapshot } from '../types';
import { STRATEGY_REGISTRY, evaluateStrategyAtBar } from './strategies';
import { computeIndicatorSnapshot } from './indicators';
import {
  computeAlgoCompositeScore,
  evaluateAllAlgorithmsOnMarket,
  generateMarketPrediction,
} from './algo-predictor';

function makeTrendingCandles(count: number, startPrice: number, driftPerBar: number): Candle[] {
  const candles: Candle[] = [];
  let price = startPrice;
  const baseTime = 1_730_000_000_000;
  for (let i = 0; i < count; i++) {
    const wave = Math.sin(i * 0.35) * (startPrice * 0.004);
    const open = price;
    const close = Math.max(1, open + driftPerBar + wave);
    const high = Math.max(open, close) + startPrice * 0.003;
    const low = Math.min(open, close) - startPrice * 0.0025;
    const volume = 100 + (i % 7) * 28 + (close > open ? 45 : 10);
    candles.push({
      time: baseTime + i * 900_000,
      open,
      high,
      low,
      close,
      volume,
    });
    price = close;
  }
  return candles;
}

test('STRATEGY_REGISTRY exposes all 14 causal algorithm systems and evaluates without errors', () => {
  assert.equal(STRATEGY_REGISTRY.length, 14);
  const candles = makeTrendingCandles(120, 50_000, 55);
  const ind = computeIndicatorSnapshot(candles);

  for (const strat of STRATEGY_REGISTRY) {
    assert.ok(strat.name.length > 3);
    assert.ok(strat.yamlTemplate.includes(strat.id));
    const sig = evaluateStrategyAtBar(strat.id, candles, ind, candles.length - 1);
    assert.ok(['BUY', 'SELL', 'HOLD'].includes(sig), `Unexpected signal ${sig} for ${strat.id}`);
  }
});

test('evaluateAllAlgorithmsOnMarket ranks all 14 algorithms deterministically with valid metrics', () => {
  const candles = makeTrendingCandles(140, 2000, 4.5);
  const rows = evaluateAllAlgorithmsOnMarket({
    symbol: 'ETH/USD',
    timeframe: '15m',
    candles,
    provider: 'HYPERLIQUID',
  });

  assert.equal(rows.length, 14);
  for (let i = 0; i < rows.length; i++) {
    const r = rows[i];
    assert.ok(r.winRatePct >= 0 && r.winRatePct <= 100);
    assert.ok(r.compositeScore >= 5 && r.compositeScore <= 98);
    assert.ok(r.conviction >= 15 && r.conviction <= 95);
    assert.ok(r.maxDrawdownPct >= 0);
    if (i > 0) {
      assert.ok(rows[i - 1].compositeScore >= r.compositeScore);
    }
  }
});

test('generateMarketPrediction produces bullish forecast, 6 factors, and valid ATR bracket blueprint on uptrend', () => {
  const candles = makeTrendingCandles(140, 60_000, 120);
  const orderBook: OrderBookSnapshot = {
    symbol: 'BTC/USD',
    provider: 'HYPERLIQUID',
    status: 'LIVE',
    timestamp: Date.now(),
    receivedAt: Date.now(),
    latencyMs: 25,
    bids: [{ price: 75000, size: 12, total: 12 }],
    asks: [{ price: 75005, size: 3, total: 3 }],
    bestBid: 75000,
    bestAsk: 75005,
    spreadAbs: 5,
    spreadBps: 0.67,
    imbalanceRatio: 0.6,
  };

  const brief = generateMarketPrediction({
    symbol: 'BTC/USD',
    timeframe: '15m',
    candles,
    provider: 'HYPERLIQUID',
    orderBook,
  });

  assert.equal(brief.direction, 'BULLISH');
  assert.ok(brief.confidencePct >= 50 && brief.confidencePct <= 90);
  assert.equal(brief.factors.length, 6);
  assert.equal(brief.algorithms.length, 14);
  assert.equal(
    brief.consensus.buyCount + brief.consensus.sellCount + brief.consensus.holdCount,
    14
  );
  assert.ok(brief.blueprint.stopLossPrice < brief.blueprint.entryPrice);
  assert.ok(brief.blueprint.takeProfit1Price > brief.blueprint.entryPrice);
  assert.ok(brief.blueprint.takeProfit2Price > brief.blueprint.takeProfit1Price);
});

test('generateMarketPrediction detects bearish bias on persistent downtrend', () => {
  const candles = makeTrendingCandles(140, 60_000, -140);
  const brief = generateMarketPrediction({
    symbol: 'BTC/USD',
    timeframe: '15m',
    candles,
    provider: 'HYPERLIQUID',
  });

  assert.equal(brief.direction, 'BEARISH');
  assert.ok(brief.compositeScore < 0);
  assert.ok(brief.blueprint.entryPrice > 0);
});

test('computeAlgoCompositeScore rewards high win-rate & profit factor while penalizing drawdown', () => {
  const strong = computeAlgoCompositeScore({
    winRatePct: 68,
    profitFactor: 2.3,
    sharpeRatio: 2.1,
    totalReturnPct: 6.4,
    maxDrawdownPct: 1.8,
    totalTrades: 9,
  });
  const weak = computeAlgoCompositeScore({
    winRatePct: 28,
    profitFactor: 0.6,
    sharpeRatio: -0.8,
    totalReturnPct: -4.2,
    maxDrawdownPct: 9.5,
    totalTrades: 9,
  });
  const flat = computeAlgoCompositeScore({
    winRatePct: 0,
    profitFactor: 0,
    sharpeRatio: 0,
    totalReturnPct: 0,
    maxDrawdownPct: 0,
    totalTrades: 0,
  });

  assert.ok(strong > 75);
  assert.ok(strong > flat);
  assert.ok(flat > weak);
});
