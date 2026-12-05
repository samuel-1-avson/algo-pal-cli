import test from 'node:test';
import assert from 'node:assert/strict';
import type { Candle } from '../types';
import { DEFAULT_RISK_POLICY } from './risk';
import { candleClosureTime, filterClosedCandles, shouldRollTradingDay, timeframeToMs } from './market-time';
import { claimBotBarEvaluation, createTradingBot, resetPaperAccount, rollTradingDayIfNeeded, type PersistedEngineState } from './store';

function bar(time: number): Candle {
  return { time, open: 100, high: 101, low: 99, close: 100, volume: 1 };
}

test('timeframeToMs maps every supported timeframe', () => {
  assert.equal(timeframeToMs('1m'), 60_000);
  assert.equal(timeframeToMs('5m'), 300_000);
  assert.equal(timeframeToMs('15m'), 900_000);
  assert.equal(timeframeToMs('1h'), 3_600_000);
  assert.equal(timeframeToMs('4h'), 14_400_000);
  assert.equal(timeframeToMs('1d'), 86_400_000);
});

test('filterClosedCandles drops the still-forming bar', () => {
  const now = Date.UTC(2026, 5, 15, 12, 7, 30);
  const closed = bar(Date.UTC(2026, 5, 15, 11, 45)); // 15m bar closes at 12:00
  const forming = bar(Date.UTC(2026, 5, 15, 12, 0)); // 15m bar closes at 12:15
  const result = filterClosedCandles([closed, forming], '15m', now);
  assert.deepEqual(result.map((c) => c.time), [closed.time]);
});

test('filterClosedCandles keeps a bar whose period ends exactly at now', () => {
  const now = Date.UTC(2026, 5, 15, 12, 0, 0);
  const boundary = bar(now - timeframeToMs('1h'));
  assert.deepEqual(filterClosedCandles([boundary], '1h', now), [boundary]);
});

test('filterClosedCandles returns an empty array for empty input', () => {
  assert.deepEqual(filterClosedCandles([], '5m', Date.UTC(2026, 5, 15, 12, 0, 0)), []);
});

test('candleClosureTime keeps a cached partial bar closed only after its fetch time', () => {
  const now = Date.UTC(2026, 5, 15, 12, 1, 0);
  const fetchedWhileForming = Date.UTC(2026, 5, 15, 12, 0, 55);
  const oneMinuteBar = bar(Date.UTC(2026, 5, 15, 12, 0, 0));

  assert.equal(candleClosureTime(now, fetchedWhileForming), fetchedWhileForming);
  assert.deepEqual(
    filterClosedCandles([oneMinuteBar], '1m', candleClosureTime(now, fetchedWhileForming)),
    []
  );
  assert.deepEqual(
    filterClosedCandles([oneMinuteBar], '1m', candleClosureTime(now, now)),
    [oneMinuteBar]
  );

  // A fetchedAt in the future or missing cannot close more than the wall clock.
  assert.equal(candleClosureTime(now, now + 5_000), now);
  assert.equal(candleClosureTime(now, 0), now);
});

test('shouldRollTradingDay is false within the same UTC calendar day', () => {
  const morning = Date.UTC(2026, 5, 15, 0, 0, 0);
  const night = Date.UTC(2026, 5, 15, 23, 59, 59, 999);
  assert.equal(shouldRollTradingDay(morning, night), false);
  assert.equal(shouldRollTradingDay(night, morning), false);
});

test('shouldRollTradingDay is true across UTC midnight', () => {
  const before = Date.UTC(2026, 5, 15, 23, 59, 59, 999);
  const after = Date.UTC(2026, 5, 16, 0, 0, 0, 0);
  assert.equal(shouldRollTradingDay(before, after), true);
});

test('shouldRollTradingDay is true across a multi-day gap', () => {
  const old = Date.UTC(2025, 11, 31, 23, 59, 0); // 2025-12-31T23:59Z
  const later = Date.UTC(2026, 0, 3, 0, 0, 0); // 2026-01-03T00:00Z
  assert.equal(shouldRollTradingDay(old, later), true);
});

test('shouldRollTradingDay depends on the UTC day, not a local-time day boundary', () => {
  // These two instants share a UTC date. In many local timezones they would
  // straddle a local midnight, but the helper must not roll.
  const early = Date.UTC(2026, 0, 6, 0, 30, 0);
  const late = Date.UTC(2026, 0, 6, 23, 30, 0);
  assert.equal(shouldRollTradingDay(early, late), false);
});

test('shouldRollTradingDay never rolls on invalid timestamps', () => {
  assert.equal(shouldRollTradingDay(Number.NaN, Date.now()), false);
  assert.equal(shouldRollTradingDay(Date.now(), Number.NaN), false);
});

function makeState(dailyStartAt: number): PersistedEngineState {
  return {
    startingCapitalUsd: 100_000,
    netDepositsUsd: 0,
    cashBalanceUsd: 100_000,
    realizedPnlUsd: 0,
    totalFeesUsd: 0,
    peakEquityUsd: 100_000,
    dailyStartEquityUsd: 100_000,
    dailyStartAt,
    positions: [],
    intents: [],
    orders: [],
    cashLedger: [],
    bots: [],
    riskPolicy: { ...DEFAULT_RISK_POLICY },
    auditLog: [],
    lastSnapshotAt: dailyStartAt,
    updatedAt: dailyStartAt,
  };
}

test('rollTradingDayIfNeeded resets the baseline and audits exactly once per UTC day', () => {
  const day1 = Date.UTC(2026, 5, 15, 20, 0, 0);
  const state = makeState(day1);

  assert.equal(rollTradingDayIfNeeded(state, 90_000, Date.UTC(2026, 5, 15, 23, 0, 0), false), false);
  assert.equal(state.dailyStartEquityUsd, 100_000);
  assert.equal(state.auditLog.length, 0);

  const nextDay = Date.UTC(2026, 5, 16, 0, 5, 0);
  assert.equal(rollTradingDayIfNeeded(state, 95_000, nextDay, false), true);
  assert.equal(state.dailyStartEquityUsd, 95_000);
  assert.equal(state.dailyStartAt, nextDay);
  assert.equal(state.auditLog.filter((record) => record.action === 'DAY_ROLLED').length, 1);

  // Later requests on the same UTC day must not append another DAY_ROLLED record.
  assert.equal(rollTradingDayIfNeeded(state, 99_000, nextDay + 3_600_000, false), false);
  assert.equal(state.auditLog.filter((record) => record.action === 'DAY_ROLLED').length, 1);
  assert.equal(state.dailyStartEquityUsd, 95_000);
});

test('claimBotBarEvaluation reserves one closed bar per bot', () => {
  resetPaperAccount();
  try {
    const bot = createTradingBot({
      name: 'claim-test',
      strategyId: 'ema_crossover',
      symbol: 'BTC/USD',
      timeframe: '1h',
      allocatedCapitalUsd: 10_000,
      riskPerTradePct: 1,
      stopLossAtrMult: 2,
    });
    const barA = Date.UTC(2026, 5, 15, 12, 0, 0);
    const barB = barA + 3_600_000;

    assert.equal(claimBotBarEvaluation(bot.id, barA), true);
    assert.equal(claimBotBarEvaluation(bot.id, barA), false);
    assert.equal(claimBotBarEvaluation(bot.id, barB), true);
    assert.equal(claimBotBarEvaluation(bot.id, barB), false);
  } finally {
    // Do not leave the synthetic bot (or its claimed bar) in the local store.
    resetPaperAccount();
  }
});
