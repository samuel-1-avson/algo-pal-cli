import { NextResponse } from 'next/server';
import type { NextRequest } from 'next/server';
import { AI_RATE_LIMIT_CAPACITY, checkAiRequestRate } from './rate-limit';

/**
 * Returns a 429 JSON response when this client has exhausted the /api/v1/ai/*
 * token bucket, or null when the request may proceed. Kept separate from
 * rate-limit.ts so the bucket logic stays free of Next.js runtime imports.
 */
export function enforceAiRateLimit(req: NextRequest): NextResponse | null {
  const { allowed, retryAfterMs } = checkAiRequestRate(req);
  if (allowed) return null;

  const retryAfterSec = Math.max(1, Math.ceil(retryAfterMs / 1000));
  return NextResponse.json(
    {
      error: `AI rate limit exceeded (${AI_RATE_LIMIT_CAPACITY} requests per minute). Retry in ${retryAfterSec}s.`,
    },
    { status: 429, headers: { 'Retry-After': String(retryAfterSec) } }
  );
}
