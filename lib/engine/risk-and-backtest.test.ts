import test from 'node:test';
import assert from 'node:assert/strict';
import { DEFAULT_RISK_POLICY, evaluatePreTradeRisk } from './risk';
import { runHistoricalBacktest } from '../quant/backtest';
import { findInstrument } from '../market/instruments';
import type { Candle, MarketQuote, PortfolioState } from '../types';

function makePortfolio(overrides?: Partial<PortfolioState>): PortfolioState {
  return {
    mode: 'PAPER',
    startingCapitalUsd: 100_000,
    netDepositsUsd: 100_000,
    cashBalanceUsd: 100_000,
    lockedMarginUsd: 0,
    equityUsd: 100_000,
    realizedPnlUsd: 0,
    unrealizedPnlUsd: 0,
    totalFeesUsd: 0,
    peakEquityUsd: 100_000,
    drawdownPct: 0,
    dailyStartEquityUsd: 100_000,
    dailyPnlPct: 0,
    leverage: 0,
    positions: [],
    equityHistory: [],
    attribution: [],
    openOrdersCount: 0,
    filledOrdersCount: 0,
    updatedAt: Date.now(),
    ...overrides,
  };
}

function makeQuote(symbol: string, price: number, overrides?: Partial<MarketQuote>): MarketQuote {
  const now = Date.now();
  return {
    symbol,
    name: symbol,
    assetClass: 'CRYPTO',
    instrumentType: 'PERPETUAL',
    exchange: 'Hyperliquid',
    provider: 'HYPERLIQUID',
    price,
    bid: price - 1,
    ask: price + 1,
    prevClose: price * 0.99,
    change24h: price * 0.01,
    changePct24h: 1,
    high24h: price * 1.02,
    low24h: price * 0.98,
    volume24h: 500_000_000,
    status: 'LIVE',
    sessionState: 'OPEN_24_7',
    timestamp: now,
    receivedAt: now,
    latencyMs: 42,
    dataQualityScore: 99,
    tradableInPaper: true,
    ...overrides,
  };
}

test('Risk engine approves compliant paper BUY order', () => {
  const btc = findInstrument('BTC/USD')!;
  const res = evaluatePreTradeRisk({
    instrument: btc,
    quote: makeQuote('BTC/USD', 60_000),
    side: 'BUY',
    qty: 0.1, // $6,000 notional <= $25k limit & 6% concentration
    orderPrice: 60_000,
    spreadBps: 1.5,
    reduceOnly: false,
    requestedMode: 'PAPER',
    portfolio: makePortfolio(),
    policy: { ...DEFAULT_RISK_POLICY },
  });
  assert.equal(res.approved, true);
  assert.equal(res.blockedReasons.length, 0);
});

test('Global Kill Switch blocks new risk-increasing BUY orders but allows reduce-only SELL close', () => {
  const btc = findInstrument('BTC/USD')!;
  const killPolicy = { ...DEFAULT_RISK_POLICY, killSwitchActive: true };

  const buyBlocked = evaluatePreTradeRisk({
    instrument: btc,
    quote: makeQuote('BTC/USD', 60_000),
    side: 'BUY',
    qty: 0.05,
    orderPrice: 60_000,
    spreadBps: 1,
    reduceOnly: false,
    requestedMode: 'PAPER',
    portfolio: makePortfolio(),
    policy: killPolicy,
  });
  assert.equal(buyBlocked.approved, false);
  assert.ok(buyBlocked.blockedReasons.some((r) => r.includes('GLOBAL_KILL_SWITCH')));

  const portfolioWithPos = makePortfolio({
    cashBalanceUsd: 94_000,
    positions: [
      {
        symbol: 'BTC/USD',
        qty: 0.1,
        avgEntryPrice: 60_000,
        markPrice: 60_000,
        marketValueUsd: 6_000,
        unrealizedPnlUsd: 0,
        unrealizedPnlPct: 0,
        realizedPnlUsd: 0,
        feesPaidUsd: 2.4,
        openedAt: Date.now() - 60_000,
        updatedAt: Date.now(),
      },
    ],
  });

  const reduceAllowed = evaluatePreTradeRisk({
    instrument: btc,
    quote: makeQuote('BTC/USD', 60_000),
    side: 'SELL',
    qty: 0.1,
    orderPrice: 60_000,
    spreadBps: 1,
    reduceOnly: true,
    requestedMode: 'PAPER',
    portfolio: portfolioWithPos,
    policy: killPolicy,
  });
  assert.equal(reduceAllowed.approved, true);
});

test('Risk engine blocks non-tradable underlying index (SPX), stale data, and live mode lock', () => {
  const spx = findInstrument('SPX')!;
  const idxRes = evaluatePreTradeRisk({
    instrument: spx,
    quote: makeQuote('SPX', 5800, { provider: 'YAHOO_FINANCE', instrumentType: 'INDEX', tradableInPaper: false }),
    side: 'BUY',
    qty: 1,
    orderPrice: 5800,
    spreadBps: null,
    reduceOnly: false,
    requestedMode: 'PAPER',
    portfolio: makePortfolio(),
    policy: { ...DEFAULT_RISK_POLICY },
  });
  assert.equal(idxRes.approved, false);
  assert.ok(idxRes.blockedReasons.some((r) => r.includes('INSTRUMENT_ELIGIBILITY')));

  const btc = findInstrument('BTC/USD')!;
  const staleRes = evaluatePreTradeRisk({
    instrument: btc,
    quote: makeQuote('BTC/USD', 60_000, { receivedAt: Date.now() - 400_000, status: 'STALE' }),
    side: 'BUY',
    qty: 0.05,
    orderPrice: 60_000,
    spreadBps: 1,
    reduceOnly: false,
    requestedMode: 'LIVE',
    portfolio: makePortfolio(),
    policy: { ...DEFAULT_RISK_POLICY },
  });
  assert.equal(staleRes.approved, false);
  assert.ok(staleRes.blockedReasons.some((r) => r.includes('LIVE_EXECUTION_LOCK')));
  assert.ok(staleRes.blockedReasons.some((r) => r.includes('DATA_FRESHNESS')));
});

test('Historical backtester executes deterministic trades and computes valid metrics', () => {
  // Synthetic isolated test dataset: dip -> sustained rally -> pullback to trigger crossover + exit
  const prices: number[] = [];
  for (let i = 0; i < 60; i++) prices.push(100 - i * 0.2); // downtrend warmup
  for (let i = 0; i < 45; i++) prices.push(88 + i * 0.8); // strong rally
  for (let i = 0; i < 25; i++) prices.push(124 - i * 0.9); // reversal

  const candles: Candle[] = prices.map((p, idx) => ({
    time: 1_700_000_000_000 + idx * 900_000,
    open: idx === 0 ? p : prices[idx - 1],
    high: Math.max(p, idx === 0 ? p : prices[idx - 1]) * 1.004,
    low: Math.min(p, idx === 0 ? p : prices[idx - 1]) * 0.996,
    close: p,
    volume: 500,
  }));

  const report = runHistoricalBacktest(
    {
      symbol: 'BTC/USD',
      timeframe: '15m',
      strategyId: 'ema_crossover',
      initialCapital: 100_000,
      feeBps: 4,
      slippageBps: 3,
      riskPerTradePct: 1.0,
      stopLossAtrMult: 2.0,
    },
    candles,
    'HYPERLIQUID'
  );

  assert.equal(report.candleCount, candles.length);
  assert.equal(report.equityCurve.length, candles.length);
  assert.ok(report.metrics.totalTrades >= 1);
  assert.ok(Number.isFinite(report.metrics.sharpeRatio));
  assert.ok(report.metrics.maxDrawdownPct >= 0);
});
