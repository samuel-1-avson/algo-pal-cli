'use client';

import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { useAuthHeaders } from './AuthTokenContext';
import { motion } from 'motion/react';
import {
  ArrowUpRight,
  Bot,
  Check,
  Copy,
  Pause,
  Play,
  RefreshCw,
  Terminal,
} from 'lucide-react';
import type { PaperOrder, PaperPosition, RiskPolicy, TradingBot } from '@/lib/types';
import {
  buildStrategyManagerRows,
  computeStrategySummary,
  filterAndSortStrategyRows,
  formatCompactStatus,
  formatPctCell,
  renderAsciiPctBar,
  renderStrategyManagerAsciiTable,
  type BotCausalMetrics,
  type StrategyFilterMode,
  type StrategyManagerRow,
  type StrategySortKey,
} from '@/lib/terminal/strategy-manager';
import ExecutionLogPanel from './ExecutionLogPanel';

export interface StrategyManagerProps {
  bots: TradingBot[];
  orders?: PaperOrder[];
  positions?: PaperPosition[];
  riskPolicy: RiskPolicy | null;
  strictAscii?: boolean;
  onBotAction?: (botId: string, op: 'start' | 'pause' | 'stop') => Promise<void>;
  onDeployBotFleet?: (autoStart: boolean) => Promise<{ deployedCount: number }>;
  onTickBots?: () => Promise<void>;
  onOpenBotCenter?: () => void;
  defaultFilter?: StrategyFilterMode;
}

const FILTER_OPTIONS: { id: StrategyFilterMode; label: string }[] = [
  { id: 'ALL', label: 'All Bots' },
  { id: 'ACTIVE', label: 'Active Only' },
  { id: 'PAUSED', label: 'Paused' },
];

const SORT_OPTIONS: { id: StrategySortKey; label: string }[] = [
  { id: 'STATUS', label: 'Status' },
  { id: 'ACCURACY', label: 'Pred Accuracy' },
  { id: 'WIN_RATE', label: 'Win Rate' },
  { id: 'PNL', label: 'Realized PnL' },
  { id: 'NAME', label: 'Bot Name' },
];

function fitCell(text: string, width: number, align: 'left' | 'right' = 'left'): string {
  const clean = text.replace(/\s+/g, ' ').trim();
  const clipped =
    clean.length > width
      ? width >= 4
        ? `${clean.slice(0, width - 1)}~`
        : clean.slice(0, width)
      : clean;
  return align === 'right' ? clipped.padStart(width, ' ') : clipped.padEnd(width, ' ');
}

export default function StrategyManager({
  bots,
  orders = [],
  positions = [],
  riskPolicy,
  strictAscii = false,
  onBotAction,
  onDeployBotFleet,
  onTickBots,
  onOpenBotCenter,
  defaultFilter = 'ALL',
}: StrategyManagerProps) {
  const authHeaders = useAuthHeaders();
  const [filter, setFilter] = useState<StrategyFilterMode>(defaultFilter);
  const [sortBy, setSortBy] = useState<StrategySortKey>('STATUS');
  const [showBars, setShowBars] = useState<boolean>(true);
  const [metricsByBotId, setMetricsByBotId] = useState<Record<string, BotCausalMetrics>>({});
  const [loading, setLoading] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);
  const [computedAt, setComputedAt] = useState<number | null>(null);
  const [copied, setCopied] = useState<boolean>(false);
  const [busyBotId, setBusyBotId] = useState<string | null>(null);
  const [deployingFleet, setDeployingFleet] = useState<boolean>(false);

  // Primitive signature to trigger refresh only when bots roster or trade counts change
  const botsSignature = bots
    .map((b) => `${b.id}:${b.strategyId}:${b.symbol}:${b.timeframe}:${b.tradesExecuted}`)
    .join('|');

  const fetchMetrics = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const res = await fetch('/api/v1/bots/metrics', { cache: 'no-store', headers: authHeaders() });
      const json = await res.json();
      if (!res.ok) {
        throw new Error(json.error ?? 'Failed to evaluate bot metrics');
      }
      setMetricsByBotId(json.metricsByBotId ?? {});
      setComputedAt(typeof json.computedAt === 'number' ? json.computedAt : Date.now());
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Unable to compute causal bot metrics');
    } finally {
      setLoading(false);
    }
  }, [authHeaders]);

  useEffect(() => {
    let active = true;
    const run = async () => {
      if (!active) return;
      await fetchMetrics();
    };
    void run();
    return () => {
      active = false;
    };
  }, [botsSignature, fetchMetrics]);

  const { rows: allRows } = useMemo(
    () => buildStrategyManagerRows(bots, metricsByBotId),
    [bots, metricsByBotId]
  );

  const visibleRows = useMemo(
    () => filterAndSortStrategyRows(allRows, filter, sortBy),
    [allRows, filter, sortBy]
  );

  const summary = useMemo(
    () => computeStrategySummary(visibleRows, allRows),
    [visibleRows, allRows]
  );

  const plainAsciiTable = useMemo(
    () =>
      renderStrategyManagerAsciiTable(visibleRows, summary, {
        strictAscii,
        showBars,
      }),
    [visibleRows, summary, strictAscii, showBars]
  );

  const ch = strictAscii
    ? { tl: '+', tr: '+', bl: '+', br: '+', h: '-', v: '|', tm: '+', bm: '+', ml: '+', mr: '+', cx: '+' }
    : { tl: '┌', tr: '┐', bl: '└', br: '┘', h: '─', v: '│', tm: '┬', bm: '┴', ml: '├', mr: '┤', cx: '┼' };

  const cols: { key: string; header: string; width: number; align: 'left' | 'right' }[] = useMemo(
    () => [
      { key: 'name', header: 'AI TRADING BOT', width: 20, align: 'left' },
      { key: 'market', header: 'MARKET', width: 11, align: 'left' },
      { key: 'strategy', header: 'ALGORITHM', width: 22, align: 'left' },
      { key: 'status', header: 'STATUS', width: 6, align: 'left' },
      { key: 'signal', header: 'SIG', width: 4, align: 'left' },
      { key: 'predAcc', header: 'PRED ACCURACY', width: showBars ? 15 : 8, align: 'right' },
      { key: 'winRate', header: 'CUM. WIN RATE', width: showBars ? 19 : 12, align: 'right' },
      { key: 'trades', header: 'TRD', width: 4, align: 'right' },
      { key: 'pnl', header: 'REALIZED PNL', width: 12, align: 'right' },
    ],
    [showBars]
  );

  const makeRule = useCallback(
    (left: string, mid: string, right: string) =>
      left + cols.map((c) => ch.h.repeat(c.width + 2)).join(mid) + right,
    [cols, ch.h]
  );

  const topRule = makeRule(ch.tl, ch.tm, ch.tr);
  const midRule = makeRule(ch.ml, ch.cx, ch.mr);
  const botRule = makeRule(ch.bl, ch.bm, ch.br);

  const handleCopyAscii = async () => {
    try {
      await navigator.clipboard.writeText(plainAsciiTable);
      setCopied(true);
      setTimeout(() => setCopied(false), 1800);
    } catch {
      setCopied(false);
    }
  };

  const handleToggleBot = async (row: StrategyManagerRow) => {
    if (!onBotAction) return;
    setBusyBotId(row.id);
    try {
      await onBotAction(row.id, row.isActive ? 'pause' : 'start');
    } finally {
      setBusyBotId(null);
    }
  };

  const handleDeployFleet = async () => {
    if (!onDeployBotFleet) return;
    setDeployingFleet(true);
    try {
      await onDeployBotFleet(!riskPolicy?.killSwitchActive);
    } finally {
      setDeployingFleet(false);
    }
  };

  const innerSpanWidth =
    cols.reduce((acc, c) => acc + c.width + 2, 0) + (cols.length - 1);

  return (
    <section
      aria-label="Strategy Manager"
      data-testid="strategy-manager"
      className="rounded-xl border border-[var(--term-border)] bg-[var(--term-surface)] overflow-hidden"
    >
      {/* Top Header & Controls */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--term-border)] px-4 py-3">
        <div className="flex items-center gap-2.5 min-w-0">
          <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-accent)]">
            <Terminal className="h-3.5 w-3.5" aria-hidden="true" />
          </div>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-xs font-semibold tracking-tight text-[var(--term-fg-bright)]">
                Strategy Manager
              </h2>
              <span className="font-mono text-[10px] text-[var(--term-fg-muted)]">
                {summary.activeBots} Active / {summary.totalBots} AI Bots · ASCII Matrix
              </span>
            </div>
            <p className="text-[11px] text-[var(--term-fg-muted)] truncate">
              Live AI trading bots, causal 3-bar directional prediction accuracy, and cumulative win rates.
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {/* Segmented Active/All/Paused Filter */}
          <div
            role="group"
            aria-label="Filter AI trading bots"
            className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
          >
            {FILTER_OPTIONS.map((opt) => {
              const isSelected = filter === opt.id;
              return (
                <button
                  key={opt.id}
                  type="button"
                  aria-pressed={isSelected}
                  onClick={() => setFilter(opt.id)}
                  className={`relative rounded-md px-2.5 py-1 text-[11px] font-medium cursor-pointer transition-colors ${
                    isSelected
                      ? 'text-[var(--term-fg-bright)]'
                      : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {isSelected && (
                    <motion.span
                      layoutId="strategy-mgr-filter-pill"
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

          {/* Sort Selector */}
          <select
            aria-label="Sort Strategy Manager rows"
            value={sortBy}
            onChange={(e) => setSortBy(e.target.value as StrategySortKey)}
            className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-[11px] font-mono text-[var(--term-fg)] focus:outline-none focus:border-[var(--term-accent)] cursor-pointer"
          >
            {SORT_OPTIONS.map((s) => (
              <option key={s.id} value={s.id}>
                Sort: {s.label}
              </option>
            ))}
          </select>

          {/* Toggle ASCII Bars */}
          <button
            type="button"
            aria-pressed={showBars}
            onClick={() => setShowBars((v) => !v)}
            className={`rounded-lg border px-2 py-1 font-mono text-[10px] transition-colors cursor-pointer ${
              showBars
                ? 'border-[var(--term-accent)]/60 bg-[var(--term-bg)] text-[var(--term-fg-bright)]'
                : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
            }`}
          >
            {showBars ? 'Bars: On' : 'Bars: Off'}
          </button>

          {/* Copy Pure ASCII Table */}
          <button
            type="button"
            onClick={handleCopyAscii}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-[11px] font-medium text-[var(--term-fg)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer"
          >
            {copied ? (
              <Check className="h-3 w-3 text-[var(--term-up)]" aria-hidden="true" />
            ) : (
              <Copy className="h-3 w-3 text-[var(--term-fg-muted)]" aria-hidden="true" />
            )}
            <span>{copied ? 'Copied' : 'Copy ASCII'}</span>
          </button>

          {/* Refresh Causal Metrics */}
          <button
            type="button"
            disabled={loading}
            onClick={() => void fetchMetrics()}
            aria-label="Refresh Strategy Manager metrics"
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-[11px] font-medium text-[var(--term-fg)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer disabled:opacity-50"
          >
            <RefreshCw className={`h-3 w-3 ${loading ? 'animate-spin' : ''}`} aria-hidden="true" />
            <span>{loading ? 'Scanning...' : 'Refresh'}</span>
          </button>

          {/* Optional Deploy 4-Bot Fleet when no active bots */}
          {onDeployBotFleet && summary.activeBots === 0 && (
            <button
              type="button"
              disabled={deployingFleet}
              onClick={() => void handleDeployFleet()}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-accent)] bg-[var(--term-accent)]/15 px-2.5 py-1 text-[11px] font-semibold text-[var(--term-fg-bright)] hover:bg-[var(--term-accent)] hover:text-[var(--term-accent-fg)] transition-colors cursor-pointer disabled:opacity-50"
            >
              <Bot className="h-3 w-3" aria-hidden="true" />
              <span>{deployingFleet ? 'Deploying...' : 'Deploy 4-Bot AI Fleet'}</span>
            </button>
          )}

          {onOpenBotCenter && (
            <button
              type="button"
              onClick={onOpenBotCenter}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-[11px] font-medium text-[var(--term-fg)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer"
            >
              <span>AI Bots</span>
              <ArrowUpRight className="h-3 w-3 text-[var(--term-fg-muted)]" aria-hidden="true" />
            </button>
          )}
        </div>
      </div>

      {/* Fleet KPI Summary Strip */}
      <div className="grid grid-cols-2 lg:grid-cols-4 divide-y lg:divide-y-0 divide-x divide-[var(--term-border)] border-b border-[var(--term-border)] bg-[var(--term-bg)]/50 text-[11px] font-mono">
        <div className="px-4 py-2.5">
          <div className="text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
            Active AI Bots
          </div>
          <div className="mt-0.5 flex items-baseline gap-2">
            <span
              className={`text-sm font-semibold tabular-nums ${
                summary.activeBots > 0 ? 'text-[var(--term-up)]' : 'text-[var(--term-fg-bright)]'
              }`}
            >
              {summary.activeBots} / {summary.totalBots}
            </span>
            <span className="text-[10px] text-[var(--term-fg-muted)]">
              {summary.pausedBots} paused
            </span>
          </div>
        </div>

        <div className="px-4 py-2.5">
          <div className="text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
            Avg Prediction Accuracy
          </div>
          <div className="mt-0.5 flex items-center gap-2">
            <span
              className={`text-sm font-semibold tabular-nums ${
                (summary.avgPredictionAccuracyPct ?? 0) >= 55
                  ? 'text-[var(--term-up)]'
                  : (summary.avgPredictionAccuracyPct ?? 50) < 45
                  ? 'text-[var(--term-down)]'
                  : 'text-[var(--term-fg-bright)]'
              }`}
            >
              {summary.avgPredictionAccuracyPct !== null
                ? `${summary.avgPredictionAccuracyPct.toFixed(1)}%`
                : '--.-%'}
            </span>
            <span className="text-[11px] text-[var(--term-accent)]" aria-hidden="true">
              {renderAsciiPctBar(summary.avgPredictionAccuracyPct, 5, strictAscii)}
            </span>
          </div>
        </div>

        <div className="px-4 py-2.5">
          <div className="text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
            Cumulative Win Rate
          </div>
          <div className="mt-0.5 flex items-center gap-2">
            <span
              className={`text-sm font-semibold tabular-nums ${
                (summary.cumulativeWinRatePct ?? 0) >= 55
                  ? 'text-[var(--term-up)]'
                  : (summary.cumulativeWinRatePct ?? 50) < 45
                  ? 'text-[var(--term-down)]'
                  : 'text-[var(--term-fg-bright)]'
              }`}
            >
              {summary.cumulativeWinRatePct !== null
                ? `${summary.cumulativeWinRatePct.toFixed(1)}%`
                : '--.-%'}
            </span>
            <span className="text-[11px] text-[var(--term-up)]" aria-hidden="true">
              {renderAsciiPctBar(summary.cumulativeWinRatePct, 5, strictAscii)}
            </span>
          </div>
        </div>

        <div className="px-4 py-2.5">
          <div className="text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
            Fleet Realized PnL
          </div>
          <div className="mt-0.5 flex items-baseline gap-2">
            <span
              className={`text-sm font-semibold tabular-nums ${
                summary.totalRealizedPnlUsd > 0
                  ? 'text-[var(--term-up)]'
                  : summary.totalRealizedPnlUsd < 0
                  ? 'text-[var(--term-down)]'
                  : 'text-[var(--term-fg-bright)]'
              }`}
            >
              {summary.totalRealizedPnlUsd >= 0 ? '+' : '-'}$
              {Math.abs(summary.totalRealizedPnlUsd).toFixed(2)}
            </span>
            <span className="text-[10px] text-[var(--term-fg-muted)]">
              {summary.totalTrades} trades
            </span>
          </div>
        </div>
      </div>

      {error && (
        <div
          role="alert"
          className="border-b border-[var(--term-down)]/40 bg-[var(--term-down)]/10 px-4 py-2 text-[11px] text-[var(--term-down)]"
        >
          Metrics warning: {error}
        </div>
      )}

      {/* Clean Monospace ASCII-Table Surface */}
      <div className="p-4 bg-[var(--term-bg)]">
        <div
          role="region"
          aria-label="Strategy Manager ASCII Table"
          data-testid="strategy-manager-ascii-table"
          className="overflow-x-auto rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)]/40 px-3 py-2.5"
        >
          <div className="inline-block min-w-full font-mono font-normal text-[11px] leading-[1.65] tracking-normal whitespace-pre select-text">
            {/* Top Border */}
            <div className="text-[var(--term-border-strong)]">{topRule}</div>

            {/* Column Header Row */}
            <div>
              <span className="text-[var(--term-border-strong)]">{ch.v}</span>
              {cols.map((c) => (
                <React.Fragment key={c.key}>
                  <span className="text-[var(--term-fg-bright)]">
                    {` ${fitCell(c.header, c.width, c.align)} `}
                  </span>
                  <span className="text-[var(--term-border-strong)]">{ch.v}</span>
                </React.Fragment>
              ))}
              {onBotAction && (
                <span className="ml-2 text-[10px] text-[var(--term-fg-muted)]">
                  CTRL
                </span>
              )}
            </div>

            {/* Header Divider */}
            <div className="text-[var(--term-border-strong)]">{midRule}</div>

            {/* Bot Rows */}
            {visibleRows.length === 0 ? (
              <div className="text-[var(--term-fg-muted)]">
                <span className="text-[var(--term-border-strong)]">{ch.v}</span>
                {fitCell(
                  ' No AI trading bots match this filter. Start a paused bot or deploy the 4-Bot AI Fleet.',
                  innerSpanWidth,
                  'left'
                )}
                <span className="text-[var(--term-border-strong)]">{ch.v}</span>
              </div>
            ) : (
              visibleRows.map((row) => {
                const statusColor =
                  row.status === 'PAPER_TRADING'
                    ? 'text-[var(--term-up)]'
                    : row.status === 'PAUSED'
                    ? 'text-[var(--term-warn)]'
                    : 'text-[var(--term-fg-muted)]';

                const sigColor =
                  row.liveSignal === 'BUY'
                    ? 'text-[var(--term-up)]'
                    : row.liveSignal === 'SELL'
                    ? 'text-[var(--term-down)]'
                    : 'text-[var(--term-fg-muted)]';

                const accColor =
                  row.predictionAccuracyPct === null
                    ? 'text-[var(--term-fg-muted)]'
                    : row.predictionAccuracyPct >= 55
                    ? 'text-[var(--term-up)]'
                    : row.predictionAccuracyPct < 45
                    ? 'text-[var(--term-down)]'
                    : 'text-[var(--term-fg-bright)]';

                const wrColor =
                  row.cumulativeWinRatePct === null
                    ? 'text-[var(--term-fg-muted)]'
                    : row.cumulativeWinRatePct >= 55
                    ? 'text-[var(--term-up)]'
                    : row.cumulativeWinRatePct < 45
                    ? 'text-[var(--term-down)]'
                    : 'text-[var(--term-fg-bright)]';

                const pnlColor =
                  row.realizedPnlUsd > 0
                    ? 'text-[var(--term-up)]'
                    : row.realizedPnlUsd < 0
                    ? 'text-[var(--term-down)]'
                    : 'text-[var(--term-fg-muted)]';

                const wrTag =
                  row.winRateSource === 'LIVE'
                    ? 'L'
                    : row.winRateSource === 'CAUSAL'
                    ? 'C'
                    : '-';
                const pnlStr = `${row.realizedPnlUsd >= 0 ? '+' : '-'}$${Math.abs(
                  row.realizedPnlUsd
                ).toFixed(2)}`;

                const cells: { text: string; tone: string }[] = [
                  { text: row.name, tone: 'text-[var(--term-fg-bright)]' },
                  { text: `${row.symbol} ${row.timeframe}`, tone: 'text-[var(--term-fg)]' },
                  { text: row.strategyLabel, tone: 'text-[var(--term-fg-muted)]' },
                  { text: formatCompactStatus(row.status), tone: statusColor },
                  { text: row.liveSignal, tone: sigColor },
                  {
                    text: formatPctCell(row.predictionAccuracyPct, '', showBars, strictAscii),
                    tone: accColor,
                  },
                  {
                    text: formatPctCell(
                      row.cumulativeWinRatePct,
                      `[${wrTag}]`,
                      showBars,
                      strictAscii
                    ),
                    tone: wrColor,
                  },
                  { text: String(row.totalTrades), tone: 'text-[var(--term-fg)]' },
                  { text: pnlStr, tone: pnlColor },
                ];

                const isBusy = busyBotId === row.id;

                return (
                  <div
                    key={row.id}
                    className="hover:bg-[var(--term-surface-alt)]/45 transition-colors"
                  >
                    <span className="text-[var(--term-border-strong)]">{ch.v}</span>
                    {cols.map((c, idx) => (
                      <React.Fragment key={c.key}>
                        <span className={cells[idx].tone}>
                          {` ${fitCell(cells[idx].text, c.width, c.align)} `}
                        </span>
                        <span className="text-[var(--term-border-strong)]">{ch.v}</span>
                      </React.Fragment>
                    ))}
                    {onBotAction && (
                      <span className="ml-2 inline-flex items-center">
                        <button
                          type="button"
                          disabled={
                            isBusy || (!row.isActive && Boolean(riskPolicy?.killSwitchActive))
                          }
                          onClick={() => void handleToggleBot(row)}
                          aria-label={
                            row.isActive
                              ? `Pause bot ${row.name}`
                              : `Start bot ${row.name}`
                          }
                          className={`inline-flex items-center gap-0.5 rounded border px-1.5 py-0 text-[10px] leading-tight cursor-pointer transition-colors disabled:opacity-40 ${
                            row.isActive
                              ? 'border-[var(--term-warn)]/60 text-[var(--term-warn)] hover:bg-[var(--term-warn)] hover:text-[var(--term-warn-fg)]'
                              : 'border-[var(--term-up)]/60 text-[var(--term-up)] hover:bg-[var(--term-up)] hover:text-[var(--term-up-fg)]'
                          }`}
                        >
                          {row.isActive ? (
                            <>
                              <Pause className="h-2.5 w-2.5" aria-hidden="true" />
                              <span>PAUSE</span>
                            </>
                          ) : (
                            <>
                              <Play className="h-2.5 w-2.5" aria-hidden="true" />
                              <span>START</span>
                            </>
                          )}
                        </button>
                      </span>
                    )}
                  </div>
                );
              })
            )}

            {/* Footer Divider */}
            <div className="text-[var(--term-border-strong)]">{midRule}</div>

            {/* Fleet Aggregate Footer Row */}
            <div>
              <span className="text-[var(--term-border-strong)]">{ch.v}</span>
              {[
                {
                  text: `FLEET (${summary.activeBots}/${summary.totalBots} ACT)`,
                  tone: 'text-[var(--term-fg-bright)]',
                },
                { text: 'MULTI-MKT', tone: 'text-[var(--term-fg-muted)]' },
                { text: '14-ALGO PAPER ENGINE', tone: 'text-[var(--term-fg-muted)]' },
                {
                  text: summary.activeBots > 0 ? 'LIVE' : 'IDLE',
                  tone:
                    summary.activeBots > 0
                      ? 'text-[var(--term-up)]'
                      : 'text-[var(--term-fg-muted)]',
                },
                { text: '---', tone: 'text-[var(--term-fg-muted)]' },
                {
                  text: formatPctCell(
                    summary.avgPredictionAccuracyPct,
                    '',
                    showBars,
                    strictAscii
                  ),
                  tone: 'text-[var(--term-accent)]',
                },
                {
                  text: formatPctCell(
                    summary.cumulativeWinRatePct,
                    '[F]',
                    showBars,
                    strictAscii
                  ),
                  tone: 'text-[var(--term-up)]',
                },
                { text: String(summary.totalTrades), tone: 'text-[var(--term-fg-bright)]' },
                {
                  text: `${summary.totalRealizedPnlUsd >= 0 ? '+' : '-'}$${Math.abs(
                    summary.totalRealizedPnlUsd
                  ).toFixed(2)}`,
                  tone:
                    summary.totalRealizedPnlUsd > 0
                      ? 'text-[var(--term-up)]'
                      : summary.totalRealizedPnlUsd < 0
                      ? 'text-[var(--term-down)]'
                      : 'text-[var(--term-fg-bright)]',
                },
              ].map((cell, idx) => (
                <React.Fragment key={cols[idx].key}>
                  <span className={cell.tone}>
                    {` ${fitCell(cell.text, cols[idx].width, cols[idx].align)} `}
                  </span>
                  <span className="text-[var(--term-border-strong)]">{ch.v}</span>
                </React.Fragment>
              ))}
            </div>

            {/* Bottom Border */}
            <div className="text-[var(--term-border-strong)]">{botRule}</div>
          </div>
        </div>

        {/* Clean Provenance Legend */}
        <div className="mt-2 flex flex-wrap items-center justify-between gap-2 text-[10px] font-mono text-[var(--term-fg-muted)]">
          <span>
            [L] Live paper closed trades · [C] Causal 180-bar historical backtest · [F] Fleet weighted · Pred Acc = 3-bar forward directional hit rate
          </span>
          <span>
            {computedAt
              ? `SYNCED ${new Date(computedAt).toISOString().slice(11, 19)}Z`
              : loading
              ? 'EVALUATING LIVE BARS...'
              : 'PAPER MODE ONLY'}
          </span>
        </div>
      </div>

      {/* Embedded Real-Time ASCII Execution Log Panel */}
      <ExecutionLogPanel
        bots={bots}
        orders={orders}
        positions={positions}
        metricsByBotId={metricsByBotId}
        riskPolicy={riskPolicy}
        strictAscii={strictAscii}
        onTickBots={onTickBots}
        onRefreshMetrics={fetchMetrics}
        onDeployBotFleet={onDeployBotFleet}
        lastSyncedAt={computedAt}
      />
    </section>
  );
}
