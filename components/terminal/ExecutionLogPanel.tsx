'use client';

import React, { useEffect, useMemo, useRef, useState } from 'react';
import { motion } from 'motion/react';
import {
  Activity,
  Bot,
  Check,
  Copy,
  Pause,
  Play,
  Zap,
} from 'lucide-react';
import type { PaperOrder, PaperPosition, RiskPolicy, TradingBot } from '@/lib/types';
import type { BotCausalMetrics } from '@/lib/terminal/strategy-manager';
import {
  buildExecutionLogEvents,
  computeExecutionLogSummary,
  EXECUTION_LOG_COLUMNS,
  filterExecutionLogEvents,
  formatExecutionEventCells,
  renderExecutionLogAsciiTable,
  type ExecutionEventFilter,
  type ExecutionLogEvent,
} from '@/lib/terminal/execution-log';

export interface ExecutionLogPanelProps {
  bots: TradingBot[];
  orders: PaperOrder[];
  positions: PaperPosition[];
  metricsByBotId: Record<string, BotCausalMetrics>;
  riskPolicy: RiskPolicy | null;
  strictAscii?: boolean;
  onTickBots?: () => Promise<void>;
  onRefreshMetrics?: () => Promise<void>;
  onDeployBotFleet?: (autoStart: boolean) => Promise<{ deployedCount: number }>;
  lastSyncedAt?: number | null;
}

const EVENT_FILTERS: { id: ExecutionEventFilter; label: string }[] = [
  { id: 'ALL', label: 'All' },
  { id: 'ENTRY', label: 'Entries' },
  { id: 'EXIT', label: 'Exits' },
  { id: 'PNL', label: 'PnL' },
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

export default function ExecutionLogPanel({
  bots,
  orders,
  positions,
  metricsByBotId,
  riskPolicy,
  strictAscii = false,
  onTickBots,
  onRefreshMetrics,
  onDeployBotFleet,
  lastSyncedAt,
}: ExecutionLogPanelProps) {
  const [kindFilter, setKindFilter] = useState<ExecutionEventFilter>('ALL');
  const [selectedBotId, setSelectedBotId] = useState<string>('ALL');
  const [activeBotsOnly, setActiveBotsOnly] = useState<boolean>(true);
  const [streamLive, setStreamLive] = useState<boolean>(true);
  const [rowLimit, setRowLimit] = useState<12 | 30 | 90>(12);
  const [ticking, setTicking] = useState<boolean>(false);
  const [deploying, setDeploying] = useState<boolean>(false);
  const [copied, setCopied] = useState<boolean>(false);
  const [lastTickAt, setLastTickAt] = useState<number | null>(null);

  const activeBots = useMemo(
    () => bots.filter((b) => b.status === 'PAPER_TRADING'),
    [bots]
  );

  const scopedBots = activeBotsOnly ? activeBots : bots;

  // Reset selectedBotId cleanly if that bot leaves current scope
  const effectiveBotFilter = useMemo(() => {
    if (selectedBotId === 'ALL') return 'ALL';
    return scopedBots.some((b) => b.id === selectedBotId) ? selectedBotId : 'ALL';
  }, [selectedBotId, scopedBots]);

  // Keep latest callbacks in refs so the real-time stream interval never churns
  const onTickRef = useRef(onTickBots);
  const onRefreshRef = useRef(onRefreshMetrics);
  useEffect(() => {
    onTickRef.current = onTickBots;
    onRefreshRef.current = onRefreshMetrics;
  });

  const activeBotCount = activeBots.length;
  const killSwitchActive = Boolean(riskPolicy?.killSwitchActive);

  useEffect(() => {
    if (!streamLive || activeBotCount === 0 || killSwitchActive) return;
    let cancelled = false;
    const timer = setInterval(async () => {
      if (cancelled) return;
      try {
        if (onTickRef.current) {
          await onTickRef.current();
          if (!cancelled) setLastTickAt(Date.now());
        } else if (onRefreshRef.current) {
          await onRefreshRef.current();
        }
      } catch {
        // Non-fatal transient poll failure
      }
    }, 15_000);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [streamLive, activeBotCount, killSwitchActive]);

  const rawEvents = useMemo(
    () =>
      buildExecutionLogEvents({
        bots,
        orders,
        positions,
        metricsByBotId,
        activeBotsOnly,
        maxEvents: 90,
      }),
    [bots, orders, positions, metricsByBotId, activeBotsOnly]
  );

  const visibleEvents = useMemo(
    () => filterExecutionLogEvents(rawEvents, kindFilter, effectiveBotFilter),
    [rawEvents, kindFilter, effectiveBotFilter]
  );

  const displayedEvents = useMemo(
    () => visibleEvents.slice(0, rowLimit),
    [visibleEvents, rowLimit]
  );

  const summary = useMemo(
    () => computeExecutionLogSummary(visibleEvents, activeBots.length),
    [visibleEvents, activeBots.length]
  );

  const plainAsciiLog = useMemo(
    () =>
      renderExecutionLogAsciiTable(visibleEvents, summary, {
        strictAscii,
        activeBotsOnly,
      }),
    [visibleEvents, summary, strictAscii, activeBotsOnly]
  );

  const ch = strictAscii
    ? { tl: '+', tr: '+', bl: '+', br: '+', h: '-', v: '|', tm: '+', bm: '+', ml: '+', mr: '+', cx: '+' }
    : { tl: '┌', tr: '┐', bl: '└', br: '┘', h: '─', v: '│', tm: '┬', bm: '┴', ml: '├', mr: '┤', cx: '┼' };

  const cols = EXECUTION_LOG_COLUMNS;
  const makeRule = (left: string, mid: string, right: string) =>
    left + cols.map((c) => ch.h.repeat(c.width + 2)).join(mid) + right;

  const topRule = makeRule(ch.tl, ch.tm, ch.tr);
  const midRule = makeRule(ch.ml, ch.cx, ch.mr);
  const botRule = makeRule(ch.bl, ch.bm, ch.br);
  const innerSpanWidth =
    cols.reduce((acc, c) => acc + c.width + 2, 0) + (cols.length - 1);

  const handleManualTick = async () => {
    setTicking(true);
    try {
      if (onTickBots && activeBots.length > 0 && !killSwitchActive) {
        await onTickBots();
        setLastTickAt(Date.now());
      }
      if (onRefreshMetrics) {
        await onRefreshMetrics();
      }
    } finally {
      setTicking(false);
    }
  };

  const handleDeployFleet = async () => {
    if (!onDeployBotFleet) return;
    setDeploying(true);
    try {
      await onDeployBotFleet(!killSwitchActive);
    } finally {
      setDeploying(false);
    }
  };

  const handleCopyLog = async () => {
    try {
      await navigator.clipboard.writeText(plainAsciiLog);
      setCopied(true);
      setTimeout(() => setCopied(false), 1800);
    } catch {
      setCopied(false);
    }
  };

  const getCellTone = (ev: ExecutionLogEvent, colKey: string): string => {
    if (colKey === 'time') return 'text-[var(--term-fg-muted)]';
    if (colKey === 'bot') return 'text-[var(--term-fg-bright)]';
    if (colKey === 'market') return 'text-[var(--term-fg)]';
    if (colKey === 'event') {
      if (ev.kind === 'ENTRY') return 'text-[var(--term-info)]';
      if (ev.kind === 'EXIT') return 'text-[var(--term-warn)]';
      return ev.pnlUsd !== null && ev.pnlUsd >= 0
        ? 'text-[var(--term-up)]'
        : 'text-[var(--term-down)]';
    }
    if (colKey === 'pnl') {
      if (ev.pnlUsd === null) return 'text-[var(--term-fg-muted)]';
      if (ev.pnlUsd > 0) return 'text-[var(--term-up)]';
      if (ev.pnlUsd < 0) return 'text-[var(--term-down)]';
      return 'text-[var(--term-fg)]';
    }
    if (colKey === 'src') {
      return ev.source === 'LIVE'
        ? 'text-[var(--term-up)]'
        : 'text-[var(--term-accent)]';
    }
    if (colKey === 'detail') return 'text-[var(--term-fg-muted)]';
    return 'text-[var(--term-fg)]';
  };

  const syncTimestamp = lastTickAt ?? lastSyncedAt ?? null;
  const netPnlStr = `${summary.netPnlUsd >= 0 ? '+' : '-'}$${Math.abs(
    summary.netPnlUsd
  ).toFixed(2)}`;

  return (
    <div
      data-testid="strategy-execution-log"
      aria-label="Execution Log"
      className="border-t border-[var(--term-border)] bg-[var(--term-surface)]"
    >
      {/* Execution Log Header & Controls */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--term-border)] px-4 py-3">
        <div className="flex items-center gap-2.5 min-w-0">
          <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-info)]">
            <Activity className="h-3.5 w-3.5" aria-hidden="true" />
          </div>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="text-xs font-semibold tracking-tight text-[var(--term-fg-bright)]">
                Execution Log
              </h3>
              <span className="font-mono text-[10px] text-[var(--term-fg-muted)] tabular-nums">
                {summary.totalEvents} Events · {activeBots.length} Active Bots ·{' '}
                {streamLive && activeBots.length > 0 && !killSwitchActive
                  ? 'Live 15s Stream'
                  : 'Stream Paused'}
              </span>
            </div>
            <p className="text-[11px] text-[var(--term-fg-muted)] truncate">
              Real-time ASCII stream of trade entries, exits, and PnL settlements per active bot.
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {/* Event Kind Segmented Filter */}
          <div
            role="group"
            aria-label="Filter execution events by type"
            className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
          >
            {EVENT_FILTERS.map((opt) => {
              const isSelected = kindFilter === opt.id;
              return (
                <button
                  key={opt.id}
                  type="button"
                  aria-pressed={isSelected}
                  onClick={() => setKindFilter(opt.id)}
                  className={`relative rounded-md px-2.5 py-1 text-[11px] font-medium whitespace-nowrap shrink-0 cursor-pointer transition-colors ${
                    isSelected
                      ? 'text-[var(--term-fg-bright)]'
                      : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {isSelected && (
                    <motion.span
                      layoutId="exec-log-kind-pill"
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

          {/* Bot Selector */}
          <select
            aria-label="Filter execution log by bot"
            value={effectiveBotFilter}
            onChange={(e) => setSelectedBotId(e.target.value)}
            className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-[11px] font-mono text-[var(--term-fg)] focus:outline-none focus:border-[var(--term-accent)] cursor-pointer max-w-[180px]"
          >
            <option value="ALL">
              {activeBotsOnly ? `All Active (${activeBots.length})` : `All Bots (${bots.length})`}
            </option>
            {scopedBots.map((bot) => (
              <option key={bot.id} value={bot.id}>
                {bot.name} ({bot.symbol})
              </option>
            ))}
          </select>

          {/* Active vs All Bots Scope Toggle */}
          <button
            type="button"
            aria-pressed={activeBotsOnly}
            onClick={() => setActiveBotsOnly((v) => !v)}
            className={`rounded-lg border px-2 py-1 font-mono text-[10px] whitespace-nowrap shrink-0 transition-colors cursor-pointer ${
              activeBotsOnly
                ? 'border-[var(--term-up)]/60 bg-[var(--term-bg)] text-[var(--term-up)]'
                : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
            }`}
          >
            {activeBotsOnly ? 'Scope: Active' : 'Scope: All'}
          </button>

          {/* Real-Time Stream Pause / Resume */}
          <button
            type="button"
            aria-pressed={streamLive}
            onClick={() => setStreamLive((v) => !v)}
            className={`inline-flex items-center gap-1 rounded-lg border px-2 py-1 font-mono text-[10px] whitespace-nowrap shrink-0 transition-colors cursor-pointer ${
              streamLive
                ? 'border-[var(--term-accent)]/60 bg-[var(--term-bg)] text-[var(--term-fg-bright)]'
                : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
            }`}
          >
            {streamLive ? (
              <Pause className="h-2.5 w-2.5 text-[var(--term-warn)]" aria-hidden="true" />
            ) : (
              <Play className="h-2.5 w-2.5 text-[var(--term-up)]" aria-hidden="true" />
            )}
            <span>{streamLive ? 'Stream: Live' : 'Stream: Paused'}</span>
          </button>

          {/* Evaluate Bots Now */}
          {onTickBots && (
            <button
              type="button"
              disabled={ticking || activeBots.length === 0 || killSwitchActive}
              onClick={() => void handleManualTick()}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-[11px] font-medium text-[var(--term-fg)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-accent)] whitespace-nowrap shrink-0 transition-colors cursor-pointer disabled:opacity-40"
            >
              <Zap className={`h-3 w-3 ${ticking ? 'animate-pulse text-[var(--term-accent)]' : 'text-[var(--term-accent)]'}`} aria-hidden="true" />
              <span>{ticking ? 'Evaluating...' : 'Evaluate Now'}</span>
            </button>
          )}

          {/* Copy ASCII Log */}
          <button
            type="button"
            onClick={handleCopyLog}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-[11px] font-medium text-[var(--term-fg)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] whitespace-nowrap shrink-0 transition-colors cursor-pointer"
          >
            {copied ? (
              <Check className="h-3 w-3 text-[var(--term-up)]" aria-hidden="true" />
            ) : (
              <Copy className="h-3 w-3 text-[var(--term-fg-muted)]" aria-hidden="true" />
            )}
            <span>{copied ? 'Copied Log' : 'Copy Log'}</span>
          </button>

          {/* Stream Window Selector (keeps full ASCII box framed) */}
          <button
            type="button"
            onClick={() => setRowLimit((prev) => (prev === 12 ? 30 : prev === 30 ? 90 : 12))}
            aria-label="Toggle execution log row window"
            className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 font-mono text-[10px] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] whitespace-nowrap shrink-0 transition-colors cursor-pointer"
          >
            Rows: {rowLimit === 90 ? `All (${visibleEvents.length})` : `${Math.min(rowLimit, visibleEvents.length)}/${visibleEvents.length}`}
          </button>
        </div>
      </div>

      {/* Compact Execution Telemetry Strip */}
      <div className="grid grid-cols-2 lg:grid-cols-4 divide-y lg:divide-y-0 divide-x divide-[var(--term-border)] border-b border-[var(--term-border)] bg-[var(--term-bg)]/40 text-[11px] font-mono">
        <div className="px-4 py-2 flex items-baseline justify-between gap-2">
          <span className="text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
            Entries
          </span>
          <span className="font-semibold tabular-nums text-[var(--term-info)]">
            {summary.entryCount}
          </span>
        </div>
        <div className="px-4 py-2 flex items-baseline justify-between gap-2">
          <span className="text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
            Exits
          </span>
          <span className="font-semibold tabular-nums text-[var(--term-warn)]">
            {summary.exitCount}
          </span>
        </div>
        <div className="px-4 py-2 flex items-baseline justify-between gap-2">
          <span className="text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
            PnL Events
          </span>
          <span className="font-semibold tabular-nums text-[var(--term-fg-bright)]">
            {summary.pnlCount}{' '}
            <span className="text-[10px] font-normal text-[var(--term-fg-muted)]">
              ({summary.winEvents}W/{summary.lossEvents}L)
            </span>
          </span>
        </div>
        <div className="px-4 py-2 flex items-baseline justify-between gap-2">
          <span className="text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
            Net Tracked PnL
          </span>
          <span
            className={`font-semibold tabular-nums ${
              summary.netPnlUsd > 0
                ? 'text-[var(--term-up)]'
                : summary.netPnlUsd < 0
                ? 'text-[var(--term-down)]'
                : 'text-[var(--term-fg-bright)]'
            }`}
          >
            {netPnlStr}
          </span>
        </div>
      </div>

      {/* Monospace ASCII Execution Log Surface */}
      <div className="p-4 bg-[var(--term-bg)]">
        <div
          role="region"
          aria-label="Execution Log ASCII Stream"
          data-testid="execution-log-ascii-table"
          className="overflow-x-auto rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)]/40 px-3 py-2.5"
        >
          <div className="inline-block min-w-full font-mono font-normal text-[11px] leading-[1.6] tracking-normal whitespace-pre select-text">
            {/* Top Border */}
            <div className="text-[var(--term-border-strong)]">{topRule}</div>

            {/* Header Row */}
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
            </div>

            {/* Header Divider */}
            <div className="text-[var(--term-border-strong)]">{midRule}</div>

            {/* Event Rows */}
            {displayedEvents.length === 0 ? (
              <div className="text-[var(--term-fg-muted)]">
                <span className="text-[var(--term-border-strong)]">{ch.v}</span>
                {fitCell(
                  activeBotsOnly && activeBots.length === 0
                    ? ' No active AI bots streaming yet. Start a bot above or deploy the 4-Bot AI Fleet.'
                    : ' No execution events match the selected event/bot filter.',
                  innerSpanWidth,
                  'left'
                )}
                <span className="text-[var(--term-border-strong)]">{ch.v}</span>
              </div>
            ) : (
              displayedEvents.map((ev) => {
                const cells = formatExecutionEventCells(ev);
                return (
                  <div
                    key={ev.id}
                    className="hover:bg-[var(--term-surface-alt)]/45 transition-colors"
                  >
                    <span className="text-[var(--term-border-strong)]">{ch.v}</span>
                    {cols.map((c, idx) => (
                      <React.Fragment key={c.key}>
                        <span className={getCellTone(ev, c.key)}>
                          {` ${fitCell(cells[idx] ?? '', c.width, c.align)} `}
                        </span>
                        <span className="text-[var(--term-border-strong)]">{ch.v}</span>
                      </React.Fragment>
                    ))}
                  </div>
                );
              })
            )}

            {/* Footer Divider */}
            <div className="text-[var(--term-border-strong)]">{midRule}</div>

            {/* Aggregate Footer Row */}
            <div>
              <span className="text-[var(--term-border-strong)]">{ch.v}</span>
              {[
                { text: 'STREAM', tone: 'text-[var(--term-fg-bright)]' },
                { text: `${summary.activeBotsTracked} ACTIVE BOT(S)`, tone: 'text-[var(--term-fg-bright)]' },
                { text: `${summary.totalEvents} EVTS`, tone: 'text-[var(--term-fg-muted)]' },
                { text: 'TOTAL', tone: 'text-[var(--term-fg-muted)]' },
                { text: `${summary.entryCount}E/${summary.exitCount}X`, tone: 'text-[var(--term-info)]' },
                { text: `${summary.pnlCount} PNL`, tone: 'text-[var(--term-fg)]' },
                {
                  text: netPnlStr,
                  tone:
                    summary.netPnlUsd > 0
                      ? 'text-[var(--term-up)]'
                      : summary.netPnlUsd < 0
                      ? 'text-[var(--term-down)]'
                      : 'text-[var(--term-fg-bright)]',
                },
                {
                  text: summary.liveEvents > 0 ? '[L]' : '[C]',
                  tone:
                    summary.liveEvents > 0
                      ? 'text-[var(--term-up)]'
                      : 'text-[var(--term-accent)]',
                },
                {
                  text: `${summary.winEvents}W / ${summary.lossEvents}L BOOKED`,
                  tone: 'text-[var(--term-fg-muted)]',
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

        {/* Empty Active Bots Quick Actions + Provenance Legend */}
        <div className="mt-2 flex flex-wrap items-center justify-between gap-2 text-[10px] font-mono text-[var(--term-fg-muted)]">
          <span>
            +ENTRY = Long Open · &lt;EXIT = Position Close · $PNL = Realized/MTM PnL · [L] Live OMS Fill · [C] Causal Trailing Trade
          </span>
          <div className="flex items-center gap-2">
            {activeBotsOnly && activeBots.length === 0 && (
              <>
                <button
                  type="button"
                  onClick={() => setActiveBotsOnly(false)}
                  className="rounded border border-[var(--term-border)] bg-[var(--term-surface)] px-2 py-0.5 text-[10px] text-[var(--term-fg)] hover:text-[var(--term-fg-bright)] cursor-pointer transition-colors"
                >
                  Show All Bots
                </button>
                {onDeployBotFleet && (
                  <button
                    type="button"
                    disabled={deploying}
                    onClick={() => void handleDeployFleet()}
                    className="inline-flex items-center gap-1 rounded border border-[var(--term-accent)] bg-[var(--term-accent)]/15 px-2 py-0.5 text-[10px] font-semibold text-[var(--term-fg-bright)] hover:bg-[var(--term-accent)] hover:text-[var(--term-accent-fg)] cursor-pointer transition-colors disabled:opacity-50"
                  >
                    <Bot className="h-2.5 w-2.5" aria-hidden="true" />
                    <span>{deploying ? 'Deploying...' : 'Start 4-Bot Fleet'}</span>
                  </button>
                )}
              </>
            )}
            <span>
              {syncTimestamp
                ? `LAST TICK ${new Date(syncTimestamp).toISOString().slice(11, 19)}Z`
                : 'AWAITING ACTIVE BOTS'}
            </span>
          </div>
        </div>
      </div>
    </div>
  );
}
