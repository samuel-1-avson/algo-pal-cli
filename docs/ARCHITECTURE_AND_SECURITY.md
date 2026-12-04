# QUANT//OS Architecture, Provider Capability Matrix & Security Model

## 1. Unified Architecture

QUANT//OS separates presentation from financial execution:
- **Client Interfaces**: Browser ASCII Terminal (`components/terminal/*`), Native Typer/Rich CLI (`quant_os/cli/main.py`), Native Textual TUI (`quant_os/tui/app.py`).
- **Server-Side Control & API Gateway**: Next.js App Router `/api/v1/*` routes and exportable FastAPI server (`quant_os/api/server.py`).
- **Core Trading Infrastructure**: Instrument Registry, Provider Adapters, Causal Technical Indicators, Strategy SDK, Chronological Backtester, Deterministic Risk Engine, Paper OMS/Portfolio Ledger, and Immutable Audit Log.

## 2. Provider Capability Matrix

| Provider | Asset Classes | Live Quotes | Historical OHLCV | L2 Order Book | Funding / OI | Execution Status |
| --- | --- | --- | --- | --- | --- | --- |
| Hyperliquid Mainnet | Crypto Perps | LIVE | LIVE | LIVE | LIVE | Paper (Web) / Testnet awaiting key |
| Kraken Public | Forex, Tokenized Gold | LIVE | LIVE | LIVE | N/A | Paper Only |
| Yahoo Finance v8 | Commodities, Stocks, Indices, FX | DELAYED | DELAYED | UNAVAILABLE | N/A | Paper Only (Indices Monitor-Only) |
| ECB Frankfurter | Reference FX | LIVE (Daily) | N/A | N/A | N/A | Portfolio Reporting Only |
| Federal Reserve / BBC RSS | Macro & Business News | LIVE | N/A | N/A | N/A | Intelligence Feed Only |

## 3. Security Architecture & AI Boundaries

1. **Server-Side Secret Isolation**: `GEMINI_API_KEY` and any optional broker credentials remain strictly server-side (`process.env`). Never exposed in client bundles.
2. **SSRF Protection**: Upstream market/news fetch targets are strictly allowlisted hostnames; user-supplied symbols are validated against `INSTRUMENT_REGISTRY`.
3. **AI Execution Isolation**: Gemini AI outputs are strictly advisory. The AI cannot access exchange credentials, submit orders, alter risk thresholds, or disarm the kill switch. External headlines are framed as untrusted data.
4. **Live Trading Readiness Gate**: Real-money execution remains locked (`liveTradingLocked: true`) until independent security auditing, reconciliation testing, and explicit multi-step operator approval are completed.
