import crypto from 'node:crypto';
import Decimal from 'decimal.js';
import type {
  AuditRecord,
  CashLedgerEntry,
  CustomStrategyRecord,
  MarketQuote,
  OrderIntent,
  OrderSide,
  OrderType,
  PaperOrder,
  PaperPosition,
  PortfolioAttributionRow,
  PortfolioSnapshotPoint,
  PortfolioState,
  RiskPolicy,
  StrategyId,
  TimeInForce,
  Timeframe,
  TradingBot,
} from '../types';
import { findInstrument } from '../market/instruments';
import { RECOMMENDED_BOT_FLEET } from '../quant/algo-predictor';
import {
  dbDeleteCustomStrategy,
  dbGetKv,
  dbInsertAudit,
  dbInsertCashLedger,
  dbListCustomStrategies,
  dbListPortfolioSnapshots,
  dbRecordPortfolioSnapshot,
  dbResetPaperTables,
  dbSaveCustomStrategy,
  dbSetKv,
  dbUpsertOrder,
} from './db';
import { DEFAULT_RISK_POLICY, evaluatePreTradeRisk } from './risk';
import { shouldRollTradingDay } from './market-time';

const INITIAL_CAPITAL_USD = 100_000;
const PAPER_FEE_BPS = 4;
const PAPER_SLIPPAGE_BPS = 3;

export interface PersistedEngineState {
  startingCapitalUsd: number;
  netDepositsUsd: number;
  cashBalanceUsd: number;
  realizedPnlUsd: number;
  totalFeesUsd: number;
  peakEquityUsd: number;
  dailyStartEquityUsd: number;
  dailyStartAt: number;
  positions: PaperPosition[];
  intents: OrderIntent[];
  orders: PaperOrder[];
  cashLedger: CashLedgerEntry[];
  bots: TradingBot[];
  riskPolicy: RiskPolicy;
  auditLog: AuditRecord[];
  lastSnapshotAt: number;
  updatedAt: number;
}

function d(n: number): Decimal {
  return new Decimal(Number.isFinite(n) ? n : 0);
}

function createInitialState(): PersistedEngineState {
  const now = Date.now();
  const initLedger: CashLedgerEntry = {
    id: 'LEDGER-INIT',
    timestamp: now,
    type: 'INITIAL_CAPITAL',
    amountUsd: INITIAL_CAPITAL_USD,
    balanceAfterUsd: INITIAL_CAPITAL_USD,
    referenceId: 'PAPER-GENESIS',
    note: 'Initial virtual paper trading capital allocation (USD)',
  };
  const initAudit: AuditRecord = {
    id: `AUD-${now.toString(36).toUpperCase()}`,
    timestamp: now,
    category: 'SYSTEM',
    action: 'ENGINE_BOOT',
    actor: 'SYSTEM',
    status: 'OK',
    details: 'QUANT//OS SQLite Paper OMS initialized ($100,000.00 virtual USD, decimal.js accounting). Live trading hard-locked.',
  };

  return {
    startingCapitalUsd: INITIAL_CAPITAL_USD,
    netDepositsUsd: 0,
    cashBalanceUsd: INITIAL_CAPITAL_USD,
    realizedPnlUsd: 0,
    totalFeesUsd: 0,
    peakEquityUsd: INITIAL_CAPITAL_USD,
    dailyStartEquityUsd: INITIAL_CAPITAL_USD,
    dailyStartAt: now,
    positions: [],
    intents: [],
    orders: [],
    cashLedger: [initLedger],
    bots: [
      {
        id: 'BOT-MOMENTUM-01',
        name: 'btc-ema-crossover',
        strategyId: 'ema_crossover',
        symbol: 'BTC/USD',
        timeframe: '15m',
        mode: 'PAPER',
        allocatedCapitalUsd: 15_000,
        riskPerTradePct: 0.5,
        stopLossAtrMult: 2.0,
        status: 'PAUSED',
        lastSignal: 'HOLD',
        lastEvaluatedAt: null,
        lastPrice: null,
        tradesExecuted: 0,
        realizedPnlUsd: 0,
        heartbeatAt: now,
        logs: [
          {
            time: now,
            level: 'INFO',
            message: 'Initialized in PAPER mode (PAUSED). Start bot to evaluate live Hyperliquid candles.',
          },
        ],
        createdAt: now,
      },
      {
        id: 'BOT-MEANREV-02',
        name: 'eth-rsi-reversion',
        strategyId: 'rsi_mean_reversion',
        symbol: 'ETH/USD',
        timeframe: '15m',
        mode: 'PAPER',
        allocatedCapitalUsd: 10_000,
        riskPerTradePct: 0.5,
        stopLossAtrMult: 1.8,
        status: 'PAUSED',
        lastSignal: 'HOLD',
        lastEvaluatedAt: null,
        lastPrice: null,
        tradesExecuted: 0,
        realizedPnlUsd: 0,
        heartbeatAt: now,
        logs: [
          {
            time: now,
            level: 'INFO',
            message: 'Initialized in PAPER mode (PAUSED). Awaiting explicit start command.',
          },
        ],
        createdAt: now,
      },
    ],
    riskPolicy: { ...DEFAULT_RISK_POLICY },
    auditLog: [initAudit],
    lastSnapshotAt: now,
    updatedAt: now,
  };
}

const globalStore = globalThis as unknown as { __quantOsState?: PersistedEngineState };

function hydrateState(parsed: PersistedEngineState): PersistedEngineState {
  return {
    ...parsed,
    netDepositsUsd: typeof parsed.netDepositsUsd === 'number' ? parsed.netDepositsUsd : 0,
    // Legacy states persisted before the day-roll fix have no dailyStartAt.
    // Epoch marks the roll as due, so the first snapshot replaces the
    // since-inception baseline with current equity immediately.
    dailyStartAt: typeof parsed.dailyStartAt === 'number' ? parsed.dailyStartAt : 0,
    lastSnapshotAt: typeof parsed.lastSnapshotAt === 'number' ? parsed.lastSnapshotAt : Date.now(),
    riskPolicy: {
      ...DEFAULT_RISK_POLICY,
      ...parsed.riskPolicy,
      liveTradingLocked: true, // Enforce hard lock on every load
    },
  };
}

function loadState(): PersistedEngineState {
  if (globalStore.__quantOsState) return globalStore.__quantOsState;
  try {
    const saved = dbGetKv<PersistedEngineState>('engine_state_v2');
    if (saved && typeof saved.cashBalanceUsd === 'number' && saved.riskPolicy) {
      const hydrated = hydrateState(saved);
      globalStore.__quantOsState = hydrated;
      return hydrated;
    }
  } catch {
    // Fall back to fresh paper state
  }
  const fresh = createInitialState();
  globalStore.__quantOsState = fresh;
  saveState(fresh);
  try {
    dbInsertCashLedger(fresh.cashLedger[0]);
    dbInsertAudit(fresh.auditLog[0]);
    dbRecordPortfolioSnapshot({
      time: fresh.updatedAt,
      equity: INITIAL_CAPITAL_USD,
      cashUsd: INITIAL_CAPITAL_USD,
      drawdownPct: 0,
    });
  } catch {
    // Non-fatal in read-only environments
  }
  return fresh;
}

function saveState(state: PersistedEngineState): void {
  state.updatedAt = Date.now();
  globalStore.__quantOsState = state;
  try {
    dbSetKv('engine_state_v2', state);
  } catch {
    // Non-fatal in read-only environments
  }
}

export function appendAudit(
  state: PersistedEngineState,
  category: AuditRecord['category'],
  action: string,
  actor: AuditRecord['actor'],
  status: AuditRecord['status'],
  details: string,
  persist = true
): void {
  const rec: AuditRecord = {
    id: `AUD-${crypto.randomBytes(3).toString('hex').toUpperCase()}`,
    timestamp: Date.now(),
    category,
    action,
    actor,
    status,
    details,
  };
  state.auditLog.unshift(rec);
  if (state.auditLog.length > 200) {
    state.auditLog = state.auditLog.slice(0, 200);
  }
  if (persist) {
    try {
      dbInsertAudit(rec);
    } catch {
      // Ignore DB write error in read-only fs
    }
  }
}

/**
 * Applies the UTC trading-day roll when due: snapshots current equity as the
 * new daily-loss baseline, stamps dailyStartAt, and appends one DAY_ROLLED
 * audit record. Returns true when the baseline moved so callers can persist
 * and recompute portfolio views (dailyPnlPct reads the baseline).
 * Guarded by shouldRollTradingDay, so a UTC day is rolled at most once here.
 */
export function rollTradingDayIfNeeded(
  state: PersistedEngineState,
  equityUsd: number,
  nowMs: number = Date.now(),
  persistAudit = true
): boolean {
  if (!shouldRollTradingDay(state.dailyStartAt, nowMs)) return false;

  const previousBaselineUsd = state.dailyStartEquityUsd;
  // Floor at zero: a non-positive baseline would invert the daily PnL
  // percentage. A busted account is caught by the max-drawdown breaker.
  state.dailyStartEquityUsd = Number.isFinite(equityUsd)
    ? Math.max(0, equityUsd)
    : previousBaselineUsd;
  state.dailyStartAt = nowMs;

  appendAudit(
    state,
    'RISK',
    'DAY_ROLLED',
    'SYSTEM',
    'OK',
    `UTC trading day ${new Date(nowMs).toISOString().slice(0, 10)}: daily-loss baseline reset from $${previousBaselineUsd.toFixed(
      2
    )} to $${state.dailyStartEquityUsd.toFixed(2)} equity.`,
    persistAudit
  );
  return true;
}

function applyPaperFill(
  state: PersistedEngineState,
  params: {
    symbol: string;
    side: OrderSide;
    qty: number;
    fillPrice: number;
    feeUsd: number;
    orderId: string;
    botId?: string;
    stopLossPrice?: number;
    takeProfitPrice?: number;
    pricePrecision: number;
    noteSuffix?: string;
  }
): { realizedDelta: number } {
  const now = Date.now();
  const notionalDec = d(params.qty).mul(params.fillPrice);
  const feeDec = d(params.feeUsd);
  const existingIdx = state.positions.findIndex((p) => p.symbol === params.symbol);
  let realizedDelta = 0;

  if (params.side === 'BUY') {
    state.cashBalanceUsd = d(state.cashBalanceUsd).sub(notionalDec).sub(feeDec).toDecimalPlaces(6).toNumber();
    state.totalFeesUsd = d(state.totalFeesUsd).add(feeDec).toDecimalPlaces(6).toNumber();

    if (existingIdx >= 0) {
      const pos = state.positions[existingIdx];
      const newQtyDec = d(pos.qty).add(params.qty);
      const newAvgDec = d(pos.qty).mul(pos.avgEntryPrice).add(notionalDec).div(newQtyDec);
      state.positions[existingIdx] = {
        ...pos,
        qty: newQtyDec.toDecimalPlaces(8).toNumber(),
        avgEntryPrice: newAvgDec.toDecimalPlaces(6).toNumber(),
        markPrice: params.fillPrice,
        feesPaidUsd: d(pos.feesPaidUsd).add(feeDec).toDecimalPlaces(6).toNumber(),
        stopLossPrice: params.stopLossPrice ?? pos.stopLossPrice,
        takeProfitPrice: params.takeProfitPrice ?? pos.takeProfitPrice,
        botId: params.botId ?? pos.botId,
        updatedAt: now,
      };
    } else {
      state.positions.push({
        symbol: params.symbol,
        qty: d(params.qty).toDecimalPlaces(8).toNumber(),
        avgEntryPrice: params.fillPrice,
        markPrice: params.fillPrice,
        marketValueUsd: notionalDec.toDecimalPlaces(4).toNumber(),
        unrealizedPnlUsd: 0,
        unrealizedPnlPct: 0,
        realizedPnlUsd: 0,
        feesPaidUsd: feeDec.toDecimalPlaces(6).toNumber(),
        stopLossPrice: params.stopLossPrice,
        takeProfitPrice: params.takeProfitPrice,
        botId: params.botId,
        openedAt: now,
        updatedAt: now,
      });
    }
  } else {
    state.cashBalanceUsd = d(state.cashBalanceUsd).add(notionalDec).sub(feeDec).toDecimalPlaces(6).toNumber();
    state.totalFeesUsd = d(state.totalFeesUsd).add(feeDec).toDecimalPlaces(6).toNumber();

    if (existingIdx >= 0) {
      const pos = state.positions[existingIdx];
      const closedQty = Math.min(pos.qty, params.qty);
      const realDec = d(params.fillPrice).sub(pos.avgEntryPrice).mul(closedQty).sub(feeDec);
      realizedDelta = realDec.toDecimalPlaces(6).toNumber();
      state.realizedPnlUsd = d(state.realizedPnlUsd).add(realDec).toDecimalPlaces(6).toNumber();

      const remDec = d(pos.qty).sub(params.qty);
      if (remDec.lte(1e-8)) {
        state.positions.splice(existingIdx, 1);
      } else {
        state.positions[existingIdx] = {
          ...pos,
          qty: remDec.toDecimalPlaces(8).toNumber(),
          markPrice: params.fillPrice,
          realizedPnlUsd: d(pos.realizedPnlUsd).add(realDec).toDecimalPlaces(6).toNumber(),
          feesPaidUsd: d(pos.feesPaidUsd).add(feeDec).toDecimalPlaces(6).toNumber(),
          updatedAt: now,
        };
      }
    }
  }

  const ledgerEntry: CashLedgerEntry = {
    id: `LED-${crypto.randomBytes(3).toString('hex').toUpperCase()}`,
    timestamp: now,
    type: 'TRADE_FILL',
    symbol: params.symbol,
    amountUsd:
      params.side === 'BUY'
        ? notionalDec.add(feeDec).neg().toDecimalPlaces(4).toNumber()
        : notionalDec.sub(feeDec).toDecimalPlaces(4).toNumber(),
    balanceAfterUsd: state.cashBalanceUsd,
    referenceId: params.orderId,
    note: `${params.side} ${params.qty} ${params.symbol} @ ${params.fillPrice.toFixed(
      params.pricePrecision
    )} (fee $${params.feeUsd.toFixed(2)})${params.noteSuffix ? ` ${params.noteSuffix}` : ''}`,
  };
  state.cashLedger.unshift(ledgerEntry);
  if (state.cashLedger.length > 120) state.cashLedger = state.cashLedger.slice(0, 120);
  try {
    dbInsertCashLedger(ledgerEntry);
  } catch {
    // ignore
  }

  if (params.botId) {
    const bot = state.bots.find((b) => b.id === params.botId);
    if (bot) {
      bot.tradesExecuted += 1;
      bot.realizedPnlUsd = d(bot.realizedPnlUsd).add(realizedDelta).toDecimalPlaces(4).toNumber();
      if (params.side === 'SELL') {
        if (realizedDelta > 0) bot.winCount = (bot.winCount ?? 0) + 1;
        else if (realizedDelta < 0) bot.lossCount = (bot.lossCount ?? 0) + 1;
      }
      bot.logs.unshift({
        time: now,
        level: 'ORDER',
        message: `FILLED ${params.side} ${params.qty} ${params.symbol} @ ${params.fillPrice.toFixed(
          params.pricePrecision
        )} (${params.orderId})`,
      });
    }
  }

  return { realizedDelta };
}

/**
 * Evaluates working LIMIT / STOP_LOSS / STOP_LIMIT orders AND active position BRACKET SL/TP levels
 * against genuine live market quotes.
 */
export function reconcileWorkingOrders(
  state: PersistedEngineState,
  quotesMap?: Map<string, MarketQuote>
): boolean {
  if (!quotesMap || quotesMap.size === 0) return false;
  let mutated = false;
  const now = Date.now();

  // 1. Check working conditional orders (LIMIT, STOP_LOSS, STOP_LIMIT)
  for (const order of state.orders) {
    if (order.status !== 'SUBMITTED' && order.status !== 'ACKNOWLEDGED') continue;
    const quote = quotesMap.get(order.symbol);
    if (!quote || quote.price === null || quote.price <= 0) continue;
    const inst = findInstrument(order.symbol);
    if (!inst) continue;

    const px = quote.price;
    let shouldFill = false;
    let execPrice = px;

    if (order.orderType === 'LIMIT') {
      if (order.side === 'BUY' && px <= order.requestedPrice) {
        shouldFill = true;
        execPrice = Math.min(px, order.requestedPrice);
      } else if (order.side === 'SELL' && px >= order.requestedPrice) {
        shouldFill = true;
        execPrice = Math.max(px, order.requestedPrice);
      }
    } else if (order.orderType === 'STOP_LOSS') {
      const trig = order.stopPrice ?? order.requestedPrice;
      if (order.side === 'SELL' && px <= trig) {
        shouldFill = true;
        execPrice = d(px).mul(1 - PAPER_SLIPPAGE_BPS / 10_000).toNumber();
      } else if (order.side === 'BUY' && px >= trig) {
        shouldFill = true;
        execPrice = d(px).mul(1 + PAPER_SLIPPAGE_BPS / 10_000).toNumber();
      }
    } else if (order.orderType === 'STOP_LIMIT') {
      const trig = order.stopPrice ?? order.requestedPrice;
      const lim = order.requestedPrice;
      if (order.side === 'SELL' && px <= trig && px >= lim) {
        shouldFill = true;
        execPrice = px;
      } else if (order.side === 'BUY' && px >= trig && px <= lim) {
        shouldFill = true;
        execPrice = px;
      }
    }

    if (shouldFill) {
      const feeUsd = d(order.qty).mul(execPrice).mul(PAPER_FEE_BPS / 10_000).toDecimalPlaces(6).toNumber();
      const slippageUsd = d(execPrice).sub(px).abs().mul(order.qty).toDecimalPlaces(6).toNumber();
      const { realizedDelta } = applyPaperFill(state, {
        symbol: order.symbol,
        side: order.side,
        qty: order.qty,
        fillPrice: execPrice,
        feeUsd,
        orderId: order.id,
        botId: order.botId,
        stopLossPrice: order.stopLossPrice,
        takeProfitPrice: order.takeProfitPrice,
        pricePrecision: inst.pricePrecision,
        noteSuffix: `[${order.orderType} TRIGGERED]`,
      });
      order.status = 'FILLED';
      order.filledQty = order.qty;
      order.fillPrice = execPrice;
      order.feeUsd = feeUsd;
      order.slippageUsd = slippageUsd;
      if (order.side === 'SELL') {
        order.realizedPnlUsd = realizedDelta;
        order.exitReason = `${order.orderType}_TRIGGER`;
      }
      order.updatedAt = now;
      try {
        dbUpsertOrder(order);
      } catch {
        // ignore
      }
      appendAudit(
        state,
        'ORDER',
        `${order.orderType}_TRIGGERED_FILL`,
        'SYSTEM',
        'OK',
        `${order.id} triggered @ ${execPrice.toFixed(inst.pricePrecision)} (${quote.provider})`
      );
      mutated = true;
    }
  }

  // 2. Check open position BRACKET Stop-Loss / Take-Profit triggers
  for (const pos of [...state.positions]) {
    if (pos.qty <= 0) continue;
    const quote = quotesMap.get(pos.symbol);
    if (!quote || quote.price === null) continue;
    const inst = findInstrument(pos.symbol);
    if (!inst) continue;

    const hitSl = pos.stopLossPrice !== undefined && quote.price <= pos.stopLossPrice;
    const hitTp = pos.takeProfitPrice !== undefined && quote.price >= pos.takeProfitPrice;
    if (!hitSl && !hitTp) continue;

    const fillPrice = hitSl
      ? d(quote.price).mul(1 - PAPER_SLIPPAGE_BPS / 10_000).toNumber()
      : quote.price;
    const feeUsd = d(pos.qty).mul(fillPrice).mul(PAPER_FEE_BPS / 10_000).toDecimalPlaces(6).toNumber();
    const orderId = `ORD-${crypto.randomBytes(3).toString('hex').toUpperCase()}`;
    const triggerLabel = hitSl ? 'BRACKET_SL' : 'BRACKET_TP';

    const { realizedDelta } = applyPaperFill(state, {
      symbol: pos.symbol,
      side: 'SELL',
      qty: pos.qty,
      fillPrice,
      feeUsd,
      orderId,
      botId: pos.botId,
      pricePrecision: inst.pricePrecision,
      noteSuffix: `[${triggerLabel}]`,
    });

    const exitOrder: PaperOrder = {
      id: orderId,
      intentId: triggerLabel,
      clientOrderId: `CL-${triggerLabel}-${crypto.randomBytes(2).toString('hex').toUpperCase()}`,
      symbol: pos.symbol,
      side: 'SELL',
      orderType: hitSl ? 'STOP_LOSS' : 'LIMIT',
      timeInForce: 'GTC',
      qty: pos.qty,
      filledQty: pos.qty,
      requestedPrice: hitSl ? pos.stopLossPrice! : pos.takeProfitPrice!,
      fillPrice,
      feeUsd,
      slippageUsd: hitSl ? d(quote.price).sub(fillPrice).abs().mul(pos.qty).toNumber() : 0,
      status: 'FILLED',
      mode: 'PAPER',
      provider: quote.provider,
      botId: pos.botId,
      reduceOnly: true,
      realizedPnlUsd: realizedDelta,
      exitReason: triggerLabel,
      createdAt: now,
      updatedAt: now,
    };
    state.orders.unshift(exitOrder);
    try {
      dbUpsertOrder(exitOrder);
    } catch {
      // ignore
    }
    appendAudit(
      state,
      'ORDER',
      `${triggerLabel}_FILLED`,
      'SYSTEM',
      'OK',
      `${orderId} closed ${pos.qty} ${pos.symbol} via ${triggerLabel} @ ${fillPrice.toFixed(inst.pricePrecision)}`
    );
    mutated = true;
  }

  return mutated;
}

export function computePortfolioView(
  state: PersistedEngineState,
  quotesMap?: Map<string, MarketQuote>,
  recordSnapshot = false
): PortfolioState {
  let positionsValueDec = new Decimal(0);
  let unrealizedPnlDec = new Decimal(0);

  const updatedPositions: PaperPosition[] = state.positions.map((pos) => {
    const liveQuote = quotesMap?.get(pos.symbol);
    const markPrice = liveQuote?.price ?? pos.markPrice;
    const mvDec = d(pos.qty).mul(markPrice);
    const basisDec = d(pos.qty).mul(pos.avgEntryPrice);
    const uPnlDec = mvDec.sub(basisDec);
    const uPnlPct = basisDec.isZero() ? 0 : uPnlDec.div(basisDec.abs()).mul(100).toNumber();

    positionsValueDec = positionsValueDec.add(mvDec);
    unrealizedPnlDec = unrealizedPnlDec.add(uPnlDec);

    return {
      ...pos,
      markPrice,
      marketValueUsd: mvDec.toDecimalPlaces(4).toNumber(),
      unrealizedPnlUsd: uPnlDec.toDecimalPlaces(4).toNumber(),
      unrealizedPnlPct: Number(uPnlPct.toFixed(4)),
      updatedAt: liveQuote ? liveQuote.receivedAt : pos.updatedAt,
    };
  });

  state.positions = updatedPositions;
  const equityDec = d(state.cashBalanceUsd).add(positionsValueDec);
  const equityUsd = equityDec.toDecimalPlaces(4).toNumber();
  if (equityUsd > state.peakEquityUsd) {
    state.peakEquityUsd = equityUsd;
  }
  const drawdownPct =
    state.peakEquityUsd > 0
      ? Math.max(0, d(state.peakEquityUsd).sub(equityDec).div(state.peakEquityUsd).mul(100).toNumber())
      : 0;
  const dailyPnlPct =
    state.dailyStartEquityUsd > 0
      ? equityDec.sub(state.dailyStartEquityUsd).div(state.dailyStartEquityUsd).mul(100).toNumber()
      : 0;
  const leverage = equityUsd > 0 ? positionsValueDec.abs().div(equityDec).toNumber() : 0;

  // Record periodic equity snapshot in SQLite (every 60s or on forced event)
  const now = Date.now();
  if (recordSnapshot || now - state.lastSnapshotAt >= 60_000) {
    state.lastSnapshotAt = now;
    try {
      dbRecordPortfolioSnapshot({
        time: now,
        equity: equityUsd,
        cashUsd: state.cashBalanceUsd,
        drawdownPct,
      });
    } catch {
      // ignore
    }
  }

  let equityHistory: PortfolioSnapshotPoint[] = [];
  try {
    equityHistory = dbListPortfolioSnapshots(90);
  } catch {
    equityHistory = [{ time: now, equity: equityUsd, cashUsd: state.cashBalanceUsd, drawdownPct }];
  }
  if (equityHistory.length === 0) {
    equityHistory = [{ time: now, equity: equityUsd, cashUsd: state.cashBalanceUsd, drawdownPct }];
  }

  // Build per-asset attribution across active positions & filled orders
  const attrMap = new Map<string, PortfolioAttributionRow>();
  for (const pos of updatedPositions) {
    const inst = findInstrument(pos.symbol);
    attrMap.set(pos.symbol, {
      symbol: pos.symbol,
      assetClass: inst?.assetClass ?? 'CRYPTO',
      provider: inst?.provider ?? 'HYPERLIQUID',
      marketValueUsd: pos.marketValueUsd,
      weightPct: equityUsd > 0 ? (pos.marketValueUsd / equityUsd) * 100 : 0,
      realizedPnlUsd: pos.realizedPnlUsd,
      unrealizedPnlUsd: pos.unrealizedPnlUsd,
      feesUsd: pos.feesPaidUsd,
      netContributionUsd: d(pos.realizedPnlUsd).add(pos.unrealizedPnlUsd).toDecimalPlaces(4).toNumber(),
    });
  }
  for (const ord of state.orders) {
    if (ord.status !== 'FILLED') continue;
    if (!attrMap.has(ord.symbol)) {
      const inst = findInstrument(ord.symbol);
      attrMap.set(ord.symbol, {
        symbol: ord.symbol,
        assetClass: inst?.assetClass ?? 'CRYPTO',
        provider: ord.provider,
        marketValueUsd: 0,
        weightPct: 0,
        realizedPnlUsd: 0,
        unrealizedPnlUsd: 0,
        feesUsd: ord.feeUsd,
        netContributionUsd: -ord.feeUsd,
      });
    }
  }

  return {
    mode: 'PAPER',
    startingCapitalUsd: state.startingCapitalUsd,
    netDepositsUsd: state.netDepositsUsd,
    cashBalanceUsd: state.cashBalanceUsd,
    lockedMarginUsd: 0,
    equityUsd,
    realizedPnlUsd: state.realizedPnlUsd,
    unrealizedPnlUsd: unrealizedPnlDec.toDecimalPlaces(4).toNumber(),
    totalFeesUsd: state.totalFeesUsd,
    peakEquityUsd: state.peakEquityUsd,
    drawdownPct,
    dailyStartEquityUsd: state.dailyStartEquityUsd,
    dailyPnlPct,
    leverage,
    positions: updatedPositions,
    equityHistory,
    attribution: Array.from(attrMap.values()).sort(
      (a, b) => Math.abs(b.marketValueUsd) - Math.abs(a.marketValueUsd)
    ),
    openOrdersCount: state.orders.filter(
      (o) => o.status === 'SUBMITTED' || o.status === 'ACKNOWLEDGED' || o.status === 'PARTIALLY_FILLED'
    ).length,
    filledOrdersCount: state.orders.filter((o) => o.status === 'FILLED').length,
    updatedAt: now,
  };
}

export function getEngineSnapshot(quotesMap?: Map<string, MarketQuote>) {
  const state = loadState();
  const reconciled = reconcileWorkingOrders(state, quotesMap);
  let portfolio = computePortfolioView(state, quotesMap, reconciled);
  // Only roll against live marks. A quote-less snapshot (calendar, bot metrics)
  // would otherwise stamp the new day's baseline from stale position marks.
  const hasQuotes = quotesMap instanceof Map && quotesMap.size > 0;
  const rolled = hasQuotes ? rollTradingDayIfNeeded(state, portfolio.equityUsd) : false;
  if (rolled) {
    portfolio = computePortfolioView(state, quotesMap);
  }
  if (reconciled || rolled) {
    saveState(state);
  }
  let customStrategies: CustomStrategyRecord[] = [];
  try {
    customStrategies = dbListCustomStrategies();
  } catch {
    customStrategies = [];
  }
  return {
    portfolio,
    riskPolicy: state.riskPolicy,
    orders: state.orders.slice(0, 60),
    intents: state.intents.slice(0, 25),
    cashLedger: state.cashLedger.slice(0, 60),
    bots: state.bots,
    auditLog: state.auditLog.slice(0, 90),
    customStrategies,
  };
}

export function createOrderIntent(params: {
  symbol: string;
  side: OrderSide;
  orderType: OrderType;
  timeInForce?: TimeInForce;
  qty: number;
  limitPrice?: number;
  stopPrice?: number;
  stopLossPrice?: number;
  takeProfitPrice?: number;
  twapSlices?: number;
  reduceOnly?: boolean;
  quote: MarketQuote;
  spreadBps: number | null;
  botId?: string;
  quotesMap?: Map<string, MarketQuote>;
}): OrderIntent {
  const state = loadState();
  const instrument = findInstrument(params.symbol);
  if (!instrument) {
    throw new Error(`Instrument not found in registry: ${params.symbol}`);
  }

  const refPrice =
    (params.orderType === 'LIMIT' || params.orderType === 'STOP_LIMIT') && params.limitPrice
      ? params.limitPrice
      : params.orderType === 'STOP_LOSS' && params.stopPrice
      ? params.stopPrice
      : params.quote.price ?? 0;

  let portfolio = computePortfolioView(state, params.quotesMap);
  if (rollTradingDayIfNeeded(state, portfolio.equityUsd)) {
    // Recompute so dailyPnlPct passed to the risk engine uses the new baseline.
    portfolio = computePortfolioView(state, params.quotesMap);
  }
  const riskEvaluation = evaluatePreTradeRisk({
    instrument,
    quote: params.quote,
    side: params.side,
    qty: params.qty,
    orderPrice: refPrice,
    spreadBps: params.spreadBps,
    reduceOnly: Boolean(params.reduceOnly),
    requestedMode: 'PAPER',
    portfolio,
    policy: state.riskPolicy,
  });

  // Extra validation for conditional/bracket parameters
  if (params.orderType === 'STOP_LOSS' && (!params.stopPrice || params.stopPrice <= 0)) {
    riskEvaluation.approved = false;
    riskEvaluation.blockedReasons.push('STOP_LOSS order requires a positive stop trigger price.');
  }
  if (params.orderType === 'STOP_LIMIT' && (!params.stopPrice || !params.limitPrice)) {
    riskEvaluation.approved = false;
    riskEvaluation.blockedReasons.push('STOP_LIMIT order requires both stopPrice and limitPrice.');
  }
  if (params.orderType === 'BRACKET') {
    if (params.side !== 'BUY') {
      riskEvaluation.approved = false;
      riskEvaluation.blockedReasons.push('Paper BRACKET orders currently support LONG entry (BUY) with SL/TP legs.');
    } else if (!params.stopLossPrice || !params.takeProfitPrice) {
      riskEvaluation.approved = false;
      riskEvaluation.blockedReasons.push('BRACKET order requires both stopLossPrice and takeProfitPrice.');
    } else if (params.stopLossPrice >= refPrice || params.takeProfitPrice <= refPrice) {
      riskEvaluation.approved = false;
      riskEvaluation.blockedReasons.push('BRACKET requires stopLossPrice < entry < takeProfitPrice.');
    }
  }
  if (params.timeInForce === 'POST_ONLY' && params.orderType === 'LIMIT' && params.quote.price) {
    const crosses =
      (params.side === 'BUY' && refPrice >= params.quote.price) ||
      (params.side === 'SELL' && refPrice <= params.quote.price);
    if (crosses) {
      riskEvaluation.approved = false;
      riskEvaluation.blockedReasons.push('POST_ONLY limit order would immediately cross the market.');
    }
  }

  const now = Date.now();
  const intent: OrderIntent = {
    id: `INT-${crypto.randomBytes(3).toString('hex').toUpperCase()}`,
    clientOrderId: `CL-${now.toString(36).toUpperCase()}-${crypto.randomBytes(2).toString('hex').toUpperCase()}`,
    symbol: instrument.symbol,
    side: params.side,
    orderType: params.orderType,
    timeInForce: params.timeInForce ?? 'GTC',
    qty: params.qty,
    limitPrice: params.limitPrice,
    stopPrice: params.stopPrice,
    stopLossPrice: params.stopLossPrice,
    takeProfitPrice: params.takeProfitPrice,
    twapSlices: params.orderType === 'TWAP' ? Math.max(2, Math.min(10, Math.round(params.twapSlices ?? 4))) : undefined,
    referencePrice: refPrice,
    provider: params.quote.provider,
    priceTimestamp: params.quote.timestamp,
    reduceOnly: Boolean(params.reduceOnly),
    mode: 'PAPER',
    botId: params.botId,
    status: riskEvaluation.approved ? 'PENDING_CONFIRMATION' : 'REJECTED',
    riskEvaluation,
    createdAt: now,
    expiresAt: now + 120_000,
  };

  state.intents.unshift(intent);
  if (state.intents.length > 50) state.intents = state.intents.slice(0, 50);

  appendAudit(
    state,
    riskEvaluation.approved ? 'ORDER' : 'RISK',
    riskEvaluation.approved ? 'ORDER_INTENT_CREATED' : 'ORDER_INTENT_BLOCKED',
    params.botId ? 'BOT' : 'USER',
    riskEvaluation.approved ? 'OK' : 'BLOCKED',
    `${intent.id} ${intent.orderType} ${intent.side} ${intent.qty} ${intent.symbol} @ ${refPrice} (${intent.timeInForce}) — ${
      riskEvaluation.approved ? 'RISK APPROVED' : riskEvaluation.blockedReasons.join('; ')
    }`
  );

  saveState(state);
  return intent;
}

export function confirmOrderIntent(
  intentId: string,
  latestQuote: MarketQuote,
  spreadBps: number | null,
  quotesMap?: Map<string, MarketQuote>
): { order: PaperOrder; portfolio: PortfolioState } {
  const state = loadState();
  const intent = state.intents.find((i) => i.id === intentId);
  if (!intent) {
    throw new Error(`Order intent not found: ${intentId}`);
  }
  if (intent.status === 'CONFIRMED') {
    const existing = state.orders.find((o) => o.intentId === intentId);
    if (existing) {
      return { order: existing, portfolio: computePortfolioView(state, quotesMap) };
    }
  }
  if (intent.status === 'REJECTED') {
    throw new Error(`Cannot confirm rejected intent ${intentId}: ${intent.riskEvaluation.blockedReasons.join('; ')}`);
  }
  if (Date.now() > intent.expiresAt) {
    intent.status = 'EXPIRED';
    saveState(state);
    throw new Error(`Order intent ${intentId} expired. Please create a fresh preview.`);
  }

  const instrument = findInstrument(intent.symbol);
  if (!instrument) throw new Error(`Unknown symbol: ${intent.symbol}`);

  let portfolioBefore = computePortfolioView(state, quotesMap);
  if (rollTradingDayIfNeeded(state, portfolioBefore.equityUsd)) {
    // Recompute so dailyPnlPct passed to the risk engine uses the new baseline.
    portfolioBefore = computePortfolioView(state, quotesMap);
  }
  const livePx = latestQuote.price ?? intent.referencePrice;
  const execBasePrice =
    (intent.orderType === 'LIMIT' || intent.orderType === 'STOP_LIMIT') && intent.limitPrice
      ? intent.limitPrice
      : livePx;

  const riskNow = evaluatePreTradeRisk({
    instrument,
    quote: latestQuote,
    side: intent.side,
    qty: intent.qty,
    orderPrice: execBasePrice,
    spreadBps,
    reduceOnly: intent.reduceOnly,
    requestedMode: 'PAPER',
    portfolio: portfolioBefore,
    policy: state.riskPolicy,
  });

  const now = Date.now();
  if (!riskNow.approved) {
    intent.status = 'REJECTED';
    const rejectedOrder: PaperOrder = {
      id: `ORD-${crypto.randomBytes(3).toString('hex').toUpperCase()}`,
      intentId: intent.id,
      clientOrderId: intent.clientOrderId,
      symbol: intent.symbol,
      side: intent.side,
      orderType: intent.orderType,
      timeInForce: intent.timeInForce,
      qty: intent.qty,
      filledQty: 0,
      requestedPrice: execBasePrice,
      stopPrice: intent.stopPrice,
      stopLossPrice: intent.stopLossPrice,
      takeProfitPrice: intent.takeProfitPrice,
      fillPrice: null,
      feeUsd: 0,
      slippageUsd: 0,
      status: 'REJECTED',
      mode: 'PAPER',
      provider: latestQuote.provider,
      botId: intent.botId,
      reduceOnly: intent.reduceOnly,
      rejectionReason: riskNow.blockedReasons.join('; '),
      createdAt: now,
      updatedAt: now,
    };
    state.orders.unshift(rejectedOrder);
    try {
      dbUpsertOrder(rejectedOrder);
    } catch {
      // ignore
    }
    appendAudit(
      state,
      'RISK',
      'ORDER_EXECUTION_BLOCKED',
      'RISK_ENGINE',
      'BLOCKED',
      `${rejectedOrder.id} rejected on final risk check: ${rejectedOrder.rejectionReason}`
    );
    saveState(state);
    return { order: rejectedOrder, portfolio: computePortfolioView(state, quotesMap) };
  }

  // Determine whether this order rests as a working conditional order or fills now
  let restsAsWorking = false;
  if (intent.orderType === 'LIMIT' && intent.limitPrice) {
    const marketable =
      (intent.side === 'BUY' && livePx <= intent.limitPrice) ||
      (intent.side === 'SELL' && livePx >= intent.limitPrice);
    if (!marketable) {
      if (intent.timeInForce === 'IOC' || intent.timeInForce === 'FOK') {
        intent.status = 'CONFIRMED';
        const canceledOrd: PaperOrder = {
          id: `ORD-${crypto.randomBytes(3).toString('hex').toUpperCase()}`,
          intentId: intent.id,
          clientOrderId: intent.clientOrderId,
          symbol: intent.symbol,
          side: intent.side,
          orderType: intent.orderType,
          timeInForce: intent.timeInForce,
          qty: intent.qty,
          filledQty: 0,
          requestedPrice: intent.limitPrice,
          fillPrice: null,
          feeUsd: 0,
          slippageUsd: 0,
          status: 'CANCELED',
          mode: 'PAPER',
          provider: latestQuote.provider,
          botId: intent.botId,
          reduceOnly: intent.reduceOnly,
          rejectionReason: `${intent.timeInForce} limit not immediately marketable vs live ${livePx}`,
          createdAt: now,
          updatedAt: now,
        };
        state.orders.unshift(canceledOrd);
        try {
          dbUpsertOrder(canceledOrd);
        } catch {
          // ignore
        }
        saveState(state);
        return { order: canceledOrd, portfolio: computePortfolioView(state, quotesMap) };
      }
      restsAsWorking = true;
    }
  } else if (intent.orderType === 'STOP_LOSS' || intent.orderType === 'STOP_LIMIT') {
    const trig = intent.stopPrice ?? execBasePrice;
    const triggeredNow =
      (intent.side === 'SELL' && livePx <= trig) || (intent.side === 'BUY' && livePx >= trig);
    if (!triggeredNow) {
      restsAsWorking = true;
    }
  }

  const orderId = `ORD-${crypto.randomBytes(3).toString('hex').toUpperCase()}`;

  if (restsAsWorking) {
    const workingOrder: PaperOrder = {
      id: orderId,
      intentId: intent.id,
      clientOrderId: intent.clientOrderId,
      symbol: intent.symbol,
      side: intent.side,
      orderType: intent.orderType,
      timeInForce: intent.timeInForce ?? 'GTC',
      qty: intent.qty,
      filledQty: 0,
      requestedPrice: execBasePrice,
      stopPrice: intent.stopPrice,
      stopLossPrice: intent.stopLossPrice,
      takeProfitPrice: intent.takeProfitPrice,
      fillPrice: null,
      feeUsd: 0,
      slippageUsd: 0,
      status: 'SUBMITTED',
      mode: 'PAPER',
      provider: latestQuote.provider,
      botId: intent.botId,
      reduceOnly: intent.reduceOnly,
      createdAt: now,
      updatedAt: now,
    };
    intent.status = 'CONFIRMED';
    state.orders.unshift(workingOrder);
    if (state.orders.length > 100) state.orders = state.orders.slice(0, 100);
    try {
      dbUpsertOrder(workingOrder);
    } catch {
      // ignore
    }
    appendAudit(
      state,
      'ORDER',
      'WORKING_ORDER_SUBMITTED',
      intent.botId ? 'BOT' : 'USER',
      'OK',
      `${workingOrder.id} resting ${workingOrder.orderType} ${workingOrder.side} ${workingOrder.qty} ${workingOrder.symbol} (stop=${
        workingOrder.stopPrice ?? 'N/A'
      }, limit=${workingOrder.requestedPrice})`
    );
    saveState(state);
    return { order: workingOrder, portfolio: computePortfolioView(state, quotesMap) };
  }

  // Immediate fill path (MARKET, marketable LIMIT, BRACKET entry, or TWAP sliced execution)
  let fillPrice = execBasePrice;
  let slippageUsd = 0;
  let twapSlicesDone: number | undefined;

  if (intent.orderType === 'TWAP') {
    const slices = Math.max(2, Math.min(10, intent.twapSlices ?? 4));
    // Deterministic progressive market-impact simulation across slices (lower impact than single sweep)
    let weightedSum = new Decimal(0);
    const sliceQty = d(intent.qty).div(slices);
    for (let s = 0; s < slices; s++) {
      const impactBps = (PAPER_SLIPPAGE_BPS * 0.65) * (1 + s * 0.08);
      const factor = intent.side === 'BUY' ? 1 + impactBps / 10_000 : 1 - impactBps / 10_000;
      weightedSum = weightedSum.add(sliceQty.mul(d(livePx).mul(factor)));
    }
    fillPrice = weightedSum.div(intent.qty).toDecimalPlaces(6).toNumber();
    slippageUsd = d(fillPrice).sub(livePx).abs().mul(intent.qty).toDecimalPlaces(6).toNumber();
    twapSlicesDone = slices;
  } else {
    const slipFactor =
      intent.orderType === 'MARKET' || intent.orderType === 'BRACKET' || intent.orderType === 'STOP_LOSS'
        ? intent.side === 'BUY'
          ? 1 + PAPER_SLIPPAGE_BPS / 10_000
          : 1 - PAPER_SLIPPAGE_BPS / 10_000
        : 1;
    fillPrice = d(execBasePrice).mul(slipFactor).toDecimalPlaces(6).toNumber();
    slippageUsd = d(fillPrice).sub(execBasePrice).abs().mul(intent.qty).toDecimalPlaces(6).toNumber();
  }

  const feeUsd = d(intent.qty).mul(fillPrice).mul(PAPER_FEE_BPS / 10_000).toDecimalPlaces(6).toNumber();

  const { realizedDelta } = applyPaperFill(state, {
    symbol: intent.symbol,
    side: intent.side,
    qty: intent.qty,
    fillPrice,
    feeUsd,
    orderId,
    botId: intent.botId,
    stopLossPrice: intent.orderType === 'BRACKET' ? intent.stopLossPrice : undefined,
    takeProfitPrice: intent.orderType === 'BRACKET' ? intent.takeProfitPrice : undefined,
    pricePrecision: instrument.pricePrecision,
    noteSuffix:
      intent.orderType === 'BRACKET'
        ? `[BRACKET SL=${intent.stopLossPrice} TP=${intent.takeProfitPrice}]`
        : intent.orderType === 'TWAP'
        ? `[TWAP ${twapSlicesDone} slices]`
        : undefined,
  });

  const order: PaperOrder = {
    id: orderId,
    intentId: intent.id,
    clientOrderId: intent.clientOrderId,
    symbol: intent.symbol,
    side: intent.side,
    orderType: intent.orderType,
    timeInForce: intent.timeInForce ?? 'GTC',
    qty: intent.qty,
    filledQty: intent.qty,
    requestedPrice: execBasePrice,
    stopPrice: intent.stopPrice,
    stopLossPrice: intent.stopLossPrice,
    takeProfitPrice: intent.takeProfitPrice,
    twapSlices: intent.twapSlices,
    twapSlicesDone,
    fillPrice,
    feeUsd,
    slippageUsd,
    status: 'FILLED',
    mode: 'PAPER',
    provider: latestQuote.provider,
    botId: intent.botId,
    reduceOnly: intent.reduceOnly,
    realizedPnlUsd: intent.side === 'SELL' ? realizedDelta : undefined,
    exitReason: intent.side === 'SELL' ? (intent.botId ? 'BOT_SIGNAL' : 'MANUAL_EXIT') : undefined,
    createdAt: now,
    updatedAt: now,
  };

  intent.status = 'CONFIRMED';
  state.orders.unshift(order);
  if (state.orders.length > 100) state.orders = state.orders.slice(0, 100);
  try {
    dbUpsertOrder(order);
  } catch {
    // ignore
  }

  appendAudit(
    state,
    'ORDER',
    'PAPER_ORDER_FILLED',
    intent.botId ? 'BOT' : 'USER',
    'OK',
    `${order.id} FILLED ${order.orderType} ${order.side} ${order.qty} ${order.symbol} @ ${fillPrice.toFixed(
      instrument.pricePrecision
    )} | Fee $${feeUsd.toFixed(2)} | Slip $${slippageUsd.toFixed(2)} | Provider ${latestQuote.provider}`
  );

  const portfolio = computePortfolioView(state, quotesMap, true);
  saveState(state);
  return { order, portfolio };
}

/**
 * Records an explicit virtual paper DEPOSIT or WITHDRAWAL cleanly separated from trading PnL.
 */
export function depositOrWithdrawCash(
  type: 'DEPOSIT' | 'WITHDRAWAL',
  amountUsd: number,
  note?: string,
  quotesMap?: Map<string, MarketQuote>
): { entry: CashLedgerEntry; portfolio: PortfolioState } {
  const state = loadState();
  const amtDec = d(amountUsd).toDecimalPlaces(2);
  if (amtDec.lte(0) || amtDec.gt(10_000_000)) {
    throw new Error('Cash transfer amount must be between $0.01 and $10,000,000.');
  }
  if (type === 'WITHDRAWAL' && amtDec.gt(state.cashBalanceUsd)) {
    throw new Error(`Insufficient free paper cash ($${state.cashBalanceUsd.toFixed(2)}) for withdrawal.`);
  }

  const signedDec = type === 'DEPOSIT' ? amtDec : amtDec.neg();
  state.cashBalanceUsd = d(state.cashBalanceUsd).add(signedDec).toDecimalPlaces(6).toNumber();
  state.netDepositsUsd = d(state.netDepositsUsd).add(signedDec).toDecimalPlaces(6).toNumber();
  // Adjust baseline marks so pure cash transfers do not distort daily PnL or drawdown
  state.dailyStartEquityUsd = Math.max(1, d(state.dailyStartEquityUsd).add(signedDec).toNumber());
  state.peakEquityUsd = Math.max(1, d(state.peakEquityUsd).add(signedDec).toNumber());

  const now = Date.now();
  const entry: CashLedgerEntry = {
    id: `LED-${crypto.randomBytes(3).toString('hex').toUpperCase()}`,
    timestamp: now,
    type,
    amountUsd: signedDec.toNumber(),
    balanceAfterUsd: state.cashBalanceUsd,
    referenceId: `CASH-${now.toString(36).toUpperCase()}`,
    note: (note?.trim() || `Virtual paper ${type.toLowerCase()} (separated from trading PnL)`).slice(0, 120),
  };

  state.cashLedger.unshift(entry);
  try {
    dbInsertCashLedger(entry);
  } catch {
    // ignore
  }
  appendAudit(
    state,
    'SYSTEM',
    `PAPER_CASH_${type}`,
    'USER',
    'OK',
    `${type} $${amtDec.toFixed(2)} virtual USD — new free cash $${state.cashBalanceUsd.toFixed(2)}`
  );
  const portfolio = computePortfolioView(state, quotesMap, true);
  saveState(state);
  return { entry, portfolio };
}

export function saveCustomStrategyRecord(rec: CustomStrategyRecord): CustomStrategyRecord {
  const state = loadState();
  dbSaveCustomStrategy(rec);
  appendAudit(
    state,
    'BACKTEST',
    'CUSTOM_YAML_STRATEGY_SAVED',
    'USER',
    'OK',
    `Saved declarative YAML strategy "${rec.name}" (${rec.id}) with ${rec.entryConditions.length} entry / ${rec.exitConditions.length} exit rules.`
  );
  saveState(state);
  return rec;
}

export function deleteCustomStrategyRecord(id: string): void {
  const state = loadState();
  dbDeleteCustomStrategy(id);
  appendAudit(state, 'BACKTEST', 'CUSTOM_YAML_STRATEGY_DELETED', 'USER', 'OK', `Deleted YAML strategy ${id}.`);
  saveState(state);
}

export function updateRiskPolicy(patch: Partial<RiskPolicy>, actor: 'USER' | 'SYSTEM' = 'USER'): RiskPolicy {
  const state = loadState();
  const prevKill = state.riskPolicy.killSwitchActive;

  state.riskPolicy = {
    ...state.riskPolicy,
    ...patch,
    liveTradingLocked: true, // Real money cannot be unlocked via web UI
  };

  if (patch.killSwitchActive !== undefined && patch.killSwitchActive !== prevKill) {
    appendAudit(
      state,
      'KILL_SWITCH',
      patch.killSwitchActive ? 'KILL_SWITCH_ACTIVATED' : 'KILL_SWITCH_RESET',
      actor,
      patch.killSwitchActive ? 'WARN' : 'OK',
      patch.killSwitchActive
        ? 'GLOBAL KILL SWITCH ACTIVATED — all new risk-increasing orders and running bots halted.'
        : 'Global kill switch reset by operator. Bots remain paused until explicitly restarted.'
    );
    if (patch.killSwitchActive) {
      for (const bot of state.bots) {
        if (bot.status === 'PAPER_TRADING') {
          bot.status = 'PAUSED';
          bot.logs.unshift({
            time: Date.now(),
            level: 'RISK',
            message: 'Paused automatically by Global Kill Switch.',
          });
        }
      }
    }
  } else {
    appendAudit(state, 'RISK', 'RISK_POLICY_UPDATED', actor, 'OK', `Updated risk controls: ${JSON.stringify(patch)}`);
  }

  saveState(state);
  return state.riskPolicy;
}

export function cancelAllOpenOrders(): number {
  const state = loadState();
  let canceled = 0;
  for (const order of state.orders) {
    if (order.status === 'SUBMITTED' || order.status === 'ACKNOWLEDGED' || order.status === 'PARTIALLY_FILLED') {
      order.status = 'CANCELED';
      order.updatedAt = Date.now();
      try {
        dbUpsertOrder(order);
      } catch {
        // ignore
      }
      canceled++;
    }
  }
  for (const intent of state.intents) {
    if (intent.status === 'PENDING_CONFIRMATION') {
      intent.status = 'EXPIRED';
      canceled++;
    }
  }
  appendAudit(
    state,
    'ORDER',
    'CANCEL_ALL_ORDERS',
    'USER',
    'OK',
    `Canceled ${canceled} pending order intent(s)/working order(s). Open positions remain intact.`
  );
  saveState(state);
  return canceled;
}

export function createTradingBot(input: {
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
}): TradingBot {
  const state = loadState();
  const inst = findInstrument(input.symbol);
  if (!inst || !inst.tradableInPaper) {
    throw new Error(`Symbol ${input.symbol} is not eligible for paper bot execution.`);
  }
  const now = Date.now();
  const canAutoStart = Boolean(input.autoStart) && !state.riskPolicy.killSwitchActive;
  const isCustomYaml = Boolean(input.customYaml && input.customYaml.trim().length > 0);
  const stratDesc = isCustomYaml
    ? `Custom AI-Enhanced YAML (${input.customStrategyName ?? 'custom'})`
    : input.strategyId;

  const bot: TradingBot = {
    id: `BOT-${crypto.randomBytes(2).toString('hex').toUpperCase()}`,
    name: input.name.trim().slice(0, 32) || `${input.symbol.toLowerCase()}-${input.strategyId}`,
    strategyId: input.strategyId,
    customYaml: isCustomYaml ? input.customYaml : undefined,
    customStrategyName: isCustomYaml
      ? (input.customStrategyName?.trim().slice(0, 40) || input.name.trim().slice(0, 32))
      : undefined,
    symbol: inst.symbol,
    timeframe: input.timeframe,
    mode: 'PAPER',
    allocatedCapitalUsd: Math.max(500, Math.min(50_000, input.allocatedCapitalUsd)),
    riskPerTradePct: Math.max(0.1, Math.min(3, input.riskPerTradePct)),
    stopLossAtrMult: Math.max(0.5, Math.min(5, input.stopLossAtrMult)),
    status: canAutoStart ? 'PAPER_TRADING' : 'VALIDATED',
    lastSignal: 'HOLD',
    lastEvaluatedAt: null,
    lastPrice: null,
    tradesExecuted: 0,
    winCount: 0,
    lossCount: 0,
    realizedPnlUsd: 0,
    heartbeatAt: now,
    logs: [
      {
        time: now,
        level: 'INFO',
        message: `Bot created in PAPER mode (${stratDesc} on ${inst.symbol} ${input.timeframe})${
          canAutoStart ? ' — AUTO-STARTED' : ''
        }.`,
      },
    ],
    createdAt: now,
  };
  state.bots.unshift(bot);
  appendAudit(
    state,
    'BOT',
    'BOT_CREATED',
    'USER',
    'OK',
    `${bot.id} (${bot.name}) configured on ${bot.symbol} [${stratDesc}]`
  );
  saveState(state);
  return bot;
}

export function setBotStatus(botId: string, action: 'start' | 'pause' | 'stop'): TradingBot {
  const state = loadState();
  const bot = state.bots.find((b) => b.id === botId || b.name === botId);
  if (!bot) throw new Error(`Bot not found: ${botId}`);

  if (action === 'start' && state.riskPolicy.killSwitchActive) {
    throw new Error('Cannot start bot while Global Kill Switch is active.');
  }

  const now = Date.now();
  bot.status = action === 'start' ? 'PAPER_TRADING' : action === 'pause' ? 'PAUSED' : 'STOPPED';
  bot.heartbeatAt = now;
  bot.logs.unshift({
    time: now,
    level: 'INFO',
    message: `Bot state transitioned to ${bot.status} (PAPER mode).`,
  });
  if (bot.logs.length > 30) bot.logs = bot.logs.slice(0, 30);

  appendAudit(state, 'BOT', `BOT_${action.toUpperCase()}`, 'USER', 'OK', `${bot.id} (${bot.name}) -> ${bot.status}`);
  saveState(state);
  return bot;
}

export function updateBotAllocations(
  updates: { botId: string; allocatedCapitalUsd?: number; riskPerTradePct?: number }[],
  auditAction = 'RISK_PARITY_REBALANCE',
  auditReason = 'Updated bot capital allocations.'
): TradingBot[] {
  const state = loadState();
  const now = Date.now();
  const modified: TradingBot[] = [];

  for (const item of updates) {
    const bot = state.bots.find((b) => b.id === item.botId);
    if (!bot) continue;
    let changed = false;

    if (typeof item.allocatedCapitalUsd === 'number' && Number.isFinite(item.allocatedCapitalUsd)) {
      const clampedCap = Math.round(Math.max(500, Math.min(250_000, item.allocatedCapitalUsd)));
      if (Math.abs(clampedCap - bot.allocatedCapitalUsd) >= 1) {
        bot.allocatedCapitalUsd = clampedCap;
        changed = true;
      }
    }
    if (typeof item.riskPerTradePct === 'number' && Number.isFinite(item.riskPerTradePct)) {
      const clampedRisk = Math.round(Math.max(0.1, Math.min(3.0, item.riskPerTradePct)) * 100) / 100;
      if (Math.abs(clampedRisk - bot.riskPerTradePct) >= 0.01) {
        bot.riskPerTradePct = clampedRisk;
        changed = true;
      }
    }

    if (changed) {
      bot.heartbeatAt = now;
      bot.logs.unshift({
        time: now,
        level: 'RISK',
        message: `${auditAction}: Capital $${bot.allocatedCapitalUsd.toLocaleString()} · Risk ${bot.riskPerTradePct.toFixed(2)}%/trade`,
      });
      if (bot.logs.length > 30) bot.logs = bot.logs.slice(0, 30);
      modified.push(bot);
    }
  }

  if (modified.length > 0) {
    appendAudit(
      state,
      'RISK',
      auditAction,
      'USER',
      'OK',
      `${auditReason} (${modified.length} bot(s) updated: ${modified.map((b) => `${b.name}=$${b.allocatedCapitalUsd}`).join(', ')})`
    );
    saveState(state);
  }
  return modified;
}

export function applyBatchBotGovernance(
  ops: { botId: string; op: 'start' | 'pause' | 'scale_50' }[],
  auditAction: string,
  auditReason: string
): { updatedCount: number; blockedByKillSwitch: number } {
  const state = loadState();
  const now = Date.now();
  let updatedCount = 0;
  let blockedByKillSwitch = 0;
  const details: string[] = [];

  for (const item of ops) {
    const bot = state.bots.find((b) => b.id === item.botId);
    if (!bot) continue;

    if (item.op === 'start') {
      if (state.riskPolicy.killSwitchActive) {
        blockedByKillSwitch++;
        continue;
      }
      if (bot.status !== 'PAPER_TRADING') {
        bot.status = 'PAPER_TRADING';
        bot.heartbeatAt = now;
        bot.logs.unshift({
          time: now,
          level: 'INFO',
          message: `${auditAction}: Bot activated (PAPER_TRADING) by automated governance.`,
        });
        if (bot.logs.length > 30) bot.logs = bot.logs.slice(0, 30);
        updatedCount++;
        details.push(`${bot.name}:START`);
      }
    } else if (item.op === 'pause') {
      if (bot.status !== 'PAUSED') {
        bot.status = 'PAUSED';
        bot.heartbeatAt = now;
        bot.logs.unshift({
          time: now,
          level: 'RISK',
          message: `${auditAction}: Bot paused by portfolio governance guard.`,
        });
        if (bot.logs.length > 30) bot.logs = bot.logs.slice(0, 30);
        updatedCount++;
        details.push(`${bot.name}:PAUSE`);
      }
    } else if (item.op === 'scale_50') {
      const nextCap = Math.max(500, Math.round((bot.allocatedCapitalUsd * 0.5) / 50) * 50);
      const nextRisk = Math.max(0.15, Math.round(bot.riskPerTradePct * 0.5 * 100) / 100);
      bot.allocatedCapitalUsd = nextCap;
      bot.riskPerTradePct = nextRisk;
      bot.heartbeatAt = now;
      bot.logs.unshift({
        time: now,
        level: 'RISK',
        message: `${auditAction}: Allocation scaled -50% to $${nextCap.toLocaleString()} (${nextRisk}% risk).`,
      });
      if (bot.logs.length > 30) bot.logs = bot.logs.slice(0, 30);
      updatedCount++;
      details.push(`${bot.name}:SCALE_50($${nextCap})`);
    }
  }

  if (updatedCount > 0 || blockedByKillSwitch > 0) {
    appendAudit(
      state,
      'RISK',
      auditAction,
      'USER',
      blockedByKillSwitch > 0 && updatedCount === 0 ? 'BLOCKED' : 'OK',
      `${auditReason} — ${details.join(', ')}${blockedByKillSwitch > 0 ? ` (${blockedByKillSwitch} start blocked by kill switch)` : ''}`
    );
    saveState(state);
  }

  return { updatedCount, blockedByKillSwitch };
}

export function deleteTradingBot(botId: string): boolean {
  const state = loadState();
  const idx = state.bots.findIndex((b) => b.id === botId || b.name === botId);
  if (idx < 0) return false;
  const [removed] = state.bots.splice(idx, 1);
  appendAudit(state, 'BOT', 'BOT_DELETED', 'USER', 'OK', `Removed bot ${removed.id} (${removed.name}).`);
  saveState(state);
  return true;
}

export function deployRecommendedBotFleet(autoStart = false): TradingBot[] {
  const state = loadState();
  const created: TradingBot[] = [];
  const now = Date.now();
  const canStart = autoStart && !state.riskPolicy.killSwitchActive;

  for (const spec of RECOMMENDED_BOT_FLEET) {
    const exists = state.bots.some(
      (b) => b.strategyId === spec.strategyId && b.symbol === spec.symbol
    );
    if (exists) continue;
    const inst = findInstrument(spec.symbol);
    if (!inst || !inst.tradableInPaper) continue;

    const bot: TradingBot = {
      id: `BOT-${crypto.randomBytes(2).toString('hex').toUpperCase()}`,
      name: spec.name,
      strategyId: spec.strategyId,
      symbol: inst.symbol,
      timeframe: spec.timeframe,
      mode: 'PAPER',
      allocatedCapitalUsd: spec.allocatedCapitalUsd,
      riskPerTradePct: spec.riskPerTradePct,
      stopLossAtrMult: spec.stopLossAtrMult,
      status: canStart ? 'PAPER_TRADING' : 'PAUSED',
      lastSignal: 'HOLD',
      lastEvaluatedAt: null,
      lastPrice: null,
      tradesExecuted: 0,
      winCount: 0,
      lossCount: 0,
      realizedPnlUsd: 0,
      heartbeatAt: now,
      logs: [
        {
          time: now,
          level: 'INFO',
          message: `Deployed via AI Multi-Algo Fleet (${spec.strategyId} · ${inst.symbol} ${spec.timeframe}).`,
        },
      ],
      createdAt: now,
    };
    state.bots.unshift(bot);
    created.push(bot);
  }

  if (created.length > 0) {
    appendAudit(
      state,
      'BOT',
      'BOT_FLEET_DEPLOYED',
      'USER',
      'OK',
      `Deployed ${created.length} institutional multi-factor paper bot(s): ${created.map((b) => b.name).join(', ')}`
    );
    saveState(state);
  }
  return created;
}

/**
 * Reserves a closed bar for a bot before any async evaluation, so two
 * concurrent tick_bots requests cannot both act on the same bar. Returns false
 * when the bar was already claimed. A claimed bar is not released if the
 * evaluation later fails; the bot waits for the next closed bar, which is safer
 * than acting twice on one bar.
 */
export function claimBotBarEvaluation(botId: string, barTime: number): boolean {
  const state = loadState();
  const bot = state.bots.find((b) => b.id === botId);
  if (!bot) return false;
  if (typeof bot.lastEvaluatedBarTime === 'number' && bot.lastEvaluatedBarTime >= barTime) {
    return false;
  }
  bot.lastEvaluatedBarTime = barTime;
  saveState(state);
  return true;
}

export function recordBotEvaluation(
  botId: string,
  signal: 'BUY' | 'SELL' | 'HOLD',
  price: number,
  note: string,
  meta?: { confidence?: number; prediction?: string; barTime?: number }
): TradingBot | null {
  const state = loadState();
  const bot = state.bots.find((b) => b.id === botId);
  if (!bot) return null;
  const now = Date.now();
  bot.lastSignal = signal;
  bot.lastPrice = price;
  bot.lastEvaluatedAt = now;
  bot.heartbeatAt = now;
  if (typeof meta?.barTime === 'number') bot.lastEvaluatedBarTime = meta.barTime;
  if (typeof meta?.confidence === 'number') bot.lastConfidence = meta.confidence;
  if (typeof meta?.prediction === 'string') bot.lastPrediction = meta.prediction;
  bot.logs.unshift({
    time: now,
    level: signal === 'HOLD' ? 'INFO' : 'SIGNAL',
    message: `[${signal}] @ ${price} — ${note}`,
  });
  if (bot.logs.length > 30) bot.logs = bot.logs.slice(0, 30);
  saveState(state);
  return bot;
}

export function resetPaperAccount(): PersistedEngineState {
  try {
    dbResetPaperTables();
  } catch {
    // ignore
  }
  const fresh = createInitialState();
  saveState(fresh);
  try {
    dbInsertCashLedger(fresh.cashLedger[0]);
    dbInsertAudit(fresh.auditLog[0]);
    dbRecordPortfolioSnapshot({
      time: fresh.updatedAt,
      equity: INITIAL_CAPITAL_USD,
      cashUsd: INITIAL_CAPITAL_USD,
      drawdownPct: 0,
    });
  } catch {
    // ignore
  }
  return fresh;
}
