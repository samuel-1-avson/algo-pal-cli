import { NextRequest, NextResponse } from 'next/server';
import { fetchOrderBookForSymbol } from '@/lib/market/providers';
import { findInstrument } from '@/lib/market/instruments';

export const dynamic = 'force-dynamic';

export async function GET(req: NextRequest) {
  try {
    const symbol = (req.nextUrl.searchParams.get('symbol') ?? 'BTC/USD').trim().toUpperCase();
    const instrument = findInstrument(symbol);
    if (!instrument) {
      return NextResponse.json({ error: `Unknown instrument: ${symbol}` }, { status: 400 });
    }
    const orderBook = await fetchOrderBookForSymbol(instrument.symbol);
    return NextResponse.json({ orderBook });
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Failed to fetch order book' },
      { status: 500 }
    );
  }
}
