import { NextRequest, NextResponse } from 'next/server';
import { fetchAllMarketQuotes, fetchLiveFinancialNews } from '@/lib/market/providers';
import { runLiveMarketScanner } from '@/lib/quant/scanner';

export const dynamic = 'force-dynamic';

export async function GET(req: NextRequest) {
  try {
    const includeScanner = req.nextUrl.searchParams.get('scanner') === '1';
    const news = await fetchLiveFinancialNews();

    if (includeScanner) {
      const quotes = await fetchAllMarketQuotes();
      const alerts = await runLiveMarketScanner(quotes);
      return NextResponse.json({ news, scanner: alerts, scannedAt: Date.now() });
    }

    return NextResponse.json({ news });
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Failed to fetch market intelligence' },
      { status: 500 }
    );
  }
}
