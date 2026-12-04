import type { Candle, ChartMode, IndicatorSnapshot } from '../types';

export interface AsciiChartOverlays {
  ema20: boolean;
  ema50: boolean;
  vwap: boolean;
  bbands: boolean;
  srLevels: boolean;
  supertrend?: boolean;
  ichimoku?: boolean;
  keltner?: boolean;
}

export interface AsciiCell {
  ch: string;
  tone:
    | 'neutral'
    | 'up'
    | 'down'
    | 'ema20'
    | 'ema50'
    | 'vwap'
    | 'bb'
    | 'supertrend'
    | 'ichimoku'
    | 'keltner'
    | 'axis'
    | 'cursor'
    | 'entry';
}

export interface RenderedAsciiChart {
  rows: { priceLabel: string; cells: AsciiCell[] }[];
  volumeRow: AsciiCell[];
  timeAxis: string;
  visibleCandles: Candle[];
  minPrice: number;
  maxPrice: number;
  startIndex: number;
}

export function toHeikinAshi(candles: Candle[]): Candle[] {
  const out: Candle[] = [];
  for (let i = 0; i < candles.length; i++) {
    const c = candles[i];
    const haClose = (c.open + c.high + c.low + c.close) / 4;
    const haOpen = i === 0 ? (c.open + c.close) / 2 : (out[i - 1].open + out[i - 1].close) / 2;
    const haHigh = Math.max(c.high, haOpen, haClose);
    const haLow = Math.min(c.low, haOpen, haClose);
    out.push({ ...c, open: haOpen, high: haHigh, low: haLow, close: haClose });
  }
  return out;
}

export function formatChartPrice(value: number, precision: number): string {
  if (!Number.isFinite(value)) return '---';
  if (Math.abs(value) >= 1000) {
    return value.toFixed(Math.min(precision, 1));
  }
  return value.toFixed(Math.min(precision, 5));
}

function formatAxisTime(ts: number): string {
  const d = new Date(ts);
  const hh = String(d.getUTCHours()).padStart(2, '0');
  const mm = String(d.getUTCMinutes()).padStart(2, '0');
  const mo = String(d.getUTCMonth() + 1).padStart(2, '0');
  const da = String(d.getUTCDate()).padStart(2, '0');
  return `${mo}/${da} ${hh}:${mm}`;
}

export function renderAsciiMarketChart(params: {
  candles: Candle[];
  indicators: IndicatorSnapshot;
  mode: ChartMode;
  overlays: AsciiChartOverlays;
  strictAscii: boolean;
  widthCols: number;
  heightRows: number;
  panOffset: number; // 0 = latest candles at right edge
  precision: number;
  cursorCol?: number | null;
  entryPrice?: number | null;
}): RenderedAsciiChart {
  const {
    candles,
    indicators,
    mode,
    overlays,
    strictAscii,
    widthCols,
    heightRows,
    panOffset,
    precision,
    cursorCol,
    entryPrice,
  } = params;

  const cols = Math.max(20, Math.min(110, widthCols));
  const rows = Math.max(10, Math.min(26, heightRows));

  const sourceCandles = mode === 'HEIKIN_ASHI' ? toHeikinAshi(candles) : candles;
  const endIdx = Math.max(0, sourceCandles.length - Math.max(0, panOffset));
  const startIdx = Math.max(0, endIdx - cols);
  const visible = sourceCandles.slice(startIdx, endIdx);

  if (visible.length === 0) {
    return {
      rows: [],
      volumeRow: [],
      timeAxis: '',
      visibleCandles: [],
      minPrice: 0,
      maxPrice: 0,
      startIndex: 0,
    };
  }

  let minP = Infinity;
  let maxP = -Infinity;
  let maxVol = 0;

  for (let i = 0; i < visible.length; i++) {
    const c = visible[i];
    if (c.low < minP) minP = c.low;
    if (c.high > maxP) maxP = c.high;
    if (c.volume > maxVol) maxVol = c.volume;

    const absIdx = startIdx + i;
    if (overlays.bbands) {
      const up = indicators.bbUpper[absIdx];
      const lo = indicators.bbLower[absIdx];
      if (up !== null && up > maxP) maxP = up;
      if (lo !== null && lo < minP) minP = lo;
    }
    if (overlays.keltner) {
      const ku = indicators.keltnerUpper?.[absIdx] ?? null;
      const kl = indicators.keltnerLower?.[absIdx] ?? null;
      if (ku !== null && ku > maxP) maxP = ku;
      if (kl !== null && kl < minP) minP = kl;
    }
    if (overlays.supertrend) {
      const st = indicators.supertrend?.[absIdx] ?? null;
      if (st !== null) {
        if (st > maxP) maxP = st;
        if (st < minP) minP = st;
      }
    }
  }

  if (entryPrice && Number.isFinite(entryPrice) && entryPrice >= minP * 0.92 && entryPrice <= maxP * 1.08) {
    minP = Math.min(minP, entryPrice);
    maxP = Math.max(maxP, entryPrice);
  }

  const range = maxP - minP || Math.max(maxP * 0.01, 1e-6);
  minP -= range * 0.04;
  maxP += range * 0.04;
  const totalRange = maxP - minP;

  const priceToRow = (p: number): number => {
    const norm = (maxP - p) / totalRange;
    return Math.max(0, Math.min(rows - 1, Math.round(norm * (rows - 1))));
  };

  // Initialize blank grid
  const grid: AsciiCell[][] = Array.from({ length: rows }, () =>
    Array.from({ length: visible.length }, () => ({ ch: ' ', tone: 'neutral' as const }))
  );

  // Draw optional Support / Resistance horizontal reference lines
  if (overlays.srLevels) {
    const srChar = strictAscii ? '-' : '┈';
    const levels = [indicators.structure.r1, indicators.structure.s1].filter(
      (v): v is number => v !== null && v >= minP && v <= maxP
    );
    for (const lvl of levels) {
      const r = priceToRow(lvl);
      for (let x = 0; x < visible.length; x++) {
        grid[r][x] = { ch: srChar, tone: 'axis' };
      }
    }
  }

  // Draw open position entry line if visible
  if (entryPrice && entryPrice >= minP && entryPrice <= maxP) {
    const r = priceToRow(entryPrice);
    const ch = strictAscii ? '=' : '┄';
    for (let x = 0; x < visible.length; x++) {
      grid[r][x] = { ch, tone: 'entry' };
    }
  }

  // Plot overlays first (candles will layer cleanly on top)
  for (let x = 0; x < visible.length; x++) {
    const absIdx = startIdx + x;
    if (overlays.bbands) {
      const u = indicators.bbUpper[absIdx];
      const l = indicators.bbLower[absIdx];
      if (u !== null) grid[priceToRow(u)][x] = { ch: strictAscii ? ':' : '·', tone: 'bb' };
      if (l !== null) grid[priceToRow(l)][x] = { ch: strictAscii ? ':' : '·', tone: 'bb' };
    }
    if (overlays.keltner) {
      const ku = indicators.keltnerUpper?.[absIdx] ?? null;
      const kl = indicators.keltnerLower?.[absIdx] ?? null;
      if (ku !== null) grid[priceToRow(ku)][x] = { ch: '^', tone: 'keltner' };
      if (kl !== null) grid[priceToRow(kl)][x] = { ch: 'v', tone: 'keltner' };
    }
    if (overlays.ichimoku) {
      const tk = indicators.ichimokuTenkan?.[absIdx] ?? null;
      const kj = indicators.ichimokuKijun?.[absIdx] ?? null;
      if (kj !== null) grid[priceToRow(kj)][x] = { ch: '=', tone: 'ichimoku' };
      if (tk !== null) grid[priceToRow(tk)][x] = { ch: '+', tone: 'ichimoku' };
    }
    if (overlays.supertrend) {
      const st = indicators.supertrend?.[absIdx] ?? null;
      if (st !== null) {
        const dir = indicators.supertrendDir?.[absIdx];
        grid[priceToRow(st)][x] = {
          ch: dir === 'UP' ? (strictAscii ? '+' : '▲') : strictAscii ? 'x' : '▼',
          tone: 'supertrend',
        };
      }
    }
    if (overlays.ema50) {
      const e50 = indicators.ema50[absIdx];
      if (e50 !== null) grid[priceToRow(e50)][x] = { ch: '~', tone: 'ema50' };
    }
    if (overlays.ema20) {
      const e20 = indicators.ema20[absIdx];
      if (e20 !== null) grid[priceToRow(e20)][x] = { ch: strictAscii ? '.' : '•', tone: 'ema20' };
    }
    if (overlays.vwap) {
      const vw = indicators.vwap[absIdx];
      if (vw !== null) grid[priceToRow(vw)][x] = { ch: '*', tone: 'vwap' };
    }
  }

  // Plot price series (Candlesticks / Heikin-Ashi / Line / Area)
  const bullBody = strictAscii ? '#' : '█';
  const bearBody = strictAscii ? '@' : '▓';
  const dojiChar = strictAscii ? '-' : '─';
  const wickChar = strictAscii ? '|' : '│';
  const lineChar = strictAscii ? '*' : '●';
  const areaChar = strictAscii ? ':' : '░';

  for (let x = 0; x < visible.length; x++) {
    const c = visible[x];
    const isUp = c.close >= c.open;
    const tone: AsciiCell['tone'] = isUp ? 'up' : 'down';

    if (mode === 'LINE' || mode === 'AREA') {
      const rClose = priceToRow(c.close);
      if (mode === 'AREA') {
        for (let r = rClose + 1; r < rows; r++) {
          if (grid[r][x].ch === ' ') grid[r][x] = { ch: areaChar, tone };
        }
      }
      grid[rClose][x] = { ch: lineChar, tone };
    } else {
      const rHigh = priceToRow(c.high);
      const rLow = priceToRow(c.low);
      const rOpen = priceToRow(c.open);
      const rClose = priceToRow(c.close);
      const bodyTop = Math.min(rOpen, rClose);
      const bodyBot = Math.max(rOpen, rClose);

      for (let r = rHigh; r <= rLow; r++) {
        grid[r][x] = { ch: wickChar, tone };
      }
      for (let r = bodyTop; r <= bodyBot; r++) {
        grid[r][x] = {
          ch: bodyTop === bodyBot && Math.abs(c.close - c.open) < totalRange * 0.008 ? dojiChar : isUp ? bullBody : bearBody,
          tone,
        };
      }
    }
  }

  // Highlight crosshair column if active
  if (cursorCol !== null && cursorCol !== undefined && cursorCol >= 0 && cursorCol < visible.length) {
    for (let r = 0; r < rows; r++) {
      if (grid[r][cursorCol].ch === ' ') {
        grid[r][cursorCol] = { ch: strictAscii ? '|' : '┆', tone: 'cursor' };
      }
    }
  }

  // Build rows with aligned price axis
  const renderedRows = grid.map((cells, r) => {
    const rowPrice = maxP - (r / Math.max(1, rows - 1)) * totalRange;
    const showLabel = r === 0 || r === rows - 1 || r % Math.max(2, Math.floor(rows / 5)) === 0;
    return {
      priceLabel: showLabel ? formatChartPrice(rowPrice, precision) : '',
      cells,
    };
  });

  // Volume histogram strip (1-row block glyphs)
  const volGlyphs = strictAscii ? ['_', '.', ':', '=', '#'] : ['▁', '▂', '▄', '▆', '█'];
  const volumeRow: AsciiCell[] = visible.map((c) => {
    const ratio = maxVol > 0 ? c.volume / maxVol : 0;
    const idx = Math.min(volGlyphs.length - 1, Math.floor(ratio * volGlyphs.length));
    return { ch: volGlyphs[idx], tone: c.close >= c.open ? 'up' : 'down' };
  });

  // Build compact time axis
  const leftTime = formatAxisTime(visible[0].time);
  const midTime = formatAxisTime(visible[Math.floor(visible.length / 2)].time);
  const rightTime = formatAxisTime(visible[visible.length - 1].time);
  const timeAxis = `${leftTime}  ───  ${midTime}  ───  ${rightTime} UTC`;

  return {
    rows: renderedRows,
    volumeRow,
    timeAxis,
    visibleCandles: visible,
    minPrice: minP,
    maxPrice: maxP,
    startIndex: startIdx,
  };
}

export function renderAsciiEquityCurve(
  points: { equity: number; drawdownPct: number }[],
  width = 58,
  height = 8,
  strictAscii = false
): string[] {
  if (points.length < 2) return ['Insufficient equity curve points.'];

  // Sample points down to width
  const sampled: number[] = [];
  for (let x = 0; x < width; x++) {
    const idx = Math.min(points.length - 1, Math.round((x / Math.max(1, width - 1)) * (points.length - 1)));
    sampled.push(points[idx].equity);
  }

  const minE = Math.min(...sampled);
  const maxE = Math.max(...sampled);
  const range = maxE - minE || 1;
  const grid: string[][] = Array.from({ length: height }, () => Array(width).fill(' '));
  const dot = strictAscii ? '*' : '█';
  const fill = strictAscii ? '.' : '░';

  for (let x = 0; x < width; x++) {
    const r = Math.max(0, Math.min(height - 1, Math.round(((maxE - sampled[x]) / range) * (height - 1))));
    grid[r][x] = dot;
    for (let y = r + 1; y < height; y++) grid[y][x] = fill;
  }

  return grid.map((row, r) => {
    const val = maxE - (r / Math.max(1, height - 1)) * range;
    const label = r === 0 || r === height - 1 || r === Math.floor(height / 2) ? `$${val.toFixed(0).padStart(7)}` : '        ';
    return `${label} |${row.join('')}|`;
  });
}

export function renderSparkline(values: number[], strictAscii = false): string {
  if (values.length === 0) return '';
  const glyphs = strictAscii ? ['_', '.', '-', '^', '#'] : ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
  const min = Math.min(...values);
  const max = Math.max(...values);
  const range = max - min || 1;
  return values
    .map((v) => glyphs[Math.min(glyphs.length - 1, Math.floor(((v - min) / range) * glyphs.length))])
    .join('');
}

export function renderAsciiDrawdownCurve(
  points: { drawdownPct: number }[],
  width = 58,
  height = 4,
  strictAscii = false
): string[] {
  if (points.length < 2) return ['No drawdown series yet.'];
  const sampled: number[] = [];
  for (let x = 0; x < width; x++) {
    const idx = Math.min(points.length - 1, Math.round((x / Math.max(1, width - 1)) * (points.length - 1)));
    sampled.push(Math.max(0, points[idx].drawdownPct));
  }
  const maxDd = Math.max(1, ...sampled);
  const grid: string[][] = Array.from({ length: height }, () => Array(width).fill(' '));
  const fill = strictAscii ? 'v' : '▓';
  for (let x = 0; x < width; x++) {
    const depth = Math.round((sampled[x] / maxDd) * (height - 1));
    for (let y = 0; y <= depth; y++) {
      grid[y][x] = sampled[x] > 0.01 ? fill : strictAscii ? '-' : '─';
    }
  }
  return grid.map((row, r) => {
    const val = (r / Math.max(1, height - 1)) * maxDd;
    const lbl = r === 0 || r === height - 1 ? `-${val.toFixed(1).padStart(5)}%` : '       ';
    return `${lbl} |${row.join('')}|`;
  });
}
