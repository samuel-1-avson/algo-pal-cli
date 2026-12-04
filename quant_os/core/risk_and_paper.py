"""Centralized Risk Management Engine & Paper Portfolio Accounting (Decimal-safe)."""

from __future__ import annotations

import time
import uuid
from dataclasses import dataclass, field
from decimal import Decimal


@dataclass
class RiskPolicy:
    max_order_notional_usd: Decimal = Decimal("25000")
    max_position_concentration_pct: Decimal = Decimal("35")
    max_leverage: Decimal = Decimal("1")
    max_data_age_seconds: float = 180.0
    kill_switch_active: bool = False
    live_trading_locked: bool = True


@dataclass
class Position:
    symbol: str
    qty: Decimal
    avg_entry_price: Decimal


@dataclass
class PaperLedger:
    cash_usd: Decimal = Decimal("100000")
    realized_pnl_usd: Decimal = Decimal("0")
    total_fees_usd: Decimal = Decimal("0")
    positions: dict[str, Position] = field(default_factory=dict)
    audit_log: list[dict[str, str]] = field(default_factory=list)
    policy: RiskPolicy = field(default_factory=RiskPolicy)

    def evaluate_risk(
        self,
        symbol: str,
        side: str,
        qty: Decimal,
        price: Decimal,
        data_age_sec: float = 0.0,
        reduce_only: bool = False,
        mode: str = "PAPER",
    ) -> tuple[bool, list[str]]:
        reasons: list[str] = []
        existing = self.positions.get(symbol)
        cur_qty = existing.qty if existing else Decimal("0")
        is_risk_reducing = (
            side.upper() == "SELL" and cur_qty > 0 and qty <= cur_qty
        )

        if mode.upper() != "PAPER" and self.policy.live_trading_locked:
            reasons.append("LIVE_EXECUTION_LOCK: Real-money execution is disabled by default.")

        if self.policy.kill_switch_active and not (reduce_only and is_risk_reducing):
            reasons.append("GLOBAL_KILL_SWITCH: Active kill switch blocks risk-increasing orders.")

        if qty <= 0 or price <= 0:
            reasons.append("ORDER_PARAMETERS: Quantity and price must be positive.")

        if data_age_sec > self.policy.max_data_age_seconds:
            reasons.append(f"DATA_FRESHNESS: Market quote age {data_age_sec:.1f}s exceeds limit.")

        notional = qty * price
        if not is_risk_reducing:
            if notional > self.policy.max_order_notional_usd:
                reasons.append(
                    f"MAX_ORDER_NOTIONAL: ${notional:.2f} exceeds ${self.policy.max_order_notional_usd:.2f}."
                )
            if side.upper() == "BUY" and notional > self.cash_usd:
                reasons.append(
                    f"AVAILABLE_CAPITAL: Required ${notional:.2f} > cash ${self.cash_usd:.2f}."
                )
            if side.upper() == "SELL" and cur_qty < qty and self.policy.max_leverage <= 1:
                reasons.append("LEVERAGE_POLICY: Short selling disabled under 1x default policy.")

        return (len(reasons) == 0, reasons)

    def execute_paper_order(
        self,
        symbol: str,
        side: str,
        qty: Decimal,
        price: Decimal,
        fee_bps: Decimal = Decimal("4"),
        reduce_only: bool = False,
    ) -> dict[str, str]:
        approved, reasons = self.evaluate_risk(
            symbol=symbol, side=side, qty=qty, price=price, reduce_only=reduce_only
        )
        order_id = f"ORD-{uuid.uuid4().hex[:6].upper()}"
        if not approved:
            record = {
                "order_id": order_id,
                "status": "REJECTED",
                "reason": "; ".join(reasons),
                "timestamp": str(int(time.time())),
            }
            self.audit_log.append(record)
            return record

        notional = qty * price
        fee = notional * (fee_bps / Decimal("10000"))
        self.total_fees_usd += fee

        if side.upper() == "BUY":
            self.cash_usd -= notional + fee
            pos = self.positions.get(symbol)
            if pos:
                new_qty = pos.qty + qty
                pos.avg_entry_price = (pos.qty * pos.avg_entry_price + qty * price) / new_qty
                pos.qty = new_qty
            else:
                self.positions[symbol] = Position(symbol=symbol, qty=qty, avg_entry_price=price)
        else:
            self.cash_usd += notional - fee
            pos = self.positions.get(symbol)
            if pos:
                realized = (price - pos.avg_entry_price) * min(qty, pos.qty) - fee
                self.realized_pnl_usd += realized
                remaining = pos.qty - qty
                if remaining <= Decimal("0.00000001"):
                    del self.positions[symbol]
                else:
                    pos.qty = remaining

        record = {
            "order_id": order_id,
            "symbol": symbol,
            "side": side.upper(),
            "qty": str(qty),
            "fill_price": str(price),
            "fee_usd": f"{fee:.4f}",
            "status": "FILLED",
            "timestamp": str(int(time.time())),
        }
        self.audit_log.append(record)
        return record
