import type { NextRequest } from 'next/server';

/**
 * Minimal in-process token bucket used to throttle /api/v1/ai/*.
 *
 * Capacity 20 requests, refilled continuously at 20 tokens per 60 seconds
 * (one token every 3 seconds). Buckets are keyed by client IP and kept on
 * globalThis so every AI route bundle in the same server process shares the
 * same limiter. This is deliberately not distributed: it is a local paper
 * application, and the Rust daemon replaces this layer.
 */

export const AI_RATE_LIMIT_CAPACITY = 20;
export const AI_RATE_LIMIT_WINDOW_MS = 60_000;

export interface TokenBucket {
  tokens: number;
  lastRefillMs: number;
}

const globalBuckets = globalThis as unknown as {
  __quantOsAiRateBuckets?: Map<string, TokenBucket>;
};

function getBuckets(): Map<string, TokenBucket> {
  if (!globalBuckets.__quantOsAiRateBuckets) {
    globalBuckets.__quantOsAiRateBuckets = new Map<string, TokenBucket>();
  }
  return globalBuckets.__quantOsAiRateBuckets;
}

export function createTokenBucket(
  nowMs: number,
  capacity: number = AI_RATE_LIMIT_CAPACITY
): TokenBucket {
  return { tokens: capacity, lastRefillMs: nowMs };
}

/** Continuous refill, capped at capacity. Never refills backwards in time. */
export function refillTokenBucket(
  bucket: TokenBucket,
  nowMs: number,
  capacity: number = AI_RATE_LIMIT_CAPACITY,
  windowMs: number = AI_RATE_LIMIT_WINDOW_MS
): void {
  if (windowMs <= 0 || nowMs <= bucket.lastRefillMs) return;
  const elapsedMs = nowMs - bucket.lastRefillMs;
  const refilled = (elapsedMs * capacity) / windowMs;
  bucket.tokens = Math.min(capacity, bucket.tokens + refilled);
  bucket.lastRefillMs = nowMs;
}

/** Refills, then consumes one token if available. */
export function consumeToken(
  bucket: TokenBucket,
  nowMs: number,
  capacity: number = AI_RATE_LIMIT_CAPACITY,
  windowMs: number = AI_RATE_LIMIT_WINDOW_MS
): boolean {
  refillTokenBucket(bucket, nowMs, capacity, windowMs);
  if (bucket.tokens < 1) return false;
  bucket.tokens -= 1;
  return true;
}

export interface RateLimitDecision {
  allowed: boolean;
  retryAfterMs: number;
}

/** Checks and consumes one token for a client key (an IP address). */
export function checkAiRateLimit(clientKey: string, nowMs: number = Date.now()): RateLimitDecision {
  const buckets = getBuckets();
  let bucket = buckets.get(clientKey);
  if (!bucket) {
    bucket = createTokenBucket(nowMs);
    buckets.set(clientKey, bucket);
  }
  const allowed = consumeToken(bucket, nowMs);
  if (allowed) return { allowed: true, retryAfterMs: 0 };

  const msPerToken = AI_RATE_LIMIT_WINDOW_MS / AI_RATE_LIMIT_CAPACITY;
  return { allowed: false, retryAfterMs: Math.ceil((1 - bucket.tokens) * msPerToken) };
}

/** x-forwarded-for (first hop) or x-real-ip, else the local fallback key. */
export function deriveClientIp(headers: { get(name: string): string | null }): string {
  const forwarded = headers.get('x-forwarded-for');
  if (forwarded) {
    const first = forwarded.split(',')[0]?.trim();
    if (first) return first;
  }
  const realIp = headers.get('x-real-ip')?.trim();
  if (realIp) return realIp;
  return 'local';
}

/** Convenience wrapper for route handlers. */
export function checkAiRequestRate(
  req: NextRequest,
  nowMs: number = Date.now()
): RateLimitDecision {
  return checkAiRateLimit(deriveClientIp(req.headers), nowMs);
}
