import { NextResponse } from 'next/server';
import { fetchCandlesForSymbol } from '@/lib/market/providers';
import { getEngineSnapshot } from '@/lib/engine/store';
import { computeCausalBotMetrics, type BotCausalMetrics } from '@/lib/terminal/strategy-manager';
import type { Candle, Timeframe } from '@/lib/types';

export const dynamic = 'force-dynamic';

/**
 * GET /api/v1/bots/metrics
 * Evaluates every configured paper AI trading bot causally on live market candles
 * (deduplicated per symbol+timeframe) to return verified directional prediction
 * accuracy percentages and causal backtest win rates.
 */
export async function GET() {
  try {
    const snap = getEngineSnapshot(new Map());
    const bots = snap.bots;

    // Deduplicate market candle fetches by (symbol, timeframe)
    const uniqueFeeds = new Map<string, { symbol: string; timeframe: Timeframe }>();
    for (const bot of bots) {
      const key = `${bot.symbol}::${bot.timeframe}`;
      if (!uniqueFeeds.has(key)) {
        uniqueFeeds.set(key, { symbol: bot.symbol, timeframe: bot.timeframe });
      }
    }

    const candleCache = new Map<string, { candles: Candle[]; provider: string }>();
    await Promise.all(
      Array.from(uniqueFeeds.entries()).map(async ([key, { symbol, timeframe }]) => {
        try {
          const series = await fetchCandlesForSymbol(symbol, timeframe, 180);
          candleCache.set(key, { candles: series.candles, provider: series.provider });
        } catch {
          candleCache.set(key, { candles: [], provider: 'FALLBACK' });
        }
      })
    );

    const metricsByBotId: Record<string, BotCausalMetrics> = {};
    for (const bot of bots) {
      const key = `${bot.symbol}::${bot.timeframe}`;
      const feed = candleCache.get(key) ?? { candles: [], provider: 'FALLBACK' };
      metricsByBotId[bot.id] = computeCausalBotMetrics(bot, feed.candles, feed.provider, 3);
    }

    return NextResponse.json({
      metricsByBotId,
      botCount: bots.length,
      computedAt: Date.now(),
    });
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Failed to compute bot metrics' },
      { status: 500 }
    );
  }
}
