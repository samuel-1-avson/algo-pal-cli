'use client';

import React, { useMemo, useState } from 'react';
import { useAuthHeaders } from './AuthTokenContext';
import {
  AlertTriangle,
  Bot,
  CheckCircle2,
  ClipboardCheck,
  Copy,
  FileCode2,
  FlaskConical,
  Loader2,
  Play,
  Save,
  ShieldCheck,
  Sparkles,
  TrendingUp,
} from 'lucide-react';
import type { AiStrategyArchitectResult } from '@/lib/gemini';
import {
  renderArchitectAsciiTable,
  type OptimizationGoal,
  type StrategyEnhancementReport,
} from '@/lib/quant/strategy-architect';
import type {
  BacktestResult,
  Instrument,
  MonteCarloResult,
  RiskPolicy,
  StrategyId,
  Timeframe,
} from '@/lib/types';

interface ArchitectApiPayload {
  ai: AiStrategyArchitectResult;
  report: StrategyEnhancementReport;
  monteCarlo: MonteCarloResult;
  marketContext: {
    symbol: string;
    assetClass: string;
    timeframe: Timeframe;
    provider: string;
    candleCount: number;
    lastClose: number;
    regime: string;
    regimeConfidence: number;
    atrPct: number | null;
    rsi14: number | null;
    adx14: number | null;
  };
}

interface AiStrategyArchitectLabProps {
  selectedSymbol: string;
  selectedTimeframe: Timeframe;
  instruments: Instrument[];
  riskPolicy: RiskPolicy | null;
  strictAscii: boolean;
  onDeployCustomBot: (params: {
    name: string;
    strategyId: StrategyId;
    symbol: string;
    timeframe: Timeframe;
    allocatedCapitalUsd: number;
    riskPerTradePct: number;
    stopLossAtrMult: number;
    customYaml: string;
    customStrategyName: string;
    autoStart: boolean;
  }) => Promise<void>;
  onSaveCustomStrategy: (yamlSource: string, createdBy: 'USER' | 'AI_DRAFT') => Promise<void>;
  onLoadYamlToLab: (yaml: string) => void;
  onBacktestResult?: (bt: BacktestResult, mc: MonteCarloResult) => void;
}

const STARTER_STRATEGIES: { label: string; prompt: string; goal: OptimizationGoal }[] = [
  {
    label: 'Trend Pullback',
    prompt:
      'Buy when price is above the 20 EMA in an uptrend and RSI pulls back below 50 to catch continuation waves. Exit when price closes back below the 20 EMA.',
    goal: 'BALANCED',
  },
  {
    label: 'Supertrend Breakout',
    prompt:
      'Enter long when Supertrend flips bullish with positive MACD momentum and strong directional trend. Exit when Supertrend turns bearish.',
    goal: 'MAX_PNL',
  },
  {
    label: 'Bollinger Mean Reversion',
    prompt:
      'Buy oversold dips when price closes below the lower Bollinger Band and RSI is under 35. Take profits when RSI rises above 65 or price touches the upper Bollinger Band.',
    goal: 'HIGH_WIN_RATE',
  },
  {
    label: 'VWAP Money Flow',
    prompt:
      'Go long when price trades above VWAP with positive Chaikin Money Flow and above-average volume confirmation. Exit when price loses VWAP support.',
    goal: 'LOW_DRAWDOWN',
  },
];

const TIMEFRAMES: Timeframe[] = ['5m', '15m', '1h', '4h', '1d'];
const GOALS: { id: OptimizationGoal; label: string; hint: string }[] = [
  { id: 'BALANCED', label: 'Balanced Risk/Return', hint: 'Sharpe + OOS + PnL' },
  { id: 'MAX_PNL', label: 'Maximize Net PnL', hint: 'Return + Profit Factor' },
  { id: 'HIGH_WIN_RATE', label: 'High Win Rate', hint: 'Hit Rate + Consistency' },
  { id: 'LOW_DRAWDOWN', label: 'Low Drawdown', hint: 'Capital Preservation' },
];

export default function AiStrategyArchitectLab({
  selectedSymbol,
  selectedTimeframe,
  instruments,
  riskPolicy,
  strictAscii,
  onDeployCustomBot,
  onSaveCustomStrategy,
  onLoadYamlToLab,
  onBacktestResult,
}: AiStrategyArchitectLabProps) {
  const authHeaders = useAuthHeaders();
  const tradableInstruments = useMemo(
    () => instruments.filter((i) => i.tradableInPaper),
    [instruments]
  );

  const [description, setDescription] = useState<string>(STARTER_STRATEGIES[0].prompt);
  const [symbolOverride, setSymbolOverride] = useState<string | null>(null);
  const symbol = useMemo(() => {
    if (symbolOverride && tradableInstruments.some((i) => i.symbol === symbolOverride)) {
      return symbolOverride;
    }
    return tradableInstruments.some((i) => i.symbol === selectedSymbol)
      ? selectedSymbol
      : tradableInstruments[0]?.symbol ?? 'BTC/USD';
  }, [symbolOverride, selectedSymbol, tradableInstruments]);
  const [timeframe, setTimeframe] = useState<Timeframe>(
    TIMEFRAMES.includes(selectedTimeframe) ? selectedTimeframe : '15m'
  );
  const [goal, setGoal] = useState<OptimizationGoal>('BALANCED');
  const [riskPerTradePct, setRiskPerTradePct] = useState<number>(1.0);

  const [loading, setLoading] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<ArchitectApiPayload | null>(null);

  const [yamlView, setYamlView] = useState<'WINNER' | 'BASELINE'>('WINNER');
  const [botName, setBotName] = useState<string>('');
  const [botCapital, setBotCapital] = useState<number>(10_000);
  const [autoStartBot, setAutoStartBot] = useState<boolean>(true);
  const [deploying, setDeploying] = useState<boolean>(false);
  const [saving, setSaving] = useState<boolean>(false);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<'ASCII' | 'YAML' | null>(null);

  const handleSynthesizeAndEnhance = async () => {
    const trimmed = description.trim();
    if (trimmed.length < 10) {
      setError('Describe your entry, exit, or trading edge in at least 10 characters.');
      return;
    }
    setLoading(true);
    setError(null);
    setStatusMessage(null);
    try {
      const res = await fetch('/api/v1/ai/strategy-architect', {
        method: 'POST',
        headers: authHeaders({ 'Content-Type': 'application/json' }),
        body: JSON.stringify({
          description: trimmed,
          symbol,
          timeframe,
          goal,
          riskPerTradePct,
        }),
      });
      const json = await res.json();
      if (!res.ok) {
        throw new Error(json.error ?? `AI Strategy Architect HTTP ${res.status}`);
      }
      const payload = json as ArchitectApiPayload;
      setResult(payload);
      setYamlView('WINNER');
      const cleanPrefix = payload.report.symbol.split('/')[0].toLowerCase();
      setBotName(`${cleanPrefix}-${payload.ai.strategyName}`.slice(0, 30));
      if (onBacktestResult) {
        onBacktestResult(payload.report.winner.backtest, payload.monteCarlo);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to build and enhance strategy.');
    } finally {
      setLoading(false);
    }
  };

  const handleDeployBot = async () => {
    if (!result) return;
    setDeploying(true);
    setError(null);
    setStatusMessage(null);
    try {
      const winner = result.report.winner;
      const finalName =
        botName.trim().slice(0, 32) ||
        `${result.report.symbol.split('/')[0].toLowerCase()}-${winner.strategy.name}`.slice(0, 32);
      await onDeployCustomBot({
        name: finalName,
        strategyId: 'regime_adaptive',
        symbol: result.report.symbol,
        timeframe: result.report.timeframe,
        allocatedCapitalUsd: botCapital,
        riskPerTradePct: winner.strategy.riskPerTradePct,
        stopLossAtrMult: winner.strategy.stopLossAtrMult,
        customYaml: winner.yamlSource,
        customStrategyName: winner.strategy.name,
        autoStart: autoStartBot,
      });
      setStatusMessage(
        `Deployed "${finalName}" as a ${autoStartBot ? 'LIVE PAPER_TRADING' : 'STAGED'} AI bot on ${
          result.report.symbol
        } (${result.report.timeframe}). View it in Strategy Manager & Execution Log above.`
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to deploy custom AI bot.');
    } finally {
      setDeploying(false);
    }
  };

  const handleSaveToLibrary = async () => {
    if (!result) return;
    setSaving(true);
    setStatusMessage(null);
    try {
      await onSaveCustomStrategy(result.report.winner.yamlSource, 'AI_DRAFT');
      setStatusMessage(
        `Saved "${result.report.winner.strategy.name}" to your SQLite Custom YAML Strategy Library.`
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to save strategy.');
    } finally {
      setSaving(false);
    }
  };

  const asciiTable = useMemo(() => {
    if (!result) return '';
    // Use pure 7-bit ASCII borders (+, -, |) so columns align to 0.0px across all OS/browser monospace fonts
    return renderArchitectAsciiTable(result.report, { strictAscii: true });
  }, [result]);

  const asciiLines = useMemo(() => asciiTable.split('\n'), [asciiTable]);

  const activeYaml = useMemo(() => {
    if (!result) return '';
    return yamlView === 'WINNER'
      ? result.report.winner.yamlSource
      : result.report.baseline.yamlSource;
  }, [result, yamlView]);

  const handleCopy = (kind: 'ASCII' | 'YAML', text: string) => {
    if (!text || typeof navigator === 'undefined' || !navigator.clipboard) return;
    void navigator.clipboard.writeText(text);
    setCopiedKey(kind);
    setTimeout(() => setCopiedKey(null), 1800);
  };

  const fmtUsd = (v: number) => `${v >= 0 ? '+' : '-'}$${Math.abs(v).toFixed(2)}`;
  const fmtPct = (v: number, digits = 2) => `${v >= 0 ? '+' : ''}${v.toFixed(digits)}%`;

  return (
    <section
      aria-label="AI Strategy Architect and Auto-Enhancer Research Lab"
      className="rounded-xl border border-[var(--term-border)] bg-[var(--term-panel)] shadow-sm overflow-hidden"
    >
      {/* Header Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-4 py-3">
        <div className="flex items-center gap-2.5 min-w-0">
          <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border border-[var(--term-accent)]/35 bg-[var(--term-accent-soft)] text-[var(--term-accent)]">
            <FlaskConical className="h-4 w-4" aria-hidden="true" />
          </div>
          <div className="min-w-0">
            <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--term-fg-bright)] truncate">
              AI Strategy Architect &amp; Quant Auto-Enhancer Lab
            </h2>
            <p className="text-[11px] text-[var(--term-fg-muted)] truncate">
              Describe your trading system in plain English — Gemini compiles it, stress-tests 12+ quantitative upgrades on live candles, and deploys it as an active paper AI bot.
            </p>
          </div>
        </div>
        <div className="flex items-center gap-2 text-[10px] font-mono">
          <span className="rounded border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-0.5 text-[var(--term-accent)]">
            ZERO-EVAL YAML ENGINE
          </span>
          <span className="rounded border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-0.5 text-[var(--term-fg-muted)]">
            OOS VALIDATED · PAPER 1X
          </span>
        </div>
      </div>

      {/* Input Composer Grid */}
      <div className="grid grid-cols-1 xl:grid-cols-12 gap-4 p-4 border-b border-[var(--term-border)] bg-[var(--term-bg)]/40">
        <div className="xl:col-span-7 flex flex-col gap-2.5">
          <div className="flex items-center justify-between">
            <label
              htmlFor="strategy-architect-input"
              className="text-[11px] font-semibold uppercase tracking-wider text-[var(--term-fg)]"
            >
              Describe Your Trading Strategy / Rules
            </label>
            <span className="text-[10px] font-mono text-[var(--term-fg-muted)]">
              {description.length} / 1500 chars
            </span>
          </div>

          <textarea
            id="strategy-architect-input"
            rows={4}
            maxLength={1500}
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            placeholder="Example: Buy when price breaks above the 20 EMA with RSI under 55 and rising volume; exit when price closes under the 20 EMA or hits a trailing stop..."
            className="w-full rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3 py-2.5 text-xs text-[var(--term-fg-bright)] placeholder:text-[var(--term-fg-muted)]/70 focus:border-[var(--term-accent)] focus:outline-none leading-relaxed resize-y"
          />

          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-[10px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)] mr-1">
              Starter Blueprints:
            </span>
            {STARTER_STRATEGIES.map((preset) => (
              <button
                key={preset.label}
                type="button"
                onClick={() => {
                  setDescription(preset.prompt);
                  setGoal(preset.goal);
                  setError(null);
                }}
                className="rounded-md border border-[var(--term-border)] bg-[var(--term-surface)] px-2.5 py-1 text-[11px] text-[var(--term-fg)] hover:border-[var(--term-accent)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
              >
                {preset.label}
              </button>
            ))}
          </div>
        </div>

        <div className="xl:col-span-5 flex flex-col justify-between gap-3 rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)]/70 p-3">
          <div className="grid grid-cols-2 gap-2.5">
            <label className="flex flex-col gap-1">
              <span className="text-[10px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)]">
                Target Market
              </span>
              <select
                value={symbol}
                onChange={(e) => setSymbolOverride(e.target.value)}
                className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
              >
                {tradableInstruments.map((inst) => (
                  <option key={inst.symbol} value={inst.symbol}>
                    {inst.symbol} ({inst.assetClass})
                  </option>
                ))}
              </select>
            </label>

            <label className="flex flex-col gap-1">
              <span className="text-[10px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)]">
                Timeframe
              </span>
              <select
                value={timeframe}
                onChange={(e) => setTimeframe(e.target.value as Timeframe)}
                className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
              >
                {TIMEFRAMES.map((tf) => (
                  <option key={tf} value={tf}>
                    {tf} (240 live bars)
                  </option>
                ))}
              </select>
            </label>

            <label className="flex flex-col gap-1">
              <span className="text-[10px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)]">
                Enhancement Goal
              </span>
              <select
                value={goal}
                onChange={(e) => setGoal(e.target.value as OptimizationGoal)}
                className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
              >
                {GOALS.map((g) => (
                  <option key={g.id} value={g.id}>
                    {g.label}
                  </option>
                ))}
              </select>
            </label>

            <label className="flex flex-col gap-1">
              <span className="text-[10px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)]">
                Risk / Trade
              </span>
              <select
                value={String(riskPerTradePct)}
                onChange={(e) => setRiskPerTradePct(Number(e.target.value))}
                className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
              >
                {[0.5, 0.75, 1.0, 1.5, 2.0].map((pct) => (
                  <option key={pct} value={String(pct)}>
                    {pct.toFixed(2)}% Equity (1x Cap)
                  </option>
                ))}
              </select>
            </label>
          </div>

          <button
            type="button"
            disabled={loading}
            onClick={() => void handleSynthesizeAndEnhance()}
            className="flex w-full items-center justify-center gap-2 rounded-lg bg-[var(--term-accent)] px-4 py-2.5 text-xs font-semibold text-black hover:opacity-90 disabled:opacity-60 transition-opacity cursor-pointer"
          >
            {loading ? (
              <>
                <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
                <span>Synthesizing &amp; Running Quant Enhancement Tournament...</span>
              </>
            ) : (
              <>
                <Sparkles className="h-4 w-4" aria-hidden="true" />
                <span>Build &amp; Enhance Algo System</span>
              </>
            )}
          </button>
        </div>
      </div>

      {/* Error / Status Banners */}
      {error && (
        <div className="mx-4 mt-3 flex items-start gap-2 rounded-lg border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-300">
          <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
          <span>{error}</span>
        </div>
      )}

      {statusMessage && (
        <div className="mx-4 mt-3 flex items-start gap-2 rounded-lg border border-emerald-500/40 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-300">
          <CheckCircle2 className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
          <span>{statusMessage}</span>
        </div>
      )}

      {/* Results Dashboard */}
      {result ? (
        <div className="p-4 space-y-4">
          {/* Executive Summary + Verdict */}
          <div className="flex flex-wrap items-start justify-between gap-3 rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)]/60 p-3">
            <div className="space-y-1 max-w-3xl">
              <div className="flex flex-wrap items-center gap-2">
                <span className="font-mono text-xs font-semibold text-[var(--term-fg-bright)]">
                  {result.report.winner.strategy.name}
                </span>
                <span
                  className={`rounded px-2 py-0.5 font-mono text-[10px] font-semibold ${
                    result.report.deltas.improved
                      ? 'bg-emerald-500/15 text-emerald-400 border border-emerald-500/35'
                      : 'bg-amber-500/15 text-amber-300 border border-amber-500/35'
                  }`}
                >
                  {result.report.deltas.improved
                    ? `AI ENHANCED WINNER (${fmtPct(result.report.deltas.returnDeltaPct)} vs BASELINE)`
                    : 'BASELINE RETAINED (STRONGEST OOS SCORE)'}
                </span>
                <span className="font-mono text-[10px] text-[var(--term-fg-muted)]">
                  {result.marketContext.symbol} · {result.marketContext.timeframe} ·{' '}
                  {result.marketContext.provider} ({result.report.candleCount} bars /{' '}
                  {result.report.oosCandleCount} OOS)
                </span>
              </div>
              <p className="text-xs text-[var(--term-fg)] leading-relaxed">{result.ai.summary}</p>
            </div>

            <div className="text-right font-mono text-[10px] text-[var(--term-fg-muted)] shrink-0">
              <div>REGIME: {result.marketContext.regime.replace(/_/g, ' ')}</div>
              <div>
                MODEL: {result.ai.model} · LAST: ${result.marketContext.lastClose.toLocaleString()}
              </div>
            </div>
          </div>

          {/* Before vs. After KPI Comparison Strip */}
          <div className="grid grid-cols-2 md:grid-cols-5 gap-2.5">
            {/* Net PnL */}
            <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 font-mono">
              <div className="text-[10px] uppercase text-[var(--term-fg-muted)]">Net PnL ($100k)</div>
              <div
                className={`mt-1 text-base font-semibold ${
                  result.report.winner.backtest.metrics.netPnl >= 0
                    ? 'text-emerald-400'
                    : 'text-red-400'
                }`}
              >
                {fmtUsd(result.report.winner.backtest.metrics.netPnl)}
              </div>
              <div className="mt-1 flex items-center justify-between text-[10px] text-[var(--term-fg-muted)]">
                <span>Base: {fmtUsd(result.report.baseline.backtest.metrics.netPnl)}</span>
                <span
                  className={
                    result.report.deltas.netPnlDeltaUsd >= 0 ? 'text-emerald-400' : 'text-red-400'
                  }
                >
                  {fmtUsd(result.report.deltas.netPnlDeltaUsd)}
                </span>
              </div>
            </div>

            {/* Return % */}
            <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 font-mono">
              <div className="text-[10px] uppercase text-[var(--term-fg-muted)]">Total Return</div>
              <div
                className={`mt-1 text-base font-semibold ${
                  result.report.winner.backtest.metrics.totalReturnPct >= 0
                    ? 'text-emerald-400'
                    : 'text-red-400'
                }`}
              >
                {fmtPct(result.report.winner.backtest.metrics.totalReturnPct)}
              </div>
              <div className="mt-1 flex items-center justify-between text-[10px] text-[var(--term-fg-muted)]">
                <span>Base: {fmtPct(result.report.baseline.backtest.metrics.totalReturnPct)}</span>
                <span
                  className={
                    result.report.deltas.returnDeltaPct >= 0 ? 'text-emerald-400' : 'text-red-400'
                  }
                >
                  {fmtPct(result.report.deltas.returnDeltaPct)}
                </span>
              </div>
            </div>

            {/* Win Rate */}
            <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 font-mono">
              <div className="text-[10px] uppercase text-[var(--term-fg-muted)]">Causal Win Rate</div>
              <div className="mt-1 text-base font-semibold text-[var(--term-fg-bright)]">
                {result.report.winner.backtest.metrics.winRatePct.toFixed(1)}%
              </div>
              <div className="mt-1 flex items-center justify-between text-[10px] text-[var(--term-fg-muted)]">
                <span>
                  Base: {result.report.baseline.backtest.metrics.winRatePct.toFixed(1)}%
                </span>
                <span
                  className={
                    result.report.deltas.winRateDeltaPct >= 0 ? 'text-emerald-400' : 'text-amber-300'
                  }
                >
                  {fmtPct(result.report.deltas.winRateDeltaPct, 1)}
                </span>
              </div>
            </div>

            {/* Profit Factor & Sharpe */}
            <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 font-mono">
              <div className="text-[10px] uppercase text-[var(--term-fg-muted)]">
                Profit Factor / Sharpe
              </div>
              <div className="mt-1 text-base font-semibold text-[var(--term-fg-bright)]">
                {Math.min(9.99, result.report.winner.backtest.metrics.profitFactor).toFixed(2)}x{' '}
                <span className="text-xs text-[var(--term-accent)]">
                  / {result.report.winner.backtest.metrics.sharpeRatio.toFixed(2)}
                </span>
              </div>
              <div className="mt-1 flex items-center justify-between text-[10px] text-[var(--term-fg-muted)]">
                <span>
                  Base: {Math.min(9.99, result.report.baseline.backtest.metrics.profitFactor).toFixed(2)}x
                </span>
                <span
                  className={
                    result.report.deltas.sharpeDelta >= 0 ? 'text-emerald-400' : 'text-red-400'
                  }
                >
                  {result.report.deltas.sharpeDelta >= 0 ? '+' : ''}
                  {result.report.deltas.sharpeDelta.toFixed(2)} SR
                </span>
              </div>
            </div>

            {/* Max Drawdown & Monte Carlo */}
            <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 font-mono">
              <div className="text-[10px] uppercase text-[var(--term-fg-muted)]">
                Max DD / MC 95% DD
              </div>
              <div className="mt-1 text-base font-semibold text-amber-300">
                -{result.report.winner.backtest.metrics.maxDrawdownPct.toFixed(2)}%
              </div>
              <div className="mt-1 flex items-center justify-between text-[10px] text-[var(--term-fg-muted)]">
                <span>
                  Base: -{result.report.baseline.backtest.metrics.maxDrawdownPct.toFixed(2)}%
                </span>
                <span>MC95: -{result.monteCarlo.p95MaxDrawdownPct.toFixed(1)}%</span>
              </div>
            </div>
          </div>

          {/* ASCII Enhancement Tournament Ledger */}
          <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] overflow-hidden">
            <div className="flex items-center justify-between border-b border-[var(--term-border)] bg-[var(--term-surface)]/80 px-3 py-2">
              <div className="flex items-center gap-2 text-[11px] font-mono text-[var(--term-fg-bright)]">
                <TrendingUp className="h-3.5 w-3.5 text-[var(--term-accent)]" aria-hidden="true" />
                <span>BEFORE vs. AFTER QUANT ENHANCEMENT TOURNAMENT (ASCII LEDGER)</span>
              </div>
              <button
                type="button"
                onClick={() => handleCopy('ASCII', asciiTable)}
                className="inline-flex items-center gap-1 rounded border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-0.5 text-[10px] font-mono text-[var(--term-fg)] hover:border-[var(--term-accent)] cursor-pointer"
              >
                {copiedKey === 'ASCII' ? (
                  <>
                    <ClipboardCheck className="h-3 w-3 text-emerald-400" aria-hidden="true" />
                    <span>COPIED</span>
                  </>
                ) : (
                  <>
                    <Copy className="h-3 w-3" aria-hidden="true" />
                    <span>COPY ASCII</span>
                  </>
                )}
              </button>
            </div>
            <div className="overflow-x-auto p-3">
              <div
                role="region"
                aria-label="Strategy Enhancement ASCII Table"
                className="inline-block min-w-full font-mono font-normal text-[11px] leading-[1.55] whitespace-pre select-text"
              >
                {asciiLines.map((line, idx) => {
                  const isRule = line.startsWith('+');
                  const isHeader = idx === 1;
                  const isWinnerRow = line.startsWith('| * ');
                  const isBaseRow = line.startsWith('| > ');
                  const isDeltaRow = line.startsWith('| UPGRADE DELTA') || line.startsWith('| BASELINE RETAINED');
                  const rowColor = isRule
                    ? 'text-[var(--term-border-strong)]'
                    : isHeader
                    ? 'text-[var(--term-fg-muted)]'
                    : isWinnerRow
                    ? 'text-emerald-400'
                    : isBaseRow
                    ? 'text-amber-300'
                    : isDeltaRow
                    ? result.report.deltas.improved
                      ? 'text-[var(--term-accent)]'
                      : 'text-[var(--term-fg-muted)]'
                    : 'text-[var(--term-fg)]';
                  return (
                    <div key={idx} className={rowColor}>
                      {line}
                    </div>
                  );
                })}
              </div>
              <div className="mt-2 font-mono text-[10px] text-[var(--term-fg-muted)]">
                Legend: &quot;&gt;&quot; = Your Original Baseline {strictAscii ? '|' : '·'} &quot;*&quot; = AI/Quant Enhanced Winner {strictAscii ? '|' : '·'} OOS RET = Unseen trailing {result.report.oosCandleCount}-bar out-of-sample holdout {strictAscii ? '|' : '·'} 4 bps fee + 3 bps slippage.
              </div>
            </div>
          </div>

          {/* 3-Column AI Diagnosis & Upgrade Intelligence */}
          <div className="grid grid-cols-1 lg:grid-cols-3 gap-3">
            <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)]/50 p-3 space-y-2">
              <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-amber-300">
                <AlertTriangle className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Baseline Blind Spots Detected</span>
              </div>
              <ul className="space-y-1.5 text-xs text-[var(--term-fg)]">
                {result.ai.weaknesses.map((w, idx) => (
                  <li key={idx} className="flex gap-2 leading-snug">
                    <span className="font-mono text-amber-400 shrink-0">-</span>
                    <span>{w}</span>
                  </li>
                ))}
              </ul>
            </div>

            <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)]/50 p-3 space-y-2">
              <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-emerald-400">
                <Sparkles className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Applied Quant Upgrades</span>
              </div>
              <ul className="space-y-1.5 text-xs text-[var(--term-fg)]">
                {(result.report.appliedUpgrades.length > 0
                  ? result.report.appliedUpgrades
                  : result.ai.enhancementRationale
                ).map((item, idx) => (
                  <li key={idx} className="flex gap-2 leading-snug">
                    <span className="font-mono text-emerald-400 shrink-0">+</span>
                    <span>{item}</span>
                  </li>
                ))}
              </ul>
            </div>

            <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)]/50 p-3 space-y-2">
              <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-[var(--term-accent)]">
                <ShieldCheck className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Recommended AI Bot Controls</span>
              </div>
              <ul className="space-y-1.5 text-xs text-[var(--term-fg)]">
                {result.ai.suggestedBotFeatures.map((feat, idx) => (
                  <li key={idx} className="flex gap-2 leading-snug">
                    <span className="font-mono text-[var(--term-accent)] shrink-0">*</span>
                    <span>{feat}</span>
                  </li>
                ))}
              </ul>
            </div>
          </div>

          {/* YAML Spec Viewer + 1-Click AI Bot Deployment Bar */}
          <div className="grid grid-cols-1 xl:grid-cols-12 gap-3">
            <div className="xl:col-span-7 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] overflow-hidden">
              <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-3 py-2">
                <div className="flex items-center gap-1.5">
                  <FileCode2 className="h-3.5 w-3.5 text-[var(--term-accent)]" aria-hidden="true" />
                  <span className="font-mono text-[11px] text-[var(--term-fg-bright)]">
                    VALIDATED STRATEGY YAML
                  </span>
                </div>
                <div className="flex items-center gap-1.5 font-mono text-[10px]">
                  <button
                    type="button"
                    onClick={() => setYamlView('WINNER')}
                    className={`rounded px-2 py-0.5 cursor-pointer ${
                      yamlView === 'WINNER'
                        ? 'bg-[var(--term-accent)] text-black font-semibold'
                        : 'border border-[var(--term-border)] text-[var(--term-fg-muted)]'
                    }`}
                  >
                    ENHANCED WINNER
                  </button>
                  <button
                    type="button"
                    onClick={() => setYamlView('BASELINE')}
                    className={`rounded px-2 py-0.5 cursor-pointer ${
                      yamlView === 'BASELINE'
                        ? 'bg-[var(--term-accent)] text-black font-semibold'
                        : 'border border-[var(--term-border)] text-[var(--term-fg-muted)]'
                    }`}
                  >
                    USER BASELINE
                  </button>
                  <button
                    type="button"
                    onClick={() => handleCopy('YAML', activeYaml)}
                    className="rounded border border-[var(--term-border)] px-2 py-0.5 text-[var(--term-fg)] hover:border-[var(--term-accent)] cursor-pointer"
                  >
                    {copiedKey === 'YAML' ? 'COPIED' : 'COPY'}
                  </button>
                </div>
              </div>
              <pre className="p-3 font-mono text-[11px] leading-[1.5] text-[var(--term-fg)] whitespace-pre-wrap break-words m-0">
                {activeYaml}
              </pre>
            </div>

            <div className="xl:col-span-5 flex flex-col justify-between gap-3 rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-surface)]/80 p-3.5">
              <div className="space-y-2.5">
                <div className="flex items-center gap-2 text-xs font-semibold text-[var(--term-fg-bright)]">
                  <Bot className="h-4 w-4 text-[var(--term-accent)]" aria-hidden="true" />
                  <span>Deploy Enhanced System as Paper AI Bot</span>
                </div>

                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                  <label className="flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Bot Name
                    </span>
                    <input
                      type="text"
                      maxLength={32}
                      value={botName}
                      onChange={(e) => setBotName(e.target.value)}
                      className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                    />
                  </label>
                  <label className="flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Paper Allocation
                    </span>
                    <select
                      value={String(botCapital)}
                      onChange={(e) => setBotCapital(Number(e.target.value))}
                      className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                    >
                      {[5000, 10000, 15000, 25000].map((amt) => (
                        <option key={amt} value={String(amt)}>
                          ${amt.toLocaleString()} Virtual USD
                        </option>
                      ))}
                    </select>
                  </label>
                </div>

                <label className="flex items-center gap-2 text-xs text-[var(--term-fg)] cursor-pointer select-none">
                  <input
                    type="checkbox"
                    checked={autoStartBot}
                    onChange={(e) => setAutoStartBot(e.target.checked)}
                    className="rounded border-[var(--term-border-strong)] accent-[var(--term-accent)]"
                  />
                  <span>
                    Auto-start immediately in Paper Mode (appears in Strategy Manager &amp; Execution Log)
                  </span>
                </label>

                {riskPolicy?.killSwitchActive && (
                  <p className="text-[11px] text-amber-300 font-mono">
                    Kill Switch is currently armed — bot will be staged until Risk Kill Switch is disarmed.
                  </p>
                )}
              </div>

              <div className="space-y-2">
                <button
                  type="button"
                  disabled={deploying}
                  onClick={() => void handleDeployBot()}
                  className="flex w-full items-center justify-center gap-2 rounded-lg bg-emerald-500 px-3 py-2 text-xs font-semibold text-black hover:bg-emerald-400 disabled:opacity-60 transition-colors cursor-pointer"
                >
                  {deploying ? (
                    <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
                  ) : (
                    <Play className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                  <span>Deploy Enhanced Algo as Active AI Bot</span>
                </button>

                <div className="grid grid-cols-2 gap-2">
                  <button
                    type="button"
                    disabled={saving}
                    onClick={() => void handleSaveToLibrary()}
                    className="flex items-center justify-center gap-1.5 rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-2.5 py-1.5 text-[11px] text-[var(--term-fg)] hover:border-[var(--term-accent)] hover:text-[var(--term-fg-bright)] cursor-pointer"
                  >
                    <Save className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>{saving ? 'Saving...' : 'Save to Library'}</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => onLoadYamlToLab(result.report.winner.yamlSource)}
                    className="flex items-center justify-center gap-1.5 rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-2.5 py-1.5 text-[11px] text-[var(--term-fg)] hover:border-[var(--term-accent)] hover:text-[var(--term-fg-bright)] cursor-pointer"
                  >
                    <FileCode2 className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>Edit in YAML Lab</span>
                  </button>
                </div>
              </div>
            </div>
          </div>
        </div>
      ) : (
        <div className="px-4 py-3.5 bg-[var(--term-bg)]/30 flex flex-wrap items-center justify-between gap-2 text-[11px] font-mono text-[var(--term-fg-muted)]">
          <span>
            Ready: Enter your trading strategy above or pick a starter blueprint, then click &quot;Build &amp; Enhance Algo System&quot; to benchmark Baseline vs. AI-Enhanced variants on live market data.
          </span>
          <span className="text-[var(--term-accent)]">
            ATR Trail · Asymmetric R:R TP · Post-Stop Cooldown · OOS Holdout
          </span>
        </div>
      )}
    </section>
  );
}
