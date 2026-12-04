import { NextResponse } from 'next/server';
import { evaluateBlackoutWindow, getUpcomingEconomicCalendar } from '@/lib/market/calendar';
import { getEngineSnapshot } from '@/lib/engine/store';

export const dynamic = 'force-dynamic';

export async function GET() {
  try {
    const snap = getEngineSnapshot();
    const events = getUpcomingEconomicCalendar();
    const blackout = evaluateBlackoutWindow(
      snap.riskPolicy.blackoutWindowEnabled,
      snap.riskPolicy.blackoutMinutesBeforeAfter
    );
    return NextResponse.json({
      events,
      blackout,
      generatedAt: Date.now(),
    });
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Failed to load macro calendar' },
      { status: 500 }
    );
  }
}
