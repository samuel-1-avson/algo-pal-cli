'use client';

import React, { useState } from 'react';
import { useAuthHeaders } from './AuthTokenContext';
import { motion } from 'motion/react';
import {
  Activity,
  BarChart3,
  Download,
  Lock,
  RefreshCw,
  ShieldAlert,
  SlidersHorizontal,
} from 'lucide-react';
import type {
  AuditRecord,
  AuthStatus,
  BacktestResult,
  Candle,
  CustomStrategyRecord,
  IndicatorSnapshot,
  Instrument,
  MarketQuote,
  MonteCarloResult,
  OperatorRole,
  OptimizationResult,
  OrderIntent,
  OrderSide,
  OrderType,
  PaperOrder,
  PortfolioState,
  RiskPolicy,
  StrategyId,
  TimeInForce,
  Timeframe,
  TradingBot,
  WalkForwardResult,
} from '@/lib/types';
import { STRATEGY_REGISTRY } from '@/lib/quant/strategies';
import { buildBacktestHtmlReport } from '@/lib/quant/research';
import { renderAsciiDrawdownCurve, renderAsciiEquityCurve } from '@/lib/terminal/ascii-chart';
import IndicatorVisualizers from './IndicatorVisualizers';
import YamlStrategyLab from './YamlStrategyLab';
import RbacAuthPanel from './RbacAuthPanel';
import AiBotCommandCenter from './AiBotCommandCenter';

export type OpsTab = 'EXECUTION' | 'BACKTEST' | 'BOTS' | 'RISK';

interface OperationsDeckProps {
  activeTab: OpsTab;
  visibleTabs?: OpsTab[];
  onTabChange: (t: OpsTab) => void;
  selectedSymbol: string;
  selectedTimeframe: Timeframe;
  candles: Candle[];
  indicators: IndicatorSnapshot | null;
  instruments: Instrument[];
  selectedQuote: MarketQuote | null;
  portfolio: PortfolioState | null;
  orders: PaperOrder[];
  intents: OrderIntent[];
  bots: TradingBot[];
  customStrategies: CustomStrategyRecord[];
  riskPolicy: RiskPolicy | null;
  auditLog: AuditRecord[];
  authStatus: AuthStatus | null;
  strictAscii: boolean;
  backtestResult: BacktestResult | null;
  monteCarloResult: MonteCarloResult | null;
  optimizationResult: OptimizationResult | null;
  walkForwardResult: WalkForwardResult | null;
  backtestLoading: boolean;
  backtestError: string | null;
  onRunBacktest: (params: {
    symbol: string;
    timeframe: Timeframe;
    strategyId: StrategyId;
    initialCapital: number;
    feeBps: number;
    slippageBps: number;
    riskPerTradePct: number;
    stopLossAtrMult: number;
  }) => void;
  onRunOptimization: (params: {
    symbol: string;
    timeframe: Timeframe;
    strategyId: StrategyId;
    initialCapital: number;
    feeBps: number;
    slippageBps: number;
  }) => Promise<void>;
  onRunWalkForward: (params: {
    symbol: string;
    timeframe: Timeframe;
    strategyId: StrategyId;
    initialCapital: number;
    feeBps: number;
    slippageBps: number;
  }) => Promise<void>;
  onYamlBacktestResult: (res: BacktestResult, mc: MonteCarloResult | null) => void;
  externalYamlDraft?: { yaml: string; nonce: number } | null;
  onSaveCustomStrategy: (yamlSource: string, createdBy: 'USER' | 'AI_DRAFT') => Promise<void>;
  onDeleteCustomStrategy: (id: string) => Promise<void>;
  onPreviewOrder: (params: {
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
  }) => Promise<OrderIntent | null>;
  onConfirmOrder: (intentId: string) => Promise<void>;
  onCancelAllOrders: () => Promise<void>;
  onDepositWithdraw: (type: 'DEPOSIT' | 'WITHDRAWAL', amountUsd: number) => Promise<void>;
  onUpdateRisk: (patch: Partial<RiskPolicy>) => Promise<void>;
  onCreateBot: (params: {
    name: string;
    strategyId: StrategyId;
    symbol: string;
    timeframe: Timeframe;
    allocatedCapitalUsd: number;
    riskPerTradePct: number;
    stopLossAtrMult: number;
  }) => Promise<void>;
  onBotAction: (botId: string, op: 'start' | 'pause' | 'stop') => Promise<void>;
  onDeleteBot: (botId: string) => Promise<void>;
  onDeployBotFleet: (autoStart: boolean) => Promise<{ deployedCount: number }>;
  onTickBots: () => Promise<void>;
  onExecutePredictedTrade: (params: {
    symbol: string;
    side: 'BUY' | 'SELL';
    stopLossPrice?: number;
    takeProfitPrice?: number;
    allocatedUsd: number;
    riskPct: number;
  }) => Promise<{ orderId?: string; status?: string; fillPrice?: number | null; error?: string }>;
  onResetPaperAccount: () => Promise<void>;
  onClaimAdmin: (passcode: string) => Promise<void>;
  onLogin: (passcode: string, role: OperatorRole) => Promise<void>;
  onLogout: () => void;
  onToggleRbac: (enforced: boolean) => Promise<void>;
  onSelectSymbol: (symbol: string) => void;
}

export default function OperationsDeck({
  activeTab,
  visibleTabs,
  onTabChange,
  selectedSymbol,
  selectedTimeframe,
  candles,
  indicators,
  instruments,
  selectedQuote,
  portfolio,
  orders,
  bots,
  customStrategies,
  riskPolicy,
  auditLog,
  authStatus,
  strictAscii,
  backtestResult,
  monteCarloResult,
  optimizationResult,
  walkForwardResult,
  backtestLoading,
  backtestError,
  onRunBacktest,
  onRunOptimization,
  onRunWalkForward,
  onYamlBacktestResult,
  externalYamlDraft,
  onSaveCustomStrategy,
  onDeleteCustomStrategy,
  onPreviewOrder,
  onConfirmOrder,
  onCancelAllOrders,
  onDepositWithdraw,
  onUpdateRisk,
  onCreateBot,
  onBotAction,
  onDeleteBot,
  onDeployBotFleet,
  onTickBots,
  onExecutePredictedTrade,
  onResetPaperAccount,
  onClaimAdmin,
  onLogin,
  onLogout,
  onToggleRbac,
  onSelectSymbol,
}: OperationsDeckProps) {
  const authHeaders = useAuthHeaders();
  // Order ticket state
  const [side, setSide] = useState<OrderSide>('BUY');
  const [orderType, setOrderType] = useState<OrderType>('MARKET');
  const [timeInForce, setTimeInForce] = useState<TimeInForce>('GTC');
  const [qty, setQty] = useState<string>('0.05');
  const [limitPrice, setLimitPrice] = useState<string>('');
  const [stopPrice, setStopPrice] = useState<string>('');
  const [stopLossPrice, setStopLossPrice] = useState<string>('');
  const [takeProfitPrice, setTakeProfitPrice] = useState<string>('');
  const [twapSlices, setTwapSlices] = useState<string>('4');
  const [reduceOnly, setReduceOnly] = useState<boolean>(false);
  const [scopedIntent, setScopedIntent] = useState<{ ctx: string; intent: OrderIntent } | null>(null);
  const [orderBusy, setOrderBusy] = useState(false);
  const [scopedMsg, setScopedMsg] = useState<{ ctx: string; msg: string } | null>(null);

  // Cash transfer state
  const [cashAmt, setCashAmt] = useState<string>('10000');
  const [cashBusy, setCashBusy] = useState<boolean>(false);

  // Backtest config state
  const [btStrategy, setBtStrategy] = useState<StrategyId>('donchian_breakout');
  const [btCapital, setBtCapital] = useState<string>('100000');
  const [btFeeBps, setBtFeeBps] = useState<string>('4');
  const [btSlipBps, setBtSlipBps] = useState<string>('3');
  const [btRiskPct, setBtRiskPct] = useState<string>('1.0');
  const [btStopAtr, setBtStopAtr] = useState<string>('2.0');
  const [corrData, setCorrData] = useState<{
    symbols: string[];
    matrix: Record<string, Record<string, number | null>>;
    disclaimer: string;
  } | null>(null);
  const [corrLoading, setCorrLoading] = useState(false);

  // Risk policy draft overrides
  const [maxNotionalDraft, setMaxNotionalDraft] = useState<string | null>(null);
  const [maxConcDraft, setMaxConcDraft] = useState<string | null>(null);
  const [maxDailyLossDraft, setMaxDailyLossDraft] = useState<string | null>(null);

  const maxNotional = maxNotionalDraft ?? String(riskPolicy?.maxOrderNotionalUsd ?? 25000);
  const maxConc = maxConcDraft ?? String(riskPolicy?.maxPositionConcentrationPct ?? 35);
  const maxDailyLoss = maxDailyLossDraft ?? String(riskPolicy?.maxDailyLossPct ?? 5);

  const ticketCtx = `${selectedSymbol}:${riskPolicy?.killSwitchActive ? '1' : '0'}`;
  const activeIntent = scopedIntent?.ctx === ticketCtx ? scopedIntent.intent : null;
  const orderMsg = scopedMsg?.ctx === ticketCtx ? scopedMsg.msg : null;

  const setActiveIntent = (intent: OrderIntent | null) =>
    setScopedIntent(intent ? { ctx: ticketCtx, intent } : null);
  const setOrderMsg = (msg: string | null) =>
    setScopedMsg(msg ? { ctx: ticketCtx, msg } : null);

  const handlePreview = async (e: React.FormEvent) => {
    e.preventDefault();
    const numericQty = Number(qty);
    if (!Number.isFinite(numericQty) || numericQty <= 0) {
      setOrderMsg('Quantity must be a positive number.');
      return;
    }
    setOrderBusy(true);
    setOrderMsg(null);
    try {
      const intent = await onPreviewOrder({
        symbol: selectedSymbol,
        side,
        orderType,
        timeInForce,
        qty: numericQty,
        limitPrice: orderType === 'LIMIT' || orderType === 'STOP_LIMIT' ? Number(limitPrice) || undefined : undefined,
        stopPrice: orderType === 'STOP_LOSS' || orderType === 'STOP_LIMIT' ? Number(stopPrice) || undefined : undefined,
        stopLossPrice: orderType === 'BRACKET' ? Number(stopLossPrice) || undefined : undefined,
        takeProfitPrice: orderType === 'BRACKET' ? Number(takeProfitPrice) || undefined : undefined,
        twapSlices: orderType === 'TWAP' ? Number(twapSlices) || 4 : undefined,
        reduceOnly,
      });
      setActiveIntent(intent);
      if (intent && !intent.riskEvaluation.approved) {
        setOrderMsg(`BLOCKED BY RISK ENGINE: ${intent.riskEvaluation.blockedReasons.join(' | ')}`);
      }
    } finally {
      setOrderBusy(false);
    }
  };

  const handleConfirm = async () => {
    if (!activeIntent) return;
    setOrderBusy(true);
    setOrderMsg(null);
    try {
      await onConfirmOrder(activeIntent.id);
      setOrderMsg(`Executed paper order intent ${activeIntent.id}. SQLite ledger updated.`);
      setActiveIntent(null);
    } catch (err) {
      setOrderMsg(err instanceof Error ? err.message : 'Execution failed');
    } finally {
      setOrderBusy(false);
    }
  };

  const handleClosePosition = async (symbol: string, posQty: number) => {
    setOrderBusy(true);
    setOrderMsg(null);
    try {
      const intent = await onPreviewOrder({
        symbol,
        side: posQty > 0 ? 'SELL' : 'BUY',
        orderType: 'MARKET',
        timeInForce: 'IOC',
        qty: Math.abs(posQty),
        reduceOnly: true,
      });
      if (intent && intent.riskEvaluation.approved) {
        await onConfirmOrder(intent.id);
        setOrderMsg(`Closed paper position ${symbol} (reduce-only).`);
      } else if (intent) {
        setOrderMsg(`Close blocked: ${intent.riskEvaluation.blockedReasons.join('; ')}`);
      }
    } finally {
      setOrderBusy(false);
    }
  };

  const handleCashTransfer = async (type: 'DEPOSIT' | 'WITHDRAWAL') => {
    const amt = Number(cashAmt);
    if (!Number.isFinite(amt) || amt <= 0) {
      setOrderMsg('Enter a valid cash transfer amount.');
      return;
    }
    setCashBusy(true);
    try {
      await onDepositWithdraw(type, amt);
      setOrderMsg(`Recorded virtual paper ${type} of $${amt.toFixed(2)} (separated from trading PnL).`);
    } catch (err) {
      setOrderMsg(err instanceof Error ? err.message : 'Cash transfer failed');
    } finally {
      setCashBusy(false);
    }
  };

  const handleLoadCorrelation = async () => {
    setCorrLoading(true);
    try {
      const res = await fetch('/api/v1/backtests?correlation=1', { headers: authHeaders() });
      if (res.ok) {
        const json = await res.json();
        setCorrData(json);
      }
    } finally {
      setCorrLoading(false);
    }
  };

  const exportBacktest = (format: 'json' | 'csv' | 'md' | 'html') => {
    if (!backtestResult) return;
    let content = '';
    let mime = 'text/plain';
    if (format === 'json') {
      content = JSON.stringify({ backtest: backtestResult, monteCarlo: monteCarloResult }, null, 2);
      mime = 'application/json';
    } else if (format === 'csv') {
      const header = 'id,side,entryTime,exitTime,entryPrice,exitPrice,qty,grossPnl,fees,netPnl,returnPct,exitReason';
      const rows = backtestResult.trades.map(
        (t) =>
          `${t.id},${t.side},${new Date(t.entryTime).toISOString()},${new Date(t.exitTime).toISOString()},${t.entryPrice},${t.exitPrice},${t.qty},${t.grossPnl.toFixed(2)},${t.fees.toFixed(2)},${t.netPnl.toFixed(2)},${t.returnPct.toFixed(3)},${t.exitReason}`
      );
      content = [header, ...rows].join('\n');
      mime = 'text/csv';
    } else if (format === 'html') {
      content = buildBacktestHtmlReport(backtestResult, monteCarloResult);
      mime = 'text/html';
    } else {
      const m = backtestResult.metrics;
      content = `# QUANT//OS Backtest Report (${backtestResult.id})
- Symbol: ${backtestResult.symbol} (${backtestResult.timeframe}) | Provider: ${backtestResult.provider}
- Strategy: ${backtestResult.strategyName}
- Candles: ${backtestResult.candleCount}
- Total Return: ${m.totalReturnPct.toFixed(2)}% (Benchmark Buy & Hold: ${m.benchmarkBuyHoldPct.toFixed(2)}%)
- Sharpe: ${m.sharpeRatio.toFixed(2)} | Sortino: ${m.sortinoRatio.toFixed(2)} | Max Drawdown: ${m.maxDrawdownPct.toFixed(2)}%
- Trades: ${m.totalTrades} | Win Rate: ${m.winRatePct.toFixed(1)}% | Profit Factor: ${m.profitFactor.toFixed(2)}
- Disclaimer: ${backtestResult.assumptions.disclaimer}`;
    }
    const blob = new Blob([content], { type: mime });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `quantos-backtest-${backtestResult.symbol.replace('/', '-')}-${backtestResult.strategyId}.${format}`;
    a.click();
    URL.revokeObjectURL(url);
  };

  const runningBotsCount = bots.filter((b) => b.status === 'PAPER_TRADING').length;
  const allTabs: [OpsTab, string][] = [
    ['EXECUTION', `Paper OMS & Positions (${portfolio?.positions.length ?? 0})`],
    ['BACKTEST', 'Quant Research & Lab'],
    ['BOTS', `AI Bots & 14 Algos (${runningBotsCount}/${bots.length})`],
    ['RISK', `Risk, RBAC & Audit (${riskPolicy?.killSwitchActive ? 'Halted' : 'Nominal'})`],
  ];
  const shownTabs = visibleTabs
    ? allTabs.filter(([id]) => visibleTabs.includes(id))
    : allTabs;
  const singleTabScoped = shownTabs.length <= 1;

  return (
    <section
      aria-label="Trading Operations Deck"
      className={
        singleTabScoped && activeTab === 'BACKTEST'
          ? 'space-y-4'
          : 'rounded-xl border border-[var(--term-border)] bg-[var(--term-surface)] overflow-hidden'
      }
    >
      {/* Minimalist Segmented Tab Bar (hidden when workspace scopes to a single view) */}
      {!singleTabScoped && (
        <div
          role="tablist"
          aria-label="Operations Modules"
          className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-4 py-2.5"
        >
          <div className="inline-flex flex-wrap items-center gap-1 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5">
            {shownTabs.map(([id, label]) => {
              const active = activeTab === id;
              return (
                <button
                  key={id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  onClick={() => onTabChange(id)}
                  className={`relative rounded-md px-3 py-1.5 text-xs font-medium cursor-pointer whitespace-nowrap transition-colors ${
                    active
                      ? 'text-[var(--term-fg-bright)]'
                      : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId="ops-subtab-pill"
                      transition={{ type: 'spring', stiffness: 460, damping: 34 }}
                      className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                      aria-hidden="true"
                    />
                  )}
                  <span className="relative z-10">{label}</span>
                </button>
              );
            })}
          </div>

          <div className="hidden lg:flex items-center gap-1.5 text-[11px] text-[var(--term-fg-muted)]">
            <Lock className="h-3.5 w-3.5 text-[var(--term-warn)]" aria-hidden="true" />
            <span>SQLite Decimal OMS · Paper Ledger · Real-Money Disabled</span>
          </div>
        </div>
      )}

      {/* TAB 1: EXECUTION, FULL OMS & PORTFOLIO ATTRIBUTION */}
      {activeTab === 'EXECUTION' && (
        <div className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-[var(--term-border)] text-xs">
          {/* Paper Order Ticket */}
          <div className="lg:col-span-4 p-3 space-y-2.5 bg-[var(--term-bg)]/50">
            <div className="flex items-center justify-between">
              <h3 className="text-[11px] font-bold text-[var(--term-fg-bright)]">
                PAPER OMS TICKET · {selectedSymbol}
              </h3>
              <span className="text-[10px] text-[var(--term-fg-muted)]">
                REF: {selectedQuote?.price ?? '--'} ({selectedQuote?.provider ?? '--'})
              </span>
            </div>

            {selectedQuote && !selectedQuote.tradableInPaper && (
              <div className="border border-[var(--term-warn)] p-1.5 text-[10px] text-[var(--term-warn)]">
                {selectedSymbol} is a non-tradable index. Select SPY, QQQ, BTC/USD, or ETH/USD to execute paper orders.
              </div>
            )}

            <form onSubmit={handlePreview} className="space-y-2">
              <div className="grid grid-cols-2 gap-1.5">
                <button
                  type="button"
                  onClick={() => setSide('BUY')}
                  className={`py-1 text-[11px] font-bold border cursor-pointer ${
                    side === 'BUY'
                      ? 'rounded border-[var(--term-up)] bg-[var(--term-up)] text-[var(--term-up-fg)]'
                      : 'border-[var(--term-border)] text-[var(--term-fg-muted)]'
                  }`}
                >
                  BUY / LONG
                </button>
                <button
                  type="button"
                  onClick={() => setSide('SELL')}
                  className={`py-1 text-[11px] font-bold border cursor-pointer ${
                    side === 'SELL'
                      ? 'rounded border-[var(--term-down)] bg-[var(--term-down)] text-[var(--term-down-fg)]'
                      : 'border-[var(--term-border)] text-[var(--term-fg-muted)]'
                  }`}
                >
                  SELL / CLOSE
                </button>
              </div>

              <div className="grid grid-cols-3 gap-1.5">
                <label className="block space-y-0.5">
                  <span className="text-[9px] text-[var(--term-fg-muted)]">ORDER TYPE</span>
                  <select
                    aria-label="Order Type"
                    value={orderType}
                    onChange={(e) => setOrderType(e.target.value as OrderType)}
                    className="w-full bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-1 text-[10px] text-[var(--term-fg)]"
                  >
                    <option value="MARKET">MARKET</option>
                    <option value="LIMIT">LIMIT</option>
                    <option value="STOP_LOSS">STOP LOSS</option>
                    <option value="STOP_LIMIT">STOP LIMIT</option>
                    <option value="BRACKET">BRACKET (SL+TP)</option>
                    <option value="TWAP">TWAP SLICED</option>
                  </select>
                </label>

                <label className="block space-y-0.5">
                  <span className="text-[9px] text-[var(--term-fg-muted)]">TIF</span>
                  <select
                    aria-label="Time In Force"
                    value={timeInForce}
                    onChange={(e) => setTimeInForce(e.target.value as TimeInForce)}
                    className="w-full bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-1 text-[10px] text-[var(--term-fg)]"
                  >
                    <option value="GTC">GTC</option>
                    <option value="IOC">IOC</option>
                    <option value="FOK">FOK</option>
                    <option value="POST_ONLY">POST ONLY</option>
                  </select>
                </label>

                <label className="block space-y-0.5">
                  <span className="text-[9px] text-[var(--term-fg-muted)]">QUANTITY</span>
                  <input
                    type="number"
                    step="any"
                    min="0.0001"
                    value={qty}
                    onChange={(e) => setQty(e.target.value)}
                    aria-label="Order Quantity"
                    className="w-full bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-1 text-[10px] text-[var(--term-fg-bright)]"
                  />
                </label>
              </div>

              {(orderType === 'LIMIT' || orderType === 'STOP_LIMIT') && (
                <label className="block space-y-0.5">
                  <span className="text-[9px] text-[var(--term-fg-muted)]">LIMIT PRICE (USD)</span>
                  <input
                    type="number"
                    step="any"
                    value={limitPrice}
                    onChange={(e) => setLimitPrice(e.target.value)}
                    placeholder={String(selectedQuote?.price ?? '')}
                    className="w-full bg-[var(--term-bg)] border border-[var(--term-border)] px-2 py-1 text-[11px] text-[var(--term-fg-bright)]"
                  />
                </label>
              )}

              {(orderType === 'STOP_LOSS' || orderType === 'STOP_LIMIT') && (
                <label className="block space-y-0.5">
                  <span className="text-[9px] text-[var(--term-fg-muted)]">STOP TRIGGER PRICE (USD)</span>
                  <input
                    type="number"
                    step="any"
                    value={stopPrice}
                    onChange={(e) => setStopPrice(e.target.value)}
                    placeholder={String(selectedQuote?.price ? (selectedQuote.price * 0.98).toFixed(2) : '')}
                    className="w-full bg-[var(--term-bg)] border border-[var(--term-border)] px-2 py-1 text-[11px] text-[var(--term-fg-bright)]"
                  />
                </label>
              )}

              {orderType === 'BRACKET' && (
                <div className="grid grid-cols-2 gap-1.5">
                  <label className="block space-y-0.5">
                    <span className="text-[9px] text-[var(--term-fg-muted)]">STOP LOSS ($)</span>
                    <input
                      type="number"
                      step="any"
                      value={stopLossPrice}
                      onChange={(e) => setStopLossPrice(e.target.value)}
                      placeholder={String(selectedQuote?.price ? (selectedQuote.price * 0.97).toFixed(2) : '')}
                      className="w-full bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-1 text-[10px]"
                    />
                  </label>
                  <label className="block space-y-0.5">
                    <span className="text-[9px] text-[var(--term-fg-muted)]">TAKE PROFIT ($)</span>
                    <input
                      type="number"
                      step="any"
                      value={takeProfitPrice}
                      onChange={(e) => setTakeProfitPrice(e.target.value)}
                      placeholder={String(selectedQuote?.price ? (selectedQuote.price * 1.04).toFixed(2) : '')}
                      className="w-full bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-1 text-[10px]"
                    />
                  </label>
                </div>
              )}

              {orderType === 'TWAP' && (
                <label className="block space-y-0.5">
                  <span className="text-[9px] text-[var(--term-fg-muted)]">TWAP SLICES (2-10)</span>
                  <input
                    type="number"
                    min="2"
                    max="10"
                    value={twapSlices}
                    onChange={(e) => setTwapSlices(e.target.value)}
                    className="w-full bg-[var(--term-bg)] border border-[var(--term-border)] px-2 py-1 text-[10px]"
                  />
                </label>
              )}

              <div className="flex items-center justify-between text-[10px]">
                <label className="inline-flex items-center gap-1.5 cursor-pointer text-[var(--term-fg-muted)]">
                  <input
                    type="checkbox"
                    checked={reduceOnly}
                    onChange={(e) => setReduceOnly(e.target.checked)}
                    className="accent-[var(--term-accent)]"
                  />
                  <span>REDUCE-ONLY</span>
                </label>
                <span className="text-[var(--term-fg-muted)]">
                  EST NOTIONAL: $
                  {(Number(qty || 0) * (selectedQuote?.price ?? 0)).toLocaleString('en-US', {
                    maximumFractionDigits: 2,
                  })}
                </span>
              </div>

              <button
                type="submit"
                disabled={orderBusy}
                className="w-full rounded-md border border-[var(--term-accent)] bg-[var(--term-surface-alt)] py-1.5 text-[11px] font-bold text-[var(--term-fg-bright)] hover:bg-[var(--term-accent)] hover:text-[var(--term-accent-fg)] transition-colors cursor-pointer disabled:opacity-50"
              >
                {orderBusy ? 'EVALUATING RISK...' : '1. PREVIEW & VALIDATE RISK'}
              </button>
            </form>

            {/* Risk Preview & Confirm Gate */}
            {activeIntent && (
              <div className="border border-[var(--term-border-strong)] bg-[var(--term-surface)] p-2 space-y-1.5 text-[10px]">
                <div className="flex items-center justify-between font-bold">
                  <span className="text-[var(--term-fg-bright)]">INTENT {activeIntent.id}</span>
                  <span
                    className={
                      activeIntent.riskEvaluation.approved
                        ? 'text-[var(--term-up)]'
                        : 'text-[var(--term-down)]'
                    }
                  >
                    {activeIntent.riskEvaluation.approved ? 'RISK APPROVED' : 'RISK BLOCKED'}
                  </span>
                </div>
                <div className="max-h-24 overflow-y-auto space-y-0.5 text-[10px]">
                  {activeIntent.riskEvaluation.checks.map((chk, idx) => (
                    <div key={idx} className="flex items-start justify-between gap-2">
                      <span className={chk.passed ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'}>
                        [{chk.passed ? 'PASS' : 'FAIL'}] {chk.rule}
                      </span>
                      <span className="text-[var(--term-fg-muted)] text-right truncate max-w-[175px]">
                        {chk.detail}
                      </span>
                    </div>
                  ))}
                </div>
                {activeIntent.riskEvaluation.approved && (
                  <button
                    type="button"
                    onClick={handleConfirm}
                    disabled={orderBusy}
                    className="w-full rounded-md bg-[var(--term-up)] text-[var(--term-up-fg)] font-bold py-1.5 text-[11px] cursor-pointer hover:opacity-90"
                  >
                    2. CONFIRM PAPER EXECUTION ({activeIntent.orderType} {activeIntent.side} {activeIntent.qty})
                  </button>
                )}
              </div>
            )}

            {/* Separate Paper Cash Deposit / Withdrawal Ledger Control */}
            <div className="border-t border-[var(--term-border)] pt-2 space-y-1 text-[10px]">
              <div className="flex items-center justify-between text-[var(--term-fg-muted)]">
                <span className="font-bold text-[var(--term-fg)]">PAPER CASH LEDGER (NET DEP: ${(portfolio?.netDepositsUsd ?? 0).toFixed(0)})</span>
              </div>
              <div className="flex gap-1.5">
                <input
                  type="number"
                  value={cashAmt}
                  onChange={(e) => setCashAmt(e.target.value)}
                  aria-label="Paper Cash Transfer Amount USD"
                  className="flex-1 bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-0.5 text-[10px]"
                />
                <button
                  type="button"
                  disabled={cashBusy}
                  onClick={() => handleCashTransfer('DEPOSIT')}
                  className="rounded border border-[var(--term-up)] px-2 py-0.5 text-[var(--term-up)] hover:bg-[var(--term-up)] hover:text-[var(--term-up-fg)] transition-colors cursor-pointer"
                >
                  +DEPOSIT
                </button>
                <button
                  type="button"
                  disabled={cashBusy}
                  onClick={() => handleCashTransfer('WITHDRAWAL')}
                  className="rounded border border-[var(--term-warn)] px-2 py-0.5 text-[var(--term-warn)] hover:bg-[var(--term-warn)] hover:text-[var(--term-warn-fg)] transition-colors cursor-pointer"
                >
                  -WITHDRAW
                </button>
              </div>
            </div>

            {orderMsg && (
              <div
                role="status"
                className={`border p-1.5 text-[10px] ${
                  orderMsg.includes('BLOCKED') || orderMsg.includes('failed')
                    ? 'border-[var(--term-down)] text-[var(--term-down)]'
                    : 'border-[var(--term-up)] text-[var(--term-up)]'
                }`}
              >
                {orderMsg}
              </div>
            )}
          </div>

          {/* Portfolio KPIs, Open Positions, Orders, Equity Curve & Attribution */}
          <div className="lg:col-span-8 p-3 space-y-3">
            <div className="grid grid-cols-2 sm:grid-cols-3 xl:grid-cols-6 gap-2 border-b border-[var(--term-border)] pb-2 text-[11px]">
              <div>
                <div className="text-[10px] text-[var(--term-fg-muted)]">TOTAL EQUITY</div>
                <div className="font-bold text-[var(--term-fg-bright)]">
                  ${(portfolio?.equityUsd ?? 100000).toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}
                </div>
              </div>
              <div>
                <div className="text-[10px] text-[var(--term-fg-muted)]">CASH AVAIL</div>
                <div>
                  ${(portfolio?.cashBalanceUsd ?? 100000).toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}
                </div>
              </div>
              <div>
                <div className="text-[10px] text-[var(--term-fg-muted)]">UNREALIZED PNL</div>
                <div className={(portfolio?.unrealizedPnlUsd ?? 0) >= 0 ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'}>
                  {(portfolio?.unrealizedPnlUsd ?? 0) >= 0 ? '+' : ''}${(portfolio?.unrealizedPnlUsd ?? 0).toFixed(2)}
                </div>
              </div>
              <div>
                <div className="text-[10px] text-[var(--term-fg-muted)]">REALIZED PNL</div>
                <div className={(portfolio?.realizedPnlUsd ?? 0) >= 0 ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'}>
                  {(portfolio?.realizedPnlUsd ?? 0) >= 0 ? '+' : ''}${(portfolio?.realizedPnlUsd ?? 0).toFixed(2)}
                </div>
              </div>
              <div>
                <div className="text-[10px] text-[var(--term-fg-muted)]">DRAWDOWN / LEV</div>
                <div>
                  {(portfolio?.drawdownPct ?? 0).toFixed(2)}% · {(portfolio?.leverage ?? 0).toFixed(2)}x
                </div>
              </div>
              <div>
                <div className="text-[10px] text-[var(--term-fg-muted)]">FEES PAID</div>
                <div className="text-[var(--term-fg-muted)]">${(portfolio?.totalFeesUsd ?? 0).toFixed(2)}</div>
              </div>
            </div>

            {/* Open Positions */}
            <div>
              <div className="flex items-center justify-between mb-1">
                <h3 className="text-[11px] font-bold text-[var(--term-fg-bright)]">
                  OPEN PAPER POSITIONS [{portfolio?.positions.length ?? 0}]
                </h3>
                <button
                  type="button"
                  onClick={onCancelAllOrders}
                  className="text-[10px] border border-[var(--term-border)] px-2 py-0.5 text-[var(--term-fg-muted)] hover:text-[var(--term-fg)] cursor-pointer"
                >
                  CANCEL WORKING ORDERS ({portfolio?.openOrdersCount ?? 0})
                </button>
              </div>

              {!portfolio || portfolio.positions.length === 0 ? (
                <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2 text-[11px] text-[var(--term-fg-muted)]">
                  No open paper positions. Preview and confirm a Market, Limit, Stop, Bracket, or TWAP paper order on the left.
                </div>
              ) : (
                <div className="overflow-x-auto border border-[var(--term-border)]">
                  <table className="w-full text-[11px]">
                    <thead className="bg-[var(--term-surface-alt)] text-[10px] text-[var(--term-fg-muted)]">
                      <tr>
                        <th className="text-left px-2 py-1">SYMBOL</th>
                        <th className="text-right px-2 py-1">QTY</th>
                        <th className="text-right px-2 py-1">AVG ENTRY</th>
                        <th className="text-right px-2 py-1">MARK</th>
                        <th className="text-right px-2 py-1">BRACKET SL/TP</th>
                        <th className="text-right px-2 py-1">UNREAL PNL</th>
                        <th className="text-right px-2 py-1">ACTION</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-[var(--term-border)]/50">
                      {portfolio.positions.map((pos) => (
                        <tr key={pos.symbol} className="hover:bg-[var(--term-surface-alt)]/50">
                          <td className="px-2 py-1 font-bold">
                            <button
                              type="button"
                              onClick={() => onSelectSymbol(pos.symbol)}
                              className="hover:underline cursor-pointer"
                            >
                              {pos.symbol}
                            </button>
                          </td>
                          <td className="px-2 py-1 text-right">{pos.qty.toFixed(4)}</td>
                          <td className="px-2 py-1 text-right">${pos.avgEntryPrice.toFixed(2)}</td>
                          <td className="px-2 py-1 text-right">${pos.markPrice.toFixed(2)}</td>
                          <td className="px-2 py-1 text-right text-[10px] text-[var(--term-fg-muted)]">
                            {pos.stopLossPrice || pos.takeProfitPrice
                              ? `${pos.stopLossPrice?.toFixed(1) ?? '-'} / ${pos.takeProfitPrice?.toFixed(1) ?? '-'}`
                              : '--'}
                          </td>
                          <td
                            className={`px-2 py-1 text-right font-semibold ${
                              pos.unrealizedPnlUsd >= 0 ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'
                            }`}
                          >
                            {pos.unrealizedPnlUsd >= 0 ? '+' : ''}${pos.unrealizedPnlUsd.toFixed(2)} (
                            {pos.unrealizedPnlPct >= 0 ? '+' : ''}
                            {pos.unrealizedPnlPct.toFixed(2)}%)
                          </td>
                          <td className="px-2 py-1 text-right">
                            <button
                              type="button"
                              onClick={() => handleClosePosition(pos.symbol, pos.qty)}
                              className="rounded border border-[var(--term-down)] px-1.5 py-0.5 text-[10px] text-[var(--term-down)] hover:bg-[var(--term-down)] hover:text-[var(--term-down-fg)] transition-colors cursor-pointer"
                            >
                              CLOSE
                            </button>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>

            {/* Recent Order Execution Ledger + Portfolio Equity Curve & Attribution */}
            <div className="grid grid-cols-1 xl:grid-cols-12 gap-2.5">
              <div className="xl:col-span-7">
                <h3 className="text-[11px] font-bold text-[var(--term-fg-bright)] mb-1">
                  ORDER MANAGEMENT LEDGER (RECENT {Math.min(6, orders.length)})
                </h3>
                {orders.length === 0 ? (
                  <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2 text-[11px] text-[var(--term-fg-muted)]">
                    No orders submitted yet in this paper session.
                  </div>
                ) : (
                  <div className="overflow-x-auto border border-[var(--term-border)]">
                    <table className="w-full text-[10px]">
                      <thead className="bg-[var(--term-surface-alt)] text-[var(--term-fg-muted)]">
                        <tr>
                          <th className="text-left px-1.5 py-1">ID</th>
                          <th className="text-left px-1.5 py-1">SYMBOL</th>
                          <th className="text-left px-1.5 py-1">TYPE</th>
                          <th className="text-right px-1.5 py-1">QTY</th>
                          <th className="text-right px-1.5 py-1">FILL</th>
                          <th className="text-right px-1.5 py-1">STATUS</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-[var(--term-border)]/50">
                        {orders.slice(0, 6).map((ord) => (
                          <tr key={ord.id}>
                            <td className="px-1.5 py-1 text-[var(--term-fg-muted)]">{ord.id}</td>
                            <td className="px-1.5 py-1 font-semibold">
                              <span className={ord.side === 'BUY' ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'}>
                                {ord.side[0]}
                              </span>{' '}
                              {ord.symbol}
                            </td>
                            <td className="px-1.5 py-1 text-[var(--term-fg-muted)]">{ord.orderType}</td>
                            <td className="px-1.5 py-1 text-right">{ord.qty}</td>
                            <td className="px-1.5 py-1 text-right">
                              {ord.fillPrice ? `$${ord.fillPrice.toFixed(2)}` : `$${ord.requestedPrice.toFixed(2)}`}
                            </td>
                            <td
                              className={`px-1.5 py-1 text-right font-semibold ${
                                ord.status === 'FILLED'
                                  ? 'text-[var(--term-up)]'
                                  : ord.status === 'REJECTED'
                                  ? 'text-[var(--term-down)]'
                                  : 'text-[var(--term-warn)]'
                              }`}
                            >
                              {ord.status}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>

              {/* Portfolio Equity History & Per-Asset Attribution */}
              <div className="xl:col-span-5 space-y-2">
                <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2">
                  <div className="text-[10px] font-bold text-[var(--term-fg-bright)] mb-1">
                    LIVE PAPER EQUITY CURVE ({portfolio?.equityHistory.length ?? 0} PTS)
                  </div>
                  <pre className="text-[9px] leading-[1.12] text-[var(--term-up)] overflow-x-auto">
                    {portfolio && portfolio.equityHistory.length >= 2
                      ? renderAsciiEquityCurve(portfolio.equityHistory, 36, 4, strictAscii).join('\n')
                      : 'Equity curve populates as trades & periodic snapshots persist in SQLite.'}
                  </pre>
                </div>

                {portfolio && portfolio.attribution.length > 0 && (
                  <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2">
                    <div className="text-[10px] font-bold text-[var(--term-fg-bright)] mb-1">
                      PORTFOLIO ATTRIBUTION
                    </div>
                    <table className="w-full text-[9px]">
                      <thead className="text-[var(--term-fg-muted)]">
                        <tr>
                          <th className="text-left">ASSET</th>
                          <th className="text-right">WT%</th>
                          <th className="text-right">FEES</th>
                          <th className="text-right">NET PNL</th>
                        </tr>
                      </thead>
                      <tbody>
                        {portfolio.attribution.slice(0, 4).map((row) => (
                          <tr key={row.symbol} className="border-t border-[var(--term-border)]/40">
                            <td className="py-0.5 font-semibold">{row.symbol}</td>
                            <td className="py-0.5 text-right">{row.weightPct.toFixed(1)}%</td>
                            <td className="py-0.5 text-right text-[var(--term-fg-muted)]">${row.feesUsd.toFixed(2)}</td>
                            <td
                              className={`py-0.5 text-right font-semibold ${
                                row.netContributionUsd >= 0 ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'
                              }`}
                            >
                              {row.netContributionUsd >= 0 ? '+' : ''}${row.netContributionUsd.toFixed(2)}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            </div>
          </div>
        </div>
      )}

      {/* TAB 2: QUANT RESEARCH & STRATEGY LAB (INDICATOR VISUALIZERS + YAML EDITOR + BACKTEST) */}
      {activeTab === 'BACKTEST' && (
        <div className={singleTabScoped ? 'space-y-4 text-xs' : 'p-4 space-y-4 text-xs'}>
          {/* Synchronized Technical Indicator Visualizers */}
          <IndicatorVisualizers
            symbol={selectedSymbol}
            timeframe={selectedTimeframe}
            candles={candles}
            indicators={indicators}
            strictAscii={strictAscii}
          />

          {/* Quantitative Backtest, Grid Optimization & Walk-Forward Workbench */}
          <div className="rounded-xl border border-[var(--term-border)] bg-[var(--term-surface)] p-4 space-y-3.5">
            <div className="flex flex-wrap items-baseline justify-between gap-2">
              <h3 className="text-sm font-semibold tracking-tight text-[var(--term-fg-bright)]">
                Quantitative Backtest &amp; Validation
              </h3>
              <span className="text-xs text-[var(--term-fg-muted)]">
                Causal next-bar fills · Grid optimization · Walk-forward OOS · Monte Carlo
              </span>
            </div>

          {/* Controls */}
          <div className="flex flex-wrap items-end gap-2.5 border-b border-[var(--term-border)] pb-3.5">
            <label className="space-y-1">
              <span className="block text-[11px] text-[var(--term-fg-muted)]">Strategy</span>
              <select
                aria-label="Backtest Strategy"
                value={btStrategy}
                onChange={(e) => setBtStrategy(e.target.value as StrategyId)}
                className="rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2.5 py-1.5 text-xs text-[var(--term-fg-bright)] focus:outline-none focus:border-[var(--term-accent)]"
              >
                {STRATEGY_REGISTRY.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.name} ({s.category})
                  </option>
                ))}
              </select>
            </label>

            <label className="space-y-1">
              <span className="block text-[11px] text-[var(--term-fg-muted)]">Capital ($)</span>
              <input
                type="number"
                value={btCapital}
                onChange={(e) => setBtCapital(e.target.value)}
                className="w-24 rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2 py-1.5 font-mono text-xs text-[var(--term-fg-bright)]"
              />
            </label>

            <label className="space-y-1">
              <span className="block text-[11px] text-[var(--term-fg-muted)]">Fee / Slip (bps)</span>
              <div className="flex gap-1.5">
                <input
                  type="number"
                  value={btFeeBps}
                  onChange={(e) => setBtFeeBps(e.target.value)}
                  aria-label="Fee bps"
                  className="w-14 rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2 py-1.5 font-mono text-xs text-[var(--term-fg-bright)]"
                />
                <input
                  type="number"
                  value={btSlipBps}
                  onChange={(e) => setBtSlipBps(e.target.value)}
                  aria-label="Slippage bps"
                  className="w-14 rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2 py-1.5 font-mono text-xs text-[var(--term-fg-bright)]"
                />
              </div>
            </label>

            <label className="space-y-1">
              <span className="block text-[11px] text-[var(--term-fg-muted)]">Risk% / ATRx</span>
              <div className="flex gap-1.5">
                <input
                  type="number"
                  step="0.1"
                  value={btRiskPct}
                  onChange={(e) => setBtRiskPct(e.target.value)}
                  aria-label="Risk per trade percent"
                  className="w-14 rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2 py-1.5 font-mono text-xs text-[var(--term-fg-bright)]"
                />
                <input
                  type="number"
                  step="0.1"
                  value={btStopAtr}
                  onChange={(e) => setBtStopAtr(e.target.value)}
                  aria-label="Stop ATR multiplier"
                  className="w-14 rounded-lg bg-[var(--term-bg)] border border-[var(--term-border)] px-2 py-1.5 font-mono text-xs text-[var(--term-fg-bright)]"
                />
              </div>
            </label>

            <button
              type="button"
              disabled={backtestLoading}
              onClick={() =>
                onRunBacktest({
                  symbol: selectedSymbol,
                  timeframe: selectedTimeframe,
                  strategyId: btStrategy,
                  initialCapital: Number(btCapital) || 100000,
                  feeBps: Number(btFeeBps) || 4,
                  slippageBps: Number(btSlipBps) || 3,
                  riskPerTradePct: Number(btRiskPct) || 1,
                  stopLossAtrMult: Number(btStopAtr) || 2,
                })
              }
              className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--term-accent)] px-3.5 py-1.5 text-xs font-semibold text-[var(--term-accent-fg)] hover:opacity-90 transition-opacity cursor-pointer disabled:opacity-50 whitespace-nowrap"
            >
              <Activity className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{backtestLoading ? 'Running...' : `Backtest (${selectedSymbol})`}</span>
            </button>

            <button
              type="button"
              disabled={backtestLoading}
              onClick={() =>
                onRunOptimization({
                  symbol: selectedSymbol,
                  timeframe: selectedTimeframe,
                  strategyId: btStrategy,
                  initialCapital: Number(btCapital) || 100000,
                  feeBps: Number(btFeeBps) || 4,
                  slippageBps: Number(btSlipBps) || 3,
                })
              }
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3 py-1.5 text-xs font-medium text-[var(--term-fg-bright)] hover:border-[var(--term-info)] transition-colors cursor-pointer disabled:opacity-50 whitespace-nowrap"
            >
              <SlidersHorizontal className="h-3.5 w-3.5 text-[var(--term-info)]" aria-hidden="true" />
              <span>Grid Optimize</span>
            </button>

            <button
              type="button"
              disabled={backtestLoading}
              onClick={() =>
                onRunWalkForward({
                  symbol: selectedSymbol,
                  timeframe: selectedTimeframe,
                  strategyId: btStrategy,
                  initialCapital: Number(btCapital) || 100000,
                  feeBps: Number(btFeeBps) || 4,
                  slippageBps: Number(btSlipBps) || 3,
                })
              }
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-bg)] px-3 py-1.5 text-xs font-medium text-[var(--term-fg-bright)] hover:border-[var(--term-warn)] transition-colors cursor-pointer disabled:opacity-50 whitespace-nowrap"
            >
              <BarChart3 className="h-3.5 w-3.5 text-[var(--term-warn)]" aria-hidden="true" />
              <span>Walk-Forward OOS</span>
            </button>

            <button
              type="button"
              disabled={corrLoading}
              onClick={handleLoadCorrelation}
              className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-3 py-1.5 text-xs text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer whitespace-nowrap"
            >
              {corrLoading ? 'Computing...' : 'Correlation Matrix'}
            </button>
          </div>

          {backtestError && (
            <div className="border border-[var(--term-down)] p-2 text-[11px] text-[var(--term-down)]">
              {backtestError}
            </div>
          )}

          {backtestResult && (
            <div className="grid grid-cols-1 lg:grid-cols-12 gap-3">
              <div className="lg:col-span-7 space-y-2">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="text-[11px] font-bold text-[var(--term-fg-bright)]">
                    {backtestResult.strategyName} · {backtestResult.symbol} ({backtestResult.timeframe}) ·{' '}
                    {backtestResult.candleCount} REAL BARS ({backtestResult.provider})
                  </div>
                  <div className="flex items-center gap-1">
                    {(['json', 'csv', 'md', 'html'] as const).map((fmt) => (
                      <button
                        key={fmt}
                        type="button"
                        onClick={() => exportBacktest(fmt)}
                        className="inline-flex items-center gap-1 border border-[var(--term-border)] px-1.5 py-0.5 text-[10px] hover:border-[var(--term-accent)] cursor-pointer"
                      >
                        <Download className="h-2.5 w-2.5" aria-hidden="true" />
                        <span>{fmt.toUpperCase()}</span>
                      </button>
                    ))}
                  </div>
                </div>

                <div className="grid grid-cols-3 sm:grid-cols-5 gap-2 border border-[var(--term-border)] bg-[var(--term-bg)] p-2 text-[11px]">
                  <div>
                    <div className="text-[9px] text-[var(--term-fg-muted)]">TOTAL RETURN</div>
                    <div className={`font-bold ${backtestResult.metrics.totalReturnPct >= 0 ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'}`}>
                      {backtestResult.metrics.totalReturnPct >= 0 ? '+' : ''}
                      {backtestResult.metrics.totalReturnPct.toFixed(2)}%
                    </div>
                  </div>
                  <div>
                    <div className="text-[9px] text-[var(--term-fg-muted)]">BUY &amp; HOLD</div>
                    <div>
                      {backtestResult.metrics.benchmarkBuyHoldPct >= 0 ? '+' : ''}
                      {backtestResult.metrics.benchmarkBuyHoldPct.toFixed(2)}%
                    </div>
                  </div>
                  <div>
                    <div className="text-[9px] text-[var(--term-fg-muted)]">SHARPE / SORTINO</div>
                    <div>
                      {backtestResult.metrics.sharpeRatio.toFixed(2)} / {backtestResult.metrics.sortinoRatio.toFixed(2)}
                    </div>
                  </div>
                  <div>
                    <div className="text-[9px] text-[var(--term-fg-muted)]">MAX DRAWDOWN</div>
                    <div className="text-[var(--term-down)]">-{backtestResult.metrics.maxDrawdownPct.toFixed(2)}%</div>
                  </div>
                  <div>
                    <div className="text-[9px] text-[var(--term-fg-muted)]">TRADES / WIN%</div>
                    <div>
                      {backtestResult.metrics.totalTrades} · {backtestResult.metrics.winRatePct.toFixed(1)}%
                    </div>
                  </div>
                </div>

                {/* ASCII Equity + Drawdown Curves */}
                <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2 overflow-x-auto space-y-1.5">
                  <div className="text-[10px] text-[var(--term-fg-muted)]">
                    ASCII EQUITY &amp; DRAWDOWN CURVES (${backtestResult.initialCapital.toLocaleString()} -&gt; $
                    {backtestResult.finalEquity.toLocaleString('en-US', { maximumFractionDigits: 2 })})
                  </div>
                  <pre className="text-[10px] leading-[1.12] text-[var(--term-up)]">
                    {renderAsciiEquityCurve(backtestResult.equityCurve, 66, 5, strictAscii).join('\n')}
                  </pre>
                  <pre className="text-[9px] leading-[1.12] text-[var(--term-down)]">
                    {renderAsciiDrawdownCurve(backtestResult.equityCurve, 66, 3, strictAscii).join('\n')}
                  </pre>
                </div>

                {/* Seeded Block-Bootstrap Monte Carlo Band */}
                {monteCarloResult && (
                  <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2 text-[10px]">
                    <div className="font-bold text-[var(--term-fg-bright)] mb-1">
                      MONTE CARLO BLOCK-BOOTSTRAP ({monteCarloResult.iterations} PATHS, BLOCK={monteCarloResult.blockSize})
                    </div>
                    <div className="grid grid-cols-3 sm:grid-cols-5 gap-2">
                      <div>
                        <span className="text-[var(--term-fg-muted)]">P05 EQ: </span>
                        <span>${monteCarloResult.p05Equity.toFixed(0)}</span>
                      </div>
                      <div>
                        <span className="text-[var(--term-fg-muted)]">MEDIAN: </span>
                        <span className="font-bold text-[var(--term-fg-bright)]">${monteCarloResult.medianEquity.toFixed(0)}</span>
                      </div>
                      <div>
                        <span className="text-[var(--term-fg-muted)]">P95 EQ: </span>
                        <span className="text-[var(--term-up)]">${monteCarloResult.p95Equity.toFixed(0)}</span>
                      </div>
                      <div>
                        <span className="text-[var(--term-fg-muted)]">P95 MAXDD: </span>
                        <span className="text-[var(--term-down)]">-{monteCarloResult.p95MaxDrawdownPct.toFixed(2)}%</span>
                      </div>
                      <div>
                        <span className="text-[var(--term-fg-muted)]">P(LOSS): </span>
                        <span>{monteCarloResult.probLossPct.toFixed(1)}%</span>
                      </div>
                    </div>
                  </div>
                )}
              </div>

              {/* Trade Log */}
              <div className="lg:col-span-5 border border-[var(--term-border)] bg-[var(--term-bg)] p-2 flex flex-col max-h-[290px]">
                <div className="text-[10px] font-bold text-[var(--term-fg-bright)] mb-1">
                  EXECUTED HISTORICAL TRADES [{backtestResult.trades.length}]
                </div>
                <div className="flex-1 overflow-y-auto">
                  {backtestResult.trades.length === 0 ? (
                    <div className="text-[11px] text-[var(--term-fg-muted)] py-2">
                      No entry signals triggered over this historical window.
                    </div>
                  ) : (
                    <table className="w-full text-[10px]">
                      <thead className="text-[var(--term-fg-muted)] border-b border-[var(--term-border)]">
                        <tr>
                          <th className="text-left py-0.5">ID</th>
                          <th className="text-right py-0.5">ENTRY</th>
                          <th className="text-right py-0.5">EXIT</th>
                          <th className="text-right py-0.5">NET PNL</th>
                          <th className="text-right py-0.5">REASON</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-[var(--term-border)]/40">
                        {backtestResult.trades.map((t) => (
                          <tr key={t.id}>
                            <td className="py-0.5">{t.id}</td>
                            <td className="py-0.5 text-right">{t.entryPrice.toFixed(2)}</td>
                            <td className="py-0.5 text-right">{t.exitPrice.toFixed(2)}</td>
                            <td className={`py-0.5 text-right font-semibold ${t.netPnl >= 0 ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'}`}>
                              {t.netPnl >= 0 ? '+' : ''}${t.netPnl.toFixed(2)}
                            </td>
                            <td className="py-0.5 text-right text-[var(--term-fg-muted)]">{t.exitReason}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  )}
                </div>
              </div>
            </div>
          )}

          {/* Grid Optimization & Walk-Forward Validation Tables */}
          {(optimizationResult || walkForwardResult) && (
            <div className="grid grid-cols-1 lg:grid-cols-2 gap-3">
              {optimizationResult && (
                <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2 space-y-1 text-[10px]">
                  <div className="font-bold text-[var(--term-info)]">
                    MULTI-OBJECTIVE PARAMETER GRID ({optimizationResult.trials.length} TRIALS)
                  </div>
                  <div className="text-[9px] text-[var(--term-fg-muted)]">{optimizationResult.objectiveNote}</div>
                  <table className="w-full">
                    <thead className="text-[var(--term-fg-muted)] border-b border-[var(--term-border)]">
                      <tr>
                        <th className="text-left py-0.5">RISK% / ATRx</th>
                        <th className="text-right py-0.5">RET%</th>
                        <th className="text-right py-0.5">SHARPE</th>
                        <th className="text-right py-0.5">MAXDD</th>
                        <th className="text-right py-0.5">ROBUST</th>
                      </tr>
                    </thead>
                    <tbody>
                      {optimizationResult.trials.slice(0, 6).map((tr, i) => (
                        <tr key={i} className="border-t border-[var(--term-border)]/40">
                          <td className="py-0.5">
                            {tr.params.riskPerTradePct}% / {tr.params.stopLossAtrMult}x
                          </td>
                          <td className="py-0.5 text-right">{tr.totalReturnPct.toFixed(2)}%</td>
                          <td className="py-0.5 text-right">{tr.sharpeRatio.toFixed(2)}</td>
                          <td className="py-0.5 text-right text-[var(--term-down)]">-{tr.maxDrawdownPct.toFixed(2)}%</td>
                          <td className="py-0.5 text-right font-bold text-[var(--term-fg-bright)]">{tr.robustScore.toFixed(2)}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}

              {walkForwardResult && (
                <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2 space-y-1 text-[10px]">
                  <div className="flex items-center justify-between">
                    <span className="font-bold text-[var(--term-warn)]">
                      WALK-FORWARD OUT-OF-SAMPLE ({walkForwardResult.windows.length} WINDOWS)
                    </span>
                    <span
                      className={`font-bold ${
                        walkForwardResult.verdict === 'ROBUST'
                          ? 'text-[var(--term-up)]'
                          : walkForwardResult.verdict === 'MODERATE'
                          ? 'text-[var(--term-warn)]'
                          : 'text-[var(--term-down)]'
                      }`}
                    >
                      VERDICT: {walkForwardResult.verdict}
                    </span>
                  </div>
                  <div className="text-[9px] text-[var(--term-fg-muted)]">
                    Avg IS Sharpe: {walkForwardResult.avgInSampleSharpe.toFixed(2)} · Avg OOS Sharpe:{' '}
                    {walkForwardResult.avgOutOfSampleSharpe.toFixed(2)} · Combined OOS Return:{' '}
                    {walkForwardResult.combinedOosReturnPct.toFixed(2)}%
                  </div>
                  <table className="w-full">
                    <thead className="text-[var(--term-fg-muted)] border-b border-[var(--term-border)]">
                      <tr>
                        <th className="text-left py-0.5">WIN</th>
                        <th className="text-right py-0.5">IS RET%</th>
                        <th className="text-right py-0.5">OOS RET%</th>
                        <th className="text-right py-0.5">OOS SHARPE</th>
                        <th className="text-right py-0.5">OOS DD</th>
                      </tr>
                    </thead>
                    <tbody>
                      {walkForwardResult.windows.map((w) => (
                        <tr key={w.windowIndex} className="border-t border-[var(--term-border)]/40">
                          <td className="py-0.5">W{w.windowIndex}</td>
                          <td className="py-0.5 text-right">{w.inSampleReturnPct.toFixed(2)}%</td>
                          <td className="py-0.5 text-right font-semibold">{w.outOfSampleReturnPct.toFixed(2)}%</td>
                          <td className="py-0.5 text-right">{w.outOfSampleSharpe.toFixed(2)}</td>
                          <td className="py-0.5 text-right text-[var(--term-down)]">-{w.oosMaxDrawdownPct.toFixed(2)}%</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          )}
          </div>

          {/* Interactive YAML Strategy Builder + AI Compiler */}
          <YamlStrategyLab
            key={externalYamlDraft?.nonce ?? 0}
            selectedSymbol={selectedSymbol}
            selectedTimeframe={selectedTimeframe}
            customStrategies={customStrategies}
            externalYamlDraft={externalYamlDraft}
            onSaveCustomStrategy={onSaveCustomStrategy}
            onDeleteCustomStrategy={onDeleteCustomStrategy}
            onBacktestYamlResult={onYamlBacktestResult}
          />

          {/* Cross-Asset Correlation Matrix */}
          {corrData && (
            <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2 overflow-x-auto">
              <div className="text-[10px] font-bold text-[var(--term-fg-bright)] mb-1">
                CROSS-ASSET PEARSON RETURN CORRELATION MATRIX (LIVE 1H CLOSES)
              </div>
              <table className="w-full text-[10px]">
                <thead>
                  <tr className="text-[var(--term-fg-muted)]">
                    <th className="text-left py-0.5">ASSET</th>
                    {corrData.symbols.map((s) => (
                      <th key={s} className="text-right px-2 py-0.5">{s}</th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {corrData.symbols.map((rowSym) => (
                    <tr key={rowSym} className="border-t border-[var(--term-border)]/40">
                      <td className="font-semibold py-0.5">{rowSym}</td>
                      {corrData.symbols.map((colSym) => {
                        const v = corrData.matrix[rowSym]?.[colSym];
                        const tone =
                          v === null || v === undefined
                            ? 'text-[var(--term-fg-muted)]'
                            : v > 0.6
                            ? 'text-[var(--term-up)]'
                            : v < -0.3
                            ? 'text-[var(--term-down)]'
                            : 'text-[var(--term-fg)]';
                        return (
                          <td key={colSym} className={`text-right px-2 py-0.5 ${tone}`}>
                            {v !== null && v !== undefined ? v.toFixed(2) : '--'}
                          </td>
                        );
                      })}
                    </tr>
                  ))}
                </tbody>
              </table>
              <div className="mt-1 text-[10px] text-[var(--term-fg-muted)]">{corrData.disclaimer}</div>
            </div>
          )}
        </div>
      )}

      {/* TAB 3: AI TRADING BOTS & 14-ALGORITHM PREDICTION ENGINE */}
      {activeTab === 'BOTS' && (
        <AiBotCommandCenter
          selectedSymbol={selectedSymbol}
          selectedTimeframe={selectedTimeframe}
          instruments={instruments}
          bots={bots}
          orders={orders}
          positions={portfolio?.positions ?? []}
          riskPolicy={riskPolicy}
          strictAscii={strictAscii}
          onCreateBot={onCreateBot}
          onBotAction={onBotAction}
          onDeleteBot={onDeleteBot}
          onDeployBotFleet={onDeployBotFleet}
          onTickBots={onTickBots}
          onExecutePredictedTrade={onExecutePredictedTrade}
        />
      )}

      {/* TAB 4: RISK ENGINE, BLACKOUT WINDOW, OPERATOR RBAC & AUDIT LOG */}
      {activeTab === 'RISK' && (
        <div className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-[var(--term-border)] text-xs">
          <div className="lg:col-span-5 p-3 space-y-2.5 bg-[var(--term-bg)]/50">
            <h3 className="text-[11px] font-bold text-[var(--term-fg-bright)]">
              CENTRALIZED PRE-TRADE RISK ENGINE
            </h3>

            <div className="flex flex-wrap gap-1.5">
              <button
                type="button"
                onClick={() => onUpdateRisk({ killSwitchActive: !riskPolicy?.killSwitchActive })}
                className={`inline-flex items-center gap-1 border px-2 py-1 text-[10px] font-bold cursor-pointer ${
                  riskPolicy?.killSwitchActive
                    ? 'rounded-md border-[var(--term-down)] bg-[var(--term-down)] text-[var(--term-down-fg)]'
                    : 'rounded-md border-[var(--term-down)] text-[var(--term-down)] hover:bg-[var(--term-down)] hover:text-[var(--term-down-fg)]'
                }`}
              >
                <ShieldAlert className="h-3 w-3" aria-hidden="true" />
                {riskPolicy?.killSwitchActive ? 'RESET KILL SWITCH' : 'ACTIVATE KILL SWITCH'}
              </button>

              <button
                type="button"
                onClick={() => onUpdateRisk({ freezeNewPositions: !riskPolicy?.freezeNewPositions })}
                className={`border px-2 py-1 text-[10px] cursor-pointer ${
                  riskPolicy?.freezeNewPositions
                    ? 'rounded-md border-[var(--term-warn)] bg-[var(--term-warn)] text-[var(--term-warn-fg)] font-bold'
                    : 'border-[var(--term-border-strong)] text-[var(--term-fg)]'
                }`}
              >
                FREEZE NEW: {riskPolicy?.freezeNewPositions ? 'ON' : 'OFF'}
              </button>

              <button
                type="button"
                onClick={() => onUpdateRisk({ reduceOnlyMode: !riskPolicy?.reduceOnlyMode })}
                className={`border px-2 py-1 text-[10px] cursor-pointer ${
                  riskPolicy?.reduceOnlyMode
                    ? 'rounded-md border-[var(--term-warn)] bg-[var(--term-warn)] text-[var(--term-warn-fg)] font-bold'
                    : 'border-[var(--term-border-strong)] text-[var(--term-fg)]'
                }`}
              >
                REDUCE-ONLY: {riskPolicy?.reduceOnlyMode ? 'ON' : 'OFF'}
              </button>

              <button
                type="button"
                onClick={() => onUpdateRisk({ blackoutWindowEnabled: !riskPolicy?.blackoutWindowEnabled })}
                className={`border px-2 py-1 text-[10px] cursor-pointer ${
                  riskPolicy?.blackoutWindowEnabled
                    ? 'border-[var(--term-info)] bg-[var(--term-surface-alt)] text-[var(--term-info)] font-bold'
                    : 'border-[var(--term-border-strong)] text-[var(--term-fg-muted)]'
                }`}
              >
                MACRO BLACKOUT (±{riskPolicy?.blackoutMinutesBeforeAfter ?? 30}m):{' '}
                {riskPolicy?.blackoutWindowEnabled ? 'ON' : 'OFF'}
              </button>
            </div>

            <div className="grid grid-cols-3 gap-2 pt-1">
              <label className="space-y-0.5">
                <span className="block text-[9px] text-[var(--term-fg-muted)]">MAX ORDER ($)</span>
                <input
                  type="number"
                  value={maxNotional}
                  onChange={(e) => setMaxNotionalDraft(e.target.value)}
                  className="w-full bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-1 text-[11px]"
                />
              </label>
              <label className="space-y-0.5">
                <span className="block text-[9px] text-[var(--term-fg-muted)]">MAX CONC (%)</span>
                <input
                  type="number"
                  value={maxConc}
                  onChange={(e) => setMaxConcDraft(e.target.value)}
                  className="w-full bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-1 text-[11px]"
                />
              </label>
              <label className="space-y-0.5">
                <span className="block text-[9px] text-[var(--term-fg-muted)]">DAILY LOSS (%)</span>
                <input
                  type="number"
                  value={maxDailyLoss}
                  onChange={(e) => setMaxDailyLossDraft(e.target.value)}
                  className="w-full bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-1 text-[11px]"
                />
              </label>
            </div>

            <div className="flex items-center justify-between gap-2 pt-1">
              <button
                type="button"
                onClick={() =>
                  onUpdateRisk({
                    maxOrderNotionalUsd: Number(maxNotional) || 25000,
                    maxPositionConcentrationPct: Number(maxConc) || 35,
                    maxDailyLossPct: Number(maxDailyLoss) || 5,
                  })
                }
                className="rounded-md border border-[var(--term-accent)] bg-[var(--term-surface-alt)] px-3 py-1 text-[10px] font-bold hover:bg-[var(--term-accent)] hover:text-[var(--term-accent-fg)] transition-colors cursor-pointer"
              >
                APPLY RISK LIMITS
              </button>
              <button
                type="button"
                onClick={onResetPaperAccount}
                className="inline-flex items-center gap-1 border border-[var(--term-border)] px-2 py-1 text-[10px] text-[var(--term-fg-muted)] hover:text-[var(--term-down)] hover:border-[var(--term-down)] cursor-pointer"
              >
                <RefreshCw className="h-3 w-3" aria-hidden="true" />
                RESET PAPER LEDGER
              </button>
            </div>

            {/* Operator RBAC & First-Run Admin Claim */}
            <RbacAuthPanel
              authStatus={authStatus}
              onClaimAdmin={onClaimAdmin}
              onLogin={onLogin}
              onLogout={onLogout}
              onToggleRbac={onToggleRbac}
            />
          </div>

          {/* Immutable Audit Log */}
          <div className="lg:col-span-7 p-3 space-y-1.5">
            <h3 className="text-[11px] font-bold text-[var(--term-fg-bright)]">
              SQLITE AUDIT TRAIL &amp; RISK EVENTS [{auditLog.length}]
            </h3>
            <div className="max-h-[295px] overflow-y-auto border border-[var(--term-border)] bg-[var(--term-bg)] divide-y divide-[var(--term-border)]/40 text-[10px]">
              {auditLog.map((rec) => (
                <div key={rec.id} className="px-2 py-1 flex items-start gap-2">
                  <span className="text-[var(--term-fg-muted)] shrink-0">
                    {new Date(rec.timestamp).toISOString().slice(11, 19)}Z
                  </span>
                  <span
                    className={`font-bold shrink-0 w-16 ${
                      rec.status === 'OK'
                        ? 'text-[var(--term-up)]'
                        : rec.status === 'BLOCKED' || rec.status === 'ERROR'
                        ? 'text-[var(--term-down)]'
                        : 'text-[var(--term-warn)]'
                    }`}
                  >
                    [{rec.status}]
                  </span>
                  <span className="text-[var(--term-info)] shrink-0 w-20">{rec.category}</span>
                  <span className="text-[var(--term-fg)] break-words">{rec.details}</span>
                </div>
              ))}
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
