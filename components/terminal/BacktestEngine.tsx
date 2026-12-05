'use client';

import React, { useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  AlertTriangle,
  CheckCircle2,
  Database,
  Download,
  FileCode2,
  FileSpreadsheet,
  Play,
  RotateCcw,
  Trash2,
  Upload,
} from 'lucide-react';
import {
  aggregateTicksToCandles,
  candlesToTickCsv,
  exportTradesToCsv,
  MAX_TICK_FILE_BYTES,
  parseHistoricalTickText,
  runTickBacktest,
  type ParsedTickDataset,
  type TickBacktestReport,
} from '@/lib/quant/tick-backtest';
import {
  DEFAULT_CUSTOM_YAML,
  parseAndValidateYamlStrategy,
} from '@/lib/quant/yaml-strategy';
import type {
  BacktestResult,
  Candle,
  CustomStrategyRecord,
  MonteCarloResult,
  Timeframe,
} from '@/lib/types';
import BacktestDrawdownChart from './BacktestDrawdownChart';

/**
 * Local copy of the deterministic sample tick generator removed from the quant
 * library in 1689d0f. Keeps the reference UI's sample-tick actions working
 * without changing lib/quant behavior.
 */
function generateSampleTickCsv(
  symbol = 'BTC/USD',
  basePrice = 84_500,
  barCount = 220,
  ticksPerBar = 10
): { filename: string; csv: string; tickCount: number } {
  const safeSym = symbol.replace(/[^a-zA-Z0-9]/g, '_').toLowerCase();
  const filename = `${safeSym}_historical_ticks_sample.csv`;

  // Deterministic PRNG (Mulberry32) so sample results are reproducible.
  let seed = 0x51a7c391;
  const rand = () => {
    seed |= 0;
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };

  const rows: string[] = ['timestamp,price,volume,bid,ask'];
  const barStepMs = 15 * 60_000;
  const startMs = Date.UTC(2026, 2, 10, 0, 0, 0);
  let price = basePrice;

  for (let b = 0; b < barCount; b++) {
    let drift = 0;
    let volScale = 0.0012;
    if (b < 24) {
      drift = 0.0004;
      volScale = 0.0010;
    } else if (b < 62) {
      drift = 0.0022;
      volScale = 0.0013;
    } else if (b < 84) {
      drift = -0.0019;
      volScale = 0.0018;
    } else if (b < 126) {
      drift = 0.0024;
      volScale = 0.0014;
    } else if (b < 152) {
      drift = -0.0025;
      volScale = 0.0021;
    } else if (b < 194) {
      drift = 0.0026;
      volScale = 0.0015;
    } else {
      drift = -0.0012;
      volScale = 0.0016;
    }

    for (let k = 0; k < ticksPerBar; k++) {
      const tickTime = startMs + b * barStepMs + Math.floor((k * barStepMs) / ticksPerBar) + 2000;
      const shock = (rand() - 0.5) * 2 * volScale + drift / ticksPerBar;
      price = Math.max(basePrice * 0.65, price * (1 + shock));
      const spread = price * (0.0001 + rand() * 0.00014);
      const bid = price - spread / 2;
      const ask = price + spread / 2;
      const vol = Number(
        (0.25 + rand() * 2.2 + (drift > 0.001 ? 1.4 : 0) + (Math.abs(shock) > volScale * 0.7 ? 2.0 : 0)).toFixed(4)
      );
      rows.push(
        `${new Date(tickTime).toISOString()},${price.toFixed(2)},${vol},${bid.toFixed(2)},${ask.toFixed(2)}`
      );
    }
  }

  return {
    filename,
    csv: rows.join(String.fromCharCode(10)),
    tickCount: barCount * ticksPerBar,
  };
}

interface BacktestEngineProps {
  selectedSymbol: string;
  selectedTimeframe: Timeframe;
  liveCandles: Candle[];
  customStrategies: CustomStrategyRecord[];
  externalYamlDraft: { yaml: string; nonce: number } | null;
  onReportGenerated?: (bt: BacktestResult, mc: MonteCarloResult | null) => void;
}

const BUILTIN_YAML_PRESETS: { id: string; label: string; yaml: string }[] = [
  {
    id: 'supertrend_rsi',
    label: 'Supertrend + RSI Momentum',
    yaml: DEFAULT_CUSTOM_YAML,
  },
  {
    id: 'ema_pullback',
    label: 'EMA 20/50 Trend Pullback',
    yaml: `name: ema_20_50_trend_pullback
description: "Causal trend continuation on EMA 20/50 alignment with RSI reset and ATR trailing stop"
entry:
  conditions:
    - ema_20 > ema_50
    - rsi_14 < 58
    - adx_14 > 18
exit:
  conditions:
    - close < ema_20
risk:
  risk_per_trade_percent: 1.0
  stop_loss_atr_multiplier: 2.0
  take_profit_rr: 2.5
  trailing_stop_atr_multiplier: 1.8
  cooldown_bars: 1
  leverage: 1
`,
  },
  {
    id: 'bb_reversion',
    label: 'Bollinger + RSI Mean Reversion',
    yaml: `name: bb_rsi_mean_reversion
description: "Fade oversold flushes below lower Bollinger Band and exit on RSI mean reversion"
entry:
  conditions:
    - close < bb_lower
    - rsi_14 < 40
exit:
  conditions:
    - rsi_14 > 62
    - close > bb_upper
risk:
  risk_per_trade_percent: 0.75
  stop_loss_atr_multiplier: 1.8
  take_profit_rr: 2.2
  cooldown_bars: 2
  leverage: 1
`,
  },
  {
    id: 'vwap_flow',
    label: 'VWAP + Money Flow Breakout',
    yaml: `name: vwap_cmf_flow_breakout
description: "Follow institutional accumulation above VWAP with positive Chaikin Money Flow"
entry:
  conditions:
    - close > vwap
    - cmf_20 > 0
    - macd_hist > 0
exit:
  conditions:
    - close < vwap
    - macd_hist < 0
risk:
  risk_per_trade_percent: 1.25
  stop_loss_atr_multiplier: 2.2
  trailing_stop_atr_multiplier: 2.0
  leverage: 1
`,
  },
];

const AGG_TIMEFRAMES: Timeframe[] = ['1m', '5m', '15m', '1h', '4h', '1d'];

function formatUtcTimestamp(ms: number): string {
  const d = new Date(ms);
  return `${d.getUTCFullYear()}-${String(d.getUTCMonth() + 1).padStart(2, '0')}-${String(
    d.getUTCDate()
  ).padStart(2, '0')} ${String(d.getUTCHours()).padStart(2, '0')}:${String(
    d.getUTCMinutes()
  ).padStart(2, '0')}`;
}

function formatMoney(v: number): string {
  const sign = v < 0 ? '-' : '';
  return `${sign}$${Math.abs(v).toLocaleString(undefined, {
    minimumFractionDigits: 2,
    maximumFractionDigits: 2,
  })}`;
}

export default function BacktestEngine({
  selectedSymbol,
  selectedTimeframe,
  liveCandles,
  customStrategies,
  externalYamlDraft,
  onReportGenerated,
}: BacktestEngineProps) {
  const tickInputRef = useRef<HTMLInputElement | null>(null);
  const yamlInputRef = useRef<HTMLInputElement | null>(null);

  // Uploaded tick dataset state
  const [dataset, setDataset] = useState<ParsedTickDataset | null>(null);
  const [datasetOrigin, setDatasetOrigin] = useState<'UPLOAD' | 'LIVE_FEED' | 'SAMPLE' | null>(null);
  const [isDragging, setIsDragging] = useState<boolean>(false);
  const [uploadError, setUploadError] = useState<string | null>(null);

  // Strategy selection & YAML source state
  const [selectedStrategyKey, setSelectedStrategyKey] = useState<string>(
    externalYamlDraft ? 'external_draft' : 'preset:supertrend_rsi'
  );
  const [yamlText, setYamlText] = useState<string>(
    externalYamlDraft?.yaml ?? BUILTIN_YAML_PRESETS[0].yaml
  );
  const [lastSyncedNonce, setLastSyncedNonce] = useState<number>(externalYamlDraft?.nonce ?? 0);
  const [showYamlSource, setShowYamlSource] = useState<boolean>(false);

  // Execution parameters
  const [timeframe, setTimeframe] = useState<Timeframe>('15m');
  const [symbolLabel, setSymbolLabel] = useState<string>(selectedSymbol);
  const [initialCapital, setInitialCapital] = useState<number>(100_000);
  const [feeBps, setFeeBps] = useState<number>(4);
  const [slippageBps, setSlippageBps] = useState<number>(3);

  // Results state
  const [report, setReport] = useState<TickBacktestReport | null>(null);
  const [runErrors, setRunErrors] = useState<string[]>([]);
  const [ledgerTab, setLedgerTab] = useState<'EPISODES' | 'TRADES'>('EPISODES');

  // Sync external Research Lab / YAML Editor draft when a newer nonce arrives
  if (externalYamlDraft && externalYamlDraft.nonce !== lastSyncedNonce) {
    setLastSyncedNonce(externalYamlDraft.nonce);
    setYamlText(externalYamlDraft.yaml);
    setSelectedStrategyKey('external_draft');
  }

  const yamlValidation = useMemo(() => parseAndValidateYamlStrategy(yamlText), [yamlText]);

  const estimatedBarCount = useMemo(() => {
    if (!dataset?.valid || dataset.ticks.length === 0) return 0;
    return aggregateTicksToCandles(dataset.ticks, timeframe).length;
  }, [dataset, timeframe]);

  const applyParsedTickText = (
    rawText: string,
    filename: string,
    origin: 'UPLOAD' | 'LIVE_FEED' | 'SAMPLE',
    overrideSymbol?: string,
    overrideTf?: Timeframe
  ) => {
    setUploadError(null);
    setRunErrors([]);
    const parsed = parseHistoricalTickText(rawText, filename);
    if (!parsed.valid || !parsed.summary) {
      setDataset(null);
      setDatasetOrigin(null);
      setReport(null);
      setUploadError(parsed.errors.join(' '));
      return;
    }
    setDataset(parsed);
    setDatasetOrigin(origin);
    setTimeframe(overrideTf ?? parsed.summary.recommendedTimeframe);
    if (overrideSymbol) {
      setSymbolLabel(overrideSymbol);
    } else {
      const inferred = filename
        .replace(/\.(csv|tsv|json|jsonl|ndjson|txt)$/i, '')
        .split(/[_\-\s]+/)[0]
        ?.toUpperCase();
      if (inferred && inferred.length >= 2 && inferred.length <= 10) {
        setSymbolLabel(inferred);
      }
    }
    setReport(null);
  };

  const handleTickFile = (file: File) => {
    if (file.size > MAX_TICK_FILE_BYTES) {
      setUploadError(
        `File "${file.name}" is ${(file.size / (1024 * 1024)).toFixed(2)} MB, which exceeds the 5 MB upload cap.`
      );
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      const text = typeof reader.result === 'string' ? reader.result : '';
      applyParsedTickText(text, file.name, 'UPLOAD');
    };
    reader.onerror = () => {
      setUploadError(`Could not read "${file.name}". Please ensure it is a valid UTF-8 CSV or JSON file.`);
    };
    reader.readAsText(file);
  };

  const handleYamlFile = (file: File) => {
    if (file.size > 64 * 1024) {
      setRunErrors(['YAML strategy file exceeds 64 KB limit.']);
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      const text = typeof reader.result === 'string' ? reader.result : '';
      setYamlText(text);
      setSelectedStrategyKey('uploaded_yaml');
      setShowYamlSource(true);
      setRunErrors([]);
    };
    reader.readAsText(file);
  };

  const handleLoadSampleTicks = () => {
    const sample = generateSampleTickCsv(selectedSymbol, 84_500, 220, 10);
    applyParsedTickText(sample.csv, sample.filename, 'SAMPLE', selectedSymbol, '15m');
  };

  const handleLoadLiveMarketTicks = () => {
    if (liveCandles.length < 35) {
      setUploadError('Waiting for at least 35 live exchange candles before extracting ticks.');
      return;
    }
    const extracted = candlesToTickCsv(liveCandles, selectedSymbol, selectedTimeframe);
    applyParsedTickText(
      extracted.csv,
      extracted.filename,
      'LIVE_FEED',
      selectedSymbol,
      selectedTimeframe
    );
  };

  const handleDownloadSampleCsv = () => {
    const sample = generateSampleTickCsv(selectedSymbol, 84_500, 220, 10);
    const blob = new Blob([sample.csv], { type: 'text/csv;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = sample.filename;
    a.click();
    URL.revokeObjectURL(url);
  };

  const handleStrategySelectionChange = (key: string) => {
    setSelectedStrategyKey(key);
    setRunErrors([]);
    if (key === 'external_draft' && externalYamlDraft) {
      setYamlText(externalYamlDraft.yaml);
      return;
    }
    if (key.startsWith('saved:')) {
      const id = key.slice('saved:'.length);
      const found = customStrategies.find((s) => s.id === id);
      if (found) setYamlText(found.yamlSource);
      return;
    }
    if (key.startsWith('preset:')) {
      const id = key.slice('preset:'.length);
      const found = BUILTIN_YAML_PRESETS.find((p) => p.id === id);
      if (found) setYamlText(found.yaml);
    }
  };

  const handleRunBacktest = () => {
    setRunErrors([]);
    if (!dataset?.valid || dataset.ticks.length === 0) {
      setRunErrors(['Upload a historical tick file (CSV/JSON) or load a tick dataset first.']);
      return;
    }
    const res = runTickBacktest({
      ticks: dataset.ticks,
      yamlSource: yamlText,
      symbolLabel,
      timeframe,
      initialCapital,
      feeBps,
      slippageBps,
    });
    if (!res.ok || !res.report) {
      setReport(null);
      setRunErrors(res.errors);
      return;
    }
    setReport(res.report);
    if (onReportGenerated) {
      onReportGenerated(res.report.backtest, res.report.monteCarlo);
    }
  };

  const handleExportTradesCsv = () => {
    if (!report || report.backtest.trades.length === 0) return;
    const csv = exportTradesToCsv(report.backtest.trades);
    const blob = new Blob([csv], { type: 'text/csv;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `${report.strategy.name}_${timeframe}_trades.csv`;
    a.click();
    URL.revokeObjectURL(url);
  };

  const handleClearDataset = () => {
    setDataset(null);
    setDatasetOrigin(null);
    setReport(null);
    setUploadError(null);
    setRunErrors([]);
    if (tickInputRef.current) tickInputRef.current.value = '';
  };

  return (
    <section
      aria-label="Backtest Engine Historical Tick Simulator"
      data-testid="backtest-engine"
      className="rounded-xl border border-[var(--term-border)] bg-[var(--term-panel)] overflow-hidden"
    >
      {/* Header */}
      <div className="flex flex-col lg:flex-row lg:items-center lg:justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-4 py-3">
        <div className="min-w-0">
          <h2 className="text-sm font-semibold tracking-tight text-[var(--term-fg-bright)]">
            Backtest Engine
          </h2>
          <p className="text-xs text-[var(--term-fg-muted)] mt-0.5 truncate">
            Upload historical tick data (CSV, TSV, JSON, NDJSON) and execute YAML strategies with performance telemetry and underwater drawdown charting.
          </p>
        </div>

        <div className="flex items-center gap-2 font-mono text-[11px] text-[var(--term-fg-muted)] whitespace-nowrap shrink-0">
          <span>Causal Next-Bar Fills</span>
          <span aria-hidden="true">·</span>
          <span>1x Cash Cap</span>
          <span aria-hidden="true">·</span>
          <span>Zero-Eval YAML</span>
        </div>
      </div>

      {/* Main Configuration Grid: Tick Upload (Left) + YAML Strategy & Params (Right) */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-4 p-4">
        {/* Column 1: Historical Tick Data Upload */}
        <div className="lg:col-span-6 flex flex-col gap-3 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]/70 p-4">
          <div className="flex items-center justify-between gap-2">
            <h3 className="text-xs font-semibold text-[var(--term-fg-bright)]">
              01. Historical Tick Data Source
            </h3>
            <span className="font-mono text-[11px] text-[var(--term-fg-muted)]">
              Max 5 MB · up to 250k ticks
            </span>
          </div>

          {/* Drag & Drop Upload Zone */}
          <div
            onDragOver={(e) => {
              e.preventDefault();
              setIsDragging(true);
            }}
            onDragLeave={() => setIsDragging(false)}
            onDrop={(e) => {
              e.preventDefault();
              setIsDragging(false);
              const file = e.dataTransfer.files?.[0];
              if (file) handleTickFile(file);
            }}
            className={`rounded-lg border border-dashed p-4 transition-colors ${
              isDragging
                ? 'border-[var(--term-accent)] bg-[var(--term-accent-soft)]'
                : 'border-[var(--term-border-strong)] bg-[var(--term-surface)]/40'
            }`}
          >
            <input
              ref={tickInputRef}
              type="file"
              accept=".csv,.tsv,.json,.jsonl,.ndjson,.txt"
              aria-label="Upload historical tick data file"
              onChange={(e) => {
                const file = e.target.files?.[0];
                if (file) handleTickFile(file);
              }}
              className="sr-only"
            />

            <div className="flex flex-col sm:flex-row items-start sm:items-center justify-between gap-3">
              <div className="space-y-1">
                <div className="text-xs font-medium text-[var(--term-fg-bright)]">
                  Drop tick file here or select from disk
                </div>
                <div className="text-[11px] text-[var(--term-fg-muted)] font-mono">
                  Schema: timestamp, price (or bid/ask), volume
                </div>
              </div>

              <button
                type="button"
                onClick={() => tickInputRef.current?.click()}
                className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3 py-2 text-xs font-medium text-[var(--term-fg-bright)] hover:border-[var(--term-accent)] whitespace-nowrap shrink-0 cursor-pointer"
              >
                <Upload className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Upload Tick File</span>
              </button>
            </div>

            <div className="mt-3 pt-3 border-t border-[var(--term-border)] grid grid-cols-1 sm:grid-cols-3 gap-2">
              <button
                type="button"
                onClick={handleLoadSampleTicks}
                className="inline-flex items-center justify-center gap-1.5 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1.5 text-[11px] text-[var(--term-fg)] hover:border-[var(--term-accent)] hover:text-[var(--term-fg-bright)] whitespace-nowrap cursor-pointer"
              >
                <FileSpreadsheet className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>Load Sample Ticks</span>
              </button>

              <button
                type="button"
                disabled={liveCandles.length < 35}
                onClick={handleLoadLiveMarketTicks}
                className="inline-flex items-center justify-center gap-1.5 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1.5 text-[11px] text-[var(--term-fg)] hover:border-[var(--term-accent)] hover:text-[var(--term-fg-bright)] disabled:opacity-45 disabled:cursor-not-allowed whitespace-nowrap cursor-pointer"
              >
                <Database className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>Live {selectedSymbol} Ticks</span>
              </button>

              <button
                type="button"
                onClick={handleDownloadSampleCsv}
                className="inline-flex items-center justify-center gap-1.5 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1.5 text-[11px] text-[var(--term-fg-muted)] hover:border-[var(--term-border-strong)] hover:text-[var(--term-fg-bright)] whitespace-nowrap cursor-pointer"
              >
                <Download className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>Download Sample CSV</span>
              </button>
            </div>
          </div>

          {uploadError && (
            <div
              role="alert"
              className="flex items-start gap-2 rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-300"
            >
              <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
              <span>{uploadError}</span>
            </div>
          )}

          {/* Parsed Dataset Telemetry */}
          {dataset?.valid && dataset.summary ? (
            <div className="space-y-2.5 border-t border-[var(--term-border)] pt-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2 text-xs min-w-0">
                  <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-emerald-400" aria-hidden="true" />
                  <span className="font-mono font-medium text-[var(--term-fg-bright)] truncate">
                    {dataset.summary.filename}
                  </span>
                  <span className="font-mono text-[11px] text-[var(--term-fg-muted)] whitespace-nowrap">
                    · {dataset.summary.format}
                    {datasetOrigin === 'SAMPLE'
                      ? ' · Sample Dataset'
                      : datasetOrigin === 'LIVE_FEED'
                      ? ' · Live Feed'
                      : ' · User Upload'}
                  </span>
                </div>
                <button
                  type="button"
                  onClick={handleClearDataset}
                  aria-label="Clear uploaded tick dataset"
                  className="inline-flex items-center gap-1 text-[11px] text-[var(--term-fg-muted)] hover:text-red-400 cursor-pointer"
                >
                  <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Clear</span>
                </button>
              </div>

              <div className="grid grid-cols-2 sm:grid-cols-3 gap-x-4 gap-y-2 font-mono text-[11px] tabular-nums">
                <div>
                  <div className="text-[10px] text-[var(--term-fg-muted)]">Parsed Ticks</div>
                  <div className="text-[var(--term-fg-bright)] font-semibold">
                    {dataset.summary.tickCount.toLocaleString()}
                  </div>
                </div>
                <div>
                  <div className="text-[10px] text-[var(--term-fg-muted)]">
                    Bars ({timeframe})
                  </div>
                  <div
                    className={`font-semibold ${
                      estimatedBarCount >= 35 ? 'text-emerald-400' : 'text-amber-300'
                    }`}
                  >
                    {estimatedBarCount.toLocaleString()} bars
                  </div>
                </div>
                <div>
                  <div className="text-[10px] text-[var(--term-fg-muted)]">Price Range</div>
                  <div className="text-[var(--term-fg-bright)]">
                    {dataset.summary.minPrice.toFixed(2)} – {dataset.summary.maxPrice.toFixed(2)}
                  </div>
                </div>
                <div>
                  <div className="text-[10px] text-[var(--term-fg-muted)]">Start (UTC)</div>
                  <div className="text-[var(--term-fg)]">
                    {formatUtcTimestamp(dataset.summary.startTime)}
                  </div>
                </div>
                <div>
                  <div className="text-[10px] text-[var(--term-fg-muted)]">End (UTC)</div>
                  <div className="text-[var(--term-fg)]">
                    {formatUtcTimestamp(dataset.summary.endTime)}
                  </div>
                </div>
                <div>
                  <div className="text-[10px] text-[var(--term-fg-muted)]">
                    {dataset.summary.avgSpreadBps !== null ? 'Avg Spread' : 'Tick Density'}
                  </div>
                  <div className="text-[var(--term-fg)]">
                    {dataset.summary.avgSpreadBps !== null
                      ? `${dataset.summary.avgSpreadBps.toFixed(2)} bps`
                      : `${dataset.summary.avgTicksPerMinute.toFixed(1)} /min`}
                  </div>
                </div>
              </div>

              {dataset.warnings.length > 0 && (
                <div className="text-[11px] text-amber-300 font-mono">
                  Note: {dataset.warnings.join(' · ')}
                </div>
              )}
            </div>
          ) : (
            <div className="text-xs text-[var(--term-fg-muted)] leading-relaxed pt-1">
              No tick file loaded yet. Upload a CSV/JSON tick export from your broker or exchange, extract ticks from the active {selectedSymbol} feed, or load the deterministic sample dataset to test immediately.
            </div>
          )}
        </div>

        {/* Column 2: YAML Strategy Selector & Execution Parameters */}
        <div className="lg:col-span-6 flex flex-col justify-between gap-3 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)]/70 p-4">
          <div className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="text-xs font-semibold text-[var(--term-fg-bright)]">
                02. YAML Strategy &amp; Simulation Parameters
              </h3>
              <div className="flex items-center gap-2">
                <input
                  ref={yamlInputRef}
                  type="file"
                  accept=".yaml,.yml,.txt"
                  aria-label="Upload YAML strategy file"
                  onChange={(e) => {
                    const file = e.target.files?.[0];
                    if (file) handleYamlFile(file);
                  }}
                  className="sr-only"
                />
                <button
                  type="button"
                  onClick={() => yamlInputRef.current?.click()}
                  className="inline-flex items-center gap-1 text-[11px] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
                >
                  <FileCode2 className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Import .yaml</span>
                </button>
                <span aria-hidden="true" className="text-[var(--term-border-strong)]">
                  |
                </span>
                <button
                  type="button"
                  onClick={() => setShowYamlSource((v) => !v)}
                  className="text-[11px] text-[var(--term-accent)] hover:underline cursor-pointer"
                >
                  {showYamlSource ? 'Hide YAML' : 'Inspect / Edit YAML'}
                </button>
              </div>
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-12 gap-2.5">
              <label className="sm:col-span-8 flex flex-col gap-1">
                <span className="text-[11px] text-[var(--term-fg-muted)]">
                  YAML Strategy Source
                </span>
                <select
                  aria-label="YAML Strategy Source"
                  value={selectedStrategyKey}
                  onChange={(e) => handleStrategySelectionChange(e.target.value)}
                  className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-2.5 py-2 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                >
                  {externalYamlDraft && (
                    <option value="external_draft">
                      Research Lab / Editor Draft (Active)
                    </option>
                  )}
                  {selectedStrategyKey === 'uploaded_yaml' && (
                    <option value="uploaded_yaml">Uploaded .yaml Strategy File</option>
                  )}
                  {customStrategies.length > 0 && (
                    <optgroup label={`Saved YAML Library (${customStrategies.length})`}>
                      {customStrategies.map((s) => (
                        <option key={s.id} value={`saved:${s.id}`}>
                          {s.name} ({s.createdBy === 'AI_DRAFT' ? 'Gemini' : 'Custom'})
                        </option>
                      ))}
                    </optgroup>
                  )}
                  <optgroup label="Built-in YAML Presets">
                    {BUILTIN_YAML_PRESETS.map((p) => (
                      <option key={p.id} value={`preset:${p.id}`}>
                        {p.label}
                      </option>
                    ))}
                  </optgroup>
                </select>
              </label>

              <label className="sm:col-span-4 flex flex-col gap-1">
                <span className="text-[11px] text-[var(--term-fg-muted)]">
                  Symbol Label
                </span>
                <input
                  type="text"
                  maxLength={24}
                  value={symbolLabel}
                  onChange={(e) => setSymbolLabel(e.target.value)}
                  className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-2.5 py-2 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                />
              </label>
            </div>

            {/* Live YAML Rule Summary */}
            <div className="rounded-md border border-[var(--term-border)] bg-[var(--term-surface)]/45 px-3 py-2 font-mono text-[11px]">
              {yamlValidation.valid && yamlValidation.strategy ? (
                <div className="space-y-1">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-emerald-400 font-semibold">
                      Valid · {yamlValidation.strategy.name}
                    </span>
                    <span className="text-[var(--term-fg-muted)]">
                      Risk {yamlValidation.strategy.riskPerTradePct}% · SL{' '}
                      {yamlValidation.strategy.stopLossAtrMult}x ATR
                      {yamlValidation.strategy.takeProfitRR
                        ? ` · TP ${yamlValidation.strategy.takeProfitRR}R`
                        : ''}
                    </span>
                  </div>
                  <div className="text-[var(--term-fg)] truncate">
                    Entry: {yamlValidation.strategy.entryConditions.join(' AND ')}
                  </div>
                  <div className="text-[var(--term-fg-muted)] truncate">
                    Exit: {yamlValidation.strategy.exitConditions.join(' OR ')}
                  </div>
                </div>
              ) : (
                <div className="text-red-300">
                  YAML Error: {yamlValidation.errors[0] ?? 'Invalid YAML syntax'}
                </div>
              )}
            </div>

            {/* Collapsible YAML Editor */}
            {showYamlSource && (
              <label className="block">
                <span className="sr-only">YAML Strategy Definition</span>
                <textarea
                  rows={8}
                  value={yamlText}
                  onChange={(e) => setYamlText(e.target.value)}
                  spellCheck={false}
                  className="w-full rounded-md border border-[var(--term-border-strong)] bg-[var(--term-bg)] p-2.5 font-mono text-[11px] leading-relaxed text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                />
              </label>
            )}

            {/* Bar Aggregation & Simulation Params */}
            <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
              <label className="flex flex-col gap-1">
                <span className="text-[11px] text-[var(--term-fg-muted)]">
                  Bar Interval
                </span>
                <select
                  aria-label="Tick Aggregation Bar Interval"
                  value={timeframe}
                  onChange={(e) => setTimeframe(e.target.value as Timeframe)}
                  className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-2.5 py-1.5 text-xs font-mono text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                >
                  {AGG_TIMEFRAMES.map((tf) => (
                    <option key={tf} value={tf}>
                      {tf} bars
                    </option>
                  ))}
                </select>
              </label>

              <label className="flex flex-col gap-1">
                <span className="text-[11px] text-[var(--term-fg-muted)]">
                  Capital ($)
                </span>
                <input
                  type="number"
                  min={1000}
                  max={100000000}
                  step={5000}
                  value={initialCapital}
                  onChange={(e) => setInitialCapital(Number(e.target.value) || 100_000)}
                  className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-2.5 py-1.5 text-xs font-mono tabular-nums text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                />
              </label>

              <label className="flex flex-col gap-1">
                <span className="text-[11px] text-[var(--term-fg-muted)]">
                  Fee (bps)
                </span>
                <input
                  type="number"
                  min={0}
                  max={100}
                  step={0.5}
                  value={feeBps}
                  onChange={(e) => setFeeBps(Math.max(0, Number(e.target.value) || 0))}
                  className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-2.5 py-1.5 text-xs font-mono tabular-nums text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                />
              </label>

              <label className="flex flex-col gap-1">
                <span className="text-[11px] text-[var(--term-fg-muted)]">
                  Slippage (bps)
                </span>
                <input
                  type="number"
                  min={0}
                  max={100}
                  step={0.5}
                  value={slippageBps}
                  onChange={(e) => setSlippageBps(Math.max(0, Number(e.target.value) || 0))}
                  className="rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-2.5 py-1.5 text-xs font-mono tabular-nums text-[var(--term-fg-bright)] focus:border-[var(--term-accent)] focus:outline-none"
                />
              </label>
            </div>
          </div>

          {/* Primary Action Bar */}
          <div className="pt-2 flex flex-wrap items-center justify-between gap-2 border-t border-[var(--term-border)]">
            <span className="font-mono text-[11px] text-[var(--term-fg-muted)]">
              {dataset?.valid
                ? `${dataset.ticks.length.toLocaleString()} ticks -> ${estimatedBarCount} (${timeframe}) bars`
                : 'Awaiting tick dataset'}
            </span>

            <div className="flex items-center gap-2">
              {report && (
                <button
                  type="button"
                  onClick={() => setReport(null)}
                  className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-3 py-2 text-xs text-[var(--term-fg)] hover:border-[var(--term-accent)] whitespace-nowrap cursor-pointer"
                >
                  <RotateCcw className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Reset</span>
                </button>
              )}
              <button
                type="button"
                disabled={!dataset?.valid || !yamlValidation.valid}
                onClick={handleRunBacktest}
                className="inline-flex items-center gap-2 rounded-md bg-[var(--term-accent)] px-4 py-2 text-xs font-semibold text-black hover:opacity-90 disabled:opacity-45 disabled:cursor-not-allowed whitespace-nowrap cursor-pointer"
              >
                <Play className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Run Tick Backtest</span>
              </button>
            </div>
          </div>
        </div>
      </div>

      {/* Run Errors */}
      {runErrors.length > 0 && (
        <div
          role="alert"
          className="mx-4 mb-4 flex items-start gap-2 rounded-md border border-red-500/40 bg-red-500/10 px-3 py-2.5 text-xs text-red-300"
        >
          <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
          <ul className="space-y-0.5">
            {runErrors.map((err, i) => (
              <li key={i}>{err}</li>
            ))}
          </ul>
        </div>
      )}

      {/* Results Output Area */}
      <AnimatePresence mode="wait">
        {report ? (
          <motion.div
            key={report.backtest.id}
            initial={{ opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: -6 }}
            transition={{ duration: 0.18, ease: [0.16, 1, 0.3, 1] }}
            className="border-t border-[var(--term-border)] p-4 space-y-4"
          >
            {/* Results Banner Metadata */}
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
              <div className="flex flex-wrap items-center gap-2">
                <span className="font-semibold text-[var(--term-fg-bright)]">
                  Backtest Report: {report.strategy.name}
                </span>
                <span aria-hidden="true" className="text-[var(--term-fg-muted)]">
                  ·
                </span>
                <span className="font-mono text-[11px] text-[var(--term-fg-muted)]">
                  {report.backtest.symbol} ({report.backtest.timeframe}) ·{' '}
                  {report.inputTickCount.toLocaleString()} ticks aggregated into{' '}
                  {report.aggregatedBarCount} bars · computed in {report.executionMs}ms
                </span>
              </div>

              {report.backtest.trades.length > 0 && (
                <button
                  type="button"
                  onClick={handleExportTradesCsv}
                  className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-3 py-1.5 text-[11px] font-medium text-[var(--term-fg)] hover:border-[var(--term-accent)] hover:text-[var(--term-fg-bright)] whitespace-nowrap cursor-pointer"
                >
                  <Download className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Export Trades CSV</span>
                </button>
              )}
            </div>

            {/* 8-Cell Institutional Performance Metrics Grid */}
            <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5 font-mono tabular-nums">
              <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3">
                <div className="text-[11px] text-[var(--term-fg-muted)]">Net PnL &amp; Return</div>
                <div
                  className={`mt-1 text-base font-semibold ${
                    report.backtest.metrics.netPnl >= 0 ? 'text-emerald-400' : 'text-red-400'
                  }`}
                >
                  {report.backtest.metrics.netPnl >= 0 ? '+' : ''}
                  {formatMoney(report.backtest.metrics.netPnl)}
                </div>
                <div className="mt-0.5 text-[11px] text-[var(--term-fg-muted)]">
                  {report.backtest.metrics.totalReturnPct >= 0 ? '+' : ''}
                  {report.backtest.metrics.totalReturnPct.toFixed(2)}% · Alpha{' '}
                  {report.backtest.metrics.excessReturnPct >= 0 ? '+' : ''}
                  {report.backtest.metrics.excessReturnPct.toFixed(2)}%
                </div>
              </div>

              <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3">
                <div className="text-[11px] text-[var(--term-fg-muted)]">Max Drawdown</div>
                <div className="mt-1 text-base font-semibold text-red-400">
                  -{report.backtest.metrics.maxDrawdownPct.toFixed(2)}%
                </div>
                <div className="mt-0.5 text-[11px] text-[var(--term-fg-muted)]">
                  Avg -{report.backtest.metrics.avgDrawdownPct.toFixed(2)}% · MC95 -
                  {report.monteCarlo.p95MaxDrawdownPct.toFixed(2)}%
                </div>
              </div>

              <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3">
                <div className="text-[11px] text-[var(--term-fg-muted)]">Sharpe / Sortino</div>
                <div className="mt-1 text-base font-semibold text-[var(--term-fg-bright)]">
                  {Math.max(-9.99, Math.min(9.99, report.backtest.metrics.sharpeRatio)).toFixed(2)}
                  <span className="text-xs font-normal text-[var(--term-fg-muted)]">
                    {' '}
                    / {Math.max(-9.99, Math.min(9.99, report.backtest.metrics.sortinoRatio)).toFixed(2)}
                  </span>
                </div>
                <div className="mt-0.5 text-[11px] text-[var(--term-fg-muted)]">
                  Calmar {Math.max(-9.99, Math.min(9.99, report.backtest.metrics.calmarRatio)).toFixed(2)} · Ulcer{' '}
                  {report.extendedMetrics.ulcerIndex.toFixed(2)}
                </div>
              </div>

              <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3">
                <div className="text-[11px] text-[var(--term-fg-muted)]">Win Rate</div>
                <div className="mt-1 text-base font-semibold text-[var(--term-fg-bright)]">
                  {report.backtest.metrics.winRatePct.toFixed(1)}%
                </div>
                <div className="mt-0.5 text-[11px] text-[var(--term-fg-muted)]">
                  {report.extendedMetrics.winningTrades}W / {report.extendedMetrics.losingTrades}L (
                  {report.backtest.metrics.totalTrades} trades)
                </div>
              </div>

              <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3">
                <div className="text-[11px] text-[var(--term-fg-muted)]">Profit Factor</div>
                <div className="mt-1 text-base font-semibold text-[var(--term-fg-bright)]">
                  {Math.min(9.99, report.backtest.metrics.profitFactor).toFixed(2)}x
                </div>
                <div className="mt-0.5 text-[11px] text-[var(--term-fg-muted)]">
                  Payoff {report.extendedMetrics.payoffRatio.toFixed(2)}x · Rec{' '}
                  {report.extendedMetrics.recoveryFactor.toFixed(2)}
                </div>
              </div>

              <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3">
                <div className="text-[11px] text-[var(--term-fg-muted)]">Expectancy / Trade</div>
                <div
                  className={`mt-1 text-base font-semibold ${
                    report.backtest.metrics.expectancy >= 0 ? 'text-emerald-400' : 'text-red-400'
                  }`}
                >
                  {report.backtest.metrics.expectancy >= 0 ? '+' : ''}
                  {formatMoney(report.backtest.metrics.expectancy)}
                </div>
                <div className="mt-0.5 text-[11px] text-[var(--term-fg-muted)]">
                  Avg Hold {report.extendedMetrics.avgTradeDurationMinutes.toFixed(0)}m
                </div>
              </div>

              <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3">
                <div className="text-[11px] text-[var(--term-fg-muted)]">Tail Risk (95% VaR)</div>
                <div className="mt-1 text-base font-semibold text-amber-300">
                  -{report.backtest.metrics.var95Pct.toFixed(2)}%
                </div>
                <div className="mt-0.5 text-[11px] text-[var(--term-fg-muted)]">
                  CVaR -{report.backtest.metrics.expectedShortfall95Pct.toFixed(2)}% · Exp{' '}
                  {report.backtest.metrics.exposurePct.toFixed(0)}%
                </div>
              </div>

              <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3">
                <div className="text-[11px] text-[var(--term-fg-muted)]">Execution Drag</div>
                <div className="mt-1 text-base font-semibold text-[var(--term-fg-bright)]">
                  {formatMoney(
                    report.extendedMetrics.totalFeesPaid + report.extendedMetrics.totalSlippagePaid
                  )}
                </div>
                <div className="mt-0.5 text-[11px] text-[var(--term-fg-muted)]">
                  Fees {formatMoney(report.extendedMetrics.totalFeesPaid)} · Slip{' '}
                  {formatMoney(report.extendedMetrics.totalSlippagePaid)}
                </div>
              </div>
            </div>

            {/* Interactive Equity & Underwater Drawdown Chart */}
            <BacktestDrawdownChart
              equityCurve={report.backtest.equityCurve}
              trades={report.backtest.trades}
              initialCapital={report.backtest.initialCapital}
              maxDrawdownPct={report.backtest.metrics.maxDrawdownPct}
              strategyName={report.strategy.name}
            />

            {/* Drawdown Episodes & Trade Execution Ledger */}
            <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] overflow-hidden">
              <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-4 py-2">
                <div
                  role="tablist"
                  aria-label="Backtest Ledger Views"
                  className="flex items-center gap-1"
                >
                  <button
                    type="button"
                    role="tab"
                    aria-selected={ledgerTab === 'EPISODES'}
                    onClick={() => setLedgerTab('EPISODES')}
                    className={`rounded-md px-3 py-1.5 text-xs font-medium whitespace-nowrap transition-colors cursor-pointer ${
                      ledgerTab === 'EPISODES'
                        ? 'bg-[var(--term-accent)] text-black font-semibold'
                        : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)]'
                    }`}
                  >
                    Worst Drawdown Episodes ({report.drawdownEpisodes.length})
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={ledgerTab === 'TRADES'}
                    onClick={() => setLedgerTab('TRADES')}
                    className={`rounded-md px-3 py-1.5 text-xs font-medium whitespace-nowrap transition-colors cursor-pointer ${
                      ledgerTab === 'TRADES'
                        ? 'bg-[var(--term-accent)] text-black font-semibold'
                        : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)]'
                    }`}
                  >
                    Trade Execution Ledger ({report.backtest.trades.length})
                  </button>
                </div>

                <span className="font-mono text-[11px] text-[var(--term-fg-muted)]">
                  Longest Underwater Streak: {report.extendedMetrics.longestDrawdownBars} bars
                </span>
              </div>

              {ledgerTab === 'EPISODES' ? (
                report.drawdownEpisodes.length === 0 ? (
                  <div className="p-4 text-xs text-[var(--term-fg-muted)]">
                    Zero underwater drawdown episodes recorded during this simulation window.
                  </div>
                ) : (
                  <div className="overflow-x-auto">
                    <table className="w-full text-left font-mono text-[11px] tabular-nums">
                      <thead>
                        <tr className="border-b border-[var(--term-border)] bg-[var(--term-surface)]/40 text-[var(--term-fg-muted)]">
                          <th className="px-3 py-2 font-medium">Rank</th>
                          <th className="px-3 py-2 font-medium">Peak (UTC)</th>
                          <th className="px-3 py-2 font-medium">Trough (UTC)</th>
                          <th className="px-3 py-2 font-medium">Recovery (UTC)</th>
                          <th className="px-3 py-2 font-medium text-right">Peak Equity</th>
                          <th className="px-3 py-2 font-medium text-right">Trough Equity</th>
                          <th className="px-3 py-2 font-medium text-right">Depth</th>
                          <th className="px-3 py-2 font-medium text-right">Duration</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-[var(--term-border)]">
                        {report.drawdownEpisodes.slice(0, 8).map((ep) => (
                          <tr
                            key={ep.rank}
                            className="hover:bg-[var(--term-surface)]/40 transition-colors"
                          >
                            <td className="px-3 py-2 text-[var(--term-fg-muted)]">#{ep.rank}</td>
                            <td className="px-3 py-2 text-[var(--term-fg)]">
                              {formatUtcTimestamp(ep.peakTime)}
                            </td>
                            <td className="px-3 py-2 text-[var(--term-fg)]">
                              {formatUtcTimestamp(ep.troughTime)}
                            </td>
                            <td className="px-3 py-2 text-[var(--term-fg)]">
                              {ep.recoveryTime ? (
                                formatUtcTimestamp(ep.recoveryTime)
                              ) : (
                                <span className="text-amber-300">Ongoing</span>
                              )}
                            </td>
                            <td className="px-3 py-2 text-right text-[var(--term-fg)]">
                              {formatMoney(ep.peakEquity)}
                            </td>
                            <td className="px-3 py-2 text-right text-[var(--term-fg)]">
                              {formatMoney(ep.troughEquity)}
                            </td>
                            <td className="px-3 py-2 text-right font-semibold text-red-400">
                              -{ep.depthPct.toFixed(2)}%
                            </td>
                            <td className="px-3 py-2 text-right text-[var(--term-fg-muted)]">
                              {ep.barsToRecovery !== null
                                ? `${ep.barsToRecovery} bars`
                                : `${ep.barsToTrough}+ bars`}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )
              ) : report.backtest.trades.length === 0 ? (
                <div className="p-4 text-xs text-[var(--term-fg-muted)]">
                  The selected YAML entry conditions did not trigger any trades on this tick range. Try switching presets or relaxing indicator thresholds.
                </div>
              ) : (
                <div className="overflow-x-auto max-h-72 overflow-y-auto">
                  <table className="w-full text-left font-mono text-[11px] tabular-nums">
                    <thead className="sticky top-0 bg-[var(--term-surface)]">
                      <tr className="border-b border-[var(--term-border)] text-[var(--term-fg-muted)]">
                        <th className="px-3 py-2 font-medium">ID</th>
                        <th className="px-3 py-2 font-medium">Entry (UTC)</th>
                        <th className="px-3 py-2 font-medium">Exit (UTC)</th>
                        <th className="px-3 py-2 font-medium text-right">Entry Px</th>
                        <th className="px-3 py-2 font-medium text-right">Exit Px</th>
                        <th className="px-3 py-2 font-medium text-right">Net PnL</th>
                        <th className="px-3 py-2 font-medium text-right">Return</th>
                        <th className="px-3 py-2 font-medium text-right">Exit Reason</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-[var(--term-border)]">
                      {report.backtest.trades.map((tr) => (
                        <tr
                          key={tr.id}
                          className="hover:bg-[var(--term-surface)]/40 transition-colors"
                        >
                          <td className="px-3 py-2 text-[var(--term-fg-muted)]">{tr.id}</td>
                          <td className="px-3 py-2 text-[var(--term-fg)]">
                            {formatUtcTimestamp(tr.entryTime)}
                          </td>
                          <td className="px-3 py-2 text-[var(--term-fg)]">
                            {formatUtcTimestamp(tr.exitTime)}
                          </td>
                          <td className="px-3 py-2 text-right text-[var(--term-fg)]">
                            {tr.entryPrice.toFixed(2)}
                          </td>
                          <td className="px-3 py-2 text-right text-[var(--term-fg)]">
                            {tr.exitPrice.toFixed(2)}
                          </td>
                          <td
                            className={`px-3 py-2 text-right font-semibold ${
                              tr.netPnl >= 0 ? 'text-emerald-400' : 'text-red-400'
                            }`}
                          >
                            {tr.netPnl >= 0 ? '+' : ''}
                            {formatMoney(tr.netPnl)}
                          </td>
                          <td
                            className={`px-3 py-2 text-right ${
                              tr.returnPct >= 0 ? 'text-emerald-400' : 'text-red-400'
                            }`}
                          >
                            {tr.returnPct >= 0 ? '+' : ''}
                            {tr.returnPct.toFixed(2)}%
                          </td>
                          <td className="px-3 py-2 text-right text-[var(--term-fg-muted)]">
                            {tr.exitReason}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </motion.div>
        ) : (
          <div className="border-t border-[var(--term-border)] bg-[var(--term-bg)]/40 px-4 py-6 text-center">
            <div className="text-xs font-medium text-[var(--term-fg)]">
              Performance Metrics &amp; Underwater Drawdown Chart Ready
            </div>
            <p className="mt-1 text-[11px] text-[var(--term-fg-muted)] max-w-xl mx-auto">
              Upload a historical tick file (or load the sample dataset above), pick any YAML-generated strategy, and click <strong className="text-[var(--term-fg-bright)]">Run Tick Backtest</strong> to compute Sharpe, Sortino, Profit Factor, Monte Carlo tail risk, and the interactive underwater drawdown curve.
            </p>
          </div>
        )}
      </AnimatePresence>
    </section>
  );
}
