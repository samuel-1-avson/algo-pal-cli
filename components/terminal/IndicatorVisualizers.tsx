'use client';

import React, { useMemo, useState } from 'react';
import { motion } from 'motion/react';
import { Activity } from 'lucide-react';
import type { Candle, IndicatorSnapshot, Timeframe } from '@/lib/types';
import {
  buildIndicatorVisualizerSeries,
  renderAsciiOscillatorSparkline,
} from '@/lib/quant/visualizer-data';
import { renderAsciiProgressBar } from '@/lib/terminal/ascii-art';

interface IndicatorVisualizersProps {
  symbol: string;
  timeframe: Timeframe;
  candles: Candle[];
  indicators: IndicatorSnapshot | null;
  strictAscii: boolean;
}

function formatUtcShort(ms: number): string {
  return new Date(ms).toISOString().slice(5, 16).replace('T', ' ') + ' UTC';
}

function buildPolyline(
  values: (number | null)[],
  width: number,
  height: number,
  minVal: number,
  maxVal: number
): string {
  const span = Math.max(1e-9, maxVal - minVal);
  const n = values.length;
  if (n < 2) return '';
  const pts: string[] = [];
  for (let i = 0; i < n; i++) {
    const v = values[i];
    if (v === null || !Number.isFinite(v)) continue;
    const x = (i / (n - 1)) * width;
    const clamped = Math.max(minVal, Math.min(maxVal, v));
    const y = height - ((clamped - minVal) / span) * (height - 8) - 4;
    pts.push(`${x.toFixed(1)},${y.toFixed(1)}`);
  }
  return pts.join(' ');
}

export default function IndicatorVisualizers({
  symbol,
  timeframe,
  candles,
  indicators,
  strictAscii,
}: IndicatorVisualizersProps) {
  const [windowBars, setWindowBars] = useState<30 | 60 | 100>(60);
  const [renderMode, setRenderMode] = useState<'SVG' | 'ASCII'>('SVG');
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const useAsciiPlot = strictAscii || renderMode === 'ASCII';

  const bundle = useMemo(
    () => buildIndicatorVisualizerSeries(candles, indicators, windowBars),
    [candles, indicators, windowBars]
  );

  if (!bundle) {
    return (
      <div className="rounded-xl border border-[var(--term-border)] bg-[var(--term-surface)] p-5 text-xs text-[var(--term-fg-muted)]">
        Loading live OHLCV candles for <span className="font-mono text-[var(--term-fg-bright)]">{symbol}</span> ({timeframe}) to compute causal indicators...
      </div>
    );
  }

  const activeIdx =
    hoverIdx !== null && hoverIdx >= 0 && hoverIdx < bundle.barCount
      ? hoverIdx
      : bundle.barCount - 1;

  const rsiPoint = bundle.rsi.points[activeIdx];
  const macdPoint = bundle.macd.points[activeIdx];
  const stochPoint = bundle.stoch.points[activeIdx];
  const volPoint = bundle.volFlow.points[activeIdx];

  const handlePointerMove = (e: React.MouseEvent<SVGSVGElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width <= 0) return;
    const rel = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
    const idx = Math.min(bundle.barCount - 1, Math.round(rel * (bundle.barCount - 1)));
    setHoverIdx(idx);
  };

  const handlePointerLeave = () => setHoverIdx(null);

  const macdVals = bundle.macd.points
    .flatMap((p) => [p.macd, p.signal, p.hist])
    .filter((v): v is number => v !== null && Number.isFinite(v));
  const macdAbsMax = Math.max(1e-6, ...macdVals.map((v) => Math.abs(v)));

  const atrVals = bundle.volFlow.points
    .map((p) => p.atrPct)
    .filter((v): v is number => v !== null && Number.isFinite(v));
  const atrMin = atrVals.length > 0 ? Math.min(...atrVals) * 0.85 : 0;
  const atrMax = atrVals.length > 0 ? Math.max(...atrVals) * 1.1 : 1;

  const W = 280;
  const H = 82;
  const hoverX = bundle.barCount > 1 ? (activeIdx / (bundle.barCount - 1)) * W : W;

  const rsiPoly = buildPolyline(bundle.rsi.points.map((p) => p.value), W, H, 0, 100);
  const macdLinePoly = buildPolyline(bundle.macd.points.map((p) => p.macd), W, H, -macdAbsMax, macdAbsMax);
  const macdSigPoly = buildPolyline(bundle.macd.points.map((p) => p.signal), W, H, -macdAbsMax, macdAbsMax);
  const stochKPoly = buildPolyline(bundle.stoch.points.map((p) => p.k), W, H, 0, 100);
  const stochDPoly = buildPolyline(bundle.stoch.points.map((p) => p.d), W, H, 0, 100);
  const atrPoly = buildPolyline(bundle.volFlow.points.map((p) => p.atrPct), W, H, atrMin, atrMax);

  const rsiTone =
    bundle.rsi.zone === 'OVERBOUGHT'
      ? 'text-[var(--term-down)]'
      : bundle.rsi.zone === 'OVERSOLD'
      ? 'text-[var(--term-up)]'
      : 'text-[var(--term-fg-bright)]';

  const macdTone =
    bundle.macd.bias === 'BULLISH'
      ? 'text-[var(--term-up)]'
      : bundle.macd.bias === 'BEARISH'
      ? 'text-[var(--term-down)]'
      : 'text-[var(--term-fg-muted)]';

  const stochTone =
    bundle.stoch.zone === 'OVERBOUGHT'
      ? 'text-[var(--term-down)]'
      : bundle.stoch.zone === 'OVERSOLD'
      ? 'text-[var(--term-up)]'
      : 'text-[var(--term-fg-bright)]';

  const cardMotion = (delay: number) => ({
    initial: { opacity: 0, y: 6 },
    animate: { opacity: 1, y: 0 },
    transition: { duration: 0.22, delay, ease: [0.16, 1, 0.3, 1] as const },
  });

  return (
    <section
      aria-label="Technical Indicator Visualizers"
      className="rounded-xl border border-[var(--term-border)] bg-[var(--term-surface)] p-4 space-y-3.5"
    >
      {/* Calm Editorial Section Header */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-baseline gap-2.5">
          <div className="flex items-center gap-2">
            <Activity className="h-4 w-4 text-[var(--term-accent)]" aria-hidden="true" />
            <h3 className="text-sm font-semibold tracking-tight text-[var(--term-fg-bright)]">
              Technical Indicator Visualizers
            </h3>
          </div>
          <span className="text-xs text-[var(--term-fg-muted)]">
            <span className="font-mono text-[var(--term-fg)]">{symbol}</span> · {timeframe} ·{' '}
            {hoverIdx !== null && rsiPoint
              ? formatUtcShort(rsiPoint.time)
              : `Trailing ${bundle.barCount} causal bars · hover to inspect`}
          </span>
        </div>

        {/* Spring-animated Render Mode & Window Controls */}
        <div className="flex items-center gap-2">
          <div
            className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
            role="group"
            aria-label="Visualizer Plot Mode"
          >
            {(['SVG', 'ASCII'] as const).map((m) => {
              const active = (useAsciiPlot ? 'ASCII' : 'SVG') === m;
              return (
                <button
                  key={m}
                  type="button"
                  onClick={() => setRenderMode(m)}
                  aria-pressed={active}
                  className={`relative rounded-md px-2 py-1 font-mono text-[11px] transition-colors cursor-pointer ${
                    active ? 'text-[var(--term-fg-bright)] font-semibold' : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId="viz-mode-pill"
                      transition={{ type: 'spring', stiffness: 460, damping: 34 }}
                      className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                      aria-hidden="true"
                    />
                  )}
                  <span className="relative z-10">{m}</span>
                </button>
              );
            })}
          </div>

          <div
            className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
            role="group"
            aria-label="Indicator Window Size"
          >
            {([30, 60, 100] as const).map((w) => {
              const active = windowBars === w;
              return (
                <button
                  key={w}
                  type="button"
                  onClick={() => setWindowBars(w)}
                  aria-pressed={active}
                  className={`relative rounded-md px-2.5 py-1 font-mono text-[11px] transition-colors cursor-pointer ${
                    active ? 'text-[var(--term-fg-bright)] font-semibold' : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId="viz-window-pill"
                      transition={{ type: 'spring', stiffness: 460, damping: 34 }}
                      className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                      aria-hidden="true"
                    />
                  )}
                  <span className="relative z-10">{w}B</span>
                </button>
              );
            })}
          </div>
        </div>
      </div>

      {/* 4 Synchronized Visualizer Cards */}
      <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-4 gap-3">
        {/* 1. RSI (14) */}
        <motion.div
          {...cardMotion(0)}
          className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 space-y-2"
        >
          <div className="flex items-baseline justify-between gap-2">
            <span className="text-xs font-semibold text-[var(--term-fg-bright)]">RSI (14)</span>
            <span className={`font-mono text-xs font-semibold ${rsiTone}`}>
              {rsiPoint?.value !== null && rsiPoint?.value !== undefined ? rsiPoint.value.toFixed(1) : '--'}
              <span className="ml-1.5 font-sans text-[11px] font-normal text-[var(--term-fg-muted)]">
                {bundle.rsi.zone.toLowerCase()}
              </span>
            </span>
          </div>

          {useAsciiPlot ? (
            <pre className="font-mono text-[10.5px] leading-[1.45] text-[var(--term-accent)] overflow-x-auto rounded bg-[var(--term-surface)]/50 p-2 h-[82px] flex flex-col justify-center">
              {`70 ┤${renderAsciiOscillatorSparkline(bundle.rsi.points.map((p) => p.value), 24, 0, 100, strictAscii)}│\n30 ┤${renderAsciiProgressBar(rsiPoint?.value ?? 50, 0, 100, 18, strictAscii)} ${rsiPoint?.value !== null && rsiPoint?.value !== undefined ? rsiPoint.value.toFixed(1) : '--'}`}
            </pre>
          ) : (
            <svg
              viewBox={`0 0 ${W} ${H}`}
              className="w-full h-[82px] block rounded bg-[var(--term-surface)]/50 cursor-crosshair"
              onMouseMove={handlePointerMove}
              onMouseLeave={handlePointerLeave}
              role="img"
              aria-label={`RSI 14 chart for ${symbol}`}
            >
              <line x1={0} y1={H * 0.3} x2={W} y2={H * 0.3} stroke="var(--term-down)" strokeOpacity="0.35" strokeDasharray="3 3" />
              <line x1={0} y1={H * 0.5} x2={W} y2={H * 0.5} stroke="var(--term-border-strong)" strokeOpacity="0.5" strokeDasharray="2 4" />
              <line x1={0} y1={H * 0.7} x2={W} y2={H * 0.7} stroke="var(--term-up)" strokeOpacity="0.35" strokeDasharray="3 3" />
              {rsiPoly && <polyline fill="none" stroke="var(--term-accent)" strokeWidth="1.75" points={rsiPoly} />}
              {hoverIdx !== null && (
                <line x1={hoverX} y1={0} x2={hoverX} y2={H} stroke="var(--term-fg-bright)" strokeOpacity="0.4" />
              )}
            </svg>
          )}
          <div className="flex justify-between text-[11px] text-[var(--term-fg-muted)]">
            <span>Thresholds 70 / 30</span>
            <span className="font-mono text-[10px]">rsi_14</span>
          </div>
        </motion.div>

        {/* 2. MACD (12/26/9) */}
        <motion.div
          {...cardMotion(0.035)}
          className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 space-y-2"
        >
          <div className="flex items-baseline justify-between gap-2">
            <span className="text-xs font-semibold text-[var(--term-fg-bright)]">MACD (12, 26, 9)</span>
            <span className={`font-mono text-xs font-semibold ${macdTone}`}>
              {macdPoint?.hist !== null && macdPoint?.hist !== undefined
                ? `${macdPoint.hist >= 0 ? '+' : ''}${macdPoint.hist.toFixed(2)}`
                : '--'}
              <span className="ml-1.5 font-sans text-[11px] font-normal text-[var(--term-fg-muted)]">
                {bundle.macd.bias.toLowerCase()}
              </span>
            </span>
          </div>

          {useAsciiPlot ? (
            <pre className="font-mono text-[10.5px] leading-[1.45] text-[var(--term-info)] overflow-x-auto rounded bg-[var(--term-surface)]/50 p-2 h-[82px] flex flex-col justify-center">
              {`H+ ┤${renderAsciiOscillatorSparkline(bundle.macd.points.map((p) => p.hist), 24, -macdAbsMax, macdAbsMax, strictAscii)}│\n00 ┤${renderAsciiProgressBar(macdPoint?.hist ?? 0, -macdAbsMax, macdAbsMax, 18, strictAscii)} ${bundle.macd.bias.slice(0, 4)}`}
            </pre>
          ) : (
            <svg
              viewBox={`0 0 ${W} ${H}`}
              className="w-full h-[82px] block rounded bg-[var(--term-surface)]/50 cursor-crosshair"
              onMouseMove={handlePointerMove}
              onMouseLeave={handlePointerLeave}
              role="img"
              aria-label={`MACD histogram and signal chart for ${symbol}`}
            >
              <line x1={0} y1={H / 2} x2={W} y2={H / 2} stroke="var(--term-border-strong)" strokeWidth="1" />
              {bundle.macd.points.map((pt, idx) => {
                if (pt.hist === null || !Number.isFinite(pt.hist)) return null;
                const barW = Math.max(1.8, W / bundle.barCount - 1);
                const x = (idx / Math.max(1, bundle.barCount - 1)) * (W - barW);
                const normH = (Math.abs(pt.hist) / macdAbsMax) * (H / 2 - 4);
                const y = pt.hist >= 0 ? H / 2 - normH : H / 2;
                return (
                  <rect
                    key={pt.time}
                    x={x}
                    y={y}
                    width={barW}
                    height={Math.max(1, normH)}
                    fill={pt.hist >= 0 ? 'var(--term-up)' : 'var(--term-down)'}
                    fillOpacity="0.55"
                  />
                );
              })}
              {macdLinePoly && <polyline fill="none" stroke="var(--term-info)" strokeWidth="1.5" points={macdLinePoly} />}
              {macdSigPoly && <polyline fill="none" stroke="var(--term-warn)" strokeWidth="1.25" strokeDasharray="2 2" points={macdSigPoly} />}
              {hoverIdx !== null && (
                <line x1={hoverX} y1={0} x2={hoverX} y2={H} stroke="var(--term-fg-bright)" strokeOpacity="0.4" />
              )}
            </svg>
          )}
          <div className="flex justify-between font-mono text-[10px] text-[var(--term-fg-muted)]">
            <span>
              M {macdPoint?.macd !== null && macdPoint?.macd !== undefined ? macdPoint.macd.toFixed(2) : '--'} · S{' '}
              {macdPoint?.signal !== null && macdPoint?.signal !== undefined ? macdPoint.signal.toFixed(2) : '--'}
            </span>
            <span>macd_hist</span>
          </div>
        </motion.div>

        {/* 3. Stochastic %K/%D */}
        <motion.div
          {...cardMotion(0.07)}
          className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 space-y-2"
        >
          <div className="flex items-baseline justify-between gap-2">
            <span className="text-xs font-semibold text-[var(--term-fg-bright)]">Stochastic %K/%D</span>
            <span className={`font-mono text-xs font-semibold ${stochTone}`}>
              {stochPoint?.k !== null && stochPoint?.k !== undefined ? stochPoint.k.toFixed(0) : '--'}/
              {stochPoint?.d !== null && stochPoint?.d !== undefined ? stochPoint.d.toFixed(0) : '--'}
              <span className="ml-1.5 font-sans text-[11px] font-normal text-[var(--term-fg-muted)]">
                {bundle.stoch.zone.toLowerCase()}
              </span>
            </span>
          </div>

          {useAsciiPlot ? (
            <pre className="font-mono text-[10.5px] leading-[1.45] text-[var(--term-up)] overflow-x-auto rounded bg-[var(--term-surface)]/50 p-2 h-[82px] flex flex-col justify-center">
              {`%K ┤${renderAsciiOscillatorSparkline(bundle.stoch.points.map((p) => p.k), 24, 0, 100, strictAscii)}│\n%D ┤${renderAsciiProgressBar(stochPoint?.k ?? 50, 0, 100, 18, strictAscii)} ${stochPoint?.k !== null && stochPoint?.k !== undefined ? stochPoint.k.toFixed(0) : '--'}`}
            </pre>
          ) : (
            <svg
              viewBox={`0 0 ${W} ${H}`}
              className="w-full h-[82px] block rounded bg-[var(--term-surface)]/50 cursor-crosshair"
              onMouseMove={handlePointerMove}
              onMouseLeave={handlePointerLeave}
              role="img"
              aria-label={`Stochastic oscillator chart for ${symbol}`}
            >
              <line x1={0} y1={H * 0.2} x2={W} y2={H * 0.2} stroke="var(--term-down)" strokeOpacity="0.35" strokeDasharray="3 3" />
              <line x1={0} y1={H * 0.8} x2={W} y2={H * 0.8} stroke="var(--term-up)" strokeOpacity="0.35" strokeDasharray="3 3" />
              {stochKPoly && <polyline fill="none" stroke="var(--term-up)" strokeWidth="1.6" points={stochKPoly} />}
              {stochDPoly && <polyline fill="none" stroke="var(--term-warn)" strokeWidth="1.25" strokeDasharray="2 2" points={stochDPoly} />}
              {hoverIdx !== null && (
                <line x1={hoverX} y1={0} x2={hoverX} y2={H} stroke="var(--term-fg-bright)" strokeOpacity="0.4" />
              )}
            </svg>
          )}
          <div className="flex justify-between font-mono text-[10px] text-[var(--term-fg-muted)]">
            <span>CCI {bundle.stoch.latestCci !== null ? bundle.stoch.latestCci.toFixed(0) : '--'}</span>
            <span>W%R {bundle.stoch.latestWillR !== null ? bundle.stoch.latestWillR.toFixed(0) : '--'}</span>
          </div>
        </motion.div>

        {/* 4. Volatility & Flow */}
        <motion.div
          {...cardMotion(0.105)}
          className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 space-y-2"
        >
          <div className="flex items-baseline justify-between gap-2">
            <span className="text-xs font-semibold text-[var(--term-fg-bright)]">Volatility &amp; Flow</span>
            <span className="font-mono text-xs font-semibold text-[var(--term-info)]">
              {volPoint?.atrPct !== null && volPoint?.atrPct !== undefined ? `${volPoint.atrPct.toFixed(2)}%` : '--'}
              <span className="ml-1.5 font-mono text-[10px] font-normal text-[var(--term-fg-muted)]">
                ADX {bundle.volFlow.latestAdx !== null ? bundle.volFlow.latestAdx.toFixed(0) : '--'}
              </span>
            </span>
          </div>

          {useAsciiPlot ? (
            <pre className="font-mono text-[10.5px] leading-[1.45] text-[var(--term-warn)] overflow-x-auto rounded bg-[var(--term-surface)]/50 p-2 h-[82px] flex flex-col justify-center">
              {`AT ┤${renderAsciiOscillatorSparkline(bundle.volFlow.points.map((p) => p.atrPct), 24, atrMin, atrMax, strictAscii)}│\nMF ┤${renderAsciiProgressBar(volPoint?.cmf ?? 0, -0.5, 0.5, 18, strictAscii)} ${bundle.volFlow.supertrendDir ?? '--'}`}
            </pre>
          ) : (
            <svg
              viewBox={`0 0 ${W} ${H}`}
              className="w-full h-[82px] block rounded bg-[var(--term-surface)]/50 cursor-crosshair"
              onMouseMove={handlePointerMove}
              onMouseLeave={handlePointerLeave}
              role="img"
              aria-label={`ATR volatility and CMF money flow chart for ${symbol}`}
            >
              {bundle.volFlow.points.map((pt, idx) => {
                if (pt.cmf === null || !Number.isFinite(pt.cmf)) return null;
                const barW = Math.max(1.8, W / bundle.barCount - 1);
                const x = (idx / Math.max(1, bundle.barCount - 1)) * (W - barW);
                const clamped = Math.max(-0.5, Math.min(0.5, pt.cmf));
                const h = Math.abs(clamped) * (H * 0.7);
                const y = clamped >= 0 ? H / 2 - h : H / 2;
                return (
                  <rect
                    key={pt.time}
                    x={x}
                    y={y}
                    width={barW}
                    height={Math.max(1, h)}
                    fill={clamped >= 0 ? 'var(--term-up)' : 'var(--term-down)'}
                    fillOpacity="0.28"
                  />
                );
              })}
              {atrPoly && <polyline fill="none" stroke="var(--term-info)" strokeWidth="1.7" points={atrPoly} />}
              {hoverIdx !== null && (
                <line x1={hoverX} y1={0} x2={hoverX} y2={H} stroke="var(--term-fg-bright)" strokeOpacity="0.4" />
              )}
            </svg>
          )}
          <div className="flex justify-between font-mono text-[10px] text-[var(--term-fg-muted)]">
            <span>
              CMF {volPoint?.cmf !== null && volPoint?.cmf !== undefined ? volPoint.cmf.toFixed(2) : '--'} · MFI{' '}
              {bundle.volFlow.latestMfi !== null ? bundle.volFlow.latestMfi.toFixed(0) : '--'}
            </span>
            <span>
              ST {bundle.volFlow.supertrendDir ?? '--'} · {bundle.volFlow.ichimokuBias.slice(0, 4)}
            </span>
          </div>
        </motion.div>
      </div>
    </section>
  );
}
