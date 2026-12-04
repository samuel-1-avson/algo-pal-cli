import { NextRequest, NextResponse } from 'next/server';
import { fetchCandlesForSymbol, fetchOrderBookForSymbol } from '@/lib/market/providers';
import { generateMarketPrediction } from '@/lib/quant/algo-predictor';
import { runAiStrategistBrief } from '@/lib/gemini';
import type { Timeframe } from '@/lib/types';

export const dynamic = 'force-dynamic';

const VALID_TIMEFRAMES = new Set<Timeframe>(['1m', '5m', '15m', '1h', '4h', '1d']);

export async function POST(req: NextRequest) {
  try {
    const body = (await req.json()) as {
      symbol?: string;
      timeframe?: string;
      includeAiBrief?: boolean;
    };

    const symbol = String(body.symbol ?? 'BTC/USD').trim().toUpperCase();
    const rawTf = String(body.timeframe ?? '15m') as Timeframe;
    const timeframe: Timeframe = VALID_TIMEFRAMES.has(rawTf) ? rawTf : '15m';
    const includeAiBrief = Boolean(body.includeAiBrief);

    const [series, orderBook] = await Promise.all([
      fetchCandlesForSymbol(symbol, timeframe, 180),
      fetchOrderBookForSymbol(symbol),
    ]);

    if (!series.candles || series.candles.length < 35) {
      return NextResponse.json(
        {
          error: `Insufficient historical candles for ${symbol} ${timeframe} (${series.candles?.length ?? 0} received; provider ${series.provider}).`,
        },
        { status: 422 }
      );
    }

    const prediction = generateMarketPrediction({
      symbol,
      timeframe,
      candles: series.candles,
      provider: series.provider,
      orderBook,
    });

    if (includeAiBrief) {
      try {
        prediction.aiBrief = await runAiStrategistBrief(prediction);
        prediction.aiBriefError = null;
      } catch (err) {
        prediction.aiBrief = null;
        prediction.aiBriefError =
          err instanceof Error ? err.message : 'AI strategist brief unavailable.';
      }
    }

    return NextResponse.json(prediction);
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Market prediction analysis failed.' },
      { status: 500 }
    );
  }
}
