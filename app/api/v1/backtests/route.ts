import { NextRequest, NextResponse } from 'next/server';
import { fetchCandlesForSymbol } from '@/lib/market/providers';
import { findInstrument } from '@/lib/market/instruments';
import { runHistoricalBacktest } from '@/lib/quant/backtest';
import { calcLogReturns, calcPearsonCorrelation } from '@/lib/quant/indicators';
import { STRATEGY_REGISTRY } from '@/lib/quant/strategies';
import {
  runBlockBootstrapMonteCarlo,
  runParameterGridOptimization,
  runWalkForwardValidation,
} from '@/lib/quant/research';
import { backtestYamlStrategy, parseAndValidateYamlStrategy } from '@/lib/quant/yaml-strategy';
import { authorizeRequest } from '@/lib/engine/auth';
import type { StrategyId, Timeframe } from '@/lib/types';

export const dynamic = 'force-dynamic';

const VALID_TFS: Timeframe[] = ['1m', '5m', '15m', '1h', '4h', '1d'];
const VALID_STRATEGIES = new Set<StrategyId>(STRATEGY_REGISTRY.map((s) => s.id));

export async function GET(req: NextRequest) {
  const auth = authorizeRequest(req, 'VIEWER');
  if (!auth.allowed) {
    return NextResponse.json({ error: auth.error }, { status: 403 });
  }
  const corr = req.nextUrl.searchParams.get('correlation');
  if (corr === '1') {
    try {
      const symbols = ['BTC/USD', 'ETH/USD', 'SOL/USD', 'EUR/USD', 'XAU/USD', 'SPY'];
      const fetched = await Promise.all(
        symbols.map(async (sym) => {
          const res = await fetchCandlesForSymbol(sym, '1h', 80);
          return {
            sym,
            provider: res.provider,
            returns: calcLogReturns(res.candles.map((c) => c.close)),
          };
        })
      );
      const matrix: Record<string, Record<string, number | null>> = {};
      for (const a of fetched) {
        matrix[a.sym] = {};
        for (const b of fetched) {
          matrix[a.sym][b.sym] =
            a.sym === b.sym ? 1 : calcPearsonCorrelation(a.returns, b.returns);
        }
      }
      return NextResponse.json({
        symbols,
        timeframe: '1h',
        matrix,
        disclaimer: 'Pearson return correlation on genuine 1h closes. Correlation does not imply causation.',
        generatedAt: Date.now(),
      });
    } catch (err) {
      return NextResponse.json(
        { error: err instanceof Error ? err.message : 'Correlation calculation failed' },
        { status: 500 }
      );
    }
  }
  return NextResponse.json({ strategies: STRATEGY_REGISTRY });
}

export async function POST(req: NextRequest) {
  const auth = authorizeRequest(req, 'TRADER');
  if (!auth.allowed) {
    return NextResponse.json({ error: auth.error }, { status: 403 });
  }
  try {
    const body = (await req.json()) as {
      mode?: 'backtest' | 'optimize' | 'walk_forward' | 'yaml_backtest';
      symbol?: string;
      timeframe?: Timeframe;
      strategyId?: StrategyId;
      yamlSource?: string;
      initialCapital?: number;
      feeBps?: number;
      slippageBps?: number;
      riskPerTradePct?: number;
      stopLossAtrMult?: number;
    };

    const mode = body.mode ?? 'backtest';
    const symbol = (body.symbol ?? 'BTC/USD').trim().toUpperCase();
    const inst = findInstrument(symbol);
    if (!inst) {
      return NextResponse.json({ error: `Unknown symbol: ${symbol}` }, { status: 400 });
    }
    const timeframe: Timeframe = VALID_TFS.includes(body.timeframe as Timeframe)
      ? (body.timeframe as Timeframe)
      : '15m';
    const strategyId: StrategyId = VALID_STRATEGIES.has(body.strategyId as StrategyId)
      ? (body.strategyId as StrategyId)
      : 'ema_crossover';

    const initialCapital = Math.max(1000, Math.min(10_000_000, Number(body.initialCapital ?? 100_000)));
    const feeBps = Math.max(0, Math.min(100, Number(body.feeBps ?? 4)));
    const slippageBps = Math.max(0, Math.min(100, Number(body.slippageBps ?? 3)));
    const riskPerTradePct = Math.max(0.1, Math.min(5, Number(body.riskPerTradePct ?? 1.0)));
    const stopLossAtrMult = Math.max(0.5, Math.min(6, Number(body.stopLossAtrMult ?? 2.0)));

    const series = await fetchCandlesForSymbol(inst.symbol, timeframe, 240);
    if (series.candles.length < 35) {
      return NextResponse.json(
        {
          error: `Provider ${series.provider} returned ${series.candles.length} candles for ${inst.symbol} (${timeframe}). Minimum 35 required.`,
        },
        { status: 422 }
      );
    }

    if (mode === 'optimize') {
      const optimization = runParameterGridOptimization({
        symbol: inst.symbol,
        timeframe,
        strategyId,
        candles: series.candles,
        provider: series.provider,
        initialCapital,
        feeBps,
        slippageBps,
      });
      return NextResponse.json({ optimization });
    }

    if (mode === 'walk_forward') {
      const walkForward = runWalkForwardValidation({
        symbol: inst.symbol,
        timeframe,
        strategyId,
        candles: series.candles,
        provider: series.provider,
        initialCapital,
        feeBps,
        slippageBps,
      });
      return NextResponse.json({ walkForward });
    }

    if (mode === 'yaml_backtest') {
      const parsed = parseAndValidateYamlStrategy(String(body.yamlSource ?? ''));
      if (!parsed.valid || !parsed.strategy) {
        return NextResponse.json({ error: parsed.errors.join(' | '), errors: parsed.errors }, { status: 400 });
      }
      const result = backtestYamlStrategy({
        strategy: parsed.strategy,
        symbol: inst.symbol,
        timeframe,
        candles: series.candles,
        provider: series.provider,
        initialCapital,
        feeBps,
        slippageBps,
      });
      const monteCarlo = runBlockBootstrapMonteCarlo(result, 400, 5);
      return NextResponse.json({ result, monteCarlo, parsedStrategy: parsed.strategy });
    }

    const result = runHistoricalBacktest(
      {
        symbol: inst.symbol,
        timeframe,
        strategyId,
        initialCapital,
        feeBps,
        slippageBps,
        riskPerTradePct,
        stopLossAtrMult,
      },
      series.candles,
      series.provider
    );
    const monteCarlo = runBlockBootstrapMonteCarlo(result, 400, 5);

    return NextResponse.json({ result, monteCarlo });
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Backtest execution failed' },
      { status: 500 }
    );
  }
}
