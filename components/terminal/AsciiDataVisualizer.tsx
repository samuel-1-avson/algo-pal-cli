'use client';

import React, { useId, useMemo, useState } from 'react';
import { motion } from 'motion/react';
import { BarChart3, Check, Copy } from 'lucide-react';
import type { Candle, MarketQuote, Timeframe } from '@/lib/types';
import {
  buildAsciiPriceVisualizerModel,
  formatTerminalPrice,
} from '@/lib/terminal/ascii-price-visualizer';

export interface AsciiDataVisualizerProps {
  symbol: string;
  timeframe: Timeframe;
  candles: Candle[];
  quote: MarketQuote | null;
  strictAscii?: boolean;
  loading?: boolean;
  wsTicks?: number;
  defaultWindowBars?: 24 | 48 | 72;
  className?: string;
}

function formatUtcBarTime(ms: number, timeframe: Timeframe): string {
  const iso = new Date(ms).toISOString();
  if (timeframe === '1d') return `${iso.slice(0, 10)} UTC`;
  return `${iso.slice(5, 16).replace('T', ' ')} UTC`;
}

function formatCompactVolume(vol: number): string {
  if (!Number.isFinite(vol) || vol <= 0) return '--';
  if (vol >= 1_000_000_000) return `${(vol / 1_000_000_000).toFixed(2)}B`;
  if (vol >= 1_000_000) return `${(vol / 1_000_000).toFixed(2)}M`;
  if (vol >= 1_000) return `${(vol / 1_000).toFixed(1)}K`;
  return vol.toFixed(2);
}

export default function AsciiDataVisualizer({
  symbol,
  timeframe,
  candles,
  quote,
  strictAscii = false,
  loading = false,
  wsTicks = 0,
  defaultWindowBars = 48,
  className = '',
}: AsciiDataVisualizerProps) {
  const instanceId = useId();
  const [windowBars, setWindowBars] = useState<24 | 48 | 72>(defaultWindowBars);
  const [displayMode, setDisplayMode] = useState<'MATRIX' | 'RIBBON'>('MATRIX');
  const [showVolume, setShowVolume] = useState<boolean>(true);
  const [activeIndex, setActiveIndex] = useState<number | null>(null);
  const [copied, setCopied] = useState<boolean>(false);

  const model = useMemo(
    () =>
      buildAsciiPriceVisualizerModel({
        symbol,
        timeframe,
        candles,
        quote,
        windowBars,
        rows: 5,
        strictAscii,
      }),
    [symbol, timeframe, candles, quote, windowBars, strictAscii]
  );

  const handleCopyAscii = async () => {
    if (!model) return;
    try {
      await navigator.clipboard.writeText(model.copyableAscii);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      // Clipboard unavailable in restricted context
    }
  };

  if (loading && !model) {
    return (
      <section
        aria-label="ASCII Price History Visualizer"
        className={`rounded-xl border border-[var(--term-border)] bg-[var(--term-surface)] p-4 ${className}`}
      >
        <div className="flex items-center justify-between gap-3 mb-3">
          <div className="flex items-center gap-2">
            <BarChart3 className="h-4 w-4 text-[var(--term-accent)]" aria-hidden="true" />
            <h2 className="text-sm font-semibold text-[var(--term-fg-bright)]">
              ASCII Price History
            </h2>
            <span className="font-mono text-[11px] text-[var(--term-fg-muted)]">
              {symbol} · {timeframe}
            </span>
          </div>
          <span className="font-mono text-[11px] text-[var(--term-fg-muted)]">
            Syncing live bars...
          </span>
        </div>
        <div className="h-[138px] rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]/70 p-3 flex flex-col justify-between font-mono text-[11px] text-[var(--term-fg-muted)]">
          <span>Loading live OHLCV price history for {symbol} ({timeframe})...</span>
          <span className="tracking-widest opacity-50">
            {strictAscii ? '._-=+*#._-=+*#._-=+*#._-=+*#' : '▁▂▃▄▅▆▇█▇▆▅▄▃▂▁▂▃▄▅▆▇█▇▆▅▄▃▂'}
          </span>
        </div>
      </section>
    );
  }

  if (!model) {
    return (
      <section
        aria-label="ASCII Price History Visualizer"
        className={`rounded-xl border border-[var(--term-border)] bg-[var(--term-surface)] p-4 ${className}`}
      >
        <div className="flex items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <BarChart3 className="h-4 w-4 text-[var(--term-accent)]" aria-hidden="true" />
            <h2 className="text-sm font-semibold text-[var(--term-fg-bright)]">
              ASCII Price History
            </h2>
            <span className="font-mono text-[11px] text-[var(--term-fg-muted)]">
              {symbol} · {timeframe}
            </span>
          </div>
        </div>
        <p className="mt-3 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]/60 px-3 py-4 font-mono text-xs text-[var(--term-fg-muted)]">
          No historical OHLCV candles are currently available for {symbol} on the {timeframe} interval.
        </p>
      </section>
    );
  }

  const clampedIdx =
    activeIndex !== null && activeIndex >= 0 && activeIndex < model.columns.length
      ? activeIndex
      : model.columns.length - 1;
  const inspected = model.columns[clampedIdx];
  const isLiveTail = activeIndex === null || clampedIdx === model.columns.length - 1;
  const windowPositive = model.windowChangePct >= 0;
  const barPositive = inspected.barDeltaPct >= 0;

  return (
    <section
      aria-label="ASCII Price History Visualizer"
      data-testid="ascii-data-visualizer"
      className={`rounded-xl border border-[var(--term-border)] bg-[var(--term-surface)] overflow-hidden ${className}`}
    >
      {/* Top Toolbar: Title + Unboxed Metadata + Functional Segmented Controls */}
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 border-b border-[var(--term-border)]">
        <div className="flex flex-wrap items-baseline gap-x-2.5 gap-y-0.5 min-w-0">
          <div className="flex items-center gap-2">
            <BarChart3 className="h-4 w-4 text-[var(--term-accent)] shrink-0" aria-hidden="true" />
            <h2 className="text-sm font-semibold text-[var(--term-fg-bright)] whitespace-nowrap">
              ASCII Price History
            </h2>
          </div>
          <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-[var(--term-fg-muted)] tabular-nums">
            <span className="text-[var(--term-fg-bright)] font-semibold">{symbol}</span>
            <span aria-hidden="true">·</span>
            <span>{timeframe}</span>
            <span aria-hidden="true">·</span>
            <span>{quote?.provider ?? 'HISTORICAL'}</span>
            <span aria-hidden="true">·</span>
            <span>{model.columns.length} bars</span>
            {wsTicks > 0 && (
              <>
                <span aria-hidden="true">·</span>
                <span className="text-[var(--term-up)]">Live stream ({wsTicks} ticks)</span>
              </>
            )}
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2 shrink-0">
          {/* Display Style Switcher: Multi-Row Matrix vs Single-Line Block Ribbon */}
          <div
            className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
            role="group"
            aria-label="ASCII display mode"
          >
            {(
              [
                { id: 'MATRIX', label: 'Matrix' },
                { id: 'RIBBON', label: 'Ribbon' },
              ] as const
            ).map((opt) => {
              const active = displayMode === opt.id;
              return (
                <button
                  key={opt.id}
                  type="button"
                  onClick={() => setDisplayMode(opt.id)}
                  aria-pressed={active}
                  className={`relative rounded-md px-2 py-0.5 font-mono text-[11px] cursor-pointer transition-colors whitespace-nowrap shrink-0 ${
                    active
                      ? 'text-[var(--term-fg-bright)] font-semibold'
                      : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId={`ascii-vis-mode-${instanceId}`}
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

          {/* Window Bar Count Switcher */}
          <div
            className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
            role="group"
            aria-label="Price history window length"
          >
            {([24, 48, 72] as const).map((bars) => {
              const active = windowBars === bars;
              return (
                <button
                  key={bars}
                  type="button"
                  onClick={() => {
                    setWindowBars(bars);
                    setActiveIndex(null);
                  }}
                  aria-pressed={active}
                  className={`relative rounded-md px-2 py-0.5 font-mono text-[11px] cursor-pointer transition-colors whitespace-nowrap shrink-0 ${
                    active
                      ? 'text-[var(--term-fg-bright)] font-semibold'
                      : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId={`ascii-vis-win-${instanceId}`}
                      transition={{ type: 'spring', stiffness: 460, damping: 34 }}
                      className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                      aria-hidden="true"
                    />
                  )}
                  <span className="relative z-10">{bars}B</span>
                </button>
              );
            })}
          </div>

          {/* Volume Sub-Row Toggle */}
          <button
            type="button"
            onClick={() => setShowVolume((v) => !v)}
            aria-pressed={showVolume}
            className={`rounded-lg border px-2.5 py-1 font-mono text-[11px] transition-colors cursor-pointer whitespace-nowrap shrink-0 ${
              showVolume
                ? 'border-[var(--term-border-strong)] bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)]'
                : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
            }`}
          >
            Vol {showVolume ? 'On' : 'Off'}
          </button>

          {/* Copy Plain-Text ASCII Snapshot */}
          <button
            type="button"
            onClick={() => void handleCopyAscii()}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 font-mono text-[11px] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer whitespace-nowrap shrink-0"
          >
            {copied ? (
              <>
                <Check className="h-3 w-3 text-[var(--term-up)]" aria-hidden="true" />
                <span className="text-[var(--term-up)]">Copied</span>
              </>
            ) : (
              <>
                <Copy className="h-3 w-3" aria-hidden="true" />
                <span>Copy ASCII</span>
              </>
            )}
          </button>
        </div>
      </div>

      {/* Main Terminal Plot Canvas */}
      <div className="bg-[var(--term-bg)]/80 px-4 py-3 space-y-2.5">
        {/* Live / Scrubbed Bar Telemetry Line */}
        <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 font-mono text-[11px] tabular-nums">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5">
            <span className="text-[var(--term-fg-bright)] font-semibold text-sm">
              {formatTerminalPrice(inspected.close)}
            </span>
            <span
              className={
                windowPositive ? 'text-[var(--term-up)] font-medium' : 'text-[var(--term-down)] font-medium'
              }
            >
              {windowPositive ? 'UP' : 'DN'} {windowPositive ? '+' : ''}
              {model.windowChangePct.toFixed(2)}% ({model.columns.length}B)
            </span>
            <span className="text-[var(--term-fg-muted)]">
              {isLiveTail ? 'Latest bar' : `Bar #${inspected.index + 1}`}:{' '}
              <span className="text-[var(--term-fg)]">{formatUtcBarTime(inspected.time, timeframe)}</span>
            </span>
          </div>

          <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[var(--term-fg-muted)]">
            <span>
              O <span className="text-[var(--term-fg)]">{formatTerminalPrice(inspected.open)}</span>
            </span>
            <span>
              H <span className="text-[var(--term-up)]">{formatTerminalPrice(inspected.high)}</span>
            </span>
            <span>
              L <span className="text-[var(--term-down)]">{formatTerminalPrice(inspected.low)}</span>
            </span>
            <span>
              C <span className="text-[var(--term-fg-bright)]">{formatTerminalPrice(inspected.close)}</span>
            </span>
            <span className={barPositive ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'}>
              {barPositive ? '+' : ''}
              {inspected.barDeltaPct.toFixed(2)}%
            </span>
            <span>
              V <span className="text-[var(--term-info)]">{formatCompactVolume(inspected.volume)}</span>
            </span>
          </div>
        </div>

        {/* Interactive Block Character Plot */}
        {displayMode === 'MATRIX' ? (
          <div
            className="overflow-x-auto rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-3 py-2.5"
            onMouseLeave={() => setActiveIndex(null)}
          >
            <div className="inline-flex min-w-full items-stretch gap-3">
              {/* Aligned Y-Axis Price Scale */}
              <div
                aria-hidden="true"
                className="flex flex-col justify-between pr-2.5 border-r border-[var(--term-border)] font-mono text-[10px] leading-[1.35] text-[var(--term-fg-muted)] text-right tabular-nums select-none shrink-0"
              >
                {model.yAxisLabels.map((lbl, idx) => (
                  <span key={`y-${idx}`}>{lbl}</span>
                ))}
                {showVolume && (
                  <span className="pt-1.5 mt-1 border-t border-[var(--term-border)]/70 text-[var(--term-info)]">
                    VOL
                  </span>
                )}
              </div>

              {/* Interactive Multi-Row Block Columns */}
              <div
                role="list"
                aria-label={`${symbol} real-time ASCII price history bars`}
                className="flex-1 flex items-end justify-between gap-[1px] min-w-max"
              >
                {model.columns.map((col) => {
                  const isSelected = clampedIdx === col.index;
                  const isTail = col.index === model.columns.length - 1;
                  const toneClass = col.isUp ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]';
                  return (
                    <button
                      key={`${col.time}-${col.index}`}
                      type="button"
                      role="listitem"
                      aria-label={`Bar ${col.index + 1}, ${formatUtcBarTime(col.time, timeframe)}, close ${formatTerminalPrice(col.close)}`}
                      onMouseEnter={() => setActiveIndex(col.index)}
                      onFocus={() => setActiveIndex(col.index)}
                      onClick={() => setActiveIndex(col.index)}
                      className={`group flex flex-col items-center rounded-sm px-[1px] font-mono text-[13px] leading-[1.08] cursor-crosshair focus-visible:outline-1 focus-visible:outline-[var(--term-accent)] transition-colors ${
                        isSelected ? 'bg-[var(--term-surface-alt)]' : 'hover:bg-[var(--term-surface-alt)]/60'
                      }`}
                    >
                      {col.rowChars.map((ch, rowIdx) => (
                        <span
                          key={rowIdx}
                          className={`block w-[1ch] text-center select-none ${
                            ch === ' ' ? 'opacity-0' : toneClass
                          } ${isTail && ch !== ' ' ? 'brightness-110' : ''}`}
                        >
                          {ch === ' ' ? '·' : ch}
                        </span>
                      ))}
                      {showVolume && (
                        <span
                          className={`block w-[1ch] text-center pt-1.5 mt-1 border-t border-[var(--term-border)]/70 text-[11px] leading-none select-none ${
                            isSelected ? 'text-[var(--term-fg-bright)]' : 'text-[var(--term-info)]/80'
                          }`}
                        >
                          {col.volumeChar}
                        </span>
                      )}
                    </button>
                  );
                })}
              </div>
            </div>
          </div>
        ) : (
          /* High-Density Single-Row Block Ribbon View (▁▂▃▄▅▆▇█) */
          <div
            className="overflow-x-auto rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-3 py-3"
            onMouseLeave={() => setActiveIndex(null)}
          >
            <div className="flex items-center justify-between font-mono text-[10px] text-[var(--term-fg-muted)] mb-2 tabular-nums">
              <span>{formatUtcBarTime(model.columns[0].time, timeframe)}</span>
              <span>
                Lo {formatTerminalPrice(model.minPrice)} · Mid {formatTerminalPrice(model.midPrice)} · Hi{' '}
                {formatTerminalPrice(model.maxPrice)}
              </span>
              <span>{formatUtcBarTime(model.columns[model.columns.length - 1].time, timeframe)}</span>
            </div>

            <div
              role="list"
              aria-label={`${symbol} compact ASCII block ribbon`}
              className="flex items-end justify-between gap-[1px] min-w-max py-1"
            >
              {model.columns.map((col) => {
                const isSelected = clampedIdx === col.index;
                const toneClass = col.isUp ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]';
                return (
                  <button
                    key={`rib-${col.time}-${col.index}`}
                    type="button"
                    role="listitem"
                    aria-label={`Bar ${col.index + 1}, close ${formatTerminalPrice(col.close)}`}
                    onMouseEnter={() => setActiveIndex(col.index)}
                    onFocus={() => setActiveIndex(col.index)}
                    onClick={() => setActiveIndex(col.index)}
                    className={`flex flex-col items-center rounded-sm px-[1px] cursor-crosshair focus-visible:outline-1 focus-visible:outline-[var(--term-accent)] transition-colors ${
                      isSelected ? 'bg-[var(--term-surface-alt)]' : 'hover:bg-[var(--term-surface-alt)]/60'
                    }`}
                  >
                    <span className={`font-mono text-xl sm:text-2xl leading-none select-none ${toneClass}`}>
                      {col.sparkChar}
                    </span>
                    {showVolume && (
                      <span className="mt-1.5 font-mono text-[11px] leading-none text-[var(--term-info)]/80 select-none">
                        {col.volumeChar}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          </div>
        )}

        {/* Footer Telemetry Strip (Quiet unboxed metadata) */}
        <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 pt-0.5 font-mono text-[11px] text-[var(--term-fg-muted)] tabular-nums">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5">
            <span>
              High <span className="text-[var(--term-fg-bright)]">{formatTerminalPrice(model.maxPrice)}</span>
            </span>
            <span aria-hidden="true">·</span>
            <span>
              Low <span className="text-[var(--term-fg-bright)]">{formatTerminalPrice(model.minPrice)}</span>
            </span>
            <span aria-hidden="true">·</span>
            <span>
              Mean <span className="text-[var(--term-fg)]">{formatTerminalPrice(model.meanPrice)}</span>
            </span>
            <span aria-hidden="true">·</span>
            <span>
              Range <span className="text-[var(--term-fg)]">{model.rangePct.toFixed(2)}%</span>
            </span>
          </div>
          <span className="text-[10px]">
            Hover or focus any block column ({strictAscii ? '._-=+*#' : '▁▂▃▄▅▆▇█'}) to inspect OHLCV
          </span>
        </div>
      </div>
    </section>
  );
}
