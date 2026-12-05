# Algo Pal CLI (QUANT//OS): Project Audit Report

| | |
| --- | --- |
| **Audit date** | 2026-12-05 |
| **Commit audited** | `1689d0f` (branch `main`) |
| **Scope** | Every source file in the repository: Next.js/TypeScript web terminal (`app/`, `components/`, `lib/`), Python engine (`quant_os/`), tests, configs, Docker files, and existing docs |
| **Method** | Line-by-line static review of the engine, risk, accounting, market data, quant, AI, auth, and API layers. Structural review of the UI components |
| **Not done** | Build, type-check, and test runs. The shell was unavailable in the audit session, so nothing was executed. The commands to run are in [Section 11](#11-verification-commands-run-these-locally) |

Companion documents:

- [ARCHITECTURE_CURRENT.md](ARCHITECTURE_CURRENT.md): how the current system is built, with diagrams and workflows
- [../rust-tui/TARGET_ARCHITECTURE.md](../rust-tui/TARGET_ARCHITECTURE.md): the proposed Rust TUI architecture
- [../rust-tui/FEATURES_AND_TECH_STACK.md](../rust-tui/FEATURES_AND_TECH_STACK.md): recommended features and technologies
- [../rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md](../rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md): phased roadmap and implementation plan

---

## 1. Executive summary

**What it is.** Algo Pal CLI, branded in the code as **QUANT//OS**, is a multi-asset quantitative trading terminal with a retro ASCII look. It pulls public market data (Hyperliquid, Kraken, Yahoo Finance, ECB/Frankfurter FX, Federal Reserve and BBC RSS). On that data it computes 23 technical indicators, runs 14 built-in strategies and a safe YAML strategy language, and backtests and validates strategies. It also runs a paper-trading order management system (OMS) with a risk engine and kill switch, operates paper "bots", and wraps it all in a Gemini-powered research copilot. It was built in Google AI Studio as a Next.js web app. A small Python package (`quant_os/`) sketches a native CLI/TUI version.

**Verdict.** This is an **ambitious and well-conceived prototype**, and in practice the most valuable thing about it is that it works as a **product specification**. The domain model, safety philosophy, and feature set are strong and are worth carrying into the Rust rewrite. The runtime architecture, accounting integrity, and statistical rigor are not at the level that real-money (or even trustworthy paper) trading requires. Several features claimed as "IMPLEMENTED" are partial, heuristic, or broken.

### Rating

| Lens | Score | One-line reason |
| --- | --- | --- |
| **As a prototype and product spec** | **7.5 / 10** | Broad, coherent feature set, safety-first design, clean typed domain model, pure-function quant library with tests |
| **As trading software** | **3 / 10** | Bots run only while a browser tab is open, the daily-loss breaker never resets, live signals use unfinished candles, research statistics run on samples too small to mean anything, and RBAC is open by default |
| **Blended overall** | **5.5 / 10** | Excellent foundation to rewrite from. Not something to trust with capital in its current form |

The full scorecard is in [Section 5](#5-scorecard).

### The 8 things you most need to know

1. **There is no server-side scheduler.** Paper bots only run when a browser tab calls `tick_bots` every 15 s ([ExecutionLogPanel.tsx:104-124](../../components/terminal/ExecutionLogPanel.tsx#L104-L124)). Resting limit/stop orders and bracket SL/TP only fill when some API request happens to load the engine ([store.ts:678-684](../../lib/engine/store.ts#L678-L684)). Close the tab and the "trading system" stops. Fixing this is the main architectural reason to rewrite.
2. **The daily-loss circuit breaker never resets.** `dailyStartEquityUsd` is set once at account creation ([store.ts:94](../../lib/engine/store.ts#L94)) and changes only on deposits and withdrawals ([store.ts:1147](../../lib/engine/store.ts#L1147)). `DAILY_LOSS_BREAKER` ([risk.ts:216-220](../../lib/engine/risk.ts#L216-L220)) therefore measures loss since inception, not loss today.
3. **Live bots evaluate unfinished candles.** Backtests do not. Bots call the strategy on `candles.length - 1` ([engine/route.ts:402-414](../../app/api/v1/engine/route.ts#L402-L414)), and Hyperliquid candles are fetched up to "now" ([providers.ts:203-218](../../lib/market/providers.ts#L203-L218)), so the last bar is still forming. Signals can appear and then vanish mid-bar, and live behavior diverges from backtest results.
4. **Research statistics run on samples too small to be meaningful.** Backtests use 240 bars ([backtests/route.ts:94](../../app/api/v1/backtests/route.ts#L94)). Walk-forward out-of-sample windows are 48 bars ([research.ts:102-104](../../lib/quant/research.ts#L102-L104)), shorter than the 50-bar EMA warm-up, so EMA-based strategies can barely trade out of sample. The "parameter optimization" never touches strategy parameters, only risk % and ATR stop ([research.ts:41-42](../../lib/quant/research.ts#L41-L42), [strategies.ts:486-491](../../lib/quant/strategies.ts#L486-L491)). The "calibrated confidence" is a hand-written formula ([algo-predictor.ts:412-420](../../lib/quant/algo-predictor.ts#L412-L420)).
5. **Security is open by default.** Until someone claims the admin passcode, every caller is ADMIN ([auth.ts:155-156](../../lib/engine/auth.ts#L155-L156), [auth.ts:165-167](../../lib/engine/auth.ts#L165-L167)). AI and compute endpoints have no auth and no rate limit, so anyone who can reach the server can spend your Gemini quota. `GET /api/v1/alerts` returns webhook URLs, which embed secrets, without auth.
6. **The SQLite database is committed to git** (`.quant-os-data/quant-os.sqlite`, plus its `-wal`/`-shm` files at some point) and pushed to the GitHub remote. It can hold the admin scrypt hash, your strategies, and the audit trail.
7. **The Python engine is much thinner than documented.** It is about 1,400 lines. The adapters only read account summaries and cannot place orders ([adapters.py](../../quant_os/integrations/adapters.py)). The TUI is one 62-line screen ([tui/app.py](../../quant_os/tui/app.py)). `quant train` crashes on import because `quant_os/core/models.py` does not exist ([ml_pipeline.py:24](../../quant_os/ai/ml_pipeline.py#L24)).
8. **The best assets to port are the domain types ([lib/types.ts](../../lib/types.ts)), the risk-check catalogue, the YAML strategy DSL with its allowlist, the causal backtest conventions, the ASCII rendering logic in `lib/terminal/`, and the AI guardrail patterns.** Rewrite almost everything else.

---

## 2. What the project is

### 2.1 Product definition

An **operator terminal for quantitative research and paper trading** across crypto perpetuals, FX, commodities, US equities/ETFs, and indices. The core design principles, stated in [README.md](../../README.md) and actually enforced in several places in code:

| Principle | Enforced? | Where |
| --- | --- | --- |
| Paper trading by default; live execution hard-locked | **Yes** | `liveTradingLocked` forced `true` on every state load and every policy update ([store.ts:170](../../lib/engine/store.ts#L170), [store.ts:1209](../../lib/engine/store.ts#L1209)); `mode: 'PAPER'` is a literal type everywhere |
| Never fabricate market data | **Yes** | Every adapter returns `DISCONNECTED`/`UNAVAILABLE` with an error instead of synthetic values ([providers.ts](../../lib/market/providers.ts)) |
| Every order passes a deterministic risk engine | **Yes** | Risk is checked at preview **and re-checked at confirm** with fresh quotes ([store.ts:734-745](../../lib/engine/store.ts#L734-L745), [store.ts:858-869](../../lib/engine/store.ts#L858-L869)) |
| AI is advisory only | **Mostly** | AI cannot place orders. But the "execute predicted trade" button turns an AI-assisted blueprint into a filled paper order in one click ([engine/route.ts:296-375](../../app/api/v1/engine/route.ts#L296-L375)) |
| Provenance on every data point | **Yes** | `provider`, `status`, `timestamp`, `latencyMs`, `dataQualityScore` on every quote |

### 2.2 Who it is for

A single operator (you), running locally or in AI Studio, doing discretionary and systematic research with paper execution. There are no multi-user or multi-tenant concepts.

### 2.3 Repository by the numbers

| Area | Files | Lines | Notes |
| --- | ---: | ---: | --- |
| `lib/` (engine, market, quant, terminal, AI) | 34 source + 19 tests | 17,037 + 2,933 tests | Mostly pure functions; the best-quality part of the codebase |
| `components/terminal/` (React UI) | 28 | 19,679 | Several "god components": QuantTerminal 2,193 lines, OperationsDeck 1,585, AsciiChartPanel 1,418 |
| `app/api/v1/` (Next.js route handlers) | 17 routes | ~2,100 | The "server" |
| `quant_os/` (Python) | 15 | 1,428 | Prototype; one broken module |
| `tests/` (Python) | 1 | 60 | 3 tests |
| **Total** | | **~43,000** | TypeScript ≈ 97% |

Domain coverage: **33 instruments** (6 Hyperliquid perps, 3 Kraken spot, 24 Yahoo symbols of which 7 indices are monitor-only), **6 timeframes**, **23 indicator functions**, **14 strategies**, **6 order types** (MARKET, LIMIT, STOP_LOSS, STOP_LIMIT, BRACKET, TWAP), **4 time-in-force values**, **16 risk checks**, **5 AI agent personas × 3 depths**, **5 UI workspaces**, **8 themes**.

---

## 3. Feature inventory: claimed vs. actual

Status legend: ✅ works as described · 🟡 partial, heuristic, or with caveats · 🔴 broken or not actually implemented

| # | Feature | Where | Status | Honest assessment |
| --- | --- | --- | --- | --- |
| 1 | Live quotes for 33 instruments | [providers.ts:721-876](../../lib/market/providers.ts#L721-L876) | ✅ | Good fan-out with per-source caching and graceful degradation. Yahoo is an unofficial endpoint (ToS and stability risk) |
| 2 | Browser WebSockets (Hyperliquid `allMids`, Kraken v2 ticker) | [ws-client.ts](../../lib/market/ws-client.ts) | ✅ | Exponential backoff, clean teardown. Client-side only, so the server never sees these ticks |
| 3 | L2 order book | [providers.ts:97-182](../../lib/market/providers.ts#L97-L182), [330-409](../../lib/market/providers.ts#L330-L409) | ✅ | REST snapshots (12 levels) polled every 6 s. Not streamed |
| 4 | Candles for 6 timeframes | [providers.ts:193-715](../../lib/market/providers.ts#L193-L715) | 🟡 | Yahoo 4h bars are built by grouping every 4 hourly bars by index, across session and day boundaries ([providers.ts:623-639](../../lib/market/providers.ts#L623-L639), [686-688](../../lib/market/providers.ts#L686-L688)) |
| 5 | 23 causal indicator functions + snapshot extras (z-score, pivots, Fibonacci, BOS/CHoCH, regime classifier) | [indicators.ts](../../lib/quant/indicators.ts) | 🟡 | Implementations are standard and causal. VWAP is anchored at the series start with no session reset, and zero volume is replaced by 1 ([indicators.ts:206-216](../../lib/quant/indicators.ts#L206-L216)). Indicator values depend on where the window starts |
| 6 | 14 built-in strategies | [strategies.ts](../../lib/quant/strategies.ts) | 🟡 | Signal logic is clear and causal. `defaultParams` and `BacktestRequest.params` are **never used**, because the evaluator takes no parameters ([strategies.ts:486-491](../../lib/quant/strategies.ts#L486-L491)). Long-only |
| 7 | Event-driven backtester | [backtest.ts](../../lib/quant/backtest.ts) | 🟡 | Good conventions: next-bar-open fills, stop checked before signals, fees and slippage. Runs on 240 bars. Sharpe annualization assumes 24/7 trading for every asset class ([backtest.ts:19-26](../../lib/quant/backtest.ts#L19-L26)), which inflates annualized Sharpe on 1h bars by about 2.2× for US equities (√(8760/~1,760)) and about 1.2× for FX (√(8760/~6,240)) |
| 8 | Parameter optimization | [research.ts:31-85](../../lib/quant/research.ts#L31-L85) | 🟡 | Grids only `riskPerTradePct` × `stopLossAtrMult` (16 trials). Never tunes signal parameters |
| 9 | Walk-forward OOS validation | [research.ts:87-204](../../lib/quant/research.ts#L87-L204) | 🔴 | With 240 bars: 3 windows of 76 train / 48 test bars. Indicators are recomputed inside each slice, so a 48-bar test window cannot form an EMA-50. The ROBUST/MODERATE/OVERFIT verdict is not statistically meaningful |
| 10 | Block-bootstrap Monte Carlo | [research.ts:218-291](../../lib/quant/research.ts#L218-L291) | 🟡 | Seeded and reproducible. Described as "circular" but it is not circular. Resamples per-bar returns of a ≤240-bar curve |
| 11 | YAML strategy DSL (no `eval`) | [yaml-strategy.ts](../../lib/quant/yaml-strategy.ts) | ✅ | **One of the best ideas in the repo**: allowlisted predicates, numeric comparisons by regex, clamped risk fields, 6 KB limit. Its backtest reports `cagrPct = totalReturnPct` ([yaml-strategy.ts:597](../../lib/quant/yaml-strategy.ts#L597)) and labels every result `regime_adaptive` ([yaml-strategy.ts:578](../../lib/quant/yaml-strategy.ts#L578)) |
| 12 | Tick-data CSV backtest | [tick-backtest.ts](../../lib/quant/tick-backtest.ts) | ✅ | 5 MB / 250k-tick limits. Aggregates to candles, then reuses the YAML backtester |
| 13 | "14-algo tournament" and market prediction | [algo-predictor.ts](../../lib/quant/algo-predictor.ts) | 🟡 | Ranks strategies by in-sample backtests on the same ~180 bars, then calls the result a "prediction" with "calibrated confidence". The confidence is a heuristic (`46 + |score|·0.38 + aligned·3.2`), not calibrated against outcomes |
| 14 | Paper OMS (6 order types, 4 TIF) | [store.ts](../../lib/engine/store.ts) | 🟡 | Intent → confirm flow with re-check and 120 s expiry is excellent. Resting orders and brackets fill only when an API call reconciles. TWAP is simulated in one instant, not over time. No partial fills. Netted per symbol |
| 15 | Decimal accounting | [store.ts](../../lib/engine/store.ts), [db.ts](../../lib/engine/db.ts) | 🟡 | `decimal.js` is used inside calculations, but values are converted back to JS `number` after every step and stored as SQLite `REAL` ([db.ts:53-54](../../lib/engine/db.ts#L53-L54)) |
| 16 | Risk engine (16 checks) + kill switch | [risk.ts](../../lib/engine/risk.ts) | 🟡 | Good catalogue and a correct reduce-only exception. The daily-loss breaker never resets (Finding H2). `maxLeverage` only toggles shorting and does not cap leverage |
| 17 | Macro blackout windows | [calendar.ts](../../lib/market/calendar.ts) | 🟡 | Described as an "official calendar", but release dates are approximated by rules ("2nd Wednesday", "3rd Wednesday"). Times are fixed UTC and ignore US daylight saving, so they are off by one hour for about 8 months a year ([calendar.ts:49](../../lib/market/calendar.ts#L49), [61](../../lib/market/calendar.ts#L61), [74](../../lib/market/calendar.ts#L74)) |
| 18 | Alerts + webhooks | [alerts.ts](../../lib/engine/alerts.ts) | 🟡 | Strong SSRF allowlist. Evaluation is browser-triggered. Telegram payload lacks `chat_id` and will fail ([alerts.ts:126-131](../../lib/engine/alerts.ts#L126-L131)) |
| 19 | RBAC (VIEWER/TRADER/ADMIN) | [auth.ts](../../lib/engine/auth.ts) | 🟡 | scrypt and `timingSafeEqual` are good. Open by default, single shared passcode for all roles, no login throttling (Findings S1–S3) |
| 20 | AI research copilot (5 personas) | [gemini.ts](../../lib/gemini.ts), [ai/research/route.ts](../../app/api/v1/ai/research/route.ts) | ✅ | Well grounded: live telemetry JSON, untrusted-input framing, follow-ups, YAML extraction. Single vendor, hardcoded model IDs, no auth or cost limits |
| 21 | AI strategy architect + research-lab compiler | [gemini.ts:280-669](../../lib/gemini.ts#L280-L669), [strategy-architect.ts](../../lib/quant/strategy-architect.ts) | ✅ | Schema-constrained JSON, allowlisted predicates, clamped numbers, model fallback chain, then deterministic backtest of baseline vs. AI version. A very good pattern |
| 22 | Portfolio intelligence (drift, regime router, risk parity, MAE/MFE) | [portfolio-intelligence.ts](../../lib/quant/portfolio-intelligence.ts) | 🟡 | Rich analytics, but small samples: "live drift" switches on after 2 closed fills ([portfolio-intelligence.ts:428](../../lib/quant/portfolio-intelligence.ts#L428)). Correlations are not aligned by timestamp (Finding Q6) |
| 23 | In-browser CLI command bar | [cli-parser.ts](../../lib/terminal/cli-parser.ts) | 🟡 | Nice UX. The `backtest` command allowlist knows only 8 of 14 strategies and silently substitutes `ema_crossover` ([cli-parser.ts:80-89](../../lib/terminal/cli-parser.ts#L80-L89)) |
| 24 | ASCII/Unicode charts, telemetry, clock, sparklines | [lib/terminal/](../../lib/terminal) | ✅ | Pure, tested rendering logic. **Directly portable to a Rust TUI** |
| 25 | 8 themes, CRT mode, command palette, 5 workspaces | `components/terminal/*` | ✅ | Strong terminal aesthetic. A good reference for TUI layout |
| 26 | Python Typer CLI (`doctor`, `quote`, `chart`, `orderbook`, `backtest`, `adapters`) | [cli/main.py](../../quant_os/cli/main.py) | 🟡 | Hyperliquid only. `backtest` supports EMA crossover only |
| 27 | Python `quant train` ML pipeline | [ml_pipeline.py](../../quant_os/ai/ml_pipeline.py) | 🔴 | Crashes: imports the missing module `quant_os.core.models` |
| 28 | Python Textual TUI | [tui/app.py](../../quant_os/tui/app.py) | 🟡 | One screen: 5 quotes plus a BTC book, refreshed every 5 s |
| 29 | Python FastAPI + headless worker | [server.py](../../quant_os/api/server.py), [worker.py](../../quant_os/bots/worker.py) | 🟡 | In-memory ledger lost on restart. No auth on `/risk/kill-switch` or `/orders/paper` |
| 30 | Broker adapters (Hyperliquid testnet, Alpaca paper, OANDA practice) | [adapters.py](../../quant_os/integrations/adapters.py) | 🔴 | Read-only account summaries. **No order placement exists anywhere** |
| 31 | SQLAlchemy storage models | [storage/models.py](../../quant_os/storage/models.py) | 🔴 | Defined but never used |

---

## 4. Strengths: what is genuinely good

1. **Safety-first domain design.** Paper as a literal type, live lock re-asserted on every load, intent → confirm with expiry and re-check, reduce-only exits allowed under the kill switch, non-tradable indices blocked. This is the right mindset and most hobby projects do not have it.
2. **Data honesty.** The system degrades to `DISCONNECTED` instead of inventing numbers, and every quote carries provider, status, latency, and quality.
3. **Typed domain model.** [lib/types.ts](../../lib/types.ts) (810 lines) is a clean, complete vocabulary: instruments, quotes, candles, order lifecycle states, risk policy, bots, audit, alerts, calendar, RBAC. It maps almost one-to-one onto Rust enums and structs.
4. **Safe strategy DSL.** No `eval`, allowlisted predicates, numeric comparisons via regex, risk fields clamped. This is the correct sandbox for letting AI agents write strategies.
5. **AI guardrail patterns.** Grounding JSON, untrusted-input framing, schema-constrained structured outputs, allowlist re-validation, numeric clamping, model fallback, and deterministic backtests of AI proposals. These patterns should be kept and strengthened.
6. **Pure, testable quant and rendering library.** Most of `lib/` is side-effect-free functions with about 2,900 lines of tests.
7. **Causal backtest conventions.** Next-bar-open execution, conservative stop-before-target ordering, fees and slippage included, buy-and-hold benchmark.
8. **Security basics where they exist.** Parameterized SQL everywhere, data path confinement ([db.ts:30-32](../../lib/engine/db.ts#L30-L32)), HTTPS plus a host allowlist for webhooks, upstream URLs hardcoded (no user-supplied URLs), secrets kept on the server.
9. **Product breadth and UX vision.** Five workspaces, command palette, a CLI inside the GUI, AI drawer, themes. The UX target for the TUI is already designed.

---

## 5. Scorecard

| Dimension | Score /10 | Why |
| --- | :---: | --- |
| Vision and product concept | **9.0** | Clear, differentiated, safety-conscious |
| Feature breadth | **8.5** | Research → backtest → paper → bots → AI → governance, end to end |
| Safety-by-design intent | **8.0** | Live lock, intent/confirm, kill switch, data honesty |
| Domain modelling (types) | **7.5** | Complete and explicit; long-only and netted-per-symbol assumptions are baked in |
| Library code quality (`lib/`) | **7.0** | Pure functions and tests; duplicated backtest loops and constants |
| UI architecture | **5.0** | Works, but god components (2,193-line `QuantTerminal.tsx`) and polling timers everywhere |
| Runtime architecture | **3.0** | No scheduler, browser-driven bot loop, global mutable state, side effects on GET, race-prone |
| Persistence and accounting integrity | **4.5** | Whole state saved as one JSON blob per mutation, truncated arrays, REAL money columns, swallowed DB errors |
| Quant and statistical rigor | **4.5** | Tiny samples, ignored parameters, invalid walk-forward, uncalibrated "confidence", annualization errors |
| Security posture (beyond localhost) | **4.0** | Open by default, unauthenticated AI and compute, leaked webhook URLs, DB committed to git |
| Testing and CI | **4.0** | Good unit tests, but no test script, no CI, ESLint ignored during builds, 3 Python tests |
| Documentation accuracy | **4.5** | Overstates maturity (IMPLEMENTED, "official", "calibrated", "immutable") |
| Python engine | **3.0** | Thin, one broken command, no persistence, no auth |
| Production readiness | **2.0** | Not a 24/7 system; see Section 6 |
| **Overall (blended)** | **5.5** | **Strong prototype and spec; weak as an operational trading system** |

---

## 6. Detailed findings

Severity: **High** means it produces wrong risk or money outcomes, or a large security exposure, under normal use. **Medium** means wrong results in specific conditions or meaningful technical debt. **Low** means a minor bug or polish item. Each finding includes what to do in the Rust version.

### 6.1 Runtime and engine architecture

**H1. No server-side scheduler; bots, orders, and alerts are driven by the browser. High.**
- Bots tick from a React `setInterval` (15 s) inside `ExecutionLogPanel` ([ExecutionLogPanel.tsx:104-124](../../components/terminal/ExecutionLogPanel.tsx#L104-L124)) → `POST /engine {action: tick_bots}` ([engine/route.ts:377-481](../../app/api/v1/engine/route.ts#L377-L481)).
- Working LIMIT/STOP orders and bracket SL/TP are reconciled only inside `getEngineSnapshot()` ([store.ts:678-684](../../lib/engine/store.ts#L678-L684)), which runs only when some request arrives.
- Alerts are evaluated only when the client posts `action: evaluate` ([alerts/route.ts:82-116](../../app/api/v1/alerts/route.ts#L82-L116)).
- Effects: closing the tab stops trading. Stops can be skipped through large moves, because fills check the *current* price at reconcile time and never see the path in between. Two open tabs run two tick loops.
- **Rust:** an always-on engine daemon with a tokio scheduler that triggers on bar close, plus streaming-driven order matching. See TARGET_ARCHITECTURE §4.

**M1. Global mutable state, race-prone async flows.** State lives in a `globalThis` singleton ([store.ts:160](../../lib/engine/store.ts#L160)). `tick_bots` awaits network calls between reading positions and placing orders ([engine/route.ts:382-448](../../app/api/v1/engine/route.ts#L382-L448)), so concurrent requests can both see "no position" and both buy. It is also not safe across multiple server instances.
- **Rust:** single-writer engine actor; all mutations are commands on a channel and handled in order.

**M2. Side effects on read.** `GET /api/v1/engine` can fill orders and write to the DB through reconcile ([engine/route.ts:62-66](../../app/api/v1/engine/route.ts#L62-L66)).

**M3. Positions are netted per symbol and shared across bots.** Bot B's SELL closes Bot A's position ([engine/route.ts:416](../../app/api/v1/engine/route.ts#L416), [store.ts:262](../../lib/engine/store.ts#L262)). `allocatedCapitalUsd` only feeds the sizing formula and is never reserved.
- **Rust:** per-bot sub-accounts (strategy-level books) rolled up into the account.

### 6.2 Accounting and risk

**H2. Daily-loss breaker never resets.** See summary item 2. There is no day-roll logic anywhere (searched: `dailyStartEquityUsd =` appears only at [store.ts:1147](../../lib/engine/store.ts#L1147)).
- **Rust:** a configurable trading-day boundary (UTC or exchange time zone) that snapshots start-of-day equity, with a unit test across midnight.

**H3. Live bot signals use the forming bar; backtests use closed bars.** See summary item 3. This is the classic live/backtest mismatch: same code, different data semantics.
- **Rust:** strategies receive only `BarClosed` events. Intrabar logic is opt-in and explicit.

**M4. Persistence model.** The entire engine state is serialized to one `engine_kv` JSON row on every mutation ([store.ts:205-213](../../lib/engine/store.ts#L205-L213)). In-memory arrays are truncated: orders to 100 ([store.ts:1000](../../lib/engine/store.ts#L1000), [1102](../../lib/engine/store.ts#L1102)), cash ledger to 120 ([store.ts:345](../../lib/engine/store.ts#L345)), audit to 200 ([store.ts:233-235](../../lib/engine/store.ts#L233-L235)). The relational tables are write-only mirrors, so the source of truth is the blob. Money is stored as SQLite `REAL`. Every DB write is wrapped in `catch { /* ignore */ }`, so data loss is silent.
- **Rust:** an append-only event log (orders, fills, cash, risk events) as the source of truth. Projections for positions and P&L. `rust_decimal` end to end; integers or TEXT in the DB. DB errors propagate.

**M5. The "immutable audit log" is wiped on reset.** `dbResetPaperTables()` deletes `audit_log` ([db.ts:223-231](../../lib/engine/db.ts#L223-L231)).
- **Rust:** a hash-chained, append-only audit log. A reset is itself an audited event; the log is never deleted.

**M6. Latent short-sale accounting hole.** If `maxLeverage > 1`, the risk engine allows a SELL with no position ([risk.ts:186-191](../../lib/engine/risk.ts#L186-L191)), but `applyPaperFill` credits cash without creating a short position ([store.ts:302-327](../../lib/engine/store.ts#L302-L327)). That is free money. It is currently unreachable because `update_risk_policy` does not accept `maxLeverage` ([engine/route.ts:207-230](../../app/api/v1/engine/route.ts#L207-L230)), but it will bite the first time shorting is enabled.
- **Rust:** signed positions from day one, with property tests checking that cash + positions value = equity.

**M7. `maxLeverage` does not cap leverage.** It only toggles shorting. Leverage is computed for display but never checked.

**L1.** Fee and slippage constants are duplicated ([risk.ts:43-44](../../lib/engine/risk.ts#L43-L44) and [store.ts:40-41](../../lib/engine/store.ts#L40-L41)). TWAP fills instantly with a synthetic impact curve. No partial fills.

### 6.3 Quant and statistical rigor

**H4. Sample sizes make the research outputs unreliable.** Backtests use 240 bars. Tournaments, drift baselines, and metrics use ~180 bars ([bots/analyze/route.ts:25](../../app/api/v1/bots/analyze/route.ts#L25), [bots/metrics/route.ts:33](../../app/api/v1/bots/metrics/route.ts#L33)). On 15m bars, 240 bars is 2.5 days. Win rates, profit factors, and Sharpe ratios from 2–10 trades are noise, and the "prediction" stacks in-sample selection on top.
- **Rust:** a local historical store (years of data, paginated backfill), minimum-trade thresholds before showing metrics, confidence intervals on every metric.

**H5. Walk-forward cannot work at this size.** See feature #9.

**M8. Strategy parameters are decorative.** `defaultParams` and `params` are never read. The optimizer grids only position sizing and stops.
- **Rust:** a `Strategy` trait with a typed parameter schema; optimization over signal parameters with purged cross-validation.

**M9. "Calibrated confidence" is not calibrated.** [algo-predictor.ts:412-420](../../lib/quant/algo-predictor.ts#L412-L420) is a hand-tuned formula clamped to 32–90%. Either calibrate it (track forecast vs. outcome, reliability diagram, Brier score) or rename it to "signal strength".

**M10. Sharpe and Sortino annualization ignores trading calendars.** 8,760 hours/year is used for SPY and FX 1h bars ([backtest.ts:19-26](../../lib/quant/backtest.ts#L19-L26)). The YAML backtest also reports CAGR = total return.

**M11. Correlation and risk-parity series are not time-aligned.** `calcPearsonCorrelation` aligns arrays by their tails ([indicators.ts:237](../../lib/quant/indicators.ts#L237)), and the matrix mixes 24/7 crypto with market-hours SPY ([backtests/route.ts:20-56](../../app/api/v1/backtests/route.ts#L20-L56)). Risk-parity weights inherit the error.

**L2.** VWAP has no session anchor ([indicators.ts:206-216](../../lib/quant/indicators.ts#L206-L216)). Yahoo 4h aggregation ignores session boundaries. The Monte Carlo is labelled "circular" but is not. Backtest logic is duplicated in four places (`backtest.ts`, `yaml-strategy.ts`, `tick-backtest.ts`, `portfolio-intelligence.ts`).

### 6.4 Market data

**M12. Macro calendar times are wrong during US daylight saving time** and the dates are approximate rather than official (see feature #17). Because the blackout window is a risk control, a wrong calendar is a risk bug.
- **Rust:** ingest official schedules (BLS, Fed FOMC calendar, ECB, BoE) into a cached table with time-zone-aware timestamps, and show a "calendar freshness" indicator.

**L3.** Kraken pair matching uses a fuzzy `includes(slice(0,4))` that can map the wrong pair ([providers.ts:319-328](../../lib/market/providers.ts#L319-L328)). Yahoo is unofficial and unauthenticated. News sentiment is keyword counting ([providers.ts:1071-1077](../../lib/market/providers.ts#L1071-L1077)), which is acceptable as a label but should not drive decisions.

### 6.5 Security

**S1 (High if network-exposed). RBAC disabled until claimed; first caller can claim admin.** All callers are ADMIN before the claim ([auth.ts:155-156](../../lib/engine/auth.ts#L155-L156), [auth.ts:165-167](../../lib/engine/auth.ts#L165-L167)). `claim_admin` needs no prior credential ([auth.ts:81-103](../../lib/engine/auth.ts#L81-L103)).

**S2 (High if network-exposed). Unauthenticated, unthrottled AI and compute endpoints.** `/api/v1/ai/*`, `/backtests`, `/bots/*`, and `/quant/*` have no `authorizeRequest` call. Only `engine`, `alerts`, and `auth` check auth. Anyone who can reach the app can spend your Gemini budget or tie up the CPU. There is no rate limiting anywhere.

**S3 (Medium). Single shared passcode, role chosen by the client.** The same passcode yields ADMIN or TRADER depending on what the client asks for ([auth.ts:113-135](../../lib/engine/auth.ts#L113-L135)). There is no lockout, no token revocation, and the signing secret is random per process unless `QUANT_OS_SESSION_SECRET` is set ([auth.ts:16-23](../../lib/engine/auth.ts#L16-L23)). That variable is missing from `.env.example`.

**S4 (Medium). Webhook secrets readable without auth.** `GET /api/v1/alerts` returns full rules, including `webhookUrl` ([alerts/route.ts:25-34](../../app/api/v1/alerts/route.ts#L25-L34)). Discord, Slack, and Telegram webhook URLs *are* credentials.

**S5 (Medium). Database committed to git.** `.quant-os-data/quant-os.sqlite` is tracked, and `.gitignore` does not exclude `.quant-os-data/`. Remove it from the index, add it to `.gitignore`, and if an admin passcode was ever claimed, treat it as exposed and rotate it.

**S6 (Low). Client-supplied AI history accepts `role: 'model'` turns** ([gemini.ts:110-116](../../lib/gemini.ts#L110-L116)), so a client can forge assistant turns. Low impact while AI is advisory, but it matters once agents can call tools.

**S7 (Low). `node:sqlite` is still an experimental-stability Node API.** Acceptable for a prototype; one more reason to move to a mature store.

Good practices to keep: parameterized SQL, path confinement, scrypt with per-record salt, constant-time compare, HTTPS-only webhook allowlist blocking private IPs, hardcoded upstream hosts.

### 6.6 AI layer

- **Single vendor, hardcoded models** (`gemini-4-hydrogen`, fallbacks `gemini-3.1-flash-lite`, `gemini-4-neon`; [gemini.ts:12](../../lib/gemini.ts#L12), [395](../../lib/gemini.ts#L395), [594](../../lib/gemini.ts#L594)) with an AI Studio-specific `User-Agent`. **Rust:** a provider-agnostic LLM layer (Anthropic, OpenAI, Gemini, local models via Ollama or llama.cpp, OpenRouter).
- **No cost, token, or latency accounting; no evals; no conversation persistence.**
- **"Agentic" today means prompt personas, not agents.** No tool use, no planning loop, no memory. The Rust design adds real tool-using agents behind a permission tier system (TARGET_ARCHITECTURE §7).

### 6.7 Python engine

- `quant train` raises `ModuleNotFoundError` (missing `quant_os/core/models.py`; [ml_pipeline.py:24](../../quant_os/ai/ml_pipeline.py#L24)).
- Adapters cannot place orders. The ledger is in memory and lost on restart. The FastAPI kill switch and order endpoints have no auth ([server.py:87-102](../../quant_os/api/server.py#L87-L102)).
- `docker-compose.yml` runs only the Python stack; the Next.js app is not containerized.
- **Recommendation:** do not invest further in `quant_os/`. Use it as a second reference only. The ML pipeline's chronological split, embargo, and PSI drift ideas are worth porting to Rust or to an optional Python sidecar.

### 6.8 Code quality, tooling, tests

- **No test script or runner configured.** `package.json` has no `test` script ([package.json:5-11](../../package.json#L5-L11)). The 19 TypeScript test files use `node:test` with extensionless imports, and no `tsx` dependency is installed. There is no CI workflow.
- **ESLint is ignored during builds** ([next.config.ts:5-7](../../next.config.ts#L5-L7)). Two ESLint configs exist (`.eslintrc.json` and `eslint.config.mjs`).
- **God components and polling.** `QuantTerminal.tsx` (2,193 lines) owns most state and 5+ polling intervals ([QuantTerminal.tsx:436-467](../../components/terminal/QuantTerminal.tsx#L436-L467)).
- **AI Studio leftovers:** package name `ai-studio-applet`, `picsum.photos` image pattern, unused `firebase-tools`, `DISABLE_HMR` webpack hack.
- **Duplication:** four backtest loops, two `PERIODS_PER_YEAR` tables, two fee/slippage constant sets.

---

## 7. Documentation vs. reality

| Claim (docs) | Reality |
| --- | --- |
| "Immutable Audit Log" ([ARCHITECTURE_AND_SECURITY.md](../ARCHITECTURE_AND_SECURITY.md)) | Truncated to 200 in memory and deleted on reset |
| "official macro release calendar" ([IMPLEMENTATION_STATUS.md](../IMPLEMENTATION_STATUS.md)) | Rule-based approximation; times wrong during US daylight saving time |
| "walk-forward OOS validation … IMPLEMENTED" | Runs, but is statistically invalid at 240 bars |
| "multi-objective parameter grid" | Grids position sizing and stops only |
| "Calibrated confidence" (code comment) | Heuristic formula |
| "SQLite Decimal OMS" | Decimal in transit, `number`/`REAL` at rest |
| Python "Hyperliquid Testnet / Alpaca Paper / OANDA Practice adapters … IMPLEMENTED" | Account-summary readers only; no execution |
| Python "causal ML pipeline … IMPLEMENTED" | Crashes on import |
| Python "SQLAlchemy PostgreSQL/SQLite models" | Defined, never used |
| "Docker Compose stack" | Python only |

**Recommendation:** update `docs/IMPLEMENTATION_STATUS.md` to use the ✅/🟡/🔴 scale from Section 3 so the docs stay honest while the rewrite proceeds.

---

## 8. Carry-over decisions for the Rust rewrite

| Keep (port faithfully) | Redesign (keep the idea, change the implementation) | Drop |
| --- | --- | --- |
| Domain types and enums ([types.ts](../../lib/types.ts)) | Engine runtime → daemon + actors + scheduler | Browser-driven tick loops |
| Risk check catalogue and reduce-only semantics | Persistence → event-sourced ledger | JSON state blob, array truncation |
| Intent → confirm → re-check → expiry flow | Accounting → signed positions, per-bot books, `rust_decimal` | `number`/REAL money |
| YAML DSL allowlist philosophy | DSL v2 → parsed AST, crosses, parameters, multi-timeframe | Regex-only predicate matching |
| Causal backtest conventions | One backtest engine shared with live (same event path) | Four duplicated loops |
| Data provenance on every quote | Calendar → official sources, time-zone aware | Hardcoded UTC rules |
| ASCII chart and telemetry algorithms (`lib/terminal/*`) | Research suite → long history, purged CV, Deflated Sharpe | 240-bar "research" |
| AI guardrails (grounding, schema outputs, allowlists, clamps) | AI → multi-provider, tool-using agents with permission tiers | Hardcoded Gemini model IDs |
| SSRF allowlist for webhooks | Auth → OS keyring, local socket, per-device tokens | First-come admin claim |
| 14 strategies (as test fixtures and examples) | "Prediction" → calibrated, tracked forecasts | Uncalibrated "confidence %" |

---

## 9. Immediate actions (do these now, before or alongside the rewrite)

These are cheap, protect you today, and produce assets for the rewrite.

1. **Stop tracking the database:** `git rm --cached -r .quant-os-data` and add `.quant-os-data/` to `.gitignore`. Rotate the admin passcode if one was claimed.
2. **Add a test runner and CI:** add `tsx` as a dev dependency and a `"test": "tsx --test lib/**/*.test.ts"` script, plus a GitHub Actions workflow for lint, typecheck, and tests. Turn ESLint back on for builds.
3. **Export golden fixtures for the Rust port.** Write a small script that runs every indicator, all 14 strategies, and the backtester on 3–5 frozen candle datasets and saves the outputs as JSON. These become parity tests for the Rust implementation (ROADMAP Phase 0).
4. **Fix the daily-loss reset (H2)** and **evaluate bots on closed bars only (H3)** in the TypeScript version, if you keep using it for paper trading during the rewrite.
5. **Lock down the server if you expose it beyond localhost:** require auth on `/ai/*`, `/backtests`, `/bots/*`, `/quant/*`; redact `webhookUrl` in `GET /alerts`; add basic rate limiting.
6. **Correct the documentation** using Section 7.
7. **Freeze the TypeScript app as the reference implementation** (tag `v0-web-reference`) so the rewrite has a stable spec.

---

## 10. Final assessment

You have designed the right product with the right safety instincts, and you have a large, mostly coherent feature set to prove it. What you do not yet have is a trading **system**: something that runs continuously, keeps an exact and complete ledger, and produces statistics you can trust. That gap is architectural, not cosmetic, which is why the Rust rewrite is the right call and not merely a language preference. Treat the TypeScript app as an executable specification, port the domain model and guardrails, and rebuild the runtime, ledger, and research engine properly. The companion documents lay out how.

---

## 11. Verification commands (run these locally)

The audit session could not execute commands, so build and test status is **unverified**. Run these and attach the results to this report:

```powershell
npm install
```

(The repository has `bun.lock` but no `package-lock.json`, so `npm ci` will not work. `bun install` also works if you use Bun.)

```powershell
npx tsc --noEmit
```

```powershell
npx eslint .
```

```powershell
npx tsx --test "lib/**/*.test.ts"
```

```powershell
npm run build
```

```powershell
python -m pytest -q tests
```

```powershell
python -c "import quant_os.ai.ml_pipeline"
```

The last command is expected to fail with `ModuleNotFoundError: No module named 'quant_os.core.models'`. That confirms finding 6.7.
