'use client';

import React, { useMemo, useState } from 'react';
import { useAuthHeaders } from './AuthTokenContext';
import { motion } from 'motion/react';
import {
  AlertTriangle,
  CheckCircle2,
  Download,
  FileCode2,
  Play,
  RotateCcw,
  Save,
  Sparkles,
  Trash2,
} from 'lucide-react';
import type { BacktestResult, CustomStrategyRecord, MonteCarloResult, Timeframe } from '@/lib/types';
import {
  DEFAULT_CUSTOM_YAML,
  SUPPORTED_YAML_PREDICATES,
  parseAndValidateYamlStrategy,
} from '@/lib/quant/yaml-strategy';
import {
  PREDICATE_GROUPS,
  YAML_STRATEGY_PRESETS,
  appendYamlCondition,
} from '@/lib/quant/visualizer-data';

interface YamlStrategyLabProps {
  selectedSymbol: string;
  selectedTimeframe: Timeframe;
  customStrategies: CustomStrategyRecord[];
  externalYamlDraft?: { yaml: string; nonce: number } | null;
  onSaveCustomStrategy: (yamlSource: string, createdBy: 'USER' | 'AI_DRAFT') => Promise<void>;
  onDeleteCustomStrategy: (id: string) => Promise<void>;
  onBacktestYamlResult: (res: BacktestResult, mc: MonteCarloResult | null) => void;
}

export default function YamlStrategyLab({
  selectedSymbol,
  selectedTimeframe,
  customStrategies,
  externalYamlDraft,
  onSaveCustomStrategy,
  onDeleteCustomStrategy,
  onBacktestYamlResult,
}: YamlStrategyLabProps) {
  const authHeaders = useAuthHeaders();
  const hasExternalDraft = Boolean(externalYamlDraft && externalYamlDraft.nonce > 0 && externalYamlDraft.yaml);
  const [yamlText, setYamlText] = useState<string>(() =>
    hasExternalDraft && externalYamlDraft ? externalYamlDraft.yaml : DEFAULT_CUSTOM_YAML
  );
  const [hypothesis, setHypothesis] = useState<string>('');
  const [insertTarget, setInsertTarget] = useState<'entry' | 'exit'>('entry');
  const [busy, setBusy] = useState<boolean>(false);
  const [aiBusy, setAiBusy] = useState<boolean>(false);
  const [statusMsg, setStatusMsg] = useState<{ text: string; tone: 'ok' | 'err' } | null>(() =>
    hasExternalDraft
      ? {
          text: 'Loaded AI-proposed YAML strategy from Research Terminal — review rules & click Backtest YAML.',
          tone: 'ok',
        }
      : null
  );
  const [lastOrigin, setLastOrigin] = useState<'USER' | 'AI_DRAFT'>(() =>
    hasExternalDraft ? 'AI_DRAFT' : 'USER'
  );

  const liveValidation = useMemo(() => parseAndValidateYamlStrategy(yamlText), [yamlText]);
  const lineCount = useMemo(() => Math.max(11, yamlText.split('\n').length), [yamlText]);

  const handleBacktestYaml = async () => {
    if (!liveValidation.valid) {
      setStatusMsg({ text: liveValidation.errors.join(' | '), tone: 'err' });
      return;
    }
    setBusy(true);
    setStatusMsg(null);
    try {
      const res = await fetch('/api/v1/backtests', {
        method: 'POST',
        headers: authHeaders({ 'Content-Type': 'application/json' }),
        body: JSON.stringify({
          mode: 'yaml_backtest',
          symbol: selectedSymbol,
          timeframe: selectedTimeframe,
          yamlSource: yamlText,
        }),
      });
      const json = await res.json();
      if (!res.ok) throw new Error(json.error ?? `HTTP ${res.status}`);
      onBacktestYamlResult(json.result as BacktestResult, (json.monteCarlo as MonteCarloResult) ?? null);
      setStatusMsg({
        text: `Backtested "${json.parsedStrategy?.name}" on ${selectedSymbol} (${selectedTimeframe}).`,
        tone: 'ok',
      });
    } catch (err) {
      setStatusMsg({ text: err instanceof Error ? err.message : 'YAML backtest failed', tone: 'err' });
    } finally {
      setBusy(false);
    }
  };

  const handleGenerateFromAi = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!hypothesis.trim()) return;
    setAiBusy(true);
    setStatusMsg(null);
    try {
      const res = await fetch('/api/v1/ai/strategy-gen', {
        method: 'POST',
        headers: authHeaders({ 'Content-Type': 'application/json' }),
        body: JSON.stringify({
          hypothesis: hypothesis.trim(),
          symbol: selectedSymbol,
          timeframe: selectedTimeframe,
        }),
      });
      const json = await res.json();
      if (json.yamlSource) setYamlText(json.yamlSource);
      if (!res.ok) {
        throw new Error(
          Array.isArray(json.errors) ? json.errors.join(' | ') : json.error ?? `AI synthesis HTTP ${res.status}`
        );
      }
      setLastOrigin('AI_DRAFT');
      if (json.backtest) {
        onBacktestYamlResult(json.backtest as BacktestResult, (json.monteCarlo as MonteCarloResult) ?? null);
      }
      setStatusMsg({
        text: `Synthesized & backtested "${json.parsed?.name}" (${json.model}). Review rules before saving.`,
        tone: 'ok',
      });
    } catch (err) {
      setStatusMsg({ text: err instanceof Error ? err.message : 'AI strategy synthesis failed', tone: 'err' });
    } finally {
      setAiBusy(false);
    }
  };

  const handleSave = async () => {
    if (!liveValidation.valid) {
      setStatusMsg({ text: liveValidation.errors.join(' | '), tone: 'err' });
      return;
    }
    setBusy(true);
    setStatusMsg(null);
    try {
      await onSaveCustomStrategy(yamlText, lastOrigin);
      setStatusMsg({ text: 'Saved validated strategy to SQLite repository.', tone: 'ok' });
    } catch (err) {
      setStatusMsg({ text: err instanceof Error ? err.message : 'Save failed', tone: 'err' });
    } finally {
      setBusy(false);
    }
  };

  const handleDownloadYaml = () => {
    const filename = `${liveValidation.strategy?.name || 'quant_strategy'}.yaml`;
    const blob = new Blob([yamlText], { type: 'application/x-yaml;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = filename;
    a.click();
    URL.revokeObjectURL(url);
  };

  const handleInsertPredicate = (pred: string) => {
    setYamlText((prev) => appendYamlCondition(prev, insertTarget, pred));
    setLastOrigin('USER');
    setStatusMsg(null);
  };

  return (
    <section
      aria-label="YAML Strategy Configuration Editor"
      className="rounded-xl border border-[var(--term-border)] bg-[var(--term-surface)] p-4 space-y-3.5"
    >
      {/* Header + Presets */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-baseline gap-2.5">
          <div className="flex items-center gap-2">
            <FileCode2 className="h-4 w-4 text-[var(--term-accent)]" aria-hidden="true" />
            <h3 className="text-sm font-semibold tracking-tight text-[var(--term-fg-bright)]">
              YAML Strategy Editor
            </h3>
          </div>
          <span className="text-xs text-[var(--term-fg-muted)]">
            Zero-eval causal engine · {SUPPORTED_YAML_PREDICATES.length} allowlisted rules
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="YAML Strategy Presets">
          {YAML_STRATEGY_PRESETS.map((preset) => (
            <button
              key={preset.id}
              type="button"
              onClick={() => {
                setYamlText(preset.yaml);
                setLastOrigin('USER');
                setStatusMsg({ text: `Loaded "${preset.label}" template.`, tone: 'ok' });
              }}
              className="rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-xs text-[var(--term-fg-muted)] hover:border-[var(--term-border-strong)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer whitespace-nowrap"
            >
              {preset.label}
            </button>
          ))}
        </div>
      </div>

      {/* AI Hypothesis Compiler Bar */}
      <form onSubmit={handleGenerateFromAi} className="flex flex-wrap gap-2">
        <input
          type="text"
          value={hypothesis}
          onChange={(e) => setHypothesis(e.target.value)}
          placeholder={`Describe a rule hypothesis for ${selectedSymbol} (e.g., "Enter on Supertrend up with RSI > 50 and CMF > 0; exit on Supertrend down")`}
          aria-label="Natural language strategy hypothesis"
          className="flex-1 min-w-[260px] rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-3 py-2 text-xs text-[var(--term-fg-bright)] placeholder:text-[var(--term-fg-muted)] focus:outline-none focus:border-[var(--term-accent)] transition-colors"
        />
        <button
          type="submit"
          disabled={aiBusy}
          className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-surface-alt)] px-3.5 py-2 text-xs font-medium text-[var(--term-fg-bright)] hover:border-[var(--term-accent)] transition-colors cursor-pointer disabled:opacity-50 whitespace-nowrap"
        >
          <Sparkles className="h-3.5 w-3.5 text-[var(--term-info)]" aria-hidden="true" />
          <span>{aiBusy ? 'Compiling...' : 'Draft with AI'}</span>
        </button>
      </form>

      {/* Main Split: Editor + Rule Insert Palette & Saved Strategies */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
        <div className="lg:col-span-8 space-y-2.5">
          {/* Live Validation Bar */}
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-3 py-1.5 text-xs">
            {liveValidation.valid && liveValidation.strategy ? (
              <div className="flex flex-wrap items-center gap-2 text-[var(--term-up)]">
                <CheckCircle2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span className="font-semibold">Valid YAML</span>
                <span className="font-mono text-[11px] text-[var(--term-fg-muted)]">
                  {liveValidation.strategy.name} · {liveValidation.strategy.entryConditions.length} entry ·{' '}
                  {liveValidation.strategy.exitConditions.length} exit · {liveValidation.strategy.riskPerTradePct}% risk ·{' '}
                  {liveValidation.strategy.stopLossAtrMult}x ATR
                </span>
              </div>
            ) : (
              <div className="flex items-center gap-2 text-[var(--term-down)]">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span className="font-semibold">Validation Error:</span>
                <span>{liveValidation.errors[0]}</span>
              </div>
            )}

            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={handleDownloadYaml}
                title="Download .yaml file"
                className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] text-[var(--term-fg-muted)] hover:bg-[var(--term-surface-alt)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
              >
                <Download className="h-3 w-3" aria-hidden="true" />
                <span>Export</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setYamlText(DEFAULT_CUSTOM_YAML);
                  setLastOrigin('USER');
                  setStatusMsg(null);
                }}
                title="Reset editor to default YAML template"
                className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] text-[var(--term-fg-muted)] hover:bg-[var(--term-surface-alt)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
              >
                <RotateCcw className="h-3 w-3" aria-hidden="true" />
                <span>Reset</span>
              </button>
            </div>
          </div>

          {liveValidation.strategy?.warnings && liveValidation.strategy.warnings.length > 0 && (
            <div className="text-xs text-[var(--term-warn)]">
              Risk Guard: {liveValidation.strategy.warnings.join(' | ')}
            </div>
          )}

          {/* Line-Numbered Monospace Code Surface */}
          <div className="flex overflow-hidden rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] focus-within:border-[var(--term-accent)] transition-colors">
            <pre
              aria-hidden="true"
              className="select-none border-r border-[var(--term-border)] bg-[var(--term-surface)]/40 px-2.5 py-2.5 text-right font-mono text-[11px] leading-[1.55] text-[var(--term-fg-muted)]"
            >
              {Array.from({ length: lineCount }, (_, idx) => String(idx + 1).padStart(2, ' ')).join('\n')}
            </pre>
            <textarea
              value={yamlText}
              onChange={(e) => {
                setYamlText(e.target.value);
                setLastOrigin('USER');
              }}
              rows={Math.min(17, Math.max(12, lineCount))}
              spellCheck={false}
              aria-label="Declarative YAML Strategy Editor"
              className="w-full bg-transparent p-2.5 font-mono text-xs leading-[1.55] text-[var(--term-fg-bright)] focus:outline-none resize-y"
            />
          </div>

          {/* Primary Actions */}
          <div className="flex flex-wrap items-center gap-2.5">
            <button
              type="button"
              disabled={busy || !liveValidation.valid}
              onClick={handleBacktestYaml}
              className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--term-accent)] px-4 py-2 text-xs font-semibold text-[var(--term-accent-fg)] hover:opacity-90 transition-opacity cursor-pointer disabled:opacity-45 whitespace-nowrap"
            >
              <Play className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{busy ? 'Running Backtest...' : `Backtest YAML (${selectedSymbol} ${selectedTimeframe})`}</span>
            </button>
            <button
              type="button"
              disabled={busy || !liveValidation.valid}
              onClick={handleSave}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3.5 py-2 text-xs font-medium text-[var(--term-fg-bright)] hover:border-[var(--term-accent)] transition-colors cursor-pointer disabled:opacity-45 whitespace-nowrap"
            >
              <Save className="h-3.5 w-3.5" aria-hidden="true" />
              <span>Save Strategy</span>
            </button>
            {statusMsg && (
              <span className={`text-xs ${statusMsg.tone === 'err' ? 'text-[var(--term-down)]' : 'text-[var(--term-up)]'}`}>
                {statusMsg.text}
              </span>
            )}
          </div>
        </div>

        {/* Right Sidebar: Rule Insert Palette + Saved Strategies */}
        <div className="lg:col-span-4 space-y-3">
          {/* Quick Rule Palette */}
          <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs font-semibold text-[var(--term-fg-bright)]">Rule Insert Palette</span>
              <div
                className="inline-flex rounded-md border border-[var(--term-border)] bg-[var(--term-surface)] p-0.5"
                role="group"
                aria-label="Insert Rule Target"
              >
                {(['entry', 'exit'] as const).map((tgt) => {
                  const active = insertTarget === tgt;
                  return (
                    <button
                      key={tgt}
                      type="button"
                      onClick={() => setInsertTarget(tgt)}
                      aria-pressed={active}
                      className={`relative rounded px-2 py-0.5 text-[11px] font-medium cursor-pointer transition-colors ${
                        active
                          ? tgt === 'entry'
                            ? 'text-[var(--term-up)]'
                            : 'text-[var(--term-down)]'
                          : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                      }`}
                    >
                      {active && (
                        <motion.span
                          layoutId="rule-target-pill"
                          transition={{ type: 'spring', stiffness: 480, damping: 36 }}
                          className="absolute inset-0 rounded bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                          aria-hidden="true"
                        />
                      )}
                      <span className="relative z-10">{tgt === 'entry' ? '+Entry' : '+Exit'}</span>
                    </button>
                  );
                })}
              </div>
            </div>

            <div className="space-y-2.5 max-h-[235px] overflow-y-auto pr-0.5">
              {PREDICATE_GROUPS.map((grp) => (
                <div key={grp.group} className="space-y-1">
                  <div className="text-[11px] font-medium text-[var(--term-fg-muted)]">
                    {grp.group === 'TREND' ? 'Trend' : grp.group === 'MOMENTUM' ? 'Momentum' : 'Volatility & Flow'}
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {grp.predicates.map((pred) => (
                      <button
                        key={pred}
                        type="button"
                        onClick={() => handleInsertPredicate(pred)}
                        className="rounded border border-[var(--term-border)] bg-[var(--term-surface)] px-2 py-0.5 font-mono text-[10px] text-[var(--term-fg)] hover:border-[var(--term-accent)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
                      >
                        {pred}
                      </button>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          </div>

          {/* Saved SQLite Strategies */}
          <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 space-y-2 max-h-[150px] overflow-y-auto">
            <div className="text-xs font-semibold text-[var(--term-fg-bright)]">
              Saved Strategies ({customStrategies.length})
            </div>
            {customStrategies.length === 0 ? (
              <div className="text-xs text-[var(--term-fg-muted)] leading-relaxed">
                No saved strategies yet. Customize a preset on the left and save it to SQLite.
              </div>
            ) : (
              customStrategies.map((st) => (
                <div
                  key={st.id}
                  className="rounded-md border border-[var(--term-border)] bg-[var(--term-surface)] p-2 space-y-0.5"
                >
                  <div className="flex items-center justify-between gap-2">
                    <button
                      type="button"
                      onClick={() => setYamlText(st.yamlSource)}
                      className="font-mono text-xs font-semibold text-[var(--term-fg-bright)] hover:underline text-left truncate cursor-pointer"
                    >
                      {st.name}
                    </button>
                    <button
                      type="button"
                      aria-label={`Delete strategy ${st.name}`}
                      onClick={() => onDeleteCustomStrategy(st.id)}
                      className="text-[var(--term-fg-muted)] hover:text-[var(--term-down)] transition-colors cursor-pointer shrink-0"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                  <div className="font-mono text-[10px] text-[var(--term-fg-muted)] truncate">
                    {st.entryConditions.join(' & ')} · {st.createdBy}
                  </div>
                </div>
              ))
            )}
          </div>
        </div>
      </div>
    </section>
  );
}
