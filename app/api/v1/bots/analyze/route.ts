import { NextRequest, NextResponse } from 'next/server';
import { fetchCandlesForSymbol, fetchOrderBookForSymbol } from '@/lib/market/providers';
import { generateMarketPrediction } from '@/lib/quant/algo-predictor';
import { runAiStrategistBrief } from '@/lib/gemini';
import { authorizeRequest } from '@/lib/engine/auth';
import { candleClosureTime, filterClosedCandles } from '@/lib/engine/market-time';
import type { Timeframe } from '@/lib/types';

export const dynamic = 'force-dynamic';

const VALID_TIMEFRAMES = new Set<Timeframe>(['1m', '5m', '15m', '1h', '4h', '1d']);

export async function POST(req: NextRequest) {
  const auth = authorizeRequest(req, 'TRADER');
  if (!auth.allowed) {
    return NextResponse.json({ error: auth.error }, { status: 403 });
  }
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

    const closedCandles = filterClosedCandles(
      series.candles ?? [],
      timeframe,
      candleClosureTime(Date.now(), series.fetchedAt)
    );
    if (closedCandles.length < 35) {
      return NextResponse.json(
        {
          error: `Insufficient closed candles for ${symbol} ${timeframe} (${closedCandles.length} received; provider ${series.provider}).`,
        },
        { status: 422 }
      );
    }

    const prediction = generateMarketPrediction({
      symbol,
      timeframe,
      candles: closedCandles,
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
