import type {
  BacktestResult,
  Candle,
  MonteCarloResult,
  OptimizationResult,
  OptimizationTrial,
  ProviderId,
  StrategyId,
  Timeframe,
  WalkForwardResult,
  WalkForwardWindow,
} from '../types';
import { runHistoricalBacktest } from './backtest';

/**
 * Quantitative Research Laboratory:
 * - Multi-objective parameter grid optimization (penalizes drawdown & over-trading, never optimizes raw profit alone)
 * - Chronological Walk-Forward Out-of-Sample validation (rolling train/test windows with IS vs OOS efficiency ratio)
 * - Deterministic Seeded Block-Bootstrap Monte Carlo simulation (preserves serial return dependence)
 * - Self-contained HTML research report generator
 */

function scoreRobustness(res: BacktestResult): number {
  const sharpe = Math.max(-5, Math.min(5, res.metrics.sharpeRatio));
  const ddPenalty = res.metrics.maxDrawdownPct * 0.15;
  const turnoverPenalty = res.metrics.totalTrades > 40 ? (res.metrics.totalTrades - 40) * 0.03 : 0;
  const activityBonus = res.metrics.totalTrades >= 2 ? 0.25 : -0.5;
  return sharpe - ddPenalty - turnoverPenalty + activityBonus;
}

export function runParameterGridOptimization(params: {
  symbol: string;
  timeframe: Timeframe;
  strategyId: StrategyId;
  candles: Candle[];
  provider: ProviderId;
  initialCapital: number;
  feeBps: number;
  slippageBps: number;
}): OptimizationResult {
  const riskGrid = [0.5, 1.0, 1.5, 2.0];
  const atrStopGrid = [1.2, 1.8, 2.5, 3.2];
  const trials: OptimizationTrial[] = [];

  for (const riskPerTradePct of riskGrid) {
    for (const stopLossAtrMult of atrStopGrid) {
      const res = runHistoricalBacktest(
        {
          symbol: params.symbol,
          timeframe: params.timeframe,
          strategyId: params.strategyId,
          initialCapital: params.initialCapital,
          feeBps: params.feeBps,
          slippageBps: params.slippageBps,
          riskPerTradePct,
          stopLossAtrMult,
        },
        params.candles,
        params.provider
      );
      trials.push({
        params: { riskPerTradePct, stopLossAtrMult },
        totalReturnPct: res.metrics.totalReturnPct,
        sharpeRatio: res.metrics.sharpeRatio,
        maxDrawdownPct: res.metrics.maxDrawdownPct,
        totalTrades: res.metrics.totalTrades,
        robustScore: scoreRobustness(res),
      });
    }
  }

  trials.sort((a, b) => b.robustScore - a.robustScore);

  return {
    symbol: params.symbol,
    timeframe: params.timeframe,
    strategyId: params.strategyId,
    provider: params.provider,
    trials,
    bestTrial: trials[0] ?? null,
    objectiveNote:
      'Ranked by risk-adjusted Robust Score = clipped Sharpe - 0.15*MaxDD% - turnover penalty (never raw profit alone).',
    generatedAt: Date.now(),
  };
}

export function runWalkForwardValidation(params: {
  symbol: string;
  timeframe: Timeframe;
  strategyId: StrategyId;
  candles: Candle[];
  provider: ProviderId;
  initialCapital: number;
  feeBps: number;
  slippageBps: number;
}): WalkForwardResult {
  const n = params.candles.length;
  if (n < 110) {
    throw new Error(`Walk-forward validation requires at least 110 candles (got ${n}).`);
  }

  const numWindows = 3;
  const testSize = Math.max(36, Math.floor(n / (numWindows + 2)));
  const trainSize = Math.max(55, Math.floor(testSize * 1.6));

  const riskGrid = [0.5, 1.0, 1.5];
  const stopGrid = [1.5, 2.2, 3.0];

  const windows: WalkForwardWindow[] = [];
  let compoundedOos = 1;

  for (let w = 0; w < numWindows; w++) {
    const start = Math.min(n - (trainSize + testSize), w * Math.floor((n - trainSize - testSize) / Math.max(1, numWindows - 1)));
    const trainSlice = params.candles.slice(start, start + trainSize);
    const testSlice = params.candles.slice(start + trainSize, start + trainSize + testSize);
    if (trainSlice.length < 36 || testSlice.length < 35) continue;

    // Optimize strictly on in-sample train slice
    let bestScore = -Infinity;
    let bestParams = { riskPerTradePct: 1.0, stopLossAtrMult: 2.0 };
    let bestTrainRes: BacktestResult | null = null;

    for (const r of riskGrid) {
      for (const s of stopGrid) {
        const tr = runHistoricalBacktest(
          {
            symbol: params.symbol,
            timeframe: params.timeframe,
            strategyId: params.strategyId,
            initialCapital: params.initialCapital,
            feeBps: params.feeBps,
            slippageBps: params.slippageBps,
            riskPerTradePct: r,
            stopLossAtrMult: s,
          },
          trainSlice,
          params.provider
        );
        const sc = scoreRobustness(tr);
        if (sc > bestScore) {
          bestScore = sc;
          bestParams = { riskPerTradePct: r, stopLossAtrMult: s };
          bestTrainRes = tr;
        }
      }
    }

    // Evaluate frozen parameters on strictly unseen out-of-sample test slice
    const oosRes = runHistoricalBacktest(
      {
        symbol: params.symbol,
        timeframe: params.timeframe,
        strategyId: params.strategyId,
        initialCapital: params.initialCapital,
        feeBps: params.feeBps,
        slippageBps: params.slippageBps,
        riskPerTradePct: bestParams.riskPerTradePct,
        stopLossAtrMult: bestParams.stopLossAtrMult,
      },
      testSlice,
      params.provider
    );

    compoundedOos *= 1 + oosRes.metrics.totalReturnPct / 100;
    windows.push({
      windowIndex: w + 1,
      inSampleReturnPct: bestTrainRes?.metrics.totalReturnPct ?? 0,
      inSampleSharpe: bestTrainRes?.metrics.sharpeRatio ?? 0,
      outOfSampleReturnPct: oosRes.metrics.totalReturnPct,
      outOfSampleSharpe: oosRes.metrics.sharpeRatio,
      oosMaxDrawdownPct: oosRes.metrics.maxDrawdownPct,
      oosTrades: oosRes.metrics.totalTrades,
      selectedParams: bestParams,
    });
  }

  const avgInSampleSharpe =
    windows.reduce((s, w) => s + w.inSampleSharpe, 0) / Math.max(1, windows.length);
  const avgOutOfSampleSharpe =
    windows.reduce((s, w) => s + w.outOfSampleSharpe, 0) / Math.max(1, windows.length);
  const oosEfficiencyRatio =
    Math.abs(avgInSampleSharpe) > 0.05 ? avgOutOfSampleSharpe / Math.abs(avgInSampleSharpe) : 0;
  const combinedOosReturnPct = (compoundedOos - 1) * 100;

  const verdict: WalkForwardResult['verdict'] =
    avgOutOfSampleSharpe > 0.3 && oosEfficiencyRatio >= 0.5
      ? 'ROBUST'
      : avgOutOfSampleSharpe >= -0.2
      ? 'MODERATE'
      : 'OVERFIT_WARNING';

  return {
    symbol: params.symbol,
    timeframe: params.timeframe,
    strategyId: params.strategyId,
    windows,
    avgInSampleSharpe,
    avgOutOfSampleSharpe,
    oosEfficiencyRatio,
    combinedOosReturnPct,
    verdict,
    generatedAt: Date.now(),
  };
}

// Deterministic Mulberry32 PRNG so Monte Carlo bootstrap results are reproducible for identical backtests
function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

export function runBlockBootstrapMonteCarlo(
  backtest: BacktestResult,
  iterations = 400,
  blockSize = 5
): MonteCarloResult {
  const curve = backtest.equityCurve;
  const barReturns: number[] = [];
  for (let i = 1; i < curve.length; i++) {
    if (curve[i - 1].equity > 0) {
      barReturns.push((curve[i].equity - curve[i - 1].equity) / curve[i - 1].equity);
    }
  }

  const initial = backtest.initialCapital;
  if (barReturns.length < 10) {
    return {
      iterations,
      blockSize,
      initialCapital: initial,
      p05Equity: initial,
      p25Equity: initial,
      medianEquity: initial,
      p75Equity: initial,
      p95Equity: initial,
      p95MaxDrawdownPct: 0,
      probLossPct: 0,
      methodology: 'Insufficient bars for block-bootstrap resampling.',
    };
  }

  const rng = mulberry32(133742 + barReturns.length);
  const finalEquities: number[] = [];
  const maxDrawdowns: number[] = [];
  const effBlock = Math.max(2, Math.min(blockSize, Math.floor(barReturns.length / 4)));

  for (let iter = 0; iter < iterations; iter++) {
    let eq = initial;
    let peak = initial;
    let maxDd = 0;
    let count = 0;

    while (count < barReturns.length) {
      const start = Math.floor(rng() * (barReturns.length - effBlock + 1));
      for (let b = 0; b < effBlock && count < barReturns.length; b++, count++) {
        eq *= 1 + barReturns[start + b];
        if (eq > peak) peak = eq;
        const dd = peak > 0 ? ((peak - eq) / peak) * 100 : 0;
        if (dd > maxDd) maxDd = dd;
      }
    }
    finalEquities.push(eq);
    maxDrawdowns.push(maxDd);
  }

  finalEquities.sort((a, b) => a - b);
  maxDrawdowns.sort((a, b) => a - b);

  const pct = (arr: number[], q: number) => arr[Math.min(arr.length - 1, Math.floor(arr.length * q))];
  const lossCount = finalEquities.filter((e) => e < initial).length;

  return {
    iterations,
    blockSize: effBlock,
    initialCapital: initial,
    p05Equity: pct(finalEquities, 0.05),
    p25Equity: pct(finalEquities, 0.25),
    medianEquity: pct(finalEquities, 0.5),
    p75Equity: pct(finalEquities, 0.75),
    p95Equity: pct(finalEquities, 0.95),
    p95MaxDrawdownPct: pct(maxDrawdowns, 0.95),
    probLossPct: (lossCount / iterations) * 100,
    methodology: `Seeded circular block-bootstrap (${iterations} paths, block=${effBlock} bars) preserving return volatility clustering.`,
  };
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

export function buildBacktestHtmlReport(res: BacktestResult, mc?: MonteCarloResult | null): string {
  const m = res.metrics;
  const rows = res.trades
    .map(
      (t) =>
        `<tr><td>${escapeHtml(t.id)}</td><td>${new Date(t.entryTime).toISOString()}</td><td>${new Date(
          t.exitTime
        ).toISOString()}</td><td>${t.entryPrice.toFixed(4)}</td><td>${t.exitPrice.toFixed(4)}</td><td>${t.netPnl.toFixed(
          2
        )}</td><td>${escapeHtml(t.exitReason)}</td></tr>`
    )
    .join('');

  return `<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"/><title>QUANT//OS Backtest Report - ${escapeHtml(res.id)}</title>
<style>body{background:#0b0c0e;color:#f5b041;font-family:monospace;padding:24px;}table{border-collapse:collapse;width:100%;margin-top:16px;}th,td{border:1px solid #332712;padding:6px 8px;text-align:right;}th:first-child,td:first-child{text-align:left;}</style>
</head><body>
<h1>QUANT//OS HISTORICAL RESEARCH REPORT (${escapeHtml(res.id)})</h1>
<p>Strategy: <strong>${escapeHtml(res.strategyName)}</strong> | Symbol: <strong>${escapeHtml(
    res.symbol
  )}</strong> (${escapeHtml(res.timeframe)}) | Provider: ${escapeHtml(res.provider)} | Bars: ${res.candleCount}</p>
<ul>
  <li>Total Return: ${m.totalReturnPct.toFixed(2)}% (Buy &amp; Hold Benchmark: ${m.benchmarkBuyHoldPct.toFixed(2)}%)</li>
  <li>Sharpe: ${m.sharpeRatio.toFixed(2)} | Sortino: ${m.sortinoRatio.toFixed(2)} | Calmar: ${m.calmarRatio.toFixed(2)}</li>
  <li>Max Drawdown: -${m.maxDrawdownPct.toFixed(2)}% | Win Rate: ${m.winRatePct.toFixed(1)}% (${m.totalTrades} trades)</li>
  <li>VaR 95%: ${m.var95Pct.toFixed(2)}% | CVaR 95%: ${m.expectedShortfall95Pct.toFixed(2)}%</li>
  ${
    mc
      ? `<li>Monte Carlo (${mc.iterations}x block-bootstrap): P05=$${mc.p05Equity.toFixed(
          0
        )}, Median=$${mc.medianEquity.toFixed(0)}, P95=$${mc.p95Equity.toFixed(0)}, P95 MaxDD=-${mc.p95MaxDrawdownPct.toFixed(
          2
        )}%</li>`
      : ''
  }
</ul>
<p><em>${escapeHtml(res.assumptions.executionModel)} ${escapeHtml(res.assumptions.disclaimer)}</em></p>
<table><thead><tr><th>ID</th><th>ENTRY UTC</th><th>EXIT UTC</th><th>ENTRY PX</th><th>EXIT PX</th><th>NET PNL ($)</th><th>EXIT</th></tr></thead><tbody>${rows}</tbody></table>
</body></html>`;
}
