/**
 * P0-T05 — Record five frozen candle datasets plus MANIFEST.json.
 *
 * Ownership: scripts/record-datasets.ts + fixtures/datasets/** only.
 *
 * Closed bars only: `Candle.time` is unix MILLISECONDS (lib/types.ts:88), verified
 * before computing period ends. A bar is closed when `time + timeframeMs <= now`.
 * Seconds-based venues (Kraken, Yahoo) are converted to ms at the adapter boundary,
 * and finalizeCandles() rejects any raw timestamp that does not look like unix ms.
 *
 * No fabricated data: if a venue fails after retries the dataset is omitted from the
 * manifest and reported as an OPEN ISSUE; the process exits non-zero. Targets are
 * goals, not requirements — if a venue returns fewer bars, that is reported, not padded.
 */

import { createHash } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import * as path from 'node:path';

import { findInstrument } from '../lib/market/instruments';
import { fetchCandlesForSymbol } from '../lib/market/providers';
import type { Candle, Timeframe } from '../lib/types';

const HYPERLIQUID_INFO_URL = 'https://api.hyperliquid.xyz/info';
const KRAKEN_OHLC_URL = 'https://api.kraken.com/0/public/OHLC';
const YAHOO_CHART_BASE_URL = 'https://query1.finance.yahoo.com/v8/finance/chart';

const OUT_DIR = path.resolve(process.cwd(), 'fixtures', 'datasets');
const SCHEMA_VERSION = 1;
const YAHOO_USER_AGENT = 'Mozilla/5.0 (compatible; QuantOS/1.0)';
/** 2000-01-01T00:00:00Z. Anything below this cannot be unix milliseconds. */
const MIN_PLAUSIBLE_MS = 946_684_800_000;

const TF_MS: Record<Timeframe, number> = {
  '1m': 60_000,
  '5m': 300_000,
  '15m': 900_000,
  '1h': 3_600_000,
  '4h': 14_400_000,
  '1d': 86_400_000,
};

type ProviderLabel = 'HYPERLIQUID' | 'KRAKEN' | 'YAHOO_FINANCE';

interface DatasetSpec {
  id: string;
  /** Exact `symbol` string from lib/market/instruments.ts INSTRUMENT_REGISTRY. */
  registrySymbol: string;
  /** Symbol the venue itself expects (HL coin, Kraken pair, Yahoo ticker). */
  venueSymbol: string;
  /** Provider the data is recorded from. */
  provider: ProviderLabel;
  timeframe: Timeframe;
  /** Goal count. Venue maxima and older history may produce fewer; that is reported. */
  target: number;
  /** Human-readable endpoint description stored in the dataset file. */
  source: string;
}

const DATASETS: DatasetSpec[] = [
  {
    id: 'btc_1h',
    registrySymbol: 'BTC/USD',
    venueSymbol: 'BTC',
    provider: 'HYPERLIQUID',
    timeframe: '1h',
    target: 3000,
    source: 'Hyperliquid POST /info candleSnapshot (coin=BTC, interval=1h, startTime/endTime unix ms)',
  },
  {
    id: 'eth_15m',
    registrySymbol: 'ETH/USD',
    venueSymbol: 'ETH',
    provider: 'HYPERLIQUID',
    timeframe: '15m',
    target: 3000,
    source: 'Hyperliquid POST /info candleSnapshot (coin=ETH, interval=15m, startTime/endTime unix ms)',
  },
  {
    id: 'spy_1h',
    registrySymbol: 'SPY',
    venueSymbol: 'SPY',
    provider: 'YAHOO_FINANCE',
    timeframe: '1h',
    target: 2000,
    source: 'Yahoo Finance chart v8 /v8/finance/chart/SPY?range=730d&interval=1h',
  },
  {
    // The registry maps EUR/USD to Kraken, but Kraken OHLC caps at 720 bars, so the
    // Phase 0 runbook records 1h FX from Yahoo (EURUSD=X). The dataset symbol stays
    // the exact registry string, "EUR/USD".
    id: 'eurusd_1h',
    registrySymbol: 'EUR/USD',
    venueSymbol: 'EURUSD=X',
    provider: 'YAHOO_FINANCE',
    timeframe: '1h',
    target: 3000,
    source: 'Yahoo Finance chart v8 /v8/finance/chart/EURUSD=X?range=730d&interval=1h',
  },
  {
    id: 'paxg_1d',
    registrySymbol: 'PAXG/USD',
    venueSymbol: 'PAXGUSD',
    provider: 'KRAKEN',
    timeframe: '1d',
    target: 720, // Kraken OHLC returns at most 720 bars, including the open one.
    source: 'Kraken GET /0/public/OHLC?pair=PAXGUSD&interval=1440',
  },
];

interface RawFetch {
  candles: Candle[];
  method: string;
  /** Rows the venue returned that were unusable (e.g. Yahoo null non-trading slots). */
  skippedRows?: number;
}

interface FinalizedCandles {
  candles: Candle[];
  droppedUnclosed: number;
  duplicatesRemoved: number;
}

interface ValidationOutcome {
  errors: string[];
  gapCount: number;
  gapExamples: string[];
}

interface ManifestEntry {
  id: string;
  file: string;
  symbol: string;
  provider: ProviderLabel;
  timeframe: Timeframe;
  count: number;
  first_timestamp: number;
  last_timestamp: number;
  gaps: number;
  sha256: string;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function withRetries<T>(label: string, fn: () => Promise<T>, attempts = 3): Promise<T> {
  let lastError: unknown;
  for (let attempt = 1; attempt <= attempts; attempt++) {
    try {
      return await fn();
    } catch (error) {
      lastError = error;
      if (attempt < attempts) {
        const delayMs = attempt * 1500;
        console.warn(`  retry ${attempt}/${attempts - 1} for ${label} in ${delayMs}ms: ${errorMessage(error)}`);
        await sleep(delayMs);
      }
    }
  }
  throw new Error(`${label}: ${errorMessage(lastError)} (after ${attempts} attempts)`);
}

// ---------------------------------------------------------------------------
// Hyperliquid
// ---------------------------------------------------------------------------

interface HyperliquidCandle {
  t: number;
  o: string;
  h: string;
  l: string;
  c: string;
  v: string;
}

async function fetchHyperliquidPage(
  coin: string,
  timeframe: Timeframe,
  startTime: number,
  endTime: number
): Promise<Candle[]> {
  const res = await fetch(HYPERLIQUID_INFO_URL, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      type: 'candleSnapshot',
      req: { coin, interval: timeframe, startTime, endTime },
    }),
    signal: AbortSignal.timeout(20_000),
  });
  if (!res.ok) throw new Error(`Hyperliquid HTTP ${res.status} ${res.statusText}`);
  const raw: unknown = await res.json();
  if (!Array.isArray(raw)) throw new Error('Hyperliquid response is not a candle array');

  const candles: Candle[] = [];
  for (const row of raw as HyperliquidCandle[]) {
    const time = Number(row.t);
    const open = Number(row.o);
    const high = Number(row.h);
    const low = Number(row.l);
    const close = Number(row.c);
    const volume = Number(row.v);
    if (![time, open, high, low, close, volume].every(Number.isFinite)) continue;
    if (!(close > 0)) continue;
    candles.push({ time, open, high, low, close, volume });
  }
  candles.sort((a, b) => a.time - b.time);
  return candles;
}

/** Backwards paging in `target + 10`-bar windows, used only if the provider path is short. */
async function fetchHyperliquidPaged(
  coin: string,
  timeframe: Timeframe,
  target: number,
  nowMs: number
): Promise<Candle[]> {
  const tfMs = TF_MS[timeframe];
  const byTime = new Map<number, Candle>();
  const maxPages = 6;
  let endTime = nowMs;

  for (let page = 1; page <= maxPages; page++) {
    const startTime = endTime - tfMs * (target + 10);
    const batch = await withRetries(`Hyperliquid candleSnapshot page ${page}`, () =>
      fetchHyperliquidPage(coin, timeframe, startTime, endTime)
    );
    if (batch.length === 0) break;
    for (const candle of batch) byTime.set(candle.time, candle);

    const oldest = batch[0].time;
    const nextEnd = oldest - 1;
    if (nextEnd >= endTime) break;
    endTime = nextEnd;

    const closedCount = [...byTime.values()].filter((c) => c.time + tfMs <= nowMs).length;
    if (closedCount >= target) break;
    await sleep(150);
  }

  return [...byTime.values()].sort((a, b) => a.time - b.time);
}

async function fetchHyperliquidDataset(spec: DatasetSpec, nowMs: number): Promise<RawFetch> {
  const provider = await fetchCandlesForSymbol(spec.registrySymbol, spec.timeframe, spec.target + 5);
  if (provider.candles.length >= spec.target + 2) {
    return { candles: provider.candles, method: 'lib/market/providers.fetchCandlesForSymbol' };
  }

  const providerNote = provider.error
    ? `provider error: ${provider.error}`
    : `provider returned ${provider.candles.length} candles`;
  try {
    const candles = await fetchHyperliquidPaged(spec.venueSymbol, spec.timeframe, spec.target, nowMs);
    if (candles.length === 0) throw new Error('direct endpoint returned no candles');
    return { candles, method: `direct Hyperliquid REST paging (${providerNote})` };
  } catch (directError) {
    throw new Error(`${providerNote}; direct paging failed: ${errorMessage(directError)}`);
  }
}

// ---------------------------------------------------------------------------
// Kraken
// ---------------------------------------------------------------------------

async function fetchKrakenDirect(venueSymbol: string): Promise<Candle[]> {
  const url = `${KRAKEN_OHLC_URL}?pair=${encodeURIComponent(venueSymbol)}&interval=1440`;
  return withRetries(`Kraken OHLC ${venueSymbol}`, async () => {
    const res = await fetch(url, { signal: AbortSignal.timeout(20_000) });
    if (!res.ok) throw new Error(`Kraken HTTP ${res.status} ${res.statusText}`);
    const json = (await res.json()) as {
      error?: string[];
      result?: Record<string, unknown>;
    };
    if (Array.isArray(json.error) && json.error.length > 0) {
      throw new Error(`Kraken error: ${json.error.join('; ')}`);
    }
    if (!json.result) throw new Error('Kraken response has no result');
    const pairKey = Object.keys(json.result).find((key) => key !== 'last');
    if (!pairKey) throw new Error('Kraken response has no pair key');
    const rows: unknown = json.result[pairKey];
    if (!Array.isArray(rows)) throw new Error('Kraken OHLC rows are not an array');

    const candles: Candle[] = [];
    for (const row of rows as (string | number)[][]) {
      if (!Array.isArray(row) || row.length < 7) continue;
      const time = Number(row[0]) * 1000; // Kraken timestamps are unix seconds.
      const open = Number(row[1]);
      const high = Number(row[2]);
      const low = Number(row[3]);
      const close = Number(row[4]);
      const volume = Number(row[6]);
      if (![time, open, high, low, close, volume].every(Number.isFinite)) continue;
      if (!(close > 0)) continue;
      candles.push({ time, open, high, low, close, volume });
    }
    candles.sort((a, b) => a.time - b.time);
    if (candles.length === 0) throw new Error('Kraken returned zero usable candles');
    return candles;
  });
}

async function fetchKrakenDataset(spec: DatasetSpec): Promise<RawFetch> {
  // Ask the provider for more than the venue cap so its slice(-limit) keeps every row;
  // the open daily bar is dropped later by finalizeCandles().
  const provider = await fetchCandlesForSymbol(spec.registrySymbol, spec.timeframe, spec.target + 1);
  if (provider.candles.length > 0) {
    return { candles: provider.candles, method: 'lib/market/providers.fetchCandlesForSymbol' };
  }
  const candle = await fetchKrakenDirect(spec.venueSymbol);
  const providerNote = provider.error ? `provider error: ${provider.error}` : 'provider returned no candles';
  return { candles: candle, method: `direct Kraken REST (${providerNote})` };
}

// ---------------------------------------------------------------------------
// Yahoo Finance
// ---------------------------------------------------------------------------

interface YahooChartResult {
  timestamp?: number[];
  indicators?: {
    quote?: {
      open?: (number | null)[];
      high?: (number | null)[];
      low?: (number | null)[];
      close?: (number | null)[];
      volume?: (number | null)[];
    }[];
  };
}

interface YahooChartResponse {
  chart?: {
    result?: YahooChartResult[];
    error?: { code?: string; description?: string } | null;
  };
}

async function fetchYahooDirect(spec: DatasetSpec): Promise<RawFetch> {
  if (spec.timeframe !== '1h') {
    throw new Error(`Yahoo direct recorder only supports 1h, got ${spec.timeframe}`);
  }
  const url = `${YAHOO_CHART_BASE_URL}/${encodeURIComponent(spec.venueSymbol)}?range=730d&interval=1h`;

  return withRetries(`Yahoo chart ${spec.venueSymbol}`, async () => {
    const res = await fetch(url, {
      headers: { 'User-Agent': YAHOO_USER_AGENT, Accept: 'application/json' },
      signal: AbortSignal.timeout(30_000),
    });
    if (!res.ok) throw new Error(`Yahoo HTTP ${res.status} ${res.statusText}`);
    const json = (await res.json()) as YahooChartResponse;
    if (json.chart?.error) {
      throw new Error(`Yahoo error: ${json.chart.error.code ?? 'unknown'} ${json.chart.error.description ?? ''}`.trim());
    }
    const result = json.chart?.result?.[0];
    if (!result) throw new Error('Yahoo response has no chart result');
    const timestamps = result.timestamp ?? [];
    const quote = result.indicators?.quote?.[0];
    if (!quote) throw new Error('Yahoo response has no quote block');
    if (timestamps.length === 0) throw new Error('Yahoo response has no timestamps');

    const candles: Candle[] = [];
    let skippedRows = 0;
    for (let i = 0; i < timestamps.length; i++) {
      const time = timestamps[i] * 1000; // Yahoo timestamps are unix seconds.
      const open = quote.open?.[i];
      const high = quote.high?.[i];
      const low = quote.low?.[i];
      const close = quote.close?.[i];
      // Yahoo pads non-trading hours with nulls; they are not bars and are not filled.
      if (
        typeof open !== 'number' ||
        typeof high !== 'number' ||
        typeof low !== 'number' ||
        typeof close !== 'number' ||
        !Number.isFinite(time) ||
        ![open, high, low, close].every(Number.isFinite) ||
        !(close > 0)
      ) {
        skippedRows++;
        continue;
      }
      const volume = typeof quote.volume?.[i] === 'number' ? (quote.volume[i] as number) : 0;
      candles.push({ time, open, high, low, close, volume: Number.isFinite(volume) ? volume : 0 });
    }
    if (candles.length === 0) throw new Error('Yahoo returned zero usable candles');
    candles.sort((a, b) => a.time - b.time);
    return { candles, method: 'direct Yahoo chart v8 REST', skippedRows };
  });
}

async function fetchDataset(spec: DatasetSpec, nowMs: number): Promise<RawFetch> {
  const instrument = findInstrument(spec.registrySymbol);
  if (!instrument) {
    throw new Error(`"${spec.registrySymbol}" is not in INSTRUMENT_REGISTRY`);
  }
  if (spec.provider === 'HYPERLIQUID') return fetchHyperliquidDataset(spec, nowMs);
  if (spec.provider === 'KRAKEN') return fetchKrakenDataset(spec);
  return fetchYahooDirect(spec);
}

// ---------------------------------------------------------------------------
// Closed-bar filtering and validation
// ---------------------------------------------------------------------------

function finalizeCandles(
  raw: Candle[],
  timeframe: Timeframe,
  target: number,
  nowMs: number
): FinalizedCandles {
  const tfMs = TF_MS[timeframe];

  // Candle.time is unix MILLISECONDS (lib/types.ts:88). Reject seconds-like values
  // before any period-end arithmetic instead of silently mis-filtering them.
  for (const candle of raw) {
    if (!Number.isFinite(candle.time) || candle.time < MIN_PLAUSIBLE_MS) {
      throw new Error(
        `implausible candle time ${String(candle.time)} — expected unix milliseconds (Candle.time)`
      );
    }
    if (candle.time > nowMs + tfMs) {
      throw new Error(`candle time ${candle.time} is in the future (now=${nowMs})`);
    }
  }

  const sorted = [...raw].sort((a, b) => a.time - b.time);
  const byTime = new Map<number, Candle>();
  let duplicatesRemoved = 0;
  for (const candle of sorted) {
    if (byTime.has(candle.time)) duplicatesRemoved++;
    byTime.set(candle.time, candle);
  }
  const unique = [...byTime.values()].sort((a, b) => a.time - b.time);

  // Closed bars only: the candle's period [time, time + tfMs) must have ended.
  const closed = unique.filter((candle) => candle.time + tfMs <= nowMs);
  const droppedUnclosed = unique.length - closed.length;

  // The dataset schema is exactly six numeric fields. Provider candles may carry an
  // optional `trades` field; strip it so fixture consumers see a single stable shape.
  const trimmed = closed.length > target ? closed.slice(-target) : closed;
  const candles: Candle[] = trimmed.map((candle) => ({
    time: candle.time,
    open: candle.open,
    high: candle.high,
    low: candle.low,
    close: candle.close,
    volume: candle.volume,
  }));
  return { candles, droppedUnclosed, duplicatesRemoved };
}

function validateCandles(candles: Candle[], timeframe: Timeframe, nowMs: number): ValidationOutcome {
  const errors: string[] = [];
  const tfMs = TF_MS[timeframe];
  if (candles.length === 0) return { errors: ['no candles'], gapCount: 0, gapExamples: [] };

  const seen = new Set<number>();
  let truncated = false;
  for (let i = 0; i < candles.length; i++) {
    const c = candles[i];
    const values = [c.time, c.open, c.high, c.low, c.close, c.volume];
    if (values.some((value) => typeof value !== 'number' || !Number.isFinite(value))) {
      errors.push(`index ${i}: missing or non-finite field`);
    } else {
      const fields = Object.keys(c).sort().join(',');
      if (fields !== 'close,high,low,open,time,volume') {
        errors.push(`index ${i}: unexpected candle fields (${fields})`);
      }
      if (seen.has(c.time)) errors.push(`index ${i}: duplicate time ${c.time}`);
      seen.add(c.time);
      if (i > 0 && c.time <= candles[i - 1].time) {
        errors.push(`index ${i}: time not strictly increasing (${candles[i - 1].time} -> ${c.time})`);
      }
      if (c.high < Math.max(c.open, c.close)) errors.push(`index ${i}: high < max(open, close)`);
      if (c.low > Math.min(c.open, c.close)) errors.push(`index ${i}: low > min(open, close)`);
      if (c.volume < 0) errors.push(`index ${i}: negative volume`);
      if (c.time < MIN_PLAUSIBLE_MS || c.time > nowMs + tfMs) {
        errors.push(`index ${i}: implausible timestamp ${c.time} (expected unix ms)`);
      }
    }
    if (errors.length >= 20) {
      errors.push('...stopped after 20 errors');
      truncated = true;
      break;
    }
  }

  const gapExamples: string[] = [];
  let gapCount = 0;
  if (!truncated) {
    for (let i = 1; i < candles.length; i++) {
      const delta = candles[i].time - candles[i - 1].time;
      if (delta !== tfMs) {
        gapCount++;
        if (gapExamples.length < 3) {
          const from = new Date(candles[i - 1].time).toISOString();
          const to = new Date(candles[i].time).toISOString();
          gapExamples.push(`${from} -> ${to} (${(delta / tfMs).toFixed(1)}x interval)`);
        }
      }
    }
  }

  return { errors, gapCount, gapExamples };
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

interface DatasetFile {
  schema: number;
  id: string;
  symbol: string;
  provider: ProviderLabel;
  timeframe: Timeframe;
  recorded_at: string;
  source: string;
  count: number;
  candles: Candle[];
}

async function main(): Promise<void> {
  const nowMs = Date.now();
  const recordedAt = new Date(nowMs).toISOString();
  console.log(`Recording ${DATASETS.length} frozen candle datasets -> ${path.relative(process.cwd(), OUT_DIR)}`);
  console.log(`recorded_at=${recordedAt}  closed-bar cutoff (ms)=${nowMs}`);
  console.log('');

  await mkdir(OUT_DIR, { recursive: true });

  const manifestDatasets: ManifestEntry[] = [];
  const failures: string[] = [];
  let validCount = 0;

  for (let index = 0; index < DATASETS.length; index++) {
    const spec = DATASETS[index];
    console.log(
      `[${index + 1}/${DATASETS.length}] ${spec.id}: ${spec.registrySymbol} ${spec.provider} ${spec.timeframe} target=${spec.target}`
    );

    try {
      const fetched = await fetchDataset(spec, nowMs);
      const finalized = finalizeCandles(fetched.candles, spec.timeframe, spec.target, nowMs);
      const validation = validateCandles(finalized.candles, spec.timeframe, nowMs);

      if (validation.errors.length > 0) {
        throw new Error(`validation failed: ${validation.errors.join('; ')}`);
      }
      if (finalized.candles.length === 0) {
        throw new Error('no closed candles after filtering');
      }

      const dataset: DatasetFile = {
        schema: SCHEMA_VERSION,
        id: spec.id,
        symbol: spec.registrySymbol,
        provider: spec.provider,
        timeframe: spec.timeframe,
        recorded_at: recordedAt,
        source: spec.source,
        count: finalized.candles.length,
        candles: finalized.candles,
      };
      const bytes = Buffer.from(`${JSON.stringify(dataset, null, 2)}\n`, 'utf8');
      const filePath = path.join(OUT_DIR, `${spec.id}.json`);
      await writeFile(filePath, bytes);
      const sha256 = createHash('sha256').update(bytes).digest('hex');

      manifestDatasets.push({
        id: spec.id,
        file: `${spec.id}.json`,
        symbol: spec.registrySymbol,
        provider: spec.provider,
        timeframe: spec.timeframe,
        count: finalized.candles.length,
        first_timestamp: finalized.candles[0].time,
        last_timestamp: finalized.candles[finalized.candles.length - 1].time,
        gaps: validation.gapCount,
        sha256,
      });
      validCount++;

      const firstIso = new Date(finalized.candles[0].time).toISOString();
      const lastIso = new Date(finalized.candles[finalized.candles.length - 1].time).toISOString();
      console.log(`  source: ${fetched.method}`);
      if (fetched.skippedRows) console.log(`  skipped ${fetched.skippedRows} null/non-trading rows from venue response`);
      console.log(
        `  dropped ${finalized.droppedUnclosed} unclosed bar(s), ${finalized.duplicatesRemoved} duplicate(s); kept ${finalized.candles.length} closed bars`
      );
      console.log(`  range: ${firstIso} .. ${lastIso}; gaps=${validation.gapCount} (not filled); sha256=${sha256.slice(0, 16)}...`);
      if (validation.gapExamples.length > 0) {
        console.log(`  gap examples: ${validation.gapExamples.join(' | ')}`);
      }
      if (finalized.candles.length < spec.target) {
        console.log(
          `  NOTE: actual count ${finalized.candles.length} is below target ${spec.target}; recorded what the venue returned (not padded).`
        );
      }
      console.log('  OK');
    } catch (error) {
      const message = errorMessage(error);
      failures.push(`${spec.id}: ${message}`);
      console.error(`  FAILED: ${message}`);
      console.error(`  OPEN ISSUE: dataset "${spec.id}" was not recorded; no placeholder was written.`);
    }
    console.log('');
  }

  const manifest = {
    schema: SCHEMA_VERSION,
    generated_at: recordedAt,
    datasets: manifestDatasets,
  };
  const manifestBytes = Buffer.from(`${JSON.stringify(manifest, null, 2)}\n`, 'utf8');
  await writeFile(path.join(OUT_DIR, 'MANIFEST.json'), manifestBytes);

  console.log('=== Validation summary ===');
  for (const entry of manifestDatasets) {
    const firstIso = new Date(entry.first_timestamp).toISOString();
    const lastIso = new Date(entry.last_timestamp).toISOString();
    console.log(
      `${entry.id.padEnd(11)} VALID  count=${entry.count}  ${firstIso} .. ${lastIso}  gaps=${entry.gaps}  sha256=${entry.sha256.slice(0, 16)}...`
    );
  }
  for (const failure of failures) {
    console.error(`OPEN ISSUE: ${failure}`);
  }

  if (validCount === DATASETS.length) {
    console.log(`\nPASS: ${validCount}/${DATASETS.length} datasets recorded and valid; MANIFEST.json written.`);
  } else {
    console.error(
      `\nFAIL: ${validCount}/${DATASETS.length} datasets recorded and valid; see OPEN ISSUES above. MANIFEST.json contains only the valid datasets.`
    );
    process.exitCode = 1;
  }
}

main().catch((error: unknown) => {
  console.error(`FATAL: ${errorMessage(error)}`);
  process.exitCode = 1;
});
