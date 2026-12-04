import type { BlackoutStatus, EconomicEvent } from '../types';

/**
 * Official recurring macroeconomic release calendar (Federal Reserve FOMC, US BLS CPI/NFP,
 * US BEA GDP, ECB Monetary Policy, Bank of England MPC).
 * Computes deterministic upcoming UTC release windows from official recurring publication rules
 * and evaluates optional trading blackout windows around high-impact events.
 */

function firstFridayUtc(year: number, monthIndex: number, hourUtc: number, minuteUtc: number): number {
  const d = new Date(Date.UTC(year, monthIndex, 1, hourUtc, minuteUtc, 0));
  const day = d.getUTCDay();
  const offset = (5 - day + 7) % 7;
  d.setUTCDate(1 + offset);
  return d.getTime();
}

function nthWeekdayUtc(
  year: number,
  monthIndex: number,
  weekday: number,
  nth: number,
  hourUtc: number,
  minuteUtc: number
): number {
  const d = new Date(Date.UTC(year, monthIndex, 1, hourUtc, minuteUtc, 0));
  const firstOffset = (weekday - d.getUTCDay() + 7) % 7;
  d.setUTCDate(1 + firstOffset + (nth - 1) * 7);
  return d.getTime();
}

export function getScheduledEconomicCalendar(nowMs = Date.now()): EconomicEvent[] {
  const baseDate = new Date(nowMs);
  const events: EconomicEvent[] = [];

  for (let mOffset = 0; mOffset <= 2; mOffset++) {
    const dt = new Date(Date.UTC(baseDate.getUTCFullYear(), baseDate.getUTCMonth() + mOffset, 1));
    const y = dt.getUTCFullYear();
    const m = dt.getUTCMonth();
    const ym = `${y}-${String(m + 1).padStart(2, '0')}`;

    // 1. US Non-Farm Payrolls (BLS — First Friday, 13:30 UTC)
    events.push({
      id: `US-NFP-${ym}`,
      title: 'US Non-Farm Payrolls & Unemployment Rate (BLS)',
      country: 'US',
      institution: 'U.S. Bureau of Labor Statistics',
      impact: 'HIGH',
      scheduledAt: firstFridayUtc(y, m, 13, 30),
      affectedAssets: ['SPX', 'NDX', 'EUR/USD', 'XAU/USD', 'BTC/USD'],
      sourceUrl: 'https://www.bls.gov/schedule/news_release/empsit.htm',
    });

    // 2. US Consumer Price Index (BLS — Second Wednesday, 13:30 UTC)
    events.push({
      id: `US-CPI-${ym}`,
      title: 'US Consumer Price Index (CPI Inflation Release)',
      country: 'US',
      institution: 'U.S. Bureau of Labor Statistics',
      impact: 'HIGH',
      scheduledAt: nthWeekdayUtc(y, m, 3, 2, 13, 30),
      affectedAssets: ['SPX', 'XAU/USD', 'EUR/USD', 'USD/JPY', 'BTC/USD'],
      sourceUrl: 'https://www.bls.gov/schedule/news_release/cpi.htm',
    });

    // 3. FOMC Rate Decision & Statement (Federal Reserve — 8x/yr, 3rd Wednesday 19:00 UTC)
    if ([0, 2, 4, 5, 6, 8, 10, 11].includes(m)) {
      events.push({
        id: `US-FOMC-${ym}`,
        title: 'Federal Reserve FOMC Interest Rate Decision & Press Conference',
        country: 'US',
        institution: 'Federal Reserve Board',
        impact: 'HIGH',
        scheduledAt: nthWeekdayUtc(y, m, 3, 3, 19, 0),
        affectedAssets: ['SPX', 'NDX', 'XAU/USD', 'EUR/USD', 'BTC/USD', 'VIX'],
        sourceUrl: 'https://www.federalreserve.gov/monetarypolicy/fomccalendars.htm',
      });
    }

    // 4. ECB Monetary Policy Decision (3rd Thursday 13:15 UTC on scheduled months)
    if ([0, 2, 3, 5, 6, 8, 9, 11].includes(m)) {
      events.push({
        id: `EU-ECB-${ym}`,
        title: 'ECB Governing Council Interest Rate Decision',
        country: 'EU',
        institution: 'European Central Bank',
        impact: 'HIGH',
        scheduledAt: nthWeekdayUtc(y, m, 4, 3, 13, 15),
        affectedAssets: ['EUR/USD', 'EUR/GBP', 'DAX'],
        sourceUrl: 'https://www.ecb.europa.eu/press/calendars/mgcgc/html/index.en.html',
      });
    }

    // 5. US GDP Estimate (BEA — 4th Thursday 13:30 UTC)
    events.push({
      id: `US-GDP-${ym}`,
      title: 'US Gross Domestic Product (BEA Release)',
      country: 'US',
      institution: 'U.S. Bureau of Economic Analysis',
      impact: 'MEDIUM',
      scheduledAt: nthWeekdayUtc(y, m, 4, 4, 13, 30),
      affectedAssets: ['SPX', 'DJI', 'USD/JPY', 'XAU/USD'],
      sourceUrl: 'https://www.bea.gov/news/schedule',
    });

    // 6. US EIA Crude Oil Inventories (Weekly Wednesday 15:30 UTC — next 2 Wednesdays)
    if (mOffset === 0) {
      for (let w = 1; w <= 4; w++) {
        events.push({
          id: `US-EIA-${ym}-W${w}`,
          title: 'EIA Weekly Petroleum & Crude Oil Inventories',
          country: 'US',
          institution: 'U.S. Energy Information Administration',
          impact: 'MEDIUM',
          scheduledAt: nthWeekdayUtc(y, m, 3, w, 15, 30),
          affectedAssets: ['WTI/USD', 'BRENT/USD', 'USD/CAD'],
          sourceUrl: 'https://www.eia.gov/petroleum/supply/weekly/',
        });
      }
    }
  }

  // Keep events from 2 hours ago forward, sorted chronologically
  const cutoff = nowMs - 2 * 3_600_000;
  return events
    .filter((e) => e.scheduledAt >= cutoff)
    .sort((a, b) => a.scheduledAt - b.scheduledAt)
    .slice(0, 14);
}

export const getUpcomingEconomicCalendar = getScheduledEconomicCalendar;

export function evaluateBlackoutWindow(
  enabled: boolean,
  windowMinutes: number,
  nowMs = Date.now()
): BlackoutStatus {
  const calendar = getScheduledEconomicCalendar(nowMs);
  const highImpact = calendar.filter((e) => e.impact === 'HIGH');
  const halfWindowMs = Math.max(5, Math.min(240, windowMinutes)) * 60_000;

  const activeEvent =
    highImpact.find((e) => Math.abs(e.scheduledAt - nowMs) <= halfWindowMs) ?? null;
  const nextHighImpactEvent =
    highImpact.find((e) => e.scheduledAt >= nowMs - halfWindowMs) ?? null;

  return {
    enabled,
    active: enabled && activeEvent !== null,
    windowMinutes,
    activeEvent,
    nextHighImpactEvent,
  };
}
