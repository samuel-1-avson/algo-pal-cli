"""Headless Paper Trading Bot Worker for continuous local/Docker execution."""

from __future__ import annotations

import time
from decimal import Decimal

from quant_os.core.indicators import ema, rsi
from quant_os.core.market_data import fetch_hyperliquid_candles
from quant_os.core.risk_and_paper import PaperLedger


def run_worker_once(ledger: PaperLedger, symbol: str = "BTC/USD", timeframe: str = "15m") -> str:
    if ledger.policy.kill_switch_active:
        return "HALTED: Global kill switch active."
    candles = fetch_hyperliquid_candles(symbol, timeframe=timeframe, limit=80)
    closes = [c.close for c in candles]
    e20 = ema(closes, 20)
    e50 = ema(closes, 50)
    r14 = rsi(closes, 14)

    if len(candles) < 52 or e20[-1] is None or e50[-1] is None or e20[-2] is None or e50[-2] is None:
        return "WARMUP: Insufficient candles."

    price = Decimal(str(candles[-1].close))
    has_pos = symbol in ledger.positions
    if e20[-2] <= e50[-2] and e20[-1] > e50[-1] and (r14[-1] or 50) > 48 and not has_pos:
        qty = (Decimal("5000") / price).quantize(Decimal("0.0001"))
        res = ledger.execute_paper_order(symbol, "BUY", qty, price)
        return f"SIGNAL BUY -> {res['status']} ({res['order_id']})"
    if e20[-2] >= e50[-2] and e20[-1] < e50[-1] and has_pos:
        pos = ledger.positions[symbol]
        res = ledger.execute_paper_order(symbol, "SELL", pos.qty, price, reduce_only=True)
        return f"SIGNAL SELL -> {res['status']} ({res['order_id']})"
    return f"HOLD @ ${price:,.2f} (EMA20={e20[-1]:,.2f}, EMA50={e50[-1]:,.2f}, RSI={r14[-1] or 0:.1f})"


if __name__ == "__main__":
    paper_ledger = PaperLedger()
    print("[QUANT//OS WORKER] Started in PAPER MODE (Live Execution Locked).")
    while True:
        try:
            msg = run_worker_once(paper_ledger)
            print(f"[QUANT//OS WORKER] {msg}", flush=True)
        except Exception as exc:
            print(f"[QUANT//OS WORKER ERROR] {exc}", flush=True)
        time.sleep(60)
