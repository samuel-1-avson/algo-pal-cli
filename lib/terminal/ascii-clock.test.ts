import test from 'node:test';
import assert from 'node:assert/strict';
import {
  evaluateMarketSession,
  formatAsciiClockSnapshot,
  getClockTimeParts,
  renderCompactBlockTime,
  renderLargeBlockTime,
} from './ascii-clock';

test('renderCompactBlockTime outputs 3 uniform-width rows for all digits and colons', () => {
  const uni = renderCompactBlockTime('01:23:45', false);
  const uniLines = uni.split('\n');
  assert.equal(uniLines.length, 3);
  assert.equal(uniLines[0].length, uniLines[1].length);
  assert.equal(uniLines[1].length, uniLines[2].length);

  const strict = renderCompactBlockTime('67:89', true);
  const strictLines = strict.split('\n');
  assert.equal(strictLines.length, 3);
  for (const line of strictLines) {
    assert.equal(line.length, strictLines[0].length);
    assert.equal(/[^\x20-\x7E]/.test(line), false);
  }
});

test('renderLargeBlockTime outputs 5 uniform-width rows and supports colon toggle & strict ASCII', () => {
  const big = renderLargeBlockTime('14:28:09', false, true);
  const lines = big.split('\n');
  assert.equal(lines.length, 5);
  for (const line of lines) {
    assert.equal(line.length, lines[0].length);
  }

  const dimColon = renderLargeBlockTime('14:28:09', false, false).split('\n');
  assert.equal(dimColon.length, 5);
  assert.equal(dimColon[0].length, lines[0].length);

  const strict = renderLargeBlockTime('0123456789:', true, true);
  for (const line of strict.split('\n')) {
    assert.equal(/[^\x20-\x7E]/.test(line), false);
  }
});

test('getClockTimeParts computes exact UTC and America/New_York times', () => {
  // 2026-07-15 14:30:45 UTC (EDT = UTC-4 -> 10:30:45 NY)
  const summerDate = new Date('2026-07-15T14:30:45Z');
  const utc = getClockTimeParts(summerDate, 'UTC');
  const ny = getClockTimeParts(summerDate, 'America/New_York');

  assert.equal(utc.hhmmss, '14:30:45');
  assert.equal(ny.hhmmss, '10:30:45');
  assert.equal(ny.isWeekend, false);
});

test('evaluateMarketSession classifies NYSE OPEN, PRE_MARKET, AFTER_HOURS, and weekend CLOSED', () => {
  // Wednesday 15:00 UTC = 11:00 EDT -> OPEN
  assert.equal(evaluateMarketSession('NYSE', new Date('2026-07-15T15:00:00Z')).status, 'OPEN');
  // Wednesday 12:00 UTC = 08:00 EDT -> PRE_MARKET
  assert.equal(evaluateMarketSession('NYSE', new Date('2026-07-15T12:00:00Z')).status, 'PRE_MARKET');
  // Wednesday 21:30 UTC = 17:30 EDT -> AFTER_HOURS
  assert.equal(evaluateMarketSession('NYSE', new Date('2026-07-15T21:30:00Z')).status, 'AFTER_HOURS');
  // Saturday 15:00 UTC -> CLOSED
  assert.equal(evaluateMarketSession('NYSE', new Date('2026-07-18T15:00:00Z')).status, 'CLOSED');
});

test('formatAsciiClockSnapshot produces aligned uniform-width dual-clock ASCII frame', () => {
  const snap = formatAsciiClockSnapshot(new Date('2026-07-15T15:00:00Z'), 'NYSE', true);
  const lines = snap.split('\n');
  const width = lines[0].length;
  for (const line of lines) {
    assert.equal(line.length, width);
    assert.equal(/[^\x20-\x7E]/.test(line), false);
  }
  assert.ok(snap.includes('UTC SYSTEM CLOCK'));
  assert.ok(snap.includes('NYSE'));
});
