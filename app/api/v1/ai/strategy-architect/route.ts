import { NextRequest, NextResponse } from 'next/server';
import { runAiStrategyArchitect } from '@/lib/gemini';
import { authorizeRequest } from '@/lib/engine/auth';
import { enforceAiRateLimit } from '@/lib/engine/api-guard';
import { findInstrument } from '@/lib/market/instruments';
import { fetchCandlesForSymbol } from '@/lib/market/providers';
import { computeIndicatorSnapshot } from '@/lib/quant/indicators';
import { runBlockBootstrapMonteCarlo } from '@/lib/quant/research';
import {
  runStrategyEnhancementPipeline,
  sanitizeConditionList,
  type OptimizationGoal,
} from '@/lib/quant/strategy-architect';
import {
  parseAndValidateYamlStrategy,
  serializeYamlStrategy,
  SUPPORTED_YAML_PREDICATES,
  type ParsedYamlStrategy,
} from '@/lib/quant/yaml-strategy';
import type { Timeframe } from '@/lib/types';

export const dynamic = 'force-dynamic';

const VALID_TIMEFRAMES = new Set<Timeframe>(['1m', '5m', '15m', '1h', '4h', '1d']);
const VALID_GOALS = new Set<OptimizationGoal>([
  'BALANCED',
  'MAX_PNL',
  'HIGH_WIN_RATE',
  'LOW_DRAWDOWN',
]);

function buildValidatedStrategy(
  name: string,
  description: string,
  spec: {
    entryConditions: string[];
    exitConditions: string[];
    stopLossAtrMult: number;
    takeProfitRR: number | null;
    trailingStopAtrMult: number | null;
    cooldownBars: number;
  },
  riskPerTradePct: number,
  fallbackEntry: string[],
  fallbackExit: string[]
): ParsedYamlStrategy {
  const entryConditions = sanitizeConditionList(spec.entryConditions, fallbackEntry, 4);
  const exitConditions = sanitizeConditionList(spec.exitConditions, fallbackExit, 3);
  const candidate: ParsedYamlStrategy = {
    name,
    description,
    entryConditions,
    exitConditions,
    riskPerTradePct,
    stopLossAtrMult: spec.stopLossAtrMult,
    takeProfitRR: spec.takeProfitRR,
    trailingStopAtrMult: spec.trailingStopAtrMult,
    cooldownBars: spec.cooldownBars,
    warnings: [],
  };
  const yaml = serializeYamlStrategy(candidate);
  const parsed = parseAndValidateYamlStrategy(yaml);
  if (!parsed.valid || !parsed.strategy) {
    throw new Error(`Strategy validation failed: ${parsed.errors.join(' | ')}`);
  }
  return parsed.strategy;
}

export async function POST(req: NextRequest) {
  const auth = authorizeRequest(req, 'TRADER');
  if (!auth.allowed) {
    return NextResponse.json({ error: auth.error }, { status: 403 });
  }
  const rateLimited = enforceAiRateLimit(req);
  if (rateLimited) return rateLimited;
  try {
    const body = (await req.json()) as Record<string, unknown>;
    const description = String(body.description ?? '').trim();
    if (description.length < 10) {
      return NextResponse.json(
        { error: 'Please describe your trading strategy (at least 10 characters).' },
        { status: 400 }
      );
    }
    if (description.length > 1500) {
      return NextResponse.json(
        { error: 'Strategy description must be 1,500 characters or fewer.' },
        { status: 400 }
      );
    }

    const rawSymbol = String(body.symbol ?? 'BTC/USD').trim().toUpperCase();
    const inst = findInstrument(rawSymbol);
    if (!inst) {
      return NextResponse.json({ error: `Unsupported symbol: ${rawSymbol}` }, { status: 400 });
    }

    const rawTf = String(body.timeframe ?? '15m') as Timeframe;
    const timeframe: Timeframe = VALID_TIMEFRAMES.has(rawTf) ? rawTf : '15m';

    const rawGoal = String(body.goal ?? 'BALANCED').toUpperCase() as OptimizationGoal;
    const goal: OptimizationGoal = VALID_GOALS.has(rawGoal) ? rawGoal : 'BALANCED';

    const rawRisk = Number(body.riskPerTradePct ?? 1.0);
    const riskPerTradePct = Number.isFinite(rawRisk)
      ? Number(Math.max(0.25, Math.min(2.5, rawRisk)).toFixed(2))
      : 1.0;

    // 1. Fetch genuine live historical candles for grounding + causal backtesting
    const series = await fetchCandlesForSymbol(inst.symbol, timeframe, 240);
    if (series.candles.length < 40) {
      return NextResponse.json(
        {
          error:
            series.error ??
            `Insufficient live market history for ${inst.symbol} (${series.candles.length} candles). Try BTC/USD, ETH/USD, or SOL/USD.`,
        },
        { status: 503 }
      );
    }

    const ind = computeIndicatorSnapshot(series.candles);
    const lastBar = series.candles[series.candles.length - 1];
    const atrPct =
      ind.latest.atr14 && lastBar.close > 0
        ? Number(((ind.latest.atr14 / lastBar.close) * 100).toFixed(3))
        : null;

    const marketContext = {
      symbol: inst.symbol,
      assetClass: inst.assetClass,
      timeframe,
      provider: series.provider,
      candleCount: series.candles.length,
      lastClose: lastBar.close,
      regime: ind.regime.classification,
      regimeConfidence: Number((ind.regime.confidence * 100).toFixed(1)),
      atr14: ind.latest.atr14,
      atrPct,
      rsi14: ind.latest.rsi14,
      adx14: ind.latest.adx14,
      cmf20: ind.latest.cmf20,
      supertrendDir: ind.latest.supertrendDir,
      ema20AboveEma50:
        ind.latest.ema20 !== null && ind.latest.ema50 !== null
          ? ind.latest.ema20 > ind.latest.ema50
          : null,
      closeAboveVwap:
        ind.latest.vwap !== null ? lastBar.close > ind.latest.vwap : null,
    };

    // 2. Ask Gemini Strategy Architect to compile user baseline + propose AI-enhanced architecture
    const ai = await runAiStrategyArchitect({
      description,
      symbol: inst.symbol,
      timeframe,
      goal,
      riskPerTradePct,
      marketSnapshot: marketContext,
      allowedPredicates: SUPPORTED_YAML_PREDICATES,
    });

    // 3. Strictly validate both AI proposals through our zero-eval allowlist YAML engine
    const baselineStrategy = buildValidatedStrategy(
      `${ai.strategyName}_base`,
      `User baseline: ${description.slice(0, 120)}`,
      ai.baseline,
      riskPerTradePct,
      ['ema_20 > ema_50', 'rsi_14 > 50'],
      ['ema_20 < ema_50']
    );

    const aiUpgradedStrategy = buildValidatedStrategy(
      `${ai.strategyName}_ai`,
      `AI-Enhanced: ${ai.summary.slice(0, 120)}`,
      ai.aiUpgraded,
      riskPerTradePct,
      ['supertrend_up', 'cmf_20 > 0'],
      ['supertrend_down']
    );

    // 4. Run deterministic quantitative tournament & OOS anti-overfit enhancement on live candles
    const report = runStrategyEnhancementPipeline({
      baseline: baselineStrategy,
      aiUpgraded: aiUpgradedStrategy,
      candles: series.candles,
      symbol: inst.symbol,
      timeframe,
      provider: series.provider,
      goal,
      initialCapital: 100_000,
      feeBps: 4,
      slippageBps: 3,
    });

    // 5. Run Block-Bootstrap Monte Carlo stress test on the winning strategy
    const monteCarlo = runBlockBootstrapMonteCarlo(report.winner.backtest, 300, 5);

    return NextResponse.json({
      ai,
      report,
      monteCarlo,
      marketContext,
    });
  } catch (err) {
    let message = err instanceof Error ? err.message : 'AI Strategy Architect failed';
    let isUnavailable = message.includes('GEMINI_API_KEY') || message.includes('503') || message.includes('UNAVAILABLE');
    try {
      const parsedErr = JSON.parse(message) as { error?: { message?: string; code?: number } };
      if (parsedErr?.error?.message) {
        message = parsedErr.error.message;
        if (parsedErr.error.code === 503 || parsedErr.error.code === 429) {
          isUnavailable = true;
        }
      }
    } catch {
      // keep raw message
    }
    return NextResponse.json({ error: message }, { status: isUnavailable ? 503 : 500 });
  }
}
