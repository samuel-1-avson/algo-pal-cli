'use client';

import React, { useMemo, useState } from 'react';
import { useAuthHeaders } from './AuthTokenContext';
import { AnimatePresence, motion } from 'motion/react';
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Bot,
  Check,
  CheckCircle2,
  ClipboardCheck,
  Copy,
  Download,
  FileCode2,
  Import,
  Layers,
  Loader2,
  Microscope,
  Save,
  Shield,
  SlidersHorizontal,
  Sparkles,
} from 'lucide-react';
import {
  createDefaultResearchLabInput,
  INDICATOR_CATALOG,
  renderResearchLabAsciiSummary,
  RESEARCH_LAB_STARTERS,
  RISK_APPETITE_PRESETS,
  STRATEGY_STYLE_OPTIONS,
  validateResearchLabStep,
  type IndicatorFamily,
  type ResearchLabFormInput,
  type RiskAppetite,
} from '@/lib/quant/research-lab';
import type { ParsedYamlStrategy } from '@/lib/quant/yaml-strategy';
import type {
  BacktestResult,
  Instrument,
  MonteCarloResult,
  RiskPolicy,
  StrategyId,
  Timeframe,
} from '@/lib/types';

interface ResearchLabApiPayload {
  yamlSource: string;
  filename: string;
  parsed: ParsedYamlStrategy;
  designNotes: string[];
  riskAudit: string[];
  backtest: BacktestResult | null;
  monteCarlo: MonteCarloResult | null;
  model: string;
  marketContext: {
    symbol: string;
    timeframe: Timeframe;
    provider: string;
    candleCount: number;
    lastClose: number | null;
    regime: string;
  };
  generatedAt: number;
}

interface ResearchLabProps {
  selectedSymbol: string;
  selectedTimeframe: Timeframe;
  instruments: Instrument[];
  riskPolicy: RiskPolicy | null;
  onImportToYamlLab: (yaml: string) => void;
  onSaveCustomStrategy: (yamlSource: string, createdBy: 'USER' | 'AI_DRAFT') => Promise<void>;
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
  onBacktestResult?: (bt: BacktestResult, mc: MonteCarloResult | null) => void;
}

type WizardStep = 1 | 2 | 3 | 4;

const STEP_META: { step: WizardStep; code: string; label: string; icon: React.ComponentType<{ className?: string }> }[] = [
  { step: 1, code: '01', label: 'Market & Thesis', icon: Microscope },
  { step: 2, code: '02', label: 'Indicators & Rules', icon: Layers },
  { step: 3, code: '03', label: 'Risk Appetite', icon: Shield },
  { step: 4, code: '04', label: 'Generate & Import YAML', icon: FileCode2 },
];

const TIMEFRAMES: Timeframe[] = ['5m', '15m', '1h', '4h', '1d'];
const CATEGORIES: ('TREND' | 'MOMENTUM' | 'VOLATILITY' | 'FLOW')[] = [
  'TREND',
  'MOMENTUM',
  'VOLATILITY',
  'FLOW',
];

export default function ResearchLab({
  selectedSymbol,
  selectedTimeframe,
  instruments,
  riskPolicy,
  onImportToYamlLab,
  onSaveCustomStrategy,
  onDeployCustomBot,
  onBacktestResult,
}: ResearchLabProps) {
  const authHeaders = useAuthHeaders();
  const tradableInstruments = useMemo(
    () => instruments.filter((i) => i.tradableInPaper),
    [instruments]
  );

  const [step, setStep] = useState<WizardStep>(1);
  const [stepDir, setStepDir] = useState<number>(1);
  const [form, setForm] = useState<ResearchLabFormInput>(() =>
    createDefaultResearchLabInput(
      tradableInstruments.some((i) => i.symbol === selectedSymbol) ? selectedSymbol : 'BTC/USD',
      TIMEFRAMES.includes(selectedTimeframe) ? selectedTimeframe : '15m'
    )
  );
  const [stepErrors, setStepErrors] = useState<string[]>([]);

  const [generating, setGenerating] = useState<boolean>(false);
  const [apiError, setApiError] = useState<string | null>(null);
  const [generated, setGenerated] = useState<ResearchLabApiPayload | null>(null);

  const [saving, setSaving] = useState<boolean>(false);
  const [deploying, setDeploying] = useState<boolean>(false);
  const [copied, setCopied] = useState<boolean>(false);
  const [actionNotice, setActionNotice] = useState<string | null>(null);

  const asciiBlueprint = useMemo(
    () => renderResearchLabAsciiSummary(form, generated?.parsed ?? null),
    [form, generated]
  );

  const goToStep = (target: WizardStep) => {
    if (target > step) {
      for (let s = step; s < target; s++) {
        if (s === 1 || s === 2 || s === 3) {
          const check = validateResearchLabStep(s, form);
          if (!check.valid) {
            setStepErrors(check.errors);
            return;
          }
        }
      }
    }
    setStepErrors([]);
    setStepDir(target >= step ? 1 : -1);
    setStep(target);
  };

  const handleToggleIndicator = (id: IndicatorFamily) => {
    setStepErrors([]);
    setForm((prev) => {
      const exists = prev.selectedIndicators.includes(id);
      if (exists) {
        return {
          ...prev,
          selectedIndicators: prev.selectedIndicators.filter((item) => item !== id),
        };
      }
      if (prev.selectedIndicators.length >= 6) return prev;
      return {
        ...prev,
        selectedIndicators: [...prev.selectedIndicators, id],
      };
    });
  };

  const handleSelectRiskAppetite = (appetite: RiskAppetite) => {
    const preset = RISK_APPETITE_PRESETS[appetite];
    setStepErrors([]);
    setForm((prev) => ({
      ...prev,
      riskAppetite: appetite,
      riskPerTradePct: preset.riskPerTradePct,
      stopLossAtrMult: preset.stopLossAtrMult,
      takeProfitRR: preset.takeProfitRR,
      trailingStopAtrMult: preset.trailingStopAtrMult,
      cooldownBars: preset.cooldownBars,
    }));
  };

  const handleApplyStarter = (patch: Partial<ResearchLabFormInput>) => {
    const appetite = patch.riskAppetite ?? form.riskAppetite;
    const preset = RISK_APPETITE_PRESETS[appetite];
    setStepErrors([]);
    setApiError(null);
    setActionNotice(null);
    setForm((prev) => ({
      ...prev,
      ...patch,
      riskAppetite: appetite,
      riskPerTradePct: preset.riskPerTradePct,
      stopLossAtrMult: preset.stopLossAtrMult,
      takeProfitRR: preset.takeProfitRR,
      trailingStopAtrMult: preset.trailingStopAtrMult,
      cooldownBars: preset.cooldownBars,
    }));
  };

  const handleGenerateYaml = async () => {
    for (const s of [1, 2, 3] as const) {
      const check = validateResearchLabStep(s, form);
      if (!check.valid) {
        setStep(s);
        setStepErrors(check.errors);
        return;
      }
    }

    setGenerating(true);
    setApiError(null);
    setActionNotice(null);
    try {
      const res = await fetch('/api/v1/ai/research-lab', {
        method: 'POST',
        headers: authHeaders({ 'Content-Type': 'application/json' }),
        body: JSON.stringify(form),
      });
      const json = await res.json();
      if (!res.ok) {
        throw new Error(json.error ?? `Research Lab API HTTP ${res.status}`);
      }
      const payload = json as ResearchLabApiPayload;
      setGenerated(payload);
      if (payload.backtest && onBacktestResult) {
        onBacktestResult(payload.backtest, payload.monteCarlo);
      }
    } catch (err) {
      setApiError(err instanceof Error ? err.message : 'Failed to generate structured YAML.');
    } finally {
      setGenerating(false);
    }
  };

  const handleCopyYaml = () => {
    if (!generated || typeof navigator === 'undefined' || !navigator.clipboard) return;
    void navigator.clipboard.writeText(generated.yamlSource);
    setCopied(true);
    setTimeout(() => setCopied(false), 1800);
  };

  const handleDownloadYaml = () => {
    if (!generated) return;
    const blob = new Blob([generated.yamlSource], { type: 'text/yaml;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = generated.filename;
    a.click();
    URL.revokeObjectURL(url);
    setActionNotice(`Downloaded ${generated.filename} ready for offline archival or re-import.`);
  };

  const handleImportToEditor = () => {
    if (!generated) return;
    onImportToYamlLab(generated.yamlSource);
    setActionNotice(
      `Imported "${generated.parsed.name}" directly into the YAML Strategy Editor below for live rule editing & backtesting.`
    );
  };

  const handleSaveToLibrary = async () => {
    if (!generated) return;
    setSaving(true);
    setApiError(null);
    try {
      await onSaveCustomStrategy(generated.yamlSource, 'AI_DRAFT');
      setActionNotice(
        `Saved "${generated.parsed.name}" to your persistent SQLite Custom Algo Strategy Library.`
      );
    } catch (err) {
      setApiError(err instanceof Error ? err.message : 'Failed to save strategy to library.');
    } finally {
      setSaving(false);
    }
  };

  const handleDeployAsBot = async () => {
    if (!generated) return;
    setDeploying(true);
    setApiError(null);
    try {
      const symPrefix = form.symbol.split('/')[0].toLowerCase();
      const botName = `${symPrefix}-${generated.parsed.name}`.slice(0, 30);
      await onDeployCustomBot({
        name: botName,
        strategyId: 'regime_adaptive',
        symbol: form.symbol,
        timeframe: form.timeframe,
        allocatedCapitalUsd: 10_000,
        riskPerTradePct: generated.parsed.riskPerTradePct,
        stopLossAtrMult: generated.parsed.stopLossAtrMult,
        customYaml: generated.yamlSource,
        customStrategyName: generated.parsed.name,
        autoStart: !(riskPolicy?.killSwitchActive ?? false),
      });
      setActionNotice(
        `Imported & deployed "${botName}" into the live Paper OMS, Strategy Manager, and Execution Log.`
      );
    } catch (err) {
      setApiError(err instanceof Error ? err.message : 'Failed to deploy strategy bot.');
    } finally {
      setDeploying(false);
    }
  };

  const yamlLines = useMemo(
    () => (generated ? generated.yamlSource.trimEnd().split('\n') : []),
    [generated]
  );

  return (
    <section
      aria-label="Research Lab Multi-Step Strategy Builder"
      data-testid="research-lab-wizard"
      className="rounded-xl border border-[var(--term-border)] bg-[var(--term-panel)] shadow-sm overflow-hidden"
    >
      {/* Top Header */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-4 py-3">
        <div className="flex items-center gap-2.5 min-w-0">
          <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border border-[var(--term-accent)]/40 bg-[var(--term-accent-soft)] text-[var(--term-accent)]">
            <SlidersHorizontal className="h-4 w-4" aria-hidden="true" />
          </div>
          <div className="min-w-0">
            <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--term-fg-bright)] truncate">
              Research Lab — Multi-Step YAML Strategy Compiler
            </h2>
            <p className="text-[11px] text-[var(--term-fg-muted)] truncate">
              Configure indicators, timeframe, and risk appetite step-by-step — Gemini compiles a validated YAML strategy file ready to import into QUANT//OS algo systems.
            </p>
          </div>
        </div>

        <div className="flex items-center gap-2 font-mono text-[10px]">
          <span className="rounded border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-0.5 text-[var(--term-accent)]">
            STEP {step} / 4
          </span>
          <span className="rounded border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-0.5 text-[var(--term-fg-muted)]">
            GEMINI YAML STUDIO
          </span>
        </div>
      </div>

      {/* Multi-Step Interactive Progress Stepper */}
      <div className="border-b border-[var(--term-border)] bg-[var(--term-bg)]/60 px-4 py-2.5">
        <nav aria-label="Research Lab Steps" className="grid grid-cols-2 lg:grid-cols-4 gap-2">
          {STEP_META.map((item) => {
            const Icon = item.icon;
            const isActive = step === item.step;
            const isCompleted = step > item.step;
            return (
              <button
                key={item.step}
                type="button"
                onClick={() => goToStep(item.step)}
                aria-current={isActive ? 'step' : undefined}
                className={`flex items-center gap-2 rounded-lg border px-3 py-2 text-left transition-colors cursor-pointer ${
                  isActive
                    ? 'border-[var(--term-accent)] bg-[var(--term-accent-soft)] text-[var(--term-fg-bright)]'
                    : isCompleted
                    ? 'border-emerald-500/40 bg-emerald-500/5 text-emerald-300 hover:border-emerald-400'
                    : 'border-[var(--term-border)] bg-[var(--term-surface)]/50 text-[var(--term-fg-muted)] hover:border-[var(--term-border-strong)] hover:text-[var(--term-fg)]'
                }`}
              >
                <span
                  className={`flex h-5 w-5 shrink-0 items-center justify-center rounded font-mono text-[10px] font-semibold ${
                    isActive
                      ? 'bg-[var(--term-accent)] text-black'
                      : isCompleted
                      ? 'bg-emerald-500/20 text-emerald-300'
                      : 'bg-[var(--term-bg)] text-[var(--term-fg-muted)]'
                  }`}
                >
                  {isCompleted ? <Check className="h-3 w-3" aria-hidden="true" /> : item.code}
                </span>
                <Icon className="h-3.5 w-3.5 shrink-0 opacity-80" aria-hidden="true" />
                <span className="text-[11px] font-medium truncate">{item.label}</span>
              </button>
            );
          })}
        </nav>
      </div>

      {/* Validation Errors */}
      {stepErrors.length > 0 && (
        <div
          role="alert"
          className="mx-4 mt-3 flex items-start gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-200"
        >
          <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5 text-amber-400" aria-hidden="true" />
          <ul className="space-y-0.5">
            {stepErrors.map((err, i) => (
              <li key={i}>{err}</li>
            ))}
          </ul>
        </div>
      )}

      {/* Step Body Content */}
      <div className="p-4">
        <AnimatePresence mode="wait" initial={false}>
          <motion.div
            key={step}
            initial={{ opacity: 0, x: stepDir * 14 }}
            animate={{ opacity: 1, x: 0 }}
            exit={{ opacity: 0, x: stepDir * -12 }}
            transition={{ duration: 0.16, ease: [0.16, 1, 0.3, 1] }}
          >
            {/* STEP 1: MARKET, TIMEFRAME & STRATEGY THESIS */}
            {step === 1 && (
              <div className="space-y-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-[11px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)]">
                    Step 01 · Define Market Context, Timeframe &amp; Core Trading Edge
                  </span>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="text-[10px] font-mono text-[var(--term-fg-muted)]">
                      Quick Presets:
                    </span>
                    {RESEARCH_LAB_STARTERS.map((preset) => (
                      <button
                        key={preset.label}
                        type="button"
                        onClick={() => handleApplyStarter(preset.patch)}
                        className="rounded border border-[var(--term-border)] bg-[var(--term-surface)] px-2 py-0.5 text-[11px] text-[var(--term-fg)] hover:border-[var(--term-accent)] hover:text-[var(--term-fg-bright)] cursor-pointer"
                      >
                        {preset.label}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="grid grid-cols-1 md:grid-cols-12 gap-3">
                  <label className="md:col-span-4 flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Strategy File Name
                    </span>
                    <input
                      type="text"
                      maxLength={40}
                      value={form.strategyName}
                      onChange={(e) => setForm((p) => ({ ...p, strategyName: e.target.value }))}
                      placeholder="ema_rsi_pullback_lab"
                      className="rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3 py-2 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                    />
                  </label>

                  <label className="md:col-span-4 flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Target Market
                    </span>
                    <select
                      value={form.symbol}
                      onChange={(e) => setForm((p) => ({ ...p, symbol: e.target.value }))}
                      className="rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3 py-2 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                    >
                      {tradableInstruments.map((inst) => (
                        <option key={inst.symbol} value={inst.symbol}>
                          {inst.symbol} · {inst.name} ({inst.assetClass})
                        </option>
                      ))}
                    </select>
                  </label>

                  <div className="md:col-span-4 flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Execution Timeframe
                    </span>
                    <div className="grid grid-cols-5 gap-1">
                      {TIMEFRAMES.map((tf) => (
                        <button
                          key={tf}
                          type="button"
                          onClick={() => setForm((p) => ({ ...p, timeframe: tf }))}
                          className={`rounded-md border py-2 text-xs font-mono transition-colors cursor-pointer ${
                            form.timeframe === tf
                              ? 'border-[var(--term-accent)] bg-[var(--term-accent)] text-black font-semibold'
                              : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg)] hover:border-[var(--term-border-strong)]'
                          }`}
                        >
                          {tf}
                        </button>
                      ))}
                    </div>
                  </div>
                </div>

                {/* Strategy Archetype Cards */}
                <div className="space-y-1.5">
                  <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                    Strategy Archetype
                  </span>
                  <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-2">
                    {STRATEGY_STYLE_OPTIONS.map((opt) => {
                      const active = form.style === opt.id;
                      return (
                        <button
                          key={opt.id}
                          type="button"
                          onClick={() => setForm((p) => ({ ...p, style: opt.id }))}
                          className={`rounded-lg border p-2.5 text-left transition-colors cursor-pointer ${
                            active
                              ? 'border-[var(--term-accent)] bg-[var(--term-accent-soft)] text-[var(--term-fg-bright)]'
                              : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg)] hover:border-[var(--term-border-strong)]'
                          }`}
                        >
                          <div className="text-xs font-semibold">{opt.label}</div>
                          <div className="mt-0.5 text-[10px] text-[var(--term-fg-muted)] leading-snug">
                            {opt.tagline}
                          </div>
                        </button>
                      );
                    })}
                  </div>
                </div>

                <label className="flex flex-col gap-1.5">
                  <div className="flex items-center justify-between">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Strategy Thesis &amp; Market Edge Description
                    </span>
                    <span className="text-[10px] font-mono text-[var(--term-fg-muted)]">
                      {form.thesis.length} / 1200 chars
                    </span>
                  </div>
                  <textarea
                    rows={3}
                    maxLength={1200}
                    value={form.thesis}
                    onChange={(e) => setForm((p) => ({ ...p, thesis: e.target.value }))}
                    placeholder="Explain how your strategy spots high-probability setups, what market regime it targets, and how it exits positions..."
                    className="w-full rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3 py-2 text-xs text-[var(--term-fg-bright)] placeholder:text-[var(--term-fg-muted)]/70 focus:border-[var(--term-accent)] focus:outline-none leading-relaxed"
                  />
                </label>
              </div>
            )}

            {/* STEP 2: INDICATORS & SIGNAL LOGIC */}
            {step === 2 && (
              <div className="space-y-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-[11px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)]">
                    Step 02 · Select Causal Indicators (1–6) &amp; Entry/Exit Signal Preferences
                  </span>
                  <span className="font-mono text-[11px] text-[var(--term-accent)]">
                    {form.selectedIndicators.length} / 6 Indicators Selected
                  </span>
                </div>

                <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-4 gap-3">
                  {CATEGORIES.map((cat) => (
                    <div
                      key={cat}
                      className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]/70 p-3 space-y-2"
                    >
                      <div className="text-[10px] font-mono font-semibold uppercase tracking-wider text-[var(--term-accent)]">
                        {cat}
                      </div>
                      <div className="space-y-1.5">
                        {INDICATOR_CATALOG.filter((item) => item.category === cat).map((ind) => {
                          const selected = form.selectedIndicators.includes(ind.id);
                          return (
                            <button
                              key={ind.id}
                              type="button"
                              aria-pressed={selected}
                              onClick={() => handleToggleIndicator(ind.id)}
                              className={`w-full rounded-md border p-2 text-left transition-colors cursor-pointer ${
                                selected
                                  ? 'border-[var(--term-accent)] bg-[var(--term-accent-soft)] text-[var(--term-fg-bright)]'
                                  : 'border-[var(--term-border)] bg-[var(--term-surface)]/40 text-[var(--term-fg)] hover:border-[var(--term-border-strong)]'
                              }`}
                            >
                              <div className="flex items-center justify-between gap-2">
                                <span className="text-xs font-medium">{ind.label}</span>
                                <span className="font-mono text-[10px] text-[var(--term-accent)]">
                                  {selected ? '[ON]' : '[ ]'}
                                </span>
                              </div>
                              <div className="mt-0.5 text-[10px] text-[var(--term-fg-muted)] leading-snug">
                                {ind.description}
                              </div>
                              <div className="mt-1 font-mono text-[9px] text-[var(--term-fg-muted)] truncate">
                                {ind.predicates.slice(0, 2).join(' · ')}
                              </div>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  ))}
                </div>

                <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
                  <label className="flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Entry Trigger Preferences (Optional)
                    </span>
                    <input
                      type="text"
                      maxLength={500}
                      value={form.entryNotes}
                      onChange={(e) => setForm((p) => ({ ...p, entryNotes: e.target.value }))}
                      placeholder="e.g. Require EMA 20 > EMA 50 and RSI pullback under 45"
                      className="rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3 py-2 text-xs text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                    />
                  </label>
                  <label className="flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Exit Signal Preferences (Optional)
                    </span>
                    <input
                      type="text"
                      maxLength={500}
                      value={form.exitNotes}
                      onChange={(e) => setForm((p) => ({ ...p, exitNotes: e.target.value }))}
                      placeholder="e.g. Exit when Supertrend flips bearish or RSI exceeds 70"
                      className="rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3 py-2 text-xs text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                    />
                  </label>
                </div>

                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                  <button
                    type="button"
                    role="switch"
                    aria-checked={form.requireTrendFilter}
                    onClick={() =>
                      setForm((p) => ({ ...p, requireTrendFilter: !p.requireTrendFilter }))
                    }
                    className={`flex items-center justify-between gap-3 rounded-lg border px-3 py-2 text-left text-xs transition-colors cursor-pointer ${
                      form.requireTrendFilter
                        ? 'border-[var(--term-accent)] bg-[var(--term-accent-soft)] text-[var(--term-fg-bright)]'
                        : 'border-[var(--term-border)] bg-[var(--term-surface)]/50 text-[var(--term-fg)] hover:border-[var(--term-border-strong)]'
                    }`}
                  >
                    <span>Enforce Trend Regime Filter (avoid counter-trend whipsaws)</span>
                    <span className="font-mono text-[10px] shrink-0 text-[var(--term-accent)]">
                      {form.requireTrendFilter ? '[ON]' : '[OFF]'}
                    </span>
                  </button>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={form.requireVolumeConfirm}
                    onClick={() =>
                      setForm((p) => ({ ...p, requireVolumeConfirm: !p.requireVolumeConfirm }))
                    }
                    className={`flex items-center justify-between gap-3 rounded-lg border px-3 py-2 text-left text-xs transition-colors cursor-pointer ${
                      form.requireVolumeConfirm
                        ? 'border-[var(--term-accent)] bg-[var(--term-accent-soft)] text-[var(--term-fg-bright)]'
                        : 'border-[var(--term-border)] bg-[var(--term-surface)]/50 text-[var(--term-fg)] hover:border-[var(--term-border-strong)]'
                    }`}
                  >
                    <span>Require Volume / Money Flow Confirmation</span>
                    <span className="font-mono text-[10px] shrink-0 text-[var(--term-accent)]">
                      {form.requireVolumeConfirm ? '[ON]' : '[OFF]'}
                    </span>
                  </button>
                </div>
              </div>
            )}

            {/* STEP 3: RISK APPETITE & TRADE MANAGEMENT */}
            {step === 3 && (
              <div className="space-y-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-[11px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)]">
                    Step 03 · Choose Risk Appetite &amp; Dynamic Stop / Target Guardrails
                  </span>
                  <span className="font-mono text-[10px] text-emerald-400">
                    PAPER MODE · 1X MAX LEVERAGE ENFORCED
                  </span>
                </div>

                <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
                  {(['CONSERVATIVE', 'MODERATE', 'AGGRESSIVE'] as RiskAppetite[]).map((level) => {
                    const preset = RISK_APPETITE_PRESETS[level];
                    const active = form.riskAppetite === level;
                    return (
                      <button
                        key={level}
                        type="button"
                        onClick={() => handleSelectRiskAppetite(level)}
                        className={`rounded-lg border p-3.5 text-left transition-colors cursor-pointer ${
                          active
                            ? 'border-[var(--term-accent)] bg-[var(--term-accent-soft)] text-[var(--term-fg-bright)]'
                            : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg)] hover:border-[var(--term-border-strong)]'
                        }`}
                      >
                        <div className="flex items-center justify-between">
                          <span className="text-xs font-semibold uppercase tracking-wider">
                            {preset.label}
                          </span>
                          <span className="font-mono text-[11px] text-[var(--term-accent)]">
                            {preset.riskPerTradePct.toFixed(2)}% / trade
                          </span>
                        </div>
                        <p className="mt-1 text-[11px] text-[var(--term-fg-muted)]">
                          {preset.subtitle}
                        </p>
                        <div className="mt-2 font-mono text-[10px] text-[var(--term-fg)]">
                          SL {preset.stopLossAtrMult}x ATR · TP {preset.takeProfitRR}R · Trail{' '}
                          {preset.trailingStopAtrMult}x · CD {preset.cooldownBars}b
                        </div>
                      </button>
                    );
                  })}
                </div>

                <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-3 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]/70 p-3.5">
                  <label className="flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Risk / Trade (%)
                    </span>
                    <input
                      type="number"
                      step={0.25}
                      min={0.25}
                      max={2.5}
                      value={form.riskPerTradePct}
                      onChange={(e) =>
                        setForm((p) => ({ ...p, riskPerTradePct: Number(e.target.value) }))
                      }
                      className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                    />
                  </label>

                  <label className="flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Stop-Loss (ATR x)
                    </span>
                    <input
                      type="number"
                      step={0.1}
                      min={0.8}
                      max={4.5}
                      value={form.stopLossAtrMult}
                      onChange={(e) =>
                        setForm((p) => ({ ...p, stopLossAtrMult: Number(e.target.value) }))
                      }
                      className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                    />
                  </label>

                  <label className="flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Take-Profit (R:R, 0=Off)
                    </span>
                    <input
                      type="number"
                      step={0.25}
                      min={0}
                      max={6.0}
                      value={form.takeProfitRR ?? 0}
                      onChange={(e) => {
                        const val = Number(e.target.value);
                        setForm((p) => ({ ...p, takeProfitRR: val > 0 ? val : null }));
                      }}
                      className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                    />
                  </label>

                  <label className="flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      ATR Trailing Stop (0=Off)
                    </span>
                    <input
                      type="number"
                      step={0.1}
                      min={0}
                      max={4.5}
                      value={form.trailingStopAtrMult ?? 0}
                      onChange={(e) => {
                        const val = Number(e.target.value);
                        setForm((p) => ({ ...p, trailingStopAtrMult: val > 0 ? val : null }));
                      }}
                      className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                    />
                  </label>

                  <label className="flex flex-col gap-1">
                    <span className="text-[10px] font-mono uppercase text-[var(--term-fg-muted)]">
                      Post-Stop Cooldown (Bars)
                    </span>
                    <input
                      type="number"
                      step={1}
                      min={0}
                      max={8}
                      value={form.cooldownBars}
                      onChange={(e) =>
                        setForm((p) => ({
                          ...p,
                          cooldownBars: Math.max(0, Math.min(8, Math.round(Number(e.target.value) || 0))),
                        }))
                      }
                      className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                    />
                  </label>
                </div>
              </div>
            )}

            {/* STEP 4: REVIEW, GEMINI YAML GENERATION & IMPORT TO ALGO SYSTEMS */}
            {step === 4 && (
              <div className="space-y-4">
                <div className="grid grid-cols-1 xl:grid-cols-12 gap-4 items-start">
                  {/* Left: Uniform-Width ASCII Blueprint Summary */}
                  <div className="xl:col-span-7 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] overflow-hidden">
                    <div className="flex items-center justify-between border-b border-[var(--term-border)] bg-[var(--term-surface)] px-3 py-2">
                      <span className="font-mono text-[11px] text-[var(--term-fg-bright)]">
                        ASCII STRATEGY BLUEPRINT SUMMARY
                      </span>
                      <span className="font-mono text-[10px] text-[var(--term-fg-muted)]">
                        READY FOR GEMINI COMPILATION
                      </span>
                    </div>
                    <div className="overflow-x-auto p-3">
                      <pre className="font-mono font-normal text-[11px] leading-[1.5] text-[var(--term-fg)] whitespace-pre m-0">
                        {asciiBlueprint}
                      </pre>
                    </div>
                  </div>

                  {/* Right: Synthesis Action Box */}
                  <div className="xl:col-span-5 rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-surface)]/70 p-4 space-y-3">
                    <div className="space-y-1">
                      <h3 className="text-xs font-semibold text-[var(--term-fg-bright)]">
                        Synthesize Structured YAML via Gemini API
                      </h3>
                      <p className="text-[11px] text-[var(--term-fg-muted)] leading-relaxed">
                        Gemini compiles your multi-step parameters into an allowlisted, zero-eval YAML file and verifies it causally on 220 live {form.symbol} ({form.timeframe}) candles.
                      </p>
                    </div>

                    <button
                      type="button"
                      disabled={generating}
                      onClick={() => void handleGenerateYaml()}
                      className="flex w-full items-center justify-center gap-2 rounded-lg bg-[var(--term-accent)] px-4 py-2.5 text-xs font-semibold text-black hover:opacity-90 disabled:opacity-60 transition-opacity cursor-pointer"
                    >
                      {generating ? (
                        <>
                          <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
                          <span>Compiling Structured YAML via Gemini...</span>
                        </>
                      ) : (
                        <>
                          <Sparkles className="h-4 w-4" aria-hidden="true" />
                          <span>
                            {generated
                              ? 'Regenerate Structured YAML'
                              : 'Generate Structured YAML with Gemini'}
                          </span>
                        </>
                      )}
                    </button>

                    <div className="font-mono text-[10px] text-[var(--term-fg-muted)] flex items-center justify-between pt-1 border-t border-[var(--term-border)]">
                      <span>SCHEMA: QUANT//OS YAML v2</span>
                      <span>ZERO-EVAL · 1X CAP</span>
                    </div>
                  </div>
                </div>

                {apiError && (
                  <div
                    role="alert"
                    className="flex items-start gap-2 rounded-lg border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-300"
                  >
                    <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                    <span>{apiError}</span>
                  </div>
                )}

                {actionNotice && (
                  <div className="flex items-start gap-2 rounded-lg border border-emerald-500/40 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-300">
                    <CheckCircle2 className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                    <span>{actionNotice}</span>
                  </div>
                )}

                {/* Generated YAML Output + Live Verification + Direct Algo Import */}
                {generated && (
                  <div className="space-y-3 pt-1">
                    {/* Live Causal Backtest Verification Strip */}
                    {generated.backtest && (
                      <div className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 gap-2 font-mono">
                        <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-2.5">
                          <div className="text-[10px] text-[var(--term-fg-muted)]">NET PNL ($100K)</div>
                          <div
                            className={`mt-0.5 text-sm font-semibold ${
                              generated.backtest.metrics.netPnl >= 0 ? 'text-emerald-400' : 'text-red-400'
                            }`}
                          >
                            {generated.backtest.metrics.netPnl >= 0 ? '+' : '-'}$
                            {Math.abs(generated.backtest.metrics.netPnl).toFixed(2)}
                          </div>
                        </div>
                        <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-2.5">
                          <div className="text-[10px] text-[var(--term-fg-muted)]">RETURN</div>
                          <div
                            className={`mt-0.5 text-sm font-semibold ${
                              generated.backtest.metrics.totalReturnPct >= 0
                                ? 'text-emerald-400'
                                : 'text-red-400'
                            }`}
                          >
                            {generated.backtest.metrics.totalReturnPct >= 0 ? '+' : ''}
                            {generated.backtest.metrics.totalReturnPct.toFixed(2)}%
                          </div>
                        </div>
                        <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-2.5">
                          <div className="text-[10px] text-[var(--term-fg-muted)]">WIN RATE</div>
                          <div className="mt-0.5 text-sm font-semibold text-[var(--term-fg-bright)]">
                            {generated.backtest.metrics.winRatePct.toFixed(1)}%
                          </div>
                        </div>
                        <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-2.5">
                          <div className="text-[10px] text-[var(--term-fg-muted)]">PROFIT FACTOR</div>
                          <div className="mt-0.5 text-sm font-semibold text-[var(--term-fg-bright)]">
                            {Math.min(9.99, generated.backtest.metrics.profitFactor).toFixed(2)}x
                          </div>
                        </div>
                        <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-2.5">
                          <div className="text-[10px] text-[var(--term-fg-muted)]">MAX DD / MC95</div>
                          <div className="mt-0.5 text-sm font-semibold text-amber-300">
                            -{generated.backtest.metrics.maxDrawdownPct.toFixed(1)}%
                            {generated.monteCarlo && (
                              <span className="text-[10px] text-[var(--term-fg-muted)]">
                                {' '}
                                / -{generated.monteCarlo.p95MaxDrawdownPct.toFixed(1)}%
                              </span>
                            )}
                          </div>
                        </div>
                        <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-2.5">
                          <div className="text-[10px] text-[var(--term-fg-muted)]">LIVE TRADES</div>
                          <div className="mt-0.5 text-sm font-semibold text-[var(--term-accent)]">
                            {generated.backtest.metrics.totalTrades}{' '}
                            <span className="text-[10px] text-[var(--term-fg-muted)]">
                              ({generated.marketContext.provider})
                            </span>
                          </div>
                        </div>
                      </div>
                    )}

                    <div className="grid grid-cols-1 xl:grid-cols-12 gap-3">
                      {/* Line-Numbered Structured YAML File */}
                      <div className="xl:col-span-7 rounded-lg border border-emerald-500/35 bg-[var(--term-bg)] overflow-hidden">
                        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-3 py-2">
                          <div className="flex items-center gap-2 font-mono text-[11px]">
                            <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400" aria-hidden="true" />
                            <span className="text-[var(--term-fg-bright)] font-semibold">
                              {generated.filename}
                            </span>
                            <span className="text-[10px] text-[var(--term-fg-muted)]">
                              ({generated.model})
                            </span>
                          </div>
                          <div className="flex items-center gap-1.5 font-mono text-[10px]">
                            <button
                              type="button"
                              onClick={handleCopyYaml}
                              className="inline-flex items-center gap-1 rounded border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-0.5 text-[var(--term-fg)] hover:border-[var(--term-accent)] cursor-pointer"
                            >
                              {copied ? (
                                <>
                                  <ClipboardCheck className="h-3 w-3 text-emerald-400" aria-hidden="true" />
                                  <span>COPIED</span>
                                </>
                              ) : (
                                <>
                                  <Copy className="h-3 w-3" aria-hidden="true" />
                                  <span>COPY YAML</span>
                                </>
                              )}
                            </button>
                            <button
                              type="button"
                              onClick={handleDownloadYaml}
                              className="inline-flex items-center gap-1 rounded border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-0.5 text-[var(--term-fg)] hover:border-[var(--term-accent)] cursor-pointer"
                            >
                              <Download className="h-3 w-3" aria-hidden="true" />
                              <span>DOWNLOAD .YAML</span>
                            </button>
                          </div>
                        </div>
                        <div className="p-3 font-mono text-[11px] leading-[1.55] overflow-x-auto">
                          {yamlLines.map((ln, idx) => (
                            <div key={idx} className="flex gap-3">
                              <span className="w-5 shrink-0 select-none text-right text-[var(--term-fg-muted)]/60">
                                {idx + 1}
                              </span>
                              <span className="text-[var(--term-fg-bright)] whitespace-pre-wrap break-words">
                                {ln}
                              </span>
                            </div>
                          ))}
                        </div>
                      </div>

                      {/* Right: Design Notes, Risk Audit & Direct Import Actions */}
                      <div className="xl:col-span-5 flex flex-col justify-between gap-3 rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)]/70 p-3.5">
                        <div className="space-y-3">
                          <div>
                            <div className="text-[10px] font-mono font-semibold uppercase tracking-wider text-emerald-400 mb-1">
                              Gemini Compiler Design Notes
                            </div>
                            <ul className="space-y-1 text-xs text-[var(--term-fg)]">
                              {generated.designNotes.map((note, idx) => (
                                <li key={idx} className="flex gap-1.5 leading-snug">
                                  <span className="font-mono text-emerald-400">+</span>
                                  <span>{note}</span>
                                </li>
                              ))}
                            </ul>
                          </div>

                          <div className="border-t border-[var(--term-border)] pt-2.5">
                            <div className="text-[10px] font-mono font-semibold uppercase tracking-wider text-amber-300 mb-1">
                              Regime &amp; Risk Audit
                            </div>
                            <ul className="space-y-1 text-xs text-[var(--term-fg)]">
                              {generated.riskAudit.map((risk, idx) => (
                                <li key={idx} className="flex gap-1.5 leading-snug">
                                  <span className="font-mono text-amber-400">!</span>
                                  <span>{risk}</span>
                                </li>
                              ))}
                            </ul>
                          </div>
                        </div>

                        {/* Direct Algo System Import Buttons */}
                        <div className="space-y-2 border-t border-[var(--term-border)] pt-3">
                          <div className="text-[10px] font-mono uppercase tracking-wider text-[var(--term-fg-muted)]">
                            Import YAML Into Existing Algo Systems
                          </div>

                          <button
                            type="button"
                            onClick={handleImportToEditor}
                            className="flex w-full items-center justify-center gap-2 rounded-lg bg-emerald-500 px-3 py-2 text-xs font-semibold text-black hover:bg-emerald-400 transition-colors cursor-pointer"
                          >
                            <Import className="h-3.5 w-3.5" aria-hidden="true" />
                            <span>Import into YAML Strategy Editor</span>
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
                              disabled={deploying}
                              onClick={() => void handleDeployAsBot()}
                              className="flex items-center justify-center gap-1.5 rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-2.5 py-1.5 text-[11px] text-[var(--term-fg)] hover:border-emerald-400 hover:text-emerald-300 cursor-pointer"
                            >
                              {deploying ? (
                                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                              ) : (
                                <Bot className="h-3.5 w-3.5" aria-hidden="true" />
                              )}
                              <span>Deploy as AI Bot</span>
                            </button>
                          </div>
                        </div>
                      </div>
                    </div>
                  </div>
                )}
              </div>
            )}
          </motion.div>
        </AnimatePresence>
      </div>

      {/* Stepper Footer Navigation */}
      <div className="flex items-center justify-between gap-2 border-t border-[var(--term-border)] bg-[var(--term-surface)]/80 px-4 py-2.5">
        <button
          type="button"
          disabled={step === 1}
          onClick={() => goToStep((step - 1) as WizardStep)}
          className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3 py-1.5 text-xs text-[var(--term-fg)] hover:border-[var(--term-accent)] disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer"
        >
          <ArrowLeft className="h-3.5 w-3.5" aria-hidden="true" />
          <span>Previous Step</span>
        </button>

        <div className="hidden sm:flex items-center gap-1.5 font-mono text-[10px] text-[var(--term-fg-muted)]">
          <span>{form.symbol}</span>
          <span>·</span>
          <span>{form.timeframe}</span>
          <span>·</span>
          <span>{form.selectedIndicators.length} Indicators</span>
          <span>·</span>
          <span>{form.riskAppetite}</span>
        </div>

        {step < 4 ? (
          <button
            type="button"
            onClick={() => goToStep((step + 1) as WizardStep)}
            className="inline-flex items-center gap-1.5 rounded-md bg-[var(--term-accent)] px-3.5 py-1.5 text-xs font-semibold text-black hover:opacity-90 cursor-pointer"
          >
            <span>Next Step</span>
            <ArrowRight className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        ) : (
          <button
            type="button"
            onClick={() => goToStep(1)}
            className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3 py-1.5 text-xs text-[var(--term-fg)] hover:border-[var(--term-accent)] cursor-pointer"
          >
            <span>Edit Step 1 Parameters</span>
          </button>
        )}
      </div>
    </section>
  );
}
