'use client';

import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { useAuthHeaders } from './AuthTokenContext';
import { motion } from 'motion/react';
import {
  Activity,
  AlertTriangle,
  Bot,
  CheckCircle2,
  Cpu,
  Layers,
  Pause,
  Play,
  Plus,
  RefreshCw,
  ShieldCheck,
  Sparkles,
  Square,
  Target,
  Trash2,
  TrendingDown,
  TrendingUp,
  Zap,
} from 'lucide-react';
import type {
  Instrument,
  MarketPredictionBrief,
  PaperOrder,
  PaperPosition,
  RiskPolicy,
  StrategyDefinition,
  StrategyId,
  Timeframe,
  TradingBot,
} from '@/lib/types';
import { STRATEGY_REGISTRY } from '@/lib/quant/strategies';
import StrategyManager from './StrategyManager';

export interface AiBotCommandCenterProps {
  selectedSymbol: string;
  selectedTimeframe: Timeframe;
  instruments: Instrument[];
  bots: TradingBot[];
  orders?: PaperOrder[];
  positions?: PaperPosition[];
  riskPolicy: RiskPolicy | null;
  strictAscii?: boolean;
  onCreateBot: (input: {
    name: string;
    strategyId: StrategyId;
    symbol: string;
    timeframe: Timeframe;
    allocatedCapitalUsd: number;
    riskPerTradePct: number;
    stopLossAtrMult: number;
  }) => Promise<void>;
  onBotAction: (botId: string, op: 'start' | 'pause' | 'stop') => Promise<void>;
  onDeleteBot: (botId: string) => Promise<void>;
  onDeployBotFleet: (autoStart: boolean) => Promise<{ deployedCount: number }>;
  onTickBots: () => Promise<void>;
  onExecutePredictedTrade: (params: {
    symbol: string;
    side: 'BUY' | 'SELL';
    stopLossPrice?: number;
    takeProfitPrice?: number;
    allocatedUsd: number;
    riskPct: number;
  }) => Promise<{ orderId?: string; status?: string; fillPrice?: number | null; error?: string }>;
}

const CATEGORY_FILTERS: { id: 'ALL' | StrategyDefinition['category']; label: string }[] = [
  { id: 'ALL', label: 'All (14)' },
  { id: 'ENSEMBLE', label: 'AI / Ensemble' },
  { id: 'TREND', label: 'Trend' },
  { id: 'MEAN_REVERSION', label: 'Mean Rev' },
  { id: 'BREAKOUT', label: 'Breakout' },
  { id: 'FLOW', label: 'Flow' },
  { id: 'MOMENTUM', label: 'Momentum' },
  { id: 'REGIME', label: 'Regime' },
];

const TIMEFRAMES: Timeframe[] = ['1m', '5m', '15m', '1h', '4h', '1d'];

function fmtPrice(v: number): string {
  if (!Number.isFinite(v)) return '--';
  if (v >= 1000) return v.toLocaleString('en-US', { minimumFractionDigits: 1, maximumFractionDigits: 2 });
  if (v >= 10) return v.toFixed(2);
  return v.toFixed(4);
}

export default function AiBotCommandCenter({
  selectedSymbol,
  selectedTimeframe,
  instruments,
  bots,
  orders = [],
  positions = [],
  riskPolicy,
  strictAscii = false,
  onCreateBot,
  onBotAction,
  onDeleteBot,
  onDeployBotFleet,
  onTickBots,
  onExecutePredictedTrade,
}: AiBotCommandCenterProps) {
  const authHeaders = useAuthHeaders();
  const [prediction, setPrediction] = useState<MarketPredictionBrief | null>(null);
  const [analyzing, setAnalyzing] = useState<boolean>(false);
  const [aiBriefLoading, setAiBriefLoading] = useState<boolean>(false);
  const [analysisError, setAnalysisError] = useState<string | null>(null);

  const [categoryFilter, setCategoryFilter] = useState<'ALL' | StrategyDefinition['category']>('ALL');
  const [botTicking, setBotTicking] = useState<boolean>(false);
  const [fleetBusy, setFleetBusy] = useState<boolean>(false);
  const [execBusy, setExecBusy] = useState<boolean>(false);
  const [execFeedback, setExecFeedback] = useState<{ tone: 'ok' | 'err'; text: string } | null>(null);
  const [tradeNotional, setTradeNotional] = useState<string>('5000');

  // Custom bot builder state
  const [botName, setBotName] = useState<string>('');
  const [botStrategy, setBotStrategy] = useState<StrategyId>('ai_adaptive_ensemble');
  const [botSymbol, setBotSymbol] = useState<string>(selectedSymbol);
  const [botTimeframe, setBotTimeframe] = useState<Timeframe>(selectedTimeframe);
  const [botCapital, setBotCapital] = useState<string>('15000');
  const [botRiskPct, setBotRiskPct] = useState<string>('0.75');
  const [botAtrMult, setBotAtrMult] = useState<string>('1.8');

  const tradableInstruments = useMemo(
    () => instruments.filter((i) => i.tradableInPaper),
    [instruments]
  );

  const runAnalysis = useCallback(
    async (symbol: string, timeframe: Timeframe, includeAiBrief: boolean) => {
      if (includeAiBrief) setAiBriefLoading(true);
      else setAnalyzing(true);
      setAnalysisError(null);

      try {
        const res = await fetch('/api/v1/bots/analyze', {
          method: 'POST',
          headers: authHeaders({ 'Content-Type': 'application/json' }),
          body: JSON.stringify({ symbol, timeframe, includeAiBrief }),
        });
        const json = (await res.json()) as MarketPredictionBrief & { error?: string };
        if (!res.ok) {
          throw new Error(json.error ?? `Analysis failed (HTTP ${res.status})`);
        }
        setPrediction(json);
      } catch (err) {
        setAnalysisError(err instanceof Error ? err.message : 'Unable to analyze market');
      } finally {
        setAnalyzing(false);
        setAiBriefLoading(false);
      }
    },
    [authHeaders]
  );

  useEffect(() => {
    let cancelled = false;
    const load = async () => {
      try {
        const res = await fetch('/api/v1/bots/analyze', {
          method: 'POST',
          headers: authHeaders({ 'Content-Type': 'application/json' }),
          body: JSON.stringify({
            symbol: selectedSymbol,
            timeframe: selectedTimeframe,
            includeAiBrief: false,
          }),
        });
        const json = (await res.json()) as MarketPredictionBrief & { error?: string };
        if (cancelled) return;
        if (!res.ok) {
          setAnalysisError(json.error ?? `Analysis failed (HTTP ${res.status})`);
        } else {
          setPrediction(json);
          setAnalysisError(null);
        }
      } catch (err) {
        if (!cancelled) {
          setAnalysisError(err instanceof Error ? err.message : 'Failed to load prediction');
        }
      }
    };
    void load();
    return () => {
      cancelled = true;
    };
  }, [selectedSymbol, selectedTimeframe, authHeaders]);

  const filteredAlgos = useMemo(() => {
    if (!prediction) return [];
    if (categoryFilter === 'ALL') return prediction.algorithms;
    return prediction.algorithms.filter((a) => a.category === categoryFilter);
  }, [prediction, categoryFilter]);

  const runningBotsCount = bots.filter((b) => b.status === 'PAPER_TRADING').length;

  const handleQuickDeployAlgo = async (strategyId: StrategyId, autoLabel?: string) => {
    setExecFeedback(null);
    const shortSym = selectedSymbol.split('/')[0].toLowerCase();
    const shortStrat = strategyId.replace(/_/g, '-').slice(0, 16);
    await onCreateBot({
      name: autoLabel || `${shortSym}-${shortStrat}`,
      strategyId,
      symbol: selectedSymbol,
      timeframe: selectedTimeframe,
      allocatedCapitalUsd: 15_000,
      riskPerTradePct: 0.75,
      stopLossAtrMult: 1.8,
    });
    setExecFeedback({
      tone: 'ok',
      text: `Deployed paper bot (${strategyId}) on ${selectedSymbol} ${selectedTimeframe}. Click START to activate live bracket execution.`,
    });
  };

  const handleExecuteBlueprint = async () => {
    if (!prediction) return;
    setExecBusy(true);
    setExecFeedback(null);
    try {
      const side: 'BUY' | 'SELL' = prediction.blueprint.action === 'SELL' ? 'SELL' : 'BUY';
      const result = await onExecutePredictedTrade({
        symbol: prediction.symbol,
        side,
        stopLossPrice: side === 'BUY' ? prediction.blueprint.stopLossPrice : undefined,
        takeProfitPrice: side === 'BUY' ? prediction.blueprint.takeProfit2Price : undefined,
        allocatedUsd: Math.max(500, Number(tradeNotional) || 5000),
        riskPct: prediction.blueprint.suggestedRiskPct,
      });
      if (result.error) {
        setExecFeedback({ tone: 'err', text: result.error });
      } else {
        setExecFeedback({
          tone: 'ok',
          text: `${side} ${side === 'BUY' ? 'BRACKET' : 'MARKET'} order ${result.orderId ?? ''} (${result.status ?? 'FILLED'}) @ ${
            result.fillPrice ? fmtPrice(result.fillPrice) : fmtPrice(prediction.lastPrice)
          } via Risk Engine.`,
        });
      }
    } finally {
      setExecBusy(false);
    }
  };

  const selectedSpec =
    STRATEGY_REGISTRY.find((s) => s.id === botStrategy) ?? STRATEGY_REGISTRY[0];

  const dirColor =
    prediction?.direction === 'BULLISH'
      ? 'text-[var(--term-up)]'
      : prediction?.direction === 'BEARISH'
      ? 'text-[var(--term-down)]'
      : 'text-[var(--term-warn)]';

  return (
    <div className="divide-y divide-[var(--term-border)] text-xs" data-testid="ai-bot-command-center">
      {/* SECTION 1: LIVE 14-ALGO MARKET PREDICTION & EXECUTION BLUEPRINT */}
      <div className="p-4 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <Cpu className="h-4 w-4 text-[var(--term-accent)]" aria-hidden="true" />
              <h3 className="text-sm font-semibold tracking-tight text-[var(--term-fg-bright)]">
                AI Multi-Algo Market Predictor &amp; Execution Blueprint
              </h3>
              <span className="font-mono text-[11px] text-[var(--term-fg-muted)]">
                {selectedSymbol} · {selectedTimeframe} · 14 Algorithms
              </span>
            </div>
            <p className="text-[11px] text-[var(--term-fg-muted)] mt-0.5">
              Strictly causal 14-algorithm tournament + 6-factor market deep-dive with ATR-calibrated Bracket orders routed through the Risk Engine.
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={analyzing || aiBriefLoading}
              onClick={() => runAnalysis(selectedSymbol, selectedTimeframe, false)}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--term-fg)] hover:border-[var(--term-border-strong)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer disabled:opacity-50"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${analyzing ? 'animate-spin' : ''}`} aria-hidden="true" />
              <span>{analyzing ? 'Scanning 14 Algos...' : 'Refresh 14-Algo Scan'}</span>
            </button>

            <button
              type="button"
              disabled={aiBriefLoading || analyzing}
              onClick={() => runAnalysis(selectedSymbol, selectedTimeframe, true)}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--term-accent)] bg-[var(--term-surface-alt)] px-3 py-1.5 text-[11px] font-semibold text-[var(--term-fg-bright)] hover:bg-[var(--term-accent)] hover:text-[var(--term-accent-fg)] transition-colors cursor-pointer disabled:opacity-50"
            >
              <Sparkles className={`h-3.5 w-3.5 ${aiBriefLoading ? 'animate-pulse' : ''}`} aria-hidden="true" />
              <span>{aiBriefLoading ? 'Synthesizing AI Brief...' : 'AI Deep-Dive Brief'}</span>
            </button>
          </div>
        </div>

        {analysisError && (
          <div className="flex items-center gap-2 rounded-lg border border-[var(--term-down)]/50 bg-[var(--term-bg)] px-3 py-2 text-[11px] text-[var(--term-down)]">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span>{analysisError}</span>
          </div>
        )}

        {execFeedback && (
          <div
            className={`flex items-center justify-between gap-2 rounded-lg border px-3 py-2 text-[11px] ${
              execFeedback.tone === 'ok'
                ? 'border-[var(--term-up)]/50 bg-[var(--term-bg)] text-[var(--term-up)]'
                : 'border-[var(--term-down)]/50 bg-[var(--term-bg)] text-[var(--term-down)]'
            }`}
          >
            <div className="flex items-center gap-2">
              {execFeedback.tone === 'ok' ? (
                <CheckCircle2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              ) : (
                <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              )}
              <span>{execFeedback.text}</span>
            </div>
            <button
              type="button"
              onClick={() => setExecFeedback(null)}
              className="text-[10px] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
            >
              Dismiss
            </button>
          </div>
        )}

        {!prediction ? (
          <div className="rounded-xl border border-[var(--term-border)] bg-[var(--term-bg)] p-6 text-center text-[11px] text-[var(--term-fg-muted)]">
            Evaluating all 14 causal algorithms on live {selectedSymbol} ({selectedTimeframe}) market bars...
          </div>
        ) : (
          <div className="space-y-4">
            {/* Top 3-Card Summary Row: Forecast + 6-Factor Matrix + Actionable Execution Blueprint */}
            <div className="grid grid-cols-1 xl:grid-cols-12 gap-3">
              {/* Card A: Directional Prediction & Consensus */}
              <div className="xl:col-span-4 rounded-xl border border-[var(--term-border)] bg-[var(--term-bg)] p-3.5 flex flex-col justify-between space-y-3">
                <div className="flex items-start justify-between gap-2">
                  <div>
                    <div className="text-[10px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)]">
                      Market Forecast · {prediction.provider}
                    </div>
                    <div className={`mt-1 flex items-center gap-2 text-lg font-bold tracking-tight ${dirColor}`}>
                      {prediction.direction === 'BULLISH' ? (
                        <TrendingUp className="h-5 w-5" aria-hidden="true" />
                      ) : prediction.direction === 'BEARISH' ? (
                        <TrendingDown className="h-5 w-5" aria-hidden="true" />
                      ) : (
                        <Activity className="h-5 w-5" aria-hidden="true" />
                      )}
                      <span>{prediction.direction}</span>
                    </div>
                  </div>

                  <div className="text-right">
                    <div className="text-[10px] font-mono text-[var(--term-fg-muted)]">CONFIDENCE</div>
                    <div className="font-mono text-lg font-bold text-[var(--term-fg-bright)] tabular-nums">
                      {prediction.confidencePct}%
                    </div>
                  </div>
                </div>

                {/* Confidence bar */}
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between text-[10px] font-mono text-[var(--term-fg-muted)]">
                    <span>Composite Score: {prediction.compositeScore > 0 ? `+${prediction.compositeScore}` : prediction.compositeScore}</span>
                    <span>Regime: {prediction.regime.replace(/_/g, ' ')}</span>
                  </div>
                  <div className="h-1.5 w-full rounded-full bg-[var(--term-surface-alt)] overflow-hidden">
                    <div
                      className={`h-full transition-all duration-300 ${
                        prediction.direction === 'BULLISH'
                          ? 'bg-[var(--term-up)]'
                          : prediction.direction === 'BEARISH'
                          ? 'bg-[var(--term-down)]'
                          : 'bg-[var(--term-warn)]'
                      }`}
                      style={{ width: `${prediction.confidencePct}%` }}
                    />
                  </div>
                </div>

                {/* 14-Algo Vote Split */}
                <div className="border-t border-[var(--term-border)]/70 pt-2.5 space-y-1.5">
                  <div className="flex items-center justify-between text-[10px] font-mono">
                    <span className="text-[var(--term-fg-muted)]">14-ALGO CONSENSUS</span>
                    <span className="tabular-nums">
                      <span className="text-[var(--term-up)] font-semibold">{prediction.consensus.buyCount} BUY</span>
                      {' · '}
                      <span className="text-[var(--term-fg-muted)]">{prediction.consensus.holdCount} HOLD</span>
                      {' · '}
                      <span className="text-[var(--term-down)] font-semibold">{prediction.consensus.sellCount} SELL</span>
                    </span>
                  </div>
                  <div className="flex h-1.5 w-full overflow-hidden rounded-full bg-[var(--term-surface-alt)]">
                    <div
                      className="bg-[var(--term-up)]"
                      style={{ width: `${(prediction.consensus.buyCount / 14) * 100}%` }}
                    />
                    <div
                      className="bg-[var(--term-fg-muted)]/40"
                      style={{ width: `${(prediction.consensus.holdCount / 14) * 100}%` }}
                    />
                    <div
                      className="bg-[var(--term-down)]"
                      style={{ width: `${(prediction.consensus.sellCount / 14) * 100}%` }}
                    />
                  </div>
                  <div className="text-[10px] text-[var(--term-fg-muted)]">
                    #1 Edge Algo:{' '}
                    <span className="text-[var(--term-fg-bright)] font-medium">
                      {prediction.topAlgorithm.name}
                    </span>{' '}
                    ({prediction.topAlgorithm.winRatePct}% WR · PF {prediction.topAlgorithm.profitFactor})
                  </div>
                </div>
              </div>

              {/* Card B: 6-Factor Deep-Dive Matrix */}
              <div className="xl:col-span-4 rounded-xl border border-[var(--term-border)] bg-[var(--term-bg)] p-3.5 space-y-2">
                <div className="flex items-center justify-between">
                  <span className="text-[10px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)]">
                    6-Factor Deep-Dive Analysis
                  </span>
                  <span className="font-mono text-[10px] text-[var(--term-fg-muted)]">
                    {prediction.candleCount} bars
                  </span>
                </div>

                <div className="space-y-2">
                  {prediction.factors.map((f) => {
                    const barColor =
                      f.score >= 15
                        ? 'bg-[var(--term-up)]'
                        : f.score <= -15
                        ? 'bg-[var(--term-down)]'
                        : 'bg-[var(--term-warn)]';
                    const textColor =
                      f.score >= 15
                        ? 'text-[var(--term-up)]'
                        : f.score <= -15
                        ? 'text-[var(--term-down)]'
                        : 'text-[var(--term-fg-muted)]';
                    const pct = Math.abs(f.score) / 2; // 0..50% from center
                    return (
                      <div key={f.id} className="space-y-0.5">
                        <div className="flex items-center justify-between gap-2 text-[10px]">
                          <span className="font-medium text-[var(--term-fg-bright)]">{f.label}</span>
                          <span className="font-mono text-[var(--term-fg-muted)] truncate max-w-[165px]">
                            {f.summary}
                          </span>
                          <span className={`font-mono font-semibold tabular-nums w-8 text-right ${textColor}`}>
                            {f.score > 0 ? `+${f.score}` : f.score}
                          </span>
                        </div>
                        <div className="relative h-1.5 w-full rounded-full bg-[var(--term-surface-alt)] overflow-hidden">
                          <div
                            className="absolute top-0 bottom-0 left-1/2 w-px bg-[var(--term-border-strong)]"
                            aria-hidden="true"
                          />
                          <div
                            className={`absolute top-0 bottom-0 ${barColor}`}
                            style={
                              f.score >= 0
                                ? { left: '50%', width: `${pct}%` }
                                : { right: '50%', width: `${pct}%` }
                            }
                          />
                        </div>
                      </div>
                    );
                  })}
                </div>
              </div>

              {/* Card C: Actionable Bracket Execution Blueprint */}
              <div className="xl:col-span-4 rounded-xl border border-[var(--term-border)] bg-[var(--term-bg)] p-3.5 flex flex-col justify-between space-y-3">
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-1.5">
                    <Target className="h-3.5 w-3.5 text-[var(--term-accent)]" aria-hidden="true" />
                    <span className="text-[10px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)]">
                      ATR Bracket Blueprint
                    </span>
                  </div>
                  <span
                    className={`font-mono text-[11px] font-bold ${
                      prediction.blueprint.action === 'BUY'
                        ? 'text-[var(--term-up)]'
                        : prediction.blueprint.action === 'SELL'
                        ? 'text-[var(--term-down)]'
                        : 'text-[var(--term-warn)]'
                    }`}
                  >
                    ACTION: {prediction.blueprint.action}
                  </span>
                </div>

                <div className="grid grid-cols-2 gap-2 font-mono text-[11px]">
                  <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] px-2.5 py-1.5">
                    <div className="text-[9px] text-[var(--term-fg-muted)]">ENTRY (LIVE)</div>
                    <div className="font-semibold text-[var(--term-fg-bright)] tabular-nums">
                      {fmtPrice(prediction.blueprint.entryPrice)}
                    </div>
                  </div>
                  <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] px-2.5 py-1.5">
                    <div className="text-[9px] text-[var(--term-down)]">STOP-LOSS (1.8x ATR)</div>
                    <div className="font-semibold text-[var(--term-down)] tabular-nums">
                      {fmtPrice(prediction.blueprint.stopLossPrice)}
                    </div>
                  </div>
                  <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] px-2.5 py-1.5">
                    <div className="text-[9px] text-[var(--term-up)]">TP1 (1.5R) / TP2 (2.5R)</div>
                    <div className="font-semibold text-[var(--term-up)] tabular-nums">
                      {fmtPrice(prediction.blueprint.takeProfit1Price)} / {fmtPrice(prediction.blueprint.takeProfit2Price)}
                    </div>
                  </div>
                  <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] px-2.5 py-1.5">
                    <div className="text-[9px] text-[var(--term-fg-muted)]">ORDER CAP (USD)</div>
                    <input
                      type="number"
                      min={500}
                      max={20000}
                      step={500}
                      aria-label="Predicted Order Cap USD"
                      value={tradeNotional}
                      onChange={(e) => setTradeNotional(e.target.value)}
                      className="w-full bg-transparent font-semibold text-[var(--term-fg-bright)] focus:outline-none tabular-nums"
                    />
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2 pt-1">
                  <button
                    type="button"
                    disabled={execBusy || Boolean(riskPolicy?.killSwitchActive)}
                    onClick={handleExecuteBlueprint}
                    className={`flex-1 inline-flex items-center justify-center gap-1.5 rounded-lg border px-3 py-1.5 text-[11px] font-semibold transition-colors cursor-pointer disabled:opacity-40 ${
                      prediction.blueprint.action === 'SELL'
                        ? 'border-[var(--term-down)] bg-[var(--term-down)]/15 text-[var(--term-down)] hover:bg-[var(--term-down)] hover:text-[var(--term-down-fg)]'
                        : 'border-[var(--term-up)] bg-[var(--term-up)]/15 text-[var(--term-up)] hover:bg-[var(--term-up)] hover:text-[var(--term-up-fg)]'
                    }`}
                  >
                    <ShieldCheck className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>
                      {execBusy
                        ? 'Routing via Risk Engine...'
                        : prediction.blueprint.action === 'SELL'
                        ? `Execute SELL Exit (${prediction.symbol})`
                        : `Execute BUY Bracket (${prediction.symbol})`}
                    </span>
                  </button>

                  <button
                    type="button"
                    onClick={() => handleQuickDeployAlgo(prediction.topAlgorithm.strategyId)}
                    className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--term-fg)] hover:border-[var(--term-accent)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
                  >
                    <Bot className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>Deploy #1 Bot</span>
                  </button>
                </div>
              </div>
            </div>

            {/* Optional Gemini Chief Strategist Deep-Dive Card */}
            {prediction.aiBrief && (
              <motion.div
                initial={{ opacity: 0, y: 6 }}
                animate={{ opacity: 1, y: 0 }}
                className="rounded-xl border border-[var(--term-accent)]/60 bg-[var(--term-bg)] p-3.5 space-y-2"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <Sparkles className="h-3.5 w-3.5 text-[var(--term-accent)]" aria-hidden="true" />
                    <span className="text-xs font-semibold text-[var(--term-fg-bright)]">
                      {prediction.aiBrief.headline}
                    </span>
                  </div>
                  <span className="font-mono text-[10px] text-[var(--term-fg-muted)]">
                    AI Strategist · {prediction.aiBrief.model}
                  </span>
                </div>
                <p className="text-[11px] leading-relaxed text-[var(--term-fg)]">
                  {prediction.aiBrief.marketThesis}
                </p>
                <div className="grid grid-cols-1 md:grid-cols-2 gap-2 pt-1 text-[11px]">
                  <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] p-2">
                    <div className="text-[10px] font-mono text-[var(--term-info)] mb-0.5">EXECUTION PLAN</div>
                    <p className="text-[var(--term-fg)]">{prediction.aiBrief.executionGuidance}</p>
                  </div>
                  <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] p-2">
                    <div className="text-[10px] font-mono text-[var(--term-warn)] mb-0.5">INVALIDATION &amp; RISK</div>
                    <p className="text-[var(--term-fg)]">{prediction.aiBrief.keyRiskWarning}</p>
                  </div>
                </div>
              </motion.div>
            )}
            {prediction.aiBriefError && (
              <div className="rounded-lg border border-[var(--term-warn)]/50 bg-[var(--term-bg)] px-3 py-2 text-[11px] text-[var(--term-warn)]">
                AI Strategist note: {prediction.aiBriefError} (Deterministic 14-algorithm analysis above remains fully active.)
              </div>
            )}
          </div>
        )}
      </div>

      {/* SECTION 2: 14-ALGORITHM LIVE TOURNAMENT & WIN-RATE LEADERBOARD */}
      <div className="p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Layers className="h-3.5 w-3.5 text-[var(--term-info)]" aria-hidden="true" />
            <h3 className="text-xs font-semibold text-[var(--term-fg-bright)]">
              14-Algorithm Live Performance &amp; Signal Tournament ({selectedSymbol} {selectedTimeframe})
            </h3>
          </div>

          <div className="flex flex-wrap items-center gap-1" role="group" aria-label="Filter algorithms by category">
            {CATEGORY_FILTERS.map((cat) => {
              const active = categoryFilter === cat.id;
              return (
                <button
                  key={cat.id}
                  type="button"
                  onClick={() => setCategoryFilter(cat.id)}
                  aria-pressed={active}
                  className={`rounded-md px-2 py-0.5 text-[10px] font-medium transition-colors cursor-pointer ${
                    active
                      ? 'bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)] border border-[var(--term-border-strong)]'
                      : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)] border border-transparent'
                  }`}
                >
                  {cat.label}
                </button>
              );
            })}
          </div>
        </div>

        <div className="overflow-x-auto rounded-xl border border-[var(--term-border)] bg-[var(--term-bg)]">
          <table className="w-full text-left border-collapse text-[11px]">
            <thead>
              <tr className="border-b border-[var(--term-border)] text-[10px] font-mono text-[var(--term-fg-muted)]">
                <th className="py-2 px-2.5">#</th>
                <th className="py-2 px-2.5">ALGORITHM SYSTEM</th>
                <th className="py-2 px-2">CATEGORY</th>
                <th className="py-2 px-2 text-center">LIVE SIGNAL</th>
                <th className="py-2 px-2 text-right">WIN RATE</th>
                <th className="py-2 px-2 text-right">PROFIT FACTOR</th>
                <th className="py-2 px-2 text-right">RETURN</th>
                <th className="py-2 px-2 text-right">SHARPE</th>
                <th className="py-2 px-2 text-right">MAX DD</th>
                <th className="py-2 px-2 text-right">TRADES</th>
                <th className="py-2 px-2 text-right">EDGE</th>
                <th className="py-2 px-2.5 text-right">BOT</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--term-border)]/50">
              {filteredAlgos.map((algo, idx) => {
                const sigTone =
                  algo.liveSignal === 'BUY'
                    ? 'text-[var(--term-up)]'
                    : algo.liveSignal === 'SELL'
                    ? 'text-[var(--term-down)]'
                    : 'text-[var(--term-fg-muted)]';
                const wrTone =
                  algo.winRatePct >= 55
                    ? 'text-[var(--term-up)] font-semibold'
                    : algo.winRatePct > 0 && algo.winRatePct < 40
                    ? 'text-[var(--term-down)]'
                    : 'text-[var(--term-fg)]';
                return (
                  <tr
                    key={algo.strategyId}
                    className="hover:bg-[var(--term-surface-alt)]/40 transition-colors"
                  >
                    <td className="py-2 px-2.5 font-mono text-[var(--term-fg-muted)]">{idx + 1}</td>
                    <td className="py-2 px-2.5">
                      <div className="font-semibold text-[var(--term-fg-bright)]">{algo.name}</div>
                      <div className="text-[10px] text-[var(--term-fg-muted)] truncate max-w-[280px]">
                        {algo.rationale}
                      </div>
                    </td>
                    <td className="py-2 px-2 font-mono text-[10px] text-[var(--term-fg-muted)]">
                      {algo.category}
                    </td>
                    <td className={`py-2 px-2 text-center font-mono font-bold ${sigTone}`}>
                      {algo.liveSignal}
                    </td>
                    <td className={`py-2 px-2 text-right font-mono tabular-nums ${wrTone}`}>
                      {algo.totalTrades > 0 ? `${algo.winRatePct.toFixed(1)}%` : '--'}
                    </td>
                    <td className="py-2 px-2 text-right font-mono tabular-nums text-[var(--term-fg)]">
                      {algo.totalTrades > 0 ? algo.profitFactor.toFixed(2) : '--'}
                    </td>
                    <td
                      className={`py-2 px-2 text-right font-mono tabular-nums ${
                        algo.totalReturnPct > 0
                          ? 'text-[var(--term-up)]'
                          : algo.totalReturnPct < 0
                          ? 'text-[var(--term-down)]'
                          : 'text-[var(--term-fg-muted)]'
                      }`}
                    >
                      {algo.totalReturnPct >= 0 ? '+' : ''}
                      {algo.totalReturnPct.toFixed(2)}%
                    </td>
                    <td className="py-2 px-2 text-right font-mono tabular-nums text-[var(--term-fg)]">
                      {algo.sharpeRatio.toFixed(2)}
                    </td>
                    <td className="py-2 px-2 text-right font-mono tabular-nums text-[var(--term-down)]">
                      -{algo.maxDrawdownPct.toFixed(1)}%
                    </td>
                    <td className="py-2 px-2 text-right font-mono tabular-nums text-[var(--term-fg-muted)]">
                      {algo.totalTrades}
                    </td>
                    <td className="py-2 px-2 text-right font-mono font-semibold tabular-nums text-[var(--term-accent)]">
                      {algo.compositeScore}
                    </td>
                    <td className="py-2 px-2.5 text-right">
                      <button
                        type="button"
                        onClick={() => handleQuickDeployAlgo(algo.strategyId)}
                        aria-label={`Deploy bot using ${algo.name}`}
                        className="inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-surface)] px-2 py-0.5 text-[10px] font-medium text-[var(--term-fg)] hover:border-[var(--term-accent)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
                      >
                        <Plus className="h-2.5 w-2.5" aria-hidden="true" />
                        <span>Deploy</span>
                      </button>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>

      {/* SECTION 2B: STRATEGY MANAGER ASCII MATRIX + EXECUTION LOG */}
      <div className="p-4 bg-[var(--term-bg)]/30">
        <StrategyManager
          bots={bots}
          orders={orders}
          positions={positions}
          riskPolicy={riskPolicy}
          strictAscii={strictAscii}
          onBotAction={onBotAction}
          onDeployBotFleet={onDeployBotFleet}
          onTickBots={onTickBots}
        />
      </div>

      {/* SECTION 3: ACTIVE MULTI-BOT FLEET ORCHESTRATOR + CUSTOM BOT BUILDER */}
      <div className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-[var(--term-border)]">
        {/* Left: Active Multi-Bot Fleet */}
        <div className="lg:col-span-7 p-4 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h3 className="text-xs font-semibold text-[var(--term-fg-bright)]">
                Active Paper Bot Fleet ({runningBotsCount} Running / {bots.length} Total)
              </h3>
              <p className="text-[10px] text-[var(--term-fg-muted)]">
                Running bots evaluate live candles and execute ATR-sized Bracket orders (auto Stop-Loss &amp; 2R Take-Profit).
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              <button
                type="button"
                disabled={fleetBusy}
                onClick={async () => {
                  setFleetBusy(true);
                  setExecFeedback(null);
                  try {
                    const res = await onDeployBotFleet(!riskPolicy?.killSwitchActive);
                    setExecFeedback({
                      tone: 'ok',
                      text:
                        res.deployedCount > 0
                          ? `Deployed ${res.deployedCount} institutional multi-factor bots (AI Ensemble, Alpha Confluence, Squeeze Breakout, Reversion Sniper).`
                          : 'All 4 recommended AI fleet bots are already deployed.',
                    });
                  } finally {
                    setFleetBusy(false);
                  }
                }}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-info)]/60 bg-[var(--term-bg)] px-2.5 py-1 text-[10px] font-semibold text-[var(--term-info)] hover:bg-[var(--term-info)]/15 transition-colors cursor-pointer disabled:opacity-50"
              >
                <Bot className="h-3 w-3" aria-hidden="true" />
                <span>{fleetBusy ? 'Deploying...' : 'Deploy 4-Bot AI Fleet'}</span>
              </button>

              <button
                type="button"
                disabled={botTicking}
                onClick={async () => {
                  setBotTicking(true);
                  try {
                    await onTickBots();
                  } finally {
                    setBotTicking(false);
                  }
                }}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-accent)] bg-[var(--term-surface-alt)] px-2.5 py-1 text-[10px] font-semibold text-[var(--term-fg-bright)] hover:bg-[var(--term-accent)] hover:text-[var(--term-accent-fg)] transition-colors cursor-pointer disabled:opacity-50"
              >
                <Zap className="h-3 w-3" aria-hidden="true" />
                <span>{botTicking ? 'Evaluating...' : 'Evaluate Running Bots Now'}</span>
              </button>
            </div>
          </div>

          <div className="space-y-2 max-h-[380px] overflow-y-auto pr-0.5">
            {bots.map((bot) => {
              const stratDef = STRATEGY_REGISTRY.find((s) => s.id === bot.strategyId);
              const closedCount = (bot.winCount ?? 0) + (bot.lossCount ?? 0);
              const botWr = closedCount > 0 ? ((bot.winCount ?? 0) / closedCount) * 100 : null;
              return (
                <div
                  key={bot.id}
                  className="rounded-xl border border-[var(--term-border)] bg-[var(--term-bg)] p-2.5 space-y-1.5"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-2 min-w-0">
                      <span className="font-semibold text-[var(--term-fg-bright)]">{bot.name}</span>
                      <span className="font-mono text-[10px] text-[var(--term-fg-muted)]">
                        {bot.symbol} · {bot.timeframe} · {stratDef?.name ?? bot.strategyId}
                      </span>
                      <span
                        className={`font-mono text-[10px] font-bold ${
                          bot.status === 'PAPER_TRADING'
                            ? 'text-[var(--term-up)]'
                            : bot.status === 'PAUSED'
                            ? 'text-[var(--term-warn)]'
                            : 'text-[var(--term-fg-muted)]'
                        }`}
                      >
                        [{bot.status}]
                      </span>
                    </div>

                    <div className="flex items-center gap-1 shrink-0">
                      <button
                        type="button"
                        onClick={() => onBotAction(bot.id, 'start')}
                        disabled={bot.status === 'PAPER_TRADING' || riskPolicy?.killSwitchActive}
                        aria-label={`Start bot ${bot.name}`}
                        className="inline-flex items-center gap-0.5 rounded-md border border-[var(--term-up)] px-1.5 py-0.5 text-[10px] text-[var(--term-up)] hover:bg-[var(--term-up)] hover:text-[var(--term-up-fg)] transition-colors cursor-pointer disabled:opacity-40"
                      >
                        <Play className="h-2.5 w-2.5" aria-hidden="true" />
                        START
                      </button>
                      <button
                        type="button"
                        onClick={() => onBotAction(bot.id, 'pause')}
                        disabled={bot.status !== 'PAPER_TRADING'}
                        aria-label={`Pause bot ${bot.name}`}
                        className="inline-flex items-center gap-0.5 rounded-md border border-[var(--term-warn)] px-1.5 py-0.5 text-[10px] text-[var(--term-warn)] hover:bg-[var(--term-warn)] hover:text-[var(--term-warn-fg)] transition-colors cursor-pointer disabled:opacity-40"
                      >
                        <Pause className="h-2.5 w-2.5" aria-hidden="true" />
                        PAUSE
                      </button>
                      <button
                        type="button"
                        onClick={() => onBotAction(bot.id, 'stop')}
                        disabled={bot.status === 'STOPPED'}
                        aria-label={`Stop bot ${bot.name}`}
                        className="inline-flex items-center gap-0.5 rounded-md border border-[var(--term-down)] px-1.5 py-0.5 text-[10px] text-[var(--term-down)] hover:bg-[var(--term-down)] hover:text-[var(--term-down-fg)] transition-colors cursor-pointer disabled:opacity-40"
                      >
                        <Square className="h-2.5 w-2.5" aria-hidden="true" />
                        STOP
                      </button>
                      <button
                        type="button"
                        onClick={() => onDeleteBot(bot.id)}
                        aria-label={`Delete bot ${bot.name}`}
                        className="inline-flex items-center justify-center rounded-md border border-[var(--term-border)] p-1 text-[var(--term-fg-muted)] hover:border-[var(--term-down)] hover:text-[var(--term-down)] transition-colors cursor-pointer"
                      >
                        <Trash2 className="h-2.5 w-2.5" aria-hidden="true" />
                      </button>
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center gap-x-3 gap-y-1 font-mono text-[10px] text-[var(--term-fg-muted)] tabular-nums">
                    <span>CAP ${bot.allocatedCapitalUsd.toLocaleString()}</span>
                    <span>
                      SIG{' '}
                      <strong
                        className={
                          bot.lastSignal === 'BUY'
                            ? 'text-[var(--term-up)]'
                            : bot.lastSignal === 'SELL'
                            ? 'text-[var(--term-down)]'
                            : 'text-[var(--term-fg)]'
                        }
                      >
                        {bot.lastSignal}
                      </strong>
                    </span>
                    {bot.lastConfidence !== undefined && <span>CONF {bot.lastConfidence}%</span>}
                    <span>TRADES {bot.tradesExecuted}</span>
                    {botWr !== null && <span>WR {botWr.toFixed(0)}%</span>}
                    <span
                      className={
                        bot.realizedPnlUsd > 0
                          ? 'text-[var(--term-up)]'
                          : bot.realizedPnlUsd < 0
                          ? 'text-[var(--term-down)]'
                          : ''
                      }
                    >
                      PNL ${bot.realizedPnlUsd.toFixed(2)}
                    </span>
                    {bot.lastEvaluatedAt && (
                      <span>EVAL {new Date(bot.lastEvaluatedAt).toISOString().slice(11, 19)}Z</span>
                    )}
                  </div>

                  {bot.logs[0] && (
                    <div className="font-mono text-[10px] text-[var(--term-fg)] border-t border-[var(--term-border)]/50 pt-1 truncate">
                      &gt; {bot.logs[0].message}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>

        {/* Right: Custom Multi-Algo Bot Builder */}
        <div className="lg:col-span-5 p-4 space-y-3 bg-[var(--term-bg)]/40">
          <form
            onSubmit={async (e) => {
              e.preventDefault();
              await onCreateBot({
                name:
                  botName.trim() ||
                  `${botSymbol.split('/')[0].toLowerCase()}-${botStrategy.replace(/_/g, '-').slice(0, 14)}`,
                strategyId: botStrategy,
                symbol: botSymbol,
                timeframe: botTimeframe,
                allocatedCapitalUsd: Number(botCapital) || 15_000,
                riskPerTradePct: Number(botRiskPct) || 0.75,
                stopLossAtrMult: Number(botAtrMult) || 1.8,
              });
              setBotName('');
            }}
            className="space-y-2.5 border-b border-[var(--term-border)] pb-3.5"
          >
            <h3 className="text-xs font-semibold text-[var(--term-fg-bright)]">
              Deploy Custom Algorithmic Bot
            </h3>

            <div className="grid grid-cols-2 gap-2">
              <label className="space-y-1">
                <span className="text-[10px] text-[var(--term-fg-muted)]">Bot Name</span>
                <input
                  type="text"
                  value={botName}
                  onChange={(e) => setBotName(e.target.value)}
                  placeholder="e.g. btc-alpha-01"
                  aria-label="New Bot Name"
                  className="w-full rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2.5 py-1.5 text-[11px] text-[var(--term-fg-bright)]"
                />
              </label>

              <label className="space-y-1">
                <span className="text-[10px] text-[var(--term-fg-muted)]">Allocated Capital (USD)</span>
                <input
                  type="number"
                  min={500}
                  max={50000}
                  value={botCapital}
                  onChange={(e) => setBotCapital(e.target.value)}
                  aria-label="Bot Allocated Capital USD"
                  className="w-full rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2.5 py-1.5 text-[11px] font-mono text-[var(--term-fg-bright)]"
                />
              </label>
            </div>

            <div className="grid grid-cols-2 gap-2">
              <label className="space-y-1">
                <span className="text-[10px] text-[var(--term-fg-muted)]">Market Symbol</span>
                <select
                  aria-label="New Bot Market Symbol"
                  value={botSymbol}
                  onChange={(e) => setBotSymbol(e.target.value)}
                  className="w-full rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2 py-1.5 text-[11px] font-mono text-[var(--term-fg-bright)]"
                >
                  {tradableInstruments.map((inst) => (
                    <option key={inst.symbol} value={inst.symbol}>
                      {inst.symbol} ({inst.assetClass})
                    </option>
                  ))}
                </select>
              </label>

              <label className="space-y-1">
                <span className="text-[10px] text-[var(--term-fg-muted)]">Timeframe</span>
                <select
                  aria-label="New Bot Timeframe"
                  value={botTimeframe}
                  onChange={(e) => setBotTimeframe(e.target.value as Timeframe)}
                  className="w-full rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2 py-1.5 text-[11px] font-mono text-[var(--term-fg-bright)]"
                >
                  {TIMEFRAMES.map((tf) => (
                    <option key={tf} value={tf}>
                      {tf}
                    </option>
                  ))}
                </select>
              </label>
            </div>

            <label className="block space-y-1">
              <span className="text-[10px] text-[var(--term-fg-muted)]">Algorithm System (14 Available)</span>
              <select
                aria-label="New Bot Strategy"
                value={botStrategy}
                onChange={(e) => setBotStrategy(e.target.value as StrategyId)}
                className="w-full rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2 py-1.5 text-[11px] text-[var(--term-fg-bright)]"
              >
                {STRATEGY_REGISTRY.map((s) => (
                  <option key={s.id} value={s.id}>
                    [{s.category}] {s.name}
                  </option>
                ))}
              </select>
            </label>

            <div className="grid grid-cols-2 gap-2">
              <label className="space-y-1">
                <span className="text-[10px] text-[var(--term-fg-muted)]">Risk / Trade (%)</span>
                <input
                  type="number"
                  step="0.1"
                  min="0.1"
                  max="3.0"
                  value={botRiskPct}
                  onChange={(e) => setBotRiskPct(e.target.value)}
                  aria-label="Bot Risk Per Trade Percent"
                  className="w-full rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2.5 py-1.5 text-[11px] font-mono text-[var(--term-fg-bright)]"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[10px] text-[var(--term-fg-muted)]">ATR Stop Multiplier</span>
                <input
                  type="number"
                  step="0.1"
                  min="0.5"
                  max="5.0"
                  value={botAtrMult}
                  onChange={(e) => setBotAtrMult(e.target.value)}
                  aria-label="Bot ATR Stop Multiplier"
                  className="w-full rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2.5 py-1.5 text-[11px] font-mono text-[var(--term-fg-bright)]"
                />
              </label>
            </div>

            <button
              type="submit"
              className="w-full inline-flex items-center justify-center gap-1.5 rounded-lg border border-[var(--term-accent)] bg-[var(--term-surface-alt)] px-3 py-1.5 text-[11px] font-semibold text-[var(--term-fg-bright)] hover:bg-[var(--term-accent)] hover:text-[var(--term-accent-fg)] transition-colors cursor-pointer"
            >
              <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              <span>Create Paper Bot</span>
            </button>
          </form>

          {/* Algorithm Rule Card */}
          <div className="space-y-1.5">
            <div className="flex items-center justify-between">
              <span className="text-[10px] font-mono font-semibold text-[var(--term-fg-bright)]">
                ALGORITHM LOGIC · {selectedSpec.category}
              </span>
              <span className="text-[10px] text-[var(--term-fg-muted)]">
                {tradableInstruments.length} paper instruments
              </span>
            </div>
            <p className="text-[11px] text-[var(--term-fg-muted)] leading-relaxed">
              {selectedSpec.description}
            </p>
            <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-2 space-y-1 text-[10px] font-mono">
              <div className="text-[var(--term-up)]">ENTRY: {selectedSpec.rulesSummary.entry.join(' · ')}</div>
              <div className="text-[var(--term-down)]">EXIT: {selectedSpec.rulesSummary.exit.join(' · ')}</div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
