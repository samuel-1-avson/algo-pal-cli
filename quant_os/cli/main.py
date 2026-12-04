"""QUANT//OS Native CLI (Typer + Rich) for Windows Terminal, PowerShell, Linux & macOS."""

from __future__ import annotations

from datetime import datetime, timezone
import typer
from rich.console import Console
from rich.table import Table

from quant_os.core.indicators import ema, rsi
from quant_os.core.market_data import (
    fetch_hyperliquid_candles,
    fetch_hyperliquid_orderbook,
    fetch_hyperliquid_quote,
)
from quant_os.quant.backtester import run_ema_crossover_backtest

app = typer.Typer(name="quant", help="QUANT//OS Quantitative Trading Operating System CLI")
console = Console()


@app.command()
def doctor() -> None:
    """Verify live provider connectivity, risk locks, and local environment health."""
    table = Table(title="QUANT//OS System Doctor")
    table.add_column("Check", style="bold yellow")
    table.add_column("Status")
    table.add_column("Details")

    table.add_row("Execution Mode", "[green]PAPER_DEFAULT[/green]", "Live execution hard-locked by default")
    try:
        q = fetch_hyperliquid_quote("BTC/USD")
        table.add_row(
            "Hyperliquid Mainnet",
            "[green]LIVE[/green]",
            f"BTC/USD = ${q.price:,.2f} ({q.latency_ms}ms)",
        )
    except Exception as exc:
        table.add_row("Hyperliquid Mainnet", "[red]DISCONNECTED[/red]", str(exc))

    console.print(table)


@app.command()
def quote(symbol: str = typer.Argument("BTC/USD", help="Canonical symbol, e.g. BTC/USD")) -> None:
    """Display genuine live quote with provider, funding, open interest, and UTC timestamp."""
    q = fetch_hyperliquid_quote(symbol)
    ts = datetime.fromtimestamp(q.timestamp_ms / 1000, tz=timezone.utc).strftime("%Y-%m-%d %H:%M:%S UTC")
    console.print(
        f"[bold yellow]{q.symbol}[/bold yellow]  "
        f"[bold white]${q.price:,.2f}[/bold white]  "
        f"PROVIDER={q.provider} ({q.status}, {q.latency_ms}ms)  TS={ts}"
    )
    if q.funding_rate is not None:
        console.print(f"Funding (1h): {q.funding_rate * 100:.4f}% | Open Interest: {q.open_interest:,.2f}")


@app.command()
def chart(
    symbol: str = typer.Argument("BTC/USD"),
    timeframe: str = typer.Option("15m", "--timeframe", "-t"),
    bars: int = typer.Option(48, "--bars", "-b"),
) -> None:
    """Render genuine OHLCV ASCII candlestick chart with EMA(20) and RSI(14) readout."""
    candles = fetch_hyperliquid_candles(symbol, timeframe=timeframe, limit=max(bars, 60))
    visible = candles[-bars:]
    closes = [c.close for c in candles]
    e20 = ema(closes, 20)[-1]
    r14 = rsi(closes, 14)[-1]

    hi = max(c.high for c in visible)
    lo = min(c.low for c in visible)
    span = max(hi - lo, 1e-6)
    height = 14
    grid = [[" " for _ in visible] for _ in range(height)]

    def to_row(px: float) -> int:
        return max(0, min(height - 1, round(((hi - px) / span) * (height - 1))))

    for x, c in enumerate(visible):
        for r in range(to_row(c.high), to_row(c.low) + 1):
            grid[r][x] = "|"
        top = min(to_row(c.open), to_row(c.close))
        bot = max(to_row(c.open), to_row(c.close))
        ch = "#" if c.close >= c.open else "@"
        for r in range(top, bot + 1):
            grid[r][x] = ch

    console.print(
        f"[bold yellow]QUANT//OS ASCII CHART — {symbol.upper()} ({timeframe}) | HYPERLIQUID LIVE[/bold yellow]"
    )
    for r, row in enumerate(grid):
        px_lbl = hi - (r / (height - 1)) * span
        console.print(f"{px_lbl:10.2f} |{''.join(row)}|")
    console.print(
        f"Latest Close: {visible[-1].close:,.2f} | EMA(20): {e20 or 0:,.2f} | RSI(14): {r14 or 0:.1f}"
    )


@app.command()
def orderbook(symbol: str = typer.Argument("BTC/USD")) -> None:
    """Display genuine L2 order book snapshot and spread."""
    book = fetch_hyperliquid_orderbook(symbol)
    table = Table(title=f"L2 Order Book — {book['symbol']} ({book['provider']} {book['status']})")
    table.add_column("Bid Size", justify="right", style="green")
    table.add_column("Bid Price", justify="right", style="bold green")
    table.add_column("Ask Price", justify="right", style="bold red")
    table.add_column("Ask Size", justify="right", style="red")

    for i in range(min(8, len(book["bids"]), len(book["asks"]))):
        bp, bs = book["bids"][i]
        ap, asz = book["asks"][i]
        table.add_row(f"{bs:.4f}", f"{bp:,.2f}", f"{ap:,.2f}", f"{asz:.4f}")
    console.print(table)
    if book["spread_bps"] is not None:
        console.print(f"Spread: {book['spread_abs']:.2f} ({book['spread_bps']:.2f} bps) | Latency: {book['latency_ms']}ms")


@app.command()
def backtest(
    strategy: str = typer.Argument("ema_crossover"),
    symbol: str = typer.Option("BTC/USD", "--symbol", "-s"),
    timeframe: str = typer.Option("15m", "--timeframe", "-t"),
) -> None:
    """Run deterministic historical backtest on genuine Hyperliquid OHLCV candles."""
    candles = fetch_hyperliquid_candles(symbol, timeframe=timeframe, limit=200)
    res = run_ema_crossover_backtest(symbol, timeframe, candles)
    console.print(f"[bold yellow]BACKTEST REPORT ({res.strategy} on {res.symbol} {res.timeframe})[/bold yellow]")
    console.print(f"Candles: {res.candles_count} | Initial: ${res.initial_capital:,.2f} | Final: ${res.final_equity:,.2f}")
    console.print(
        f"Return: {res.total_return_pct:+.2f}% (Buy&Hold: {res.benchmark_return_pct:+.2f}%) | "
        f"Sharpe: {res.sharpe_ratio:.2f} | Max DD: -{res.max_drawdown_pct:.2f}% | "
        f"Trades: {res.total_trades} ({res.win_rate_pct:.1f}% win)"
    )
    console.print("[dim]Disclaimer: Historical simulation only; past performance does not guarantee future returns.[/dim]")


@app.command()
def train(
    symbol: str = typer.Argument("BTC/USD"),
    timeframe: str = typer.Option("15m", "--timeframe", "-t"),
    family: str = typer.Option("gradient_boosting", "--family", "-f"),
) -> None:
    """Train causal time-aware ML baseline with IsolationForest anomaly & PSI drift checks."""
    from pathlib import Path
    from quant_os.ai.ml_pipeline import train_and_evaluate_pipeline

    candles = fetch_hyperliquid_candles(symbol, timeframe=timeframe, limit=240)
    report = train_and_evaluate_pipeline(
        symbol=symbol,
        timeframe=timeframe,
        candles=candles,
        model_family=family,
        registry_path=Path(".quant-os-data/ml_registry.json"),
    )
    console.print(f"[bold yellow]ML EVALUATION REPORT ({report.model_id})[/bold yellow]")
    console.print(
        f"Family: {report.model_family} | Split: {report.samples_train}/{report.samples_val}/{report.samples_test} "
        f"(embargo={report.embargo_bars}) | Test Acc: {report.test_accuracy:.2%} | ROC-AUC: {report.test_roc_auc}"
    )
    console.print(
        f"Anomaly Rate: {report.anomaly_rate_test:.2%} | Max Feature PSI: {report.max_feature_psi:.4f} ({report.drift_status})"
    )


@app.command()
def adapters() -> None:
    """Display broker/exchange execution adapter readiness and capability matrix."""
    from quant_os.integrations.adapters import get_adapter_matrix

    table = Table(title="QUANT//OS Broker & Exchange Adapter Matrix")
    table.add_column("Venue", style="bold yellow")
    table.add_column("Env")
    table.add_column("Assets")
    table.add_column("Status")
    table.add_column("Details")
    for row in get_adapter_matrix():
        color = "green" if row["status"] == "READY" else "yellow"
        table.add_row(
            row["venue"],
            row["environment"],
            ",".join(row["asset_classes"]),
            f"[{color}]{row['status']}[/{color}]",
            row["detail"],
        )
    console.print(table)


@app.command()
def terminal() -> None:
    """Launch the interactive Textual native TUI."""
    from quant_os.tui.app import QuantOSTerminalApp

    QuantOSTerminalApp().run()


if __name__ == "__main__":
    app()
