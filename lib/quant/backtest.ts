import type {
  BacktestRequest,
  BacktestResult,
  BacktestTrade,
  Candle,
  ProviderId,
} from '../types';
import { computeIndicatorSnapshot } from './indicators';
import { evaluateStrategyAtBar, getStrategyDefinition } from './strategies';

/**
 * Chronological, event-driven historical backtesting engine.
 * - Uses genuine historical OHLCV candles.
 * - Enforces strict causality: signal on bar i executes at bar i+1 open (or bar i close on final mark),
 *   preventing look-ahead bias.
 * - Includes realistic taker fees, slippage, ATR stop-loss, and buy-and-hold benchmark comparison.
 */

const PERIODS_PER_YEAR: Record<string, number> = {
  '1m': 525_600,
  '5m': 105_120,
  '15m': 35_040,
  '1h': 8_760,
  '4h': 2_190,
  '1d': 365,
};

export function runHistoricalBacktest(
  req: BacktestRequest,
  candles: Candle[],
  provider: ProviderId
): BacktestResult {
  if (candles.length < 35) {
    throw new Error(
      `Insufficient historical candles for ${req.symbol} (${candles.length} received, minimum 35 required).`
    );
  }

  const strategy = getStrategyDefinition(req.strategyId);
  const indicators = computeIndicatorSnapshot(candles);

  const feeRate = Math.max(0, req.feeBps) / 10_000;
  const slipRate = Math.max(0, req.slippageBps) / 10_000;
  const riskPct = Math.min(5, Math.max(0.1, req.riskPerTradePct)) / 100;
  const stopMult = Math.max(0.5, req.stopLossAtrMult);

  let cash = req.initialCapital;
  let positionQty = 0;
  let entryPrice = 0;
  let entryTime = 0;
  let entryFee = 0;
  let entrySlippage = 0;
  let stopLossPrice = 0;
  let barsInMarket = 0;

  const trades: BacktestTrade[] = [];
  const equityCurve: BacktestResult['equityCurve'] = [];
  const barReturns: number[] = [];

  const firstClose = candles[0].close;
  let peakEquity = req.initialCapital;
  let prevEquity = req.initialCapital;
  let pendingSignal: 'BUY' | 'SELL' | null = null;

  for (let i = 0; i < candles.length; i++) {
    const bar = candles[i];

    // 1. Execute pending signal from bar i-1 at bar i open (no look-ahead)
    if (pendingSignal === 'BUY' && positionQty === 0) {
      const fillPrice = bar.open * (1 + slipRate);
      const atrVal = indicators.atr14[i - 1] ?? bar.open * 0.015;
      const stopDist = Math.max(atrVal * stopMult, fillPrice * 0.005);
      // Position sizing bounded by risk budget AND 95% cash cap (1x max leverage)
      const riskBudget = cash * riskPct;
      const riskQty = riskBudget / stopDist;
      const maxAffordableQty = (cash * 0.95) / (fillPrice * (1 + feeRate));
      const qty = Math.min(riskQty, maxAffordableQty);

      if (qty > 0 && Number.isFinite(qty)) {
        const notional = qty * fillPrice;
        const fee = notional * feeRate;
        cash -= notional + fee;
        positionQty = qty;
        entryPrice = fillPrice;
        entryTime = bar.time;
        entryFee = fee;
        entrySlippage = qty * bar.open * slipRate;
        stopLossPrice = fillPrice - stopDist;
      }
      pendingSignal = null;
    } else if (pendingSignal === 'SELL' && positionQty > 0) {
      const fillPrice = bar.open * (1 - slipRate);
      const proceeds = positionQty * fillPrice;
      const exitFee = proceeds * feeRate;
      const exitSlip = positionQty * bar.open * slipRate;
      const grossPnl = (fillPrice - entryPrice) * positionQty;
      const totalFees = entryFee + exitFee;
      const netPnl = grossPnl - totalFees;

      cash += proceeds - exitFee;
      trades.push({
        id: `BT-${trades.length + 1}`,
        entryTime,
        exitTime: bar.time,
        side: 'LONG',
        entryPrice,
        exitPrice: fillPrice,
        qty: positionQty,
        grossPnl,
        fees: totalFees,
        slippageCost: entrySlippage + exitSlip,
        netPnl,
        returnPct: entryPrice > 0 ? ((fillPrice - entryPrice) / entryPrice) * 100 : 0,
        exitReason: 'SIGNAL',
      });
      positionQty = 0;
      pendingSignal = null;
    }

    // 2. Check intra-bar stop-loss (conservative assumption: stop triggers if bar.low <= stopLossPrice)
    if (positionQty > 0 && bar.low <= stopLossPrice) {
      const rawStopFill = Math.min(bar.open, stopLossPrice);
      const fillPrice = rawStopFill * (1 - slipRate);
      const proceeds = positionQty * fillPrice;
      const exitFee = proceeds * feeRate;
      const exitSlip = positionQty * rawStopFill * slipRate;
      const grossPnl = (fillPrice - entryPrice) * positionQty;
      const totalFees = entryFee + exitFee;
      const netPnl = grossPnl - totalFees;

      cash += proceeds - exitFee;
      trades.push({
        id: `BT-${trades.length + 1}`,
        entryTime,
        exitTime: bar.time,
        side: 'LONG',
        entryPrice,
        exitPrice: fillPrice,
        qty: positionQty,
        grossPnl,
        fees: totalFees,
        slippageCost: entrySlippage + exitSlip,
        netPnl,
        returnPct: entryPrice > 0 ? ((fillPrice - entryPrice) / entryPrice) * 100 : 0,
        exitReason: 'STOP_LOSS',
      });
      positionQty = 0;
    }

    // 3. Evaluate strategy signal on bar close (queued for next bar open)
    if (i < candles.length - 1) {
      const sig = evaluateStrategyAtBar(req.strategyId, candles, indicators, i);
      if (sig === 'BUY' && positionQty === 0) pendingSignal = 'BUY';
      else if (sig === 'SELL' && positionQty > 0) pendingSignal = 'SELL';
    }

    if (positionQty > 0) barsInMarket++;

    // 4. Mark-to-market equity
    const equity = cash + positionQty * bar.close;
    if (equity > peakEquity) peakEquity = equity;
    const drawdownPct = peakEquity > 0 ? ((peakEquity - equity) / peakEquity) * 100 : 0;
    const benchmark = req.initialCapital * (bar.close / firstClose);

    if (i > 0 && prevEquity > 0) {
      barReturns.push((equity - prevEquity) / prevEquity);
    }
    prevEquity = equity;

    equityCurve.push({
      time: bar.time,
      equity,
      drawdownPct,
      benchmark,
    });
  }

  // Close open position at final candle close for clean realized accounting
  const lastBar = candles[candles.length - 1];
  if (positionQty > 0) {
    const fillPrice = lastBar.close * (1 - slipRate);
    const proceeds = positionQty * fillPrice;
    const exitFee = proceeds * feeRate;
    const grossPnl = (fillPrice - entryPrice) * positionQty;
    const totalFees = entryFee + exitFee;
    const netPnl = grossPnl - totalFees;
    cash += proceeds - exitFee;
    trades.push({
      id: `BT-${trades.length + 1}`,
      entryTime,
      exitTime: lastBar.time,
      side: 'LONG',
      entryPrice,
      exitPrice: fillPrice,
      qty: positionQty,
      grossPnl,
      fees: totalFees,
      slippageCost: entrySlippage + positionQty * lastBar.close * slipRate,
      netPnl,
      returnPct: entryPrice > 0 ? ((fillPrice - entryPrice) / entryPrice) * 100 : 0,
      exitReason: 'END_OF_DATA',
    });
    positionQty = 0;
  }

  const finalEquity = cash;
  const netPnl = finalEquity - req.initialCapital;
  const totalReturnPct = (netPnl / req.initialCapital) * 100;
  const benchmarkBuyHoldPct = ((lastBar.close - firstClose) / firstClose) * 100;
  const excessReturnPct = totalReturnPct - benchmarkBuyHoldPct;

  const elapsedYears = Math.max(
    (lastBar.time - candles[0].time) / (365.25 * 86_400_000),
    1 / 365.25
  );
  const cagrPct =
    finalEquity > 0
      ? (Math.pow(finalEquity / req.initialCapital, 1 / elapsedYears) - 1) * 100
      : -100;

  const maxDrawdownPct = Math.max(0, ...equityCurve.map((p) => p.drawdownPct));
  const avgDrawdownPct =
    equityCurve.reduce((s, p) => s + p.drawdownPct, 0) / Math.max(1, equityCurve.length);

  // Risk-adjusted ratios (Sharpe, Sortino, Calmar)
  const annFactor = Math.sqrt(PERIODS_PER_YEAR[req.timeframe] ?? 365);
  const meanRet =
    barReturns.length > 0 ? barReturns.reduce((s, r) => s + r, 0) / barReturns.length : 0;
  const stdRet =
    barReturns.length > 1
      ? Math.sqrt(
          barReturns.reduce((s, r) => s + (r - meanRet) ** 2, 0) / (barReturns.length - 1)
        )
      : 0;
  const downsideRets = barReturns.filter((r) => r < 0);
  const downsideDev =
    downsideRets.length > 0
      ? Math.sqrt(downsideRets.reduce((s, r) => s + r * r, 0) / barReturns.length)
      : 0;

  const sharpeRatio = stdRet > 0 ? (meanRet / stdRet) * annFactor : 0;
  const sortinoRatio = downsideDev > 0 ? (meanRet / downsideDev) * annFactor : 0;
  const calmarRatio = maxDrawdownPct > 0 ? cagrPct / maxDrawdownPct : 0;

  // Trade statistics
  const wins = trades.filter((t) => t.netPnl > 0);
  const losses = trades.filter((t) => t.netPnl <= 0);
  const grossWin = wins.reduce((s, t) => s + t.netPnl, 0);
  const grossLossAbs = Math.abs(losses.reduce((s, t) => s + t.netPnl, 0));
  const profitFactor = grossLossAbs > 0 ? grossWin / grossLossAbs : grossWin > 0 ? 99 : 0;
  const winRatePct = trades.length > 0 ? (wins.length / trades.length) * 100 : 0;
  const avgWin = wins.length > 0 ? grossWin / wins.length : 0;
  const avgLoss = losses.length > 0 ? -grossLossAbs / losses.length : 0;
  const expectancy = trades.length > 0 ? netPnl / trades.length : 0;
  const exposurePct = (barsInMarket / candles.length) * 100;

  // Historical VaR 95% & Expected Shortfall (CVaR 95%) on per-bar returns
  const sortedRets = [...barReturns].sort((a, b) => a - b);
  const varIdx = Math.max(0, Math.floor(sortedRets.length * 0.05));
  const var95Pct = sortedRets.length > 0 ? Math.abs(Math.min(0, sortedRets[varIdx])) * 100 : 0;
  const tailSlice = sortedRets.slice(0, Math.max(1, varIdx + 1));
  const expectedShortfall95Pct =
    tailSlice.length > 0
      ? Math.abs(Math.min(0, tailSlice.reduce((s, r) => s + r, 0) / tailSlice.length)) * 100
      : 0;

  return {
    id: `BT-${Date.now().toString(36).toUpperCase()}`,
    symbol: req.symbol,
    timeframe: req.timeframe,
    strategyId: req.strategyId,
    strategyName: strategy.name,
    provider,
    candleCount: candles.length,
    startTime: candles[0].time,
    endTime: lastBar.time,
    initialCapital: req.initialCapital,
    finalEquity,
    assumptions: {
      feeBps: req.feeBps,
      slippageBps: req.slippageBps,
      executionModel: 'Next-bar open fills with conservative intra-bar stop-loss precedence; 1x max unlevered cash cap.',
      annualizationBasis: `${PERIODS_PER_YEAR[req.timeframe] ?? 365} periods/yr (${req.timeframe})`,
      disclaimer:
        'Historical simulation on genuine market data. Past backtest performance does not guarantee future returns.',
    },
    metrics: {
      totalReturnPct,
      netPnl,
      cagrPct: Math.max(-100, Math.min(9999, cagrPct)),
      benchmarkBuyHoldPct,
      excessReturnPct,
      sharpeRatio,
      sortinoRatio,
      calmarRatio,
      maxDrawdownPct,
      avgDrawdownPct,
      profitFactor,
      winRatePct,
      totalTrades: trades.length,
      avgWin,
      avgLoss,
      expectancy,
      exposurePct,
      var95Pct,
      expectedShortfall95Pct,
    },
    equityCurve,
    trades,
    generatedAt: Date.now(),
  };
}
