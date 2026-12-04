"""Genuine public market data adapters (Hyperliquid Mainnet & Kraken Public)."""

from __future__ import annotations

import time
from dataclasses import dataclass
from typing import Any

import httpx

HYPERLIQUID_INFO_URL = "https://api.hyperliquid.xyz/info"

INTERVAL_MS = {
    "1m": 60_000,
    "5m": 300_000,
    "15m": 900_000,
    "1h": 3_600_000,
    "4h": 14_400_000,
    "1d": 86_400_000,
}


@dataclass(frozen=True)
class Quote:
    symbol: str
    provider: str
    price: float
    prev_day_price: float | None
    funding_rate: float | None
    open_interest: float | None
    status: str
    timestamp_ms: int
    latency_ms: int


@dataclass(frozen=True)
class Candle:
    time_ms: int
    open: float
    high: float
    low: float
    close: float
    volume: float


def _hl_coin(symbol: str) -> str:
    return symbol.upper().split("/")[0]


def fetch_hyperliquid_quote(symbol: str, timeout: float = 6.0) -> Quote:
    """Fetch a genuine live perpetual quote from Hyperliquid mainnet info API."""
    coin = _hl_coin(symbol)
    t0 = time.monotonic()
    with httpx.Client(timeout=timeout) as client:
        resp = client.post(HYPERLIQUID_INFO_URL, json={"type": "metaAndAssetCtxs"})
        resp.raise_for_status()
        payload = resp.json()

    latency_ms = int((time.monotonic() - t0) * 1000)
    universe = payload[0]["universe"]
    ctxs = payload[1]
    idx = next((i for i, item in enumerate(universe) if item["name"] == coin), None)
    if idx is None:
        raise ValueError(f"Symbol {symbol} ({coin}) not found in Hyperliquid universe")

    ctx: dict[str, Any] = ctxs[idx]
    price = float(ctx.get("midPx") or ctx["markPx"])
    prev_px = float(ctx["prevDayPx"]) if ctx.get("prevDayPx") else None
    funding = float(ctx["funding"]) if ctx.get("funding") is not None else None
    oi = float(ctx["openInterest"]) if ctx.get("openInterest") is not None else None

    return Quote(
        symbol=symbol.upper(),
        provider="HYPERLIQUID",
        price=price,
        prev_day_price=prev_px,
        funding_rate=funding,
        open_interest=oi,
        status="LIVE",
        timestamp_ms=int(time.time() * 1000),
        latency_ms=latency_ms,
    )


def fetch_hyperliquid_candles(
    symbol: str, timeframe: str = "15m", limit: int = 120, timeout: float = 7.0
) -> list[Candle]:
    """Fetch genuine historical OHLCV candles from Hyperliquid mainnet."""
    if timeframe not in INTERVAL_MS:
        raise ValueError(f"Unsupported timeframe: {timeframe}")
    coin = _hl_coin(symbol)
    end_ms = int(time.time() * 1000)
    start_ms = end_ms - INTERVAL_MS[timeframe] * (limit + 5)

    with httpx.Client(timeout=timeout) as client:
        resp = client.post(
            HYPERLIQUID_INFO_URL,
            json={
                "type": "candleSnapshot",
                "req": {
                    "coin": coin,
                    "interval": timeframe,
                    "startTime": start_ms,
                    "endTime": end_ms,
                },
            },
        )
        resp.raise_for_status()
        rows = resp.json()

    candles = [
        Candle(
            time_ms=int(r["t"]),
            open=float(r["o"]),
            high=float(r["h"]),
            low=float(r["l"]),
            close=float(r["c"]),
            volume=float(r["v"]),
        )
        for r in rows
    ]
    candles.sort(key=lambda c: c.time_ms)
    return candles[-limit:]


def fetch_hyperliquid_orderbook(symbol: str, timeout: float = 6.0) -> dict[str, Any]:
    """Fetch genuine L2 order book snapshot from Hyperliquid mainnet."""
    coin = _hl_coin(symbol)
    t0 = time.monotonic()
    with httpx.Client(timeout=timeout) as client:
        resp = client.post(HYPERLIQUID_INFO_URL, json={"type": "l2Book", "coin": coin})
        resp.raise_for_status()
        data = resp.json()
    latency_ms = int((time.monotonic() - t0) * 1000)
    bids = [(float(l["px"]), float(l["sz"])) for l in data["levels"][0][:10]]
    asks = [(float(l["px"]), float(l["sz"])) for l in data["levels"][1][:10]]
    spread_abs = asks[0][0] - bids[0][0] if bids and asks else None
    mid = (asks[0][0] + bids[0][0]) / 2 if bids and asks else None
    spread_bps = (spread_abs / mid) * 10_000 if spread_abs is not None and mid else None
    return {
        "symbol": symbol.upper(),
        "provider": "HYPERLIQUID",
        "status": "LIVE" if bids and asks else "UNAVAILABLE",
        "bids": bids,
        "asks": asks,
        "spread_abs": spread_abs,
        "spread_bps": spread_bps,
        "latency_ms": latency_ms,
        "timestamp_ms": data.get("time", int(time.time() * 1000)),
    }
