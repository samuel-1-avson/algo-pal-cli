"""Chronological event-driven historical backtester for QUANT//OS Python core."""

from __future__ import annotations

import math
from dataclasses import dataclass

from quant_os.core.indicators import atr, ema, rsi
from quant_os.core.market_data import Candle


@dataclass(frozen=True)
class BacktestSummary:
    symbol: str
    timeframe: str
    strategy: str
    candles_count: int
    initial_capital: float
    final_equity: float
    total_return_pct: float
    benchmark_return_pct: float
    max_drawdown_pct: float
    sharpe_ratio: float
    total_trades: int
    win_rate_pct: float


def run_ema_crossover_backtest(
    symbol: str,
    timeframe: str,
    candles: list[Candle],
    initial_capital: float = 100_000.0,
    fee_bps: float = 4.0,
    slippage_bps: float = 3.0,
) -> BacktestSummary:
    if len(candles) < 55:
        raise ValueError("Need at least 55 candles for EMA(20/50) crossover backtest.")

    closes = [c.close for c in candles]
    ema20 = ema(closes, 20)
    ema50 = ema(closes, 50)
    rsi14 = rsi(closes, 14)
    atr14 = atr(candles, 14)

    fee_rate = fee_bps / 10_000.0
    slip_rate = slippage_bps / 10_000.0

    cash = initial_capital
    qty = 0.0
    entry_px = 0.0
    stop_px = 0.0
    pending: str | None = None
    trades_pnl: list[float] = []
    peak = initial_capital
    max_dd = 0.0
    prev_eq = initial_capital
    returns: list[float] = []

    for i, bar in enumerate(candles):
        if pending == "BUY" and qty == 0.0:
            fill = bar.open * (1.0 + slip_rate)
            stop_dist = max((atr14[i - 1] or bar.open * 0.015) * 2.0, fill * 0.005)
            risk_qty = (cash * 0.01) / stop_dist
            max_qty = (cash * 0.95) / (fill * (1.0 + fee_rate))
            qty = min(risk_qty, max_qty)
            cash -= qty * fill * (1.0 + fee_rate)
            entry_px = fill
            stop_px = fill - stop_dist
            pending = None
        elif pending == "SELL" and qty > 0.0:
            fill = bar.open * (1.0 - slip_rate)
            proceeds = qty * fill
            fee = proceeds * fee_rate
            cash += proceeds - fee
            trades_pnl.append((fill - entry_px) * qty - fee)
            qty = 0.0
            pending = None

        if qty > 0.0 and bar.low <= stop_px:
            fill = min(bar.open, stop_px) * (1.0 - slip_rate)
            proceeds = qty * fill
            fee = proceeds * fee_rate
            cash += proceeds - fee
            trades_pnl.append((fill - entry_px) * qty - fee)
            qty = 0.0

        if i >= 51 and i < len(candles) - 1:
            e20, pe20 = ema20[i], ema20[i - 1]
            e50, pe50 = ema50[i], ema50[i - 1]
            r = rsi14[i] or 50.0
            if e20 and pe20 and e50 and pe50:
                if pe20 <= pe50 and e20 > e50 and r > 48.0 and qty == 0.0:
                    pending = "BUY"
                elif pe20 >= pe50 and e20 < e50 and qty > 0.0:
                    pending = "SELL"

        eq = cash + qty * bar.close
        peak = max(peak, eq)
        dd = ((peak - eq) / peak) * 100.0 if peak > 0 else 0.0
        max_dd = max(max_dd, dd)
        if i > 0 and prev_eq > 0:
            returns.append((eq - prev_eq) / prev_eq)
        prev_eq = eq

    if qty > 0.0:
        last_fill = candles[-1].close * (1.0 - slip_rate)
        proceeds = qty * last_fill
        fee = proceeds * fee_rate
        cash += proceeds - fee
        trades_pnl.append((last_fill - entry_px) * qty - fee)
        qty = 0.0

    total_ret = ((cash - initial_capital) / initial_capital) * 100.0
    bench_ret = ((candles[-1].close - candles[0].close) / candles[0].close) * 100.0
    mean_r = sum(returns) / len(returns) if returns else 0.0
    std_r = (
        math.sqrt(sum((r - mean_r) ** 2 for r in returns) / max(1, len(returns) - 1))
        if len(returns) > 1
        else 0.0
    )
    sharpe = (mean_r / std_r) * math.sqrt(35_040) if std_r > 0 else 0.0
    wins = sum(1 for p in trades_pnl if p > 0)
    win_rate = (wins / len(trades_pnl)) * 100.0 if trades_pnl else 0.0

    return BacktestSummary(
        symbol=symbol.upper(),
        timeframe=timeframe,
        strategy="ema_crossover",
        candles_count=len(candles),
        initial_capital=initial_capital,
        final_equity=cash,
        total_return_pct=total_ret,
        benchmark_return_pct=bench_ret,
        max_drawdown_pct=max_dd,
        sharpe_ratio=sharpe,
        total_trades=len(trades_pnl),
        win_rate_pct=win_rate,
    )
