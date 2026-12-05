import test from 'node:test';
import assert from 'node:assert/strict';
import {
  AI_RATE_LIMIT_CAPACITY,
  checkAiRateLimit,
  consumeToken,
  createTokenBucket,
  deriveClientIp,
  refillTokenBucket,
} from './rate-limit';

const T0 = Date.UTC(2026, 5, 15, 12, 0, 0);

function fakeHeaders(values: Record<string, string>) {
  return {
    get(name: string): string | null {
      return values[name.toLowerCase()] ?? null;
    },
  };
}

test('token bucket allows a burst of 20 then denies the 21st request', () => {
  const bucket = createTokenBucket(T0);
  for (let i = 0; i < AI_RATE_LIMIT_CAPACITY; i++) {
    assert.equal(consumeToken(bucket, T0), true, `request ${i + 1} should pass`);
  }
  assert.equal(consumeToken(bucket, T0), false);
});

test('token bucket refills continuously (one token every 3 seconds)', () => {
  const bucket = createTokenBucket(T0);
  for (let i = 0; i < AI_RATE_LIMIT_CAPACITY; i++) consumeToken(bucket, T0);

  // After 2.9s only ~0.97 of a token exists, so the request is denied.
  assert.equal(consumeToken(bucket, T0 + 2_900), false);
  // By 3.1s a full token exists, so exactly one request fits.
  assert.equal(consumeToken(bucket, T0 + 3_100), true);
  assert.equal(consumeToken(bucket, T0 + 3_100), false);
});

test('a full window restores the full burst capacity and no more', () => {
  const bucket = createTokenBucket(T0);
  for (let i = 0; i < AI_RATE_LIMIT_CAPACITY; i++) consumeToken(bucket, T0);

  refillTokenBucket(bucket, T0 + 120_000);
  assert.equal(bucket.tokens, AI_RATE_LIMIT_CAPACITY);
});

test('checkAiRateLimit keeps independent buckets per client key', () => {
  const keyA = 'test-ip-a';
  const keyB = 'test-ip-b';

  for (let i = 0; i < AI_RATE_LIMIT_CAPACITY; i++) {
    assert.equal(checkAiRateLimit(keyA, T0).allowed, true);
  }
  const denied = checkAiRateLimit(keyA, T0);
  assert.equal(denied.allowed, false);
  assert.ok(denied.retryAfterMs > 0);

  assert.equal(checkAiRateLimit(keyB, T0).allowed, true);
});

test('deriveClientIp prefers the first x-forwarded-for hop', () => {
  const ip = deriveClientIp(fakeHeaders({ 'x-forwarded-for': '203.0.113.7, 10.0.0.5, 10.0.0.6' }));
  assert.equal(ip, '203.0.113.7');
});

test('deriveClientIp falls back to x-real-ip then local', () => {
  assert.equal(deriveClientIp(fakeHeaders({ 'x-real-ip': '198.51.100.9' })), '198.51.100.9');
  assert.equal(deriveClientIp(fakeHeaders({})), 'local');
  assert.equal(deriveClientIp(fakeHeaders({ 'x-forwarded-for': '  ' })), 'local');
});
