import type {
  BacktestResult,
  BacktestTrade,
  Candle,
  MonteCarloResult,
  Timeframe,
} from '../types';
import { runBlockBootstrapMonteCarlo } from './research';
import {
  backtestYamlStrategy,
  parseAndValidateYamlStrategy,
  type ParsedYamlStrategy,
} from './yaml-strategy';

/**
 * Pure, deterministic Historical Tick Data Parser, OHLCV Aggregator,
 * Drawdown Episode Analyzer, and Zero-Eval YAML Strategy Backtest Engine.
 */

export const MAX_TICK_FILE_BYTES = 5 * 1024 * 1024; // 5 MB safety limit
export const MAX_PARSED_TICKS = 250_000;

export interface TickRecord {
  time: number; // unix ms
  price: number;
  volume: number;
  bid?: number;
  ask?: number;
}

export interface TickDatasetSummary {
  filename: string;
  format: 'CSV' | 'TSV' | 'JSON' | 'NDJSON';
  tickCount: number;
  skippedRows: number;
  startTime: number;
  endTime: number;
  durationHours: number;
  minPrice: number;
  maxPrice: number;
  firstPrice: number;
  lastPrice: number;
  totalVolume: number;
  avgSpreadBps: number | null;
  avgTicksPerMinute: number;
  recommendedTimeframe: Timeframe;
  wasSorted: boolean;
}

export interface ParsedTickDataset {
  valid: boolean;
  ticks: TickRecord[];
  summary?: TickDatasetSummary;
  errors: string[];
  warnings: string[];
}

export interface DrawdownEpisode {
  rank: number;
  peakTime: number;
  troughTime: number;
  recoveryTime: number | null;
  peakEquity: number;
  troughEquity: number;
  depthPct: number;
  barsToTrough: number;
  barsToRecovery: number | null;
  recovered: boolean;
}

export interface TickBacktestReport {
  backtest: BacktestResult;
  monteCarlo: MonteCarloResult;
  strategy: ParsedYamlStrategy;
  candles: Candle[];
  drawdownEpisodes: DrawdownEpisode[];
  extendedMetrics: {
    ulcerIndex: number;
    recoveryFactor: number;
    payoffRatio: number;
    totalFeesPaid: number;
    totalSlippagePaid: number;
    longestDrawdownBars: number;
    avgTradeDurationMinutes: number;
    winningTrades: number;
    losingTrades: number;
  };
  inputTickCount: number;
  aggregatedBarCount: number;
  executionMs: number;
}

export const TIMEFRAME_MS: Record<Timeframe, number> = {
  '1m': 60_000,
  '5m': 300_000,
  '15m': 900_000,
  '1h': 3_600_000,
  '4h': 14_400_000,
  '1d': 86_400_000,
};

export function normalizeTickTimestamp(raw: unknown): number | null {
  if (raw === null || raw === undefined || raw === '') return null;

  if (typeof raw === 'number' && Number.isFinite(raw)) {
    return scaleNumericTimestamp(raw);
  }

  const str = String(raw).trim();
  if (!str) return null;

  // Pure numeric string (seconds, ms, us, ns)
  if (/^\d+(?:\.\d+)?$/.test(str)) {
    const num = Number(str);
    if (Number.isFinite(num)) return scaleNumericTimestamp(num);
  }

  // ISO-8601 or common exchange date strings (e.g. "2026-01-10 14:22:05.120")
  const normalizedStr = /^\d{4}-\d{2}-\d{2}\s+\d{2}:\d{2}/.test(str)
    ? str.replace(/\s+/, 'T') + (/[zZ]|[+-]\d{2}:?\d{2}$/.test(str) ? '' : 'Z')
    : str;
  const parsed = Date.parse(normalizedStr);
  if (Number.isFinite(parsed) && parsed > 0) {
    return parsed;
  }
  return null;
}

function scaleNumericTimestamp(val: number): number | null {
  if (!Number.isFinite(val) || val <= 0) return null;
  if (val > 1e16) return Math.floor(val / 1e6); // nanoseconds -> ms
  if (val > 1e13) return Math.floor(val / 1e3); // microseconds -> ms
  if (val > 1e11) return Math.floor(val); // milliseconds
  if (val > 1e8) return Math.floor(val * 1000); // seconds -> ms
  return null;
}

function pickRecommendedTimeframe(startTime: number, endTime: number): Timeframe {
  const spanMs = Math.max(60_000, endTime - startTime);
  const candidates: Timeframe[] = ['1m', '5m', '15m', '1h', '4h', '1d'];
  // Target roughly 80 to 360 bars for rich causal indicator warmup + trade resolution
  for (const tf of candidates) {
    const estBars = spanMs / TIMEFRAME_MS[tf];
    if (estBars >= 55 && estBars <= 420) {
      return tf;
    }
  }
  if (spanMs / TIMEFRAME_MS['1m'] < 55) return '1m';
  return '1d';
}

function parseJsonTickObject(item: unknown): TickRecord | null {
  if (!item || typeof item !== 'object' || Array.isArray(item)) return null;
  const obj = item as Record<string, unknown>;

  const rawTime =
    obj.timestamp ??
    obj.time ??
    obj.ts ??
    obj.t ??
    obj.date ??
    obj.datetime ??
    obj.created_at;
  const time = normalizeTickTimestamp(rawTime);
  if (time === null) return null;

  const rawBid = Number(obj.bid ?? obj.b ?? NaN);
  const rawAsk = Number(obj.ask ?? obj.a ?? NaN);
  const hasBid = Number.isFinite(rawBid) && rawBid > 0;
  const hasAsk = Number.isFinite(rawAsk) && rawAsk > 0;

  let price = Number(obj.price ?? obj.last ?? obj.close ?? obj.px ?? obj.p ?? obj.mid ?? NaN);
  if ((!Number.isFinite(price) || price <= 0) && hasBid && hasAsk) {
    price = (rawBid + rawAsk) / 2;
  }
  if (!Number.isFinite(price) || price <= 0) return null;

  const rawVol = Number(obj.volume ?? obj.vol ?? obj.qty ?? obj.size ?? obj.amount ?? obj.v ?? 1);
  const volume = Number.isFinite(rawVol) && rawVol >= 0 ? rawVol : 1;

  const rec: TickRecord = { time, price, volume };
  if (hasBid) rec.bid = rawBid;
  if (hasAsk) rec.ask = rawAsk;
  return rec;
}

function splitDelimitedLine(line: string, delimiter: string): string[] {
  const cells: string[] = [];
  let current = '';
  let inQuotes = false;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (ch === '"') {
      inQuotes = !inQuotes;
    } else if (ch === delimiter && !inQuotes) {
      cells.push(current.trim());
      current = '';
    } else {
      current += ch;
    }
  }
  cells.push(current.trim());
  return cells;
}

export function parseHistoricalTickText(
  rawText: string,
  filename = 'uploaded_ticks.csv'
): ParsedTickDataset {
  const errors: string[] = [];
  const warnings: string[] = [];

  if (!rawText || !rawText.trim()) {
    return { valid: false, ticks: [], errors: ['Uploaded tick file is empty.'], warnings };
  }

  const byteLen = new TextEncoder().encode(rawText).length;
  if (byteLen > MAX_TICK_FILE_BYTES) {
    return {
      valid: false,
      ticks: [],
      errors: [`File exceeds maximum allowed size (${(MAX_TICK_FILE_BYTES / (1024 * 1024)).toFixed(0)} MB).`],
      warnings,
    };
  }

  const trimmed = rawText.trim();
  const safeFilename = filename.replace(/[^\w.\-\s]/g, '_').slice(0, 80) || 'ticks.csv';

  let format: TickDatasetSummary['format'] = 'CSV';
  const ticks: TickRecord[] = [];
  let skippedRows = 0;

  // 1. JSON array or wrapper object `{ ticks: [...] }` / `{ data: [...] }`
  if (trimmed.startsWith('[') || (trimmed.startsWith('{') && !trimmed.includes('\n{'))) {
    try {
      const parsed = JSON.parse(trimmed) as unknown;
      const arr = Array.isArray(parsed)
        ? parsed
        : parsed && typeof parsed === 'object'
        ? ((parsed as Record<string, unknown>).ticks ??
            (parsed as Record<string, unknown>).data ??
            (parsed as Record<string, unknown>).rows)
        : null;
      if (!Array.isArray(arr)) {
        return {
          valid: false,
          ticks: [],
          errors: ['JSON tick file must be an array of tick objects or contain a "ticks"/"data" array.'],
          warnings,
        };
      }
      format = 'JSON';
      const limit = Math.min(arr.length, MAX_PARSED_TICKS);
      if (arr.length > MAX_PARSED_TICKS) {
        warnings.push(`Dataset truncated to the first ${MAX_PARSED_TICKS.toLocaleString()} ticks.`);
      }
      for (let i = 0; i < limit; i++) {
        const rec = parseJsonTickObject(arr[i]);
        if (rec) ticks.push(rec);
        else skippedRows++;
      }
    } catch (err) {
      return {
        valid: false,
        ticks: [],
        errors: [`Invalid JSON tick data: ${err instanceof Error ? err.message : 'parse error'}`],
        warnings,
      };
    }
  } else if (trimmed.startsWith('{') && trimmed.includes('\n{')) {
    // 2. NDJSON / JSONL
    format = 'NDJSON';
    const lines = trimmed.split(/\r?\n/);
    for (let i = 0; i < lines.length && ticks.length < MAX_PARSED_TICKS; i++) {
      const ln = lines[i].trim();
      if (!ln) continue;
      try {
        const rec = parseJsonTickObject(JSON.parse(ln));
        if (rec) ticks.push(rec);
        else skippedRows++;
      } catch {
        skippedRows++;
      }
    }
  } else {
    // 3. CSV / TSV
    const lines = trimmed.split(/\r?\n/).filter((l) => l.trim().length > 0);
    if (lines.length === 0) {
      return { valid: false, ticks: [], errors: ['No rows detected in tick file.'], warnings };
    }

    const firstLine = lines[0];
    const tabCount = (firstLine.match(/\t/g) ?? []).length;
    const semiCount = (firstLine.match(/;/g) ?? []).length;
    const commaCount = (firstLine.match(/,/g) ?? []).length;
    const delimiter =
      tabCount > commaCount && tabCount >= semiCount
        ? '\t'
        : semiCount > commaCount
        ? ';'
        : ',';
    format = delimiter === '\t' ? 'TSV' : 'CSV';

    const firstCells = splitDelimitedLine(firstLine, delimiter);
    const lowerHeaders = firstCells.map((h) => h.toLowerCase().replace(/[^a-z0-9_]/g, ''));

    const hasHeader = lowerHeaders.some((h) =>
      [
        'timestamp',
        'time',
        'ts',
        'date',
        'datetime',
        'price',
        'last',
        'close',
        'px',
        'bid',
        'ask',
        'volume',
        'vol',
        'qty',
        'size',
      ].includes(h)
    );

    let timeIdx = 0;
    let priceIdx = 1;
    let volIdx = 2;
    let bidIdx = -1;
    let askIdx = -1;
    let startRow = 0;

    if (hasHeader) {
      startRow = 1;
      timeIdx = lowerHeaders.findIndex((h) =>
        ['timestamp', 'time', 'ts', 't', 'date', 'datetime', 'created_at', 'event_time'].includes(h)
      );
      priceIdx = lowerHeaders.findIndex((h) =>
        ['price', 'last', 'close', 'px', 'p', 'trade_price', 'mid'].includes(h)
      );
      volIdx = lowerHeaders.findIndex((h) =>
        ['volume', 'vol', 'qty', 'quantity', 'size', 'amount', 'v', 'trade_size'].includes(h)
      );
      bidIdx = lowerHeaders.findIndex((h) => ['bid', 'bid_price', 'b', 'best_bid'].includes(h));
      askIdx = lowerHeaders.findIndex((h) => ['ask', 'ask_price', 'a', 'best_ask'].includes(h));

      if (timeIdx === -1) {
        return {
          valid: false,
          ticks: [],
          errors: [
            'CSV header is missing a timestamp column (expected one of: timestamp, time, ts, date, datetime).',
          ],
          warnings,
        };
      }
      if (priceIdx === -1 && (bidIdx === -1 || askIdx === -1)) {
        return {
          valid: false,
          ticks: [],
          errors: [
            'CSV header must include a price column (price, last, close, px) or both bid and ask columns.',
          ],
          warnings,
        };
      }
    }

    for (let i = startRow; i < lines.length; i++) {
      if (ticks.length >= MAX_PARSED_TICKS) {
        warnings.push(`Dataset truncated to the first ${MAX_PARSED_TICKS.toLocaleString()} ticks.`);
        break;
      }
      const cells = splitDelimitedLine(lines[i], delimiter);
      const time = normalizeTickTimestamp(cells[timeIdx]);
      if (time === null) {
        skippedRows++;
        continue;
      }

      const rawBid = bidIdx >= 0 ? Number(cells[bidIdx]) : NaN;
      const rawAsk = askIdx >= 0 ? Number(cells[askIdx]) : NaN;
      const hasBid = Number.isFinite(rawBid) && rawBid > 0;
      const hasAsk = Number.isFinite(rawAsk) && rawAsk > 0;

      let price = priceIdx >= 0 ? Number(cells[priceIdx]) : NaN;
      if ((!Number.isFinite(price) || price <= 0) && hasBid && hasAsk) {
        price = (rawBid + rawAsk) / 2;
      }
      if (!Number.isFinite(price) || price <= 0) {
        skippedRows++;
        continue;
      }

      const rawVol = volIdx >= 0 && cells[volIdx] !== undefined ? Number(cells[volIdx]) : 1;
      const volume = Number.isFinite(rawVol) && rawVol >= 0 ? rawVol : 1;

      const rec: TickRecord = { time, price, volume };
      if (hasBid) rec.bid = rawBid;
      if (hasAsk) rec.ask = rawAsk;
      ticks.push(rec);
    }
  }

  if (ticks.length < 35) {
    return {
      valid: false,
      ticks: [],
      errors: [
        `Only ${ticks.length} valid ticks found (${skippedRows} malformed rows skipped). Provide at least 35 valid ticks spanning multiple bars.`,
      ],
      warnings,
    };
  }

  // Verify chronological ordering; sort if out-of-order
  let outOfOrder = false;
  for (let i = 1; i < ticks.length; i++) {
    if (ticks[i].time < ticks[i - 1].time) {
      outOfOrder = true;
      break;
    }
  }
  if (outOfOrder) {
    ticks.sort((a, b) => a.time - b.time);
    warnings.push('Out-of-order ticks were automatically sorted chronologically.');
  }

  let minPrice = Infinity;
  let maxPrice = -Infinity;
  let totalVolume = 0;
  let spreadSumBps = 0;
  let spreadCount = 0;

  for (const t of ticks) {
    if (t.price < minPrice) minPrice = t.price;
    if (t.price > maxPrice) maxPrice = t.price;
    totalVolume += t.volume;
    if (t.bid && t.ask && t.ask >= t.bid && t.price > 0) {
      spreadSumBps += ((t.ask - t.bid) / t.price) * 10_000;
      spreadCount++;
    }
  }

  const startTime = ticks[0].time;
  const endTime = ticks[ticks.length - 1].time;
  const spanMs = Math.max(60_000, endTime - startTime);
  const durationHours = spanMs / 3_600_000;
  const avgTicksPerMinute = ticks.length / (spanMs / 60_000);

  if (skippedRows > 0) {
    warnings.push(`${skippedRows} malformed or non-numeric rows were skipped during parsing.`);
  }

  return {
    valid: true,
    ticks,
    summary: {
      filename: safeFilename,
      format,
      tickCount: ticks.length,
      skippedRows,
      startTime,
      endTime,
      durationHours,
      minPrice,
      maxPrice,
      firstPrice: ticks[0].price,
      lastPrice: ticks[ticks.length - 1].price,
      totalVolume,
      avgSpreadBps: spreadCount > 0 ? spreadSumBps / spreadCount : null,
      avgTicksPerMinute,
      recommendedTimeframe: pickRecommendedTimeframe(startTime, endTime),
      wasSorted: outOfOrder,
    },
    errors,
    warnings,
  };
}

/**
 * Aggregates chronological historical ticks into OHLCV candles for a given bar interval.
 */
export function aggregateTicksToCandles(ticks: TickRecord[], timeframe: Timeframe): Candle[] {
  if (ticks.length === 0) return [];
  const bucketMs = TIMEFRAME_MS[timeframe];
  const candles: Candle[] = [];

  let currentBucket = Math.floor(ticks[0].time / bucketMs) * bucketMs;
  let open = ticks[0].price;
  let high = ticks[0].price;
  let low = ticks[0].price;
  let close = ticks[0].price;
  let volume = ticks[0].volume;
  let tradeCount = 1;

  for (let i = 1; i < ticks.length; i++) {
    const t = ticks[i];
    const bucket = Math.floor(t.time / bucketMs) * bucketMs;
    if (bucket === currentBucket) {
      if (t.price > high) high = t.price;
      if (t.price < low) low = t.price;
      close = t.price;
      volume += t.volume;
      tradeCount++;
    } else {
      candles.push({
        time: currentBucket,
        open,
        high,
        low,
        close,
        volume,
        trades: tradeCount,
      });
      currentBucket = bucket;
      open = t.price;
      high = t.price;
      low = t.price;
      close = t.price;
      volume = t.volume;
      tradeCount = 1;
    }
  }

  candles.push({
    time: currentBucket,
    open,
    high,
    low,
    close,
    volume,
    trades: tradeCount,
  });

  return candles;
}

/**
 * Extracts all distinct underwater drawdown episodes from an equity curve,
 * sorted by deepest percentage peak-to-trough decline first.
 */
export function extractDrawdownEpisodes(
  equityCurve: BacktestResult['equityCurve']
): DrawdownEpisode[] {
  if (equityCurve.length === 0) return [];

  const episodes: Omit<DrawdownEpisode, 'rank'>[] = [];
  let peakIdx = 0;
  let peakEquity = equityCurve[0].equity;
  let inDrawdown = false;
  let troughIdx = 0;
  let troughEquity = equityCurve[0].equity;
  let maxDepth = 0;

  for (let i = 1; i < equityCurve.length; i++) {
    const pt = equityCurve[i];
    if (pt.equity >= peakEquity) {
      if (inDrawdown && maxDepth > 0.01) {
        episodes.push({
          peakTime: equityCurve[peakIdx].time,
          troughTime: equityCurve[troughIdx].time,
          recoveryTime: pt.time,
          peakEquity,
          troughEquity,
          depthPct: maxDepth,
          barsToTrough: troughIdx - peakIdx,
          barsToRecovery: i - peakIdx,
          recovered: true,
        });
      }
      peakIdx = i;
      peakEquity = pt.equity;
      troughIdx = i;
      troughEquity = pt.equity;
      maxDepth = 0;
      inDrawdown = false;
    } else {
      const depth = peakEquity > 0 ? ((peakEquity - pt.equity) / peakEquity) * 100 : 0;
      if (!inDrawdown) {
        inDrawdown = true;
        troughIdx = i;
        troughEquity = pt.equity;
        maxDepth = depth;
      } else if (depth > maxDepth) {
        troughIdx = i;
        troughEquity = pt.equity;
        maxDepth = depth;
      }
    }
  }

  // Capture ongoing unrecovered drawdown at end of dataset
  if (inDrawdown && maxDepth > 0.01) {
    episodes.push({
      peakTime: equityCurve[peakIdx].time,
      troughTime: equityCurve[troughIdx].time,
      recoveryTime: null,
      peakEquity,
      troughEquity,
      depthPct: maxDepth,
      barsToTrough: troughIdx - peakIdx,
      barsToRecovery: null,
      recovered: false,
    });
  }

  return episodes
    .sort((a, b) => b.depthPct - a.depthPct)
    .map((ep, idx) => ({ ...ep, rank: idx + 1 }));
}

export interface RunTickBacktestParams {
  ticks: TickRecord[];
  yamlSource: string;
  symbolLabel: string;
  timeframe: Timeframe;
  initialCapital: number;
  feeBps: number;
  slippageBps: number;
}

/**
 * Runs a strictly causal, zero-eval YAML strategy backtest on user-uploaded historical ticks.
 */
export function runTickBacktest(params: RunTickBacktestParams): {
  ok: boolean;
  report?: TickBacktestReport;
  errors: string[];
} {
  const t0 = typeof performance !== 'undefined' ? performance.now() : Date.now();

  if (!params.ticks || params.ticks.length < 35) {
    return {
      ok: false,
      errors: ['Upload historical tick data with at least 35 valid ticks before running a backtest.'],
    };
  }

  const parsedYaml = parseAndValidateYamlStrategy(params.yamlSource);
  if (!parsedYaml.valid || !parsedYaml.strategy) {
    return {
      ok: false,
      errors: parsedYaml.errors.length > 0 ? parsedYaml.errors : ['Invalid YAML strategy configuration.'],
    };
  }

  const candles = aggregateTicksToCandles(params.ticks, params.timeframe);
  if (candles.length < 35) {
    return {
      ok: false,
      errors: [
        `Aggregating ${params.ticks.length.toLocaleString()} ticks at "${params.timeframe}" produced only ${candles.length} bars (minimum 35 bars required for causal indicator warmup). Try a shorter aggregation interval such as 1m or 5m.`,
      ],
    };
  }

  const initialCapital = Number.isFinite(params.initialCapital)
    ? Math.max(1_000, Math.min(100_000_000, params.initialCapital))
    : 100_000;
  const feeBps = Number.isFinite(params.feeBps) ? Math.max(0, Math.min(100, params.feeBps)) : 4;
  const slippageBps = Number.isFinite(params.slippageBps)
    ? Math.max(0, Math.min(100, params.slippageBps))
    : 3;

  const backtest = backtestYamlStrategy({
    strategy: parsedYaml.strategy,
    symbol: params.symbolLabel.trim().toUpperCase().slice(0, 24) || 'TICK_UPLOAD',
    timeframe: params.timeframe,
    candles,
    provider: 'HYPERLIQUID',
    initialCapital,
    feeBps,
    slippageBps,
  });

  backtest.assumptions.executionModel = `Uploaded tick-to-${params.timeframe} OHLCV causal YAML engine (${params.ticks.length.toLocaleString()} ticks -> ${candles.length} bars); next-bar open fills; 1x max unlevered cash cap.`;

  const monteCarlo = runBlockBootstrapMonteCarlo(backtest, 300, 5);
  const drawdownEpisodes = extractDrawdownEpisodes(backtest.equityCurve);

  // Extended risk & execution telemetry
  const ulcerSqSum = backtest.equityCurve.reduce((s, p) => s + p.drawdownPct * p.drawdownPct, 0);
  const ulcerIndex =
    backtest.equityCurve.length > 0 ? Math.sqrt(ulcerSqSum / backtest.equityCurve.length) : 0;

  const recoveryFactor =
    backtest.metrics.maxDrawdownPct > 0
      ? backtest.metrics.totalReturnPct / backtest.metrics.maxDrawdownPct
      : backtest.metrics.totalReturnPct > 0
      ? 9.99
      : 0;

  const payoffRatio =
    backtest.metrics.avgLoss < 0
      ? Math.abs(backtest.metrics.avgWin / backtest.metrics.avgLoss)
      : backtest.metrics.avgWin > 0
      ? 9.99
      : 0;

  const totalFeesPaid = backtest.trades.reduce((s, tr) => s + tr.fees, 0);
  const totalSlippagePaid = backtest.trades.reduce((s, tr) => s + tr.slippageCost, 0);
  const winningTrades = backtest.trades.filter((tr) => tr.netPnl > 0).length;
  const losingTrades = backtest.trades.length - winningTrades;

  let longestDrawdownBars = 0;
  let currentDdRun = 0;
  for (const pt of backtest.equityCurve) {
    if (pt.drawdownPct > 0.01) {
      currentDdRun++;
      if (currentDdRun > longestDrawdownBars) longestDrawdownBars = currentDdRun;
    } else {
      currentDdRun = 0;
    }
  }

  const avgTradeDurationMinutes =
    backtest.trades.length > 0
      ? backtest.trades.reduce((s, tr) => s + Math.max(0, tr.exitTime - tr.entryTime), 0) /
        backtest.trades.length /
        60_000
      : 0;

  const t1 = typeof performance !== 'undefined' ? performance.now() : Date.now();

  return {
    ok: true,
    report: {
      backtest,
      monteCarlo,
      strategy: parsedYaml.strategy,
      candles,
      drawdownEpisodes,
      extendedMetrics: {
        ulcerIndex,
        recoveryFactor,
        payoffRatio,
        totalFeesPaid,
        totalSlippagePaid,
        longestDrawdownBars,
        avgTradeDurationMinutes,
        winningTrades,
        losingTrades,
      },
      inputTickCount: params.ticks.length,
      aggregatedBarCount: candles.length,
      executionMs: Math.max(1, Math.round(t1 - t0)),
    },
    errors: [],
  };
}

/**
 * Generates a deterministic multi-regime sample historical tick CSV dataset
 * (trend rally, pullback, volatility squeeze, mean-reversion flush, and breakout)
 * so users can immediately inspect the expected tick schema or test YAML strategies.
 */
export function generateSampleTickCsv(
  symbol = 'BTC/USD',
  basePrice = 84_500,
  barCount = 220,
  ticksPerBar = 10
): { filename: string; csv: string; tickCount: number } {
  const safeSym = symbol.replace(/[^a-zA-Z0-9]/g, '_').toLowerCase();
  const filename = `${safeSym}_historical_ticks_sample.csv`;

  // Deterministic PRNG (Mulberry32) so sample results are 100% reproducible
  let seed = 0x51a7c391;
  const rand = () => {
    seed |= 0;
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };

  const rows: string[] = ['timestamp,price,volume,bid,ask'];
  const barStepMs = 15 * 60_000; // 15m bars -> 220 bars = ~55 hours of tick tape
  const startMs = Date.UTC(2026, 2, 10, 0, 0, 0);
  let price = basePrice;

  for (let b = 0; b < barCount; b++) {
    // Realistic multi-swing regimes: base build -> rally 1 -> pullback -> rally 2 -> distribution -> flush -> recovery rally
    let drift = 0;
    let volScale = 0.0012;
    if (b < 24) {
      drift = 0.0004;
      volScale = 0.0010;
    } else if (b < 62) {
      drift = 0.0022;
      volScale = 0.0013;
    } else if (b < 84) {
      drift = -0.0019;
      volScale = 0.0018;
    } else if (b < 126) {
      drift = 0.0024;
      volScale = 0.0014;
    } else if (b < 152) {
      drift = -0.0025;
      volScale = 0.0021;
    } else if (b < 194) {
      drift = 0.0026;
      volScale = 0.0015;
    } else {
      drift = -0.0012;
      volScale = 0.0016;
    }

    for (let k = 0; k < ticksPerBar; k++) {
      const tickTime = startMs + b * barStepMs + Math.floor((k * barStepMs) / ticksPerBar) + 2000;
      const shock = (rand() - 0.5) * 2 * volScale + drift / ticksPerBar;
      price = Math.max(basePrice * 0.65, price * (1 + shock));
      const spread = price * (0.0001 + rand() * 0.00014);
      const bid = price - spread / 2;
      const ask = price + spread / 2;
      const vol = Number(
        (0.25 + rand() * 2.2 + (drift > 0.001 ? 1.4 : 0) + (Math.abs(shock) > volScale * 0.7 ? 2.0 : 0)).toFixed(4)
      );
      rows.push(
        `${new Date(tickTime).toISOString()},${price.toFixed(2)},${vol},${bid.toFixed(2)},${ask.toFixed(2)}`
      );
    }
  }

  return {
    filename,
    csv: rows.join('\n'),
    tickCount: barCount * ticksPerBar,
  };
}

/**
 * Converts live exchange OHLCV candles currently loaded in QUANT//OS into
 * an intra-bar tick CSV sequence (Open -> Low/High -> High/Low -> Close) so
 * users can benchmark YAML strategies directly on their current market feed.
 */
export function candlesToTickCsv(
  candles: Candle[],
  symbol: string,
  timeframe: Timeframe
): { filename: string; csv: string; tickCount: number } {
  const safeSym = symbol.replace(/[^a-zA-Z0-9]/g, '_').toLowerCase();
  const filename = `${safeSym}_${timeframe}_live_ticks.csv`;
  const rows: string[] = ['timestamp,price,volume,bid,ask'];
  const stepMs = TIMEFRAME_MS[timeframe];

  for (const c of candles) {
    const bullish = c.close >= c.open;
    const seq = bullish
      ? [c.open, c.low, c.high, c.close]
      : [c.open, c.high, c.low, c.close];
    const quarterVol = Math.max(0.0001, c.volume / 4);
    for (let i = 0; i < 4; i++) {
      const ts = c.time + Math.floor((i * stepMs) / 4);
      const px = seq[i];
      const halfSpread = px * 0.0001;
      rows.push(
        `${new Date(ts).toISOString()},${px.toFixed(4)},${quarterVol.toFixed(4)},${(px - halfSpread).toFixed(4)},${(px + halfSpread).toFixed(4)}`
      );
    }
  }

  return {
    filename,
    csv: rows.join('\n'),
    tickCount: candles.length * 4,
  };
}

/**
 * Neutralizes spreadsheet formula injection (CSV/Excel cells starting with =, +, -, @)
 * and safely escapes CSV fields.
 */
function safeCsvCell(val: string | number): string {
  const str = String(val);
  const neutralized = /^[=+\-@\t\r]/.test(str) && typeof val === 'string' ? `'${str}` : str;
  if (/[",\n\r]/.test(neutralized)) {
    return `"${neutralized.replace(/"/g, '""')}"`;
  }
  return neutralized;
}

export function exportTradesToCsv(trades: BacktestTrade[]): string {
  const header = [
    'trade_id',
    'side',
    'entry_utc',
    'exit_utc',
    'entry_price',
    'exit_price',
    'qty',
    'gross_pnl',
    'fees',
    'slippage_cost',
    'net_pnl',
    'return_pct',
    'exit_reason',
  ].join(',');

  const lines = trades.map((t) =>
    [
      safeCsvCell(t.id),
      safeCsvCell(t.side),
      safeCsvCell(new Date(t.entryTime).toISOString()),
      safeCsvCell(new Date(t.exitTime).toISOString()),
      t.entryPrice.toFixed(4),
      t.exitPrice.toFixed(4),
      t.qty.toFixed(6),
      t.grossPnl.toFixed(2),
      t.fees.toFixed(2),
      t.slippageCost.toFixed(2),
      t.netPnl.toFixed(2),
      t.returnPct.toFixed(3),
      safeCsvCell(t.exitReason),
    ].join(',')
  );

  return [header, ...lines].join('\n');
}
