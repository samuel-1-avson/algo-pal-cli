"""Pytest suite for QUANT//OS Python core (indicators, risk engine, kill switch, backtester)."""

from decimal import Decimal

from quant_os.core.indicators import ema, rsi, sma
from quant_os.core.market_data import Candle
from quant_os.core.risk_and_paper import PaperLedger
from quant_os.quant.backtester import run_ema_crossover_backtest


def test_sma_and_ema_causality() -> None:
    vals = [10.0, 20.0, 30.0, 40.0, 50.0]
    assert sma(vals, 3) == [None, None, 20.0, 30.0, 40.0]
    assert ema(vals, 3)[2] == 20.0
    assert rsi([float(i) for i in range(1, 30)], 14)[-1] == 100.0


def test_kill_switch_and_live_lock() -> None:
    ledger = PaperLedger()
    # Live mode must be blocked by default
    ok_live, reasons_live = ledger.evaluate_risk(
        "BTC/USD", "BUY", Decimal("0.1"), Decimal("60000"), mode="LIVE"
    )
    assert not ok_live
    assert any("LIVE_EXECUTION_LOCK" in r for r in reasons_live)

    # Buy in paper mode succeeds
    fill = ledger.execute_paper_order("BTC/USD", "BUY", Decimal("0.1"), Decimal("60000"))
    assert fill["status"] == "FILLED"
    assert "BTC/USD" in ledger.positions

    # Arm kill switch -> new BUY blocked, reduce-only SELL permitted
    ledger.policy.kill_switch_active = True
    blocked = ledger.execute_paper_order("BTC/USD", "BUY", Decimal("0.05"), Decimal("60000"))
    assert blocked["status"] == "REJECTED"

    closed = ledger.execute_paper_order(
        "BTC/USD", "SELL", Decimal("0.1"), Decimal("61000"), reduce_only=True
    )
    assert closed["status"] == "FILLED"
    assert "BTC/USD" not in ledger.positions
    assert ledger.realized_pnl_usd > Decimal("0")


def test_backtester_determinism() -> None:
    prices = [100 - i * 0.2 for i in range(60)] + [88 + i * 0.8 for i in range(45)] + [124 - i * 0.9 for i in range(25)]
    candles = [
        Candle(
            time_ms=1_700_000_000_000 + i * 900_000,
            open=prices[i - 1] if i > 0 else p,
            high=p * 1.004,
            low=p * 0.996,
            close=p,
            volume=500.0,
        )
        for i, p in enumerate(prices)
    ]
    summary = run_ema_crossover_backtest("BTC/USD", "15m", candles)
    assert summary.candles_count == len(candles)
    assert summary.total_trades >= 1
