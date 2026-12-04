# QUANT//OS — Advanced Multi-Asset Quantitative Trading Operating System

QUANT//OS is a modular, dual-layer quantitative trading terminal combining:

1. **Browser-Based ASCII Terminal (Next.js App Router + TypeScript)** — runs directly in Google AI Studio and consumes genuine public market data (Hyperliquid Mainnet, Kraken Public, Yahoo Finance, ECB Frankfurter FX, Federal Reserve & BBC Business RSS) via server-side API routes.
2. **Exportable Native Python Quantitative Engine (`quant_os/`)** — Typer/Rich CLI, Textual interactive TUI, FastAPI gateway, headless paper bot worker, and Docker Compose stack.

## Safety & Authenticity Principles

- **Genuine Market Data Only**: Every price, candle, and order book level includes its provider and UTC timestamp. Unavailable L2 depth or disconnected feeds display explicit warnings—never fabricated data.
- **Paper Trading by Default**: Starts with $100,000 virtual USD. Real-money live execution is hard-locked (`QUANT_OS_LIVE_EXECUTION_ENABLED=false`).
- **Centralized Deterministic Risk Engine**: Every paper order and bot signal passes through pre-trade risk validation (kill switch, notional cap, concentration cap, 1x default leverage, stale-feed check, spread check).
- **Advisory-Only AI**: Server-side Gemini AI Research Copilot (`gemini-4-hydrogen`) is strictly read-only/advisory and has zero access to exchange credentials or direct order execution.

## Local Installation (Native Python Engine)

### Linux / macOS
```bash
python3 -m venv .venv
source .venv/bin/activate
pip install -e ".[dev]"
quant doctor
quant terminal
```

### Windows (PowerShell)
```powershell
python -m venv .venv
.\.venv\Scripts\Activate.ps1
pip install -e ".[dev]"
quant doctor
quant terminal
```

### Docker Compose (FastAPI + Headless Paper Worker)
```bash
docker compose up --build
```

## Documentation
- `docs/IMPLEMENTATION_STATUS.md` — Honest module-by-module status matrix.
- `docs/ARCHITECTURE_AND_SECURITY.md` — System architecture, provider capabilities, security model, and live trading readiness checklist.
