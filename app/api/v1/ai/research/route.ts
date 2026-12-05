import { NextRequest, NextResponse } from 'next/server';
import {
  fetchAllMarketQuotes,
  fetchCandlesForSymbol,
  fetchLiveFinancialNews,
  fetchOrderBookForSymbol,
} from '@/lib/market/providers';
import { computeIndicatorSnapshot } from '@/lib/quant/indicators';
import { getEngineSnapshot } from '@/lib/engine/store';
import { authorizeRequest } from '@/lib/engine/auth';
import { enforceAiRateLimit } from '@/lib/engine/api-guard';
import {
  runQuantCopilotQuery,
  type QuantAgentRole,
  type QuantAnalysisDepth,
  type QuantChatHistoryTurn,
} from '@/lib/gemini';
import type { Timeframe } from '@/lib/types';

export const dynamic = 'force-dynamic';

const VALID_AGENTS: QuantAgentRole[] = [
  'MARKET_RESEARCH',
  'RISK_ANALYSIS',
  'STRATEGY_DEV',
  'NEWS_SENTIMENT',
  'PORTFOLIO_INTEL',
];

const VALID_DEPTHS: QuantAnalysisDepth[] = ['CONCISE', 'IN_DEPTH', 'DEEP_BRIEF'];

interface ContextScopes {
  market?: boolean;
  indicators?: boolean;
  portfolio?: boolean;
  news?: boolean;
}

export async function POST(req: NextRequest) {
  const auth = authorizeRequest(req, 'TRADER');
  if (!auth.allowed) {
    return NextResponse.json({ error: auth.error }, { status: 403 });
  }
  const rateLimited = enforceAiRateLimit(req);
  if (rateLimited) return rateLimited;
  try {
    const body = (await req.json()) as {
      prompt?: string;
      agent?: QuantAgentRole;
      symbol?: string;
      timeframe?: Timeframe;
      depth?: QuantAnalysisDepth;
      history?: QuantChatHistoryTurn[];
      contextScopes?: ContextScopes;
    };

    const prompt = String(body.prompt ?? '').trim();
    if (!prompt) {
      return NextResponse.json({ error: 'Prompt is required' }, { status: 400 });
    }
    const agent: QuantAgentRole = VALID_AGENTS.includes(body.agent as QuantAgentRole)
      ? (body.agent as QuantAgentRole)
      : 'MARKET_RESEARCH';
    const depth: QuantAnalysisDepth = VALID_DEPTHS.includes(body.depth as QuantAnalysisDepth)
      ? (body.depth as QuantAnalysisDepth)
      : 'IN_DEPTH';
    const symbol = String(body.symbol ?? 'BTC/USD').trim().toUpperCase();
    const timeframe: Timeframe = (['1m', '5m', '15m', '1h', '4h', '1d'].includes(String(body.timeframe))
      ? body.timeframe
      : '15m') as Timeframe;

    const scopes = {
      market: body.contextScopes?.market !== false,
      indicators: body.contextScopes?.indicators !== false,
      portfolio: body.contextScopes?.portfolio !== false,
      news: body.contextScopes?.news !== false,
    };

    const [allQuotes, candleSeries, orderBook, newsRes] = await Promise.all([
      fetchAllMarketQuotes(),
      scopes.indicators ? fetchCandlesForSymbol(symbol, timeframe, 120) : Promise.resolve(null),
      scopes.market ? fetchOrderBookForSymbol(symbol) : Promise.resolve(null),
      scopes.news ? fetchLiveFinancialNews() : Promise.resolve(null),
    ]);

    const quotesMap = new Map(allQuotes.map((q) => [q.symbol, q]));
    const activeQuote = quotesMap.get(symbol) ?? null;
    const indicators = candleSeries ? computeIndicatorSnapshot(candleSeries.candles) : null;
    const engine = scopes.portfolio ? getEngineSnapshot(quotesMap) : null;

    const groundedContext: Record<string, unknown> = {
      utcTimestamp: new Date().toISOString(),
      selectedSymbol: symbol,
      selectedTimeframe: timeframe,
      activeScopes: scopes,
    };

    if (scopes.market) {
      groundedContext.quote = activeQuote
        ? {
            symbol: activeQuote.symbol,
            provider: activeQuote.provider,
            status: activeQuote.status,
            price: activeQuote.price,
            changePct24h: activeQuote.changePct24h,
            volume24h: activeQuote.volume24h,
            fundingRate: activeQuote.fundingRate,
            openInterest: activeQuote.openInterest,
            timestampIso: new Date(activeQuote.timestamp).toISOString(),
          }
        : null;
      groundedContext.orderBook = orderBook
        ? {
            provider: orderBook.provider,
            status: orderBook.status,
            bestBid: orderBook.bestBid,
            bestAsk: orderBook.bestAsk,
            spreadBps: orderBook.spreadBps,
            imbalanceRatio: orderBook.imbalanceRatio,
          }
        : null;
    }

    if (scopes.indicators && indicators) {
      groundedContext.indicators = indicators.latest;
      groundedContext.regime = indicators.regime;
      groundedContext.heuristicStructure = indicators.structure;
    }

    if (scopes.portfolio && engine) {
      groundedContext.paperPortfolio = {
        mode: engine.portfolio.mode,
        equityUsd: engine.portfolio.equityUsd,
        cashBalanceUsd: engine.portfolio.cashBalanceUsd,
        realizedPnlUsd: engine.portfolio.realizedPnlUsd,
        unrealizedPnlUsd: engine.portfolio.unrealizedPnlUsd,
        drawdownPct: engine.portfolio.drawdownPct,
        positions: engine.portfolio.positions,
      };
      groundedContext.riskPolicy = {
        killSwitchActive: engine.riskPolicy.killSwitchActive,
        liveTradingLocked: engine.riskPolicy.liveTradingLocked,
        maxOrderNotionalUsd: engine.riskPolicy.maxOrderNotionalUsd,
        maxLeverage: engine.riskPolicy.maxLeverage,
        blackoutWindowEnabled: engine.riskPolicy.blackoutWindowEnabled,
      };
      groundedContext.activeBots = engine.bots.map((b) => ({
        name: b.name,
        symbol: b.symbol,
        strategyId: b.strategyId,
        status: b.status,
        lastSignal: b.lastSignal,
        tradesExecuted: b.tradesExecuted,
      }));
    }

    if (scopes.news && newsRes) {
      groundedContext.recentVerifiedHeadlines = newsRes.items.slice(0, 6).map((n) => ({
        source: n.source,
        publishedIso: new Date(n.publishedAt).toISOString(),
        title: n.title,
        category: n.category,
      }));
    }

    const result = await runQuantCopilotQuery({
      agent,
      prompt,
      groundedContext,
      history: Array.isArray(body.history) ? body.history : [],
      depth,
    });

    return NextResponse.json({
      ...result,
      groundedSymbol: symbol,
      groundedTimeframe: timeframe,
      groundedProvider: activeQuote?.provider ?? 'UNKNOWN',
      groundedTimestamp: activeQuote?.timestamp ?? Date.now(),
      contextSummary: {
        price: activeQuote?.price ?? null,
        changePct24h: activeQuote?.changePct24h ?? null,
        rsi14: indicators?.latest.rsi14 ?? null,
        regime: indicators?.regime.classification ?? null,
        spreadBps: orderBook?.spreadBps ?? null,
        equityUsd: engine?.portfolio.equityUsd ?? null,
        headlineCount: newsRes?.items.length ?? 0,
      },
    });
  } catch (err) {
    const msg = err instanceof Error ? err.message : 'AI research query failed';
    return NextResponse.json({ error: msg }, { status: 500 });
  }
}
