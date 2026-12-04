'use client';

import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Layers,
  Maximize2,
  Minimize2,
  Pause,
  Play,
  RotateCcw,
  SkipForward,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import type {
  CandleSeriesResponse,
  ChartMode,
  IndicatorSnapshot,
  Instrument,
  MarketQuote,
  PaperPosition,
  Timeframe,
} from '@/lib/types';
import { computeIndicatorSnapshot } from '@/lib/quant/indicators';
import {
  formatChartPrice,
  renderAsciiMarketChart,
  type AsciiCell,
  type AsciiChartOverlays,
} from '@/lib/terminal/ascii-chart';
import { buildProChartGeometry } from '@/lib/terminal/pro-chart-geometry';

interface AsciiChartPanelProps {
  instrument: Instrument | null;
  quote: MarketQuote | null;
  series: CandleSeriesResponse | null;
  indicators: IndicatorSnapshot | null;
  timeframe: Timeframe;
  onTimeframeChange: (tf: Timeframe) => void;
  strictAscii: boolean;
  loading: boolean;
  openPosition?: PaperPosition;
  expanded?: boolean;
  onToggleExpand?: () => void;
}

const TIMEFRAMES: Timeframe[] = ['1m', '5m', '15m', '1h', '4h', '1d'];

const CHART_MODES: { id: ChartMode; label: string }[] = [
  { id: 'CANDLE', label: 'Candle' },
  { id: 'HEIKIN_ASHI', label: 'Heikin' },
  { id: 'LINE', label: 'Line' },
  { id: 'AREA', label: 'Area' },
];

const OVERLAY_ITEMS: {
  key: keyof AsciiChartOverlays;
  label: string;
  short: string;
  colorVar: string;
}[] = [
  { key: 'ema20', label: 'EMA 20 (Fast Trend)', short: 'EMA20', colorVar: 'var(--term-info)' },
  { key: 'ema50', label: 'EMA 50 (Base Trend)', short: 'EMA50', colorVar: 'var(--term-warn)' },
  { key: 'vwap', label: 'VWAP (Session Mean)', short: 'VWAP', colorVar: 'var(--term-fg-bright)' },
  { key: 'bbands', label: 'Bollinger Bands (20, 2σ)', short: 'BB', colorVar: 'var(--term-info)' },
  { key: 'supertrend', label: 'Supertrend (ATR 10, 3x)', short: 'ST', colorVar: 'var(--term-accent)' },
  { key: 'ichimoku', label: 'Ichimoku Cloud (9/26)', short: 'ICHI', colorVar: 'var(--term-info)' },
  { key: 'keltner', label: 'Keltner Channels', short: 'KC', colorVar: 'var(--term-warn)' },
  { key: 'srLevels', label: 'Support / Resistance (S1/R1)', short: 'S/R', colorVar: 'var(--term-fg-muted)' },
];

function toneToClass(tone: AsciiCell['tone']): string {
  switch (tone) {
    case 'up':
      return 'text-[var(--term-up)]';
    case 'down':
      return 'text-[var(--term-down)]';
    case 'ema20':
      return 'text-[var(--term-info)]';
    case 'ema50':
      return 'text-[var(--term-warn)]';
    case 'vwap':
      return 'text-[var(--term-fg-bright)]';
    case 'supertrend':
      return 'text-[var(--term-accent)] font-semibold';
    case 'ichimoku':
      return 'text-[var(--term-info)]';
    case 'keltner':
      return 'text-[var(--term-warn)]';
    case 'bb':
      return 'text-[var(--term-fg-muted)]';
    case 'cursor':
      return 'text-[var(--term-accent)]';
    case 'entry':
      return 'text-[var(--term-accent)] font-bold';
    case 'axis':
      return 'text-[var(--term-border-strong)]';
    default:
      return 'text-[var(--term-fg)]';
  }
}

function formatUtcShort(ts: number): string {
  return new Date(ts).toISOString().slice(5, 16).replace('T', ' ') + ' UTC';
}

function formatCompactVol(vol: number): string {
  if (!Number.isFinite(vol) || vol <= 0) return '--';
  if (vol >= 1_000_000) return `${(vol / 1_000_000).toFixed(2)}M`;
  if (vol >= 1_000) return `${(vol / 1_000).toFixed(1)}K`;
  return vol.toFixed(1);
}

export default function AsciiChartPanel({
  instrument,
  quote,
  series,
  indicators,
  timeframe,
  onTimeframeChange,
  strictAscii,
  loading,
  openPosition,
  expanded = false,
  onToggleExpand,
}: AsciiChartPanelProps) {
  const uid = useId();
  const [renderer, setRenderer] = useState<'PRO' | 'ASCII'>('PRO');
  const [chartMode, setChartMode] = useState<ChartMode>('CANDLE');
  const [overlays, setOverlays] = useState<AsciiChartOverlays>({
    ema20: true,
    ema50: true,
    vwap: false,
    bbands: false,
    srLevels: true,
    supertrend: false,
    ichimoku: false,
    keltner: false,
  });
  const [visibleBars, setVisibleBars] = useState<number>(64);
  const [panOffset, setPanOffset] = useState<number>(0);
  const [cursorCol, setCursorCol] = useState<number | null>(null);
  const [cursorY, setCursorY] = useState<number | null>(null);
  const [overlayMenuOpen, setOverlayMenuOpen] = useState<boolean>(false);

  const overlayMenuRef = useRef<HTMLDivElement | null>(null);
  const canvasHostRef = useRef<HTMLDivElement | null>(null);
  const dragStateRef = useRef<{ active: boolean; startX: number; startPan: number }>({
    active: false,
    startX: 0,
    startPan: 0,
  });

  // Track exact container pixel size for razor-sharp 1:1 non-stretched SVG rendering
  const [canvasSize, setCanvasSize] = useState<{ width: number; height: number }>({
    width: 680,
    height: 410,
  });

  const useAsciiView = strictAscii || renderer === 'ASCII';

  useEffect(() => {
    const el = canvasHostRef.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver((entries) => {
      const rect = entries[0]?.contentRect;
      if (!rect) return;
      const nextW = Math.max(320, Math.round(rect.width));
      const nextH = Math.max(260, Math.round(rect.height));
      setCanvasSize((prev) =>
        Math.abs(prev.width - nextW) > 2 || Math.abs(prev.height - nextH) > 2
          ? { width: nextW, height: nextH }
          : prev
      );
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [useAsciiView]);

  // Close Indicators popover on outside click or Escape
  useEffect(() => {
    if (!overlayMenuOpen) return;
    const onDocClick = (e: MouseEvent) => {
      if (overlayMenuRef.current && !overlayMenuRef.current.contains(e.target as Node)) {
        setOverlayMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOverlayMenuOpen(false);
    };
    document.addEventListener('mousedown', onDocClick);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDocClick);
      document.removeEventListener('keydown', onKey);
    };
  }, [overlayMenuOpen]);

  // Market Replay State (bar-by-bar causal historical playback, zero look-ahead)
  const [replayCtx, setReplayCtx] = useState<{
    key: string;
    active: boolean;
    playing: boolean;
    barCount: number;
  }>({ key: '', active: false, playing: false, barCount: 50 });

  const seriesKey = `${instrument?.symbol ?? ''}:${timeframe}:${series?.candles.length ?? 0}`;
  const totalBars = series?.candles.length ?? 0;
  const replayActive = replayCtx.key === seriesKey && replayCtx.active && totalBars > 40;
  const replayPlaying = replayActive && replayCtx.playing;
  const replayBarCount = replayActive
    ? Math.max(35, Math.min(totalBars, replayCtx.barCount))
    : totalBars;

  useEffect(() => {
    if (!replayPlaying) return;
    const id = setInterval(() => {
      setReplayCtx((prev) => {
        if (!prev.active || !prev.playing) return prev;
        if (prev.barCount >= totalBars) {
          return { ...prev, playing: false, barCount: totalBars };
        }
        return { ...prev, barCount: prev.barCount + 1 };
      });
    }, 350);
    return () => clearInterval(id);
  }, [replayPlaying, totalBars]);

  // Causal slice + recomputed indicators during Replay mode
  const effectiveData = useMemo(() => {
    if (!series || series.candles.length === 0) {
      return { candles: [], indicators };
    }
    if (!replayActive) {
      return { candles: series.candles, indicators };
    }
    const sliced = series.candles.slice(0, replayBarCount);
    return {
      candles: sliced,
      indicators: computeIndicatorSnapshot(sliced),
    };
  }, [series, indicators, replayActive, replayBarCount]);

  const precision = instrument?.pricePrecision ?? 2;

  const proGeom = useMemo(() => {
    if (useAsciiView || effectiveData.candles.length === 0) return null;
    return buildProChartGeometry({
      candles: effectiveData.candles,
      indicators: effectiveData.indicators,
      mode: chartMode,
      overlays,
      visibleBars,
      panOffset: replayActive ? 0 : panOffset,
      precision,
      liveQuote: quote,
      replayActive,
      entryPrice: openPosition?.avgEntryPrice ?? null,
      viewWidth: canvasSize.width,
      viewHeight: canvasSize.height,
    });
  }, [
    useAsciiView,
    effectiveData,
    chartMode,
    overlays,
    visibleBars,
    panOffset,
    replayActive,
    precision,
    quote,
    openPosition,
    canvasSize.width,
    canvasSize.height,
  ]);

  const renderedAscii = useMemo(() => {
    if (!useAsciiView || !effectiveData.indicators || effectiveData.candles.length === 0) {
      return null;
    }
    return renderAsciiMarketChart({
      candles: effectiveData.candles,
      indicators: effectiveData.indicators,
      mode: chartMode,
      overlays,
      strictAscii,
      widthCols: Math.min(104, Math.max(40, visibleBars + 12)),
      heightRows: 19,
      panOffset: replayActive ? 0 : panOffset,
      precision,
      cursorCol,
      entryPrice: openPosition?.avgEntryPrice ?? null,
    });
  }, [
    useAsciiView,
    effectiveData,
    chartMode,
    overlays,
    strictAscii,
    visibleBars,
    panOffset,
    replayActive,
    precision,
    cursorCol,
    openPosition,
  ]);

  const inspected = useMemo(() => {
    if (!useAsciiView && proGeom && proGeom.bars.length > 0) {
      const idx =
        cursorCol !== null && cursorCol >= 0 && cursorCol < proGeom.bars.length
          ? cursorCol
          : proGeom.bars.length - 1;
      const bar = proGeom.bars[idx];
      return {
        candle: bar.candle,
        absIndex: bar.absIndex,
        bar,
      };
    }
    if (useAsciiView && renderedAscii && renderedAscii.visibleCandles.length > 0) {
      const idx =
        cursorCol !== null && cursorCol >= 0 && cursorCol < renderedAscii.visibleCandles.length
          ? cursorCol
          : renderedAscii.visibleCandles.length - 1;
      return {
        candle: renderedAscii.visibleCandles[idx],
        absIndex: renderedAscii.startIndex + idx,
        bar: null,
      };
    }
    return null;
  }, [useAsciiView, proGeom, renderedAscii, cursorCol]);

  const toggleOverlay = (key: keyof AsciiChartOverlays) => {
    setOverlays((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  const activeOverlayCount = useMemo(
    () => OVERLAY_ITEMS.filter((item) => Boolean(overlays[item.key])).length,
    [overlays]
  );

  const activeIndicators = effectiveData.indicators;
  const displayPrice = replayActive
    ? effectiveData.candles[effectiveData.candles.length - 1]?.close ?? null
    : quote?.price ?? proGeom?.lastPrice ?? null;
  const priceStr = displayPrice !== null ? formatChartPrice(displayPrice, precision) : '--';

  const statusTone = replayActive
    ? 'text-[var(--term-accent)]'
    : quote?.status === 'LIVE'
    ? 'text-[var(--term-up)]'
    : quote?.status === 'DELAYED'
    ? 'text-[var(--term-warn)]'
    : 'text-[var(--term-down)]';

  // Pointer interaction on Pro SVG canvas (hover crosshair + drag-to-pan)
  const handleSvgPointerMove = (e: React.PointerEvent<SVGSVGElement>) => {
    if (!proGeom) return;
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;

    const localX = ((e.clientX - rect.left) / rect.width) * proGeom.viewWidth;
    const localY = ((e.clientY - rect.top) / rect.height) * proGeom.viewHeight;

    if (dragStateRef.current.active && !replayActive) {
      const dx = e.clientX - dragStateRef.current.startX;
      const pxPerBar = Math.max(4, proGeom.plotWidth / Math.max(1, proGeom.bars.length));
      const deltaBars = Math.round(dx / pxPerBar);
      const maxPan = Math.max(0, totalBars - 20);
      setPanOffset(Math.max(0, Math.min(maxPan, dragStateRef.current.startPan + deltaBars)));
    }

    const relX = (localX - proGeom.plotLeft) / Math.max(1, proGeom.plotWidth);
    const barIdx = Math.max(
      0,
      Math.min(proGeom.bars.length - 1, Math.floor(relX * proGeom.bars.length))
    );
    setCursorCol(barIdx);

    if (localY >= proGeom.priceTop && localY <= proGeom.priceBottom) {
      setCursorY(localY);
    } else {
      setCursorY(null);
    }
  };

  const handleSvgPointerDown = (e: React.PointerEvent<SVGSVGElement>) => {
    if (replayActive) return;
    dragStateRef.current = { active: true, startX: e.clientX, startPan: panOffset };
    e.currentTarget.setPointerCapture(e.pointerId);
  };

  const handleSvgPointerUp = (e: React.PointerEvent<SVGSVGElement>) => {
    if (dragStateRef.current.active) {
      dragStateRef.current.active = false;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
    }
  };

  const handleSvgWheel = (e: React.WheelEvent<SVGSVGElement>) => {
    if (!proGeom) return;
    e.preventDefault();
    const delta = e.deltaY > 0 ? 8 : -8;
    setVisibleBars((v) => Math.max(20, Math.min(140, v + delta)));
  };

  const inspectedDeltaPct =
    inspected && inspected.candle.open > 0
      ? ((inspected.candle.close - inspected.candle.open) / inspected.candle.open) * 100
      : 0;
  const inspectedUp = inspected ? inspected.candle.close >= inspected.candle.open : true;

  const ema20Val =
    inspected && activeIndicators ? activeIndicators.ema20[inspected.absIndex] ?? null : null;
  const ema50Val =
    inspected && activeIndicators ? activeIndicators.ema50[inspected.absIndex] ?? null : null;
  const vwapVal =
    inspected && activeIndicators ? activeIndicators.vwap[inspected.absIndex] ?? null : null;

  const hoverBar =
    !useAsciiView && proGeom && cursorCol !== null ? proGeom.bars[cursorCol] ?? null : null;
  const hoverPrice =
    !useAsciiView && proGeom && cursorY !== null ? proGeom.yToPrice(cursorY) : null;

  const areaGradId = `area-grad-${uid.replace(/:/g, '')}`;

  return (
    <section
      aria-label="Interactive Market Chart"
      data-testid="market-chart-panel"
      className="flex flex-col rounded-xl overflow-hidden border border-[var(--term-border)] bg-[var(--term-surface)] h-[540px] lg:h-[620px]"
    >
      {/* Row 1: Calm Instrument Header + Live Quote + Renderer Mode + Expand */}
      <div className="flex flex-wrap items-center justify-between gap-2.5 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-3.5 py-2.5">
        <div className="flex flex-wrap items-baseline gap-x-2.5 gap-y-0.5 min-w-0">
          <h2 className="text-sm font-semibold tracking-tight text-[var(--term-fg-bright)] whitespace-nowrap">
            {quote?.symbol ?? instrument?.symbol ?? 'BTC/USD'}
          </h2>
          <span className="text-xs text-[var(--term-fg-muted)] hidden sm:inline truncate max-w-[160px]">
            {quote?.name ?? instrument?.name}
          </span>
          <span className="font-mono text-sm font-semibold text-[var(--term-fg-bright)] tabular-nums">
            {priceStr}
          </span>
          {!replayActive && quote?.changePct24h !== null && quote?.changePct24h !== undefined && (
            <span
              className={`font-mono text-xs font-medium tabular-nums ${
                quote.changePct24h >= 0 ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'
              }`}
            >
              {quote.changePct24h >= 0 ? '+' : ''}
              {quote.changePct24h.toFixed(2)}%
            </span>
          )}
          {replayActive && (
            <span className="font-mono text-[11px] font-semibold text-[var(--term-accent)] tabular-nums">
              Replay {replayBarCount}/{totalBars}
            </span>
          )}
        </div>

        <div className="flex items-center gap-2 shrink-0">
          <span className={`hidden xl:inline font-mono text-[11px] tabular-nums ${statusTone}`}>
            {replayActive
              ? 'REPLAY'
              : `${quote?.provider ?? series?.provider ?? 'FEED'} · ${quote?.status ?? series?.status ?? 'SYNC'}`}
          </span>

          {/* Pro SVG vs ASCII Mode Switcher */}
          <div
            className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
            role="group"
            aria-label="Chart renderer mode"
          >
            {(
              [
                { id: 'PRO', label: 'Pro' },
                { id: 'ASCII', label: 'ASCII' },
              ] as const
            ).map((opt) => {
              const active = (useAsciiView ? 'ASCII' : 'PRO') === opt.id;
              return (
                <button
                  key={opt.id}
                  type="button"
                  onClick={() => setRenderer(opt.id)}
                  aria-pressed={active}
                  className={`relative rounded-md px-2 py-0.5 font-mono text-[11px] transition-colors cursor-pointer whitespace-nowrap ${
                    active
                      ? 'text-[var(--term-fg-bright)] font-semibold'
                      : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId={`chart-ren-${uid}`}
                      transition={{ type: 'spring', stiffness: 460, damping: 34 }}
                      className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                      aria-hidden="true"
                    />
                  )}
                  <span className="relative z-10">{opt.label}</span>
                </button>
              );
            })}
          </div>

          {onToggleExpand && (
            <button
              type="button"
              onClick={onToggleExpand}
              aria-label={expanded ? 'Restore split market layout' : 'Expand chart full width'}
              title={expanded ? 'Restore split layout' : 'Expand chart full width'}
              className="hidden lg:inline-flex items-center justify-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-1.5 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer"
            >
              {expanded ? (
                <Minimize2 className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <Maximize2 className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>
          )}
        </div>
      </div>

      {/* Row 2: Clean Segmented Controls Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-1.5 border-b border-[var(--term-border)] bg-[var(--term-bg)]/80 px-2.5 py-1.5">
        <div className="flex flex-wrap items-center gap-1.5">
          {/* Timeframe Selector */}
          <div
            className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] p-0.5"
            role="group"
            aria-label="Chart Timeframe"
          >
            {TIMEFRAMES.map((tf) => {
              const active = timeframe === tf;
              return (
                <button
                  key={tf}
                  type="button"
                  onClick={() => {
                    setPanOffset(0);
                    onTimeframeChange(tf);
                  }}
                  aria-pressed={active}
                  className={`relative rounded-md px-1.5 py-0.5 font-mono text-[11px] transition-colors cursor-pointer whitespace-nowrap ${
                    active
                      ? 'text-[var(--term-fg-bright)] font-semibold'
                      : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId={`chart-tf-${uid}`}
                      transition={{ type: 'spring', stiffness: 460, damping: 34 }}
                      className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                      aria-hidden="true"
                    />
                  )}
                  <span className="relative z-10">{tf}</span>
                </button>
              );
            })}
          </div>

          {/* Chart Style Selector */}
          <div
            className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] p-0.5"
            role="group"
            aria-label="Chart Style"
          >
            {CHART_MODES.map((m) => {
              const active = chartMode === m.id;
              return (
                <button
                  key={m.id}
                  type="button"
                  onClick={() => setChartMode(m.id)}
                  aria-pressed={active}
                  className={`relative rounded-md px-1.5 py-0.5 text-[11px] font-medium transition-colors cursor-pointer whitespace-nowrap ${
                    active
                      ? 'text-[var(--term-fg-bright)]'
                      : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId={`chart-style-${uid}`}
                      transition={{ type: 'spring', stiffness: 460, damping: 34 }}
                      className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                      aria-hidden="true"
                    />
                  )}
                  <span className="relative z-10">{m.label}</span>
                </button>
              );
            })}
          </div>

          {/* Clean Indicators Dropdown Popover */}
          <div className="relative" ref={overlayMenuRef}>
            <button
              type="button"
              onClick={() => setOverlayMenuOpen((v) => !v)}
              aria-expanded={overlayMenuOpen}
              className={`inline-flex items-center gap-1 rounded-lg border px-2 py-1 text-[11px] font-medium transition-colors cursor-pointer whitespace-nowrap ${
                overlayMenuOpen
                  ? 'border-[var(--term-accent)] bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)]'
                  : 'border-[var(--term-border)] bg-[var(--term-surface)] text-[var(--term-fg)] hover:border-[var(--term-border-strong)]'
              }`}
            >
              <Layers className="h-3 w-3 text-[var(--term-info)]" aria-hidden="true" />
              <span>Indicators ({activeOverlayCount})</span>
              <ChevronDown className="h-3 w-3 text-[var(--term-fg-muted)]" aria-hidden="true" />
            </button>

            <AnimatePresence>
              {overlayMenuOpen && (
                <motion.div
                  initial={{ opacity: 0, y: -4, scale: 0.97 }}
                  animate={{ opacity: 1, y: 0, scale: 1 }}
                  exit={{ opacity: 0, y: -4, scale: 0.97 }}
                  transition={{ duration: 0.14, ease: [0.16, 1, 0.3, 1] }}
                  className="absolute left-0 mt-1.5 w-60 rounded-xl border border-[var(--term-border-strong)] bg-[var(--term-surface)] p-2 shadow-2xl z-30 space-y-0.5"
                >
                  <div className="px-2 py-1 text-[10px] font-mono text-[var(--term-fg-muted)] border-b border-[var(--term-border)] mb-1">
                    Chart Overlays
                  </div>
                  {OVERLAY_ITEMS.map((item) => {
                    const active = Boolean(overlays[item.key]);
                    return (
                      <button
                        key={item.key}
                        type="button"
                        onClick={() => toggleOverlay(item.key)}
                        aria-pressed={active}
                        className={`w-full flex items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left text-xs transition-colors cursor-pointer ${
                          active
                            ? 'bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)]'
                            : 'text-[var(--term-fg-muted)] hover:bg-[var(--term-bg)] hover:text-[var(--term-fg)]'
                        }`}
                      >
                        <span className="flex items-center gap-2 min-w-0">
                          <span
                            className="h-0.5 w-3 rounded-full shrink-0"
                            style={{ backgroundColor: item.colorVar }}
                            aria-hidden="true"
                          />
                          <span className="truncate">{item.label}</span>
                        </span>
                        {active && (
                          <Check className="h-3.5 w-3.5 text-[var(--term-accent)] shrink-0" aria-hidden="true" />
                        )}
                      </button>
                    );
                  })}
                </motion.div>
              )}
            </AnimatePresence>
          </div>
        </div>

        {/* Right Controls: Replay + Pan/Zoom */}
        <div className="flex items-center gap-1" role="group" aria-label="Market Replay and Pan Zoom">
          <button
            type="button"
            disabled={totalBars <= 40}
            onClick={() =>
              setReplayCtx((prev) =>
                prev.key === seriesKey && prev.active
                  ? { key: seriesKey, active: false, playing: false, barCount: totalBars }
                  : {
                      key: seriesKey,
                      active: true,
                      playing: false,
                      barCount: Math.max(40, Math.floor(totalBars * 0.5)),
                    }
              )
            }
            className={`rounded-lg border px-2.5 py-1 text-[11px] font-medium transition-colors cursor-pointer disabled:opacity-40 whitespace-nowrap ${
              replayActive
                ? 'border-[var(--term-accent)] bg-[var(--term-accent)] text-[var(--term-accent-fg)] font-semibold'
                : 'border-[var(--term-border)] bg-[var(--term-surface)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)]'
            }`}
          >
            Replay
          </button>

          {replayActive ? (
            <>
              <button
                type="button"
                aria-label={replayPlaying ? 'Pause Replay' : 'Play Replay'}
                onClick={() =>
                  setReplayCtx((prev) => ({
                    ...prev,
                    key: seriesKey,
                    active: true,
                    playing: !prev.playing,
                  }))
                }
                className="rounded-lg border border-[var(--term-accent)] bg-[var(--term-surface)] p-1 text-[var(--term-fg-bright)] cursor-pointer"
              >
                {replayPlaying ? <Pause className="h-3.5 w-3.5" /> : <Play className="h-3.5 w-3.5" />}
              </button>
              <button
                type="button"
                aria-label="Step Forward 1 Bar"
                onClick={() =>
                  setReplayCtx((prev) => ({
                    ...prev,
                    key: seriesKey,
                    active: true,
                    playing: false,
                    barCount: Math.min(totalBars, prev.barCount + 1),
                  }))
                }
                className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] p-1 text-[var(--term-fg)] hover:text-[var(--term-fg-bright)] cursor-pointer"
              >
                <SkipForward className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                aria-label="Reset Replay to Start"
                onClick={() =>
                  setReplayCtx({
                    key: seriesKey,
                    active: true,
                    playing: false,
                    barCount: 40,
                  })
                }
                className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] p-1 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
              >
                <RotateCcw className="h-3.5 w-3.5" />
              </button>
            </>
          ) : (
            <div className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] p-0.5">
              <button
                type="button"
                onClick={() => setPanOffset((p) => Math.min(Math.max(0, totalBars - 20), p + 12))}
                aria-label="Pan chart left"
                title="Pan earlier"
                className="rounded p-1 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
              >
                <ChevronLeft className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                onClick={() => setPanOffset((p) => Math.max(0, p - 12))}
                aria-label="Pan chart right"
                title="Pan newer"
                className="rounded p-1 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
              >
                <ChevronRight className="h-3.5 w-3.5" />
              </button>
              <span className="h-3.5 w-px bg-[var(--term-border)] mx-0.5" aria-hidden="true" />
              <button
                type="button"
                onClick={() => setVisibleBars((w) => Math.max(20, w - 12))}
                aria-label="Zoom in chart"
                title="Zoom in"
                className="rounded p-1 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
              >
                <ZoomIn className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                onClick={() => setVisibleBars((w) => Math.min(140, w + 12))}
                aria-label="Zoom out chart"
                title="Zoom out"
                className="rounded p-1 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
              >
                <ZoomOut className="h-3.5 w-3.5" />
              </button>
              {(panOffset > 0 || visibleBars !== 64) && (
                <button
                  type="button"
                  onClick={() => {
                    setPanOffset(0);
                    setVisibleBars(64);
                  }}
                  aria-label="Reset chart view"
                  title="Reset zoom & pan"
                  className="rounded p-1 text-[var(--term-accent)] hover:text-[var(--term-fg-bright)] cursor-pointer"
                >
                  <RotateCcw className="h-3 w-3" />
                </button>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Live OHLCV + Active Indicator Readout Bar */}
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-0.5 border-b border-[var(--term-border)]/60 bg-[var(--term-bg)] px-3.5 py-1 font-mono text-[11px] tabular-nums">
        {inspected ? (
          <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[var(--term-fg-muted)]">
            <span className="text-[var(--term-fg)]">{formatUtcShort(inspected.candle.time)}</span>
            <span>
              O <span className="text-[var(--term-fg-bright)]">{formatChartPrice(inspected.candle.open, precision)}</span>
            </span>
            <span>
              H <span className="text-[var(--term-up)]">{formatChartPrice(inspected.candle.high, precision)}</span>
            </span>
            <span>
              L <span className="text-[var(--term-down)]">{formatChartPrice(inspected.candle.low, precision)}</span>
            </span>
            <span>
              C <span className="text-[var(--term-fg-bright)] font-semibold">{formatChartPrice(inspected.candle.close, precision)}</span>
            </span>
            <span className={inspectedUp ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'}>
              {inspectedDeltaPct >= 0 ? '+' : ''}
              {inspectedDeltaPct.toFixed(2)}%
            </span>
            <span>
              Vol <span className="text-[var(--term-info)]">{formatCompactVol(inspected.candle.volume)}</span>
            </span>
            {openPosition && (
              <span className="text-[var(--term-accent)] font-semibold">
                POS {openPosition.qty.toFixed(4)} @ {formatChartPrice(openPosition.avgEntryPrice, precision)}
              </span>
            )}
          </div>
        ) : (
          <span className="text-[var(--term-fg-muted)]">Awaiting live OHLCV bars...</span>
        )}

        {/* Active Overlay Values */}
        <div className="hidden sm:flex items-center gap-3 text-[10px]">
          {overlays.ema20 && ema20Val !== null && (
            <span className="text-[var(--term-info)]">
              EMA20 {formatChartPrice(ema20Val, precision)}
            </span>
          )}
          {overlays.ema50 && ema50Val !== null && (
            <span className="text-[var(--term-warn)]">
              EMA50 {formatChartPrice(ema50Val, precision)}
            </span>
          )}
          {overlays.vwap && vwapVal !== null && (
            <span className="text-[var(--term-fg-bright)]">
              VWAP {formatChartPrice(vwapVal, precision)}
            </span>
          )}
        </div>
      </div>

      {/* Main Chart Viewport: High-DPI Interactive Vector SVG (default) or Classic ASCII Surface */}
      <div
        ref={canvasHostRef}
        className="flex-1 min-h-0 relative bg-[var(--term-bg)] overflow-hidden"
        onMouseLeave={() => {
          setCursorCol(null);
          setCursorY(null);
        }}
        data-testid="ascii-chart-surface"
      >
        {loading && !proGeom && !renderedAscii ? (
          <div className="h-full flex items-center justify-center font-mono text-xs text-[var(--term-fg-muted)]">
            Fetching historical OHLCV candles from {instrument?.provider ?? 'provider'}...
          </div>
        ) : !useAsciiView ? (
          !proGeom ? (
            <div className="h-full flex flex-col items-center justify-center gap-1 px-4 text-center font-mono text-xs text-[var(--term-down)]">
              <span>MARKET DATA UNAVAILABLE FOR {instrument?.symbol ?? 'SYMBOL'}</span>
              <span className="text-[11px] text-[var(--term-fg-muted)]">
                {series?.error ?? 'Provider returned no valid historical candles. No synthetic data substituted.'}
              </span>
            </div>
          ) : (
            <svg
              role="img"
              aria-label={`${instrument?.symbol ?? 'Market'} ${timeframe} ${chartMode.toLowerCase()} price chart`}
              viewBox={`0 0 ${proGeom.viewWidth} ${proGeom.viewHeight}`}
              className="w-full h-full block select-none cursor-crosshair touch-none"
              onPointerMove={handleSvgPointerMove}
              onPointerDown={handleSvgPointerDown}
              onPointerUp={handleSvgPointerUp}
              onPointerCancel={handleSvgPointerUp}
              onWheel={handleSvgWheel}
            >
              <defs>
                <linearGradient id={areaGradId} x1="0" y1="0" x2="0" y2="1">
                  <stop
                    offset="0%"
                    stopColor={proGeom.lastPriceUp ? 'var(--term-up)' : 'var(--term-down)'}
                    stopOpacity="0.28"
                  />
                  <stop
                    offset="100%"
                    stopColor={proGeom.lastPriceUp ? 'var(--term-up)' : 'var(--term-down)'}
                    stopOpacity="0.01"
                  />
                </linearGradient>
              </defs>

              {/* Subtle Horizontal Price Gridlines + Right Y-Axis Price Scale */}
              {proGeom.yTicks.map((tick, idx) => (
                <g key={`yt-${idx}`}>
                  <line
                    x1={proGeom.plotLeft}
                    y1={tick.y}
                    x2={proGeom.plotRight}
                    y2={tick.y}
                    stroke="var(--term-border)"
                    strokeOpacity="0.55"
                    strokeWidth="1"
                  />
                  <text
                    x={proGeom.plotRight + 8}
                    y={tick.y + 3.5}
                    fill="var(--term-fg-muted)"
                    fontSize="10"
                    fontFamily="var(--font-jetbrains-mono), monospace"
                  >
                    {tick.label}
                  </text>
                </g>
              ))}

              {/* Vertical Gridlines + Bottom X-Axis UTC Time Labels */}
              {proGeom.xTicks.map((tick, idx) => (
                <g key={`xt-${idx}`}>
                  <line
                    x1={tick.x}
                    y1={proGeom.priceTop}
                    x2={tick.x}
                    y2={proGeom.volBottom}
                    stroke="var(--term-border)"
                    strokeOpacity="0.32"
                    strokeWidth="1"
                  />
                  <text
                    x={tick.x}
                    y={proGeom.viewHeight - 7}
                    textAnchor={
                      idx === 0 ? 'start' : idx === proGeom.xTicks.length - 1 ? 'end' : 'middle'
                    }
                    fill="var(--term-fg-muted)"
                    fontSize="10"
                    fontFamily="var(--font-jetbrains-mono), monospace"
                  >
                    {tick.label}
                  </text>
                </g>
              ))}

              {/* Pane Divider between Price and Volume + Right Y-Axis Hairline */}
              <line
                x1={proGeom.plotLeft}
                y1={proGeom.volTop - 4}
                x2={proGeom.plotRight}
                y2={proGeom.volTop - 4}
                stroke="var(--term-border)"
                strokeOpacity="0.7"
                strokeWidth="1"
              />
              <line
                x1={proGeom.plotRight}
                y1={proGeom.priceTop - 6}
                x2={proGeom.plotRight}
                y2={proGeom.volBottom}
                stroke="var(--term-border)"
                strokeWidth="1"
              />
              <text
                x={proGeom.plotRight + 8}
                y={proGeom.volTop + 10}
                fill="var(--term-fg-muted)"
                fontSize="9"
                fontFamily="var(--font-jetbrains-mono), monospace"
              >
                VOL
              </text>

              {/* Shaded Cloud Overlays (Bollinger & Ichimoku) */}
              {proGeom.bbCloudPath && (
                <path d={proGeom.bbCloudPath} fill="var(--term-info)" fillOpacity="0.07" />
              )}
              {proGeom.ichimokuCloudPath && (
                <path d={proGeom.ichimokuCloudPath} fill="var(--term-accent)" fillOpacity="0.08" />
              )}

              {/* Support / Resistance & Position Entry Reference Lines */}
              {proGeom.referenceLines.map((ref) => {
                const color =
                  ref.tone === 'up'
                    ? 'var(--term-up)'
                    : ref.tone === 'down'
                    ? 'var(--term-down)'
                    : ref.tone === 'accent'
                    ? 'var(--term-accent)'
                    : 'var(--term-fg-muted)';
                const badgeW = Math.max(46, ref.label.length * 5.8 + 8);
                return (
                  <g key={ref.id}>
                    <line
                      x1={proGeom.plotLeft}
                      y1={ref.y}
                      x2={proGeom.plotRight}
                      y2={ref.y}
                      stroke={color}
                      strokeOpacity={ref.tone === 'accent' ? '0.85' : '0.45'}
                      strokeWidth={ref.tone === 'accent' ? '1.25' : '1'}
                      strokeDasharray={ref.tone === 'accent' ? '4 3' : '3 4'}
                    />
                    <rect
                      x={proGeom.plotLeft + 4}
                      y={ref.y - 12}
                      width={badgeW}
                      height={12}
                      rx="3"
                      fill="var(--term-bg)"
                      fillOpacity="0.86"
                    />
                    <text
                      x={proGeom.plotLeft + 8}
                      y={ref.y - 3}
                      textAnchor="start"
                      fill={color}
                      fillOpacity="0.95"
                      fontSize="9"
                      fontFamily="var(--font-jetbrains-mono), monospace"
                    >
                      {ref.label}
                    </text>
                  </g>
                );
              })}

              {/* Volume Histogram Bars */}
              {proGeom.bars.map((bar) => (
                <rect
                  key={`vol-${bar.absIndex}`}
                  x={bar.volX}
                  y={bar.volY}
                  width={Math.max(1.2, bar.bodyWidth * 0.9)}
                  height={bar.volHeight}
                  rx="1"
                  fill={bar.isUp ? 'var(--term-up)' : 'var(--term-down)'}
                  fillOpacity={cursorCol === bar.index ? '0.75' : '0.32'}
                />
              ))}

              {/* Main Price Series: Area / Line OR Crisp Candlesticks / Heikin Ashi */}
              {chartMode === 'AREA' || chartMode === 'LINE' ? (
                <>
                  {chartMode === 'AREA' && proGeom.areaPath && (
                    <path d={proGeom.areaPath} fill={`url(#${areaGradId})`} />
                  )}
                  <path
                    d={proGeom.linePath}
                    fill="none"
                    stroke={proGeom.lastPriceUp ? 'var(--term-up)' : 'var(--term-down)'}
                    strokeWidth="2"
                    strokeLinejoin="round"
                    strokeLinecap="round"
                  />
                </>
              ) : (
                proGeom.bars.map((bar) => {
                  const color = bar.isUp ? 'var(--term-up)' : 'var(--term-down)';
                  const hovered = cursorCol === bar.index;
                  return (
                    <g key={`bar-${bar.absIndex}`}>
                      <line
                        x1={bar.xCenter}
                        y1={bar.wickTopY}
                        x2={bar.xCenter}
                        y2={bar.wickBotY}
                        stroke={color}
                        strokeWidth={hovered ? '1.6' : '1.15'}
                      />
                      <rect
                        x={bar.bodyX}
                        y={bar.bodyTopY}
                        width={bar.bodyWidth}
                        height={bar.bodyHeight}
                        rx="1"
                        fill={color}
                        fillOpacity={hovered ? '1' : '0.92'}
                      />
                    </g>
                  );
                })
              )}

              {/* Smooth Technical Indicator Overlay Curves */}
              {proGeom.bbUpperPath && (
                <>
                  <path
                    d={proGeom.bbUpperPath}
                    fill="none"
                    stroke="var(--term-info)"
                    strokeOpacity="0.5"
                    strokeWidth="1"
                    strokeDasharray="2 2"
                  />
                  <path
                    d={proGeom.bbLowerPath}
                    fill="none"
                    stroke="var(--term-info)"
                    strokeOpacity="0.5"
                    strokeWidth="1"
                    strokeDasharray="2 2"
                  />
                </>
              )}
              {proGeom.keltnerUpperPath && (
                <>
                  <path
                    d={proGeom.keltnerUpperPath}
                    fill="none"
                    stroke="var(--term-warn)"
                    strokeOpacity="0.55"
                    strokeWidth="1"
                    strokeDasharray="3 3"
                  />
                  <path
                    d={proGeom.keltnerLowerPath}
                    fill="none"
                    stroke="var(--term-warn)"
                    strokeOpacity="0.55"
                    strokeWidth="1"
                    strokeDasharray="3 3"
                  />
                </>
              )}
              {proGeom.ichimokuTenkanPath && (
                <>
                  <path
                    d={proGeom.ichimokuTenkanPath}
                    fill="none"
                    stroke="var(--term-info)"
                    strokeWidth="1.15"
                  />
                  <path
                    d={proGeom.ichimokuKijunPath}
                    fill="none"
                    stroke="var(--term-down)"
                    strokeOpacity="0.7"
                    strokeWidth="1.15"
                  />
                </>
              )}
              {proGeom.supertrendSegments.map((seg, i) => (
                <path
                  key={`st-${i}`}
                  d={seg.d}
                  fill="none"
                  stroke={seg.tone === 'up' ? 'var(--term-up)' : 'var(--term-down)'}
                  strokeWidth="1.6"
                  strokeLinecap="round"
                />
              ))}
              {proGeom.ema50Path && (
                <path
                  d={proGeom.ema50Path}
                  fill="none"
                  stroke="var(--term-warn)"
                  strokeWidth="1.4"
                  strokeOpacity="0.9"
                />
              )}
              {proGeom.ema20Path && (
                <path
                  d={proGeom.ema20Path}
                  fill="none"
                  stroke="var(--term-info)"
                  strokeWidth="1.45"
                  strokeOpacity="0.95"
                />
              )}
              {proGeom.vwapPath && (
                <path
                  d={proGeom.vwapPath}
                  fill="none"
                  stroke="var(--term-fg-bright)"
                  strokeWidth="1.35"
                  strokeDasharray="4 3"
                  strokeOpacity="0.85"
                />
              )}

              {/* Live Last Price Horizontal Line + Solid Right-Axis Tag */}
              <g>
                <line
                  x1={proGeom.plotLeft}
                  y1={proGeom.lastPriceY}
                  x2={proGeom.plotRight}
                  y2={proGeom.lastPriceY}
                  stroke={proGeom.lastPriceUp ? 'var(--term-up)' : 'var(--term-down)'}
                  strokeWidth="1"
                  strokeDasharray="2 2"
                  strokeOpacity="0.85"
                />
                <rect
                  x={proGeom.plotRight + 2}
                  y={proGeom.lastPriceY - 9}
                  width={66}
                  height={18}
                  rx="3"
                  fill={proGeom.lastPriceUp ? 'var(--term-up)' : 'var(--term-down)'}
                />
                <text
                  x={proGeom.plotRight + 7}
                  y={proGeom.lastPriceY + 3.5}
                  fill={proGeom.lastPriceUp ? 'var(--term-up-fg)' : 'var(--term-down-fg)'}
                  fontSize="10"
                  fontWeight="600"
                  fontFamily="var(--font-jetbrains-mono), monospace"
                >
                  {proGeom.lastPriceLabel}
                </text>
              </g>

              {/* Interactive Hover Crosshair + Floating Cursor Price & Time Tags */}
              {hoverBar && (
                <g pointerEvents="none">
                  <line
                    x1={hoverBar.xCenter}
                    y1={proGeom.priceTop}
                    x2={hoverBar.xCenter}
                    y2={proGeom.volBottom}
                    stroke="var(--term-fg-muted)"
                    strokeWidth="1"
                    strokeDasharray="3 3"
                    strokeOpacity="0.8"
                  />
                  {cursorY !== null && hoverPrice !== null && (
                    <>
                      <line
                        x1={proGeom.plotLeft}
                        y1={cursorY}
                        x2={proGeom.plotRight}
                        y2={cursorY}
                        stroke="var(--term-fg-muted)"
                        strokeWidth="1"
                        strokeDasharray="3 3"
                        strokeOpacity="0.8"
                      />
                      <rect
                        x={proGeom.plotRight + 2}
                        y={cursorY - 9}
                        width={66}
                        height={18}
                        rx="3"
                        fill="var(--term-surface-alt)"
                        stroke="var(--term-border-strong)"
                      />
                      <text
                        x={proGeom.plotRight + 7}
                        y={cursorY + 3.5}
                        fill="var(--term-fg-bright)"
                        fontSize="10"
                        fontFamily="var(--font-jetbrains-mono), monospace"
                      >
                        {formatChartPrice(hoverPrice, precision)}
                      </text>
                    </>
                  )}
                  <rect
                    x={Math.max(
                      proGeom.plotLeft,
                      Math.min(proGeom.plotRight - 88, hoverBar.xCenter - 44)
                    )}
                    y={proGeom.viewHeight - 20}
                    width={88}
                    height={16}
                    rx="3"
                    fill="var(--term-surface-alt)"
                    stroke="var(--term-border-strong)"
                  />
                  <text
                    x={Math.max(
                      proGeom.plotLeft + 44,
                      Math.min(proGeom.plotRight - 44, hoverBar.xCenter)
                    )}
                    y={proGeom.viewHeight - 8.5}
                    textAnchor="middle"
                    fill="var(--term-fg-bright)"
                    fontSize="9.5"
                    fontFamily="var(--font-jetbrains-mono), monospace"
                  >
                    {new Date(hoverBar.candle.time).toISOString().slice(5, 16).replace('T', ' ')}
                  </text>
                </g>
              )}
            </svg>
          )
        ) : !renderedAscii || renderedAscii.rows.length === 0 ? (
          <div className="h-full flex flex-col items-center justify-center gap-1 px-4 text-center font-mono text-xs text-[var(--term-down)]">
            <span>MARKET DATA UNAVAILABLE FOR {instrument?.symbol ?? 'SYMBOL'}</span>
            <span className="text-[11px] text-[var(--term-fg-muted)]">
              {series?.error ?? 'Provider returned no valid historical candles.'}
            </span>
          </div>
        ) : (
          <div className="h-full overflow-auto px-3 py-2 font-mono text-[11px] leading-[1.2] tracking-tight">
            <div className="inline-block min-w-full">
              {renderedAscii.rows.map((row, rIdx) => (
                <div key={rIdx} className="flex items-center whitespace-pre">
                  <span className="w-[74px] shrink-0 pr-1.5 text-right text-[10px] text-[var(--term-fg-muted)] border-r border-[var(--term-border)]">
                    {row.priceLabel}
                  </span>
                  <span className="pl-1.5 select-none">
                    {row.cells.map((cell, cIdx) => (
                      <span
                        key={cIdx}
                        onMouseEnter={() => setCursorCol(cIdx)}
                        className={toneToClass(cell.tone)}
                      >
                        {cell.ch}
                      </span>
                    ))}
                  </span>
                </div>
              ))}
              <div className="flex items-center whitespace-pre border-t border-[var(--term-border)]/60 pt-0.5 mt-0.5">
                <span className="w-[74px] shrink-0 pr-1.5 text-right text-[10px] text-[var(--term-fg-muted)] border-r border-[var(--term-border)]">
                  VOL
                </span>
                <span className="pl-1.5 select-none">
                  {renderedAscii.volumeRow.map((cell, cIdx) => (
                    <span
                      key={cIdx}
                      onMouseEnter={() => setCursorCol(cIdx)}
                      className={toneToClass(cell.tone)}
                    >
                      {cell.ch}
                    </span>
                  ))}
                </span>
              </div>
              <div className="flex items-center pt-1 text-[10px] text-[var(--term-fg-muted)]">
                <span className="w-[74px] shrink-0 pr-1.5 text-right">TIME</span>
                <span className="pl-1.5">{renderedAscii.timeAxis}</span>
              </div>
            </div>
          </div>
        )}
      </div>

      {/* Streamlined Calm Technical & Regime Footer Strip */}
      <div className="border-t border-[var(--term-border)] bg-[var(--term-surface)] px-3.5 py-2 flex flex-wrap items-center justify-between gap-x-4 gap-y-1 font-mono text-[11px] tabular-nums">
        <div className="flex flex-wrap items-center gap-x-3.5 gap-y-0.5 text-[var(--term-fg-muted)]">
          <span>
            RSI{' '}
            <span
              className={
                activeIndicators?.latest.rsi14 !== null && activeIndicators?.latest.rsi14 !== undefined
                  ? activeIndicators.latest.rsi14 >= 70
                    ? 'text-[var(--term-down)] font-semibold'
                    : activeIndicators.latest.rsi14 <= 30
                    ? 'text-[var(--term-up)] font-semibold'
                    : 'text-[var(--term-fg-bright)]'
                  : 'text-[var(--term-fg-muted)]'
              }
            >
              {activeIndicators?.latest.rsi14?.toFixed(1) ?? '--'}
            </span>
          </span>
          <span aria-hidden="true">·</span>
          <span>
            Stoch{' '}
            <span className="text-[var(--term-fg)]">
              {activeIndicators?.latest.stochK !== null && activeIndicators?.latest.stochK !== undefined
                ? `${activeIndicators.latest.stochK.toFixed(0)}/${activeIndicators.latest.stochD?.toFixed(0) ?? '-'}`
                : '--'}
            </span>
          </span>
          <span aria-hidden="true">·</span>
          <span>
            ST/ADX{' '}
            <span
              className={
                activeIndicators?.latest.supertrendDir === 'UP'
                  ? 'text-[var(--term-up)]'
                  : activeIndicators?.latest.supertrendDir === 'DOWN'
                  ? 'text-[var(--term-down)]'
                  : 'text-[var(--term-fg)]'
              }
            >
              {activeIndicators?.latest.supertrendDir ?? '--'} {activeIndicators?.latest.adx14?.toFixed(0) ?? '--'}
            </span>
          </span>
          {activeIndicators?.structure.s1 !== null && activeIndicators?.structure.s1 !== undefined && (
            <>
              <span className="hidden md:inline" aria-hidden="true">·</span>
              <span className="hidden md:inline">
                S1/R1{' '}
                <span className="text-[var(--term-fg)]">
                  {formatChartPrice(activeIndicators.structure.s1, precision)}/
                  {formatChartPrice(activeIndicators.structure.r1 ?? 0, precision)}
                </span>
              </span>
            </>
          )}
        </div>

        <span className="font-semibold text-[var(--term-accent)]">
          {activeIndicators?.regime.classification ?? 'SYNCING'}
        </span>
      </div>
    </section>
  );
}
