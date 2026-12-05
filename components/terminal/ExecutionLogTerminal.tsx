'use client';

import React, { useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  AlertTriangle,
  ArrowDownToLine,
  ArrowUpDown,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  Download,
  Info,
  Maximize2,
  Minimize2,
  PauseCircle,
  PlayCircle,
  Radio,
  RotateCcw,
  Search,
  ShieldAlert,
  TerminalSquare,
  Trash2,
  X,
  XCircle,
} from 'lucide-react';
import {
  ALL_LOG_SEVERITIES,
  computeExecutionLogCounts,
  exportExecutionLogsText,
  filterExecutionLogs,
  formatUtcLogTime,
  type ExecutionLogRecord,
  type LogCategory,
  type LogSeverity,
} from '@/lib/terminal/execution-log-stream';

export interface ExecutionLogTerminalProps {
  records: ExecutionLogRecord[];
  wsConnectedCount: number;
  wsTicks: number;
  activeBotCount: number;
  killSwitchActive?: boolean;
  isOverlay?: boolean;
  onPopOut?: () => void;
  onCloseOverlay?: () => void;
  onSelectSymbol?: (symbol: string) => void;
}

const CATEGORY_TABS: { id: LogCategory | 'ALL'; label: string }[] = [
  { id: 'ALL', label: 'All' },
  { id: 'TRADE', label: 'Trades' },
  { id: 'ALERT', label: 'Alerts' },
  { id: 'ENGINE', label: 'Engine' },
];

const SEVERITY_META: Record<
  LogSeverity,
  {
    label: string;
    badgeClass: string;
    activeChipClass: string;
    rowBorderClass: string;
    rowTintClass: string;
    Icon: React.ComponentType<{ className?: string; 'aria-hidden'?: React.AriaAttributes['aria-hidden'] }>;
  }
> = {
  INFO: {
    label: 'INFO',
    badgeClass: 'text-sky-400 bg-sky-500/10 border-sky-500/30',
    activeChipClass: 'text-sky-300 bg-sky-500/15 border-sky-500/50',
    rowBorderClass: 'border-l-sky-500/70',
    rowTintClass: '',
    Icon: Info,
  },
  SUCCESS: {
    label: 'SUCCESS',
    badgeClass: 'text-emerald-400 bg-emerald-500/10 border-emerald-500/30',
    activeChipClass: 'text-emerald-300 bg-emerald-500/15 border-emerald-500/50',
    rowBorderClass: 'border-l-emerald-500/75',
    rowTintClass: '',
    Icon: CheckCircle2,
  },
  WARN: {
    label: 'WARN',
    badgeClass: 'text-amber-400 bg-amber-500/10 border-amber-500/35',
    activeChipClass: 'text-amber-300 bg-amber-500/15 border-amber-500/55',
    rowBorderClass: 'border-l-amber-500/85',
    rowTintClass: 'bg-amber-500/[0.03]',
    Icon: AlertTriangle,
  },
  ERROR: {
    label: 'ERROR',
    badgeClass: 'text-red-400 bg-red-500/12 border-red-500/40',
    activeChipClass: 'text-red-300 bg-red-500/20 border-red-500/60',
    rowBorderClass: 'border-l-red-500/90',
    rowTintClass: 'bg-red-500/[0.04]',
    Icon: XCircle,
  },
  CRITICAL: {
    label: 'CRITICAL',
    badgeClass: 'text-rose-200 bg-rose-500/25 border-rose-400/60',
    activeChipClass: 'text-rose-100 bg-rose-500/30 border-rose-400/70',
    rowBorderClass: 'border-l-rose-400',
    rowTintClass: 'bg-rose-500/[0.08]',
    Icon: ShieldAlert,
  },
};

const CATEGORY_TEXT_CLASS: Record<LogCategory, string> = {
  TRADE: 'text-[var(--term-accent)]',
  ALERT: 'text-amber-400',
  ENGINE: 'text-[var(--term-fg-muted)]',
};

export default function ExecutionLogTerminal({
  records,
  wsConnectedCount,
  wsTicks,
  activeBotCount,
  killSwitchActive = false,
  isOverlay = false,
  onPopOut,
  onCloseOverlay,
  onSelectSymbol,
}: ExecutionLogTerminalProps) {
  const [category, setCategory] = useState<LogCategory | 'ALL'>('ALL');
  const [selectedSeverities, setSelectedSeverities] = useState<LogSeverity[]>(ALL_LOG_SEVERITIES);
  const [query, setQuery] = useState<string>('');
  const [paused, setPaused] = useState<boolean>(false);
  const [pausedSnapshot, setPausedSnapshot] = useState<ExecutionLogRecord[] | null>(null);
  const [autoScroll, setAutoScroll] = useState<boolean>(true);
  const [sortOrder, setSortOrder] = useState<'TAIL' | 'NEWEST'>('NEWEST');
  const [expandedHeight, setExpandedHeight] = useState<boolean>(isOverlay);
  const [clearedSinceTs, setClearedSinceTs] = useState<number>(0);
  const [expandedRowIds, setExpandedRowIds] = useState<Record<string, boolean>>({});
  const [copied, setCopied] = useState<boolean>(false);

  const viewportRef = useRef<HTMLDivElement | null>(null);

  const activeRecords = paused && pausedSnapshot ? pausedSnapshot : records;

  const bufferedCount = useMemo(() => {
    if (!paused || !pausedSnapshot) return 0;
    const snapIds = new Set(pausedSnapshot.map((r) => r.id));
    let added = 0;
    for (const r of records) {
      if (!snapIds.has(r.id)) added++;
    }
    return added;
  }, [paused, pausedSnapshot, records]);

  const unClearedRecords = useMemo(() => {
    if (clearedSinceTs <= 0) return activeRecords;
    return activeRecords.filter((r) => r.timestamp >= clearedSinceTs);
  }, [activeRecords, clearedSinceTs]);

  const counts = useMemo(
    () => computeExecutionLogCounts(unClearedRecords),
    [unClearedRecords]
  );

  const filteredRecords = useMemo(() => {
    const base = filterExecutionLogs(activeRecords, {
      category,
      severities: selectedSeverities,
      query,
      sinceTimestamp: clearedSinceTs > 0 ? clearedSinceTs : undefined,
    });
    return sortOrder === 'NEWEST' ? [...base].reverse() : base;
  }, [activeRecords, category, selectedSeverities, query, clearedSinceTs, sortOrder]);

  useEffect(() => {
    if (!autoScroll || paused) return;
    const el = viewportRef.current;
    if (!el) return;
    if (sortOrder === 'TAIL') {
      el.scrollTop = el.scrollHeight;
    } else {
      el.scrollTop = 0;
    }
  }, [filteredRecords.length, autoScroll, paused, sortOrder]);

  const toggleSeverity = (sev: LogSeverity) => {
    setSelectedSeverities((prev) => {
      const has = prev.includes(sev);
      if (has) {
        const next = prev.filter((s) => s !== sev);
        return next.length === 0 ? ALL_LOG_SEVERITIES : next;
      }
      return [...prev, sev];
    });
  };

  const handleTogglePause = () => {
    if (paused) {
      setPaused(false);
      setPausedSnapshot(null);
    } else {
      setPausedSnapshot(records);
      setPaused(true);
    }
  };

  const handleClearView = () => {
    const maxTs = activeRecords.reduce((acc, r) => Math.max(acc, r.timestamp), 0);
    setClearedSinceTs(maxTs > 0 ? maxTs + 1 : Date.now() + 1);
  };

  const handleRestoreView = () => {
    setClearedSinceTs(0);
    setCategory('ALL');
    setSelectedSeverities(ALL_LOG_SEVERITIES);
    setQuery('');
  };

  const handleCopyLogs = async () => {
    try {
      await navigator.clipboard.writeText(exportExecutionLogsText(filteredRecords));
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      // Clipboard API unavailable in restricted iframe
    }
  };

  const handleDownloadLogs = () => {
    const content = exportExecutionLogsText(filteredRecords);
    const blob = new Blob([content], { type: 'text/plain;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `quant-os-execution-log-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, '-')}.log`;
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
    URL.revokeObjectURL(url);
  };

  const toggleRowExpand = (id: string) => {
    setExpandedRowIds((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const allSeveritiesSelected = selectedSeverities.length === ALL_LOG_SEVERITIES.length;
  const hasActiveFilters =
    category !== 'ALL' || !allSeveritiesSelected || query.trim().length > 0 || clearedSinceTs > 0;

  const viewportHeightClass = isOverlay
    ? 'h-[62vh] min-h-[340px]'
    : expandedHeight
    ? 'h-[520px]'
    : 'h-[320px]';

  return (
    <section
      aria-label={
        isOverlay
          ? 'Pop-Out Real-Time Execution Log Terminal Window'
          : 'Real-Time Execution Log Terminal Window'
      }
      className={`flex flex-col overflow-hidden rounded-xl border border-[var(--term-border-strong)] bg-[var(--term-panel)] shadow-sm ${
        isOverlay ? 'shadow-2xl' : ''
      }`}
    >
      {/* Terminal Window Title Bar */}
      <header className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-3.5 py-2">
        <div className="flex flex-wrap items-center gap-2.5 min-w-0">
          <div className="flex items-center gap-1.5 shrink-0">
            <TerminalSquare className="h-4 w-4 text-[var(--term-accent)] shrink-0" aria-hidden="true" />
            <h2 className="font-mono text-xs font-semibold uppercase tracking-wider text-[var(--term-fg-bright)]">
              Execution Log
            </h2>
          </div>

          <span
            className={`inline-flex items-center gap-1 rounded border px-1.5 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wider shrink-0 ${
              killSwitchActive
                ? 'border-rose-400/60 bg-rose-500/20 text-rose-200'
                : paused
                ? 'border-amber-500/40 bg-amber-500/12 text-amber-300'
                : 'border-emerald-500/35 bg-emerald-500/10 text-emerald-400'
            }`}
          >
            {killSwitchActive ? (
              <>
                <ShieldAlert className="h-3 w-3" aria-hidden="true" />
                <span>HALTED</span>
              </>
            ) : paused ? (
              <>
                <PauseCircle className="h-3 w-3" aria-hidden="true" />
                <span>PAUSED{bufferedCount > 0 ? ` · +${bufferedCount}` : ''}</span>
              </>
            ) : (
              <>
                <Radio className="h-3 w-3" aria-hidden="true" />
                <span>LIVE</span>
              </>
            )}
          </span>

          <div className="hidden xl:flex items-center gap-1.5 font-mono text-[10.5px] text-[var(--term-fg-muted)] tabular-nums whitespace-nowrap">
            <span>{filteredRecords.length} evts</span>
            <span aria-hidden="true">·</span>
            <span>{wsConnectedCount} WS</span>
            <span aria-hidden="true">·</span>
            <span>{wsTicks.toLocaleString()} ticks</span>
            <span aria-hidden="true">·</span>
            <span>{activeBotCount} bots</span>
          </div>
        </div>

        {/* Stream & Window Controls */}
        <div className="flex flex-wrap items-center gap-1">
          <button
            type="button"
            onClick={handleTogglePause}
            aria-pressed={paused}
            aria-label={paused ? 'Resume live execution log stream' : 'Pause live execution log stream'}
            className={`inline-flex items-center gap-1 rounded-md border px-2 py-1 font-mono text-[10.5px] font-medium transition-colors cursor-pointer ${
              paused
                ? 'border-amber-500/50 bg-amber-500/15 text-amber-300 hover:bg-amber-500/20'
                : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg)] hover:border-[var(--term-border-strong)] hover:text-[var(--term-fg-bright)]'
            }`}
          >
            {paused ? (
              <>
                <PlayCircle className="h-3 w-3" aria-hidden="true" />
                <span>Resume</span>
              </>
            ) : (
              <>
                <PauseCircle className="h-3 w-3" aria-hidden="true" />
                <span>Pause</span>
              </>
            )}
          </button>

          <button
            type="button"
            onClick={() => setSortOrder((prev) => (prev === 'NEWEST' ? 'TAIL' : 'NEWEST'))}
            aria-label={
              sortOrder === 'NEWEST'
                ? 'Switch to chronological tail order'
                : 'Switch to newest first order'
            }
            className="inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 font-mono text-[10.5px] text-[var(--term-fg-muted)] hover:border-[var(--term-border-strong)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
          >
            <ArrowUpDown className="h-3 w-3" aria-hidden="true" />
            <span>{sortOrder === 'NEWEST' ? 'Newest' : 'Tail'}</span>
          </button>

          <button
            type="button"
            onClick={() => setAutoScroll((v) => !v)}
            aria-pressed={autoScroll}
            aria-label={autoScroll ? 'Disable auto-scroll' : 'Enable auto-scroll'}
            className={`inline-flex items-center gap-1 rounded-md border px-2 py-1 font-mono text-[10.5px] transition-colors cursor-pointer ${
              autoScroll
                ? 'border-[var(--term-accent)]/45 bg-[var(--term-accent)]/10 text-[var(--term-accent)]'
                : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)]'
            }`}
          >
            <ArrowDownToLine className="h-3 w-3" aria-hidden="true" />
            <span className="hidden sm:inline">Follow</span>
          </button>

          <button
            type="button"
            onClick={handleCopyLogs}
            aria-label="Copy visible execution logs to clipboard"
            className="inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 font-mono text-[10.5px] text-[var(--term-fg-muted)] hover:border-[var(--term-border-strong)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
          >
            {copied ? (
              <>
                <Check className="h-3 w-3 text-emerald-400" aria-hidden="true" />
                <span className="text-emerald-400">Copied</span>
              </>
            ) : (
              <>
                <Copy className="h-3 w-3" aria-hidden="true" />
                <span className="hidden sm:inline">Copy</span>
              </>
            )}
          </button>

          <button
            type="button"
            onClick={handleDownloadLogs}
            aria-label="Download execution log file"
            className="inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 font-mono text-[10.5px] text-[var(--term-fg-muted)] hover:border-[var(--term-border-strong)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
          >
            <Download className="h-3 w-3" aria-hidden="true" />
            <span className="hidden sm:inline">.log</span>
          </button>

          {clearedSinceTs > 0 ? (
            <button
              type="button"
              onClick={handleRestoreView}
              aria-label="Restore cleared execution log entries"
              className="inline-flex items-center gap-1 rounded-md border border-[var(--term-accent)]/50 bg-[var(--term-accent)]/10 px-2 py-1 font-mono text-[10.5px] text-[var(--term-accent)] hover:bg-[var(--term-accent)]/20 transition-colors cursor-pointer"
            >
              <RotateCcw className="h-3 w-3" aria-hidden="true" />
              <span>Restore</span>
            </button>
          ) : (
            <button
              type="button"
              onClick={handleClearView}
              aria-label="Clear execution log view"
              className="inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 font-mono text-[10.5px] text-[var(--term-fg-muted)] hover:border-red-500/40 hover:text-red-400 transition-colors cursor-pointer"
            >
              <Trash2 className="h-3 w-3" aria-hidden="true" />
              <span className="hidden sm:inline">Clear</span>
            </button>
          )}

          {!isOverlay && (
            <button
              type="button"
              onClick={() => setExpandedHeight((v) => !v)}
              aria-label={expandedHeight ? 'Collapse terminal height' : 'Expand terminal height'}
              className="inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 font-mono text-[10.5px] text-[var(--term-fg-muted)] hover:border-[var(--term-border-strong)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
            >
              {expandedHeight ? (
                <Minimize2 className="h-3 w-3" aria-hidden="true" />
              ) : (
                <Maximize2 className="h-3 w-3" aria-hidden="true" />
              )}
              <span className="hidden 2xl:inline">{expandedHeight ? 'Compact' : 'Tall'}</span>
            </button>
          )}

          {!isOverlay && onPopOut && (
            <button
              type="button"
              onClick={onPopOut}
              aria-label="Pop out execution log terminal window"
              className="inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 font-mono text-[10.5px] text-[var(--term-fg)] hover:border-[var(--term-accent)] hover:text-[var(--term-accent)] transition-colors cursor-pointer"
            >
              <Maximize2 className="h-3 w-3" aria-hidden="true" />
              <span>Pop-Out</span>
            </button>
          )}

          {isOverlay && onCloseOverlay && (
            <button
              type="button"
              onClick={onCloseOverlay}
              aria-label="Close pop-out execution log terminal window"
              className="inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 font-mono text-[10.5px] text-[var(--term-fg)] hover:border-red-500/50 hover:text-red-400 transition-colors cursor-pointer"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
              <span>Close</span>
            </button>
          )}
        </div>
      </header>

      {/* Filter Toolbar: Categories + Color-Coded Severities + Search */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-surface-alt)]/60 px-3.5 py-2">
        {/* Category Tabs */}
        <div
          role="tablist"
          aria-label="Execution log categories"
          className="flex items-center gap-1 shrink-0"
        >
          {CATEGORY_TABS.map((tab) => {
            const active = category === tab.id;
            const count = tab.id === 'ALL' ? counts.total : counts.byCategory[tab.id];
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setCategory(tab.id)}
                className={`inline-flex items-center gap-1.5 rounded-md border px-2 py-1 font-mono text-[11px] font-medium whitespace-nowrap transition-colors cursor-pointer tabular-nums ${
                  active
                    ? 'border-[var(--term-accent)]/60 bg-[var(--term-accent)]/12 text-[var(--term-fg-bright)]'
                    : 'border-transparent text-[var(--term-fg-muted)] hover:bg-[var(--term-surface)] hover:text-[var(--term-fg)]'
                }`}
              >
                <span>{tab.label}</span>
                <span className="text-[10px] opacity-75">{count}</span>
              </button>
            );
          })}
        </div>

        {/* Severity Toggle Chips + Search */}
        <div className="flex flex-wrap items-center gap-2">
          <div
            className="flex flex-wrap items-center gap-1"
            role="group"
            aria-label="Filter by severity level"
          >
            {ALL_LOG_SEVERITIES.map((sev) => {
              const meta = SEVERITY_META[sev];
              const SevIcon = meta.Icon;
              const isSelected = selectedSeverities.includes(sev);
              const count = counts.bySeverity[sev];
              return (
                <button
                  key={sev}
                  type="button"
                  onClick={() => toggleSeverity(sev)}
                  aria-pressed={isSelected}
                  aria-label={`Filter ${sev} severity (${count} events)`}
                  className={`inline-flex items-center gap-1 rounded border px-1.5 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wide whitespace-nowrap transition-colors cursor-pointer tabular-nums ${
                    isSelected
                      ? meta.activeChipClass
                      : 'border-[var(--term-border)] bg-transparent text-[var(--term-fg-muted)] opacity-50 hover:opacity-85'
                  }`}
                >
                  <SevIcon className="h-3 w-3 shrink-0" aria-hidden="true" />
                  <span>{meta.label}</span>
                  <span className="opacity-80">{count}</span>
                </button>
              );
            })}
          </div>

          <div className="relative w-48 sm:w-52 shrink-0">
            <label htmlFor={isOverlay ? 'exec-log-search-overlay' : 'exec-log-search-inline'} className="sr-only">
              Filter execution logs by symbol, source, or message
            </label>
            <Search
              className="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-[var(--term-fg-muted)]"
              aria-hidden="true"
            />
            <input
              id={isOverlay ? 'exec-log-search-overlay' : 'exec-log-search-inline'}
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search symbol or msg..."
              className="w-full rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] py-1 pl-7 pr-7 font-mono text-[11px] text-[var(--term-fg-bright)] placeholder:text-[var(--term-fg-muted)] focus:border-[var(--term-accent)] focus:outline-none"
            />
            {query && (
              <button
                type="button"
                onClick={() => setQuery('')}
                aria-label="Clear search query"
                className="absolute right-1.5 top-1/2 -translate-y-1/2 rounded p-0.5 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
              >
                <X className="h-3 w-3" aria-hidden="true" />
              </button>
            )}
          </div>
        </div>
      </div>

      {/* Column Header Strip */}
      <div className="hidden sm:grid grid-cols-[92px_94px_62px_188px_minmax(0,1fr)] items-center gap-2 border-b border-[var(--term-border)] bg-[var(--term-bg)] px-3.5 py-1.5 font-mono text-[10px] font-semibold uppercase tracking-wider text-[var(--term-fg-muted)]">
        <span>UTC Time</span>
        <span>Severity</span>
        <span>Stream</span>
        <span>Source / Symbol</span>
        <span>Event Message</span>
      </div>

      {/* Scrollable Real-Time Terminal Log Viewport */}
      <div
        ref={viewportRef}
        role="log"
        aria-live="polite"
        aria-label="Real-time execution log output"
        className={`${viewportHeightClass} overflow-y-auto bg-[var(--term-bg)] font-mono text-[11px] tabular-nums divide-y divide-[var(--term-border)]/45`}
      >
        {filteredRecords.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center gap-2.5 px-6 text-center">
            <TerminalSquare className="h-6 w-6 text-[var(--term-fg-muted)]/70" aria-hidden="true" />
            <div className="space-y-1">
              <p className="text-xs font-medium text-[var(--term-fg)]">
                {clearedSinceTs > 0
                  ? 'Execution log viewport cleared — waiting for new live events.'
                  : 'No execution log events match the active filters.'}
              </p>
              <p className="text-[11px] text-[var(--term-fg-muted)]">
                Trade fills, system alerts, risk checks, and exchange engine heartbeats stream here in real time.
              </p>
            </div>
            {hasActiveFilters && (
              <button
                type="button"
                onClick={handleRestoreView}
                className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-accent)]/50 bg-[var(--term-accent)]/10 px-3 py-1 font-mono text-[11px] font-medium text-[var(--term-accent)] hover:bg-[var(--term-accent)]/20 transition-colors cursor-pointer"
              >
                <RotateCcw className="h-3 w-3" aria-hidden="true" />
                <span>{clearedSinceTs > 0 ? 'Restore All Logs' : 'Reset Filters'}</span>
              </button>
            )}
          </div>
        ) : (
          filteredRecords.map((rec) => {
            const meta = SEVERITY_META[rec.severity];
            const SevIcon = meta.Icon;
            const isExpanded = Boolean(expandedRowIds[rec.id]);
            const hasDetail = Boolean(rec.detail);

            return (
              <div
                key={rec.id}
                className={`border-l-2 ${meta.rowBorderClass} ${meta.rowTintClass} transition-colors hover:bg-[var(--term-surface)]/55`}
              >
                <div className="flex flex-wrap sm:grid sm:grid-cols-[92px_94px_62px_188px_minmax(0,1fr)] items-center gap-x-2 gap-y-1 px-3.5 py-1.5">
                  {/* Timestamp */}
                  <span className="text-[10.5px] text-[var(--term-fg-muted)] shrink-0">
                    {formatUtcLogTime(rec.timestamp)}
                  </span>

                  {/* Color-Coded Severity Badge (Icon + Explicit Label) */}
                  <span
                    className={`inline-flex w-fit items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] font-semibold uppercase tracking-wide ${meta.badgeClass}`}
                  >
                    <SevIcon className="h-3 w-3 shrink-0" aria-hidden="true" />
                    <span>{meta.label}</span>
                  </span>

                  {/* Category */}
                  <span className={`text-[10.5px] font-semibold uppercase ${CATEGORY_TEXT_CLASS[rec.category]}`}>
                    {rec.category}
                  </span>

                  {/* Source + Optional Clickable Symbol Jump */}
                  <div className="flex items-center gap-1.5 min-w-0 truncate">
                    <span className="truncate text-[10.5px] text-[var(--term-fg-muted)]" title={rec.source}>
                      {rec.source}
                    </span>
                    {rec.symbol && onSelectSymbol && (
                      <button
                        type="button"
                        onClick={() => onSelectSymbol(rec.symbol!)}
                        aria-label={`Inspect ${rec.symbol} in markets`}
                        className="shrink-0 rounded border border-[var(--term-border)] bg-[var(--term-surface)] px-1 py-0 text-[10px] font-semibold text-[var(--term-fg-bright)] hover:border-[var(--term-accent)] hover:text-[var(--term-accent)] transition-colors cursor-pointer"
                      >
                        {rec.symbol}
                      </button>
                    )}
                    {rec.symbol && !onSelectSymbol && (
                      <span className="shrink-0 text-[10px] font-semibold text-[var(--term-fg-bright)]">
                        {rec.symbol}
                      </span>
                    )}
                  </div>

                  {/* Event Summary + Expandable Detail Disclosure */}
                  <div className="flex items-center justify-between gap-2 min-w-0 w-full sm:w-auto">
                    {hasDetail ? (
                      <button
                        type="button"
                        onClick={() => toggleRowExpand(rec.id)}
                        aria-expanded={isExpanded}
                        aria-label={`${isExpanded ? 'Collapse' : 'Expand'} details for ${rec.summary}`}
                        className="flex flex-1 items-center gap-1.5 min-w-0 text-left text-[11px] text-[var(--term-fg-bright)] hover:text-[var(--term-accent)] transition-colors cursor-pointer"
                      >
                        {isExpanded ? (
                          <ChevronDown className="h-3 w-3 shrink-0 text-[var(--term-fg-muted)]" aria-hidden="true" />
                        ) : (
                          <ChevronRight className="h-3 w-3 shrink-0 text-[var(--term-fg-muted)]" aria-hidden="true" />
                        )}
                        <span className="truncate">{rec.summary}</span>
                      </button>
                    ) : (
                      <span className="truncate text-[11px] text-[var(--term-fg)]">
                        {rec.summary}
                      </span>
                    )}
                  </div>
                </div>

                <AnimatePresence initial={false}>
                  {hasDetail && isExpanded && (
                    <motion.div
                      initial={{ opacity: 0, height: 0 }}
                      animate={{ opacity: 1, height: 'auto' }}
                      exit={{ opacity: 0, height: 0 }}
                      transition={{ duration: 0.14 }}
                      className="overflow-hidden border-t border-[var(--term-border)]/40 bg-[var(--term-surface)]/50 px-4 py-2 text-[11px] text-[var(--term-fg-muted)]"
                    >
                      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                        <span className="text-[10px] uppercase tracking-wider text-[var(--term-accent)]">
                          Payload
                        </span>
                        <span className="whitespace-pre-wrap break-words text-[var(--term-fg)]">
                          {rec.detail}
                        </span>
                      </div>
                    </motion.div>
                  )}
                </AnimatePresence>
              </div>
            );
          })
        )}
      </div>

      {/* Footer Status Strip */}
      <footer className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--term-border)] bg-[var(--term-surface)] px-3.5 py-1.5 font-mono text-[10.5px] text-[var(--term-fg-muted)] tabular-nums">
        <div className="flex flex-wrap items-center gap-2">
          <span>
            Showing <strong className="text-[var(--term-fg-bright)]">{filteredRecords.length}</strong> of{' '}
            {unClearedRecords.length} events
          </span>
          <span aria-hidden="true">·</span>
          <span>
            Trades {counts.byCategory.TRADE} · Alerts {counts.byCategory.ALERT} · Engine {counts.byCategory.ENGINE}
          </span>
        </div>

        <div className="flex items-center gap-2">
          {counts.bySeverity.CRITICAL > 0 && (
            <span className="font-semibold text-rose-400">
              {counts.bySeverity.CRITICAL} CRITICAL
            </span>
          )}
          {counts.bySeverity.ERROR > 0 && (
            <span className="font-semibold text-red-400">
              {counts.bySeverity.ERROR} ERR
            </span>
          )}
          {counts.bySeverity.WARN > 0 && (
            <span className="font-semibold text-amber-400">
              {counts.bySeverity.WARN} WARN
            </span>
          )}
          {!allSeveritiesSelected && (
            <button
              type="button"
              onClick={() => setSelectedSeverities(ALL_LOG_SEVERITIES)}
              className="text-[var(--term-accent)] hover:underline cursor-pointer"
            >
              Show all severities
            </button>
          )}
        </div>
      </footer>
    </section>
  );
}
