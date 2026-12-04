import YAML from 'yaml';
import type {
  BacktestResult,
  BacktestTrade,
  Candle,
  IndicatorSnapshot,
  ProviderId,
  Timeframe,
} from '../types';
import { computeIndicatorSnapshot } from './indicators';

/**
 * Safe declarative YAML strategy parser, validator, and causal backtester.
 * Strictly zero code execution (no eval/Function). Conditions must match an explicit allowlist
 * of causal indicator predicates or simple numeric comparisons (`rsi_14 < 35`, `ema_20 > ema_50`).
 */

export const SUPPORTED_YAML_PREDICATES = [
  'ema_20 > ema_50',
  'ema_20 < ema_50',
  'close > ema_20',
  'close < ema_20',
  'close > ema_50',
  'close < ema_50',
  'close > vwap',
  'close < vwap',
  'close > hma_20',
  'close < hma_20',
  'supertrend_up',
  'supertrend_down',
  'ichimoku_bullish',
  'ichimoku_bearish',
  'macd_hist > 0',
  'macd_hist < 0',
  'rsi_14 < 35',
  'rsi_14 < 40',
  'rsi_14 > 50',
  'rsi_14 > 65',
  'rsi_14 > 70',
  'stoch_k < 25',
  'stoch_k > 75',
  'adx_14 > 20',
  'adx_14 > 25',
  'adx_14 < 20',
  'cci_20 < -100',
  'cci_20 > 100',
  'cmf_20 > 0',
  'cmf_20 < 0',
  'mfi_14 < 30',
  'mfi_14 > 70',
  'roc_12 > 0',
  'roc_12 < 0',
  'volume_above_avg',
  'close < bb_lower',
  'close > bb_upper',
  'close > keltner_upper',
  'close < keltner_lower',
] as const;

export const DEFAULT_CUSTOM_YAML = `name: supertrend_rsi_momentum
description: Declarative causal trend + momentum pullback research strategy
entry:
  conditions:
    - supertrend_up
    - rsi_14 > 50
    - cmf_20 > 0
exit:
  conditions:
    - supertrend_down
risk:
  risk_per_trade_percent: 1.0
  stop_loss_atr_multiplier: 2.0
  leverage: 1
`;

export interface ParsedYamlStrategy {
  name: string;
  description: string;
  entryConditions: string[];
  exitConditions: string[];
  riskPerTradePct: number;
  stopLossAtrMult: number;
  takeProfitRR?: number | null;
  trailingStopAtrMult?: number | null;
  cooldownBars?: number;
  warnings: string[];
}

const NUMERIC_EXPR = /^(rsi_14|adx_14|stoch_k|cci_20|mfi_14|roc_12|macd_hist|cmf_20)\s*(>|<|>=|<=)\s*(-?\d+(?:\.\d+)?)$/;

const NAMED_PREDICATE_SET = new Set<string>(SUPPORTED_YAML_PREDICATES);

export function isValidCondition(expr: string): boolean {
  const norm = expr.trim().toLowerCase().replace(/\s+/g, ' ');
  return NAMED_PREDICATE_SET.has(norm) || NUMERIC_EXPR.test(norm);
}

export function parseAndValidateYamlStrategy(yamlSource: string): {
  valid: boolean;
  strategy?: ParsedYamlStrategy;
  errors: string[];
} {
  const errors: string[] = [];
  const warnings: string[] = [];

  if (!yamlSource || yamlSource.trim().length < 10) {
    return { valid: false, errors: ['YAML strategy definition is empty.'] };
  }
  if (yamlSource.length > 6000) {
    return { valid: false, errors: ['YAML strategy exceeds maximum allowed size (6KB).'] };
  }

  let doc: Record<string, unknown>;
  try {
    const parsed = YAML.parse(yamlSource);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      return { valid: false, errors: ['Top-level YAML must be a mapping object.'] };
    }
    doc = parsed as Record<string, unknown>;
  } catch (err) {
    return { valid: false, errors: [`YAML syntax error: ${err instanceof Error ? err.message : 'invalid YAML'}`] };
  }

  const name = String(doc.name ?? '').trim().replace(/[^a-zA-Z0-9_\-\s]/g, '').slice(0, 48);
  if (!name) errors.push('Missing required "name" field.');

  const description = String(doc.description ?? 'Custom YAML declarative research strategy').trim().slice(0, 200);

  const entryObj = (doc.entry ?? {}) as { conditions?: unknown };
  const exitObj = (doc.exit ?? {}) as { conditions?: unknown };
  const entryConditions = Array.isArray(entryObj.conditions)
    ? entryObj.conditions.map((c) => String(c).trim().toLowerCase().replace(/\s+/g, ' ')).filter(Boolean)
    : [];
  const exitConditions = Array.isArray(exitObj.conditions)
    ? exitObj.conditions.map((c) => String(c).trim().toLowerCase().replace(/\s+/g, ' ')).filter(Boolean)
    : [];

  if (entryConditions.length === 0) errors.push('At least one entry condition is required under entry.conditions.');
  if (exitConditions.length === 0) errors.push('At least one exit condition is required under exit.conditions.');

  for (const cond of [...entryConditions, ...exitConditions]) {
    if (!isValidCondition(cond)) {
      errors.push(`Unsupported condition "${cond}". Allowed examples: ema_20 > ema_50, supertrend_up, rsi_14 < 35, close > vwap.`);
    }
  }

  const riskObj = (doc.risk ?? {}) as Record<string, unknown>;
  const rawRisk = Number(riskObj.risk_per_trade_percent ?? 1.0);
  const rawStop = Number(riskObj.stop_loss_atr_multiplier ?? 2.0);
  const rawTpRr = riskObj.take_profit_rr !== undefined && riskObj.take_profit_rr !== null
    ? Number(riskObj.take_profit_rr)
    : null;
  const rawTrailAtr =
    riskObj.trailing_stop_atr_multiplier !== undefined && riskObj.trailing_stop_atr_multiplier !== null
      ? Number(riskObj.trailing_stop_atr_multiplier)
      : null;
  const rawCooldown =
    riskObj.cooldown_bars !== undefined && riskObj.cooldown_bars !== null
      ? Number(riskObj.cooldown_bars)
      : 0;
  const rawLev = Number(riskObj.leverage ?? 1);

  if (rawLev > 1) {
    warnings.push('Requested leverage > 1x was clamped to 1x by conservative risk policy.');
  }

  const riskPerTradePct = Number.isFinite(rawRisk) ? Math.max(0.1, Math.min(3.0, rawRisk)) : 1.0;
  const stopLossAtrMult = Number.isFinite(rawStop) ? Math.max(0.5, Math.min(5.0, rawStop)) : 2.0;
  const takeProfitRR =
    rawTpRr !== null && Number.isFinite(rawTpRr) && rawTpRr > 0
      ? Number(Math.max(0.8, Math.min(8.0, rawTpRr)).toFixed(2))
      : null;
  const trailingStopAtrMult =
    rawTrailAtr !== null && Number.isFinite(rawTrailAtr) && rawTrailAtr > 0
      ? Number(Math.max(0.8, Math.min(5.0, rawTrailAtr)).toFixed(2))
      : null;
  const cooldownBars = Number.isFinite(rawCooldown)
    ? Math.max(0, Math.min(12, Math.round(rawCooldown)))
    : 0;

  if (errors.length > 0) {
    return { valid: false, errors };
  }

  return {
    valid: true,
    strategy: {
      name,
      description,
      entryConditions,
      exitConditions,
      riskPerTradePct,
      stopLossAtrMult,
      takeProfitRR,
      trailingStopAtrMult,
      cooldownBars,
      warnings,
    },
    errors: [],
  };
}

export function serializeYamlStrategy(strategy: ParsedYamlStrategy): string {
  const safeName = strategy.name.replace(/[^a-zA-Z0-9_\-]/g, '_').slice(0, 48) || 'custom_quant_strategy';
  const safeDesc = strategy.description.replace(/[\r\n]+/g, ' ').trim().slice(0, 180);
  const lines: string[] = [
    `name: ${safeName}`,
    `description: ${JSON.stringify(safeDesc)}`,
    `entry:`,
    `  conditions:`,
    ...strategy.entryConditions.map((c) => `    - ${c}`),
    `exit:`,
    `  conditions:`,
    ...strategy.exitConditions.map((c) => `    - ${c}`),
    `risk:`,
    `  risk_per_trade_percent: ${Number(strategy.riskPerTradePct.toFixed(2))}`,
    `  stop_loss_atr_multiplier: ${Number(strategy.stopLossAtrMult.toFixed(2))}`,
  ];
  if (strategy.takeProfitRR && strategy.takeProfitRR > 0) {
    lines.push(`  take_profit_rr: ${Number(strategy.takeProfitRR.toFixed(2))}`);
  }
  if (strategy.trailingStopAtrMult && strategy.trailingStopAtrMult > 0) {
    lines.push(`  trailing_stop_atr_multiplier: ${Number(strategy.trailingStopAtrMult.toFixed(2))}`);
  }
  if (strategy.cooldownBars && strategy.cooldownBars > 0) {
    lines.push(`  cooldown_bars: ${Math.round(strategy.cooldownBars)}`);
  }
  lines.push(`  leverage: 1`);
  return `${lines.join('\n')}\n`;
}

function evalSingleCondition(expr: string, candles: Candle[], ind: IndicatorSnapshot, i: number): boolean {
  const c = candles[i];
  const e20 = ind.ema20[i];
  const e50 = ind.ema50[i];
  const vw = ind.vwap[i];
  const hma = ind.hma20[i];
  const stDir = ind.supertrendDir[i];
  const tenkan = ind.ichimokuTenkan[i];
  const kijun = ind.ichimokuKijun[i];
  const bbLo = ind.bbLower[i];
  const bbHi = ind.bbUpper[i];
  const kcLo = ind.keltnerLower[i];
  const kcHi = ind.keltnerUpper[i];
  const volAvg = ind.volumeSma20[i];

  switch (expr) {
    case 'ema_20 > ema_50':
      return e20 !== null && e50 !== null && e20 > e50;
    case 'ema_20 < ema_50':
      return e20 !== null && e50 !== null && e20 < e50;
    case 'close > ema_20':
      return e20 !== null && c.close > e20;
    case 'close < ema_20':
      return e20 !== null && c.close < e20;
    case 'close > ema_50':
      return e50 !== null && c.close > e50;
    case 'close < ema_50':
      return e50 !== null && c.close < e50;
    case 'close > vwap':
      return vw !== null && c.close > vw;
    case 'close < vwap':
      return vw !== null && c.close < vw;
    case 'close > hma_20':
      return hma !== null && c.close > hma;
    case 'close < hma_20':
      return hma !== null && c.close < hma;
    case 'supertrend_up':
      return stDir === 'UP';
    case 'supertrend_down':
      return stDir === 'DOWN';
    case 'ichimoku_bullish':
      return tenkan !== null && kijun !== null && tenkan > kijun;
    case 'ichimoku_bearish':
      return tenkan !== null && kijun !== null && tenkan < kijun;
    case 'volume_above_avg':
      return volAvg !== null && c.volume > volAvg;
    case 'close < bb_lower':
      return bbLo !== null && c.close < bbLo;
    case 'close > bb_upper':
      return bbHi !== null && c.close > bbHi;
    case 'close > keltner_upper':
      return kcHi !== null && c.close > kcHi;
    case 'close < keltner_lower':
      return kcLo !== null && c.close < kcLo;
    default: {
      const m = NUMERIC_EXPR.exec(expr);
      if (!m) return false;
      const [, metric, op, valStr] = m;
      const target = Number(valStr);
      const map: Record<string, number | null> = {
        rsi_14: ind.rsi14[i],
        adx_14: ind.adx14[i],
        stoch_k: ind.stochK[i],
        cci_20: ind.cci20[i],
        mfi_14: ind.mfi14[i],
        roc_12: ind.roc12[i],
        macd_hist: ind.macdHist[i],
        cmf_20: ind.cmf20[i],
      };
      const obs = map[metric];
      if (obs === null || obs === undefined) return false;
      if (op === '>') return obs > target;
      if (op === '<') return obs < target;
      if (op === '>=') return obs >= target;
      return obs <= target;
    }
  }
}

/**
 * Strictly causal single-bar evaluator for a validated YAML strategy.
 * Only reads candles[i] and ind[i] — zero lookahead — so live paper bots
 * and causal prediction accuracy evaluators can run custom user strategies.
 */
export function evaluateYamlStrategyAtBar(
  strategy: ParsedYamlStrategy,
  candles: Candle[],
  ind: IndicatorSnapshot,
  i: number
): 'BUY' | 'SELL' | 'HOLD' {
  if (i < 25 || i >= candles.length) return 'HOLD';
  const exitHit = strategy.exitConditions.some((cond) => evalSingleCondition(cond, candles, ind, i));
  if (exitHit) return 'SELL';
  const entryHit = strategy.entryConditions.every((cond) => evalSingleCondition(cond, candles, ind, i));
  if (entryHit) return 'BUY';
  return 'HOLD';
}

const PERIODS_PER_YEAR: Record<string, number> = {
  '1m': 525_600,
  '5m': 105_120,
  '15m': 35_040,
  '1h': 8_760,
  '4h': 2_190,
  '1d': 365,
};

export function backtestYamlStrategy(params: {
  strategy: ParsedYamlStrategy;
  symbol: string;
  timeframe: Timeframe;
  candles: Candle[];
  provider: ProviderId;
  initialCapital?: number;
  feeBps?: number;
  slippageBps?: number;
}): BacktestResult {
  const { strategy, symbol, timeframe, candles, provider } = params;
  if (candles.length < 35) {
    throw new Error(`Need at least 35 candles to backtest ${strategy.name}.`);
  }

  const initialCapital = params.initialCapital ?? 100_000;
  const feeRate = (params.feeBps ?? 4) / 10_000;
  const slipRate = (params.slippageBps ?? 3) / 10_000;
  const riskPct = strategy.riskPerTradePct / 100;
  const stopMult = strategy.stopLossAtrMult;
  const takeProfitRR = strategy.takeProfitRR ?? null;
  const trailingStopAtrMult = strategy.trailingStopAtrMult ?? null;
  const cooldownBars = strategy.cooldownBars ?? 0;
  const ind = computeIndicatorSnapshot(candles);

  let cash = initialCapital;
  let qty = 0;
  let entryPrice = 0;
  let entryTime = 0;
  let entryFee = 0;
  let entrySlip = 0;
  let stopPrice = 0;
  let takeProfitPrice = 0;
  let highestSinceEntry = 0;
  let cooldownUntilBar = -1;
  let barsInMarket = 0;
  let peakEquity = initialCapital;
  let prevEquity = initialCapital;
  let pending: 'BUY' | 'SELL' | null = null;

  const trades: BacktestTrade[] = [];
  const equityCurve: BacktestResult['equityCurve'] = [];
  const barReturns: number[] = [];
  const firstClose = candles[0].close;

  for (let i = 0; i < candles.length; i++) {
    const bar = candles[i];

    if (pending === 'BUY' && qty === 0) {
      const fill = bar.open * (1 + slipRate);
      const atr = ind.atr14[i - 1] ?? bar.open * 0.015;
      const stopDist = Math.max(atr * stopMult, fill * 0.005);
      const buyQty = Math.min((cash * riskPct) / stopDist, (cash * 0.95) / (fill * (1 + feeRate)));
      if (buyQty > 0 && Number.isFinite(buyQty)) {
        const notional = buyQty * fill;
        const fee = notional * feeRate;
        cash -= notional + fee;
        qty = buyQty;
        entryPrice = fill;
        entryTime = bar.time;
        entryFee = fee;
        entrySlip = buyQty * bar.open * slipRate;
        stopPrice = fill - stopDist;
        takeProfitPrice = takeProfitRR && takeProfitRR > 0 ? fill + stopDist * takeProfitRR : 0;
        highestSinceEntry = Math.max(fill, bar.high);
      }
      pending = null;
    } else if (pending === 'SELL' && qty > 0) {
      const fill = bar.open * (1 - slipRate);
      const proceeds = qty * fill;
      const exitFee = proceeds * feeRate;
      const grossPnl = (fill - entryPrice) * qty;
      const fees = entryFee + exitFee;
      cash += proceeds - exitFee;
      trades.push({
        id: `YBT-${trades.length + 1}`,
        entryTime,
        exitTime: bar.time,
        side: 'LONG',
        entryPrice,
        exitPrice: fill,
        qty,
        grossPnl,
        fees,
        slippageCost: entrySlip + qty * bar.open * slipRate,
        netPnl: grossPnl - fees,
        returnPct: entryPrice > 0 ? ((fill - entryPrice) / entryPrice) * 100 : 0,
        exitReason: 'SIGNAL',
      });
      qty = 0;
      takeProfitPrice = 0;
      highestSinceEntry = 0;
      pending = null;
    }

    // Intra-bar Stop-Loss check (conservative: stop checked before take-profit)
    if (qty > 0 && bar.low <= stopPrice) {
      const raw = Math.min(bar.open, stopPrice);
      const fill = raw * (1 - slipRate);
      const proceeds = qty * fill;
      const exitFee = proceeds * feeRate;
      const grossPnl = (fill - entryPrice) * qty;
      const fees = entryFee + exitFee;
      cash += proceeds - exitFee;
      trades.push({
        id: `YBT-${trades.length + 1}`,
        entryTime,
        exitTime: bar.time,
        side: 'LONG',
        entryPrice,
        exitPrice: fill,
        qty,
        grossPnl,
        fees,
        slippageCost: entrySlip + qty * raw * slipRate,
        netPnl: grossPnl - fees,
        returnPct: entryPrice > 0 ? ((fill - entryPrice) / entryPrice) * 100 : 0,
        exitReason: 'STOP_LOSS',
      });
      qty = 0;
      takeProfitPrice = 0;
      highestSinceEntry = 0;
      if (cooldownBars > 0) cooldownUntilBar = i + cooldownBars;
    } else if (qty > 0 && takeProfitPrice > 0 && bar.high >= takeProfitPrice) {
      // Take-profit target hit
      const raw = Math.max(bar.open, takeProfitPrice);
      const fill = raw * (1 - slipRate * 0.5);
      const proceeds = qty * fill;
      const exitFee = proceeds * feeRate;
      const grossPnl = (fill - entryPrice) * qty;
      const fees = entryFee + exitFee;
      cash += proceeds - exitFee;
      trades.push({
        id: `YBT-${trades.length + 1}`,
        entryTime,
        exitTime: bar.time,
        side: 'LONG',
        entryPrice,
        exitPrice: fill,
        qty,
        grossPnl,
        fees,
        slippageCost: entrySlip + qty * raw * slipRate * 0.5,
        netPnl: grossPnl - fees,
        returnPct: entryPrice > 0 ? ((fill - entryPrice) / entryPrice) * 100 : 0,
        exitReason: 'SIGNAL',
      });
      qty = 0;
      takeProfitPrice = 0;
      highestSinceEntry = 0;
    }

    // Ratchet ATR trailing stop strictly after close for next bar (causal)
    if (qty > 0 && trailingStopAtrMult && trailingStopAtrMult > 0) {
      highestSinceEntry = Math.max(highestSinceEntry, bar.high);
      const atrNow = ind.atr14[i] ?? bar.close * 0.015;
      const trailed = highestSinceEntry - atrNow * trailingStopAtrMult;
      if (trailed > stopPrice) {
        stopPrice = trailed;
      }
    }

    if (i >= 25 && i < candles.length - 1) {
      const entryHit = strategy.entryConditions.every((cond) => evalSingleCondition(cond, candles, ind, i));
      const exitHit = strategy.exitConditions.some((cond) => evalSingleCondition(cond, candles, ind, i));
      if (qty === 0 && entryHit && !exitHit && i >= cooldownUntilBar) pending = 'BUY';
      else if (qty > 0 && exitHit) pending = 'SELL';
    }

    if (qty > 0) barsInMarket++;
    const equity = cash + qty * bar.close;
    if (equity > peakEquity) peakEquity = equity;
    const dd = peakEquity > 0 ? ((peakEquity - equity) / peakEquity) * 100 : 0;
    if (i > 0 && prevEquity > 0) barReturns.push((equity - prevEquity) / prevEquity);
    prevEquity = equity;
    equityCurve.push({
      time: bar.time,
      equity,
      drawdownPct: dd,
      benchmark: initialCapital * (bar.close / firstClose),
    });
  }

  const lastBar = candles[candles.length - 1];
  if (qty > 0) {
    const fill = lastBar.close * (1 - slipRate);
    const proceeds = qty * fill;
    const exitFee = proceeds * feeRate;
    const grossPnl = (fill - entryPrice) * qty;
    const fees = entryFee + exitFee;
    cash += proceeds - exitFee;
    trades.push({
      id: `YBT-${trades.length + 1}`,
      entryTime,
      exitTime: lastBar.time,
      side: 'LONG',
      entryPrice,
      exitPrice: fill,
      qty,
      grossPnl,
      fees,
      slippageCost: entrySlip + qty * lastBar.close * slipRate,
      netPnl: grossPnl - fees,
      returnPct: entryPrice > 0 ? ((fill - entryPrice) / entryPrice) * 100 : 0,
      exitReason: 'END_OF_DATA',
    });
  }

  const finalEquity = cash;
  const netPnl = finalEquity - initialCapital;
  const totalReturnPct = (netPnl / initialCapital) * 100;
  const benchmarkBuyHoldPct = ((lastBar.close - firstClose) / firstClose) * 100;
  const maxDrawdownPct = Math.max(0, ...equityCurve.map((p) => p.drawdownPct));
  const avgDrawdownPct = equityCurve.reduce((s, p) => s + p.drawdownPct, 0) / equityCurve.length;

  const ann = Math.sqrt(PERIODS_PER_YEAR[timeframe] ?? 365);
  const mean = barReturns.reduce((s, r) => s + r, 0) / Math.max(1, barReturns.length);
  const sd =
    barReturns.length > 1
      ? Math.sqrt(barReturns.reduce((s, r) => s + (r - mean) ** 2, 0) / (barReturns.length - 1))
      : 0;
  const down = barReturns.filter((r) => r < 0);
  const dsd = down.length > 0 ? Math.sqrt(down.reduce((s, r) => s + r * r, 0) / barReturns.length) : 0;

  const wins = trades.filter((t) => t.netPnl > 0);
  const losses = trades.filter((t) => t.netPnl <= 0);
  const gWin = wins.reduce((s, t) => s + t.netPnl, 0);
  const gLoss = Math.abs(losses.reduce((s, t) => s + t.netPnl, 0));

  const sorted = [...barReturns].sort((a, b) => a - b);
  const vIdx = Math.max(0, Math.floor(sorted.length * 0.05));
  const var95Pct = sorted.length > 0 ? Math.abs(Math.min(0, sorted[vIdx])) * 100 : 0;
  const tail = sorted.slice(0, Math.max(1, vIdx + 1));
  const cvar95 = tail.length > 0 ? Math.abs(Math.min(0, tail.reduce((s, r) => s + r, 0) / tail.length)) * 100 : 0;

  return {
    id: `YBT-${Date.now().toString(36).toUpperCase()}`,
    symbol,
    timeframe,
    strategyId: 'regime_adaptive',
    strategyName: `YAML: ${strategy.name}`,
    provider,
    candleCount: candles.length,
    startTime: candles[0].time,
    endTime: lastBar.time,
    initialCapital,
    finalEquity,
    assumptions: {
      feeBps: params.feeBps ?? 4,
      slippageBps: params.slippageBps ?? 3,
      executionModel: 'Declarative YAML causal rule evaluation; next-bar open fills; 1x max unlevered cash cap.',
      annualizationBasis: `${PERIODS_PER_YEAR[timeframe] ?? 365} periods/yr (${timeframe})`,
      disclaimer:
        'Historical simulation on genuine market data. Past backtest performance does not guarantee future returns.',
    },
    metrics: {
      totalReturnPct,
      netPnl,
      cagrPct: totalReturnPct,
      benchmarkBuyHoldPct,
      excessReturnPct: totalReturnPct - benchmarkBuyHoldPct,
      sharpeRatio: sd > 0 ? (mean / sd) * ann : 0,
      sortinoRatio: dsd > 0 ? (mean / dsd) * ann : 0,
      calmarRatio: maxDrawdownPct > 0 ? totalReturnPct / maxDrawdownPct : 0,
      maxDrawdownPct,
      avgDrawdownPct,
      profitFactor: gLoss > 0 ? gWin / gLoss : gWin > 0 ? 99 : 0,
      winRatePct: trades.length > 0 ? (wins.length / trades.length) * 100 : 0,
      totalTrades: trades.length,
      avgWin: wins.length > 0 ? gWin / wins.length : 0,
      avgLoss: losses.length > 0 ? -gLoss / losses.length : 0,
      expectancy: trades.length > 0 ? netPnl / trades.length : 0,
      exposurePct: (barsInMarket / candles.length) * 100,
      var95Pct,
      expectedShortfall95Pct: cvar95,
    },
    equityCurve,
    trades,
    generatedAt: Date.now(),
  };
}
