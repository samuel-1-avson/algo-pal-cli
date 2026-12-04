import { NextRequest, NextResponse } from 'next/server';
import { fetchAllMarketQuotes, fetchReportingFxRates } from '@/lib/market/providers';
import { INSTRUMENT_REGISTRY } from '@/lib/market/instruments';
import type { AssetClass } from '@/lib/types';

export const dynamic = 'force-dynamic';

export async function GET(req: NextRequest) {
  try {
    const assetParam = req.nextUrl.searchParams.get('assetClass')?.toUpperCase() as
      | AssetClass
      | 'ALL'
      | undefined;

    const [allQuotes, fxRates] = await Promise.all([
      fetchAllMarketQuotes(),
      fetchReportingFxRates(),
    ]);

    const quotes =
      assetParam && assetParam !== 'ALL'
        ? allQuotes.filter((q) => q.assetClass === assetParam)
        : allQuotes;

    const providersSummary = ['HYPERLIQUID', 'KRAKEN', 'YAHOO_FINANCE'].map((prov) => {
      const subset = allQuotes.filter((q) => q.provider === prov);
      const healthy = subset.filter((q) => q.status === 'LIVE' || q.status === 'DELAYED');
      const avgLatency =
        healthy.length > 0
          ? Math.round(healthy.reduce((s, q) => s + q.latencyMs, 0) / healthy.length)
          : 0;
      return {
        provider: prov,
        totalInstruments: subset.length,
        connectedInstruments: healthy.length,
        status: healthy.length > 0 ? healthy[0].status : 'DISCONNECTED',
        avgLatencyMs: avgLatency,
      };
    });

    return NextResponse.json({
      quotes,
      fxRates,
      providers: providersSummary,
      instrumentCount: INSTRUMENT_REGISTRY.length,
      serverTimeUtc: Date.now(),
    });
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Failed to fetch market quotes' },
      { status: 500 }
    );
  }
}
