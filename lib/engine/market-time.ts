import type { Candle, Timeframe } from '../types';

/**
 * Market-time helpers shared by the paper engine and its API routes.
 *
 * Two invariants live here:
 * - Strategies only ever see closed bars (no forming-bar lookahead).
 * - The daily-loss circuit breaker resets on the UTC calendar day.
 */

export const TIMEFRAME_MS: Record<Timeframe, number> = {
  '1m': 60_000,
  '5m': 5 * 60_000,
  '15m': 15 * 60_000,
  '1h': 60 * 60_000,
  '4h': 4 * 60 * 60_000,
  '1d': 24 * 60 * 60_000,
};

export function timeframeToMs(timeframe: Timeframe): number {
  return TIMEFRAME_MS[timeframe];
}

/**
 * Closure cutoff for a candle series. A cached series may have been fetched
 * while its last bar was still forming, so the current wall clock is not enough:
 * a bar is only closed if it had already closed when the series was fetched.
 * The current time still caps the result (a series cannot be closed later than
 * now), and a missing/zero fetchedAt falls back to now.
 */
export function candleClosureTime(nowMs: number, fetchedAt: number): number {
  return Number.isFinite(fetchedAt) && fetchedAt > 0 ? Math.min(nowMs, fetchedAt) : nowMs;
}

/**
 * Drops the still-forming (last) bar. A candle is closed once its period has
 * ended: candle.time (unix ms, bar open time) + timeframe length <= nowMs.
 * The boundary is inclusive: a bar whose period ends exactly at nowMs is closed.
 */
export function filterClosedCandles(candles: Candle[], timeframe: Timeframe, nowMs: number): Candle[] {
  const timeframeMs = timeframeToMs(timeframe);
  return candles.filter((candle) => candle.time + timeframeMs <= nowMs);
}

/**
 * True when the UTC calendar day of `lastRollMs` differs from the UTC calendar
 * day of `nowMs`. Uses UTC getters only, so the result is independent of the
 * host timezone and of DST. A multi-day gap is also a roll.
 */
export function shouldRollTradingDay(lastRollMs: number, nowMs: number): boolean {
  if (!Number.isFinite(lastRollMs) || !Number.isFinite(nowMs)) return false;
  const last = new Date(lastRollMs);
  const now = new Date(nowMs);
  return (
    last.getUTCFullYear() !== now.getUTCFullYear() ||
    last.getUTCMonth() !== now.getUTCMonth() ||
    last.getUTCDate() !== now.getUTCDate()
  );
}
