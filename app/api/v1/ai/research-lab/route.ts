import { NextRequest, NextResponse } from 'next/server';
import { runResearchLabYamlSynthesis } from '@/lib/gemini';
import { authorizeRequest } from '@/lib/engine/auth';
import { enforceAiRateLimit } from '@/lib/engine/api-guard';
import { findInstrument } from '@/lib/market/instruments';
import { fetchCandlesForSymbol } from '@/lib/market/providers';
import { computeIndicatorSnapshot } from '@/lib/quant/indicators';
import { runBlockBootstrapMonteCarlo } from '@/lib/quant/research';
import {
  buildResearchLabPrompt,
  normalizeResearchLabInput,
} from '@/lib/quant/research-lab';
import { sanitizeConditionList } from '@/lib/quant/strategy-architect';
import {
  backtestYamlStrategy,
  parseAndValidateYamlStrategy,
  serializeYamlStrategy,
  SUPPORTED_YAML_PREDICATES,
  type ParsedYamlStrategy,
} from '@/lib/quant/yaml-strategy';

export const dynamic = 'force-dynamic';

export async function POST(req: NextRequest) {
  const auth = authorizeRequest(req, 'TRADER');
  if (!auth.allowed) {
    return NextResponse.json({ error: auth.error }, { status: 403 });
  }
  const rateLimited = enforceAiRateLimit(req);
  if (rateLimited) return rateLimited;
  try {
    const rawBody = await req.json();
    const normalized = normalizeResearchLabInput(rawBody);
    if (!normalized.valid || !normalized.data) {
      return NextResponse.json(
        { error: normalized.errors.join(' | ') },
        { status: 400 }
      );
    }

    const input = normalized.data;
    const inst = findInstrument(input.symbol);
    if (!inst) {
      return NextResponse.json(
        { error: `Unsupported symbol: ${input.symbol}` },
        { status: 400 }
      );
    }

    // Fetch live historical candles for grounding + immediate causal verification backtest
    const series = await fetchCandlesForSymbol(inst.symbol, input.timeframe, 220);
    const hasCandles = series.candles.length >= 36;
    const ind = hasCandles ? computeIndicatorSnapshot(series.candles) : null;
    const lastBar = hasCandles ? series.candles[series.candles.length - 1] : null;

    const marketContext = {
      symbol: inst.symbol,
      assetClass: inst.assetClass,
      timeframe: input.timeframe,
      provider: series.provider,
      candleCount: series.candles.length,
      lastClose: lastBar?.close ?? null,
      regime: ind?.regime.classification ?? 'UNKNOWN',
      rsi14: ind?.latest.rsi14 ?? null,
      adx14: ind?.latest.adx14 ?? null,
      atr14: ind?.latest.atr14 ?? null,
      cmf20: ind?.latest.cmf20 ?? null,
      supertrendDir: ind?.latest.supertrendDir ?? null,
    };

    // Call Gemini server-side to synthesize structured strategy rules from the multi-step blueprint
    const synthesized = await runResearchLabYamlSynthesis({
      structuredBrief: buildResearchLabPrompt(input),
      fallbackName: input.strategyName,
      defaultStopAtr: input.stopLossAtrMult,
      defaultTakeProfitRR: input.takeProfitRR,
      defaultTrailingAtr: input.trailingStopAtrMult,
      defaultCooldownBars: input.cooldownBars,
      marketSnapshot: marketContext,
      allowedPredicates: SUPPORTED_YAML_PREDICATES,
    });

    // Strictly enforce QUANT//OS zero-eval allowlist & user-specified risk guardrails
    const fallbackEntry =
      input.style === 'MEAN_REVERSION'
        ? ['close < bb_lower', 'rsi_14 < 38']
        : input.style === 'VOLUME_FLOW'
        ? ['close > vwap', 'cmf_20 > 0']
        : ['ema_20 > ema_50', 'rsi_14 > 50'];
    const fallbackExit =
      input.style === 'MEAN_REVERSION' ? ['rsi_14 > 65'] : ['close < ema_20'];

    const entryConditions = sanitizeConditionList(synthesized.entryConditions, fallbackEntry, 4);
    const exitConditions = sanitizeConditionList(synthesized.exitConditions, fallbackExit, 3);

    const candidate: ParsedYamlStrategy = {
      name: synthesized.strategyName,
      description: synthesized.description,
      entryConditions,
      exitConditions,
      riskPerTradePct: input.riskPerTradePct,
      stopLossAtrMult: input.stopLossAtrMult,
      takeProfitRR: input.takeProfitRR,
      trailingStopAtrMult: input.trailingStopAtrMult,
      cooldownBars: input.cooldownBars,
      warnings: [],
    };

    const yamlSource = serializeYamlStrategy(candidate);
    const validated = parseAndValidateYamlStrategy(yamlSource);
    if (!validated.valid || !validated.strategy) {
      return NextResponse.json(
        { error: `Generated YAML failed validation: ${validated.errors.join(' | ')}` },
        { status: 422 }
      );
    }

    let backtest = null;
    let monteCarlo = null;
    if (hasCandles) {
      backtest = backtestYamlStrategy({
        strategy: validated.strategy,
        symbol: inst.symbol,
        timeframe: input.timeframe,
        candles: series.candles,
        provider: series.provider,
        initialCapital: 100_000,
        feeBps: 4,
        slippageBps: 3,
      });
      monteCarlo = runBlockBootstrapMonteCarlo(backtest, 300, 5);
    }

    return NextResponse.json({
      yamlSource,
      filename: `${validated.strategy.name}.yaml`,
      parsed: validated.strategy,
      designNotes: synthesized.designNotes,
      riskAudit: synthesized.riskAudit,
      backtest,
      monteCarlo,
      model: synthesized.model,
      marketContext,
      generatedAt: synthesized.generatedAt,
    });
  } catch (err) {
    let message = err instanceof Error ? err.message : 'Research Lab YAML synthesis failed';
    let isUnavailable =
      message.includes('GEMINI_API_KEY') ||
      message.includes('503') ||
      message.includes('UNAVAILABLE');
    try {
      const parsedErr = JSON.parse(message) as { error?: { message?: string; code?: number } };
      if (parsedErr?.error?.message) {
        message = parsedErr.error.message;
        if (parsedErr.error.code === 503 || parsedErr.error.code === 429) {
          isUnavailable = true;
        }
      }
    } catch {
      // preserve raw message
    }
    return NextResponse.json({ error: message }, { status: isUnavailable ? 503 : 500 });
  }
}
