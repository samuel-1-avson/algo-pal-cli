"""FastAPI Core Trading Gateway for QUANT//OS."""

from __future__ import annotations

from decimal import Decimal
from fastapi import FastAPI, HTTPException
from pydantic import BaseModel

from quant_os.core.market_data import (
    fetch_hyperliquid_candles,
    fetch_hyperliquid_orderbook,
    fetch_hyperliquid_quote,
)
from quant_os.core.risk_and_paper import PaperLedger
from quant_os.quant.backtester import run_ema_crossover_backtest

app = FastAPI(title="QUANT//OS Core Trading API", version="0.1.0")
ledger = PaperLedger()


class PaperOrderRequest(BaseModel):
    symbol: str
    side: str
    qty: str
    reduce_only: bool = False


class KillSwitchRequest(BaseModel):
    active: bool


@app.get("/api/v1/system/health")
def system_health() -> dict[str, object]:
    return {
        "status": "OK",
        "mode": "PAPER",
        "live_trading_locked": ledger.policy.live_trading_locked,
        "kill_switch_active": ledger.policy.kill_switch_active,
    }


@app.get("/api/v1/quotes/{symbol:path}")
def get_quote(symbol: str) -> dict[str, object]:
    try:
        q = fetch_hyperliquid_quote(symbol)
        return q.__dict__
    except Exception as exc:
        raise HTTPException(status_code=502, detail=str(exc)) from exc


@app.get("/api/v1/candles/{symbol:path}")
def get_candles(symbol: str, timeframe: str = "15m", limit: int = 120) -> dict[str, object]:
    try:
        candles = fetch_hyperliquid_candles(symbol, timeframe=timeframe, limit=limit)
        return {"symbol": symbol.upper(), "timeframe": timeframe, "candles": [c.__dict__ for c in candles]}
    except Exception as exc:
        raise HTTPException(status_code=502, detail=str(exc)) from exc


@app.get("/api/v1/orderbooks/{symbol:path}")
def get_orderbook(symbol: str) -> dict[str, object]:
    try:
        return fetch_hyperliquid_orderbook(symbol)
    except Exception as exc:
        raise HTTPException(status_code=502, detail=str(exc)) from exc


@app.post("/api/v1/backtests")
def post_backtest(symbol: str = "BTC/USD", timeframe: str = "15m") -> dict[str, object]:
    candles = fetch_hyperliquid_candles(symbol, timeframe=timeframe, limit=200)
    res = run_ema_crossover_backtest(symbol, timeframe, candles)
    return res.__dict__


@app.get("/api/v1/portfolio")
def get_portfolio() -> dict[str, object]:
    return {
        "mode": "PAPER",
        "cash_usd": str(ledger.cash_usd),
        "realized_pnl_usd": str(ledger.realized_pnl_usd),
        "total_fees_usd": str(ledger.total_fees_usd),
        "positions": {k: {"qty": str(v.qty), "avg_entry_price": str(v.avg_entry_price)} for k, v in ledger.positions.items()},
        "audit_count": len(ledger.audit_log),
    }


@app.post("/api/v1/orders/paper")
def submit_paper_order(req: PaperOrderRequest) -> dict[str, str]:
    q = fetch_hyperliquid_quote(req.symbol)
    return ledger.execute_paper_order(
        symbol=req.symbol.upper(),
        side=req.side.upper(),
        qty=Decimal(req.qty),
        price=Decimal(str(q.price)),
        reduce_only=req.reduce_only,
    )


@app.post("/api/v1/risk/kill-switch")
def toggle_kill_switch(req: KillSwitchRequest) -> dict[str, object]:
    ledger.policy.kill_switch_active = req.active
    return {"kill_switch_active": ledger.policy.kill_switch_active}
