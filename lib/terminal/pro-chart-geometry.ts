import type { Candle, ChartMode, IndicatorSnapshot, MarketQuote } from '@/lib/types';
import { formatChartPrice, toHeikinAshi, type AsciiChartOverlays } from './ascii-chart';

export interface ProCandleBar {
  index: number;
  absIndex: number;
  candle: Candle;
  xCenter: number;
  bodyX: number;
  bodyWidth: number;
  wickTopY: number;
  wickBotY: number;
  bodyTopY: number;
  bodyHeight: number;
  isUp: boolean;
  volX: number;
  volY: number;
  volHeight: number;
}

export interface ProYAxisTick {
  price: number;
  y: number;
  label: string;
}

export interface ProXAxisTick {
  index: number;
  x: number;
  label: string;
}

export interface ProSegmentedPath {
  d: string;
  tone: 'up' | 'down';
}

export interface ProReferenceLine {
  id: string;
  label: string;
  price: number;
  y: number;
  tone: 'up' | 'down' | 'accent' | 'muted';
}

export interface ProChartGeometry {
  viewWidth: number;
  viewHeight: number;
  plotLeft: number;
  plotRight: number;
  plotWidth: number;
  priceTop: number;
  priceBottom: number;
  priceHeight: number;
  volTop: number;
  volBottom: number;
  volHeight: number;
  startIndex: number;
  minPrice: number;
  maxPrice: number;
  bars: ProCandleBar[];
  yTicks: ProYAxisTick[];
  xTicks: ProXAxisTick[];
  linePath: string;
  areaPath: string;
  ema20Path: string;
  ema50Path: string;
  vwapPath: string;
  bbUpperPath: string;
  bbLowerPath: string;
  bbCloudPath: string;
  keltnerUpperPath: string;
  keltnerLowerPath: string;
  ichimokuTenkanPath: string;
  ichimokuKijunPath: string;
  ichimokuCloudPath: string;
  supertrendSegments: ProSegmentedPath[];
  referenceLines: ProReferenceLine[];
  lastPrice: number;
  lastPriceY: number;
  lastPriceUp: boolean;
  lastPriceLabel: string;
  priceToY: (price: number) => number;
  yToPrice: (y: number) => number;
}

export interface BuildProChartParams {
  candles: Candle[];
  indicators: IndicatorSnapshot | null;
  mode: ChartMode;
  overlays: AsciiChartOverlays;
  visibleBars: number;
  panOffset: number;
  precision: number;
  liveQuote?: MarketQuote | null;
  replayActive?: boolean;
  entryPrice?: number | null;
  viewWidth?: number;
  viewHeight?: number;
}

function formatXAxisTime(ts: number, spanMs: number): string {
  const d = new Date(ts);
  const mo = String(d.getUTCMonth() + 1).padStart(2, '0');
  const da = String(d.getUTCDate()).padStart(2, '0');
  const hh = String(d.getUTCHours()).padStart(2, '0');
  const mm = String(d.getUTCMinutes()).padStart(2, '0');
  if (spanMs >= 5 * 24 * 60 * 60 * 1000) {
    return `${mo}/${da}`;
  }
  return `${mo}/${da} ${hh}:${mm}`;
}

function buildSvgLinePath(
  values: (number | null)[],
  xForIndex: (i: number) => number,
  priceToY: (p: number) => number
): string {
  const parts: string[] = [];
  let penDown = false;
  for (let i = 0; i < values.length; i++) {
    const v = values[i];
    if (v === null || v === undefined || !Number.isFinite(v)) {
      penDown = false;
      continue;
    }
    const x = xForIndex(i).toFixed(1);
    const y = priceToY(v).toFixed(1);
    parts.push(`${penDown ? 'L' : 'M'}${x},${y}`);
    penDown = true;
  }
  return parts.join(' ');
}

function buildBandPolygonPath(
  upper: (number | null)[],
  lower: (number | null)[],
  xForIndex: (i: number) => number,
  priceToY: (p: number) => number
): string {
  const topPts: { x: number; y: number }[] = [];
  const botPts: { x: number; y: number }[] = [];
  for (let i = 0; i < upper.length; i++) {
    const u = upper[i];
    const l = lower[i];
    if (u === null || l === null || !Number.isFinite(u) || !Number.isFinite(l)) continue;
    const x = xForIndex(i);
    topPts.push({ x, y: priceToY(u) });
    botPts.push({ x, y: priceToY(l) });
  }
  if (topPts.length < 2) return '';
  const forward = topPts.map((p, idx) => `${idx === 0 ? 'M' : 'L'}${p.x.toFixed(1)},${p.y.toFixed(1)}`);
  const backward = [...botPts].reverse().map((p) => `L${p.x.toFixed(1)},${p.y.toFixed(1)}`);
  return `${forward.join(' ')} ${backward.join(' ')} Z`;
}

/**
 * Pure deterministic coordinate & SVG geometry engine for the Markets interactive chart.
 */
export function buildProChartGeometry(params: BuildProChartParams): ProChartGeometry | null {
  const {
    candles,
    indicators,
    mode,
    overlays,
    visibleBars,
    panOffset,
    precision,
    liveQuote,
    replayActive = false,
    entryPrice,
    viewWidth = 760,
    viewHeight = 400,
  } = params;

  if (!candles || candles.length === 0) return null;

  // Fold live WebSocket price into trailing candle when not replaying
  let workingCandles = candles;
  if (
    !replayActive &&
    liveQuote &&
    liveQuote.price !== null &&
    Number.isFinite(liveQuote.price) &&
    liveQuote.price > 0
  ) {
    const tail = candles[candles.length - 1];
    if (tail.close !== liveQuote.price) {
      workingCandles = [
        ...candles.slice(0, -1),
        {
          ...tail,
          close: liveQuote.price,
          high: Math.max(tail.high, liveQuote.price),
          low: Math.min(tail.low, liveQuote.price),
        },
      ];
    }
  }

  const sourceCandles = mode === 'HEIKIN_ASHI' ? toHeikinAshi(workingCandles) : workingCandles;
  const clampedBars = Math.max(18, Math.min(140, Math.round(visibleBars)));
  const safePan = Math.max(0, Math.min(Math.max(0, sourceCandles.length - 18), Math.round(panOffset)));
  const endIndex = Math.max(1, sourceCandles.length - safePan);
  const startIndex = Math.max(0, endIndex - clampedBars);
  const visible = sourceCandles.slice(startIndex, endIndex);
  if (visible.length === 0) return null;

  const plotLeft = 10;
  const axisRightWidth = 72;
  const plotRight = viewWidth - axisRightWidth;
  const plotWidth = Math.max(120, plotRight - plotLeft);

  const priceTop = 18;
  const xAxisHeight = 24;
  const volGap = 12;
  const volHeight = 56;
  const volBottom = viewHeight - xAxisHeight;
  const volTop = volBottom - volHeight;
  const priceBottom = volTop - volGap;
  const priceHeight = Math.max(120, priceBottom - priceTop);

  let minPrice = Infinity;
  let maxPrice = -Infinity;
  let maxVol = 0;

  for (let i = 0; i < visible.length; i++) {
    const c = visible[i];
    if (c.low < minPrice) minPrice = c.low;
    if (c.high > maxPrice) maxPrice = c.high;
    if (c.volume > maxVol) maxVol = c.volume;

    if (indicators) {
      const absIdx = startIndex + i;
      if (overlays.bbands) {
        const u = indicators.bbUpper[absIdx];
        const l = indicators.bbLower[absIdx];
        if (u !== null && u !== undefined && u > maxPrice) maxPrice = u;
        if (l !== null && l !== undefined && l < minPrice) minPrice = l;
      }
      if (overlays.keltner) {
        const ku = indicators.keltnerUpper?.[absIdx];
        const kl = indicators.keltnerLower?.[absIdx];
        if (ku !== null && ku !== undefined && ku > maxPrice) maxPrice = ku;
        if (kl !== null && kl !== undefined && kl < minPrice) minPrice = kl;
      }
      if (overlays.supertrend) {
        const st = indicators.supertrend?.[absIdx];
        if (st !== null && st !== undefined) {
          if (st > maxPrice) maxPrice = st;
          if (st < minPrice) minPrice = st;
        }
      }
    }
  }

  if (entryPrice && Number.isFinite(entryPrice) && entryPrice >= minPrice * 0.9 && entryPrice <= maxPrice * 1.1) {
    minPrice = Math.min(minPrice, entryPrice);
    maxPrice = Math.max(maxPrice, entryPrice);
  }

  const rawRange = maxPrice - minPrice || Math.max(Math.abs(maxPrice) * 0.01, 1e-6);
  minPrice -= rawRange * 0.06;
  maxPrice += rawRange * 0.07;
  const totalRange = maxPrice - minPrice;

  const priceToY = (p: number): number => {
    const ratio = (maxPrice - p) / totalRange;
    return priceTop + Math.max(0, Math.min(1, ratio)) * priceHeight;
  };

  const yToPrice = (y: number): number => {
    const ratio = Math.max(0, Math.min(1, (y - priceTop) / priceHeight));
    return maxPrice - ratio * totalRange;
  };

  const step = plotWidth / visible.length;
  const bodyWidth = Math.max(2, Math.min(14, step * 0.66));
  const volWidth = Math.max(1.5, Math.min(12, step * 0.6));
  const xForIndex = (i: number) => plotLeft + (i + 0.5) * step;

  const bars: ProCandleBar[] = visible.map((c, i) => {
    const xCenter = xForIndex(i);
    const wickTopY = priceToY(c.high);
    const wickBotY = priceToY(c.low);
    const openY = priceToY(c.open);
    const closeY = priceToY(c.close);
    const bodyTopY = Math.min(openY, closeY);
    const bodyHeight = Math.max(1.5, Math.abs(closeY - openY));
    const volRatio = maxVol > 0 ? Math.max(0, c.volume / maxVol) : 0;
    const vH = Math.max(1, volRatio * (volHeight - 4));

    return {
      index: i,
      absIndex: startIndex + i,
      candle: c,
      xCenter,
      bodyX: xCenter - bodyWidth / 2,
      bodyWidth,
      wickTopY,
      wickBotY,
      bodyTopY,
      bodyHeight,
      isUp: c.close >= c.open,
      volX: xCenter - volWidth / 2,
      volY: volBottom - vH,
      volHeight: vH,
    };
  });

  // 5 evenly spaced Y-axis price gridlines
  const yTickCount = 5;
  const yTicks: ProYAxisTick[] = [];
  for (let t = 0; t < yTickCount; t++) {
    const frac = t / (yTickCount - 1);
    const price = maxPrice - frac * totalRange;
    yTicks.push({
      price,
      y: priceTop + frac * priceHeight,
      label: formatChartPrice(price, precision),
    });
  }

  // 5 evenly spaced X-axis UTC timestamps
  const xTicks: ProXAxisTick[] = [];
  const spanMs = visible[visible.length - 1].time - visible[0].time;
  const xTickCount = Math.min(5, visible.length);
  for (let t = 0; t < xTickCount; t++) {
    const idx =
      xTickCount === 1
        ? 0
        : Math.min(visible.length - 1, Math.round((t / (xTickCount - 1)) * (visible.length - 1)));
    xTicks.push({
      index: idx,
      x: xForIndex(idx),
      label: formatXAxisTime(visible[idx].time, spanMs),
    });
  }

  // Main Close Line & Gradient Area paths
  const closes = visible.map((c) => c.close);
  const linePath = buildSvgLinePath(closes, xForIndex, priceToY);
  const areaPath =
    bars.length >= 2
      ? `${linePath} L${bars[bars.length - 1].xCenter.toFixed(1)},${priceBottom.toFixed(1)} L${bars[0].xCenter.toFixed(1)},${priceBottom.toFixed(1)} Z`
      : '';

  const sliceIndicator = (arr: (number | null)[] | undefined): (number | null)[] => {
    if (!arr) return [];
    return visible.map((_, i) => arr[startIndex + i] ?? null);
  };

  const ema20Path =
    overlays.ema20 && indicators
      ? buildSvgLinePath(sliceIndicator(indicators.ema20), xForIndex, priceToY)
      : '';
  const ema50Path =
    overlays.ema50 && indicators
      ? buildSvgLinePath(sliceIndicator(indicators.ema50), xForIndex, priceToY)
      : '';
  const vwapPath =
    overlays.vwap && indicators
      ? buildSvgLinePath(sliceIndicator(indicators.vwap), xForIndex, priceToY)
      : '';

  const bbUpArr = overlays.bbands && indicators ? sliceIndicator(indicators.bbUpper) : [];
  const bbLoArr = overlays.bbands && indicators ? sliceIndicator(indicators.bbLower) : [];
  const bbUpperPath = bbUpArr.length ? buildSvgLinePath(bbUpArr, xForIndex, priceToY) : '';
  const bbLowerPath = bbLoArr.length ? buildSvgLinePath(bbLoArr, xForIndex, priceToY) : '';
  const bbCloudPath = bbUpArr.length ? buildBandPolygonPath(bbUpArr, bbLoArr, xForIndex, priceToY) : '';

  const keltnerUpperPath =
    overlays.keltner && indicators
      ? buildSvgLinePath(sliceIndicator(indicators.keltnerUpper), xForIndex, priceToY)
      : '';
  const keltnerLowerPath =
    overlays.keltner && indicators
      ? buildSvgLinePath(sliceIndicator(indicators.keltnerLower), xForIndex, priceToY)
      : '';

  const ichiTenkanArr = overlays.ichimoku && indicators ? sliceIndicator(indicators.ichimokuTenkan) : [];
  const ichiKijunArr = overlays.ichimoku && indicators ? sliceIndicator(indicators.ichimokuKijun) : [];
  const ichimokuTenkanPath = ichiTenkanArr.length ? buildSvgLinePath(ichiTenkanArr, xForIndex, priceToY) : '';
  const ichimokuKijunPath = ichiKijunArr.length ? buildSvgLinePath(ichiKijunArr, xForIndex, priceToY) : '';
  const ichimokuCloudPath = ichiTenkanArr.length
    ? buildBandPolygonPath(ichiTenkanArr, ichiKijunArr, xForIndex, priceToY)
    : '';

  // Supertrend color-coded directional segments
  const supertrendSegments: ProSegmentedPath[] = [];
  if (overlays.supertrend && indicators?.supertrend && indicators.supertrendDir) {
    let curTone: 'up' | 'down' | null = null;
    let curPts: string[] = [];
    for (let i = 0; i < visible.length; i++) {
      const absIdx = startIndex + i;
      const val = indicators.supertrend[absIdx];
      const dir = indicators.supertrendDir[absIdx];
      if (val === null || val === undefined || !dir) {
        if (curPts.length >= 2 && curTone) {
          supertrendSegments.push({ d: curPts.join(' '), tone: curTone });
        }
        curPts = [];
        curTone = null;
        continue;
      }
      const nextTone: 'up' | 'down' = dir === 'UP' ? 'up' : 'down';
      const pt = `${xForIndex(i).toFixed(1)},${priceToY(val).toFixed(1)}`;
      if (curTone !== nextTone) {
        if (curPts.length >= 2 && curTone) {
          supertrendSegments.push({ d: curPts.join(' '), tone: curTone });
        }
        curTone = nextTone;
        curPts = [`M${pt}`];
      } else {
        curPts.push(`L${pt}`);
      }
    }
    if (curPts.length >= 2 && curTone) {
      supertrendSegments.push({ d: curPts.join(' '), tone: curTone });
    }
  }

  // Reference lines (Support/Resistance + Open Position)
  const referenceLines: ProReferenceLine[] = [];
  if (overlays.srLevels && indicators?.structure) {
    const { r1, s1 } = indicators.structure;
    if (r1 !== null && r1 >= minPrice && r1 <= maxPrice) {
      referenceLines.push({
        id: 'r1',
        label: `R1 ${formatChartPrice(r1, precision)}`,
        price: r1,
        y: priceToY(r1),
        tone: 'down',
      });
    }
    if (s1 !== null && s1 >= minPrice && s1 <= maxPrice) {
      referenceLines.push({
        id: 's1',
        label: `S1 ${formatChartPrice(s1, precision)}`,
        price: s1,
        y: priceToY(s1),
        tone: 'up',
      });
    }
  }

  if (entryPrice && Number.isFinite(entryPrice) && entryPrice >= minPrice && entryPrice <= maxPrice) {
    referenceLines.push({
      id: 'pos',
      label: `POS ${formatChartPrice(entryPrice, precision)}`,
      price: entryPrice,
      y: priceToY(entryPrice),
      tone: 'accent',
    });
  }

  const lastBar = bars[bars.length - 1];
  const lastPrice = lastBar.candle.close;
  const lastPriceY = priceToY(lastPrice);
  const lastPriceUp = lastBar.isUp;
  const lastPriceLabel = formatChartPrice(lastPrice, precision);

  return {
    viewWidth,
    viewHeight,
    plotLeft,
    plotRight,
    plotWidth,
    priceTop,
    priceBottom,
    priceHeight,
    volTop,
    volBottom,
    volHeight,
    startIndex,
    minPrice,
    maxPrice,
    bars,
    yTicks,
    xTicks,
    linePath,
    areaPath,
    ema20Path,
    ema50Path,
    vwapPath,
    bbUpperPath,
    bbLowerPath,
    bbCloudPath,
    keltnerUpperPath,
    keltnerLowerPath,
    ichimokuTenkanPath,
    ichimokuKijunPath,
    ichimokuCloudPath,
    supertrendSegments,
    referenceLines,
    lastPrice,
    lastPriceY,
    lastPriceUp,
    lastPriceLabel,
    priceToY,
    yToPrice,
  };
}
