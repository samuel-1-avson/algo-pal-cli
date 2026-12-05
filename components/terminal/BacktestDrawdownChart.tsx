'use client';

import React, { useMemo, useState } from 'react';
import { Activity, BarChart3, Terminal } from 'lucide-react';
import type { BacktestResult, BacktestTrade } from '@/lib/types';

interface BacktestDrawdownChartProps {
  equityCurve: BacktestResult['equityCurve'];
  trades: BacktestTrade[];
  initialCapital: number;
  maxDrawdownPct: number;
  strategyName: string;
}

type ChartViewMode = 'COMBINED' | 'DRAWDOWN' | 'ASCII';

function formatUtcShort(ms: number): string {
  const d = new Date(ms);
  const mm = String(d.getUTCMonth() + 1).padStart(2, '0');
  const dd = String(d.getUTCDate()).padStart(2, '0');
  const hh = String(d.getUTCHours()).padStart(2, '0');
  const mi = String(d.getUTCMinutes()).padStart(2, '0');
  return `${mm}-${dd} ${hh}:${mi}`;
}

function formatUsdCompact(value: number): string {
  const abs = Math.abs(value);
  const sign = value < 0 ? '-' : '';
  if (abs >= 1_000_000) return `${sign}$${(abs / 1_000_000).toFixed(2)}M`;
  if (abs >= 10_000) return `${sign}$${(abs / 1_000).toFixed(1)}k`;
  return `${sign}$${abs.toFixed(0)}`;
}

function renderAsciiDrawdownProfile(
  equityCurve: BacktestResult['equityCurve'],
  width = 68,
  rows = 7
): string {
  if (equityCurve.length === 0) return 'No drawdown points available.';
  const maxDd = Math.max(0.5, ...equityCurve.map((p) => p.drawdownPct));
  const sampled: number[] = [];
  for (let x = 0; x < width; x++) {
    const idx = Math.min(
      equityCurve.length - 1,
      Math.floor((x / Math.max(1, width - 1)) * (equityCurve.length - 1))
    );
    sampled.push(equityCurve[idx].drawdownPct);
  }

  const lines: string[] = [];
  const topBorder = `+--------+${'-'.repeat(width + 2)}+`;
  lines.push(topBorder);
  for (let r = 0; r < rows; r++) {
    const threshold = (r / Math.max(1, rows - 1)) * maxDd;
    const label = `${r === 0 ? ' 0.00%' : `-${threshold.toFixed(2)}%`}`.padStart(6, ' ');
    let bar = '';
    for (let x = 0; x < width; x++) {
      const dd = sampled[x];
      if (r === 0) {
        bar += dd <= 0.01 ? '=' : '.';
      } else if (dd >= threshold) {
        bar += '#';
      } else {
        bar += ' ';
      }
    }
    lines.push(`| ${label} | ${bar} |`);
  }
  lines.push(topBorder);
  const startLbl = formatUtcShort(equityCurve[0].time);
  const endLbl = formatUtcShort(equityCurve[equityCurve.length - 1].time);
  const gap = Math.max(1, width - startLbl.length - endLbl.length);
  lines.push(`| UTC    | ${startLbl}${' '.repeat(gap)}${endLbl} |`);
  lines.push(topBorder);
  return lines.join('\n');
}

export default function BacktestDrawdownChart({
  equityCurve,
  trades,
  initialCapital,
  maxDrawdownPct,
  strategyName,
}: BacktestDrawdownChartProps) {
  const [viewMode, setViewMode] = useState<ChartViewMode>('COMBINED');
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);

  const chartMath = useMemo(() => {
    const n = equityCurve.length;
    if (n < 2) return null;

    const svgW = 960;
    const padL = 68;
    const padR = 20;
    const plotW = svgW - padL - padR;

    const eqTop = 22;
    const eqH = 152;
    const eqBottom = eqTop + eqH;

    const ddTop = viewMode === 'DRAWDOWN' ? 24 : 204;
    const ddH = viewMode === 'DRAWDOWN' ? 248 : 126;
    const ddBottom = ddTop + ddH;
    const svgH = ddBottom + 32;

    let minEq = Infinity;
    let maxEq = -Infinity;
    let maxDd = 0.5;
    let maxDdIdx = 0;
    let peakEqIdx = 0;

    for (let i = 0; i < n; i++) {
      const pt = equityCurve[i];
      if (pt.equity < minEq) minEq = pt.equity;
      if (pt.equity > maxEq) {
        maxEq = pt.equity;
        peakEqIdx = i;
      }
      if (pt.benchmark < minEq) minEq = pt.benchmark;
      if (pt.benchmark > maxEq) maxEq = pt.benchmark;
      if (pt.drawdownPct > maxDd) {
        maxDd = pt.drawdownPct;
        maxDdIdx = i;
      }
    }

    const eqPad = Math.max(initialCapital * 0.005, (maxEq - minEq) * 0.08);
    const yMinEq = minEq - eqPad;
    const yMaxEq = maxEq + eqPad;
    const yRangeEq = Math.max(1, yMaxEq - yMinEq);
    const ddAxisMax = Math.max(0.5, maxDd * 1.15);

    const xAt = (idx: number) => padL + (idx / Math.max(1, n - 1)) * plotW;
    const yEqAt = (val: number) => eqBottom - ((val - yMinEq) / yRangeEq) * eqH;
    const yDdAt = (dd: number) => ddTop + (Math.max(0, dd) / ddAxisMax) * ddH;

    const eqPoints: string[] = [];
    const bmPoints: string[] = [];
    const ddPoints: string[] = [];

    for (let i = 0; i < n; i++) {
      const x = xAt(i).toFixed(2);
      eqPoints.push(`${x},${yEqAt(equityCurve[i].equity).toFixed(2)}`);
      bmPoints.push(`${x},${yEqAt(equityCurve[i].benchmark).toFixed(2)}`);
      ddPoints.push(`${x},${yDdAt(equityCurve[i].drawdownPct).toFixed(2)}`);
    }

    const eqLinePath = `M ${eqPoints.join(' L ')}`;
    const eqAreaPath = `${eqLinePath} L ${xAt(n - 1).toFixed(2)},${eqBottom.toFixed(2)} L ${xAt(0).toFixed(2)},${eqBottom.toFixed(2)} Z`;
    const bmLinePath = `M ${bmPoints.join(' L ')}`;

    const ddLinePath = `M ${ddPoints.join(' L ')}`;
    const ddAreaPath = `M ${xAt(0).toFixed(2)},${ddTop.toFixed(2)} L ${ddPoints.join(' L ')} L ${xAt(n - 1).toFixed(2)},${ddTop.toFixed(2)} Z`;

    // Map exit timestamps to bar indices for subtle trade markers
    const timeToIdx = new Map<number, number>();
    for (let i = 0; i < n; i++) {
      timeToIdx.set(equityCurve[i].time, i);
    }
    const tradeMarkers = trades
      .map((tr) => {
        const idx = timeToIdx.get(tr.exitTime);
        if (idx === undefined) return null;
        return {
          id: tr.id,
          idx,
          x: xAt(idx),
          yEq: yEqAt(equityCurve[idx].equity),
          yDd: yDdAt(equityCurve[idx].drawdownPct),
          win: tr.netPnl >= 0,
        };
      })
      .filter((m): m is NonNullable<typeof m> => m !== null)
      .slice(-60);

    const eqTicks = [0, 0.33, 0.66, 1].map((f) => {
      const val = yMinEq + f * yRangeEq;
      return { val, y: yEqAt(val) };
    });

    const ddTicks = [0, 0.25, 0.5, 0.75, 1].map((f) => {
      const pct = f * ddAxisMax;
      return { pct, y: yDdAt(pct) };
    });

    const xLabelIdxs = [0, Math.floor(n * 0.25), Math.floor(n * 0.5), Math.floor(n * 0.75), n - 1];
    const xTicks = Array.from(new Set(xLabelIdxs)).map((idx) => ({
      idx,
      x: xAt(idx),
      label: formatUtcShort(equityCurve[idx].time),
    }));

    return {
      svgW,
      svgH,
      padL,
      padR,
      plotW,
      eqTop,
      eqBottom,
      ddTop,
      ddBottom,
      eqLinePath,
      eqAreaPath,
      bmLinePath,
      ddLinePath,
      ddAreaPath,
      eqTicks,
      ddTicks,
      xTicks,
      maxDdIdx,
      peakEqIdx,
      maxDdX: xAt(maxDdIdx),
      maxDdY: yDdAt(equityCurve[maxDdIdx].drawdownPct),
      peakX: xAt(peakEqIdx),
      peakY: yEqAt(equityCurve[peakEqIdx].equity),
      tradeMarkers,
      xAt,
      yEqAt,
      yDdAt,
    };
  }, [equityCurve, trades, initialCapital, viewMode]);

  const asciiText = useMemo(
    () => (viewMode === 'ASCII' ? renderAsciiDrawdownProfile(equityCurve) : ''),
    [equityCurve, viewMode]
  );

  if (!chartMath) {
    return (
      <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-6 text-center text-xs text-[var(--term-fg-muted)]">
        Insufficient equity curve data to render drawdown chart.
      </div>
    );
  }

  const activeIdx = hoverIdx !== null ? hoverIdx : equityCurve.length - 1;
  const activePoint = equityCurve[activeIdx];
  const activeReturnPct =
    initialCapital > 0 ? ((activePoint.equity - initialCapital) / initialCapital) * 100 : 0;
  const activeBenchPct =
    initialCapital > 0 ? ((activePoint.benchmark - initialCapital) / initialCapital) * 100 : 0;

  const handlePointerMove = (e: React.MouseEvent<SVGSVGElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width <= 0) return;
    const relX = ((e.clientX - rect.left) / rect.width) * chartMath.svgW;
    const norm = Math.max(0, Math.min(1, (relX - chartMath.padL) / chartMath.plotW));
    const idx = Math.round(norm * (equityCurve.length - 1));
    setHoverIdx(idx);
  };

  return (
    <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] overflow-hidden">
      {/* Chart Header & Mode Switcher */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-4 py-2.5">
        <div className="flex flex-wrap items-center gap-2 text-xs">
          <span className="font-semibold text-[var(--term-fg-bright)]">
            Equity Curve &amp; Underwater Drawdown Chart
          </span>
          <span aria-hidden="true" className="text-[var(--term-fg-muted)]">
            ·
          </span>
          <span className="font-mono text-[11px] text-[var(--term-fg-muted)]">
            {strategyName} · Peak DD -{maxDrawdownPct.toFixed(2)}%
          </span>
        </div>

        <div
          role="group"
          aria-label="Drawdown chart view mode"
          className="flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
        >
          <button
            type="button"
            onClick={() => setViewMode('COMBINED')}
            aria-pressed={viewMode === 'COMBINED'}
            className={`inline-flex items-center gap-1.5 rounded px-2.5 py-1 text-[11px] font-medium whitespace-nowrap transition-colors cursor-pointer ${
              viewMode === 'COMBINED'
                ? 'bg-[var(--term-accent)] text-black font-semibold'
                : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)]'
            }`}
          >
            <Activity className="h-3 w-3" aria-hidden="true" />
            <span>Equity + Drawdown</span>
          </button>
          <button
            type="button"
            onClick={() => setViewMode('DRAWDOWN')}
            aria-pressed={viewMode === 'DRAWDOWN'}
            className={`inline-flex items-center gap-1.5 rounded px-2.5 py-1 text-[11px] font-medium whitespace-nowrap transition-colors cursor-pointer ${
              viewMode === 'DRAWDOWN'
                ? 'bg-[var(--term-accent)] text-black font-semibold'
                : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)]'
            }`}
          >
            <BarChart3 className="h-3 w-3" aria-hidden="true" />
            <span>Drawdown Focus</span>
          </button>
          <button
            type="button"
            onClick={() => setViewMode('ASCII')}
            aria-pressed={viewMode === 'ASCII'}
            className={`inline-flex items-center gap-1.5 rounded px-2.5 py-1 text-[11px] font-medium whitespace-nowrap transition-colors cursor-pointer ${
              viewMode === 'ASCII'
                ? 'bg-[var(--term-accent)] text-black font-semibold'
                : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)]'
            }`}
          >
            <Terminal className="h-3 w-3" aria-hidden="true" />
            <span>ASCII Profile</span>
          </button>
        </div>
      </div>

      {/* Interactive Crosshair Readout Strip */}
      <div className="flex flex-wrap items-center justify-between gap-x-5 gap-y-1 border-b border-[var(--term-border)] bg-[var(--term-surface)]/40 px-4 py-1.5 font-mono text-[11px] tabular-nums">
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
          <span className="text-[var(--term-fg-muted)]">
            UTC{' '}
            <strong className="font-semibold text-[var(--term-fg-bright)]">
              {formatUtcShort(activePoint.time)}
            </strong>
          </span>
          <span className="text-[var(--term-fg-muted)]">
            Equity{' '}
            <strong className="font-semibold text-emerald-400">
              ${activePoint.equity.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}
            </strong>{' '}
            <span className={activeReturnPct >= 0 ? 'text-emerald-400' : 'text-red-400'}>
              ({activeReturnPct >= 0 ? '+' : ''}
              {activeReturnPct.toFixed(2)}%)
            </span>
          </span>
          <span className="text-[var(--term-fg-muted)]">
            Buy &amp; Hold{' '}
            <strong className="font-semibold text-[var(--term-fg)]">
              ${activePoint.benchmark.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}
            </strong>{' '}
            <span>
              ({activeBenchPct >= 0 ? '+' : ''}
              {activeBenchPct.toFixed(2)}%)
            </span>
          </span>
          <span className="text-[var(--term-fg-muted)]">
            Drawdown{' '}
            <strong
              className={`font-semibold ${
                activePoint.drawdownPct > 0.01 ? 'text-red-400' : 'text-emerald-400'
              }`}
            >
              -{activePoint.drawdownPct.toFixed(2)}%
            </strong>
          </span>
        </div>

        <div className="flex items-center gap-3 text-[10px] text-[var(--term-fg-muted)]">
          <span>
            <span className="text-emerald-400">—</span> Strategy
          </span>
          <span>
            <span className="text-[var(--term-fg-muted)]">- -</span> Buy &amp; Hold
          </span>
          <span>
            <span className="text-red-400">■</span> Underwater DD
          </span>
        </div>
      </div>

      {/* Chart Surface */}
      {viewMode === 'ASCII' ? (
        <div className="overflow-x-auto p-4">
          <pre className="font-mono text-[11px] leading-[1.45] text-red-300/90 whitespace-pre m-0">
            {asciiText}
          </pre>
        </div>
      ) : (
        <div className="p-3 select-none">
          <svg
            viewBox={`0 0 ${chartMath.svgW} ${chartMath.svgH}`}
            role="img"
            aria-label={`Equity and underwater drawdown chart for ${strategyName}. Maximum drawdown ${maxDrawdownPct.toFixed(2)} percent.`}
            onMouseMove={handlePointerMove}
            onMouseLeave={() => setHoverIdx(null)}
            className="w-full h-auto block cursor-crosshair"
          >
            <defs>
              <linearGradient id="bt-eq-grad" x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor="#10b981" stopOpacity="0.24" />
                <stop offset="100%" stopColor="#10b981" stopOpacity="0.01" />
              </linearGradient>
              <linearGradient id="bt-dd-grad" x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor="#ef4444" stopOpacity="0.16" />
                <stop offset="100%" stopColor="#ef4444" stopOpacity="0.48" />
              </linearGradient>
            </defs>

            {/* Top Pane: Equity vs Buy & Hold */}
            {viewMode === 'COMBINED' && (
              <g>
                <text
                  x={chartMath.padL}
                  y={chartMath.eqTop - 3}
                  fill="var(--term-fg-muted)"
                  fontSize="10"
                  fontFamily="monospace"
                >
                  EQUITY CURVE ($) vs BUY &amp; HOLD
                </text>

                {chartMath.eqTicks.map((tk, i) => (
                  <g key={`eq-tick-${i}`}>
                    <line
                      x1={chartMath.padL}
                      y1={tk.y}
                      x2={chartMath.svgW - chartMath.padR}
                      y2={tk.y}
                      stroke="var(--term-border)"
                      strokeDasharray="3 3"
                      strokeWidth="1"
                    />
                    <text
                      x={chartMath.padL - 8}
                      y={tk.y + 3}
                      textAnchor="end"
                      fill="var(--term-fg-muted)"
                      fontSize="10"
                      fontFamily="monospace"
                    >
                      {formatUsdCompact(tk.val)}
                    </text>
                  </g>
                ))}

                <path d={chartMath.eqAreaPath} fill="url(#bt-eq-grad)" />
                <path
                  d={chartMath.bmLinePath}
                  fill="none"
                  stroke="var(--term-fg-muted)"
                  strokeWidth="1.25"
                  strokeDasharray="4 4"
                  opacity="0.7"
                />
                <path
                  d={chartMath.eqLinePath}
                  fill="none"
                  stroke="#10b981"
                  strokeWidth="2"
                  strokeLinejoin="round"
                />

                {/* Trade exit markers on equity curve */}
                {chartMath.tradeMarkers.map((m) => (
                  <circle
                    key={m.id}
                    cx={m.x}
                    cy={m.yEq}
                    r="2.4"
                    fill={m.win ? '#34d399' : '#f87171'}
                    stroke="var(--term-bg)"
                    strokeWidth="0.8"
                  />
                ))}

                {/* Peak Equity marker */}
                <circle
                  cx={chartMath.peakX}
                  cy={chartMath.peakY}
                  r="3.5"
                  fill="#10b981"
                  stroke="#052e16"
                  strokeWidth="1.2"
                />
              </g>
            )}

            {/* Bottom Pane: Underwater Drawdown (%) */}
            <g>
              <text
                x={chartMath.padL}
                y={chartMath.ddTop - 6}
                fill="var(--term-fg-muted)"
                fontSize="10"
                fontFamily="monospace"
              >
                UNDERWATER DRAWDOWN (%)
              </text>

              {chartMath.ddTicks.map((tk, i) => (
                <g key={`dd-tick-${i}`}>
                  <line
                    x1={chartMath.padL}
                    y1={tk.y}
                    x2={chartMath.svgW - chartMath.padR}
                    y2={tk.y}
                    stroke={i === 0 ? 'var(--term-border-strong)' : 'var(--term-border)'}
                    strokeDasharray={i === 0 ? undefined : '3 3'}
                    strokeWidth="1"
                  />
                  <text
                    x={chartMath.padL - 8}
                    y={tk.y + 3}
                    textAnchor="end"
                    fill={i === 0 ? 'var(--term-fg)' : '#f87171'}
                    fontSize="10"
                    fontFamily="monospace"
                  >
                    {i === 0 ? '0.0%' : `-${tk.pct.toFixed(1)}%`}
                  </text>
                </g>
              ))}

              <path d={chartMath.ddAreaPath} fill="url(#bt-dd-grad)" />
              <path
                d={chartMath.ddLinePath}
                fill="none"
                stroke="#ef4444"
                strokeWidth="1.75"
                strokeLinejoin="round"
              />

              {/* Max Drawdown Trough Callout */}
              {maxDrawdownPct > 0.01 && (
                <g>
                  <circle
                    cx={chartMath.maxDdX}
                    cy={chartMath.maxDdY}
                    r="4"
                    fill="#ef4444"
                    stroke="var(--term-bg)"
                    strokeWidth="1.4"
                  />
                  <text
                    x={
                      chartMath.maxDdX > chartMath.svgW - 140
                        ? chartMath.maxDdX - 8
                        : chartMath.maxDdX + 8
                    }
                    y={Math.min(chartMath.ddBottom - 4, chartMath.maxDdY + 4)}
                    textAnchor={chartMath.maxDdX > chartMath.svgW - 140 ? 'end' : 'start'}
                    fill="#fca5a5"
                    fontSize="10"
                    fontWeight="600"
                    fontFamily="monospace"
                  >
                    MAX DD -{maxDrawdownPct.toFixed(2)}%
                  </text>
                </g>
              )}
            </g>

            {/* X-Axis Timestamps */}
            {chartMath.xTicks.map((tk) => (
              <text
                key={`xt-${tk.idx}`}
                x={tk.x}
                y={chartMath.ddBottom + 18}
                textAnchor={
                  tk.idx === 0
                    ? 'start'
                    : tk.idx === equityCurve.length - 1
                    ? 'end'
                    : 'middle'
                }
                fill="var(--term-fg-muted)"
                fontSize="10"
                fontFamily="monospace"
              >
                {tk.label}
              </text>
            ))}

            {/* Hover Crosshair */}
            {hoverIdx !== null && (
              <g pointerEvents="none">
                <line
                  x1={chartMath.xAt(hoverIdx)}
                  y1={viewMode === 'COMBINED' ? chartMath.eqTop : chartMath.ddTop}
                  x2={chartMath.xAt(hoverIdx)}
                  y2={chartMath.ddBottom}
                  stroke="var(--term-accent)"
                  strokeWidth="1"
                  strokeDasharray="3 3"
                />
                {viewMode === 'COMBINED' && (
                  <circle
                    cx={chartMath.xAt(hoverIdx)}
                    cy={chartMath.yEqAt(equityCurve[hoverIdx].equity)}
                    r="4"
                    fill="#10b981"
                    stroke="var(--term-bg)"
                    strokeWidth="1.5"
                  />
                )}
                <circle
                  cx={chartMath.xAt(hoverIdx)}
                  cy={chartMath.yDdAt(equityCurve[hoverIdx].drawdownPct)}
                  r="4"
                  fill="#ef4444"
                  stroke="var(--term-bg)"
                  strokeWidth="1.5"
                />
              </g>
            )}
          </svg>
        </div>
      )}
    </div>
  );
}
