"""Native Textual Interactive Terminal UI for QUANT//OS."""

from __future__ import annotations

from textual.app import App, ComposeResult
from textual.containers import Horizontal, Vertical
from textual.widgets import DataTable, Footer, Header, Static

from quant_os.core.market_data import fetch_hyperliquid_orderbook, fetch_hyperliquid_quote


class QuantOSTerminalApp(App[None]):
    TITLE = "QUANT//OS — Native Quantitative Trading Terminal [PAPER MODE | LIVE LOCKED]"
    BINDINGS = [("r", "refresh_feeds", "Refresh Feeds"), ("q", "quit", "Quit")]

    CSS = """
    Screen { background: #070604; color: #ffb000; }
    #top-row { height: 1fr; }
    #watch { width: 45%; border: solid #7a551c; }
    #depth { width: 55%; border: solid #7a551c; padding: 1; }
    #status { height: 4; border: solid #7a551c; padding: 0 1; }
    """

    def compose(self) -> ComposeResult:
        yield Header(show_clock=True)
        with Vertical():
            with Horizontal(id="top-row"):
                yield DataTable(id="watch")
                yield Static("Loading genuine Hyperliquid L2 depth...", id="depth")
            yield Static("PAPER MODE ACTIVE · LIVE TRADING LOCKED · Press [R] to refresh", id="status")
        yield Footer()

    def on_mount(self) -> None:
        table = self.query_one("#watch", DataTable)
        table.add_columns("SYMBOL", "LAST", "PROVIDER", "STATUS", "LATENCY")
        self.action_refresh_feeds()
        self.set_interval(5.0, self.action_refresh_feeds)

    def action_refresh_feeds(self) -> None:
        table = self.query_one("#watch", DataTable)
        table.clear()
        for sym in ("BTC/USD", "ETH/USD", "SOL/USD", "BNB/USD", "XRP/USD"):
            try:
                q = fetch_hyperliquid_quote(sym)
                table.add_row(q.symbol, f"${q.price:,.2f}", q.provider, q.status, f"{q.latency_ms}ms")
            except Exception:
                table.add_row(sym, "UNAVAIL", "HYPERLIQUID", "DISCONNECTED", "--")

        depth_widget = self.query_one("#depth", Static)
        try:
            ob = fetch_hyperliquid_orderbook("BTC/USD")
            lines = [f"BTC/USD L2 ORDER BOOK ({ob['provider']} {ob['status']} · {ob['latency_ms']}ms)"]
            lines.append("ASKS:")
            for px, sz in reversed(ob["asks"][:5]):
                lines.append(f"  {px:10,.2f}  |  {sz:.4f}")
            lines.append(f"--- SPREAD: {ob['spread_bps']:.2f} bps ---")
            lines.append("BIDS:")
            for px, sz in ob["bids"][:5]:
                lines.append(f"  {px:10,.2f}  |  {sz:.4f}")
            depth_widget.update("\n".join(lines))
        except Exception as exc:
            depth_widget.update(f"Order book unavailable: {exc}")
