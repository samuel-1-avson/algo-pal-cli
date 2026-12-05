'use client';

import React, { useMemo, useState } from 'react';
import type { PostTradeExcursionRow } from '@/lib/quant/portfolio-intelligence';

interface MaeMfeScatterChartProps {
  trades: PostTradeExcursionRow[];
  medianWinningMaePct: number;
}

export default function MaeMfeScatterChart({
  trades,
  medianWinningMaePct,
}: MaeMfeScatterChartProps) {
  const [hoveredId, setHoveredId] = useState<string | null>(null);

  const width = 520;
  const height = 240;
  const padL = 46;
  const padR = 18;
  const padT = 16;
  const padB = 34;
  const plotW = width - padL - padR;
  const plotH = height - padT - padB;

  const { maxMaeAbs, maxMfe } = useMemo(() => {
    let maeMax = 1.5;
    let mfeMax = 1.5;
    for (const t of trades) {
      const a = Math.abs(t.maePct);
      if (a > maeMax) maeMax = a;
      if (t.mfePct > mfeMax) mfeMax = t.mfePct;
    }
    return {
      maxMaeAbs: Math.ceil(maeMax * 1.15 * 10) / 10,
      maxMfe: Math.ceil(mfeMax * 1.15 * 10) / 10,
    };
  }, [trades]);

  const toX = (maePct: number) =>
    padL + (Math.min(maxMaeAbs, Math.abs(maePct)) / Math.max(0.1, maxMaeAbs)) * plotW;
  const toY = (mfePct: number) =>
    padT + plotH - (Math.min(maxMfe, Math.max(0, mfePct)) / Math.max(0.1, maxMfe)) * plotH;

  const hovered = useMemo(
    () => trades.find((t) => t.id === hoveredId) ?? null,
    [trades, hoveredId]
  );

  const xTicks = [0, 0.25, 0.5, 0.75, 1].map((f) => ({
    val: -(maxMaeAbs * f),
    x: padL + plotW * f,
  }));
  const yTicks = [0, 0.25, 0.5, 0.75, 1].map((f) => ({
    val: maxMfe * f,
    y: padT + plotH - plotH * f,
  }));

  const diagLimit = Math.min(maxMaeAbs, maxMfe);
  const medianStopX =
    Math.abs(medianWinningMaePct) > 0.01 ? toX(medianWinningMaePct) : null;

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] font-mono text-[var(--term-fg-muted)]">
        <span>MAE vs. MFE Excursion Map (%)</span>
        <div className="flex items-center gap-3">
          <span className="text-emerald-400">Winner</span>
          <span aria-hidden="true">·</span>
          <span className="text-rose-400">Loser</span>
          <span aria-hidden="true">·</span>
          <span className="text-amber-400">Median Win MAE {medianWinningMaePct.toFixed(2)}%</span>
        </div>
      </div>

      {trades.length === 0 ? (
        <div className="flex h-[240px] items-center justify-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] font-mono text-xs text-[var(--term-fg-muted)]">
          No closed trades available yet for excursion mapping.
        </div>
      ) : (
        <div className="relative rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-2">
          <svg
            viewBox={`0 0 ${width} ${height}`}
            role="img"
            aria-label="Maximum Adverse Excursion versus Maximum Favorable Excursion scatter plot"
            className="h-[230px] w-full select-none"
          >
            {/* Grid Lines */}
            {yTicks.map((tk, i) => (
              <g key={`y-${i}`}>
                <line
                  x1={padL}
                  y1={tk.y}
                  x2={width - padR}
                  y2={tk.y}
                  stroke="currentColor"
                  strokeOpacity={0.1}
                  strokeDasharray={i === 0 ? undefined : '2 3'}
                />
                <text
                  x={padL - 6}
                  y={tk.y + 3}
                  textAnchor="end"
                  className="fill-[var(--term-fg-muted)] font-mono text-[9px]"
                >
                  +{tk.val.toFixed(1)}%
                </text>
              </g>
            ))}

            {xTicks.map((tk, i) => (
              <g key={`x-${i}`}>
                <line
                  x1={tk.x}
                  y1={padT}
                  x2={tk.x}
                  y2={padT + plotH}
                  stroke="currentColor"
                  strokeOpacity={0.1}
                  strokeDasharray={i === 0 ? undefined : '2 3'}
                />
                <text
                  x={tk.x}
                  y={height - 14}
                  textAnchor="middle"
                  className="fill-[var(--term-fg-muted)] font-mono text-[9px]"
                >
                  {tk.val.toFixed(1)}%
                </text>
              </g>
            ))}

            {/* 1:1 Reward-to-Adverse Reference Line */}
            <line
              x1={toX(0)}
              y1={toY(0)}
              x2={toX(-diagLimit)}
              y2={toY(diagLimit)}
              stroke="#64748b"
              strokeOpacity={0.35}
              strokeDasharray="4 4"
            />

            {/* Median Winning MAE Vertical Stop Guide */}
            {medianStopX !== null && (
              <line
                x1={medianStopX}
                y1={padT}
                x2={medianStopX}
                y2={padT + plotH}
                stroke="#f59e0b"
                strokeOpacity={0.65}
                strokeDasharray="3 3"
              />
            )}

            {/* Axis Titles */}
            <text
              x={padL + plotW / 2}
              y={height - 2}
              textAnchor="middle"
              className="fill-[var(--term-fg-muted)] font-mono text-[9px]"
            >
              Max Adverse Excursion (MAE %)
            </text>

            {/* Data Points */}
            {trades.map((t) => {
              const cx = toX(t.maePct);
              const cy = toY(t.mfePct);
              const isWin = t.pnlUsd > 0;
              const isHovered = hoveredId === t.id;
              return (
                <circle
                  key={t.id}
                  cx={cx}
                  cy={cy}
                  r={isHovered ? 6 : 4}
                  fill={isWin ? '#34d399' : '#f87171'}
                  fillOpacity={isHovered ? 1 : 0.78}
                  stroke={isHovered ? '#ffffff' : 'transparent'}
                  strokeWidth={isHovered ? 1.5 : 0}
                  className="cursor-pointer transition-opacity"
                  onMouseEnter={() => setHoveredId(t.id)}
                  onMouseLeave={() => setHoveredId(null)}
                />
              );
            })}
          </svg>

          {/* Compact Readout Bar */}
          <div className="mt-1 flex items-center justify-between border-t border-[var(--term-border)]/60 pt-1.5 font-mono text-[10.5px] text-[var(--term-fg-muted)] tabular-nums">
            {hovered ? (
              <>
                <span className="text-[var(--term-fg-bright)] truncate">
                  {hovered.botName} · {hovered.symbol} ({hovered.source})
                </span>
                <span className="shrink-0">
                  Ret{' '}
                  <strong className={hovered.pnlUsd >= 0 ? 'text-emerald-400' : 'text-rose-400'}>
                    {hovered.returnPct >= 0 ? '+' : ''}
                    {hovered.returnPct.toFixed(2)}%
                  </strong>{' '}
                  · MAE {hovered.maePct.toFixed(2)}% · MFE +{hovered.mfePct.toFixed(2)}% · Cap{' '}
                  {hovered.captureEfficiencyPct.toFixed(0)}%
                </span>
              </>
            ) : (
              <span>Hover any trade dot to inspect exact MAE, MFE, and capture efficiency.</span>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
