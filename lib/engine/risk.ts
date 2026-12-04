import type {
  Instrument,
  MarketQuote,
  OrderSide,
  PortfolioState,
  RiskCheckItem,
  RiskEvaluation,
  RiskPolicy,
} from '../types';

import { evaluateBlackoutWindow } from '../market/calendar';

export const DEFAULT_RISK_POLICY: RiskPolicy = {
  maxOrderNotionalUsd: 25_000,
  maxPositionConcentrationPct: 35,
  maxDailyLossPct: 5,
  maxAccountDrawdownPct: 12,
  maxLeverage: 1, // Leverage disabled by default
  maxSpreadBps: 120,
  maxDataAgeSeconds: 180,
  maxOpenPositions: 6,
  killSwitchActive: false,
  freezeNewPositions: false,
  reduceOnlyMode: false,
  liveTradingLocked: true, // Real-money execution disabled by default
  blackoutWindowEnabled: false,
  blackoutMinutesBeforeAfter: 30,
};

export interface PreTradeRiskInput {
  instrument: Instrument;
  quote: MarketQuote;
  side: OrderSide;
  qty: number;
  orderPrice: number;
  spreadBps: number | null;
  reduceOnly: boolean;
  requestedMode: 'PAPER' | 'LIVE';
  portfolio: PortfolioState;
  policy: RiskPolicy;
}

const PAPER_FEE_BPS = 4; // 0.04% simulated taker fee
const PAPER_SLIPPAGE_BPS = 3; // 0.03% simulated market slippage

export function evaluatePreTradeRisk(input: PreTradeRiskInput): RiskEvaluation {
  const { instrument, quote, side, qty, orderPrice, spreadBps, reduceOnly, requestedMode, portfolio, policy } =
    input;

  const checks: RiskCheckItem[] = [];
  const blockedReasons: string[] = [];

  const addCheck = (rule: string, passed: boolean, detail: string) => {
    checks.push({ rule, passed, detail });
    if (!passed) blockedReasons.push(`${rule}: ${detail}`);
  };

  const existingPos = portfolio.positions.find((p) => p.symbol === instrument.symbol);
  const currentQty = existingPos?.qty ?? 0;
  const signedDelta = side === 'BUY' ? qty : -qty;
  const resultingQty = currentQty + signedDelta;

  // Determine whether this order increases risk exposure or strictly reduces an existing position
  const isRiskReducing =
    currentQty !== 0 &&
    Math.sign(signedDelta) === -Math.sign(currentQty) &&
    Math.abs(qty) <= Math.abs(currentQty) + 1e-9;

  const estimatedNotionalUsd = Math.abs(qty * orderPrice);
  const estimatedFeeUsd = estimatedNotionalUsd * (PAPER_FEE_BPS / 10_000);
  const estimatedSlippageUsd = estimatedNotionalUsd * (PAPER_SLIPPAGE_BPS / 10_000);

  // 1. Live Trading Hard Lock
  addCheck(
    'LIVE_EXECUTION_LOCK',
    requestedMode === 'PAPER' || !policy.liveTradingLocked,
    requestedMode === 'PAPER'
      ? 'Paper execution mode active (real funds isolated).'
      : 'Real-money live execution is hard-locked.'
  );

  // 2. Global Kill Switch (blocks all risk-increasing orders; allows authorized reduce-only closes)
  const killBlocked = policy.killSwitchActive && !(reduceOnly && isRiskReducing);
  addCheck(
    'GLOBAL_KILL_SWITCH',
    !killBlocked,
    policy.killSwitchActive
      ? reduceOnly && isRiskReducing
        ? 'Kill switch active — risk-reducing close permitted.'
        : 'GLOBAL KILL SWITCH ACTIVE — all new risk-increasing orders blocked.'
      : 'Kill switch disarmed.'
  );

  // 3. Freeze New Positions / Reduce-Only Mode
  if (policy.freezeNewPositions || policy.reduceOnlyMode) {
    addCheck(
      'REDUCE_ONLY_GUARD',
      isRiskReducing,
      isRiskReducing
        ? 'Order strictly reduces existing position.'
        : 'Portfolio is in Freeze-New-Positions / Reduce-Only mode.'
    );
  } else if (reduceOnly) {
    addCheck(
      'REDUCE_ONLY_FLAG',
      isRiskReducing,
      isRiskReducing
        ? 'Reduce-only order reduces open position.'
        : 'Reduce-only specified, but no matching opposite position exists to reduce.'
    );
  }

  // 3b. Scheduled Macro Economic Blackout Window (blocks new risk during FOMC/CPI/NFP when enabled)
  if (policy.blackoutWindowEnabled) {
    const bo = evaluateBlackoutWindow(true, policy.blackoutMinutesBeforeAfter || 30);
    const blockedByBlackout = bo.active && !isRiskReducing;
    addCheck(
      'ECONOMIC_BLACKOUT_WINDOW',
      !blockedByBlackout,
      blockedByBlackout && bo.activeEvent
        ? `Macro blackout active (±${bo.windowMinutes}m around ${bo.activeEvent.title}). Reduce-only exits still allowed.`
        : `Macro blackout armed (±${bo.windowMinutes}m); no active high-impact release right now.`
    );
  }

  // 4. Instrument Trading Eligibility (blocks underlying non-tradable indices like SPX/NDX/VIX)
  addCheck(
    'INSTRUMENT_ELIGIBILITY',
    instrument.tradableInPaper,
    instrument.tradableInPaper
      ? `${instrument.symbol} (${instrument.instrumentType}) eligible for paper execution.`
      : `${instrument.symbol} is a non-tradable ${instrument.instrumentType}. ${instrument.tradableNote ?? ''}`
  );

  // 5. Quantity & Price Validation
  addCheck(
    'ORDER_PARAMETERS',
    Number.isFinite(qty) && qty > 0 && Number.isFinite(orderPrice) && orderPrice > 0,
    qty > 0 && orderPrice > 0
      ? `Qty ${qty} @ ${orderPrice}`
      : 'Order quantity and reference price must be finite positive numbers.'
  );

  // 6. Market Data Freshness & Feed Status
  const dataAgeSec = Math.max(0, (Date.now() - quote.receivedAt) / 1000);
  const feedHealthy =
    (quote.status === 'LIVE' || quote.status === 'DELAYED' || quote.status === 'TESTNET') &&
    quote.price !== null &&
    dataAgeSec <= policy.maxDataAgeSeconds;
  addCheck(
    'DATA_FRESHNESS',
    feedHealthy,
    feedHealthy
      ? `${quote.provider} ${quote.status} (${dataAgeSec.toFixed(1)}s old <= ${policy.maxDataAgeSeconds}s)`
      : `Stale or disconnected market feed (${quote.status}, age ${dataAgeSec.toFixed(0)}s).`
  );

  // 7. Spread Circuit Breaker
  if (spreadBps !== null) {
    addCheck(
      'SPREAD_THRESHOLD',
      spreadBps <= policy.maxSpreadBps,
      `Spread ${spreadBps.toFixed(1)} bps (max ${policy.maxSpreadBps} bps)`
    );
  }

  // 8. Max Order Notional Limit
  addCheck(
    'MAX_ORDER_NOTIONAL',
    isRiskReducing || estimatedNotionalUsd <= policy.maxOrderNotionalUsd,
    `Notional $${estimatedNotionalUsd.toFixed(2)} (max $${policy.maxOrderNotionalUsd.toFixed(2)})`
  );

  // 9. Available Capital & No-Short / 1x Leverage Default Enforcement
  if (!isRiskReducing) {
    const requiredCash = estimatedNotionalUsd + estimatedFeeUsd;
    const cashOk = side === 'BUY' ? portfolio.cashBalanceUsd >= requiredCash : true;
    addCheck(
      'AVAILABLE_CAPITAL',
      cashOk,
      cashOk
        ? `Cash $${portfolio.cashBalanceUsd.toFixed(2)} >= required $${requiredCash.toFixed(2)}`
        : `Insufficient cash: available $${portfolio.cashBalanceUsd.toFixed(2)}, required $${requiredCash.toFixed(2)}`
    );

    const shortAllowed = policy.maxLeverage > 1;
    const createsShort = resultingQty < -1e-9;
    addCheck(
      'LEVERAGE_AND_SHORT_POLICY',
      !createsShort || shortAllowed,
      !createsShort
        ? `Resulting qty ${resultingQty.toFixed(4)} complies with 1x unlevered cash policy.`
        : 'Short selling / leverage is disabled by default risk policy (maxLeverage = 1x).'
    );

    // 10. Position Concentration Limit
    const resultingPosNotional = Math.abs(resultingQty * orderPrice);
    const concentrationPct =
      portfolio.equityUsd > 0 ? (resultingPosNotional / portfolio.equityUsd) * 100 : 100;
    addCheck(
      'POSITION_CONCENTRATION',
      concentrationPct <= policy.maxPositionConcentrationPct,
      `Projected concentration ${concentrationPct.toFixed(1)}% (max ${policy.maxPositionConcentrationPct}%)`
    );

    // 11. Max Open Positions Limit
    const opensNewPosition = currentQty === 0 && Math.abs(resultingQty) > 0;
    const projectedPosCount = portfolio.positions.length + (opensNewPosition ? 1 : 0);
    addCheck(
      'MAX_OPEN_POSITIONS',
      projectedPosCount <= policy.maxOpenPositions,
      `Open positions ${projectedPosCount}/${policy.maxOpenPositions}`
    );

    // 12. Daily Loss & Account Drawdown Circuit Breakers
    addCheck(
      'DAILY_LOSS_BREAKER',
      -portfolio.dailyPnlPct < policy.maxDailyLossPct,
      `Daily PnL ${portfolio.dailyPnlPct.toFixed(2)}% (limit -${policy.maxDailyLossPct}%)`
    );
    addCheck(
      'MAX_DRAWDOWN_BREAKER',
      portfolio.drawdownPct < policy.maxAccountDrawdownPct,
      `Account drawdown ${portfolio.drawdownPct.toFixed(2)}% (limit ${policy.maxAccountDrawdownPct}%)`
    );
  }

  return {
    approved: blockedReasons.length === 0,
    blockedReasons,
    checks,
    estimatedNotionalUsd,
    estimatedFeeUsd,
    estimatedSlippageUsd,
    evaluatedAt: Date.now(),
  };
}
