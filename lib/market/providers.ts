import type {
  Candle,
  CandleSeriesResponse,
  FeedStatus,
  Instrument,
  MarketQuote,
  MarketSessionState,
  NewsItem,
  OrderBookLevel,
  OrderBookSnapshot,
  Timeframe,
} from '../types';
import { INSTRUMENT_REGISTRY, findInstrument } from './instruments';

// Strictly allowlisted upstream API endpoints (SSRF protection: never accept user-supplied URLs)
const HYPERLIQUID_INFO_URL = 'https://api.hyperliquid.xyz/info';
const KRAKEN_BASE_URL = 'https://api.kraken.com/0/public';
const YAHOO_CHART_BASE_URL = 'https://query1.finance.yahoo.com/v8/finance/chart';
const FRANKFURTER_URL = 'https://api.frankfurter.app/latest?from=USD&to=EUR,GBP,JPY,CHF,CAD,AUD';
const OPEN_ER_API_URL = 'https://open.er-api.com/v6/latest/USD';
const FED_RSS_URL = 'https://www.federalreserve.gov/feeds/press_all.xml';
const BBC_BIZ_RSS_URL = 'https://feeds.bbci.co.uk/news/business/rss.xml';

interface CacheEntry<T> {
  data: T;
  expiresAt: number;
}

const cache = new Map<string, CacheEntry<unknown>>();

function getCached<T>(key: string): T | null {
  const entry = cache.get(key);
  if (!entry) return null;
  if (Date.now() > entry.expiresAt) {
    cache.delete(key);
    return null;
  }
  return entry.data as T;
}

function setCached<T>(key: string, data: T, ttlMs: number): void {
  cache.set(key, { data, expiresAt: Date.now() + ttlMs });
}

// ============================================================
// 1. HYPERLIQUID MAINNET ADAPTER (LIVE CRYPTO PERPETUALS)
// ============================================================

interface HlMetaAndAssetCtxs {
  universe: { name: string; szDecimals: number; maxLeverage: number }[];
  ctxs: {
    funding: string;
    openInterest: string;
    prevDayPx: string;
    dayNtlVlm: string;
    markPx: string;
    midPx?: string;
    oraclePx: string;
  }[];
  latencyMs: number;
  receivedAt: number;
}

async function fetchHyperliquidMetaCtxs(): Promise<HlMetaAndAssetCtxs | null> {
  const cached = getCached<HlMetaAndAssetCtxs>('hl:metaCtxs');
  if (cached) return cached;

  const t0 = Date.now();
  try {
    const res = await fetch(HYPERLIQUID_INFO_URL, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ type: 'metaAndAssetCtxs' }),
      signal: AbortSignal.timeout(6000),
      cache: 'no-store',
    });
    if (!res.ok) return null;
    const raw = (await res.json()) as [
      { universe: { name: string; szDecimals: number; maxLeverage: number }[] },
      HlMetaAndAssetCtxs['ctxs'],
    ];
    if (!Array.isArray(raw) || raw.length < 2) return null;

    const payload: HlMetaAndAssetCtxs = {
      universe: raw[0].universe,
      ctxs: raw[1],
      latencyMs: Date.now() - t0,
      receivedAt: Date.now(),
    };
    setCached('hl:metaCtxs', payload, 3000);
    return payload;
  } catch {
    return null;
  }
}

export async function fetchHyperliquidOrderBook(inst: Instrument): Promise<OrderBookSnapshot> {
  const cacheKey = `hl:l2:${inst.providerSymbol}`;
  const cached = getCached<OrderBookSnapshot>(cacheKey);
  if (cached) return cached;

  const t0 = Date.now();
  try {
    const res = await fetch(HYPERLIQUID_INFO_URL, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ type: 'l2Book', coin: inst.providerSymbol }),
      signal: AbortSignal.timeout(6000),
      cache: 'no-store',
    });
    if (!res.ok) {
      throw new Error(`Hyperliquid HTTP ${res.status}`);
    }
    const raw = (await res.json()) as {
      coin: string;
      time: number;
      levels: [{ px: string; sz: string; n: number }[], { px: string; sz: string; n: number }[]];
    };
    const latencyMs = Date.now() - t0;
    const receivedAt = Date.now();

    let bidRunning = 0;
    const bids: OrderBookLevel[] = (raw.levels?.[0] ?? []).slice(0, 12).map((lvl) => {
      const price = Number(lvl.px);
      const size = Number(lvl.sz);
      bidRunning += size;
      return { price, size, orders: lvl.n, total: bidRunning };
    });

    let askRunning = 0;
    const asks: OrderBookLevel[] = (raw.levels?.[1] ?? []).slice(0, 12).map((lvl) => {
      const price = Number(lvl.px);
      const size = Number(lvl.sz);
      askRunning += size;
      return { price, size, orders: lvl.n, total: askRunning };
    });

    const bestBid = bids[0]?.price ?? null;
    const bestAsk = asks[0]?.price ?? null;
    const spreadAbs = bestBid !== null && bestAsk !== null ? bestAsk - bestBid : null;
    const mid = bestBid !== null && bestAsk !== null ? (bestBid + bestAsk) / 2 : null;
    const spreadBps = spreadAbs !== null && mid ? (spreadAbs / mid) * 10000 : null;
    const bidSum = bids.slice(0, 5).reduce((s, b) => s + b.size, 0);
    const askSum = asks.slice(0, 5).reduce((s, a) => s + a.size, 0);
    const imbalanceRatio = bidSum + askSum > 0 ? (bidSum - askSum) / (bidSum + askSum) : 0;

    const snap: OrderBookSnapshot = {
      symbol: inst.symbol,
      provider: 'HYPERLIQUID',
      status: bids.length > 0 && asks.length > 0 ? 'LIVE' : 'UNAVAILABLE',
      timestamp: raw.time || receivedAt,
      receivedAt,
      latencyMs,
      bids,
      asks,
      bestBid,
      bestAsk,
      spreadAbs,
      spreadBps,
      imbalanceRatio,
    };
    setCached(cacheKey, snap, 2500);
    return snap;
  } catch (err) {
    return {
      symbol: inst.symbol,
      provider: 'HYPERLIQUID',
      status: 'DISCONNECTED',
      timestamp: Date.now(),
      receivedAt: Date.now(),
      latencyMs: Date.now() - t0,
      bids: [],
      asks: [],
      bestBid: null,
      bestAsk: null,
      spreadAbs: null,
      spreadBps: null,
      imbalanceRatio: null,
      error: err instanceof Error ? err.message : 'Order book fetch failed',
    };
  }
}

const HL_INTERVAL_MS: Record<Timeframe, number> = {
  '1m': 60_000,
  '5m': 300_000,
  '15m': 900_000,
  '1h': 3_600_000,
  '4h': 14_400_000,
  '1d': 86_400_000,
};

async function fetchHyperliquidCandles(
  inst: Instrument,
  timeframe: Timeframe,
  limit = 160
): Promise<CandleSeriesResponse> {
  const cacheKey = `hl:candles:${inst.providerSymbol}:${timeframe}:${limit}`;
  const cached = getCached<CandleSeriesResponse>(cacheKey);
  if (cached) return cached;

  const t0 = Date.now();
  const endTime = Date.now();
  const startTime = endTime - HL_INTERVAL_MS[timeframe] * (limit + 5);

  try {
    const res = await fetch(HYPERLIQUID_INFO_URL, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        type: 'candleSnapshot',
        req: {
          coin: inst.providerSymbol,
          interval: timeframe,
          startTime,
          endTime,
        },
      }),
      signal: AbortSignal.timeout(7000),
      cache: 'no-store',
    });
    if (!res.ok) throw new Error(`Hyperliquid candles HTTP ${res.status}`);
    const raw = (await res.json()) as {
      t: number;
      o: string;
      h: string;
      l: string;
      c: string;
      v: string;
      n: number;
    }[];

    const candles: Candle[] = (Array.isArray(raw) ? raw : [])
      .map((c) => ({
        time: Number(c.t),
        open: Number(c.o),
        high: Number(c.h),
        low: Number(c.l),
        close: Number(c.c),
        volume: Number(c.v),
        trades: Number(c.n ?? 0),
      }))
      .filter((c) => Number.isFinite(c.close) && c.close > 0)
      .sort((a, b) => a.time - b.time)
      .slice(-limit);

    const result: CandleSeriesResponse = {
      symbol: inst.symbol,
      timeframe,
      provider: 'HYPERLIQUID',
      status: candles.length > 0 ? 'LIVE' : 'UNAVAILABLE',
      candles,
      fetchedAt: Date.now(),
      latencyMs: Date.now() - t0,
    };
    setCached(cacheKey, result, 10_000);
    return result;
  } catch (err) {
    return {
      symbol: inst.symbol,
      timeframe,
      provider: 'HYPERLIQUID',
      status: 'DISCONNECTED',
      candles: [],
      fetchedAt: Date.now(),
      latencyMs: Date.now() - t0,
      error: err instanceof Error ? err.message : 'Hyperliquid candles unavailable',
    };
  }
}

// ============================================================
// 2. KRAKEN PUBLIC ADAPTER (LIVE FOREX & TOKENIZED GOLD SPOT)
// ============================================================

interface KrakenTickerPayload {
  tickers: Record<
    string,
    {
      a: [string, string, string];
      b: [string, string, string];
      c: [string, string];
      v: [string, string];
      p: [string, string];
      l: [string, string];
      h: [string, string];
      o: string;
    }
  >;
  latencyMs: number;
  receivedAt: number;
}

async function fetchKrakenTickers(pairs: string[]): Promise<KrakenTickerPayload | null> {
  const key = `krk:tickers:${pairs.sort().join(',')}`;
  const cached = getCached<KrakenTickerPayload>(key);
  if (cached) return cached;

  const t0 = Date.now();
  try {
    const url = `${KRAKEN_BASE_URL}/Ticker?pair=${encodeURIComponent(pairs.join(','))}`;
    const res = await fetch(url, { signal: AbortSignal.timeout(6000), cache: 'no-store' });
    if (!res.ok) return null;
    const json = (await res.json()) as { error: string[]; result?: KrakenTickerPayload['tickers'] };
    if (!json.result) return null;

    const payload: KrakenTickerPayload = {
      tickers: json.result,
      latencyMs: Date.now() - t0,
      receivedAt: Date.now(),
    };
    setCached(key, payload, 4000);
    return payload;
  } catch {
    return null;
  }
}

function matchKrakenPairKey(
  tickers: Record<string, unknown>,
  providerSymbol: string
): string | undefined {
  const upper = providerSymbol.toUpperCase();
  return Object.keys(tickers).find((k) => {
    const clean = k.toUpperCase().replace(/^X|^Z/g, '').replace(/ZUSD$/, 'USD');
    return k.toUpperCase() === upper || clean === upper || k.toUpperCase().includes(upper.slice(0, 4));
  });
}

async function fetchKrakenOrderBook(inst: Instrument): Promise<OrderBookSnapshot> {
  const cacheKey = `krk:l2:${inst.providerSymbol}`;
  const cached = getCached<OrderBookSnapshot>(cacheKey);
  if (cached) return cached;

  const t0 = Date.now();
  try {
    const url = `${KRAKEN_BASE_URL}/Depth?pair=${encodeURIComponent(inst.providerSymbol)}&count=12`;
    const res = await fetch(url, { signal: AbortSignal.timeout(6000), cache: 'no-store' });
    if (!res.ok) throw new Error(`Kraken HTTP ${res.status}`);
    const json = (await res.json()) as {
      error: string[];
      result?: Record<string, { asks: [string, string, number][]; bids: [string, string, number][] }>;
    };
    const key = json.result ? Object.keys(json.result)[0] : undefined;
    const book = key && json.result ? json.result[key] : undefined;
    const receivedAt = Date.now();
    const latencyMs = receivedAt - t0;

    let bidRunning = 0;
    const bids: OrderBookLevel[] = (book?.bids ?? []).slice(0, 12).map((lvl) => {
      const price = Number(lvl[0]);
      const size = Number(lvl[1]);
      bidRunning += size;
      return { price, size, total: bidRunning };
    });

    let askRunning = 0;
    const asks: OrderBookLevel[] = (book?.asks ?? []).slice(0, 12).map((lvl) => {
      const price = Number(lvl[0]);
      const size = Number(lvl[1]);
      askRunning += size;
      return { price, size, total: askRunning };
    });

    const bestBid = bids[0]?.price ?? null;
    const bestAsk = asks[0]?.price ?? null;
    const spreadAbs = bestBid !== null && bestAsk !== null ? bestAsk - bestBid : null;
    const mid = bestBid !== null && bestAsk !== null ? (bestBid + bestAsk) / 2 : null;
    const spreadBps = spreadAbs !== null && mid ? (spreadAbs / mid) * 10000 : null;
    const bidSum = bids.slice(0, 5).reduce((s, b) => s + b.size, 0);
    const askSum = asks.slice(0, 5).reduce((s, a) => s + a.size, 0);
    const imbalanceRatio = bidSum + askSum > 0 ? (bidSum - askSum) / (bidSum + askSum) : 0;

    const snap: OrderBookSnapshot = {
      symbol: inst.symbol,
      provider: 'KRAKEN',
      status: bids.length > 0 && asks.length > 0 ? 'LIVE' : 'UNAVAILABLE',
      timestamp: receivedAt,
      receivedAt,
      latencyMs,
      bids,
      asks,
      bestBid,
      bestAsk,
      spreadAbs,
      spreadBps,
      imbalanceRatio,
    };
    setCached(cacheKey, snap, 3000);
    return snap;
  } catch (err) {
    return {
      symbol: inst.symbol,
      provider: 'KRAKEN',
      status: 'DISCONNECTED',
      timestamp: Date.now(),
      receivedAt: Date.now(),
      latencyMs: Date.now() - t0,
      bids: [],
      asks: [],
      bestBid: null,
      bestAsk: null,
      spreadAbs: null,
      spreadBps: null,
      imbalanceRatio: null,
      error: err instanceof Error ? err.message : 'Kraken depth unavailable',
    };
  }
}

const KRAKEN_INTERVAL_MIN: Record<Timeframe, number> = {
  '1m': 1,
  '5m': 5,
  '15m': 15,
  '1h': 60,
  '4h': 240,
  '1d': 1440,
};

async function fetchKrakenCandles(
  inst: Instrument,
  timeframe: Timeframe,
  limit = 160
): Promise<CandleSeriesResponse> {
  const cacheKey = `krk:candles:${inst.providerSymbol}:${timeframe}:${limit}`;
  const cached = getCached<CandleSeriesResponse>(cacheKey);
  if (cached) return cached;

  const t0 = Date.now();
  try {
    const interval = KRAKEN_INTERVAL_MIN[timeframe];
    const url = `${KRAKEN_BASE_URL}/OHLC?pair=${encodeURIComponent(inst.providerSymbol)}&interval=${interval}`;
    const res = await fetch(url, { signal: AbortSignal.timeout(7000), cache: 'no-store' });
    if (!res.ok) throw new Error(`Kraken OHLC HTTP ${res.status}`);
    const json = (await res.json()) as {
      error: string[];
      result?: Record<string, (string | number)[][] | number>;
    };
    const key = json.result ? Object.keys(json.result).find((k) => k !== 'last') : undefined;
    const rows = key && json.result ? (json.result[key] as (string | number)[][]) : [];

    const candles: Candle[] = (Array.isArray(rows) ? rows : [])
      .map((r) => ({
        time: Number(r[0]) * 1000,
        open: Number(r[1]),
        high: Number(r[2]),
        low: Number(r[3]),
        close: Number(r[4]),
        volume: Number(r[6]),
        trades: Number(r[7] ?? 0),
      }))
      .filter((c) => Number.isFinite(c.close) && c.close > 0)
      .slice(-limit);

    const result: CandleSeriesResponse = {
      symbol: inst.symbol,
      timeframe,
      provider: 'KRAKEN',
      status: candles.length > 0 ? 'LIVE' : 'UNAVAILABLE',
      candles,
      fetchedAt: Date.now(),
      latencyMs: Date.now() - t0,
    };
    setCached(cacheKey, result, 12_000);
    return result;
  } catch (err) {
    return {
      symbol: inst.symbol,
      timeframe,
      provider: 'KRAKEN',
      status: 'DISCONNECTED',
      candles: [],
      fetchedAt: Date.now(),
      latencyMs: Date.now() - t0,
      error: err instanceof Error ? err.message : 'Kraken OHLC unavailable',
    };
  }
}

// ============================================================
// 3. YAHOO FINANCE ADAPTER (COMMODITIES, EQUITIES, INDICES, FX)
// ============================================================

const YAHOO_RANGE_BY_TF: Record<Timeframe, { interval: string; range: string }> = {
  '1m': { interval: '1m', range: '1d' },
  '5m': { interval: '5m', range: '5d' },
  '15m': { interval: '15m', range: '5d' },
  '1h': { interval: '60m', range: '1mo' },
  '4h': { interval: '60m', range: '3mo' }, // aggregated from genuine 1h bars
  '1d': { interval: '1d', range: '1y' },
};

interface YahooChartJson {
  chart?: {
    result?: {
      meta: {
        regularMarketPrice?: number;
        chartPreviousClose?: number;
        previousClose?: number;
        regularMarketDayHigh?: number;
        regularMarketDayLow?: number;
        regularMarketVolume?: number;
        regularMarketTime?: number;
        marketState?: string;
      };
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
    }[];
  };
}

function mapYahooSessionState(state?: string): MarketSessionState {
  switch ((state ?? '').toUpperCase()) {
    case 'REGULAR':
      return 'REGULAR';
    case 'PRE':
      return 'PRE_MARKET';
    case 'POST':
    case 'POSTPOST':
      return 'AFTER_HOURS';
    default:
      return 'CLOSED';
  }
}

async function fetchYahooQuote(inst: Instrument): Promise<MarketQuote> {
  const cacheKey = `yhf:quote:${inst.providerSymbol}`;
  const cached = getCached<MarketQuote>(cacheKey);
  if (cached) return cached;

  const t0 = Date.now();
  try {
    const url = `${YAHOO_CHART_BASE_URL}/${encodeURIComponent(inst.providerSymbol)}?interval=15m&range=5d`;
    const res = await fetch(url, {
      headers: { 'User-Agent': 'Mozilla/5.0 (compatible; QuantOS/1.0)' },
      signal: AbortSignal.timeout(6000),
      cache: 'no-store',
    });
    if (!res.ok) throw new Error(`Yahoo HTTP ${res.status}`);
    const json = (await res.json()) as YahooChartJson;
    const item = json.chart?.result?.[0];
    const meta = item?.meta;
    const receivedAt = Date.now();
    const latencyMs = receivedAt - t0;

    if (!meta || typeof meta.regularMarketPrice !== 'number') {
      throw new Error('No market price returned');
    }

    const price = meta.regularMarketPrice;
    const prevClose = meta.chartPreviousClose ?? meta.previousClose ?? null;
    const change24h = prevClose !== null ? price - prevClose : null;
    const changePct24h = prevClose && change24h !== null ? (change24h / prevClose) * 100 : null;
    const ts = meta.regularMarketTime ? meta.regularMarketTime * 1000 : receivedAt;
    const sessionState = mapYahooSessionState(meta.marketState);
    const status: FeedStatus = 'DELAYED';

    const quote: MarketQuote = {
      symbol: inst.symbol,
      name: inst.name,
      assetClass: inst.assetClass,
      instrumentType: inst.instrumentType,
      exchange: inst.exchange,
      provider: 'YAHOO_FINANCE',
      price,
      bid: null,
      ask: null,
      prevClose,
      change24h,
      changePct24h,
      high24h: meta.regularMarketDayHigh ?? null,
      low24h: meta.regularMarketDayLow ?? null,
      volume24h: meta.regularMarketVolume ?? null,
      status,
      sessionState,
      timestamp: ts,
      receivedAt,
      latencyMs,
      dataQualityScore: sessionState === 'REGULAR' ? 88 : 82,
      tradableInPaper: inst.tradableInPaper,
      tradableNote: inst.tradableNote,
    };
    setCached(cacheKey, quote, 15_000);
    return quote;
  } catch (err) {
    return {
      symbol: inst.symbol,
      name: inst.name,
      assetClass: inst.assetClass,
      instrumentType: inst.instrumentType,
      exchange: inst.exchange,
      provider: 'YAHOO_FINANCE',
      price: null,
      bid: null,
      ask: null,
      prevClose: null,
      change24h: null,
      changePct24h: null,
      high24h: null,
      low24h: null,
      volume24h: null,
      status: 'DISCONNECTED',
      sessionState: 'CLOSED',
      timestamp: Date.now(),
      receivedAt: Date.now(),
      latencyMs: Date.now() - t0,
      dataQualityScore: 0,
      tradableInPaper: inst.tradableInPaper,
      tradableNote: inst.tradableNote,
      error: err instanceof Error ? err.message : 'Quote unavailable',
    };
  }
}

function aggregateCandles(candles: Candle[], groupSize: number): Candle[] {
  if (groupSize <= 1) return candles;
  const out: Candle[] = [];
  for (let i = 0; i < candles.length; i += groupSize) {
    const chunk = candles.slice(i, i + groupSize);
    if (chunk.length === 0) continue;
    out.push({
      time: chunk[0].time,
      open: chunk[0].open,
      high: Math.max(...chunk.map((c) => c.high)),
      low: Math.min(...chunk.map((c) => c.low)),
      close: chunk[chunk.length - 1].close,
      volume: chunk.reduce((s, c) => s + c.volume, 0),
    });
  }
  return out;
}

async function fetchYahooCandles(
  inst: Instrument,
  timeframe: Timeframe,
  limit = 160
): Promise<CandleSeriesResponse> {
  const cacheKey = `yhf:candles:${inst.providerSymbol}:${timeframe}:${limit}`;
  const cached = getCached<CandleSeriesResponse>(cacheKey);
  if (cached) return cached;

  const t0 = Date.now();
  const cfg = YAHOO_RANGE_BY_TF[timeframe];
  try {
    const url = `${YAHOO_CHART_BASE_URL}/${encodeURIComponent(inst.providerSymbol)}?interval=${cfg.interval}&range=${cfg.range}`;
    const res = await fetch(url, {
      headers: { 'User-Agent': 'Mozilla/5.0 (compatible; QuantOS/1.0)' },
      signal: AbortSignal.timeout(7000),
      cache: 'no-store',
    });
    if (!res.ok) throw new Error(`Yahoo HTTP ${res.status}`);
    const json = (await res.json()) as YahooChartJson;
    const item = json.chart?.result?.[0];
    const timestamps = item?.timestamp ?? [];
    const quote = item?.indicators?.quote?.[0];

    let candles: Candle[] = [];
    if (quote) {
      for (let i = 0; i < timestamps.length; i++) {
        const o = quote.open?.[i];
        const h = quote.high?.[i];
        const l = quote.low?.[i];
        const c = quote.close?.[i];
        const v = quote.volume?.[i] ?? 0;
        if (o != null && h != null && l != null && c != null && Number.isFinite(c) && c > 0) {
          candles.push({
            time: timestamps[i] * 1000,
            open: o,
            high: h,
            low: l,
            close: c,
            volume: v ?? 0,
          });
        }
      }
    }

    if (timeframe === '4h') {
      candles = aggregateCandles(candles, 4);
    }

    candles = candles.slice(-limit);

    const result: CandleSeriesResponse = {
      symbol: inst.symbol,
      timeframe,
      provider: 'YAHOO_FINANCE',
      status: candles.length > 0 ? 'DELAYED' : 'UNAVAILABLE',
      candles,
      fetchedAt: Date.now(),
      latencyMs: Date.now() - t0,
    };
    setCached(cacheKey, result, 20_000);
    return result;
  } catch (err) {
    return {
      symbol: inst.symbol,
      timeframe,
      provider: 'YAHOO_FINANCE',
      status: 'DISCONNECTED',
      candles: [],
      fetchedAt: Date.now(),
      latencyMs: Date.now() - t0,
      error: err instanceof Error ? err.message : 'Yahoo candles unavailable',
    };
  }
}

// ============================================================
// UNIFIED PUBLIC FACADE FOR ALL QUOTES, CANDLES & ORDERBOOKS
// ============================================================

export async function fetchAllMarketQuotes(): Promise<MarketQuote[]> {
  const cached = getCached<MarketQuote[]>('all:quotes');
  if (cached) return cached;

  const hlInstruments = INSTRUMENT_REGISTRY.filter((i) => i.provider === 'HYPERLIQUID');
  const krkInstruments = INSTRUMENT_REGISTRY.filter((i) => i.provider === 'KRAKEN');
  const yhfInstruments = INSTRUMENT_REGISTRY.filter((i) => i.provider === 'YAHOO_FINANCE');

  const [hlMeta, krkData, yhfQuotes] = await Promise.all([
    fetchHyperliquidMetaCtxs(),
    fetchKrakenTickers(krkInstruments.map((i) => i.providerSymbol)),
    Promise.all(yhfInstruments.map((inst) => fetchYahooQuote(inst))),
  ]);

  const results: MarketQuote[] = [];

  // Map Hyperliquid quotes
  for (const inst of hlInstruments) {
    const idx = hlMeta?.universe.findIndex((u) => u.name === inst.providerSymbol) ?? -1;
    const ctx = idx >= 0 && hlMeta ? hlMeta.ctxs[idx] : undefined;
    if (ctx && hlMeta) {
      const price = Number(ctx.midPx ?? ctx.markPx);
      const prevClose = Number(ctx.prevDayPx);
      const change24h = Number.isFinite(prevClose) && prevClose > 0 ? price - prevClose : null;
      const changePct24h =
        change24h !== null && prevClose > 0 ? (change24h / prevClose) * 100 : null;
      results.push({
        symbol: inst.symbol,
        name: inst.name,
        assetClass: inst.assetClass,
        instrumentType: inst.instrumentType,
        exchange: inst.exchange,
        provider: 'HYPERLIQUID',
        price: Number.isFinite(price) ? price : null,
        bid: null,
        ask: null,
        prevClose: Number.isFinite(prevClose) ? prevClose : null,
        change24h,
        changePct24h,
        high24h: null,
        low24h: null,
        volume24h: Number(ctx.dayNtlVlm) || null,
        openInterest: Number(ctx.openInterest) || null,
        fundingRate: Number(ctx.funding) || null,
        status: Number.isFinite(price) ? 'LIVE' : 'UNAVAILABLE',
        sessionState: 'OPEN_24_7',
        timestamp: hlMeta.receivedAt,
        receivedAt: hlMeta.receivedAt,
        latencyMs: hlMeta.latencyMs,
        dataQualityScore: 99,
        tradableInPaper: inst.tradableInPaper,
        tradableNote: inst.tradableNote,
      });
    } else {
      results.push({
        symbol: inst.symbol,
        name: inst.name,
        assetClass: inst.assetClass,
        instrumentType: inst.instrumentType,
        exchange: inst.exchange,
        provider: 'HYPERLIQUID',
        price: null,
        bid: null,
        ask: null,
        prevClose: null,
        change24h: null,
        changePct24h: null,
        high24h: null,
        low24h: null,
        volume24h: null,
        status: 'DISCONNECTED',
        sessionState: 'OPEN_24_7',
        timestamp: Date.now(),
        receivedAt: Date.now(),
        latencyMs: 0,
        dataQualityScore: 0,
        tradableInPaper: inst.tradableInPaper,
        error: 'Hyperliquid feed disconnected',
      });
    }
  }

  // Map Kraken quotes
  for (const inst of krkInstruments) {
    const kKey = krkData ? matchKrakenPairKey(krkData.tickers, inst.providerSymbol) : undefined;
    const t = kKey && krkData ? krkData.tickers[kKey] : undefined;
    if (t && krkData) {
      const price = Number(t.c[0]);
      const bid = Number(t.b[0]);
      const ask = Number(t.a[0]);
      const open = Number(t.o);
      const change24h = Number.isFinite(open) && open > 0 ? price - open : null;
      const changePct24h = change24h !== null && open > 0 ? (change24h / open) * 100 : null;
      results.push({
        symbol: inst.symbol,
        name: inst.name,
        assetClass: inst.assetClass,
        instrumentType: inst.instrumentType,
        exchange: inst.exchange,
        provider: 'KRAKEN',
        price: Number.isFinite(price) ? price : null,
        bid: Number.isFinite(bid) ? bid : null,
        ask: Number.isFinite(ask) ? ask : null,
        prevClose: Number.isFinite(open) ? open : null,
        change24h,
        changePct24h,
        high24h: Number(t.h[1]) || null,
        low24h: Number(t.l[1]) || null,
        volume24h: Number(t.v[1]) * price || null,
        status: Number.isFinite(price) ? 'LIVE' : 'UNAVAILABLE',
        sessionState: 'OPEN_24_7',
        timestamp: krkData.receivedAt,
        receivedAt: krkData.receivedAt,
        latencyMs: krkData.latencyMs,
        dataQualityScore: 97,
        tradableInPaper: inst.tradableInPaper,
        tradableNote: inst.tradableNote,
      });
    } else {
      results.push({
        symbol: inst.symbol,
        name: inst.name,
        assetClass: inst.assetClass,
        instrumentType: inst.instrumentType,
        exchange: inst.exchange,
        provider: 'KRAKEN',
        price: null,
        bid: null,
        ask: null,
        prevClose: null,
        change24h: null,
        changePct24h: null,
        high24h: null,
        low24h: null,
        volume24h: null,
        status: 'DISCONNECTED',
        sessionState: 'OPEN_24_7',
        timestamp: Date.now(),
        receivedAt: Date.now(),
        latencyMs: 0,
        dataQualityScore: 0,
        tradableInPaper: inst.tradableInPaper,
        error: 'Kraken feed disconnected',
      });
    }
  }

  results.push(...yhfQuotes);

  // Preserve registry ordering
  const orderMap = new Map(INSTRUMENT_REGISTRY.map((i, idx) => [i.symbol, idx]));
  results.sort((a, b) => (orderMap.get(a.symbol) ?? 999) - (orderMap.get(b.symbol) ?? 999));

  setCached('all:quotes', results, 3000);
  return results;
}

export async function fetchQuoteForSymbol(symbol: string): Promise<MarketQuote | null> {
  const quotes = await fetchAllMarketQuotes();
  return quotes.find((q) => q.symbol.toUpperCase() === symbol.toUpperCase()) ?? null;
}

export async function fetchCandlesForSymbol(
  symbol: string,
  timeframe: Timeframe = '15m',
  limit = 160
): Promise<CandleSeriesResponse> {
  const inst = findInstrument(symbol);
  if (!inst) {
    return {
      symbol,
      timeframe,
      provider: 'HYPERLIQUID',
      status: 'UNAVAILABLE',
      candles: [],
      fetchedAt: Date.now(),
      latencyMs: 0,
      error: `Unknown instrument symbol: ${symbol}`,
    };
  }
  if (inst.provider === 'HYPERLIQUID') {
    return fetchHyperliquidCandles(inst, timeframe, limit);
  }
  if (inst.provider === 'KRAKEN') {
    return fetchKrakenCandles(inst, timeframe, limit);
  }
  return fetchYahooCandles(inst, timeframe, limit);
}

export async function fetchOrderBookForSymbol(symbol: string): Promise<OrderBookSnapshot> {
  const inst = findInstrument(symbol);
  if (!inst) {
    return {
      symbol,
      provider: 'HYPERLIQUID',
      status: 'UNAVAILABLE',
      timestamp: Date.now(),
      receivedAt: Date.now(),
      latencyMs: 0,
      bids: [],
      asks: [],
      bestBid: null,
      bestAsk: null,
      spreadAbs: null,
      spreadBps: null,
      imbalanceRatio: null,
      error: `Unknown symbol: ${symbol}`,
    };
  }
  if (inst.provider === 'HYPERLIQUID') {
    return fetchHyperliquidOrderBook(inst);
  }
  if (inst.provider === 'KRAKEN') {
    return fetchKrakenOrderBook(inst);
  }
  return {
    symbol: inst.symbol,
    provider: inst.provider,
    status: 'UNAVAILABLE',
    timestamp: Date.now(),
    receivedAt: Date.now(),
    latencyMs: 0,
    bids: [],
    asks: [],
    bestBid: null,
    bestAsk: null,
    spreadAbs: null,
    spreadBps: null,
    imbalanceRatio: null,
    note: `L2 order book is not exposed by ${inst.provider} for ${inst.symbol}. Connect Alpaca/IBKR/OANDA in Python Engine for venue depth.`,
  };
}

// ============================================================
// 4. ECB / FRANKFURTER FX REPORTING RATES
// ============================================================

export interface FxRatesSnapshot {
  base: 'USD';
  date: string;
  provider: 'ECB_FRANKFURTER';
  rates: Record<string, number>;
  fetchedAt: number;
  status: FeedStatus;
}

export async function fetchReportingFxRates(): Promise<FxRatesSnapshot> {
  const cached = getCached<FxRatesSnapshot>('ecb:fx');
  if (cached) return cached;

  try {
    const [ecbRes, erRes] = await Promise.allSettled([
      fetch(FRANKFURTER_URL, { signal: AbortSignal.timeout(5000), cache: 'no-store' }),
      fetch(OPEN_ER_API_URL, { signal: AbortSignal.timeout(5000), cache: 'no-store' }),
    ]);

    const rates: Record<string, number> = { USD: 1 };
    let dateStr = new Date().toISOString().slice(0, 10);
    let anyLive = false;

    if (ecbRes.status === 'fulfilled' && ecbRes.value.ok) {
      const json = (await ecbRes.value.json()) as { date: string; rates: Record<string, number> };
      Object.assign(rates, json.rates);
      if (json.date) dateStr = json.date;
      anyLive = true;
    }

    if (erRes.status === 'fulfilled' && erRes.value.ok) {
      const erJson = (await erRes.value.json()) as {
        result?: string;
        rates?: Record<string, number>;
      };
      if (erJson.result === 'success' && erJson.rates) {
        if (typeof erJson.rates.GHS === 'number') rates.GHS = erJson.rates.GHS;
        if (!rates.EUR && typeof erJson.rates.EUR === 'number') rates.EUR = erJson.rates.EUR;
        if (!rates.GBP && typeof erJson.rates.GBP === 'number') rates.GBP = erJson.rates.GBP;
        anyLive = true;
      }
    }

    const snap: FxRatesSnapshot = {
      base: 'USD',
      date: anyLive ? dateStr : 'UNAVAILABLE',
      provider: 'ECB_FRANKFURTER',
      rates,
      fetchedAt: Date.now(),
      status: anyLive ? 'LIVE' : 'DISCONNECTED',
    };
    setCached('ecb:fx', snap, 300_000);
    return snap;
  } catch {
    return {
      base: 'USD',
      date: 'UNAVAILABLE',
      provider: 'ECB_FRANKFURTER',
      rates: { USD: 1 },
      fetchedAt: Date.now(),
      status: 'DISCONNECTED',
    };
  }
}

// ============================================================
// 5. OFFICIAL FINANCIAL NEWS & CENTRAL BANK RSS FEED PARSER
// ============================================================

function decodeXmlEntities(text: string): string {
  return text
    .replace(/<!\[CDATA\[([\s\S]*?)\]\]>/g, '$1')
    .replace(/&amp;/g, '&')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/<[^>]*>/g, '')
    .trim();
}

function classifyHeadline(title: string, summary: string): {
  category: NewsItem['category'];
  relatedSymbols: string[];
  sentiment: NewsItem['sentiment'];
} {
  const text = `${title} ${summary}`.toLowerCase();
  const relatedSymbols: string[] = [];

  if (/\b(bitcoin|btc|crypto|ethereum|eth|stablecoin)\b/.test(text)) relatedSymbols.push('BTC/USD', 'ETH/USD');
  if (/\b(gold|bullion|precious metal)\b/.test(text)) relatedSymbols.push('XAU/USD', 'PAXG/USD');
  if (/\b(oil|crude|opec|energy|brent)\b/.test(text)) relatedSymbols.push('WTI/USD');
  if (/\b(federal reserve|fed |interest rate|fomc|inflation|cpi|treasury|dollar)\b/.test(text)) {
    relatedSymbols.push('SPX', 'EUR/USD', 'XAU/USD');
  }
  if (/\b(euro|ecb|pound|sterling|yen|boj|boe|forex|currency)\b/.test(text)) {
    relatedSymbols.push('EUR/USD', 'GBP/USD', 'USD/JPY');
  }
  if (/\b(tech|ai|chip|nvidia|apple|nasdaq|stocks|shares|earnings|wall street)\b/.test(text)) {
    relatedSymbols.push('NDX', 'SPX', 'NVDA');
  }

  let category: NewsItem['category'] = 'MARKETS';
  if (/\b(federal reserve|fomc|central bank|board|monetary policy|supervisory)\b/.test(text)) {
    category = 'CENTRAL_BANK';
  } else if (/\b(inflation|gdp|jobs|unemployment|tariff|trade|recession|economy)\b/.test(text)) {
    category = 'MACRO';
  } else if (/\b(bitcoin|crypto|blockchain|ethereum)\b/.test(text)) {
    category = 'CRYPTO';
  } else if (/\b(oil|gold|gas|copper|wheat|commodity)\b/.test(text)) {
    category = 'COMMODITIES';
  }

  const bullishWords = ['surge', 'rally', 'gain', 'growth', 'record high', 'beat', 'rise', 'expand', 'boost', 'approve'];
  const bearishWords = ['fall', 'drop', 'crash', 'cut', 'recession', 'slump', 'warning', 'penalty', 'enforcement', 'decline', 'loss', 'risk', 'fear'];
  let score = 0;
  for (const w of bullishWords) if (text.includes(w)) score++;
  for (const w of bearishWords) if (text.includes(w)) score--;

  const sentiment: NewsItem['sentiment'] = score > 0 ? 'BULLISH' : score < 0 ? 'BEARISH' : 'NEUTRAL';
  return {
    category,
    relatedSymbols: Array.from(new Set(relatedSymbols)).slice(0, 4),
    sentiment,
  };
}

function parseRssXml(
  xml: string,
  source: string,
  credibility: NewsItem['credibility'],
  receivedAt: number
): NewsItem[] {
  const items: NewsItem[] = [];
  const itemRegex = /<item>([\s\S]*?)<\/item>/gi;
  let match: RegExpExecArray | null;
  let idx = 0;

  while ((match = itemRegex.exec(xml)) !== null && idx < 12) {
    const block = match[1];
    const titleMatch = /<title>([\s\S]*?)<\/title>/i.exec(block);
    const linkMatch = /<link>([\s\S]*?)<\/link>/i.exec(block);
    const descMatch = /<description>([\s\S]*?)<\/description>/i.exec(block);
    const dateMatch = /<pubDate>([\s\S]*?)<\/pubDate>/i.exec(block);

    const title = titleMatch ? decodeXmlEntities(titleMatch[1]) : '';
    const link = linkMatch ? decodeXmlEntities(linkMatch[1]) : '';
    const summary = descMatch ? decodeXmlEntities(descMatch[1]).slice(0, 200) : '';
    const pubMs = dateMatch ? Date.parse(decodeXmlEntities(dateMatch[1])) : NaN;

    if (!title || !/^https?:\/\//i.test(link)) continue;
    const classified = classifyHeadline(title, summary);

    items.push({
      id: `${source.toLowerCase().replace(/\s+/g, '-')}-${idx}-${Number.isFinite(pubMs) ? pubMs : receivedAt}`,
      title,
      summary,
      source,
      credibility,
      url: link,
      publishedAt: Number.isFinite(pubMs) ? pubMs : receivedAt,
      receivedAt,
      ...classified,
    });
    idx++;
  }
  return items;
}

export async function fetchLiveFinancialNews(): Promise<{
  items: NewsItem[];
  status: FeedStatus;
  sources: string[];
  fetchedAt: number;
}> {
  const cached = getCached<{
    items: NewsItem[];
    status: FeedStatus;
    sources: string[];
    fetchedAt: number;
  }>('news:live');
  if (cached) return cached;

  const receivedAt = Date.now();
  const sources: string[] = [];
  const allItems: NewsItem[] = [];

  const feeds: { url: string; source: string; cred: NewsItem['credibility'] }[] = [
    { url: FED_RSS_URL, source: 'Federal Reserve', cred: 'OFFICIAL_CENTRAL_BANK' },
    { url: BBC_BIZ_RSS_URL, source: 'BBC Business', cred: 'MAJOR_NEWSWIRE' },
  ];

  await Promise.all(
    feeds.map(async (f) => {
      try {
        const res = await fetch(f.url, {
          headers: { 'User-Agent': 'QuantOS-NewsIngestor/1.0' },
          signal: AbortSignal.timeout(6000),
          cache: 'no-store',
        });
        if (!res.ok) return;
        const xml = await res.text();
        const parsed = parseRssXml(xml, f.source, f.cred, receivedAt);
        if (parsed.length > 0) {
          sources.push(f.source);
          allItems.push(...parsed);
        }
      } catch {
        // Explicit graceful degradation — never synthesize headlines
      }
    })
  );

  // Deduplicate by normalized title and sort newest first
  const seen = new Set<string>();
  const deduped = allItems
    .filter((item) => {
      const k = item.title.toLowerCase().trim();
      if (seen.has(k)) return false;
      seen.add(k);
      return true;
    })
    .sort((a, b) => b.publishedAt - a.publishedAt)
    .slice(0, 20);

  const payload = {
    items: deduped,
    status: (deduped.length > 0 ? 'LIVE' : 'DISCONNECTED') as FeedStatus,
    sources,
    fetchedAt: receivedAt,
  };
  setCached('news:live', payload, 120_000);
  return payload;
}
