'use client';

import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { useAuthHeaders } from './AuthTokenContext';
import { AnimatePresence, motion } from 'motion/react';
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  Compass,
  Download,
  GitBranch,
  Grid3X3,
  PauseCircle,
  PlayCircle,
  RefreshCw,
  Scale,
  ShieldAlert,
  ShieldCheck,
  TrendingDown,
  TrendingUp,
} from 'lucide-react';
import MaeMfeScatterChart from './MaeMfeScatterChart';
import type {
  DetailedMarketRegime,
  DriftHealthStatus,
  PortfolioIntelligenceReport,
  RegimeAlignment,
} from '@/lib/quant/portfolio-intelligence';
import type { PaperOrder, Timeframe, TradingBot } from '@/lib/types';

export type GovernanceTabId = 'DRIFT' | 'REGIME' | 'CORRELATION' | 'TCA';

interface PortfolioIntelligenceSuiteProps {
  selectedSymbol: string;
  selectedTimeframe: Timeframe;
  bots: TradingBot[];
  orders: PaperOrder[];
  killSwitchActive: boolean;
  onApplyRiskParity: (
    updates: { botId: string; allocatedCapitalUsd: number }[]
  ) => Promise<void>;
  onApplyRegimeRouting: (
    ops: { botId: string; op: 'start' | 'pause' }[]
  ) => Promise<void>;
  onEnforceDriftGuard: (
    ops: { botId: string; op: 'pause' | 'scale_50' }[]
  ) => Promise<void>;
  onSelectSymbol?: (symbol: string) => void;
}

const TABS: {
  id: GovernanceTabId;
  label: string;
  Icon: React.ComponentType<{ className?: string; 'aria-hidden'?: React.AriaAttributes['aria-hidden'] }>;
}[] = [
  { id: 'DRIFT', label: 'Drift Monitor', Icon: ShieldAlert },
  { id: 'REGIME', label: 'Regime Router', Icon: Compass },
  { id: 'CORRELATION', label: 'Correlation & Risk Parity', Icon: Grid3X3 },
  { id: 'TCA', label: 'Post-Trade TCA', Icon: Activity },
];

const DRIFT_STYLE: Record<
  DriftHealthStatus,
  { label: string; textClass: string; Icon: React.ComponentType<{ className?: string; 'aria-hidden'?: React.AriaAttributes['aria-hidden'] }> }
> = {
  NOMINAL: { label: 'Nominal', textClass: 'text-emerald-400', Icon: CheckCircle2 },
  WATCH: { label: 'Watch', textClass: 'text-sky-400', Icon: Activity },
  DEGRADED: { label: 'Degraded', textClass: 'text-amber-400', Icon: AlertTriangle },
  CRITICAL_DRIFT: { label: 'Critical Drift', textClass: 'text-rose-400', Icon: ShieldAlert },
};

const REGIME_META: Record<
  DetailedMarketRegime,
  { label: string; textClass: string; Icon: React.ComponentType<{ className?: string; 'aria-hidden'?: React.AriaAttributes['aria-hidden'] }> }
> = {
  TRENDING_BULL: { label: 'Trending Bull', textClass: 'text-emerald-400', Icon: TrendingUp },
  TRENDING_BEAR: { label: 'Trending Bear', textClass: 'text-rose-400', Icon: TrendingDown },
  MEAN_REVERTING: { label: 'Mean Reverting', textClass: 'text-sky-400', Icon: GitBranch },
  HIGH_VOL_BREAKOUT: { label: 'High-Vol Breakout', textClass: 'text-amber-400', Icon: Activity },
  LOW_VOL_CHOP: { label: 'Low-Vol Chop', textClass: 'text-[var(--term-fg-muted)]', Icon: PauseCircle },
};

const ALIGNMENT_STYLE: Record<RegimeAlignment, { label: string; textClass: string }> = {
  OPTIMAL: { label: 'Optimal', textClass: 'text-emerald-400' },
  NEUTRAL: { label: 'Neutral', textClass: 'text-sky-400' },
  MISMATCHED: { label: 'Mismatched', textClass: 'text-amber-400' },
};

function correlationCellStyle(r: number, isDiag: boolean): string {
  if (isDiag) return 'bg-[var(--term-surface)] text-[var(--term-fg-muted)]';
  if (r >= 0.75) return 'bg-rose-500/30 text-rose-200 font-semibold';
  if (r >= 0.45) return 'bg-amber-500/20 text-amber-200';
  if (r <= -0.45) return 'bg-emerald-500/25 text-emerald-200';
  if (r <= -0.15) return 'bg-sky-500/15 text-sky-200';
  return 'bg-[var(--term-bg)] text-[var(--term-fg)]';
}

function formatUsd(n: number): string {
  return `$${n.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

function formatSignedUsd(n: number): string {
  const sign = n >= 0 ? '+' : '-';
  return `${sign}$${Math.abs(n).toLocaleString(undefined, {
    minimumFractionDigits: 2,
    maximumFractionDigits: 2,
  })}`;
}

export default function PortfolioIntelligenceSuite({
  selectedSymbol,
  selectedTimeframe,
  bots,
  orders,
  killSwitchActive,
  onApplyRiskParity,
  onApplyRegimeRouting,
  onEnforceDriftGuard,
  onSelectSymbol,
}: PortfolioIntelligenceSuiteProps) {
  const authHeaders = useAuthHeaders();
  const [activeTab, setActiveTab] = useState<GovernanceTabId>('DRIFT');
  const [report, setReport] = useState<PortfolioIntelligenceReport | null>(null);
  const [loading, setLoading] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [tcaFilter, setTcaFilter] = useState<'ALL' | 'WINNERS' | 'LOSERS' | 'LIVE'>('ALL');
  const [hoveredPair, setHoveredPair] = useState<{ a: string; b: string; r: number } | null>(null);

  // Primitive signature so report refreshes automatically after bot/order mutations
  const fleetSignature = useMemo(() => {
    const botKey = bots
      .map((b) => `${b.id}:${b.status}:${Math.round(b.allocatedCapitalUsd)}:${b.tradesExecuted}`)
      .join('|');
    return `${bots.length}#${orders.length}#${botKey}`;
  }, [bots, orders.length]);

  const fetchReport = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const qs = new URLSearchParams({
        symbol: selectedSymbol,
        timeframe: selectedTimeframe,
      });
      const res = await fetch(`/api/v1/quant/portfolio-intelligence?${qs.toString()}`, {
        cache: 'no-store',
        headers: authHeaders(),
      });
      const data = await res.json();
      if (!res.ok) throw new Error(data.error || 'Failed to load portfolio intelligence');
      setReport(data as PortfolioIntelligenceReport);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Unable to compute portfolio analytics');
    } finally {
      setLoading(false);
    }
  }, [selectedSymbol, selectedTimeframe, authHeaders]);

  useEffect(() => {
    let active = true;
    const load = async () => {
      try {
        const qs = new URLSearchParams({
          symbol: selectedSymbol,
          timeframe: selectedTimeframe,
        });
        const res = await fetch(`/api/v1/quant/portfolio-intelligence?${qs.toString()}`, {
          cache: 'no-store',
          headers: authHeaders(),
        });
        const data = await res.json();
        if (!active) return;
        if (!res.ok) {
          setError(data.error || 'Failed to load portfolio intelligence');
          return;
        }
        setError(null);
        setReport(data as PortfolioIntelligenceReport);
      } catch (err) {
        if (!active) return;
        setError(err instanceof Error ? err.message : 'Unable to compute portfolio analytics');
      }
    };
    void load();
    return () => {
      active = false;
    };
  }, [selectedSymbol, selectedTimeframe, fleetSignature, authHeaders]);

  const handleEnforceAllDrift = async () => {
    if (!report) return;
    const ops = report.drift.rows
      .filter((r) => r.recommendedAction !== 'KEEP')
      .map((r) => ({
        botId: r.botId,
        op: (r.recommendedAction === 'PAUSE' ? 'pause' : 'scale_50') as 'pause' | 'scale_50',
      }));
    if (ops.length === 0) return;
    setBusyAction('drift');
    setFeedback(null);
    try {
      await onEnforceDriftGuard(ops);
      setFeedback(`Drift guard applied to ${ops.length} bot(s) and logged to Execution Log.`);
      await fetchReport();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Drift guard failed');
    } finally {
      setBusyAction(null);
    }
  };

  const handleSingleDriftAction = async (botId: string, op: 'pause' | 'scale_50') => {
    setBusyAction(`drift-${botId}`);
    setFeedback(null);
    try {
      await onEnforceDriftGuard([{ botId, op }]);
      setFeedback(
        op === 'pause'
          ? 'Bot paused by Drift Guard and logged to Execution Log.'
          : 'Bot capital & risk scaled down 50% by Drift Guard.'
      );
      await fetchReport();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to update bot');
    } finally {
      setBusyAction(null);
    }
  };

  const handleApplyAllRegimeRouting = async () => {
    if (!report) return;
    const ops = report.regimeRouter.routes
      .filter((r) => r.recommendedOp !== 'keep')
      .map((r) => ({
        botId: r.botId,
        op: r.recommendedOp as 'start' | 'pause',
      }));
    if (ops.length === 0) return;
    setBusyAction('regime');
    setFeedback(null);
    try {
      await onApplyRegimeRouting(ops);
      setFeedback(`Regime routing synced ${ops.length} bot(s) with live market regimes.`);
      await fetchReport();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Regime routing failed');
    } finally {
      setBusyAction(null);
    }
  };

  const handleApplyAllRiskParity = async () => {
    if (!report || report.correlationRisk.allocations.length === 0) return;
    const updates = report.correlationRisk.allocations.map((a) => ({
      botId: a.botId,
      allocatedCapitalUsd: a.recommendedCapitalUsd,
    }));
    setBusyAction('parity');
    setFeedback(null);
    try {
      await onApplyRiskParity(updates);
      setFeedback(`Applied risk-parity capital weights across ${updates.length} bot(s).`);
      await fetchReport();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Risk-parity rebalance failed');
    } finally {
      setBusyAction(null);
    }
  };

  const handleExportTcaCsv = () => {
    if (!report) return;
    const header =
      'id,bot,symbol,source,side,hold_min,entry_px,exit_px,return_pct,pnl_usd,fee_usd,slippage_bps,mae_pct,mfe_pct,capture_pct,session,vol_regime,exit_reason';
    const lines = report.tca.trades.map((t) =>
      [
        t.id,
        `"${t.botName.replace(/"/g, '""')}"`,
        t.symbol,
        t.source,
        t.side,
        t.holdMinutes,
        t.entryPrice,
        t.exitPrice,
        t.returnPct,
        t.pnlUsd,
        t.feeUsd,
        t.slippageBps,
        t.maePct,
        t.mfePct,
        t.captureEfficiencyPct,
        t.session,
        t.volRegime,
        `"${t.exitReason.replace(/"/g, '""')}"`,
      ].join(',')
    );
    const blob = new Blob([[header, ...lines].join('\n')], { type: 'text/csv;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `quant-os-tca-report-${new Date().toISOString().slice(0, 10)}.csv`;
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
    URL.revokeObjectURL(url);
  };

  const filteredTcaTrades = useMemo(() => {
    if (!report) return [];
    const list = report.tca.trades;
    if (tcaFilter === 'WINNERS') return list.filter((t) => t.pnlUsd > 0);
    if (tcaFilter === 'LOSERS') return list.filter((t) => t.pnlUsd <= 0);
    if (tcaFilter === 'LIVE') return list.filter((t) => t.source === 'LIVE');
    return list;
  }, [report, tcaFilter]);

  const driftActionableCount = report
    ? report.drift.rows.filter((r) => r.recommendedAction !== 'KEEP').length
    : 0;

  return (
    <section
      aria-label="Portfolio Intelligence and Governance Suite"
      className="rounded-xl border border-[var(--term-border-strong)] bg-[var(--term-panel)] overflow-hidden"
    >
      {/* Top Header */}
      <header className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-4 py-3">
        <div className="space-y-0.5 min-w-0">
          <div className="flex flex-wrap items-center gap-2.5">
            <h2 className="text-sm font-semibold tracking-tight text-[var(--term-fg-bright)]">
              Portfolio Intelligence &amp; Governance
            </h2>
            {report && (
              <div className="hidden md:flex items-center gap-2 font-mono text-[11px] text-[var(--term-fg-muted)] tabular-nums">
                <span>{report.drift.rows.length} bots tracked</span>
                <span aria-hidden="true">·</span>
                <span>{report.regimeRouter.regimes.length} active regimes</span>
                <span aria-hidden="true">·</span>
                <span>VaR 95% {formatUsd(report.correlationRisk.var95DailyUsd)}</span>
                <span aria-hidden="true">·</span>
                <span>{report.tca.totalTrades} analyzed trades</span>
              </div>
            )}
          </div>
          <p className="text-xs text-[var(--term-fg-muted)]">
            Strategy drift detection, live regime bot routing, correlation-aware risk parity, and post-trade MAE/MFE execution analytics.
          </p>
        </div>

        <button
          type="button"
          onClick={() => void fetchReport()}
          disabled={loading}
          aria-label="Refresh portfolio intelligence analytics"
          className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-3 py-1.5 font-mono text-[11px] font-medium text-[var(--term-fg)] hover:border-[var(--term-border-strong)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer disabled:opacity-50 whitespace-nowrap shrink-0"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`} aria-hidden="true" />
          <span>{loading ? 'Analyzing...' : 'Refresh'}</span>
        </button>
      </header>

      {/* Interactive 4-Pillar Tab Strip */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-surface-alt)]/50 px-4 py-2">
        <div
          role="tablist"
          aria-label="Portfolio Intelligence Modules"
          className="flex flex-wrap items-center gap-1"
        >
          {TABS.map((tab) => {
            const TabIcon = tab.Icon;
            const active = activeTab === tab.id;
            const badgeText =
              tab.id === 'DRIFT' && report
                ? `${report.drift.criticalCount + report.drift.degradedCount} alerts`
                : tab.id === 'REGIME' && report
                ? `${report.regimeRouter.actionableCount} route`
                : tab.id === 'CORRELATION' && report
                ? `${report.correlationRisk.highCorrPairs.length} pairs`
                : tab.id === 'TCA' && report
                ? `${report.tca.totalTrades} trades`
                : null;

            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setActiveTab(tab.id)}
                className={`inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 font-mono text-[11px] font-medium whitespace-nowrap shrink-0 transition-colors cursor-pointer ${
                  active
                    ? 'border-[var(--term-accent)]/60 bg-[var(--term-accent)]/12 text-[var(--term-fg-bright)]'
                    : 'border-transparent text-[var(--term-fg-muted)] hover:bg-[var(--term-surface)] hover:text-[var(--term-fg)]'
                }`}
              >
                <TabIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>{tab.label}</span>
                {badgeText && (
                  <span className="text-[10px] opacity-75 tabular-nums">({badgeText})</span>
                )}
              </button>
            );
          })}
        </div>

        {feedback && (
          <div
            role="status"
            className="font-mono text-[11px] text-emerald-400 truncate max-w-md"
          >
            {feedback}
          </div>
        )}
      </div>

      {error && (
        <div
          role="alert"
          className="border-b border-rose-500/40 bg-rose-500/10 px-4 py-2 font-mono text-xs text-rose-300"
        >
          {error}
        </div>
      )}

      {/* Body Content */}
      <div className="p-4">
        {!report ? (
          <div className="grid grid-cols-2 lg:grid-cols-4 gap-4 py-8 text-center font-mono text-xs text-[var(--term-fg-muted)]">
            <div className="col-span-full">
              Computing cross-asset correlations, market regimes, strategy drift envelopes, and trade excursions...
            </div>
          </div>
        ) : (
          <AnimatePresence mode="wait" initial={false}>
            <motion.div
              key={activeTab}
              initial={{ opacity: 0, y: 6 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -4 }}
              transition={{ duration: 0.16, ease: [0.16, 1, 0.3, 1] }}
              className="space-y-4"
            >
              {/* ================================================================ */}
              {/* TAB 1: LIVE STRATEGY DRIFT & AUTO-DEGRADATION MONITOR            */}
              {/* ================================================================ */}
              {activeTab === 'DRIFT' && (
                <>
                  <div className="grid grid-cols-2 lg:grid-cols-4 divide-y lg:divide-y-0 lg:divide-x divide-[var(--term-border)] rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]">
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">Nominal Bots</div>
                      <div className="mt-0.5 font-mono text-lg font-semibold text-emerald-400 tabular-nums">
                        {report.drift.nominalCount} / {report.drift.rows.length}
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)]">
                        Within backtest envelope
                      </div>
                    </div>
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">Watch / Degraded</div>
                      <div className="mt-0.5 font-mono text-lg font-semibold text-amber-400 tabular-nums">
                        {report.drift.watchCount} / {report.drift.degradedCount}
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)]">
                        Mild to moderate decay
                      </div>
                    </div>
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">Critical Drift</div>
                      <div
                        className={`mt-0.5 font-mono text-lg font-semibold tabular-nums ${
                          report.drift.criticalCount > 0 ? 'text-rose-400' : 'text-[var(--term-fg-bright)]'
                        }`}
                      >
                        {report.drift.criticalCount}
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)]">
                        Auto-pause recommended
                      </div>
                    </div>
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">Fleet WR Drift &amp; Slippage</div>
                      <div className="mt-0.5 font-mono text-lg font-semibold text-[var(--term-fg-bright)] tabular-nums">
                        {report.drift.avgWinRateDriftPp >= 0 ? '+' : ''}
                        {report.drift.avgWinRateDriftPp.toFixed(1)}pp
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)] tabular-nums">
                        Avg slippage {report.drift.avgSlippageBps.toFixed(1)} bps
                      </div>
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <p className="text-xs text-[var(--term-fg-muted)]">
                      Compares live OMS fills (or recent OOS window) against each bot&apos;s validated in-sample win rate, profit factor, and slippage envelope.
                    </p>
                    <button
                      type="button"
                      onClick={() => void handleEnforceAllDrift()}
                      disabled={driftActionableCount === 0 || busyAction !== null}
                      className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-accent)] bg-[var(--term-accent)]/15 px-3.5 py-1.5 font-mono text-xs font-semibold text-[var(--term-fg-bright)] hover:bg-[var(--term-accent)]/25 transition-colors cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed whitespace-nowrap shrink-0"
                    >
                      <ShieldCheck className="h-3.5 w-3.5 text-[var(--term-accent)]" aria-hidden="true" />
                      <span>
                        {busyAction === 'drift'
                          ? 'Enforcing...'
                          : `Enforce Drift Guard (${driftActionableCount})`}
                      </span>
                    </button>
                  </div>

                  {report.drift.rows.length === 0 ? (
                    <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-6 text-center font-mono text-xs text-[var(--term-fg-muted)]">
                      No active paper bots configured yet. Deploy bots in the Strategy Manager to begin drift monitoring.
                    </div>
                  ) : (
                    <div className="overflow-x-auto rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]">
                      <table className="w-full border-collapse text-left font-mono text-[11px] tabular-nums">
                        <thead>
                          <tr className="border-b border-[var(--term-border)] bg-[var(--term-surface)] text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
                            <th className="px-3 py-2 font-semibold">Bot / Market</th>
                            <th className="px-3 py-2 font-semibold">Source</th>
                            <th className="px-3 py-2 font-semibold text-right">Win Rate (Obs / Exp)</th>
                            <th className="px-3 py-2 font-semibold text-right">Profit Factor</th>
                            <th className="px-3 py-2 font-semibold text-right">Slippage</th>
                            <th className="px-3 py-2 font-semibold">Drift Health</th>
                            <th className="px-3 py-2 font-semibold text-right">Guard Action</th>
                          </tr>
                        </thead>
                        <tbody className="divide-y divide-[var(--term-border)]/50">
                          {report.drift.rows.map((row) => {
                            const style = DRIFT_STYLE[row.health];
                            const StatusIcon = style.Icon;
                            return (
                              <tr key={row.botId} className="hover:bg-[var(--term-surface)]/45">
                                <td className="px-3 py-2.5">
                                  <div className="font-semibold text-[var(--term-fg-bright)]">
                                    {row.botName}
                                  </div>
                                  <div className="text-[10px] text-[var(--term-fg-muted)]">
                                    {row.symbol} · {row.timeframe} · {row.strategyLabel}
                                  </div>
                                </td>
                                <td className="px-3 py-2.5 text-[10.5px] text-[var(--term-fg-muted)]">
                                  {row.dataSource === 'LIVE_OMS' ? 'Live OMS' : 'OOS Roll'} · {row.sampleTrades}t
                                </td>
                                <td className="px-3 py-2.5 text-right">
                                  <span className="text-[var(--term-fg-bright)]">
                                    {row.observedWinRatePct.toFixed(1)}%
                                  </span>
                                  <span className="text-[var(--term-fg-muted)]">
                                    {' '}/ {row.expectedWinRatePct.toFixed(1)}%
                                  </span>
                                  <div
                                    className={`text-[10px] ${
                                      row.winRateDriftPp >= 0 ? 'text-emerald-400' : 'text-rose-400'
                                    }`}
                                  >
                                    {row.winRateDriftPp >= 0 ? '+' : ''}
                                    {row.winRateDriftPp.toFixed(1)}pp
                                  </div>
                                </td>
                                <td className="px-3 py-2.5 text-right">
                                  <span className="text-[var(--term-fg-bright)]">
                                    {row.observedProfitFactor.toFixed(2)}
                                  </span>
                                  <span className="text-[var(--term-fg-muted)]">
                                    {' '}/ {row.expectedProfitFactor.toFixed(2)}
                                  </span>
                                </td>
                                <td className="px-3 py-2.5 text-right">
                                  <span
                                    className={
                                      row.observedSlippageBps > row.expectedSlippageBps * 1.8
                                        ? 'text-amber-400 font-semibold'
                                        : 'text-[var(--term-fg)]'
                                    }
                                  >
                                    {row.observedSlippageBps.toFixed(1)} bps
                                  </span>
                                </td>
                                <td className="px-3 py-2.5">
                                  <div className={`inline-flex items-center gap-1.5 font-semibold ${style.textClass}`}>
                                    <StatusIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                                    <span>{style.label}</span>
                                  </div>
                                  <div className="text-[10px] text-[var(--term-fg-muted)] max-w-[260px] truncate" title={row.rationale}>
                                    {row.rationale}
                                  </div>
                                </td>
                                <td className="px-3 py-2.5 text-right whitespace-nowrap">
                                  {row.recommendedAction === 'PAUSE' ? (
                                    <button
                                      type="button"
                                      disabled={busyAction !== null || row.botStatus === 'PAUSED'}
                                      onClick={() => void handleSingleDriftAction(row.botId, 'pause')}
                                      className="inline-flex items-center gap-1 rounded border border-rose-500/50 bg-rose-500/15 px-2.5 py-1 text-[10.5px] font-semibold text-rose-300 hover:bg-rose-500/25 cursor-pointer disabled:opacity-45"
                                    >
                                      <PauseCircle className="h-3 w-3" aria-hidden="true" />
                                      <span>{row.botStatus === 'PAUSED' ? 'Paused' : 'Pause Bot'}</span>
                                    </button>
                                  ) : row.recommendedAction === 'SCALE_50' ? (
                                    <button
                                      type="button"
                                      disabled={busyAction !== null}
                                      onClick={() => void handleSingleDriftAction(row.botId, 'scale_50')}
                                      className="inline-flex items-center gap-1 rounded border border-amber-500/50 bg-amber-500/15 px-2.5 py-1 text-[10.5px] font-semibold text-amber-300 hover:bg-amber-500/25 cursor-pointer disabled:opacity-45"
                                    >
                                      <Scale className="h-3 w-3" aria-hidden="true" />
                                      <span>Scale -50%</span>
                                    </button>
                                  ) : (
                                    <span className="text-[10.5px] text-[var(--term-fg-muted)]">
                                      No action needed
                                    </span>
                                  )}
                                </td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    </div>
                  )}
                </>
              )}

              {/* ================================================================ */}
              {/* TAB 2: MARKET REGIME DETECTOR & DYNAMIC BOT ROUTER               */}
              {/* ================================================================ */}
              {activeTab === 'REGIME' && (
                <>
                  {/* Asset Regime Strip */}
                  <div
                    className={`grid grid-cols-1 md:grid-cols-2 gap-3 ${
                      report.regimeRouter.regimes.length >= 4
                        ? 'xl:grid-cols-4'
                        : 'xl:grid-cols-3'
                    }`}
                  >
                    {report.regimeRouter.regimes.map((reg) => {
                      const meta = REGIME_META[reg.regime];
                      const RegIcon = meta.Icon;
                      return (
                        <div
                          key={`${reg.symbol}-${reg.timeframe}`}
                          className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3.5 space-y-2"
                        >
                          <div className="flex items-center justify-between gap-2">
                            <div className="flex items-center gap-2">
                              {onSelectSymbol ? (
                                <button
                                  type="button"
                                  onClick={() => onSelectSymbol(reg.symbol)}
                                  className="font-mono text-xs font-semibold text-[var(--term-fg-bright)] hover:text-[var(--term-accent)] cursor-pointer"
                                >
                                  {reg.symbol}
                                </button>
                              ) : (
                                <span className="font-mono text-xs font-semibold text-[var(--term-fg-bright)]">
                                  {reg.symbol}
                                </span>
                              )}
                              <span className="font-mono text-[10.5px] text-[var(--term-fg-muted)]">
                                {reg.timeframe} · {reg.provider}
                              </span>
                            </div>
                            <span className={`inline-flex items-center gap-1 font-mono text-[11px] font-semibold ${meta.textClass}`}>
                              <RegIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                              <span>{meta.label}</span>
                            </span>
                          </div>

                          <div className="flex flex-wrap items-center gap-x-3 gap-y-1 font-mono text-[10.5px] text-[var(--term-fg-muted)] tabular-nums">
                            <span>Conf {reg.confidencePct}%</span>
                            <span aria-hidden="true">·</span>
                            <span>ER {(reg.trendEfficiency * 100).toFixed(0)}%</span>
                            <span aria-hidden="true">·</span>
                            <span>ATR {reg.atrPct.toFixed(2)}%</span>
                            <span aria-hidden="true">·</span>
                            <span>Vol P{reg.volPercentile}</span>
                          </div>

                          <p className="text-[11px] leading-relaxed text-[var(--term-fg)]">
                            {reg.rationale}
                          </p>

                          <div className="border-t border-[var(--term-border)]/50 pt-1.5 font-mono text-[10px] text-[var(--term-fg-muted)]">
                            Favored:{' '}
                            <span className="text-[var(--term-fg-bright)]">
                              {reg.favoredCategories.map((c) => c.replace(/_/g, ' ')).join(' / ')}
                            </span>
                          </div>
                        </div>
                      );
                    })}
                  </div>

                  {/* Routing Action Header */}
                  <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                    <div className="flex flex-wrap items-center gap-2 font-mono text-[11px] text-[var(--term-fg-muted)] tabular-nums">
                      <span className="text-emerald-400 font-semibold">
                        {report.regimeRouter.alignedCount} Optimal
                      </span>
                      <span aria-hidden="true">·</span>
                      <span className="text-sky-400">
                        {report.regimeRouter.neutralCount} Neutral
                      </span>
                      <span aria-hidden="true">·</span>
                      <span className="text-amber-400 font-semibold">
                        {report.regimeRouter.mismatchedCount} Mismatched
                      </span>
                    </div>

                    <button
                      type="button"
                      onClick={() => void handleApplyAllRegimeRouting()}
                      disabled={
                        report.regimeRouter.actionableCount === 0 ||
                        killSwitchActive ||
                        busyAction !== null
                      }
                      className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-accent)] bg-[var(--term-accent)]/15 px-3.5 py-1.5 font-mono text-xs font-semibold text-[var(--term-fg-bright)] hover:bg-[var(--term-accent)]/25 transition-colors cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed whitespace-nowrap shrink-0"
                    >
                      <PlayCircle className="h-3.5 w-3.5 text-[var(--term-accent)]" aria-hidden="true" />
                      <span>
                        {busyAction === 'regime'
                          ? 'Routing...'
                          : `Apply Regime Routing (${report.regimeRouter.actionableCount})`}
                      </span>
                    </button>
                  </div>

                  {/* Bot Routing Table */}
                  <div className="overflow-x-auto rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]">
                    <table className="w-full border-collapse text-left font-mono text-[11px] tabular-nums">
                      <thead>
                        <tr className="border-b border-[var(--term-border)] bg-[var(--term-surface)] text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
                          <th className="px-3 py-2 font-semibold">Bot</th>
                          <th className="px-3 py-2 font-semibold">Category</th>
                          <th className="px-3 py-2 font-semibold">Current Regime</th>
                          <th className="px-3 py-2 font-semibold">Alignment</th>
                          <th className="px-3 py-2 font-semibold text-right">Scale</th>
                          <th className="px-3 py-2 font-semibold">Status → Action</th>
                          <th className="px-3 py-2 font-semibold">Routing Rationale</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-[var(--term-border)]/50">
                        {report.regimeRouter.routes.map((route) => {
                          const alignMeta = ALIGNMENT_STYLE[route.alignment];
                          const regMeta = REGIME_META[route.currentRegime];
                          return (
                            <tr key={route.botId} className="hover:bg-[var(--term-surface)]/45">
                              <td className="px-3 py-2 font-semibold text-[var(--term-fg-bright)]">
                                {route.botName}
                                <span className="ml-1.5 font-normal text-[10px] text-[var(--term-fg-muted)]">
                                  {route.symbol}
                                </span>
                              </td>
                              <td className="px-3 py-2 text-[10.5px] text-[var(--term-fg-muted)]">
                                {route.strategyCategory.replace(/_/g, ' ')}
                              </td>
                              <td className={`px-3 py-2 text-[10.5px] font-medium ${regMeta.textClass}`}>
                                {regMeta.label}
                              </td>
                              <td className={`px-3 py-2 font-semibold ${alignMeta.textClass}`}>
                                {alignMeta.label}
                              </td>
                              <td className="px-3 py-2 text-right text-[var(--term-fg-bright)]">
                                {route.scaleFactor.toFixed(2)}x
                              </td>
                              <td className="px-3 py-2 text-[10.5px]">
                                <span className="text-[var(--term-fg-muted)]">{route.currentStatus}</span>
                                <span className="mx-1 text-[var(--term-fg-muted)]">→</span>
                                <span
                                  className={
                                    route.recommendedOp === 'start'
                                      ? 'text-emerald-400 font-semibold'
                                      : route.recommendedOp === 'pause'
                                      ? 'text-amber-400 font-semibold'
                                      : 'text-[var(--term-fg)]'
                                  }
                                >
                                  {route.recommendedOp.toUpperCase()}
                                </span>
                              </td>
                              <td className="px-3 py-2 text-[10.5px] text-[var(--term-fg-muted)] max-w-[280px] truncate" title={route.reason}>
                                {route.reason}
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                </>
              )}

              {/* ================================================================ */}
              {/* TAB 3: PORTFOLIO CORRELATION MATRIX & RISK-PARITY ALLOCATOR      */}
              {/* ================================================================ */}
              {activeTab === 'CORRELATION' && (
                <>
                  <div className="grid grid-cols-2 lg:grid-cols-4 divide-y lg:divide-y-0 lg:divide-x divide-[var(--term-border)] rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]">
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">Daily VaR (95%)</div>
                      <div className="mt-0.5 font-mono text-lg font-semibold text-amber-400 tabular-nums">
                        -{formatUsd(report.correlationRisk.var95DailyUsd)}
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)] tabular-nums">
                        -{report.correlationRisk.var95DailyPct.toFixed(2)}% of equity · 99% -{formatUsd(report.correlationRisk.var99DailyUsd)}
                      </div>
                    </div>
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">Expected Shortfall (CVaR 95%)</div>
                      <div className="mt-0.5 font-mono text-lg font-semibold text-rose-400 tabular-nums">
                        -{formatUsd(report.correlationRisk.cvar95DailyUsd)}
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)]">
                        Tail loss beyond 95% VaR
                      </div>
                    </div>
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">Portfolio Annualized Vol</div>
                      <div className="mt-0.5 font-mono text-lg font-semibold text-[var(--term-fg-bright)] tabular-nums">
                        {report.correlationRisk.portfolioAnnualizedVolPct.toFixed(1)}%
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)]">
                        Covariance-weighted fleet vol
                      </div>
                    </div>
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">Diversification / Eff. Bets</div>
                      <div className="mt-0.5 font-mono text-lg font-semibold text-emerald-400 tabular-nums">
                        {report.correlationRisk.diversificationRatio.toFixed(2)}x ·{' '}
                        {report.correlationRisk.effectiveIndependentBets.toFixed(1)}
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)]">
                        Independent risk factors
                      </div>
                    </div>
                  </div>

                  <div className="grid grid-cols-1 xl:grid-cols-12 gap-4 items-stretch">
                    {/* Correlation Heatmap Matrix */}
                    <div className="xl:col-span-5 flex flex-col rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3.5 gap-4">
                      <div className="flex items-center justify-between gap-2">
                        <h3 className="font-mono text-xs font-semibold text-[var(--term-fg-bright)]">
                          Cross-Asset Return Correlation Matrix
                        </h3>
                        <span className="font-mono text-[10.5px] text-[var(--term-fg-muted)] tabular-nums">
                          {hoveredPair
                            ? `${hoveredPair.a} × ${hoveredPair.b}: ${hoveredPair.r >= 0 ? '+' : ''}${hoveredPair.r.toFixed(2)}`
                            : 'Pearson r (-1 to +1)'}
                        </span>
                      </div>

                      {report.correlationRisk.symbols.length === 0 ? (
                        <div className="py-8 text-center font-mono text-xs text-[var(--term-fg-muted)]">
                          Waiting for multi-asset bar series...
                        </div>
                      ) : (
                        <div className="overflow-x-auto">
                          <table className="w-full border-collapse font-mono text-[10.5px] tabular-nums">
                            <thead>
                              <tr>
                                <th className="p-1.5 text-left text-[var(--term-fg-muted)]">Asset</th>
                                {report.correlationRisk.symbols.map((sym) => (
                                  <th
                                    key={`col-${sym}`}
                                    className="p-1.5 text-center font-semibold text-[var(--term-fg-muted)]"
                                  >
                                    {sym.replace('/USD', '')}
                                  </th>
                                ))}
                              </tr>
                            </thead>
                            <tbody>
                              {report.correlationRisk.symbols.map((rowSym, i) => (
                                <tr key={`row-${rowSym}`}>
                                  <td className="p-1.5 font-semibold text-[var(--term-fg-bright)] whitespace-nowrap">
                                    {rowSym.replace('/USD', '')}
                                  </td>
                                  {report.correlationRisk.matrix[i]?.map((val, j) => (
                                    <td
                                      key={`${i}-${j}`}
                                      onMouseEnter={() =>
                                        setHoveredPair({
                                          a: rowSym,
                                          b: report.correlationRisk.symbols[j],
                                          r: val,
                                        })
                                      }
                                      onMouseLeave={() => setHoveredPair(null)}
                                      className={`border border-[var(--term-border)]/40 px-2 py-2.5 text-center transition-colors ${correlationCellStyle(
                                        val,
                                        i === j
                                      )}`}
                                    >
                                      {i === j ? '1.00' : `${val >= 0 ? '+' : ''}${val.toFixed(2)}`}
                                    </td>
                                  ))}
                                </tr>
                              ))}
                            </tbody>
                          </table>
                        </div>
                      )}

                      {/* High-Correlation Concentration Alerts */}
                      <div className="mt-auto border-t border-[var(--term-border)]/60 pt-3 space-y-1.5">
                        <div className="font-mono text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
                          Concentration Warnings (|r| ≥ 0.65)
                        </div>
                        {report.correlationRisk.highCorrPairs.length === 0 ? (
                          <div className="font-mono text-[11px] text-emerald-400">
                            No redundant high-correlation clusters detected across active symbols.
                          </div>
                        ) : (
                          <div className="space-y-1">
                            {report.correlationRisk.highCorrPairs.slice(0, 4).map((p) => (
                              <div
                                key={`${p.symbolA}-${p.symbolB}`}
                                className="flex items-center justify-between font-mono text-[11px] tabular-nums"
                              >
                                <span className="text-[var(--term-fg)]">
                                  {p.symbolA} / {p.symbolB}
                                </span>
                                <span
                                  className={
                                    p.severity === 'HIGH'
                                      ? 'font-semibold text-rose-400'
                                      : 'font-semibold text-amber-400'
                                  }
                                >
                                  r = {p.correlation >= 0 ? '+' : ''}
                                  {p.correlation.toFixed(2)} · {p.severity}
                                </span>
                              </div>
                            ))}
                          </div>
                        )}
                      </div>
                    </div>

                    {/* Risk-Parity Capital Allocator Table */}
                    <div className="xl:col-span-7 flex flex-col justify-between rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3.5 space-y-3">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div>
                          <h3 className="font-mono text-xs font-semibold text-[var(--term-fg-bright)]">
                            Volatility &amp; Correlation-Adjusted Risk-Parity Allocator
                          </h3>
                          <p className="font-mono text-[10.5px] text-[var(--term-fg-muted)]">
                            Total Fleet Budget: {formatUsd(report.correlationRisk.totalAllocatedUsd)}
                          </p>
                        </div>
                        <button
                          type="button"
                          onClick={() => void handleApplyAllRiskParity()}
                          disabled={
                            report.correlationRisk.allocations.length === 0 || busyAction !== null
                          }
                          className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-accent)] bg-[var(--term-accent)]/15 px-3 py-1.5 font-mono text-[11px] font-semibold text-[var(--term-fg-bright)] hover:bg-[var(--term-accent)]/25 transition-colors cursor-pointer disabled:opacity-45 whitespace-nowrap shrink-0"
                        >
                          <Scale className="h-3.5 w-3.5 text-[var(--term-accent)]" aria-hidden="true" />
                          <span>
                            {busyAction === 'parity' ? 'Rebalancing...' : 'Apply Risk-Parity Weights'}
                          </span>
                        </button>
                      </div>

                      <div className="overflow-x-auto">
                        <table className="w-full border-collapse text-left font-mono text-[11px] tabular-nums">
                          <thead>
                            <tr className="border-b border-[var(--term-border)] text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
                              <th className="py-2 pr-2 font-semibold">Bot</th>
                              <th className="px-2 py-2 font-semibold text-right">Ann Vol</th>
                              <th className="px-2 py-2 font-semibold text-right">Avg Corr</th>
                              <th className="px-2 py-2 font-semibold text-right">Current</th>
                              <th className="px-2 py-2 font-semibold text-right">Target Wt</th>
                              <th className="px-2 py-2 font-semibold text-right">Recommended</th>
                              <th className="py-2 pl-2 font-semibold text-right">Delta</th>
                            </tr>
                          </thead>
                          <tbody className="divide-y divide-[var(--term-border)]/45">
                            {report.correlationRisk.allocations.map((a) => (
                              <tr key={a.botId} className="hover:bg-[var(--term-surface)]/45">
                                <td className="py-2 pr-2">
                                  <div className="font-semibold text-[var(--term-fg-bright)]">
                                    {a.botName}
                                  </div>
                                  <div className="text-[10px] text-[var(--term-fg-muted)]">
                                    {a.symbol}
                                  </div>
                                </td>
                                <td className="px-2 py-2 text-right text-[var(--term-fg)]">
                                  {a.annualizedVolPct.toFixed(1)}%
                                </td>
                                <td className="px-2 py-2 text-right text-[var(--term-fg-muted)]">
                                  {a.avgPairwiseCorr.toFixed(2)}
                                </td>
                                <td className="px-2 py-2 text-right text-[var(--term-fg)]">
                                  ${a.currentCapitalUsd.toLocaleString()}
                                  <span className="ml-1 text-[10px] text-[var(--term-fg-muted)]">
                                    ({a.currentWeightPct.toFixed(0)}%)
                                  </span>
                                </td>
                                <td className="px-2 py-2 text-right font-semibold text-[var(--term-accent)]">
                                  {a.targetWeightPct.toFixed(1)}%
                                </td>
                                <td className="px-2 py-2 text-right font-semibold text-[var(--term-fg-bright)]">
                                  ${a.recommendedCapitalUsd.toLocaleString()}
                                </td>
                                <td
                                  className={`py-2 pl-2 text-right font-semibold ${
                                    a.deltaUsd > 50
                                      ? 'text-emerald-400'
                                      : a.deltaUsd < -50
                                      ? 'text-amber-400'
                                      : 'text-[var(--term-fg-muted)]'
                                  }`}
                                >
                                  {a.deltaUsd >= 0 ? '+' : '-'}$
                                  {Math.abs(a.deltaUsd).toLocaleString()}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    </div>
                  </div>
                </>
              )}

              {/* ================================================================ */}
              {/* TAB 4: POST-TRADE EXECUTION ANALYTICS (TCA + MAE/MFE)            */}
              {/* ================================================================ */}
              {activeTab === 'TCA' && (
                <>
                  <div className="grid grid-cols-2 lg:grid-cols-4 divide-y lg:divide-y-0 lg:divide-x divide-[var(--term-border)] rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]">
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">Net Tracked PnL</div>
                      <div
                        className={`mt-0.5 font-mono text-lg font-semibold tabular-nums ${
                          report.tca.netPnlUsd >= 0 ? 'text-emerald-400' : 'text-rose-400'
                        }`}
                      >
                        {formatSignedUsd(report.tca.netPnlUsd)}
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)] tabular-nums">
                        {report.tca.winRatePct.toFixed(1)}% win rate · {report.tca.totalTrades} trades
                      </div>
                    </div>
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">Avg Slippage &amp; Fees</div>
                      <div className="mt-0.5 font-mono text-lg font-semibold text-[var(--term-fg-bright)] tabular-nums">
                        {report.tca.avgSlippageBps.toFixed(1)} bps
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)] tabular-nums">
                        Total fees {formatUsd(report.tca.totalFeesUsd)}
                      </div>
                    </div>
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">Avg MFE / MAE</div>
                      <div className="mt-0.5 font-mono text-lg font-semibold tabular-nums">
                        <span className="text-emerald-400">+{report.tca.avgMfePct.toFixed(2)}%</span>
                        <span className="mx-1 text-[var(--term-fg-muted)]">/</span>
                        <span className="text-rose-400">{report.tca.avgMaePct.toFixed(2)}%</span>
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)] tabular-nums">
                        Median winning MAE {report.tca.medianWinningMaePct.toFixed(2)}%
                      </div>
                    </div>
                    <div className="px-4 py-3">
                      <div className="text-[11px] text-[var(--term-fg-muted)]">MFE Capture Efficiency</div>
                      <div className="mt-0.5 font-mono text-lg font-semibold text-[var(--term-accent)] tabular-nums">
                        {report.tca.avgCaptureEfficiencyPct.toFixed(0)}%
                      </div>
                      <div className="font-mono text-[10.5px] text-[var(--term-fg-muted)]">
                        Realized return / peak excursion
                      </div>
                    </div>
                  </div>

                  {/* Calibration Guidance + Filter Bar */}
                  <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)]/50 px-3.5 py-2">
                    <p className="text-xs text-[var(--term-fg)]">{report.tca.stopOptimizationHint}</p>
                    <div className="flex items-center gap-1.5 shrink-0">
                      <div
                        role="group"
                        aria-label="Filter post-trade ledger"
                        className="inline-flex items-center rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
                      >
                        {(['ALL', 'WINNERS', 'LOSERS', 'LIVE'] as const).map((f) => (
                          <button
                            key={f}
                            type="button"
                            onClick={() => setTcaFilter(f)}
                            className={`rounded px-2 py-0.5 font-mono text-[10.5px] transition-colors cursor-pointer ${
                              tcaFilter === f
                                ? 'bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)] font-semibold'
                                : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                            }`}
                          >
                            {f === 'ALL'
                              ? 'All'
                              : f === 'WINNERS'
                              ? 'Winners'
                              : f === 'LOSERS'
                              ? 'Losers'
                              : `Live (${report.tca.liveTradeCount})`}
                          </button>
                        ))}
                      </div>
                      <button
                        type="button"
                        onClick={handleExportTcaCsv}
                        aria-label="Download TCA CSV report"
                        className="inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 font-mono text-[10.5px] text-[var(--term-fg)] hover:border-[var(--term-border-strong)] hover:text-[var(--term-fg-bright)] cursor-pointer whitespace-nowrap"
                      >
                        <Download className="h-3 w-3" aria-hidden="true" />
                        <span>Export CSV</span>
                      </button>
                    </div>
                  </div>

                  {/* Scatter Chart + Session & Volatility Attribution */}
                  <div className="grid grid-cols-1 xl:grid-cols-12 gap-4 items-stretch">
                    <div className="xl:col-span-6">
                      <MaeMfeScatterChart
                        trades={filteredTcaTrades}
                        medianWinningMaePct={report.tca.medianWinningMaePct}
                      />
                    </div>

                    <div className="xl:col-span-6 grid grid-cols-1 sm:grid-cols-2 gap-3">
                      <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3">
                        <h3 className="mb-2 font-mono text-[11px] font-semibold text-[var(--term-fg-bright)]">
                          PnL by Trading Session (UTC)
                        </h3>
                        <table className="w-full font-mono text-[10.5px] tabular-nums">
                          <thead>
                            <tr className="border-b border-[var(--term-border)] text-[9.5px] uppercase text-[var(--term-fg-muted)]">
                              <th className="py-1 text-left">Session</th>
                              <th className="py-1 text-right">Trades</th>
                              <th className="py-1 text-right">Win %</th>
                              <th className="py-1 text-right">Net PnL</th>
                            </tr>
                          </thead>
                          <tbody className="divide-y divide-[var(--term-border)]/40">
                            {report.tca.bySession.map((b) => (
                              <tr key={b.label}>
                                <td className="py-2 text-[var(--term-fg)]">{b.label.replace('_', ' ')}</td>
                                <td className="py-2 text-right text-[var(--term-fg-muted)]">{b.trades}</td>
                                <td className="py-2 text-right text-[var(--term-fg)]">{b.winRatePct.toFixed(0)}%</td>
                                <td
                                  className={`py-2 text-right font-semibold ${
                                    b.netPnlUsd >= 0 ? 'text-emerald-400' : 'text-rose-400'
                                  }`}
                                >
                                  {formatSignedUsd(b.netPnlUsd)}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>

                      <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3">
                        <h3 className="mb-2 font-mono text-[11px] font-semibold text-[var(--term-fg-bright)]">
                          PnL by Volatility Regime
                        </h3>
                        <table className="w-full font-mono text-[10.5px] tabular-nums">
                          <thead>
                            <tr className="border-b border-[var(--term-border)] text-[9.5px] uppercase text-[var(--term-fg-muted)]">
                              <th className="py-1 text-left">Regime</th>
                              <th className="py-1 text-right">Trades</th>
                              <th className="py-1 text-right">Win %</th>
                              <th className="py-1 text-right">Net PnL</th>
                            </tr>
                          </thead>
                          <tbody className="divide-y divide-[var(--term-border)]/40">
                            {report.tca.byVolatility.map((b) => (
                              <tr key={b.label}>
                                <td className="py-2 text-[var(--term-fg)]">{b.label.replace('_', ' ')}</td>
                                <td className="py-2 text-right text-[var(--term-fg-muted)]">{b.trades}</td>
                                <td className="py-2 text-right text-[var(--term-fg)]">{b.winRatePct.toFixed(0)}%</td>
                                <td
                                  className={`py-2 text-right font-semibold ${
                                    b.netPnlUsd >= 0 ? 'text-emerald-400' : 'text-rose-400'
                                  }`}
                                >
                                  {formatSignedUsd(b.netPnlUsd)}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    </div>
                  </div>

                  {/* Trade-by-Trade TCA Ledger */}
                  <div className="overflow-x-auto max-h-[260px] overflow-y-auto rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]">
                    <table className="w-full border-collapse text-left font-mono text-[11px] tabular-nums">
                      <thead className="sticky top-0 bg-[var(--term-surface)]">
                        <tr className="border-b border-[var(--term-border)] text-[10px] uppercase tracking-wider text-[var(--term-fg-muted)]">
                          <th className="px-3 py-2 font-semibold">Bot / Market</th>
                          <th className="px-3 py-2 font-semibold">Src</th>
                          <th className="px-3 py-2 font-semibold text-right">Hold</th>
                          <th className="px-3 py-2 font-semibold text-right">Return</th>
                          <th className="px-3 py-2 font-semibold text-right">PnL</th>
                          <th className="px-3 py-2 font-semibold text-right">Slippage</th>
                          <th className="px-3 py-2 font-semibold text-right">MAE / MFE</th>
                          <th className="px-3 py-2 font-semibold text-right">Capture</th>
                          <th className="px-3 py-2 font-semibold">Exit Reason</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-[var(--term-border)]/45">
                        {filteredTcaTrades.length === 0 ? (
                          <tr>
                            <td colSpan={9} className="px-3 py-6 text-center text-[var(--term-fg-muted)]">
                              No trades match the selected filter.
                            </td>
                          </tr>
                        ) : (
                          filteredTcaTrades.slice(0, 25).map((t) => (
                            <tr key={t.id} className="hover:bg-[var(--term-surface)]/45">
                              <td className="px-3 py-2">
                                <span className="font-semibold text-[var(--term-fg-bright)]">
                                  {t.botName}
                                </span>
                                <span className="ml-1.5 text-[10px] text-[var(--term-fg-muted)]">
                                  {t.symbol}
                                </span>
                              </td>
                              <td className="px-3 py-2 text-[10px] text-[var(--term-fg-muted)]">
                                {t.source}
                              </td>
                              <td className="px-3 py-2 text-right text-[var(--term-fg-muted)]">
                                {t.holdMinutes}m
                              </td>
                              <td
                                className={`px-3 py-2 text-right font-semibold ${
                                  t.returnPct >= 0 ? 'text-emerald-400' : 'text-rose-400'
                                }`}
                              >
                                {t.returnPct >= 0 ? '+' : ''}
                                {t.returnPct.toFixed(2)}%
                              </td>
                              <td
                                className={`px-3 py-2 text-right font-semibold ${
                                  t.pnlUsd >= 0 ? 'text-emerald-400' : 'text-rose-400'
                                }`}
                              >
                                {formatSignedUsd(t.pnlUsd)}
                              </td>
                              <td className="px-3 py-2 text-right text-[var(--term-fg)]">
                                {t.slippageBps.toFixed(1)} bps
                              </td>
                              <td className="px-3 py-2 text-right">
                                <span className="text-rose-400">{t.maePct.toFixed(2)}%</span>
                                <span className="mx-1 text-[var(--term-fg-muted)]">/</span>
                                <span className="text-emerald-400">+{t.mfePct.toFixed(2)}%</span>
                              </td>
                              <td className="px-3 py-2 text-right text-[var(--term-fg)]">
                                {t.captureEfficiencyPct.toFixed(0)}%
                              </td>
                              <td className="px-3 py-2 text-[10.5px] text-[var(--term-fg-muted)] truncate max-w-[160px]">
                                {t.exitReason}
                              </td>
                            </tr>
                          ))
                        )}
                      </tbody>
                    </table>
                  </div>
                </>
              )}
            </motion.div>
          </AnimatePresence>
        )}
      </div>
    </section>
  );
}
