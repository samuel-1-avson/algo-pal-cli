# QUANT//OS Implementation Status Matrix

| Subsystem | Status | Notes |
| --- | --- | --- |
| Live Market Data (Hyperliquid, Kraken, Yahoo, ECB + Open ER-API GHS) | **IMPLEMENTED** | 33 instruments across Crypto, Major/Minor Forex, Metals/Energy Commodities, US Equities, Global Indices; live USD/EUR/GBP/GHS reporting FX. |
| Real-Time Browser WebSocket Engine | **IMPLEMENTED** | Live browser WebSockets to Hyperliquid (`wss://api.hyperliquid.xyz/ws`, `allMids`) and Kraken v2 (`wss://ws.kraken.com/v2`, `ticker`) with exponential backoff reconnection. |
| ASCII/Unicode Terminal Charting + Market Replay | **IMPLEMENTED** | OHLC, Heikin-Ashi, Line, Area; EMA20/50, VWAP, BB, Supertrend, Ichimoku, Keltner, S/R overlays; bar-by-bar causal Market Replay with zero look-ahead. |
| Expanded Causal Quantitative Indicators | **IMPLEMENTED** | SMA, EMA, WMA, HMA, VWAP, BB, Keltner, Supertrend, Ichimoku, RSI, Stochastic, CCI, Williams %R, ROC, MACD, ATR, ADX, OBV, MFI, CMF, Z-score, Fib, BOS/CHoCH, Regime classifier. |
| Quant Research Lab (Backtest, Optimization, Walk-Forward, Monte Carlo, YAML/AI) | **IMPLEMENTED** | 8 built-in strategies + zero-eval declarative YAML builder + Gemini natural-language-to-YAML compiler + multi-objective parameter grid + walk-forward OOS validation + seeded block-bootstrap Monte Carlo + JSON/CSV/MD/HTML exports. |
| SQLite Decimal OMS & Portfolio Attribution | **IMPLEMENTED** | Node 22 `node:sqlite` WAL relational store + `decimal.js` accounting + MARKET/LIMIT/STOP_LOSS/STOP_LIMIT/BRACKET/TWAP + TIF (`GTC`/`IOC`/`FOK`/`POST_ONLY`) + separate Deposit/Withdrawal ledger + Equity Curve & Attribution. |
| Centralized Risk Engine + Macro Blackout Windows | **IMPLEMENTED** | Global Kill Switch, concentration/notional/drawdown/freshness limits, live-trading hard lock, and official macro release calendar with configurable ±30m blackout guard. |
| Custom Alerts & Verified Webhooks | **IMPLEMENTED** | Price, RSI, and Portfolio Drawdown rules with cooldown deduplication, SQLite history, and HTTPS allowlisted webhook delivery (Discord, Telegram, Slack). |
| Operator RBAC & First-Run Admin Claim | **IMPLEMENTED** | `scrypt` hashed credentials persisted in SQLite, `QUANT_OS_ADMIN_PASSCODE` env override, in-memory HMAC-SHA256 Bearer tokens, and VIEWER/TRADER/ADMIN role checks. |
| AI Research Copilot (Server-Side Gemini) | **IMPLEMENTED** | `@google/genai` (`gemini-4-hydrogen`) grounded in live snapshots + natural-language YAML strategy compiler; strictly advisory. |
| Exportable Python Engine (`quant_os/`) | **IMPLEMENTED** | Typer CLI, Textual TUI, FastAPI server, causal ML pipeline (`scikit-learn`/optional `xgboost`/`IsolationForest`/PSI drift), SQLAlchemy PostgreSQL/SQLite models, and Hyperliquid Testnet / Alpaca Paper / OANDA Practice adapters (`AWAITING_CREDENTIALS` when keys absent). |
| Real-Money Live Trading Execution | **HARD-LOCKED** | Disabled by default across Web UI and Python engine; requires explicit server credentials and independent audit. |
