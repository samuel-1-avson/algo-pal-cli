import { NextRequest, NextResponse } from 'next/server';
import { fetchCandlesForSymbol } from '@/lib/market/providers';
import { findInstrument } from '@/lib/market/instruments';
import { computeIndicatorSnapshot } from '@/lib/quant/indicators';
import type { Timeframe } from '@/lib/types';

export const dynamic = 'force-dynamic';

const VALID_TFS: Timeframe[] = ['1m', '5m', '15m', '1h', '4h', '1d'];

export async function GET(req: NextRequest) {
  try {
    const symbol = (req.nextUrl.searchParams.get('symbol') ?? 'BTC/USD').trim().toUpperCase();
    const tfRaw = (req.nextUrl.searchParams.get('timeframe') ?? '15m').trim() as Timeframe;
    const timeframe: Timeframe = VALID_TFS.includes(tfRaw) ? tfRaw : '15m';
    const limitParam = Number(req.nextUrl.searchParams.get('limit') ?? '140');
    const limit = Number.isFinite(limitParam) ? Math.max(40, Math.min(300, limitParam)) : 140;

    const instrument = findInstrument(symbol);
    if (!instrument) {
      return NextResponse.json({ error: `Unknown instrument: ${symbol}` }, { status: 400 });
    }

    const series = await fetchCandlesForSymbol(instrument.symbol, timeframe, limit);
    const indicators = computeIndicatorSnapshot(series.candles);

    return NextResponse.json({
      instrument,
      series,
      indicators,
    });
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Failed to fetch candles' },
      { status: 500 }
    );
  }
}
