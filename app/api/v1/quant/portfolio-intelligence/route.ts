import { NextRequest, NextResponse } from 'next/server';
import { fetchAllMarketQuotes, fetchCandlesForSymbol } from '@/lib/market/providers';
import { findInstrument } from '@/lib/market/instruments';
import { getEngineSnapshot } from '@/lib/engine/store';
import { authorizeRequest } from '@/lib/engine/auth';
import { buildPortfolioIntelligenceReport } from '@/lib/quant/portfolio-intelligence';
import type { Candle, Timeframe } from '@/lib/types';

export const dynamic = 'force-dynamic';

const VALID_TIMEFRAMES = new Set<Timeframe>(['1m', '5m', '15m', '1h', '4h', '1d']);

/**
 * GET /api/v1/quant/portfolio-intelligence
 * Evaluates all four portfolio governance pillars from authoritative paper OMS state
 * and real live OHLCV market feeds:
 *   1. Live Strategy Drift & Auto-Degradation Monitor
 *   2. Market Regime Detector & Dynamic Bot Router
 *   3. Portfolio Correlation Matrix & Risk-Parity Allocator
 *   4. Post-Trade Execution Quality (TCA + MAE/MFE)
 */
export async function GET(req: NextRequest) {
  const auth = authorizeRequest(req, 'VIEWER');
  if (!auth.allowed) {
    return NextResponse.json({ error: auth.error }, { status: 403 });
  }
  try {
    const rawSymbol = req.nextUrl.searchParams.get('symbol')?.trim().toUpperCase();
    const rawTf = req.nextUrl.searchParams.get('timeframe')?.trim() as Timeframe | undefined;
    const fallbackTf: Timeframe = rawTf && VALID_TIMEFRAMES.has(rawTf) ? rawTf : '15m';

    const quotes = await fetchAllMarketQuotes();
    const quotesMap = new Map(quotes.map((q) => [q.symbol, q]));
    const snap = getEngineSnapshot(quotesMap);

    // Deduplicate market candle fetches across active bots, open positions, and selected symbol
    const uniqueFeeds = new Map<string, { symbol: string; timeframe: Timeframe }>();
    for (const bot of snap.bots) {
      const key = `${bot.symbol}::${bot.timeframe}`;
      if (!uniqueFeeds.has(key)) {
        uniqueFeeds.set(key, { symbol: bot.symbol, timeframe: bot.timeframe });
      }
    }
    for (const pos of snap.portfolio.positions) {
      const key = `${pos.symbol}::${fallbackTf}`;
      if (!Array.from(uniqueFeeds.keys()).some((k) => k.startsWith(`${pos.symbol}::`))) {
        uniqueFeeds.set(key, { symbol: pos.symbol, timeframe: fallbackTf });
      }
    }
    if (rawSymbol && findInstrument(rawSymbol)) {
      const key = `${rawSymbol}::${fallbackTf}`;
      if (!uniqueFeeds.has(key)) {
        uniqueFeeds.set(key, { symbol: rawSymbol, timeframe: fallbackTf });
      }
    }

    // Ensure at least core multi-asset benchmark feeds are present if fleet is empty
    if (uniqueFeeds.size === 0) {
      for (const sym of ['BTC/USD', 'ETH/USD', 'SOL/USD', 'XAU/USD']) {
        uniqueFeeds.set(`${sym}::${fallbackTf}`, { symbol: sym, timeframe: fallbackTf });
      }
    }

    const candlesByBotKey = new Map<string, { candles: Candle[]; provider: string }>();
    await Promise.all(
      Array.from(uniqueFeeds.entries()).map(async ([key, { symbol, timeframe }]) => {
        try {
          const series = await fetchCandlesForSymbol(symbol, timeframe, 180);
          candlesByBotKey.set(key, { candles: series.candles, provider: series.provider });
        } catch {
          candlesByBotKey.set(key, { candles: [], provider: 'FALLBACK' });
        }
      })
    );

    const report = buildPortfolioIntelligenceReport({
      bots: snap.bots,
      orders: snap.orders,
      portfolio: snap.portfolio,
      riskPolicy: snap.riskPolicy,
      candlesByBotKey,
      computedAt: Date.now(),
    });

    return NextResponse.json(report);
  } catch (err) {
    return NextResponse.json(
      {
        error:
          err instanceof Error
            ? err.message
            : 'Failed to compute portfolio intelligence analytics',
      },
      { status: 500 }
    );
  }
}
