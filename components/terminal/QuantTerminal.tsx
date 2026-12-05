'use client';

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { ArrowUpRight } from 'lucide-react';
import { INSTRUMENT_REGISTRY, findInstrument } from '@/lib/market/instruments';
import { startLiveMarketWebSockets } from '@/lib/market/ws-client';
import { parseQuantCommand } from '@/lib/terminal/cli-parser';
import { buildExecutionLogStream } from '@/lib/terminal/execution-log-stream';
import type {
  AlertConditionType,
  AlertRule,
  AlertTriggerEvent,
  AssetClass,
  AuditRecord,
  AuthStatus,
  BacktestResult,
  BlackoutStatus,
  CandleSeriesResponse,
  CustomStrategyRecord,
  EconomicEvent,
  FeedStatus,
  IndicatorSnapshot,
  MarketQuote,
  MonteCarloResult,
  NewsItem,
  OperatorRole,
  OptimizationResult,
  OrderBookSnapshot,
  OrderIntent,
  OrderSide,
  OrderType,
  PaperOrder,
  PortfolioState,
  ReportingCurrency,
  RiskPolicy,
  ScannerAlert,
  StrategyId,
  TerminalTheme,
  TimeInForce,
  Timeframe,
  TradingBot,
  WalkForwardResult,
} from '@/lib/types';
import dynamic from 'next/dynamic';
import TopStatusBar from './TopStatusBar';
import WorkspaceNavRail, { WORKSPACE_ORDER, type WorkspaceId } from './WorkspaceNavRail';
import type { OpsTab } from './OperationsDeck';
import type { IntelTab } from './IntelligenceStrip';
import CommandBar, { type TerminalLogEntry } from './CommandBar';
import AsciiTerminalStrip from './AsciiTerminalStrip';
import AsciiDataVisualizer from './AsciiDataVisualizer';
import AsciiTelemetryBar from './AsciiTelemetryBar';
import { AuthTokenContext } from './AuthTokenContext';
import type {
  AiChatContextScopes,
  AiTranscriptEntry,
  ChatDepth,
} from './QuantAiChatWorkspace';

const PanelSkeleton = () => (
  <div className="rounded-xl border border-[var(--term-border)] bg-[var(--term-panel)] p-6 font-mono text-xs text-[var(--term-fg-muted)]">
    Loading terminal module...
  </div>
);

const CommandPalette = dynamic(() => import('./CommandPalette'), { ssr: false });
const MarketWatchPanel = dynamic(() => import('./MarketWatchPanel'), {
  ssr: false,
  loading: PanelSkeleton,
});
const AsciiChartPanel = dynamic(() => import('./AsciiChartPanel'), {
  ssr: false,
  loading: PanelSkeleton,
});
const OrderBookPanel = dynamic(() => import('./OrderBookPanel'), {
  ssr: false,
  loading: PanelSkeleton,
});
const OperationsDeck = dynamic(() => import('./OperationsDeck'), {
  ssr: false,
  loading: PanelSkeleton,
});
const IntelligenceStrip = dynamic(() => import('./IntelligenceStrip'), {
  ssr: false,
  loading: PanelSkeleton,
});
const StrategyManager = dynamic(() => import('./StrategyManager'), {
  ssr: false,
  loading: PanelSkeleton,
});
const ResearchLab = dynamic(() => import('./ResearchLab'), {
  ssr: false,
  loading: PanelSkeleton,
});
const BacktestEngine = dynamic(() => import('./BacktestEngine'), {
  ssr: false,
  loading: PanelSkeleton,
});
const AiStrategyArchitectLab = dynamic(() => import('./AiStrategyArchitectLab'), {
  ssr: false,
  loading: PanelSkeleton,
});
const QuantAiChatWorkspace = dynamic(() => import('./QuantAiChatWorkspace'), {
  ssr: false,
});
const ExecutionLogTerminal = dynamic(() => import('./ExecutionLogTerminal'), {
  ssr: false,
  loading: PanelSkeleton,
});
const PortfolioIntelligenceSuite = dynamic(() => import('./PortfolioIntelligenceSuite'), {
  ssr: false,
  loading: PanelSkeleton,
});

interface ProviderHealthRow {
  provider: string;
  totalInstruments: number;
  connectedInstruments: number;
  status: string;
  avgLatencyMs: number;
}

interface EngineStatePayload {
  portfolio: PortfolioState;
  riskPolicy: RiskPolicy;
  orders: PaperOrder[];
  intents: OrderIntent[];
  bots: TradingBot[];
  auditLog: AuditRecord[];
  customStrategies: CustomStrategyRecord[];
}

export default function QuantTerminal() {
  // Visual / Terminal preferences
  const [theme, setTheme] = useState<TerminalTheme>('obsidian');
  const [strictAscii, setStrictAscii] = useState<boolean>(false);
  const [crtEnabled, setCrtEnabled] = useState<boolean>(false);
  const [fontSize, setFontSize] = useState<'sm' | 'md' | 'lg'>('md');
  const [reportingCurrency, setReportingCurrency] = useState<ReportingCurrency>('USD');

  // Navigation & Active Selection
  const [activeWorkspace, setActiveWorkspace] = useState<WorkspaceId>('RESEARCH');
  const [navDirection, setNavDirection] = useState<number>(1);
  const [railCollapsed, setRailCollapsed] = useState<boolean>(false);
  const [paletteOpen, setPaletteOpen] = useState<boolean>(false);
  const [selectedSymbol, setSelectedSymbol] = useState<string>('BTC/USD');
  const [selectedTimeframe, setSelectedTimeframe] = useState<Timeframe>('15m');
  const [assetFilter, setAssetFilter] = useState<AssetClass | 'ALL'>('ALL');
  const [watchlist, setWatchlist] = useState<string[]>([
    'BTC/USD',
    'ETH/USD',
    'SOL/USD',
    'EUR/USD',
    'XAU/USD',
    'SPY',
    'SPX',
  ]);
  const [opsTab, setOpsTab] = useState<OpsTab>('EXECUTION');
  const [intelTab, setIntelTab] = useState<IntelTab>('AI');
  const [aiDrawerOpen, setAiDrawerOpen] = useState<boolean>(false);
  const [execLogPopoutOpen, setExecLogPopoutOpen] = useState<boolean>(false);
  const [chartExpanded, setChartExpanded] = useState<boolean>(false);
  const [externalYamlDraft, setExternalYamlDraft] = useState<{ yaml: string; nonce: number } | null>(null);

  const navigateWorkspace = useCallback(
    (next: WorkspaceId) => {
      setActiveWorkspace((prev) => {
        if (prev === next) return prev;
        const prevIdx = WORKSPACE_ORDER.indexOf(prev);
        const nextIdx = WORKSPACE_ORDER.indexOf(next);
        setNavDirection(nextIdx >= prevIdx ? 1 : -1);
        return next;
      });
    },
    []
  );

  // Live Market & WebSocket State
  const [quotes, setQuotes] = useState<MarketQuote[]>([]);
  const [fxRates, setFxRates] = useState<Record<string, number>>({ USD: 1 });
  const [providers, setProviders] = useState<ProviderHealthRow[]>([]);
  const [quotesLoading, setQuotesLoading] = useState<boolean>(true);
  const [marketError, setMarketError] = useState<string | null>(null);
  const [wsConnectedCount, setWsConnectedCount] = useState<number>(0);
  const [wsTicks, setWsTicks] = useState<number>(0);

  const [candleSeries, setCandleSeries] = useState<CandleSeriesResponse | null>(null);
  const [indicators, setIndicators] = useState<IndicatorSnapshot | null>(null);
  const [chartLoading, setChartLoading] = useState<boolean>(true);

  const [orderBook, setOrderBook] = useState<OrderBookSnapshot | null>(null);
  const [obLoading, setObLoading] = useState<boolean>(true);

  // Authoritative Paper Trading Engine + Operator RBAC (token held strictly in React memory)
  const [engine, setEngine] = useState<EngineStatePayload | null>(null);
  const [authToken, setAuthToken] = useState<string | null>(null);
  const [authStatus, setAuthStatus] = useState<AuthStatus | null>(null);

  // Quant Research & Backtesting State
  const [backtestResult, setBacktestResult] = useState<BacktestResult | null>(null);
  const [monteCarloResult, setMonteCarloResult] = useState<MonteCarloResult | null>(null);
  const [optimizationResult, setOptimizationResult] = useState<OptimizationResult | null>(null);
  const [walkForwardResult, setWalkForwardResult] = useState<WalkForwardResult | null>(null);
  const [backtestLoading, setBacktestLoading] = useState<boolean>(false);
  const [backtestError, setBacktestError] = useState<string | null>(null);

  // Market Intelligence, Macro Calendar & Alerts State
  const [newsItems, setNewsItems] = useState<NewsItem[]>([]);
  const [newsSources, setNewsSources] = useState<string[]>([]);
  const [newsLoading, setNewsLoading] = useState<boolean>(true);
  const [scannerAlerts, setScannerAlerts] = useState<ScannerAlert[]>([]);
  const [scannerLoading, setScannerLoading] = useState<boolean>(false);
  const [economicEvents, setEconomicEvents] = useState<EconomicEvent[]>([]);
  const [blackoutStatus, setBlackoutStatus] = useState<BlackoutStatus | null>(null);
  const [alertRules, setAlertRules] = useState<AlertRule[]>([]);
  const [alertEvents, setAlertEvents] = useState<AlertTriggerEvent[]>([]);

  const [aiTranscript, setAiTranscript] = useState<AiTranscriptEntry[]>([]);
  const [aiLoading, setAiLoading] = useState<boolean>(false);
  const aiTranscriptRef = useRef<AiTranscriptEntry[]>([]);
  useEffect(() => {
    aiTranscriptRef.current = aiTranscript;
  }, [aiTranscript]);

  const [cliLogs, setCliLogs] = useState<TerminalLogEntry[]>([
    {
      id: 'boot-1',
      time: 0,
      output:
        'QUANT//OS v2.0 initialized [SQLITE DECIMAL OMS | PAPER MODE | LIVE LOCKED]. Real-time WebSocket + REST feeds active. Type "help" for CLI commands.',
      tone: 'ok',
    },
  ]);

  const appendLog = useCallback(
    (output: string, tone: TerminalLogEntry['tone'] = 'normal', command?: string) => {
      setCliLogs((prev) => [
        ...prev.slice(-39),
        { id: `log-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`, time: Date.now(), command, output, tone },
      ]);
    },
    []
  );

  const authHeaders = useCallback(
    (extra?: Record<string, string>): Record<string, string> => {
      const h: Record<string, string> = { 'Content-Type': 'application/json', ...extra };
      if (authToken) h.Authorization = `Bearer ${authToken}`;
      return h;
    },
    [authToken]
  );

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
  }, [theme]);

  // Global keyboard shortcuts: ⌘K Spotlight, ⌘J AI Terminal Drawer, 1–5 Workspaces, [ Collapse rail
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPaletteOpen((v) => !v);
        return;
      }
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'j') {
        e.preventDefault();
        setAiDrawerOpen((v) => !v);
        return;
      }
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || e.metaKey || e.ctrlKey || e.altKey) {
        return;
      }
      if (e.key === '[') {
        setRailCollapsed((v) => !v);
      } else if (e.key >= '1' && e.key <= '5') {
        const ws = WORKSPACE_ORDER[Number(e.key) - 1];
        if (ws) navigateWorkspace(ws);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [navigateWorkspace]);

  // Live Browser WebSocket Engine (Hyperliquid allMids + Kraken v2 ticker)
  useEffect(() => {
    const dispose = startLiveMarketWebSockets({
      onQuotes: (updates) => {
        setWsTicks((c) => c + updates.length);
        setQuotes((prev) => {
          if (prev.length === 0) return prev;
          const bySymbol = new Map(updates.map((u) => [u.symbol, u]));
          let changed = false;
          const next = prev.map((q) => {
            const u = bySymbol.get(q.symbol);
            if (!u) return q;
            changed = true;
            return {
              ...q,
              price: u.price,
              bid: u.bid ?? q.bid,
              ask: u.ask ?? q.ask,
              status: 'LIVE' as const,
              timestamp: u.timestamp,
              receivedAt: Date.now(),
            };
          });
          return changed ? next : prev;
        });
      },
      onStatus: (wsStatus) => {
        const count =
          (wsStatus.hyperliquid === 'LIVE' ? 1 : 0) + (wsStatus.kraken === 'LIVE' ? 1 : 0);
        setWsConnectedCount(count);
      },
    });
    return () => dispose();
  }, []);

  const fetchMarkets = useCallback(async () => {
    try {
      const res = await fetch('/api/v1/markets', { cache: 'no-store' });
      if (!res.ok) throw new Error(`Markets API HTTP ${res.status}`);
      const json = await res.json();
      setQuotes(json.quotes ?? []);
      if (json.fxRates?.rates) setFxRates(json.fxRates.rates);
      setProviders(json.providers ?? []);
      setMarketError(null);
    } catch (err) {
      setMarketError(err instanceof Error ? err.message : 'Market feed error');
    } finally {
      setQuotesLoading(false);
    }
  }, []);

  const fetchEngine = useCallback(async () => {
    try {
      const res = await fetch('/api/v1/engine', { cache: 'no-store', headers: authHeaders() });
      if (!res.ok) return;
      const json = (await res.json()) as EngineStatePayload;
      setEngine(json);
    } catch {
      // keep previous state on transient failure
    }
  }, [authHeaders]);

  const fetchAuthStatus = useCallback(async () => {
    try {
      const res = await fetch('/api/v1/auth', {
        cache: 'no-store',
        headers: authToken ? { Authorization: `Bearer ${authToken}` } : undefined,
      });
      if (!res.ok) return;
      const json = await res.json();
      if (json.status) setAuthStatus(json.status as AuthStatus);
    } catch {
      // ignore
    }
  }, [authToken]);

  const fetchCalendarAndAlerts = useCallback(async () => {
    try {
      const [calRes, alrRes] = await Promise.all([
        fetch('/api/v1/calendar', { cache: 'no-store' }),
        fetch('/api/v1/alerts', { cache: 'no-store' }),
      ]);
      if (calRes.ok) {
        const calJson = await calRes.json();
        setEconomicEvents(calJson.events ?? []);
        setBlackoutStatus(calJson.blackout ?? null);
      }
      if (alrRes.ok) {
        const alrJson = await alrRes.json();
        setAlertRules(alrJson.rules ?? []);
        setAlertEvents(alrJson.events ?? []);
      }
    } catch {
      // ignore transient error
    }
  }, []);

  const fetchCandles = useCallback(async (sym: string, tf: Timeframe) => {
    setChartLoading(true);
    try {
      const res = await fetch(
        `/api/v1/candles?symbol=${encodeURIComponent(sym)}&timeframe=${encodeURIComponent(tf)}&limit=160`,
        { cache: 'no-store' }
      );
      if (!res.ok) throw new Error(`Candles API HTTP ${res.status}`);
      const json = await res.json();
      setCandleSeries(json.series ?? null);
      setIndicators(json.indicators ?? null);
    } catch {
      setCandleSeries(null);
      setIndicators(null);
    } finally {
      setChartLoading(false);
    }
  }, []);

  const fetchOrderBook = useCallback(async (sym: string) => {
    setObLoading(true);
    try {
      const res = await fetch(`/api/v1/orderbook?symbol=${encodeURIComponent(sym)}`, { cache: 'no-store' });
      if (!res.ok) return;
      const json = await res.json();
      setOrderBook(json.orderBook ?? null);
    } catch {
      // ignore
    } finally {
      setObLoading(false);
    }
  }, []);

  const fetchIntel = useCallback(async (withScanner = true) => {
    setNewsLoading(true);
    if (withScanner) setScannerLoading(true);
    try {
      const res = await fetch(`/api/v1/news${withScanner ? '?scanner=1' : ''}`, { cache: 'no-store' });
      if (!res.ok) return;
      const json = await res.json();
      if (json.news) {
        setNewsItems(json.news.items ?? []);
        setNewsSources(json.news.sources ?? []);
      }
      if (json.scanner) {
        setScannerAlerts(json.scanner);
      }
    } finally {
      setNewsLoading(false);
      setScannerLoading(false);
    }
  }, []);

  useEffect(() => {
    const bootTimer = setTimeout(() => {
      void fetchMarkets();
      void fetchEngine();
      void fetchAuthStatus();
      void fetchCalendarAndAlerts();
      void fetchIntel(true);
    }, 0);
    const mqTimer = setInterval(() => void fetchMarkets(), 10000);
    const engTimer = setInterval(() => void fetchEngine(), 12000);
    const calTimer = setInterval(() => void fetchCalendarAndAlerts(), 45000);
    return () => {
      clearTimeout(bootTimer);
      clearInterval(mqTimer);
      clearInterval(engTimer);
      clearInterval(calTimer);
    };
  }, [fetchMarkets, fetchEngine, fetchAuthStatus, fetchCalendarAndAlerts, fetchIntel]);

  useEffect(() => {
    const initTimer = setTimeout(() => {
      void fetchCandles(selectedSymbol, selectedTimeframe);
      void fetchOrderBook(selectedSymbol);
    }, 0);
    const cTimer = setInterval(() => void fetchCandles(selectedSymbol, selectedTimeframe), 18000);
    const obTimer = setInterval(() => void fetchOrderBook(selectedSymbol), 6000);
    return () => {
      clearTimeout(initTimer);
      clearInterval(cTimer);
      clearInterval(obTimer);
    };
  }, [selectedSymbol, selectedTimeframe, fetchCandles, fetchOrderBook]);

  const latestRef = useRef({ quotes, engine, indicators, orderBook, backtestResult });
  useEffect(() => {
    latestRef.current = { quotes, engine, indicators, orderBook, backtestResult };
  }, [quotes, engine, indicators, orderBook, backtestResult]);

  // Quant Research Actions
  const handleRunBacktest = useCallback(
    async (params: {
      symbol: string;
      timeframe: Timeframe;
      strategyId: StrategyId;
      initialCapital: number;
      feeBps: number;
      slippageBps: number;
      riskPerTradePct: number;
      stopLossAtrMult: number;
    }): Promise<BacktestResult | null> => {
      setBacktestLoading(true);
      setBacktestError(null);
      try {
        const res = await fetch('/api/v1/backtests', {
          method: 'POST',
          headers: authHeaders(),
          body: JSON.stringify({ mode: 'backtest', ...params }),
        });
        const json = await res.json();
        if (!res.ok) throw new Error(json.error ?? `Backtest HTTP ${res.status}`);
        setBacktestResult(json.result);
        setMonteCarloResult(json.monteCarlo ?? null);
        return json.result as BacktestResult;
      } catch (err) {
        setBacktestError(err instanceof Error ? err.message : 'Backtest failed');
        return null;
      } finally {
        setBacktestLoading(false);
      }
    },
    [authHeaders]
  );

  const handleRunOptimization = useCallback(
    async (params: {
      symbol: string;
      timeframe: Timeframe;
      strategyId: StrategyId;
      initialCapital: number;
      feeBps: number;
      slippageBps: number;
    }) => {
      setBacktestLoading(true);
      setBacktestError(null);
      try {
        const res = await fetch('/api/v1/backtests', {
          method: 'POST',
          headers: authHeaders(),
          body: JSON.stringify({ mode: 'optimize', ...params }),
        });
        const json = await res.json();
        if (!res.ok) throw new Error(json.error ?? `Optimization HTTP ${res.status}`);
        setOptimizationResult(json.optimization);
      } catch (err) {
        setBacktestError(err instanceof Error ? err.message : 'Optimization failed');
      } finally {
        setBacktestLoading(false);
      }
    },
    [authHeaders]
  );

  const handleRunWalkForward = useCallback(
    async (params: {
      symbol: string;
      timeframe: Timeframe;
      strategyId: StrategyId;
      initialCapital: number;
      feeBps: number;
      slippageBps: number;
    }) => {
      setBacktestLoading(true);
      setBacktestError(null);
      try {
        const res = await fetch('/api/v1/backtests', {
          method: 'POST',
          headers: authHeaders(),
          body: JSON.stringify({ mode: 'walk_forward', ...params }),
        });
        const json = await res.json();
        if (!res.ok) throw new Error(json.error ?? `Walk-forward HTTP ${res.status}`);
        setWalkForwardResult(json.walkForward);
      } catch (err) {
        setBacktestError(err instanceof Error ? err.message : 'Walk-forward validation failed');
      } finally {
        setBacktestLoading(false);
      }
    },
    [authHeaders]
  );

  const callEngineAction = useCallback(
    async (payload: Record<string, unknown>) => {
      const res = await fetch('/api/v1/engine', {
        method: 'POST',
        headers: authHeaders(),
        body: JSON.stringify(payload),
      });
      const json = await res.json();
      if (!res.ok) throw new Error(json.error ?? `Engine HTTP ${res.status}`);
      if (json.state) setEngine(json.state);
      return json;
    },
    [authHeaders]
  );

  const handlePreviewOrder = useCallback(
    async (params: {
      symbol: string;
      side: OrderSide;
      orderType: OrderType;
      timeInForce: TimeInForce;
      qty: number;
      limitPrice?: number;
      stopPrice?: number;
      stopLossPrice?: number;
      takeProfitPrice?: number;
      twapSlices?: number;
      reduceOnly: boolean;
    }): Promise<OrderIntent | null> => {
      try {
        const json = await callEngineAction({ action: 'preview_order', ...params });
        return json.intent as OrderIntent;
      } catch (err) {
        appendLog(err instanceof Error ? err.message : 'Preview failed', 'error');
        return null;
      }
    },
    [callEngineAction, appendLog]
  );

  const handleConfirmOrder = useCallback(
    async (intentId: string) => {
      await callEngineAction({ action: 'confirm_order', intentId });
    },
    [callEngineAction]
  );

  const handleCancelAllOrders = useCallback(async () => {
    const json = await callEngineAction({ action: 'cancel_all_orders' });
    appendLog(`Canceled ${json.canceled} working order(s)/intent(s).`, 'warn');
  }, [callEngineAction, appendLog]);

  const handleDepositWithdraw = useCallback(
    async (type: 'DEPOSIT' | 'WITHDRAWAL', amountUsd: number) => {
      await callEngineAction({ action: 'deposit_withdraw', type, amountUsd });
      appendLog(`Paper cash ledger: ${type} $${amountUsd.toFixed(2)} virtual USD.`, 'ok');
    },
    [callEngineAction, appendLog]
  );

  const handleSaveCustomStrategy = useCallback(
    async (yamlSource: string, createdBy: 'USER' | 'AI_DRAFT') => {
      await callEngineAction({ action: 'save_custom_strategy', yamlSource, createdBy });
    },
    [callEngineAction]
  );

  const handleDeleteCustomStrategy = useCallback(
    async (id: string) => {
      await callEngineAction({ action: 'delete_custom_strategy', id });
    },
    [callEngineAction]
  );

  const handleUpdateRisk = useCallback(
    async (patch: Partial<RiskPolicy>) => {
      await callEngineAction({ action: 'update_risk_policy', patch });
      void fetchCalendarAndAlerts();
    },
    [callEngineAction, fetchCalendarAndAlerts]
  );

  const handleToggleKillSwitch = useCallback(async () => {
    const next = !(engine?.riskPolicy.killSwitchActive ?? false);
    await callEngineAction({ action: 'toggle_kill_switch', active: next });
    appendLog(
      next
        ? 'GLOBAL KILL SWITCH ARMED — all new risk-increasing orders blocked and active paper bots paused.'
        : 'Global Kill Switch disarmed by operator.',
      next ? 'error' : 'ok'
    );
  }, [callEngineAction, engine?.riskPolicy.killSwitchActive, appendLog]);

  const handleCreateBot = useCallback(
    async (params: {
      name: string;
      strategyId: StrategyId;
      symbol: string;
      timeframe: Timeframe;
      allocatedCapitalUsd: number;
      riskPerTradePct: number;
      stopLossAtrMult: number;
      customYaml?: string;
      customStrategyName?: string;
      autoStart?: boolean;
    }) => {
      const json = await callEngineAction({ action: 'create_bot', ...params });
      appendLog(
        `Created paper bot ${json.bot.name} (${json.bot.id}) on ${json.bot.symbol}${
          params.customYaml ? ' [AI-Enhanced YAML]' : ''
        }.`,
        'ok'
      );
    },
    [callEngineAction, appendLog]
  );

  const handleBotAction = useCallback(
    async (botId: string, op: 'start' | 'pause' | 'stop') => {
      try {
        const json = await callEngineAction({ action: 'bot_action', botId, op });
        appendLog(`Bot ${json.bot.name} -> ${json.bot.status}`, 'ok');
      } catch (err) {
        appendLog(err instanceof Error ? err.message : 'Bot action failed', 'error');
      }
    },
    [callEngineAction, appendLog]
  );

  const handleTickBots = useCallback(async () => {
    const json = await callEngineAction({ action: 'tick_bots' });
    const count = Array.isArray(json.evaluations) ? json.evaluations.length : 0;
    appendLog(`Evaluated ${count} active paper bot(s) against live market candles.`, 'ok');
  }, [callEngineAction, appendLog]);

  const handleDeleteBot = useCallback(
    async (botId: string) => {
      try {
        await callEngineAction({ action: 'delete_bot', botId });
        appendLog(`Deleted paper bot ${botId}.`, 'warn');
      } catch (err) {
        appendLog(err instanceof Error ? err.message : 'Delete bot failed', 'error');
      }
    },
    [callEngineAction, appendLog]
  );

  const handleDeployBotFleet = useCallback(
    async (autoStart: boolean) => {
      try {
        const json = await callEngineAction({ action: 'deploy_bot_fleet', autoStart });
        const deployedCount = Array.isArray(json.deployed) ? json.deployed.length : 0;
        appendLog(
          deployedCount > 0
            ? `Deployed ${deployedCount} multi-factor AI bot(s) (${autoStart ? 'auto-started' : 'staged'}).`
            : 'All 4 recommended AI fleet bots are already deployed.',
          'ok'
        );
        return { deployedCount };
      } catch (err) {
        appendLog(err instanceof Error ? err.message : 'Deploy AI fleet failed', 'error');
        return { deployedCount: 0 };
      }
    },
    [callEngineAction, appendLog]
  );

  const handleExecutePredictedTrade = useCallback(
    async (params: {
      symbol: string;
      side: 'BUY' | 'SELL';
      stopLossPrice?: number;
      takeProfitPrice?: number;
      allocatedUsd: number;
      riskPct: number;
    }) => {
      try {
        const json = await callEngineAction({ action: 'execute_predicted_trade', ...params });
        const order = json.order;
        appendLog(
          `Executed AI Bracket ${params.side} on ${params.symbol} (${order?.id ?? 'order'}) @ ${
            order?.avgFillPrice ? `$${Number(order.avgFillPrice).toFixed(2)}` : 'market'
          } with ATR SL/TP.`,
          'ok'
        );
        return {
          orderId: order?.id as string | undefined,
          status: order?.status as string | undefined,
          fillPrice: (order?.avgFillPrice as number | null | undefined) ?? null,
        };
      } catch (err) {
        const msg = err instanceof Error ? err.message : 'Predicted trade execution failed';
        appendLog(`AI Bracket order blocked: ${msg}`, 'error');
        return { error: msg };
      }
    },
    [callEngineAction, appendLog]
  );

  const handleResetPaperAccount = useCallback(async () => {
    await callEngineAction({ action: 'reset_paper_account' });
    appendLog('SQLite paper ledger reset to $100,000.00 virtual USD.', 'warn');
  }, [callEngineAction, appendLog]);

  const handleApplyRiskParity = useCallback(
    async (updates: { botId: string; allocatedCapitalUsd: number }[]) => {
      const json = await callEngineAction({ action: 'apply_bot_allocations', updates });
      const count = typeof json.updatedCount === 'number' ? json.updatedCount : updates.length;
      appendLog(
        `Rebalanced ${count} bot allocation(s) using correlation-adjusted risk parity.`,
        'ok'
      );
    },
    [callEngineAction, appendLog]
  );

  const handleApplyRegimeRouting = useCallback(
    async (ops: { botId: string; op: 'start' | 'pause' }[]) => {
      const json = await callEngineAction({ action: 'apply_regime_routing', ops });
      const count = Array.isArray(json.updatedIds) ? json.updatedIds.length : ops.length;
      appendLog(
        `Regime Router synchronized ${count} bot(s) with detected live market regimes.`,
        'ok'
      );
    },
    [callEngineAction, appendLog]
  );

  const handleEnforceDriftGuard = useCallback(
    async (ops: { botId: string; op: 'pause' | 'scale_50' }[]) => {
      const json = await callEngineAction({ action: 'enforce_drift_guard', ops });
      const count = Array.isArray(json.updatedIds) ? json.updatedIds.length : ops.length;
      appendLog(
        `Drift Guard enforced protection across ${count} drifting bot(s).`,
        'warn'
      );
    },
    [callEngineAction, appendLog]
  );

  // Auth / RBAC Handlers (token held strictly in React state)
  const handleClaimAdmin = useCallback(async (passcode: string) => {
    const res = await fetch('/api/v1/auth', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ action: 'claim_admin', passcode }),
    });
    const json = await res.json();
    if (!res.ok) throw new Error(json.error ?? 'Admin claim failed');
    setAuthToken(json.token);
    setAuthStatus(json.status);
  }, []);

  const handleLogin = useCallback(async (passcode: string, role: OperatorRole) => {
    const res = await fetch('/api/v1/auth', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ action: 'login', passcode, role }),
    });
    const json = await res.json();
    if (!res.ok) throw new Error(json.error ?? 'Sign-in failed');
    setAuthToken(json.token);
    setAuthStatus(json.status);
  }, []);

  const handleLogout = useCallback(() => {
    setAuthToken(null);
    setTimeout(() => void fetchAuthStatus(), 0);
  }, [fetchAuthStatus]);

  const handleToggleRbac = useCallback(
    async (enforced: boolean) => {
      const res = await fetch('/api/v1/auth', {
        method: 'POST',
        headers: authHeaders(),
        body: JSON.stringify({ action: 'toggle_rbac', enforced }),
      });
      const json = await res.json();
      if (!res.ok) throw new Error(json.error ?? 'RBAC toggle failed');
      setAuthStatus(json.status);
    },
    [authHeaders]
  );

  // Alerts Handlers
  const handleCreateAlert = useCallback(
    async (input: {
      symbol: string;
      condition: AlertConditionType;
      threshold: number;
      severity: 'INFO' | 'WARN' | 'CRITICAL';
      webhookUrl?: string;
    }) => {
      const res = await fetch('/api/v1/alerts', {
        method: 'POST',
        headers: authHeaders(),
        body: JSON.stringify({ action: 'create', ...input }),
      });
      const json = await res.json();
      if (!res.ok) throw new Error(json.error ?? 'Failed to create alert rule');
      setAlertRules(json.rules ?? []);
      setAlertEvents(json.events ?? []);
    },
    [authHeaders]
  );

  const handleDeleteAlert = useCallback(
    async (id: string) => {
      const res = await fetch('/api/v1/alerts', {
        method: 'POST',
        headers: authHeaders(),
        body: JSON.stringify({ action: 'delete', id }),
      });
      const json = await res.json();
      if (res.ok) {
        setAlertRules(json.rules ?? []);
        setAlertEvents(json.events ?? []);
      }
    },
    [authHeaders]
  );

  const handleToggleAlert = useCallback(
    async (id: string, enabled: boolean) => {
      const res = await fetch('/api/v1/alerts', {
        method: 'POST',
        headers: authHeaders(),
        body: JSON.stringify({ action: 'toggle', id, enabled }),
      });
      const json = await res.json();
      if (res.ok) setAlertRules(json.rules ?? []);
    },
    [authHeaders]
  );

  const handleEvaluateAlerts = useCallback(async () => {
    const res = await fetch('/api/v1/alerts', {
      method: 'POST',
      headers: authHeaders(),
      body: JSON.stringify({ action: 'evaluate' }),
    });
    const json = await res.json();
    if (!res.ok) throw new Error(json.error ?? 'Alert evaluation failed');
    setAlertRules(json.rules ?? []);
    setAlertEvents(json.events ?? []);
  }, [authHeaders]);

  const handleAskAi = useCallback(
    async (
      agent: string,
      prompt: string,
      options?: { depth?: ChatDepth; contextScopes?: AiChatContextScopes }
    ) => {
      setAiLoading(true);
      try {
        const recentHistory = [...aiTranscriptRef.current]
          .filter((m) => !m.error && !m.localOnly)
          .sort((a, b) => a.timestamp - b.timestamp)
          .slice(-4)
          .flatMap((m) => [
            { role: 'user' as const, text: m.prompt },
            { role: 'model' as const, text: m.response },
          ]);

        const res = await fetch('/api/v1/ai/research', {
          method: 'POST',
          headers: authHeaders(),
          body: JSON.stringify({
            agent,
            prompt,
            symbol: selectedSymbol,
            timeframe: selectedTimeframe,
            depth: options?.depth ?? 'IN_DEPTH',
            contextScopes: options?.contextScopes,
            history: recentHistory,
          }),
        });
        const json = await res.json();
        if (!res.ok) throw new Error(json.error ?? `AI Copilot HTTP ${res.status}`);
        setAiTranscript((prev) => [
          {
            id: `ai-${Date.now()}`,
            agent: json.agent,
            prompt,
            response: json.text,
            followUps: Array.isArray(json.followUps) ? json.followUps : [],
            yamlSnippet: typeof json.yamlSnippet === 'string' ? json.yamlSnippet : null,
            depth: json.depth ?? options?.depth ?? 'IN_DEPTH',
            model: json.model,
            symbol: json.groundedSymbol,
            timeframe: json.groundedTimeframe ?? selectedTimeframe,
            provider: json.groundedProvider,
            timestamp: json.generatedAt,
            contextSummary: json.contextSummary,
          },
          ...prev.slice(0, 29),
        ]);
      } catch (err) {
        const msg = err instanceof Error ? err.message : 'AI query failed';
        setAiTranscript((prev) => [
          {
            id: `ai-err-${Date.now()}`,
            agent,
            prompt,
            response: `ERROR: ${msg}`,
            model: 'gemini-4-hydrogen',
            symbol: selectedSymbol,
            timeframe: selectedTimeframe,
            provider: 'SYSTEM',
            timestamp: Date.now(),
            error: true,
          },
          ...prev.slice(0, 29),
        ]);
      } finally {
        setAiLoading(false);
      }
    },
    [selectedSymbol, selectedTimeframe, authHeaders]
  );

  const handleAppendLocalAiMessage = useCallback((entry: AiTranscriptEntry) => {
    setAiTranscript((prev) => [entry, ...prev.slice(0, 29)]);
  }, []);

  const handleClearAiTranscript = useCallback(() => {
    setAiTranscript([]);
  }, []);

  const handleLoadYamlToLab = useCallback(
    (yaml: string) => {
      setExternalYamlDraft({ yaml, nonce: Date.now() });
      setAiDrawerOpen(false);
      navigateWorkspace('RESEARCH');
      setTimeout(() => {
        const el = document.querySelector('section[aria-label="YAML Strategy Configuration Editor"]');
        el?.scrollIntoView({ behavior: 'smooth', block: 'center' });
      }, 180);
    },
    [navigateWorkspace]
  );

  const handleJumpToChart = useCallback(
    (sym: string) => {
      setSelectedSymbol(sym);
      navigateWorkspace('MARKETS');
    },
    [navigateWorkspace]
  );

  // Interactive CLI Command Executor
  const handleCliExecute = useCallback(
    async (raw: string) => {
      const parsed = parseQuantCommand(raw);
      const snap = latestRef.current;

      switch (parsed.type) {
        case 'CLEAR':
          setCliLogs([]);
          return;
        case 'HELP':
          appendLog(
            [
              'QUANT//OS v2.0 COMMAND REFERENCE:',
              '  markets [crypto|forex|commodities|stocks|indices]   Filter 33-instrument market watch',
              '  quote <SYMBOL>                                      Display live provider quote & timestamp',
              '  chart <SYMBOL> [--timeframe 1m|5m|15m|1h|4h|1d]     Load ASCII OHLCV chart',
              '  orderbook <SYMBOL>                                  Inspect live L2 depth & spread',
              '  indicators                                          Show expanded technicals & regime',
              '  backtest <strategy> --symbol <SYM> [--timeframe TF] Run historical backtest + Monte Carlo',
              '  bot list | start <id> | pause <id> | stop <id>      Control paper trading bots',
              '  portfolio | positions | orders | risk               Inspect SQLite paper ledger & risk',
              '  trade preview <SYM> --side buy|sell --qty <N>       Validate paper order via Risk Engine',
              '  trade confirm <INTENT-ID>                           Execute approved paper order intent',
              '  kill-switch activate | reset                        Arm/disarm global risk kill switch',
              '  theme amber|green|mono|dos|cyber|contrast           Switch terminal color theme',
              '  ascii on|off  |  crt on|off                         Toggle strict ASCII / CRT scanlines',
              '  ai ask "<question>"                                 Query Gemini AI Research Copilot',
              '  scanner | news | doctor | clear                     Run live scan, news, or diagnostics',
            ].join('\n'),
            'normal',
            raw
          );
          return;
        case 'MARKETS': {
          const cls = parsed.assetClass ?? 'ALL';
          setAssetFilter(cls);
          const subset = cls === 'ALL' ? snap.quotes : snap.quotes.filter((q) => q.assetClass === cls);
          const lines = subset
            .slice(0, 10)
            .map(
              (q) =>
                `${q.symbol.padEnd(10)} ${String(q.price ?? 'UNAVAIL').padStart(10)}  ${
                  q.changePct24h !== null ? `${q.changePct24h >= 0 ? '+' : ''}${q.changePct24h.toFixed(2)}%`.padStart(8) : '      --'
                }  [${q.provider}:${q.status}]`
            );
          appendLog(lines.join('\n') || 'No quotes loaded.', 'ok', raw);
          return;
        }
        case 'QUOTE': {
          const q = snap.quotes.find((item) => item.symbol === parsed.symbol);
          if (!q) {
            appendLog(`Unknown or unsubscribed symbol: ${parsed.symbol}`, 'error', raw);
            return;
          }
          setSelectedSymbol(q.symbol);
          appendLog(
            `${q.symbol} (${q.name}) | PRICE: ${q.price ?? 'UNAVAILABLE'} | 24H: ${
              q.changePct24h !== null ? `${q.changePct24h.toFixed(2)}%` : '--'
            } | PROVIDER: ${q.provider} (${q.status}, ${q.latencyMs}ms) | TS: ${new Date(q.timestamp).toISOString()}`,
            q.status === 'LIVE' ? 'ok' : 'warn',
            raw
          );
          return;
        }
        case 'CHART': {
          const inst = findInstrument(parsed.symbol);
          if (!inst) {
            appendLog(`Symbol not in registry: ${parsed.symbol}`, 'error', raw);
            return;
          }
          setSelectedSymbol(inst.symbol);
          if (parsed.timeframe) setSelectedTimeframe(parsed.timeframe);
          appendLog(`Loaded ASCII chart for ${inst.symbol} (${parsed.timeframe ?? selectedTimeframe}).`, 'ok', raw);
          return;
        }
        case 'ORDERBOOK': {
          const inst = findInstrument(parsed.symbol);
          if (!inst) {
            appendLog(`Symbol not in registry: ${parsed.symbol}`, 'error', raw);
            return;
          }
          setSelectedSymbol(inst.symbol);
          const res = await fetch(`/api/v1/orderbook?symbol=${encodeURIComponent(inst.symbol)}`);
          const json = await res.json();
          const ob = json.orderBook as OrderBookSnapshot | undefined;
          appendLog(
            ob?.status === 'LIVE'
              ? `${ob.symbol} L2 (${ob.provider}) | BID: ${ob.bestBid} | ASK: ${ob.bestAsk} | SPREAD: ${ob.spreadBps?.toFixed(2)} bps`
              : `${inst.symbol} L2 Book: ${ob?.note ?? ob?.error ?? 'UNAVAILABLE'}`,
            ob?.status === 'LIVE' ? 'ok' : 'warn',
            raw
          );
          return;
        }
        case 'INDICATORS': {
          const ind = snap.indicators;
          if (!ind) {
            appendLog('Indicators not yet computed for current chart.', 'warn', raw);
            return;
          }
          appendLog(
            `${selectedSymbol} (${selectedTimeframe}) | RSI14: ${ind.latest.rsi14?.toFixed(1) ?? '--'} | STOCH: ${
              ind.latest.stochK?.toFixed(0) ?? '--'
            } | CCI20: ${ind.latest.cci20?.toFixed(0) ?? '--'} | SUPERTREND: ${
              ind.latest.supertrendDir ?? '--'
            } | CMF: ${ind.latest.cmf20?.toFixed(2) ?? '--'} | REGIME: ${ind.regime.classification}`,
            'ok',
            raw
          );
          return;
        }
        case 'BACKTEST': {
          navigateWorkspace('RESEARCH');
          setOpsTab('BACKTEST');
          setSelectedSymbol(parsed.symbol);
          const tf = parsed.timeframe ?? selectedTimeframe;
          if (parsed.timeframe) setSelectedTimeframe(parsed.timeframe);
          const res = await handleRunBacktest({
            symbol: parsed.symbol,
            timeframe: tf,
            strategyId: parsed.strategyId,
            initialCapital: 100_000,
            feeBps: 4,
            slippageBps: 3,
            riskPerTradePct: 1,
            stopLossAtrMult: 2,
          });
          if (res) {
            appendLog(
              `BACKTEST ${res.id} (${res.strategyId} on ${res.symbol} ${res.timeframe}) | RETURN: ${res.metrics.totalReturnPct.toFixed(
                2
              )}% | SHARPE: ${res.metrics.sharpeRatio.toFixed(2)} | MAX DD: -${res.metrics.maxDrawdownPct.toFixed(2)}%`,
              'ok',
              raw
            );
          }
          return;
        }
        case 'BOT': {
          navigateWorkspace('EXECUTION');
          setOpsTab('BOTS');
          if (parsed.action === 'list') {
            const bots = snap.engine?.bots ?? [];
            appendLog(
              bots.map((b) => `${b.id} | ${b.name} | ${b.symbol} | [${b.status}]`).join('\n') || 'No bots.',
              'ok',
              raw
            );
          } else if (parsed.target) {
            await handleBotAction(parsed.target, parsed.action);
          }
          return;
        }
        case 'PORTFOLIO':
        case 'POSITIONS': {
          navigateWorkspace('EXECUTION');
          setOpsTab('EXECUTION');
          const p = snap.engine?.portfolio;
          if (!p) return;
          appendLog(
            `PAPER PORTFOLIO (SQLite) | EQUITY: $${p.equityUsd.toFixed(2)} | CASH: $${p.cashBalanceUsd.toFixed(
              2
            )} | REALIZED: $${p.realizedPnlUsd.toFixed(2)} | UNREALIZED: $${p.unrealizedPnlUsd.toFixed(
              2
            )} | POSITIONS: ${p.positions.length}`,
            'ok',
            raw
          );
          return;
        }
        case 'ORDERS': {
          navigateWorkspace('EXECUTION');
          setOpsTab('EXECUTION');
          const ords = snap.engine?.orders ?? [];
          appendLog(
            ords
              .slice(0, 8)
              .map((o) => `${o.id} | ${o.orderType} ${o.side} ${o.qty} ${o.symbol} | [${o.status}]`)
              .join('\n') || 'No orders.',
            'ok',
            raw
          );
          return;
        }
        case 'RISK': {
          navigateWorkspace('GOVERNANCE');
          setOpsTab('RISK');
          const r = snap.engine?.riskPolicy;
          if (!r) return;
          appendLog(
            `RISK ENGINE | KILL_SWITCH: ${r.killSwitchActive ? 'ARMED' : 'DISARMED'} | BLACKOUT: ${
              r.blackoutWindowEnabled ? `ON (±${r.blackoutMinutesBeforeAfter}m)` : 'OFF'
            } | MAX_ORDER: $${r.maxOrderNotionalUsd}`,
            r.killSwitchActive ? 'error' : 'ok',
            raw
          );
          return;
        }
        case 'TRADE_PREVIEW': {
          navigateWorkspace('EXECUTION');
          setOpsTab('EXECUTION');
          setSelectedSymbol(parsed.symbol);
          const intent = await handlePreviewOrder({
            symbol: parsed.symbol,
            side: parsed.side,
            orderType: 'MARKET',
            timeInForce: 'GTC',
            qty: parsed.qty,
            reduceOnly: parsed.reduceOnly,
          });
          if (intent) {
            appendLog(
              intent.riskEvaluation.approved
                ? `INTENT ${intent.id} APPROVED. Run "trade confirm ${intent.id}" to execute.`
                : `INTENT ${intent.id} BLOCKED: ${intent.riskEvaluation.blockedReasons.join('; ')}`,
              intent.riskEvaluation.approved ? 'ok' : 'error',
              raw
            );
          }
          return;
        }
        case 'TRADE_CONFIRM': {
          navigateWorkspace('EXECUTION');
          setOpsTab('EXECUTION');
          try {
            await handleConfirmOrder(parsed.intentId);
            appendLog(`Order intent ${parsed.intentId} confirmed in SQLite ledger.`, 'ok', raw);
          } catch (err) {
            appendLog(err instanceof Error ? err.message : 'Confirm failed', 'error', raw);
          }
          return;
        }
        case 'KILL_SWITCH': {
          const active = parsed.action === 'activate';
          await callEngineAction({ action: 'toggle_kill_switch', active });
          appendLog(active ? 'GLOBAL KILL SWITCH ACTIVATED.' : 'Global Kill Switch reset.', active ? 'error' : 'ok', raw);
          return;
        }
        case 'THEME':
          setTheme(parsed.theme);
          appendLog(`Terminal theme set to "${parsed.theme}".`, 'ok', raw);
          return;
        case 'ASCII':
          setStrictAscii(parsed.enabled);
          appendLog(`Strict ASCII mode ${parsed.enabled ? 'ENABLED' : 'DISABLED'}.`, 'ok', raw);
          return;
        case 'CRT':
          setCrtEnabled(parsed.enabled);
          appendLog(`CRT scanlines ${parsed.enabled ? 'ENABLED' : 'DISABLED'}.`, 'ok', raw);
          return;
        case 'SCANNER':
          navigateWorkspace('INTELLIGENCE');
          setIntelTab('SCANNER');
          await fetchIntel(true);
          appendLog('Live multi-asset market scan refreshed.', 'ok', raw);
          return;
        case 'NEWS':
          navigateWorkspace('INTELLIGENCE');
          setIntelTab('NEWS');
          await fetchIntel(false);
          appendLog('Verified RSS feeds refreshed.', 'ok', raw);
          return;
        case 'AI_ASK':
          navigateWorkspace('INTELLIGENCE');
          appendLog('Dispatching grounded query to Gemini AI Research Copilot...', 'normal', raw);
          await handleAskAi('MARKET_RESEARCH', parsed.prompt);
          return;
        case 'DOCTOR': {
          navigateWorkspace('GOVERNANCE');
          setIntelTab('SYSTEM');
          const liveCount = snap.quotes.filter((q) => q.status === 'LIVE' || q.status === 'DELAYED').length;
          appendLog(
            `QUANT//OS DOCTOR | QUOTES: ${liveCount}/${snap.quotes.length} HEALTHY | WS_STREAMS: ${wsConnectedCount} | DB: SQLITE_WAL | LIVE_LOCK: TRUE`,
            'ok',
            raw
          );
          return;
        }
        case 'UNKNOWN':
          appendLog(
            `Unknown command: "${parsed.raw}".${
              parsed.suggestion ? ` Did you mean "${parsed.suggestion}"?` : ' Type "help" for available commands.'
            }`,
            'error',
            raw
          );
      }
    },
    [
      appendLog,
      callEngineAction,
      fetchIntel,
      handleAskAi,
      handleBotAction,
      handleConfirmOrder,
      handlePreviewOrder,
      handleRunBacktest,
      navigateWorkspace,
      selectedSymbol,
      selectedTimeframe,
      wsConnectedCount,
    ]
  );

  const selectedInstrument = useMemo(() => findInstrument(selectedSymbol) ?? null, [selectedSymbol]);
  const selectedQuote = useMemo(
    () => quotes.find((q) => q.symbol === selectedSymbol) ?? null,
    [quotes, selectedSymbol]
  );
  const openPositionForSelected = useMemo(
    () => engine?.portfolio.positions.find((p) => p.symbol === selectedSymbol),
    [engine, selectedSymbol]
  );

  const feedSummary = useMemo(() => {
    const connected = providers.filter((p) => p.connectedInstruments > 0);
    const hasLive = connected.some((p) => p.status === 'LIVE');
    const avgLatency =
      connected.length > 0
        ? Math.round(connected.reduce((s, p) => s + p.avgLatencyMs, 0) / connected.length)
        : 0;
    const status: FeedStatus =
      providers.length === 0
        ? 'HISTORICAL'
        : hasLive
        ? 'LIVE'
        : connected.length > 0
        ? 'DELAYED'
        : 'DISCONNECTED';
    return {
      status,
      connectedCount: connected.length,
      totalCount: Math.max(providers.length, 3),
      avgLatency,
    };
  }, [providers]);

  const fontSizeClass = fontSize === 'sm' ? 'text-[11px]' : fontSize === 'lg' ? 'text-[13px]' : 'text-xs';
  const runningBotsCount = (engine?.bots ?? []).filter((b) => b.status === 'PAPER_TRADING').length;

  const executionLogRecords = useMemo(() => {
    const latestTs = Math.max(
      engine?.portfolio?.updatedAt ?? 0,
      engine?.orders[0]?.updatedAt ?? 0,
      engine?.auditLog[0]?.timestamp ?? 0,
      alertEvents[0]?.triggeredAt ?? 0,
      scannerAlerts[0]?.timestamp ?? 0,
      cliLogs[cliLogs.length - 1]?.time ?? 0
    );
    return buildExecutionLogStream({
      orders: engine?.orders ?? [],
      intents: engine?.intents ?? [],
      bots: engine?.bots ?? [],
      auditLog: engine?.auditLog ?? [],
      alertEvents,
      scannerAlerts,
      blackoutStatus,
      riskPolicy: engine?.riskPolicy ?? null,
      portfolio: engine?.portfolio ?? null,
      providers,
      wsConnectedCount,
      wsTicks,
      marketError,
      cliLogs,
      nowMs: latestTs > 0 ? latestTs : 1_700_000_000_000,
    });
  }, [
    engine,
    alertEvents,
    scannerAlerts,
    blackoutStatus,
    providers,
    wsConnectedCount,
    wsTicks,
    marketError,
    cliLogs,
  ]);
  const workspaceMeta: Record<WorkspaceId, { title: string; subtitle: string }> = {
    RESEARCH: {
      title: 'Quant Research & Strategy Lab',
      subtitle: 'Live causal indicator visualizers, zero-eval YAML configuration editor, and multi-regime validation.',
    },
    MARKETS: {
      title: 'Live Multi-Asset Markets',
      subtitle: '33 genuine instruments across Hyperliquid, Kraken, and Yahoo feeds with interactive Market Replay.',
    },
    EXECUTION: {
      title: 'Paper Execution & Portfolio OMS',
      subtitle: 'SQLite decimal-precision paper ledger, Stop/Bracket/TWAP orders, equity attribution, and paper bots.',
    },
    INTELLIGENCE: {
      title: 'Market Intelligence & Alerts',
      subtitle: 'Verified official RSS feeds, Gemini AI research copilot, live scanner, and macro blackout alerts.',
    },
    GOVERNANCE: {
      title: 'Risk Governance & System Diagnostics',
      subtitle: 'Centralized pre-trade risk controls, operator RBAC, SQLite audit log, and Python quant runtime.',
    },
  };

  return (
    <AuthTokenContext.Provider value={authToken}>
    <div
      className={`min-h-screen flex flex-col bg-[var(--term-bg)] text-[var(--term-fg)] ${fontSizeClass} ${
        crtEnabled ? 'crt-scanlines' : ''
      }`}
    >
      <TopStatusBar
        selectedSymbol={selectedSymbol}
        selectedQuote={selectedQuote}
        theme={theme}
        onThemeChange={setTheme}
        strictAscii={strictAscii}
        onToggleAscii={() => setStrictAscii((v) => !v)}
        crtEnabled={crtEnabled}
        onToggleCrt={() => setCrtEnabled((v) => !v)}
        fontSize={fontSize}
        onFontSizeChange={setFontSize}
        killSwitchActive={engine?.riskPolicy.killSwitchActive ?? false}
        onToggleKillSwitch={handleToggleKillSwitch}
        onOpenPalette={() => setPaletteOpen(true)}
        feedStatus={feedSummary.status}
        avgLatencyMs={feedSummary.avgLatency}
        connectedProviders={feedSummary.connectedCount}
        totalProviders={feedSummary.totalCount}
        wsConnectedCount={wsConnectedCount}
        wsTicks={wsTicks}
        equityUsd={engine?.portfolio.equityUsd ?? 100_000}
        dailyPnlPct={engine?.portfolio.dailyPnlPct ?? 0}
        reportingCurrency={reportingCurrency}
        fxRates={fxRates}
        onCurrencyChange={setReportingCurrency}
      />

      <AsciiTelemetryBar
        avgProviderLatencyMs={feedSummary.avgLatency}
        providers={providers}
        orders={engine?.orders ?? []}
        intents={engine?.intents ?? []}
        wsConnectedCount={wsConnectedCount}
        wsTicks={wsTicks}
        strictAscii={strictAscii}
      />

      {engine?.riskPolicy.killSwitchActive && (
        <div
          role="alert"
          className="border-b border-[var(--term-down)]/50 bg-[var(--term-down)]/10 px-4 py-1.5 text-xs font-medium text-[var(--term-down)] flex items-center justify-between gap-4"
        >
          <span>
            Global Kill Switch armed — new risk-increasing paper orders are blocked and automated bots are paused.
          </span>
          <button
            type="button"
            onClick={handleToggleKillSwitch}
            className="rounded border border-[var(--term-down)] px-2.5 py-0.5 text-[11px] font-semibold hover:bg-[var(--term-down)] hover:text-white transition-colors cursor-pointer shrink-0"
          >
            Disarm
          </button>
        </div>
      )}

      {blackoutStatus?.active && (
        <div
          role="alert"
          className="border-b border-[var(--term-warn)]/50 bg-[var(--term-warn)]/10 px-4 py-1.5 text-xs font-medium text-[var(--term-warn)]"
        >
          Macro Blackout active: {blackoutStatus.activeEvent?.title} (±{blackoutStatus.windowMinutes}m) — new entries paused by Risk Engine.
        </div>
      )}

      {marketError && (
        <div
          role="alert"
          className="border-b border-[var(--term-warn)]/50 bg-[var(--term-warn)]/10 px-4 py-1.5 text-xs text-[var(--term-warn)]"
        >
          Feed warning: {marketError} — no synthetic prices substituted.
        </div>
      )}

      {/* Main Architectural Shell: Left Navigation Rail + Focused Workspace Canvas */}
      <div className="flex-1 flex flex-col md:flex-row min-h-0">
        <WorkspaceNavRail
          activeWorkspace={activeWorkspace}
          onSelectWorkspace={navigateWorkspace}
          collapsed={railCollapsed}
          onToggleCollapse={() => setRailCollapsed((v) => !v)}
          onOpenPalette={() => setPaletteOpen(true)}
          aiDrawerOpen={aiDrawerOpen}
          onToggleAiDrawer={() => setAiDrawerOpen((v) => !v)}
          aiMessageCount={aiTranscript.length}
          openPositionsCount={engine?.portfolio.positions.length ?? 0}
          runningBotsCount={runningBotsCount}
          alertsCount={alertEvents.length}
          killSwitchActive={engine?.riskPolicy.killSwitchActive ?? false}
        />

        <main className="flex-1 min-w-0 px-4 py-4 md:px-6 md:py-5 max-w-[1680px] w-full mx-auto">
          {/* Calm Workspace Header + Context Controls */}
          <div className="flex flex-wrap items-end justify-between gap-4 pb-4 mb-4 border-b border-[var(--term-border)]">
            <div className="space-y-0.5 min-w-0">
              <h1 className="text-lg font-semibold tracking-tight text-[var(--term-fg-bright)]">
                {workspaceMeta[activeWorkspace].title}
              </h1>
              <p className="text-xs text-[var(--term-fg-muted)]">
                {workspaceMeta[activeWorkspace].subtitle}
              </p>
            </div>

            {/* Context Timeframe & Quick Chart Jump in Research Lab */}
            {activeWorkspace === 'RESEARCH' && (
              <div className="flex flex-wrap items-center gap-2.5">
                <div
                  className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] p-0.5"
                  role="group"
                  aria-label="Research Timeframe"
                >
                  {(['1m', '5m', '15m', '1h', '4h', '1d'] as Timeframe[]).map((tf) => {
                    const active = selectedTimeframe === tf;
                    return (
                      <button
                        key={tf}
                        type="button"
                        onClick={() => setSelectedTimeframe(tf)}
                        className={`relative rounded-md px-2 py-1 font-mono text-[11px] cursor-pointer transition-colors ${
                          active
                            ? 'text-[var(--term-fg-bright)] font-semibold'
                            : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                        }`}
                      >
                        {active && (
                          <motion.span
                            layoutId="research-tf-pill"
                            transition={{ type: 'spring', stiffness: 460, damping: 34 }}
                            className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                            aria-hidden="true"
                          />
                        )}
                        <span className="relative z-10">{tf}</span>
                      </button>
                    );
                  })}
                </div>

                <button
                  type="button"
                  onClick={() => navigateWorkspace('MARKETS')}
                  className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] px-3 py-1.5 text-xs font-medium text-[var(--term-fg)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer"
                >
                  <span>Live Chart</span>
                  <ArrowUpRight className="h-3.5 w-3.5 text-[var(--term-fg-muted)]" aria-hidden="true" />
                </button>
              </div>
            )}
          </div>

          {/* Minimalist ASCII Terminal Telemetry Ribbon */}
          <div className="mb-4">
            <AsciiTerminalStrip
              symbol={selectedSymbol}
              timeframe={selectedTimeframe}
              quote={selectedQuote}
              quotes={quotes}
              candles={candleSeries?.candles ?? []}
              indicators={indicators}
              orderBook={orderBook}
              portfolio={engine?.portfolio ?? null}
              strictAscii={strictAscii}
              onOpenAiDrawer={() => setAiDrawerOpen(true)}
            />
          </div>

          {/* Signature Directional Depth-Glide Workspace Transition */}
          <AnimatePresence mode="wait" initial={false}>
            <motion.div
              key={activeWorkspace}
              initial={{ opacity: 0, y: navDirection * 10, filter: 'blur(3px)' }}
              animate={{ opacity: 1, y: 0, filter: 'blur(0px)' }}
              exit={{ opacity: 0, y: navDirection * -8, filter: 'blur(2px)' }}
              transition={{ duration: 0.19, ease: [0.16, 1, 0.3, 1] }}
              className="space-y-4"
            >
              {activeWorkspace === 'RESEARCH' && (
                <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
                  <div className="lg:col-span-12">
                    <AsciiDataVisualizer
                      symbol={selectedSymbol}
                      timeframe={selectedTimeframe}
                      candles={candleSeries?.candles ?? []}
                      quote={selectedQuote}
                      strictAscii={strictAscii}
                      loading={chartLoading}
                      wsTicks={wsTicks}
                      defaultWindowBars={48}
                    />
                  </div>
                  <div className="lg:col-span-12">
                    <StrategyManager
                      bots={engine?.bots ?? []}
                      orders={engine?.orders ?? []}
                      positions={engine?.portfolio.positions ?? []}
                      riskPolicy={engine?.riskPolicy ?? null}
                      strictAscii={strictAscii}
                      onBotAction={handleBotAction}
                      onDeployBotFleet={handleDeployBotFleet}
                      onTickBots={handleTickBots}
                      onOpenBotCenter={() => {
                        setOpsTab('BOTS');
                        navigateWorkspace('EXECUTION');
                      }}
                    />
                  </div>
                  <div className="lg:col-span-12">
                    <ExecutionLogTerminal
                      records={executionLogRecords}
                      wsConnectedCount={wsConnectedCount}
                      wsTicks={wsTicks}
                      activeBotCount={runningBotsCount}
                      killSwitchActive={engine?.riskPolicy.killSwitchActive ?? false}
                      onPopOut={() => setExecLogPopoutOpen(true)}
                      onSelectSymbol={(sym) => {
                        setSelectedSymbol(sym);
                        navigateWorkspace('MARKETS');
                      }}
                    />
                  </div>
                  <div className="lg:col-span-12">
                    <PortfolioIntelligenceSuite
                      selectedSymbol={selectedSymbol}
                      selectedTimeframe={selectedTimeframe}
                      bots={engine?.bots ?? []}
                      orders={engine?.orders ?? []}
                      killSwitchActive={engine?.riskPolicy.killSwitchActive ?? false}
                      onApplyRiskParity={handleApplyRiskParity}
                      onApplyRegimeRouting={handleApplyRegimeRouting}
                      onEnforceDriftGuard={handleEnforceDriftGuard}
                      onSelectSymbol={(sym) => {
                        setSelectedSymbol(sym);
                        navigateWorkspace('MARKETS');
                      }}
                    />
                  </div>
                  <div className="lg:col-span-12">
                    <ResearchLab
                      selectedSymbol={selectedSymbol}
                      selectedTimeframe={selectedTimeframe}
                      instruments={INSTRUMENT_REGISTRY}
                      riskPolicy={engine?.riskPolicy ?? null}
                      onImportToYamlLab={handleLoadYamlToLab}
                      onSaveCustomStrategy={handleSaveCustomStrategy}
                      onDeployCustomBot={handleCreateBot}
                      onBacktestResult={(bt, mc) => {
                        setBacktestResult(bt);
                        setMonteCarloResult(mc);
                      }}
                    />
                  </div>
                  <div className="lg:col-span-12">
                    <BacktestEngine
                      selectedSymbol={selectedSymbol}
                      selectedTimeframe={selectedTimeframe}
                      liveCandles={candleSeries?.candles ?? []}
                      customStrategies={engine?.customStrategies ?? []}
                      externalYamlDraft={externalYamlDraft}
                      onReportGenerated={(bt, mc) => {
                        setBacktestResult(bt);
                        setMonteCarloResult(mc);
                      }}
                    />
                  </div>
                  <div className="lg:col-span-12">
                    <AiStrategyArchitectLab
                      selectedSymbol={selectedSymbol}
                      selectedTimeframe={selectedTimeframe}
                      instruments={INSTRUMENT_REGISTRY}
                      riskPolicy={engine?.riskPolicy ?? null}
                      strictAscii={strictAscii}
                      onDeployCustomBot={handleCreateBot}
                      onSaveCustomStrategy={handleSaveCustomStrategy}
                      onLoadYamlToLab={handleLoadYamlToLab}
                      onBacktestResult={(bt, mc) => {
                        setBacktestResult(bt);
                        setMonteCarloResult(mc);
                      }}
                    />
                  </div>
                  <div className="lg:col-span-12">
                    <OperationsDeck
                      activeTab="BACKTEST"
                      visibleTabs={['BACKTEST']}
                      onTabChange={setOpsTab}
                  selectedSymbol={selectedSymbol}
                  selectedTimeframe={selectedTimeframe}
                  candles={candleSeries?.candles ?? []}
                  indicators={indicators}
                  instruments={INSTRUMENT_REGISTRY}
                  selectedQuote={selectedQuote}
                  portfolio={engine?.portfolio ?? null}
                  orders={engine?.orders ?? []}
                  intents={engine?.intents ?? []}
                  bots={engine?.bots ?? []}
                  customStrategies={engine?.customStrategies ?? []}
                  riskPolicy={engine?.riskPolicy ?? null}
                  auditLog={engine?.auditLog ?? []}
                  authStatus={authStatus}
                  strictAscii={strictAscii}
                  backtestResult={backtestResult}
                  monteCarloResult={monteCarloResult}
                  optimizationResult={optimizationResult}
                  walkForwardResult={walkForwardResult}
                  backtestLoading={backtestLoading}
                  backtestError={backtestError}
                  onRunBacktest={handleRunBacktest}
                  onRunOptimization={handleRunOptimization}
                  onRunWalkForward={handleRunWalkForward}
                  onYamlBacktestResult={(res, mc) => {
                    setBacktestResult(res);
                    setMonteCarloResult(mc);
                  }}
                  externalYamlDraft={externalYamlDraft}
                  onSaveCustomStrategy={handleSaveCustomStrategy}
                  onDeleteCustomStrategy={handleDeleteCustomStrategy}
                  onPreviewOrder={handlePreviewOrder}
                  onConfirmOrder={handleConfirmOrder}
                  onCancelAllOrders={handleCancelAllOrders}
                  onDepositWithdraw={handleDepositWithdraw}
                  onUpdateRisk={handleUpdateRisk}
                  onCreateBot={handleCreateBot}
                  onBotAction={handleBotAction}
                  onDeleteBot={handleDeleteBot}
                  onDeployBotFleet={handleDeployBotFleet}
                  onTickBots={handleTickBots}
                  onExecutePredictedTrade={handleExecutePredictedTrade}
                  onResetPaperAccount={handleResetPaperAccount}
                  onClaimAdmin={handleClaimAdmin}
                  onLogin={handleLogin}
                      onLogout={handleLogout}
                      onToggleRbac={handleToggleRbac}
                      onSelectSymbol={setSelectedSymbol}
                    />
                  </div>
                </div>
              )}

              {activeWorkspace === 'MARKETS' && (
                <div className="space-y-4">
                  <div
                    className={
                      chartExpanded
                        ? 'grid grid-cols-1 lg:grid-cols-2 gap-4 items-stretch'
                        : 'grid grid-cols-1 lg:grid-cols-12 xl:grid-cols-[272px_minmax(0,1fr)_258px] gap-4 items-stretch'
                    }
                  >
                    <div
                      className={
                        chartExpanded
                          ? 'order-2 min-w-0'
                          : 'order-1 lg:col-span-3 xl:col-span-1 min-w-0'
                      }
                    >
                      <MarketWatchPanel
                        quotes={quotes}
                        selectedSymbol={selectedSymbol}
                        onSelectSymbol={setSelectedSymbol}
                        assetFilter={assetFilter}
                        onAssetFilterChange={setAssetFilter}
                        watchlist={watchlist}
                        onToggleWatchlist={(sym) =>
                          setWatchlist((prev) =>
                            prev.includes(sym) ? prev.filter((s) => s !== sym) : [...prev, sym]
                          )
                        }
                        loading={quotesLoading}
                        onRefresh={fetchMarkets}
                      />
                    </div>

                    <div
                      className={
                        chartExpanded
                          ? 'order-1 lg:col-span-2 min-w-0'
                          : 'order-2 lg:col-span-6 xl:col-span-1 min-w-0'
                      }
                    >
                      <AsciiChartPanel
                        instrument={selectedInstrument}
                        quote={selectedQuote}
                        series={candleSeries}
                        indicators={indicators}
                        timeframe={selectedTimeframe}
                        onTimeframeChange={setSelectedTimeframe}
                        strictAscii={strictAscii}
                        loading={chartLoading}
                        openPosition={openPositionForSelected}
                        expanded={chartExpanded}
                        onToggleExpand={() => setChartExpanded((v) => !v)}
                      />
                    </div>

                    <div
                      className={
                        chartExpanded
                          ? 'order-3 min-w-0'
                          : 'order-3 lg:col-span-3 xl:col-span-1 min-w-0'
                      }
                    >
                      <OrderBookPanel
                        instrument={selectedInstrument}
                        quote={selectedQuote}
                        orderBook={orderBook}
                        strictAscii={strictAscii}
                        loading={obLoading}
                      />
                    </div>
                  </div>

                  <div className="w-full">
                    <AsciiDataVisualizer
                      symbol={selectedSymbol}
                      timeframe={selectedTimeframe}
                      candles={candleSeries?.candles ?? []}
                      quote={selectedQuote}
                      strictAscii={strictAscii}
                      loading={chartLoading}
                      wsTicks={wsTicks}
                      defaultWindowBars={72}
                    />
                  </div>
                </div>
              )}

              {activeWorkspace === 'EXECUTION' && (
                <div className="space-y-4">
                  <ExecutionLogTerminal
                    records={executionLogRecords}
                    wsConnectedCount={wsConnectedCount}
                    wsTicks={wsTicks}
                    activeBotCount={runningBotsCount}
                    killSwitchActive={engine?.riskPolicy.killSwitchActive ?? false}
                    onPopOut={() => setExecLogPopoutOpen(true)}
                    onSelectSymbol={(sym) => {
                      setSelectedSymbol(sym);
                      navigateWorkspace('MARKETS');
                    }}
                  />
                  <OperationsDeck
                    activeTab={opsTab === 'BOTS' ? 'BOTS' : 'EXECUTION'}
                    visibleTabs={['EXECUTION', 'BOTS']}
                    onTabChange={setOpsTab}
                    selectedSymbol={selectedSymbol}
                    selectedTimeframe={selectedTimeframe}
                    candles={candleSeries?.candles ?? []}
                    indicators={indicators}
                    instruments={INSTRUMENT_REGISTRY}
                    selectedQuote={selectedQuote}
                    portfolio={engine?.portfolio ?? null}
                    orders={engine?.orders ?? []}
                    intents={engine?.intents ?? []}
                    bots={engine?.bots ?? []}
                    customStrategies={engine?.customStrategies ?? []}
                    riskPolicy={engine?.riskPolicy ?? null}
                    auditLog={engine?.auditLog ?? []}
                    authStatus={authStatus}
                    strictAscii={strictAscii}
                    backtestResult={backtestResult}
                    monteCarloResult={monteCarloResult}
                    optimizationResult={optimizationResult}
                    walkForwardResult={walkForwardResult}
                    backtestLoading={backtestLoading}
                    backtestError={backtestError}
                    onRunBacktest={handleRunBacktest}
                    onRunOptimization={handleRunOptimization}
                    onRunWalkForward={handleRunWalkForward}
                    onYamlBacktestResult={(res, mc) => {
                      setBacktestResult(res);
                      setMonteCarloResult(mc);
                    }}
                    onSaveCustomStrategy={handleSaveCustomStrategy}
                    onDeleteCustomStrategy={handleDeleteCustomStrategy}
                    onPreviewOrder={handlePreviewOrder}
                    onConfirmOrder={handleConfirmOrder}
                    onCancelAllOrders={handleCancelAllOrders}
                    onDepositWithdraw={handleDepositWithdraw}
                    onUpdateRisk={handleUpdateRisk}
                    onCreateBot={handleCreateBot}
                    onBotAction={handleBotAction}
                    onDeleteBot={handleDeleteBot}
                    onDeployBotFleet={handleDeployBotFleet}
                    onTickBots={handleTickBots}
                    onExecutePredictedTrade={handleExecutePredictedTrade}
                    onResetPaperAccount={handleResetPaperAccount}
                    onClaimAdmin={handleClaimAdmin}
                    onLogin={handleLogin}
                    onLogout={handleLogout}
                    onToggleRbac={handleToggleRbac}
                    onSelectSymbol={(sym) => {
                      setSelectedSymbol(sym);
                      navigateWorkspace('MARKETS');
                    }}
                  />
                </div>
              )}

              {activeWorkspace === 'INTELLIGENCE' && (
                <IntelligenceStrip
                  activeTab={intelTab === 'SYSTEM' ? 'AI' : intelTab}
                  visibleTabs={['AI', 'NEWS', 'SCANNER', 'CALENDAR']}
                  onTabChange={setIntelTab}
                  selectedSymbol={selectedSymbol}
                  selectedTimeframe={selectedTimeframe}
                  newsItems={newsItems}
                  newsSources={newsSources}
                  newsLoading={newsLoading}
                  scannerAlerts={scannerAlerts}
                  scannerLoading={scannerLoading}
                  economicEvents={economicEvents}
                  blackoutStatus={blackoutStatus}
                  alertRules={alertRules}
                  alertEvents={alertEvents}
                  onCreateAlert={handleCreateAlert}
                  onDeleteAlert={handleDeleteAlert}
                  onToggleAlert={handleToggleAlert}
                  onEvaluateAlerts={handleEvaluateAlerts}
                  onRefreshIntel={() => {
                    void fetchIntel(true);
                    void fetchCalendarAndAlerts();
                  }}
                  onSelectSymbol={(sym) => {
                    setSelectedSymbol(sym);
                    navigateWorkspace('MARKETS');
                  }}
                  providers={providers}
                  selectedQuote={selectedQuote}
                  quotes={quotes}
                  indicators={indicators}
                  orderBook={orderBook}
                  portfolio={engine?.portfolio ?? null}
                  strictAscii={strictAscii}
                  aiTranscript={aiTranscript}
                  aiLoading={aiLoading}
                  onAskAi={handleAskAi}
                  onAppendLocalAiMessage={handleAppendLocalAiMessage}
                  onClearAiTranscript={handleClearAiTranscript}
                  onLoadYamlToLab={handleLoadYamlToLab}
                  onJumpToChart={handleJumpToChart}
                />
              )}

              {activeWorkspace === 'GOVERNANCE' && (
                <div className="space-y-4">
                  <PortfolioIntelligenceSuite
                    selectedSymbol={selectedSymbol}
                    selectedTimeframe={selectedTimeframe}
                    bots={engine?.bots ?? []}
                    orders={engine?.orders ?? []}
                    killSwitchActive={engine?.riskPolicy.killSwitchActive ?? false}
                    onApplyRiskParity={handleApplyRiskParity}
                    onApplyRegimeRouting={handleApplyRegimeRouting}
                    onEnforceDriftGuard={handleEnforceDriftGuard}
                    onSelectSymbol={(sym) => {
                      setSelectedSymbol(sym);
                      navigateWorkspace('MARKETS');
                    }}
                  />
                  <OperationsDeck
                    activeTab="RISK"
                    visibleTabs={['RISK']}
                    onTabChange={setOpsTab}
                    selectedSymbol={selectedSymbol}
                    selectedTimeframe={selectedTimeframe}
                    candles={candleSeries?.candles ?? []}
                    indicators={indicators}
                    instruments={INSTRUMENT_REGISTRY}
                    selectedQuote={selectedQuote}
                    portfolio={engine?.portfolio ?? null}
                    orders={engine?.orders ?? []}
                    intents={engine?.intents ?? []}
                    bots={engine?.bots ?? []}
                    customStrategies={engine?.customStrategies ?? []}
                    riskPolicy={engine?.riskPolicy ?? null}
                    auditLog={engine?.auditLog ?? []}
                    authStatus={authStatus}
                    strictAscii={strictAscii}
                    backtestResult={backtestResult}
                    monteCarloResult={monteCarloResult}
                    optimizationResult={optimizationResult}
                    walkForwardResult={walkForwardResult}
                    backtestLoading={backtestLoading}
                    backtestError={backtestError}
                    onRunBacktest={handleRunBacktest}
                    onRunOptimization={handleRunOptimization}
                    onRunWalkForward={handleRunWalkForward}
                    onYamlBacktestResult={(res, mc) => {
                      setBacktestResult(res);
                      setMonteCarloResult(mc);
                    }}
                    onSaveCustomStrategy={handleSaveCustomStrategy}
                    onDeleteCustomStrategy={handleDeleteCustomStrategy}
                    onPreviewOrder={handlePreviewOrder}
                    onConfirmOrder={handleConfirmOrder}
                    onCancelAllOrders={handleCancelAllOrders}
                    onDepositWithdraw={handleDepositWithdraw}
                    onUpdateRisk={handleUpdateRisk}
                    onCreateBot={handleCreateBot}
                    onBotAction={handleBotAction}
                    onDeleteBot={handleDeleteBot}
                    onDeployBotFleet={handleDeployBotFleet}
                    onTickBots={handleTickBots}
                    onExecutePredictedTrade={handleExecutePredictedTrade}
                    onResetPaperAccount={handleResetPaperAccount}
                    onClaimAdmin={handleClaimAdmin}
                    onLogin={handleLogin}
                    onLogout={handleLogout}
                    onToggleRbac={handleToggleRbac}
                    onSelectSymbol={setSelectedSymbol}
                  />

                  <IntelligenceStrip
                    activeTab="SYSTEM"
                    visibleTabs={['SYSTEM']}
                    onTabChange={setIntelTab}
                    selectedSymbol={selectedSymbol}
                    selectedTimeframe={selectedTimeframe}
                    newsItems={newsItems}
                    newsSources={newsSources}
                    newsLoading={newsLoading}
                    scannerAlerts={scannerAlerts}
                    scannerLoading={scannerLoading}
                    economicEvents={economicEvents}
                    blackoutStatus={blackoutStatus}
                    alertRules={alertRules}
                    alertEvents={alertEvents}
                    onCreateAlert={handleCreateAlert}
                    onDeleteAlert={handleDeleteAlert}
                    onToggleAlert={handleToggleAlert}
                    onEvaluateAlerts={handleEvaluateAlerts}
                    onRefreshIntel={() => {
                      void fetchIntel(true);
                      void fetchCalendarAndAlerts();
                    }}
                    onSelectSymbol={setSelectedSymbol}
                    providers={providers}
                    selectedQuote={selectedQuote}
                    quotes={quotes}
                    indicators={indicators}
                    orderBook={orderBook}
                    portfolio={engine?.portfolio ?? null}
                    strictAscii={strictAscii}
                    aiTranscript={aiTranscript}
                    aiLoading={aiLoading}
                    onAskAi={handleAskAi}
                    onAppendLocalAiMessage={handleAppendLocalAiMessage}
                    onClearAiTranscript={handleClearAiTranscript}
                    onLoadYamlToLab={handleLoadYamlToLab}
                    onJumpToChart={handleJumpToChart}
                  />
                </div>
              )}
            </motion.div>
          </AnimatePresence>
        </main>
      </div>

      {/* Global Resizable Slide-Over AI Research Terminal Drawer (⌘J) */}
      <AnimatePresence>
        {aiDrawerOpen && (
          <>
            <motion.div
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.16 }}
              onClick={() => setAiDrawerOpen(false)}
              className="fixed inset-0 z-40 bg-black/45 backdrop-blur-[2px]"
              aria-hidden="true"
            />
            <motion.aside
              aria-label="Dockable AI Research Terminal Drawer"
              initial={{ x: '100%' }}
              animate={{ x: 0 }}
              exit={{ x: '100%' }}
              transition={{ type: 'spring', stiffness: 400, damping: 36 }}
              className="fixed top-0 right-0 bottom-0 z-50 max-w-full"
            >
              <QuantAiChatWorkspace
                mode="drawer"
                selectedSymbol={selectedSymbol}
                selectedTimeframe={selectedTimeframe}
                quote={selectedQuote}
                quotes={quotes}
                indicators={indicators}
                orderBook={orderBook}
                portfolio={engine?.portfolio ?? null}
                strictAscii={strictAscii}
                aiTranscript={aiTranscript}
                aiLoading={aiLoading}
                onAskAi={handleAskAi}
                onAppendLocalMessage={handleAppendLocalAiMessage}
                onClearTranscript={handleClearAiTranscript}
                onLoadYamlToLab={handleLoadYamlToLab}
                onJumpToChart={handleJumpToChart}
                onCloseDrawer={() => setAiDrawerOpen(false)}
              />
            </motion.aside>
          </>
        )}
      </AnimatePresence>

      {/* Global Pop-Out Real-Time Execution Log Terminal Window */}
      <AnimatePresence>
        {execLogPopoutOpen && (
          <>
            <motion.div
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.16 }}
              onClick={() => setExecLogPopoutOpen(false)}
              className="fixed inset-0 z-40 bg-black/55 backdrop-blur-[2px]"
              aria-hidden="true"
            />
            <motion.div
              role="dialog"
              aria-modal="true"
              aria-label="Pop-Out Execution Log Terminal"
              initial={{ opacity: 0, y: 18, scale: 0.98 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              exit={{ opacity: 0, y: 12, scale: 0.98 }}
              transition={{ duration: 0.18, ease: [0.16, 1, 0.3, 1] }}
              className="fixed inset-x-4 bottom-14 top-14 z-50 mx-auto flex max-w-6xl flex-col justify-center pointer-events-none"
            >
              <div className="pointer-events-auto w-full">
                <ExecutionLogTerminal
                  records={executionLogRecords}
                  wsConnectedCount={wsConnectedCount}
                  wsTicks={wsTicks}
                  activeBotCount={runningBotsCount}
                  killSwitchActive={engine?.riskPolicy.killSwitchActive ?? false}
                  isOverlay
                  onCloseOverlay={() => setExecLogPopoutOpen(false)}
                  onSelectSymbol={(sym) => {
                    setExecLogPopoutOpen(false);
                    setSelectedSymbol(sym);
                    navigateWorkspace('MARKETS');
                  }}
                />
              </div>
            </motion.div>
          </>
        )}
      </AnimatePresence>

      <CommandBar
        logs={cliLogs}
        onExecute={handleCliExecute}
        executionLogCount={executionLogRecords.length}
        executionLogOpen={execLogPopoutOpen}
        onToggleExecutionLog={() => setExecLogPopoutOpen((v) => !v)}
      />

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        quotes={quotes}
        activeWorkspace={activeWorkspace}
        activeTheme={theme}
        strictAscii={strictAscii}
        killSwitchActive={engine?.riskPolicy.killSwitchActive ?? false}
        onSelectWorkspace={navigateWorkspace}
        onSelectSymbol={setSelectedSymbol}
        onThemeChange={setTheme}
        onToggleAscii={() => setStrictAscii((v) => !v)}
        onToggleKillSwitch={handleToggleKillSwitch}
      />
    </div>
    </AuthTokenContext.Provider>
  );
}
