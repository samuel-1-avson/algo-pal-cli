import type { Candle, MarketQuote, Timeframe } from '@/lib/types';

export const UNICODE_BLOCKS = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'] as const;
export const STRICT_ASCII_BLOCKS = ['.', '_', '-', '=', '+', '*', '#'] as const;

export interface AsciiPriceColumn {
  index: number;
  time: number;
  open: number;
  high: number;
  low: number;
  close: number;
  volume: number;
  isUp: boolean;
  barDeltaPct: number;
  fromStartPct: number;
  normalized: number;
  sparkChar: string;
  volumeChar: string;
  /** Top-to-bottom block glyph for each row of the multi-row histogram (length === rows). */
  rowChars: string[];
}

export interface AsciiPriceVisualizerModel {
  symbol: string;
  timeframe: Timeframe;
  rows: number;
  columns: AsciiPriceColumn[];
  sparkline: string;
  volumeLine: string;
  minPrice: number;
  maxPrice: number;
  midPrice: number;
  meanPrice: number;
  startPrice: number;
  endPrice: number;
  windowChangePct: number;
  rangePct: number;
  yAxisLabels: string[];
  copyableAscii: string;
}

export function formatTerminalPrice(price: number | null | undefined): string {
  if (price === null || price === undefined || !Number.isFinite(price)) return '--';
  const abs = Math.abs(price);
  if (abs >= 1000) {
    return price.toLocaleString('en-US', { minimumFractionDigits: 1, maximumFractionDigits: 2 });
  }
  if (abs >= 1) return price.toFixed(4);
  return price.toFixed(5);
}

/**
 * Maps a normalized value in [0, 1] to a single block character (▁..█ or strict ASCII).
 */
export function valueToBlockChar(normalized: number, strictAscii = false): string {
  const ramp = strictAscii ? STRICT_ASCII_BLOCKS : UNICODE_BLOCKS;
  const clamped = Number.isFinite(normalized) ? Math.max(0, Math.min(1, normalized)) : 0.5;
  const idx = Math.min(ramp.length - 1, Math.max(0, Math.round(clamped * (ramp.length - 1))));
  return ramp[idx];
}

/**
 * Immutably folds the latest live quote price into the trailing candle so
 * WebSocket price ticks reflect instantaneously on the rightmost block column.
 */
export function mergeLiveQuoteIntoCandles(
  candles: Candle[],
  quote: MarketQuote | null
): Candle[] {
  if (candles.length === 0) return [];
  if (!quote || quote.price === null || !Number.isFinite(quote.price) || quote.price <= 0) {
    return candles;
  }
  const last = candles[candles.length - 1];
  if (last.close === quote.price) return candles;
  const updatedLast: Candle = {
    ...last,
    close: quote.price,
    high: Math.max(last.high, quote.price),
    low: Math.min(last.low, quote.price),
  };
  return [...candles.slice(0, -1), updatedLast];
}

/**
 * Renders a column's height across `rows` vertical terminal rows (top index 0 -> bottom index rows-1)
 * using full blocks (█) underneath the crest and a fractional block (▁..█) at the crest cell.
 */
export function buildColumnBlockStack(
  normalized: number,
  rows: number,
  strictAscii = false
): string[] {
  const safeRows = Math.max(1, Math.min(12, Math.round(rows)));
  const ramp = strictAscii ? STRICT_ASCII_BLOCKS : UNICODE_BLOCKS;
  const fullBlock = ramp[ramp.length - 1];
  const clamped = Number.isFinite(normalized) ? Math.max(0, Math.min(1, normalized)) : 0.5;

  // Guarantee at least a bottom baseline sliver (▁ / .) so minimum bars remain visible
  const minUnits = 1 / ramp.length;
  const scaledUnits = Math.max(minUnits, clamped * safeRows);

  const cells: string[] = new Array(safeRows).fill(' ');
  for (let rowFromBottom = 0; rowFromBottom < safeRows; rowFromBottom++) {
    const rowTopIndex = safeRows - 1 - rowFromBottom;
    const fillInRow = scaledUnits - rowFromBottom;
    if (fillInRow >= 1) {
      cells[rowTopIndex] = fullBlock;
    } else if (fillInRow > 0) {
      const idx = Math.min(
        ramp.length - 1,
        Math.max(0, Math.floor(fillInRow * ramp.length))
      );
      cells[rowTopIndex] = ramp[idx];
    } else {
      cells[rowTopIndex] = ' ';
    }
  }
  return cells;
}

export interface BuildVisualizerOptions {
  symbol: string;
  timeframe: Timeframe;
  candles: Candle[];
  quote?: MarketQuote | null;
  windowBars?: number;
  rows?: number;
  strictAscii?: boolean;
}

/**
 * Computes the complete deterministic model for AsciiDataVisualizer:
 * multi-row fractional block price history, aligned volume block strip,
 * per-column inspection telemetry, Y-axis price labels, and copyable ASCII block.
 */
export function buildAsciiPriceVisualizerModel(
  opts: BuildVisualizerOptions
): AsciiPriceVisualizerModel | null {
  const windowBars = Math.max(8, Math.min(120, Math.round(opts.windowBars ?? 48)));
  const rows = Math.max(2, Math.min(8, Math.round(opts.rows ?? 5)));
  const strictAscii = Boolean(opts.strictAscii);

  const merged = mergeLiveQuoteIntoCandles(opts.candles, opts.quote ?? null);
  const sliced = merged.slice(-windowBars);
  if (sliced.length === 0) return null;

  const closes = sliced.map((c) => c.close);
  const volumes = sliced.map((c) => Math.max(0, c.volume));

  const minPrice = Math.min(...closes);
  const maxPrice = Math.max(...closes);
  const span = maxPrice - minPrice;
  const midPrice = (minPrice + maxPrice) / 2;
  const meanPrice = closes.reduce((acc, v) => acc + v, 0) / closes.length;
  const startPrice = closes[0];
  const endPrice = closes[closes.length - 1];
  const windowChangePct = startPrice > 0 ? ((endPrice - startPrice) / startPrice) * 100 : 0;
  const rangePct = minPrice > 0 ? ((maxPrice - minPrice) / minPrice) * 100 : 0;

  const maxVol = Math.max(1e-9, ...volumes);

  const columns: AsciiPriceColumn[] = sliced.map((candle, i) => {
    const prevClose = i > 0 ? sliced[i - 1].close : candle.open;
    const normalized = span === 0 ? 0.5 : (candle.close - minPrice) / span;
    const volNorm = candle.volume > 0 ? Math.min(1, candle.volume / maxVol) : 0;
    const barDeltaPct = prevClose > 0 ? ((candle.close - prevClose) / prevClose) * 100 : 0;
    const fromStartPct = startPrice > 0 ? ((candle.close - startPrice) / startPrice) * 100 : 0;

    return {
      index: i,
      time: candle.time,
      open: candle.open,
      high: candle.high,
      low: candle.low,
      close: candle.close,
      volume: candle.volume,
      isUp: candle.close >= prevClose,
      barDeltaPct,
      fromStartPct,
      normalized,
      sparkChar: valueToBlockChar(normalized, strictAscii),
      volumeChar: valueToBlockChar(volNorm, strictAscii),
      rowChars: buildColumnBlockStack(normalized, rows, strictAscii),
    };
  });

  const sparkline = columns.map((c) => c.sparkChar).join('');
  const volumeLine = columns.map((c) => c.volumeChar).join('');

  const yAxisLabels: string[] = [];
  for (let r = 0; r < rows; r++) {
    const frac = rows === 1 ? 0.5 : 1 - r / (rows - 1);
    const val = minPrice + frac * span;
    yAxisLabels.push(formatTerminalPrice(val));
  }

  // Build uniform-width plain-text ASCII export snapshot
  const labelWidth = Math.max(9, ...yAxisLabels.map((l) => l.length));
  const chartWidth = columns.length;
  const innerWidth = Math.max(chartWidth + labelWidth + 3, 52);
  const padRight = (s: string, w: number) => (s.length >= w ? s.slice(0, w) : s + ' '.repeat(w - s.length));
  const border = `+${'-'.repeat(innerWidth + 2)}+`;
  const chgText = `${windowChangePct >= 0 ? '+' : ''}${windowChangePct.toFixed(2)}%`;
  const headerText = `${opts.symbol} (${opts.timeframe}) | LAST ${formatTerminalPrice(endPrice)} | ${chgText} | ${columns.length}B`;

  const chartLines = yAxisLabels.map((label, rowIdx) => {
    const rowGlyphs = columns.map((c) => c.rowChars[rowIdx]).join('');
    const content = `${label.padStart(labelWidth)} | ${rowGlyphs}`;
    return `| ${padRight(content, innerWidth)} |`;
  });

  const volContent = `${'VOL'.padStart(labelWidth)} | ${volumeLine}`;
  const footerText = `HI ${formatTerminalPrice(maxPrice)}  LO ${formatTerminalPrice(minPrice)}  MEAN ${formatTerminalPrice(meanPrice)}  RNG ${rangePct.toFixed(2)}%`;

  const copyableAscii = [
    border,
    `| ${padRight(headerText, innerWidth)} |`,
    border,
    ...chartLines,
    `| ${padRight(volContent, innerWidth)} |`,
    border,
    `| ${padRight(footerText, innerWidth)} |`,
    border,
  ].join('\n');

  return {
    symbol: opts.symbol,
    timeframe: opts.timeframe,
    rows,
    columns,
    sparkline,
    volumeLine,
    minPrice,
    maxPrice,
    midPrice,
    meanPrice,
    startPrice,
    endPrice,
    windowChangePct,
    rangePct,
    yAxisLabels,
    copyableAscii,
  };
}
