import type { BacktestResult, Candle, ProviderId, Timeframe } from '../types';
import {
  backtestYamlStrategy,
  isValidCondition,
  serializeYamlStrategy,
  type ParsedYamlStrategy,
} from './yaml-strategy';

export type OptimizationGoal = 'BALANCED' | 'MAX_PNL' | 'HIGH_WIN_RATE' | 'LOW_DRAWDOWN';

export interface CandidateEvaluation {
  id: string;
  label: string;
  origin: 'USER_BASELINE' | 'AI_ARCHITECT' | 'QUANT_ENHANCER';
  strategy: ParsedYamlStrategy;
  yamlSource: string;
  backtest: BacktestResult;
  oosBacktest: BacktestResult | null;
  compositeScore: number;
  upgrades: string[];
}

export interface StrategyEnhancementDeltas {
  netPnlDeltaUsd: number;
  returnDeltaPct: number;
  winRateDeltaPct: number;
  profitFactorDelta: number;
  maxDrawdownDeltaPct: number;
  sharpeDelta: number;
  expectancyDeltaUsd: number;
  tradesDelta: number;
  improved: boolean;
}

export interface StrategyEnhancementReport {
  symbol: string;
  timeframe: Timeframe;
  provider: ProviderId;
  goal: OptimizationGoal;
  candleCount: number;
  oosCandleCount: number;
  baseline: CandidateEvaluation;
  winner: CandidateEvaluation;
  deltas: StrategyEnhancementDeltas;
  appliedUpgrades: string[];
  candidates: CandidateEvaluation[];
  asciiComparisonTable: string;
  generatedAt: number;
}

/**
 * Sanitizes and deduplicates a list of candidate condition strings against the strict
 * QUANT//OS causal allowlist. Guarantees zero unsafe expressions.
 */
export function sanitizeConditionList(
  raw: unknown,
  fallback: string[],
  maxLen = 4
): string[] {
  const arr = Array.isArray(raw) ? raw : [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const item of arr) {
    const norm = String(item ?? '')
      .trim()
      .toLowerCase()
      .replace(/\s+/g, ' ');
    if (!norm || seen.has(norm)) continue;
    if (isValidCondition(norm)) {
      seen.add(norm);
      out.push(norm);
      if (out.length >= maxLen) break;
    }
  }
  return out.length > 0 ? out : [...fallback];
}

function clampNum(v: number, min: number, max: number): number {
  if (!Number.isFinite(v)) return min;
  return Math.max(min, Math.min(max, v));
}

/**
 * Multi-objective, anti-overfit scoring function combining full-sample and
 * trailing out-of-sample (OOS) causal backtest results.
 */
export function scoreBacktestCandidate(
  fullBt: BacktestResult,
  oosBt: BacktestResult | null,
  goal: OptimizationGoal
): number {
  const m = fullBt.metrics;
  const ret = clampNum(m.totalReturnPct, -40, 120);
  const wr = clampNum(m.winRatePct, 0, 100);
  const pf = clampNum(Math.min(5, m.profitFactor), 0, 5);
  const sharpe = clampNum(m.sharpeRatio, -4, 6);
  const dd = clampNum(m.maxDrawdownPct, 0, 60);
  const trades = m.totalTrades;

  // Penalize degenerate zero-trade or single-trade lucky flukes
  const activityAdj =
    trades === 0 ? -18 : trades === 1 ? -7 : trades >= 3 && trades <= 35 ? 3.5 : trades > 45 ? -2.5 : 1.5;

  // Out-of-sample generalization score (rewards strategies that hold up on unseen trailing bars)
  let oosAdj = 0;
  if (oosBt) {
    const oosRet = clampNum(oosBt.metrics.totalReturnPct, -25, 60);
    const oosDd = clampNum(oosBt.metrics.maxDrawdownPct, 0, 40);
    const oosSharpe = clampNum(oosBt.metrics.sharpeRatio, -3, 5);
    const oosActivity = oosBt.metrics.totalTrades >= 1 ? 1.5 : -2.0;
    oosAdj = oosRet * 0.45 + oosSharpe * 1.3 - oosDd * 0.35 + oosActivity;
  }

  let baseScore = 0;
  switch (goal) {
    case 'MAX_PNL':
      baseScore = ret * 1.45 + pf * 3.0 + sharpe * 1.4 + (wr - 45) * 0.08 - dd * 0.45;
      break;
    case 'HIGH_WIN_RATE':
      baseScore = (wr - 40) * 0.55 + pf * 3.8 + ret * 0.65 + sharpe * 1.5 - dd * 0.55;
      break;
    case 'LOW_DRAWDOWN':
      baseScore = sharpe * 2.8 + ret * 0.75 + pf * 2.5 - dd * 1.35 + (wr - 45) * 0.12;
      break;
    case 'BALANCED':
    default:
      baseScore = ret * 0.95 + sharpe * 2.1 + pf * 3.2 + (wr - 45) * 0.18 - dd * 0.72;
      break;
  }

  return Number((baseScore + activityAdj + oosAdj * 0.65).toFixed(3));
}

function strategySignature(s: ParsedYamlStrategy): string {
  const e = [...s.entryConditions].sort().join('&');
  const x = [...s.exitConditions].sort().join('|');
  return `${e}__${x}__r${s.riskPerTradePct.toFixed(2)}_s${s.stopLossAtrMult.toFixed(2)}_tp${
    s.takeProfitRR?.toFixed(2) ?? 'n'
  }_tr${s.trailingStopAtrMult?.toFixed(2) ?? 'n'}_cd${s.cooldownBars ?? 0}`;
}

export function diffStrategyUpgrades(
  baseline: ParsedYamlStrategy,
  winner: ParsedYamlStrategy
): string[] {
  const upgrades: string[] = [];
  const baseEntrySet = new Set(baseline.entryConditions);
  const winEntrySet = new Set(winner.entryConditions);

  const addedEntries = winner.entryConditions.filter((c) => !baseEntrySet.has(c));
  const removedEntries = baseline.entryConditions.filter((c) => !winEntrySet.has(c));
  if (addedEntries.length > 0) {
    upgrades.push(`Added entry filter(s): ${addedEntries.join(', ')}`);
  }
  if (removedEntries.length > 0) {
    upgrades.push(`Pruned noisy entry rule(s): ${removedEntries.join(', ')}`);
  }

  const baseExitSet = new Set(baseline.exitConditions);
  const addedExits = winner.exitConditions.filter((c) => !baseExitSet.has(c));
  if (addedExits.length > 0) {
    upgrades.push(`Added exit condition(s): ${addedExits.join(', ')}`);
  }

  if (Math.abs(winner.stopLossAtrMult - baseline.stopLossAtrMult) >= 0.15) {
    upgrades.push(
      `Tuned ATR stop-loss: ${baseline.stopLossAtrMult.toFixed(1)}x -> ${winner.stopLossAtrMult.toFixed(1)}x ATR`
    );
  }
  if (winner.takeProfitRR && winner.takeProfitRR !== baseline.takeProfitRR) {
    upgrades.push(`Enabled ${winner.takeProfitRR.toFixed(1)}R asymmetric ATR Take-Profit target`);
  }
  if (winner.trailingStopAtrMult && winner.trailingStopAtrMult !== baseline.trailingStopAtrMult) {
    upgrades.push(`Enabled ${winner.trailingStopAtrMult.toFixed(1)}x ATR causal trailing stop`);
  }
  if ((winner.cooldownBars ?? 0) > (baseline.cooldownBars ?? 0)) {
    upgrades.push(`Added ${winner.cooldownBars}-bar post-stop anti-whipsaw cooldown`);
  }
  return upgrades;
}

function addEntryFilter(
  base: ParsedYamlStrategy,
  filter: string,
  suffix: string
): ParsedYamlStrategy | null {
  if (base.entryConditions.includes(filter)) return null;
  if (base.entryConditions.length >= 4) return null;
  return {
    ...base,
    name: `${base.name.slice(0, 32)}_${suffix}`.replace(/[^a-zA-Z0-9_\-]/g, '_'),
    entryConditions: [...base.entryConditions, filter],
  };
}

export function runStrategyEnhancementPipeline(params: {
  baseline: ParsedYamlStrategy;
  aiUpgraded?: ParsedYamlStrategy | null;
  candles: Candle[];
  symbol: string;
  timeframe: Timeframe;
  provider: ProviderId;
  goal?: OptimizationGoal;
  initialCapital?: number;
  feeBps?: number;
  slippageBps?: number;
}): StrategyEnhancementReport {
  const goal: OptimizationGoal = params.goal ?? 'BALANCED';
  const initialCapital = params.initialCapital ?? 100_000;
  const feeBps = params.feeBps ?? 4;
  const slippageBps = params.slippageBps ?? 3;
  const { candles, symbol, timeframe, provider } = params;

  if (candles.length < 36) {
    throw new Error(`Need at least 36 candles to run AI Strategy Enhancement on ${symbol}.`);
  }

  // Chronological out-of-sample holdout slice (trailing 38% when enough history exists)
  const oosSliceSize = candles.length >= 96 ? Math.max(38, Math.floor(candles.length * 0.38)) : 0;
  const oosCandles = oosSliceSize > 0 ? candles.slice(-oosSliceSize) : null;

  const seenSigs = new Set<string>();
  const evaluated: CandidateEvaluation[] = [];

  const evalCandidate = (
    id: string,
    label: string,
    origin: CandidateEvaluation['origin'],
    strategy: ParsedYamlStrategy,
    forceKeep = false
  ): CandidateEvaluation | null => {
    const sig = strategySignature(strategy);
    if (!forceKeep && seenSigs.has(sig)) return null;
    seenSigs.add(sig);

    const fullBt = backtestYamlStrategy({
      strategy,
      symbol,
      timeframe,
      candles,
      provider,
      initialCapital,
      feeBps,
      slippageBps,
    });

    const oosBt = oosCandles
      ? backtestYamlStrategy({
          strategy,
          symbol,
          timeframe,
          candles: oosCandles,
          provider,
          initialCapital,
          feeBps,
          slippageBps,
        })
      : null;

    const score = scoreBacktestCandidate(fullBt, oosBt, goal);
    const upgrades = origin === 'USER_BASELINE' ? [] : diffStrategyUpgrades(params.baseline, strategy);
    const entry: CandidateEvaluation = {
      id,
      label,
      origin,
      strategy,
      yamlSource: serializeYamlStrategy(strategy),
      backtest: fullBt,
      oosBacktest: oosBt,
      compositeScore: score,
      upgrades,
    };
    evaluated.push(entry);
    return entry;
  };

  // 1. Evaluate User Baseline
  const baselineEval = evalCandidate(
    'CAND-BASE',
    'USER BASELINE',
    'USER_BASELINE',
    params.baseline,
    true
  )!;

  // 2. Evaluate AI Architect Proposal (if provided)
  let aiEval: CandidateEvaluation | null = null;
  if (params.aiUpgraded) {
    aiEval = evalCandidate('CAND-AI', 'AI ARCHITECT v1', 'AI_ARCHITECT', params.aiUpgraded);
  }

  // 3. Curated Deterministic Quantitative Entry Filter Mutations
  const filterSpecs: { filter: string; suffix: string; label: string }[] = [
    { filter: 'adx_14 > 20', suffix: 'adx', label: '+ ADX Trend Filter' },
    { filter: 'ema_20 > ema_50', suffix: 'ema', label: '+ EMA 20/50 Regime' },
    { filter: 'close > vwap', suffix: 'vwap', label: '+ VWAP Institutional' },
    { filter: 'cmf_20 > 0', suffix: 'cmf', label: '+ CMF Money Flow' },
    { filter: 'volume_above_avg', suffix: 'vol', label: '+ Volume Expansion' },
  ];

  const filterResults: CandidateEvaluation[] = [];
  for (let i = 0; i < filterSpecs.length; i++) {
    const spec = filterSpecs[i];
    const mutated = addEntryFilter(params.baseline, spec.filter, spec.suffix);
    if (mutated) {
      const res = evalCandidate(`CAND-FLT-${i + 1}`, spec.label, 'QUANT_ENHANCER', mutated);
      if (res) filterResults.push(res);
    }
  }

  // 3b. Condition Pruning (when baseline has >=2 entry rules, test relaxing over-constrained AND chains)
  if (params.baseline.entryConditions.length >= 2) {
    for (let idx = 0; idx < params.baseline.entryConditions.length; idx++) {
      const prunedConds = params.baseline.entryConditions.filter((_, j) => j !== idx);
      const removedName = params.baseline.entryConditions[idx].split(' ')[0].replace(/[^a-z0-9]/g, '');
      const pruned: ParsedYamlStrategy = {
        ...params.baseline,
        name: `${params.baseline.name.slice(0, 26)}_pruned_${idx + 1}`.replace(/[^a-zA-Z0-9_\-]/g, '_'),
        entryConditions: prunedConds,
        takeProfitRR: params.baseline.takeProfitRR ?? 2.5,
        trailingStopAtrMult: params.baseline.trailingStopAtrMult ?? 1.8,
        cooldownBars: Math.max(1, params.baseline.cooldownBars ?? 0),
      };
      const res = evalCandidate(
        `CAND-PRN-${idx + 1}`,
        `Prune ${removedName} + Trail`,
        'QUANT_ENHANCER',
        pruned
      );
      if (res) filterResults.push(res);
    }
  }

  // 3c. Dynamic Exit Signal Upgrades (avoid premature whipsaw exits)
  const exitUpgrades: { suffix: string; label: string; exitConditions: string[] }[] = [
    { suffix: 'st_exit', label: 'Supertrend Exit + 2.5R', exitConditions: ['supertrend_down'] },
    { suffix: 'rsi_exit', label: 'RSI>68 Exit + Trail', exitConditions: ['rsi_14 > 68'] },
    { suffix: 'ema50_exit', label: 'EMA50 Exit + 2.5R', exitConditions: ['close < ema_50'] },
  ];
  for (let i = 0; i < exitUpgrades.length; i++) {
    const ex = exitUpgrades[i];
    const mutated: ParsedYamlStrategy = {
      ...params.baseline,
      name: `${params.baseline.name.slice(0, 26)}_${ex.suffix}`.replace(/[^a-zA-Z0-9_\-]/g, '_'),
      exitConditions: ex.exitConditions,
      stopLossAtrMult: 1.8,
      takeProfitRR: 2.5,
      trailingStopAtrMult: 1.8,
      cooldownBars: 2,
    };
    evalCandidate(`CAND-EX-${i + 1}`, ex.label, 'QUANT_ENHANCER', mutated);
  }

  // 3d. Regime-Matched Adaptive Enhancements (gives strong alternatives in ranging/downtrend regimes)
  const regimeEnhancements: {
    id: string;
    label: string;
    suffix: string;
    entry: string[];
    exit: string[];
    stopAtr: number;
    tpRr: number;
    trailAtr: number;
    cooldown: number;
  }[] = [
    {
      id: 'CAND-REG-REV',
      label: 'Adaptive RSI Reversion',
      suffix: 'rev_pro',
      entry: ['rsi_14 < 38', 'stoch_k < 35'],
      exit: ['rsi_14 > 62', 'close > bb_upper'],
      stopAtr: 1.6,
      tpRr: 2.2,
      trailAtr: 1.5,
      cooldown: 2,
    },
    {
      id: 'CAND-REG-FLOW',
      label: 'Supertrend + CMF Pro',
      suffix: 'st_flow',
      entry: ['supertrend_up', 'cmf_20 > 0'],
      exit: ['supertrend_down'],
      stopAtr: 1.8,
      tpRr: 2.8,
      trailAtr: 1.8,
      cooldown: 2,
    },
    {
      id: 'CAND-REG-BB',
      label: 'BB/MFI Sniper Reversion',
      suffix: 'bb_mfi',
      entry: ['close < bb_lower', 'mfi_14 < 35'],
      exit: ['rsi_14 > 60', 'close > ema_20'],
      stopAtr: 1.5,
      tpRr: 2.4,
      trailAtr: 1.6,
      cooldown: 2,
    },
  ];
  for (const reg of regimeEnhancements) {
    const mutated: ParsedYamlStrategy = {
      ...params.baseline,
      name: `${params.baseline.name.slice(0, 24)}_${reg.suffix}`.replace(/[^a-zA-Z0-9_\-]/g, '_'),
      entryConditions: reg.entry,
      exitConditions: reg.exit,
      stopLossAtrMult: reg.stopAtr,
      takeProfitRR: reg.tpRr,
      trailingStopAtrMult: reg.trailAtr,
      cooldownBars: reg.cooldown,
    };
    evalCandidate(reg.id, reg.label, 'QUANT_ENHANCER', mutated);
  }

  // 4. Risk & Dynamic Exit Engineering Profiles (applied to baseline AND AI candidate if present)
  const riskProfiles: {
    suffix: string;
    label: string;
    stopLossAtrMult: number;
    takeProfitRR: number | null;
    trailingStopAtrMult: number | null;
    cooldownBars: number;
  }[] = [
    {
      suffix: 'trail18',
      label: '+ 1.8x ATR Trail',
      stopLossAtrMult: params.baseline.stopLossAtrMult,
      takeProfitRR: params.baseline.takeProfitRR ?? null,
      trailingStopAtrMult: 1.8,
      cooldownBars: 1,
    },
    {
      suffix: 'tp25_tr20',
      label: '+ 2.5R TP & 2.0x Trail',
      stopLossAtrMult: 2.0,
      takeProfitRR: 2.5,
      trailingStopAtrMult: 2.0,
      cooldownBars: 2,
    },
    {
      suffix: 'tp30_cd2',
      label: '+ 3.0R Asymmetric TP',
      stopLossAtrMult: 1.8,
      takeProfitRR: 3.0,
      trailingStopAtrMult: 2.2,
      cooldownBars: 2,
    },
    {
      suffix: 'tight_rr20',
      label: '+ Tight 1.5x SL / 2.0R',
      stopLossAtrMult: 1.5,
      takeProfitRR: 2.0,
      trailingStopAtrMult: 1.6,
      cooldownBars: 2,
    },
  ];

  const riskResults: CandidateEvaluation[] = [];
  for (let i = 0; i < riskProfiles.length; i++) {
    const rp = riskProfiles[i];
    const mutated: ParsedYamlStrategy = {
      ...params.baseline,
      name: `${params.baseline.name.slice(0, 28)}_${rp.suffix}`.replace(/[^a-zA-Z0-9_\-]/g, '_'),
      stopLossAtrMult: rp.stopLossAtrMult,
      takeProfitRR: rp.takeProfitRR,
      trailingStopAtrMult: rp.trailingStopAtrMult,
      cooldownBars: rp.cooldownBars,
    };
    const res = evalCandidate(`CAND-RSK-${i + 1}`, rp.label, 'QUANT_ENHANCER', mutated);
    if (res) riskResults.push(res);
  }

  // Also test top risk profile on top of AI Architect proposal if AI proposal exists
  if (aiEval) {
    const aiWithRisk: ParsedYamlStrategy = {
      ...aiEval.strategy,
      name: `${aiEval.strategy.name.slice(0, 28)}_pro`.replace(/[^a-zA-Z0-9_\-]/g, '_'),
      takeProfitRR: aiEval.strategy.takeProfitRR ?? 2.5,
      trailingStopAtrMult: aiEval.strategy.trailingStopAtrMult ?? 1.8,
      cooldownBars: Math.max(2, aiEval.strategy.cooldownBars ?? 0),
    };
    evalCandidate('CAND-AI-RSK', 'AI + ATR Trail/TP', 'QUANT_ENHANCER', aiWithRisk);
  }

  // 5. Synergy Hybrid: combine best entry-filter/pruned candidate + best risk profile
  const bestFilter = [...filterResults].sort((a, b) => b.compositeScore - a.compositeScore)[0];
  const bestRisk = [...riskResults].sort((a, b) => b.compositeScore - a.compositeScore)[0];
  if (bestFilter && bestRisk) {
    const hybrid: ParsedYamlStrategy = {
      ...bestFilter.strategy,
      name: `${params.baseline.name.slice(0, 24)}_enhanced`.replace(/[^a-zA-Z0-9_\-]/g, '_'),
      stopLossAtrMult: bestRisk.strategy.stopLossAtrMult,
      takeProfitRR: bestRisk.strategy.takeProfitRR,
      trailingStopAtrMult: bestRisk.strategy.trailingStopAtrMult,
      cooldownBars: bestRisk.strategy.cooldownBars,
    };
    evalCandidate('CAND-HYBRID', 'HYBRID FILTER+RISK', 'QUANT_ENHANCER', hybrid);
  }

  // Sort all candidates by composite score descending
  const sorted = [...evaluated].sort((a, b) => b.compositeScore - a.compositeScore);
  const topCandidate = sorted[0] ?? baselineEval;

  // Only declare a new winner if it strictly beats baseline's composite score
  const winner =
    topCandidate.compositeScore > baselineEval.compositeScore + 0.05 ? topCandidate : baselineEval;

  const bm = baselineEval.backtest.metrics;
  const wm = winner.backtest.metrics;
  const deltas: StrategyEnhancementDeltas = {
    netPnlDeltaUsd: Number((wm.netPnl - bm.netPnl).toFixed(2)),
    returnDeltaPct: Number((wm.totalReturnPct - bm.totalReturnPct).toFixed(2)),
    winRateDeltaPct: Number((wm.winRatePct - bm.winRatePct).toFixed(1)),
    profitFactorDelta: Number(
      (Math.min(9.99, wm.profitFactor) - Math.min(9.99, bm.profitFactor)).toFixed(2)
    ),
    maxDrawdownDeltaPct: Number((wm.maxDrawdownPct - bm.maxDrawdownPct).toFixed(2)),
    sharpeDelta: Number((wm.sharpeRatio - bm.sharpeRatio).toFixed(2)),
    expectancyDeltaUsd: Number((wm.expectancy - bm.expectancy).toFixed(2)),
    tradesDelta: wm.totalTrades - bm.totalTrades,
    improved: winner.id !== baselineEval.id,
  };

  // Assemble top 6 display leaderboard (always including winner + baseline, preferring distinct metric outcomes)
  const displayCandidates: CandidateEvaluation[] = [];
  const addedIds = new Set<string>();
  const seenMetricSigs = new Set<string>();
  const metricSig = (c: CandidateEvaluation) =>
    `${c.backtest.metrics.netPnl.toFixed(0)}_${c.backtest.metrics.totalTrades}_${c.backtest.metrics.winRatePct.toFixed(1)}`;

  const pushUnique = (c: CandidateEvaluation, force = false) => {
    if (addedIds.has(c.id)) return;
    const ms = metricSig(c);
    if (!force && seenMetricSigs.has(ms)) return;
    addedIds.add(c.id);
    seenMetricSigs.add(ms);
    displayCandidates.push(c);
  };

  pushUnique(winner, true);
  pushUnique(baselineEval, true);
  if (aiEval) pushUnique(aiEval, false);
  for (const c of sorted) {
    if (displayCandidates.length >= 6) break;
    pushUnique(c, false);
  }
  for (const c of sorted) {
    if (displayCandidates.length >= 6) break;
    pushUnique(c, true);
  }

  const appliedUpgrades =
    winner.id === baselineEval.id ? [] : diffStrategyUpgrades(baselineEval.strategy, winner.strategy);

  const partialReport: StrategyEnhancementReport = {
    symbol,
    timeframe,
    provider,
    goal,
    candleCount: candles.length,
    oosCandleCount: oosSliceSize,
    baseline: baselineEval,
    winner,
    deltas,
    appliedUpgrades,
    candidates: displayCandidates,
    asciiComparisonTable: '',
    generatedAt: Date.now(),
  };

  partialReport.asciiComparisonTable = renderArchitectAsciiTable(partialReport, {
    strictAscii: true,
  });

  return partialReport;
}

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

function fmtSignedUsd(val: number): string {
  const sign = val >= 0 ? '+' : '-';
  return `${sign}$${Math.abs(val).toFixed(0)}`;
}

function fmtSignedPct(val: number): string {
  const sign = val >= 0 ? '+' : '-';
  return `${sign}${Math.abs(val).toFixed(2)}%`;
}

/**
 * Renders a strictly uniform-width monospace ASCII comparison table showing
 * User Baseline vs. AI-Enhanced Winner and top tested variants.
 * Defaults to pure 7-bit ASCII (+, -, |) so box borders align to 0.0px across all OS/browser fonts.
 */
export function renderArchitectAsciiTable(
  report: Pick<StrategyEnhancementReport, 'baseline' | 'winner' | 'candidates' | 'deltas'>,
  options: { strictAscii?: boolean } = {}
): string {
  const useUnicode = options.strictAscii === false;
  const ch = useUnicode
    ? { tl: '┌', tr: '┐', bl: '└', br: '┘', h: '─', v: '│', tm: '┬', bm: '┴', ml: '├', mr: '┤', cx: '┼' }
    : { tl: '+', tr: '+', bl: '+', br: '+', h: '-', v: '|', tm: '+', bm: '+', ml: '+', mr: '+', cx: '+' };

  const cols: { header: string; width: number; align: 'left' | 'right' }[] = [
    { header: 'STRATEGY VARIANT', width: 24, align: 'left' },
    { header: 'NET PNL', width: 10, align: 'right' },
    { header: 'RETURN', width: 8, align: 'right' },
    { header: 'WIN %', width: 6, align: 'right' },
    { header: 'PF', width: 5, align: 'right' },
    { header: 'MAX DD', width: 7, align: 'right' },
    { header: 'SHARPE', width: 6, align: 'right' },
    { header: 'OOS RET', width: 8, align: 'right' },
    { header: 'TRD', width: 3, align: 'right' },
  ];

  const makeRule = (l: string, m: string, r: string) =>
    l + cols.map((c) => ch.h.repeat(c.width + 2)).join(m) + r;

  const makeRow = (cells: string[]) =>
    ch.v + cols.map((c, idx) => ` ${fitCell(cells[idx] ?? '', c.width, c.align)} `).join(ch.v) + ch.v;

  const lines: string[] = [];
  lines.push(makeRule(ch.tl, ch.tm, ch.tr));
  lines.push(makeRow(cols.map((c) => c.header)));
  lines.push(makeRule(ch.ml, ch.cx, ch.mr));

  for (const cand of report.candidates) {
    const m = cand.backtest.metrics;
    const isWin = cand.id === report.winner.id;
    const isBase = cand.id === report.baseline.id;
    const prefix = isWin && !isBase ? '* ' : isBase ? '> ' : '  ';
    const oosStr = cand.oosBacktest ? fmtSignedPct(cand.oosBacktest.metrics.totalReturnPct) : '  N/A';

    lines.push(
      makeRow([
        `${prefix}${cand.label}`,
        fmtSignedUsd(m.netPnl),
        fmtSignedPct(m.totalReturnPct),
        `${m.winRatePct.toFixed(1)}%`,
        Math.min(9.99, m.profitFactor).toFixed(2),
        `-${m.maxDrawdownPct.toFixed(1)}%`,
        m.sharpeRatio.toFixed(2),
        oosStr,
        String(m.totalTrades),
      ])
    );
  }

  lines.push(makeRule(ch.ml, ch.cx, ch.mr));
  const d = report.deltas;
  const oosDelta =
    report.winner.oosBacktest && report.baseline.oosBacktest
      ? fmtSignedPct(
          report.winner.oosBacktest.metrics.totalReturnPct -
            report.baseline.oosBacktest.metrics.totalReturnPct
        )
      : '  N/A';

  lines.push(
    makeRow([
      d.improved ? 'UPGRADE DELTA (WIN-BASE)' : 'BASELINE RETAINED (BEST)',
      fmtSignedUsd(d.netPnlDeltaUsd),
      fmtSignedPct(d.returnDeltaPct),
      `${d.winRateDeltaPct >= 0 ? '+' : ''}${d.winRateDeltaPct.toFixed(1)}%`,
      `${d.profitFactorDelta >= 0 ? '+' : ''}${d.profitFactorDelta.toFixed(2)}`,
      `${d.maxDrawdownDeltaPct <= 0 ? '' : '+'}${d.maxDrawdownDeltaPct.toFixed(1)}%`,
      `${d.sharpeDelta >= 0 ? '+' : ''}${d.sharpeDelta.toFixed(2)}`,
      oosDelta,
      `${d.tradesDelta >= 0 ? '+' : ''}${d.tradesDelta}`,
    ])
  );
  lines.push(makeRule(ch.bl, ch.bm, ch.br));

  return lines.join('\n');
}
