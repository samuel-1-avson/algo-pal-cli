# Algo Pal (Rust TUI): Target Architecture

> **A plan, not a status.** What is built, what is next and how the runs went is on the dated live board: [PLAN_V2_STATUS.md](PLAN_V2_STATUS.md). What the program can do today is in [COMMANDS.md](../COMMANDS.md).

> **Status:** Proposed design, v1.0 (2026-12-05).
> **Inputs:** [../audit/AUDIT_REPORT.md](../audit/AUDIT_REPORT.md) (what to fix), [../audit/ARCHITECTURE_CURRENT.md](../audit/ARCHITECTURE_CURRENT.md) (reference behavior).
> **Companions:** [FEATURES_AND_TECH_STACK.md](FEATURES_AND_TECH_STACK.md) · [ROADMAP_AND_IMPLEMENTATION_PLAN.md](ROADMAP_AND_IMPLEMENTATION_PLAN.md)
>
> Working names: product **Algo Pal**, binary **`algopal`**, crate prefix **`ap-`**. Rename freely.

---

## 1. Goals and non-goals

### Goals

1. **Feature parity** with the web reference: every workspace, engine action, strategy, indicator, research tool, and AI persona (mapping in [FEATURES_AND_TECH_STACK.md §1](FEATURES_AND_TECH_STACK.md#1-feature-parity-matrix)).
2. **A real trading runtime.** An always-on engine that does not depend on a UI being open. Signals only on closed bars. Correct day rolls. An exact ledger.
3. **Terminal-first UX** that is faster and more keyboard-efficient than the web app: tiling panes, command palette, natural-language command line, and scriptable CLI with `--json`.
4. **Agentic AI built in**: tool-using agents under explicit permission tiers, with a human approval queue, budgets, memory, and evals.
5. **Open to other agents**: an MCP server (and client) so Hermes Agent, Claude Code, Codex, Gemini CLI, Cursor, and others can research, backtest, and operate the system within policy. A WASM plugin system for extensions.
6. **Trustworthy research**: long history, cost-aware simulation, purged cross-validation, Deflated Sharpe, and calibrated forecasts.
7. **Safety by construction**: paper/testnet by default, live trading compiled out unless explicitly built in, and a hash-chained audit log.

### Non-goals for v1

- High-frequency or co-located trading. The latency target is milliseconds in-process, not microseconds.
- Multi-tenant SaaS. This is a single operator with many clients (TUI, CLI, agents).
- Autonomous live trading by AI. **Never in scope.**

---

## 2. Architectural principles

| # | Principle | Consequence |
| --- | --- | --- |
| P1 | **Daemon owns state; clients are views** | TUI, CLI, MCP, and agents talk to one engine over IPC. Closing the TUI never stops bots |
| P2 | **Single writer, event-sourced** | One OMS/ledger actor appends immutable events. Positions and P&L are projections |
| P3 | **One code path for backtest, paper, and live** | Strategies and risk run unchanged against a simulated clock or the wall clock. Only the venue and clock differ |
| P4 | **Closed-bar semantics by default** | Strategies receive `BarClosed` events. Intrabar logic is an explicit opt-in |
| P5 | **Exact money** | `rust_decimal::Decimal` end to end; stored as TEXT or scaled integers, never floats |
| P6 | **Deny by default** | Live disabled at compile time. Agents start read-only. Plugins have no capabilities until granted. HTTP is off by default |
| P7 | **Every side effect is attributable** | Each command carries an `Actor` (Operator, Bot, Agent, McpClient, Plugin) and lands in the audit chain |
| P8 | **Honest data** | Provenance, staleness, and quality travel with every data point (kept from the web version) |
| P9 | **Bounded everything** | Bounded channels, timeouts, retries with jitter, rate limits, token and cost budgets |
| P10 | **Pure core, effectful shell** | Indicators, strategies, risk, and matching are pure and deterministic. I/O lives in adapters and actors |

---

## 3. System context

```mermaid
flowchart LR
    OP(["Operator"])
    subgraph Host["Operator machine or VPS"]
        TUI["algopal tui<br/>(ratatui)"]
        CLI["algopal CMD --json"]
        D["algopal daemon<br/>engine + scheduler + agents"]
        MCPS["MCP server<br/>(stdio / Streamable HTTP)"]
        STORE[("Event store (SQLite)<br/>+ market history (Parquet / DuckDB)")]
        KEY[("OS keyring")]
        PLG["WASM plugins<br/>(Extism sandbox)"]
    end
    subgraph Agents["External AI agents"]
        HER["Hermes Agent"]
        CC["Claude Code / Codex / Gemini CLI / Cursor"]
    end
    subgraph Venues["Market data and execution venues"]
        HL["Hyperliquid (mainnet data, testnet exec)"]
        KR["Kraken"]
        BR["Alpaca paper · OANDA practice"]
        MORE["Binance / Bybit / OKX / Coinbase (data)"]
        MAC["Official macro calendars · FRED · RSS"]
    end
    LLM["LLM providers<br/>Anthropic · OpenAI · Gemini · OpenRouter · Ollama (local)"]
    NOTI["Telegram · Discord · Slack · ntfy · email · desktop"]

    OP --> TUI
    OP --> CLI
    TUI <-->|"local IPC (JSON-RPC)"| D
    CLI <-->|"local IPC"| D
    HER <-->|"MCP"| MCPS
    CC <-->|"MCP"| MCPS
    MCPS <--> D
    D --> STORE
    D --> KEY
    D --> PLG
    D <--> HL
    D <--> KR
    D <--> BR
    D --> MORE
    D --> MAC
    D --> LLM
    D --> NOTI
```

---

## 4. Process model

**One binary, several roles.**

| Command | Role |
| --- | --- |
| `algopal` | Launches the TUI. Auto-starts a daemon if none is running (optional; configurable) |
| `algopal daemon run` | Foreground daemon (for services and containers) |
| `algopal daemon start\|stop\|status\|logs` | Manage the background daemon (D-108) |
| `algopal daemon check` | For a scheduler: notify when the daemon is gone and nobody stopped it (D-109) |
| `algopal [tui] --store <ledger>` | Show the daemon of that ledger in the TUI, read only (D-107) |
| `algopal tui --attach <endpoint>` | Attach the TUI to an SSH-forwarded daemon (not built) |
| `algopal mcp serve --stdio` | MCP server over stdio. Proxies to the daemon (spawned by agent hosts) |
| `algopal <noun> <verb> [--json]` | One-shot CLI commands (quote, backtest, order, bots, risk, ask, …) |

```mermaid
flowchart TB
    subgraph Daemon["algopal daemon (tokio multi-thread runtime)"]
        BUS{{"Event bus<br/>broadcast + mpsc + watch"}}
        MD["Market data actors<br/>(one per venue)"]
        BB["Bar builder<br/>(emits BarClosed)"]
        SR["Strategy runners<br/>(one per bot)"]
        RK["Risk engine<br/>(pure, sync)"]
        OMS["OMS + ledger<br/>(single writer)"]
        VEN["Venue adapters<br/>Paper · HL testnet · Alpaca · OANDA"]
        SCH["Scheduler<br/>(day roll, calendars, routines)"]
        AL["Alert engine + notifiers"]
        AG["Agent runtime<br/>(tools, approvals, budgets)"]
        API["IPC server (JSON-RPC)<br/>+ optional HTTP / WS"]
        MCP["MCP server core"]
        PL["Plugin host"]
        ES[("Event store")]
    end
    MD --> BUS
    BUS --> BB
    BB --> BUS
    BUS --> SR
    SR -->|"OrderIntent"| OMS
    OMS --> RK
    OMS --> VEN
    VEN -->|"fills / acks"| OMS
    OMS --> ES
    OMS --> BUS
    SCH --> OMS
    SCH --> AG
    BUS --> AL
    AG -->|"commands (tiered)"| OMS
    API <--> BUS
    API -->|"commands"| OMS
    MCP --> API
    PL <--> SR
    PL <--> MD
```

### Concurrency contracts

| Channel | Type | Purpose | Back-pressure policy |
| --- | --- | --- | --- |
| Market ticks / books | `tokio::sync::broadcast` (bounded) | Fan-out to bar builder, alerts, TUI | On lag: drop, flag `STALE`, resync from REST snapshot |
| Bars | `broadcast` | `BarClosed{symbol, tf}` to strategy runners | Runners must keep up. Lag is an error event |
| Commands → OMS | `mpsc` (bounded) + `oneshot` reply | Every mutation (orders, cash, policy, bots) | Caller awaits with timeout |
| State for UIs | `tokio::sync::watch` | Latest portfolio, orders, health snapshots | Latest value wins (no queue) |
| Agent tasks | `mpsc` (bounded) | Agent jobs and routines | Budget and concurrency limits |

---

## 5. Cargo workspace

```text
algopal/                           # repository root (monorepo with the web reference, see roadmap)
├── Cargo.toml                     # [workspace], [workspace.dependencies], [workspace.lints]
├── rust-toolchain.toml            # pinned stable
├── deny.toml                      # cargo-deny: licenses, advisories, bans, sources
├── crates/
│   ├── ap-core/                   # domain types, Money/Qty/Price newtypes, IDs (ULID), enums, errors, Clock trait
│   ├── ap-config/                 # layered config (defaults < file < env < flags), validation, paths
│   ├── ap-data/                   # venue data adapters, normalization, bar builder, quality monitor, history store
│   ├── ap-store/                  # event log, projections, snapshots, hash-chained audit, migrations
│   ├── ap-indicators/             # streaming and batch indicators (identical results)
│   ├── ap-strategy/               # Strategy trait, 14 built-ins, DSL v1 compat + v2 AST, WASM bridge
│   ├── ap-backtest/               # event-driven simulator, cost models, research suite, statistics
│   ├── ap-risk/                   # pre-trade and in-trade risk, day roll, budgets
│   ├── ap-oms/                    # order state machine, venue trait, paper matcher, testnet adapters
│   ├── ap-engine/                 # actors, bus, scheduler, bot runtime, alert engine
│   ├── ap-ai/                     # LLM providers, agent runtime, tools, approvals, memory, evals
│   ├── ap-mcp/                    # MCP server (tools / resources / prompts) and MCP client
│   ├── ap-plugin/                 # Extism host, manifests, capability grants, registry
│   ├── ap-api/                    # JSON-RPC over local socket / named pipe; optional axum HTTP + WS
│   ├── ap-tui/                    # ratatui application
│   └── ap-cli/                    # clap; produces the `algopal` binary
├── plugins/                       # example plugins (indicator, strategy, notifier, data source)
├── fixtures/golden/               # parity fixtures exported from the TypeScript reference
├── docs/book/                     # mdBook user and developer guide
├── AGENTS.md                      # instructions for coding agents working on this repo
└── .github/workflows/             # CI, release (dist), audit
```

```mermaid
flowchart BT
    core["ap-core"]
    config["ap-config"] --> core
    ind["ap-indicators"] --> core
    strat["ap-strategy"] --> ind
    strat --> core
    risk["ap-risk"] --> core
    store["ap-store"] --> core
    data["ap-data"] --> core
    data --> store
    oms["ap-oms"] --> risk
    oms --> store
    oms --> core
    bt["ap-backtest"] --> strat
    bt --> oms
    bt --> data
    plugin["ap-plugin"] --> strat
    plugin --> core
    ai["ap-ai"] --> core
    engine["ap-engine"] --> oms
    engine --> data
    engine --> strat
    engine --> bt
    engine --> ai
    engine --> plugin
    engine --> config
    api["ap-api"] --> engine
    mcp["ap-mcp"] --> api
    tui["ap-tui"] --> api
    cli["ap-cli"] --> tui
    cli --> mcp
    cli --> api
```

**Rules.** `ap-core`, `ap-indicators`, `ap-strategy`, `ap-risk`, and `ap-backtest` have no network or async-runtime dependencies (`ap-backtest` may use `rayon`). Clients (`ap-tui`, `ap-cli`) depend only on `ap-api` types and never on the engine internals, so a TUI can attach to a remote daemon.

---

## 6. Core subsystems

### 6.1 Domain model (`ap-core`)

Port [lib/types.ts](../../lib/types.ts) with these changes:

| Concern | TypeScript today | Rust design |
| --- | --- | --- |
| Money, price, qty | `number` | `Price(Decimal)`, `Qty(Decimal)`, `Money{amount: Decimal, ccy: Currency}`; arithmetic only through checked methods |
| IDs | strings such as `BOT-AB12` | `OrderId`, `IntentId`, `BotId`, … as ULID newtypes (sortable, unique) |
| Status enums | string unions | `#[non_exhaustive]` enums with `serde(rename_all = "SCREAMING_SNAKE_CASE")` (wire-compatible with the TypeScript JSON) |
| Position | long only in practice | signed `Qty`, with `Side` derived; margin and liquidation price for perps |
| Instrument | static list | registry loaded from config plus venue metadata; `SessionCalendar` per instrument |
| Time | `Date.now()` | `Clock` trait (`WallClock`, `SimClock`); `jiff::Timestamp` with time zones |
| Actor | `'USER'` string | `Actor::{Operator, Bot(BotId), Agent(AgentId), Mcp(ClientId), Plugin(PluginId), System}` |

### 6.2 Event store and ledger (`ap-store`)

```mermaid
flowchart LR
    CMD["Command<br/>(PlaceOrder, Deposit, SetPolicy …)"] --> V["Validate + risk"]
    V -->|"accepted"| EV["Events<br/>(OrderAccepted, Filled, CashMoved …)"]
    V -->|"rejected"| RJ["OrderRejected event"]
    EV --> APP["Append to events table<br/>seq, ts, actor, causation, payload, prev_hash, hash"]
    RJ --> APP
    APP --> PRJ["Projections<br/>portfolio · positions · orders · bot books · stats"]
    APP --> AUD["Audit view<br/>(hash-chain verified)"]
    PRJ --> SNAP["Snapshots every N events<br/>(fast restart)"]
    PRJ --> W["watch channels to UIs"]
```

- **Event table:** `events(seq INTEGER PK, ts, kind, actor, correlation_id, causation_id, payload_json, prev_hash BLOB, hash BLOB)`. `hash = BLAKE3(prev_hash ‖ canonical_payload)`. SQLite triggers reject `UPDATE` and `DELETE`.
- **Resets are events.** `PaperAccountReset` starts a new **account epoch**. History is never deleted (fixes audit finding M5).
- **Invariants** (property-tested): `cash + Σ position value = equity`; `Σ fills ≤ order qty`; every fill references an accepted order; day-start equity is snapshotted exactly once per trading day per account.
- **Storage:** `rusqlite` (bundled SQLite, WAL) with one writer thread. Market history goes to **Parquet** files partitioned by `venue/symbol/timeframe/yyyy-mm`, queried through **DuckDB** for research.
- **Backups:** `algopal store export` produces a signed tarball of events and snapshots. `algopal audit verify` recomputes the hash chain.

### 6.3 Market data (`ap-data`)

```mermaid
sequenceDiagram
    autonumber
    participant V as Venue WS / REST
    participant A as Venue actor
    participant N as Normalizer
    participant Q as Quality monitor
    participant B as Bar builder
    participant H as History store
    participant BUS as Event bus

    A->>V: subscribe trades, L2, ticker
    V-->>A: raw messages
    A->>N: parse into Tick / BookDelta / Trade
    N->>Q: sequence gaps, staleness, outliers
    Q-->>BUS: FeedHealth (LIVE / STALE / DISCONNECTED)
    N->>BUS: MarketEvent
    BUS->>B: trades and ticks
    B->>BUS: BarClosed (symbol, tf) at session-aware boundary
    B->>H: append closed bar (Parquet)
    Note over A,V: on disconnect: exponential backoff with jitter,<br/>then REST snapshot resync before resuming
```

- **Adapter trait:** `MarketDataSource { capabilities(), subscribe(), backfill(range), snapshot_book() }`.
- **v1 adapters:** Hyperliquid (REST + WS, including funding and open interest), Kraken (REST + WS v2), FX (Frankfurter), Yahoo (behind the `unofficial-sources` feature with a ToS warning). Further adapters are listed in the features document.
- **Bar building** uses **session calendars** (24/7 crypto; exchange sessions for equities; FX week from Sunday 17:00 New York to Friday 17:00 New York). This fixes the 4h aggregation bug (audit L2).
- **Symbol mapping** is an explicit table per venue, never fuzzy matching (fixes audit L3).

### 6.4 Indicators (`ap-indicators`)

- Each indicator implements both `Batch` (`fn compute(&[Bar]) -> Vec<Option<f64>>`) and `Streaming` (`fn update(&mut self, &Bar) -> Option<f64>`). Property tests assert **batch ≡ streaming** for every indicator.
- **Port all 23 indicator functions** from [indicators.ts](../../lib/quant/indicators.ts): SMA, EMA, WMA, HMA, RSI, MACD, Bollinger, ATR, ADX, VWAP, Donchian, Supertrend, Ichimoku, Stochastic, CCI, Williams %R, ROC, Keltner, OBV, MFI, CMF, log returns, and Pearson correlation.
- Also port the derived measures computed inside `computeIndicatorSnapshot`: 20-bar z-score, floor pivots, swing high/low, Fibonacci 38.2/50/61.8 levels, BOS/CHoCH structure labels, and the regime classifier.
- Fixes: session-anchored VWAP (and anchored-at-time VWAP); no zero-volume substitution; time-aligned correlation.
- Indicators may use `f64` (signals are statistical). **Money never does.**

### 6.5 Strategies (`ap-strategy`)

```rust
pub trait Strategy: Send {
    fn id(&self) -> &StrategyId;
    fn params_schema(&self) -> ParamSchema;            // typed, with ranges, for optimizers and UIs
    fn warmup_bars(&self) -> usize;                     // enforced by runners and research windows
    fn on_bar(&mut self, ctx: &StrategyCtx, bar: &Bar) -> SmallVec<[Signal; 2]>;
    fn on_fill(&mut self, _ctx: &StrategyCtx, _fill: &Fill) {}
}
```

Three ways to define a strategy, all producing the same `Strategy` trait object:

| Kind | Who writes it | Safety | Use |
| --- | --- | --- | --- |
| **Built-in Rust** | Developers | Compiled in | The 14 reference strategies plus future core strategies |
| **DSL v2 (YAML)** | Operator, AI agents | Parsed to an AST; allowlisted functions only; no I/O; bounded evaluation | Default for AI-authored strategies |
| **WASM plugin** | Power users, coding agents | Extism sandbox; deterministic; no clock, network, or file system; fuel-metered | Complex logic, ML inference, proprietary signals |

**DSL v2** keeps the v1 philosophy and file format (the 39 v1 predicates map onto AST nodes for backward compatibility) and adds expressions, crosses, parameters, and multi-timeframe references:

```yaml
version: 2
name: ema_trend_pullback
params:
  fast: { type: int, default: 20, min: 5, max: 100 }
  slow: { type: int, default: 50, min: 20, max: 300 }
universe: [BTC, ETH]
timeframe: 1h
entry:
  long:
    all:
      - crosses_above(ema(close, $fast), ema(close, $slow))
      - rsi(close, 14) < 70
      - htf("4h", adx(14)) > 20
exit:
  any:
    - crosses_below(ema(close, $fast), ema(close, $slow))
risk:
  stop: { atr_mult: 2.0, atr_len: 14 }
  take_profit: { r_multiple: 3.0 }
  size: { method: vol_target, annual_vol_pct: 15 }
```

### 6.6 Risk (`ap-risk`)

- Port all **16 checks** from [risk.ts](../../lib/engine/risk.ts):
  - `LIVE_EXECUTION_LOCK`, `GLOBAL_KILL_SWITCH`
  - `REDUCE_ONLY_GUARD`, `REDUCE_ONLY_FLAG`
  - `ECONOMIC_BLACKOUT_WINDOW`, `INSTRUMENT_ELIGIBILITY`, `ORDER_PARAMETERS`
  - `DATA_FRESHNESS`, `SPREAD_THRESHOLD`
  - `MAX_ORDER_NOTIONAL`, `AVAILABLE_CAPITAL`, `LEVERAGE_AND_SHORT_POLICY`
  - `POSITION_CONCENTRATION`, `MAX_OPEN_POSITIONS`
  - `DAILY_LOSS_BREAKER`, `MAX_DRAWDOWN_BREAKER`
- **Fixes:** trading-day boundary per account (configurable time zone) with `DayRolled` events (audit H2); a real **gross and net leverage cap**; margin and liquidation checks for perps; per-bot budgets (max notional, max orders/day, max loss/day); per-agent budgets.
- **Layers:** pre-trade (on intent), at-confirm (re-check with fresh data, kept from the web version), and in-trade (continuous: drawdown and exposure; can trigger auto-flatten or bot pause).
- **Kill switch levels:** `HALT_NEW` (block risk-increasing orders), `FLATTEN` (close all at market, paper/testnet), `DISCONNECT` (cancel all and stop venue sessions).

### 6.7 OMS and venues (`ap-oms`)

```mermaid
stateDiagram-v2
    [*] --> Proposed: intent created
    Proposed --> Expired: TTL elapsed
    Proposed --> Rejected: risk block
    Proposed --> PendingApproval: actor needs approval (agent / MCP)
    PendingApproval --> Proposed: approved
    PendingApproval --> Rejected: denied or timed out
    Proposed --> Submitted: confirmed + risk re-check pass
    Submitted --> Accepted: venue ack
    Submitted --> Rejected: venue reject
    Accepted --> PartiallyFilled: partial fill
    PartiallyFilled --> PartiallyFilled: partial fill
    Accepted --> Filled: full fill
    PartiallyFilled --> Filled: remaining filled
    Accepted --> CancelPending: cancel requested
    PartiallyFilled --> CancelPending: cancel requested
    CancelPending --> Canceled: venue confirms
    Accepted --> Expired: TIF expiry
    Filled --> [*]
    Canceled --> [*]
    Rejected --> [*]
    Expired --> [*]
```

- **Intent → confirm stays the only door.** Every actor goes through it. Bots in autonomous paper mode get a pre-authorized confirmation policy within budget. Agents and MCP clients go through the approval queue according to their tier (§7.3).
- **Venue trait:** `ExecutionVenue { submit, cancel, replace, open_orders, positions, balances, stream_fills }`.
- **Paper venue v2:** event-driven matching against the live (or recorded) L2 book, with queue-position approximation for limit orders, partial fills, a latency model, maker/taker fees per venue, funding accrual for perps, and short borrow costs. **Stops trigger on the price path** (trade stream), not at poll time (audit H1).
- **Order types:** MARKET, LIMIT, STOP, STOP_LIMIT, BRACKET/OCO, TRAILING_STOP, TWAP and VWAP executed **over time** by an execution-algorithm actor, and ICEBERG. TIF: GTC, IOC, FOK, POST_ONLY, GTD.
- **Per-bot books.** Each bot has a sub-account (capital reservation, positions, P&L), aggregated into the account. One bot can no longer close another bot's position (audit M3).
- **Reconciliation** (testnet and broker venues): periodic diff of venue state against the ledger; discrepancies raise `ReconciliationBreak` and halt the affected bot.

### 6.8 Engine and bots (`ap-engine`)

```mermaid
sequenceDiagram
    autonumber
    participant B as Bar builder
    participant R as Bot runner (BTC 1h)
    participant S as Strategy
    participant K as Risk
    participant O as OMS
    participant V as Paper venue
    participant E as Event store
    participant U as TUI (watch)

    B->>R: BarClosed(BTC, 1h, t)
    R->>S: on_bar(ctx, bar)
    S-->>R: Signal EnterLong (size hint)
    R->>O: PlaceIntent(actor Bot, budget token)
    O->>K: pre-trade check (bot book + account)
    K-->>O: Pass
    O->>V: submit
    V-->>O: Accepted then Filled
    O->>E: append events (hash-chained)
    O-->>U: portfolio / orders watch update
    O-->>R: Fill
    R->>S: on_fill
```

- **Scheduler** (`tokio-cron-scheduler` or a small in-house timer wheel): day roll, calendar refresh, data backfill, snapshotting, reports, and agent routines (daily brief, pre-market checklist, weekly post-mortem).
- **Governance automations** (ported): drift guard, regime router, and risk-parity allocation run as scheduled jobs that **propose** changes. They auto-apply only if the operator enabled that policy.

### 6.9 Research and backtesting (`ap-backtest`)

- **Same engine, simulated clock.** Historical events (bars, or trades and books when available) are replayed through the same strategy runner, risk, OMS, and paper venue (P3).
- **Fast path:** a vectorized screener for large parameter sweeps (`rayon`), with promotion of candidates to the full event-driven simulation.
- **Statistics:** annualization from the instrument's session calendar (fixes audit M10); CAGR from timestamps; Sharpe, Sortino, Calmar, Omega, tail ratio, Ulcer index; trade statistics with **minimum-sample gates** and bootstrap confidence intervals.
- **Validation suite:** walk-forward (anchored and rolling, with windows ≥ `k × warmup`), **purged k-fold and Combinatorial Purged CV with embargo**, **Probabilistic and Deflated Sharpe Ratio** (corrects for the number of trials), Monte Carlo (stationary bootstrap and trade reshuffle), parameter-stability heatmaps, and regime-sliced results.
- **Experiment tracking:** every run is stored with a hash of the config, data range, code version, and seed, so any result can be reproduced.
- **Forecast calibration:** predictions are logged and later scored (Brier score, reliability diagram, hit rate by confidence bucket). The UI shows "confidence" only once calibrated; otherwise it shows "signal strength" (audit M9).

---

## 7. AI and agentic layer (`ap-ai`)

### 7.1 Components

```mermaid
flowchart TB
    subgraph AI["ap-ai"]
        PR["Provider layer (rig-core)<br/>Anthropic · OpenAI · Gemini · OpenRouter · Ollama"]
        RT["Agent runtime<br/>plan → tool calls → observe → answer"]
        TL["Tool registry<br/>(same catalog as MCP)"]
        PM["Permission manager<br/>tiers + budgets"]
        AQ["Approval queue"]
        MEM["Memory<br/>episodic (SQLite) + semantic (vector index)"]
        EV["Evals harness<br/>golden tasks, regression, cost"]
        TR["Trace store<br/>prompts, tool I/O, tokens, cost, latency"]
        GR["Guardrails<br/>untrusted-input framing, schema outputs, allowlists, clamps"]
    end
    RT --> PR
    RT --> TL
    TL --> PM
    PM -->|"needs approval"| AQ
    RT --> MEM
    RT --> TR
    RT --> GR
    EV --> RT
```

### 7.2 Agents (personas become tool-using agents)

| Agent | From web persona | Tools (default tier) | Typical outputs |
| --- | --- | --- | --- |
| **Market Analyst** | `MARKET_RESEARCH` | market data, indicators, scanner (Observe) | Regime read, levels, setups |
| **Risk Officer** | `RISK_ANALYSIS` | portfolio, risk policy, stress tests (Observe; Propose for policy changes) | Exposure report, policy-change proposals |
| **Quant Researcher** | `STRATEGY_DEV` + strategy architect + research lab | DSL validate, backtest, walk-forward, CPCV, save draft (Propose) | Strategy drafts with validation reports |
| **News and Macro** | `NEWS_SENTIMENT` | calendars, RSS/news, FRED (Observe) | Catalyst briefs, blackout suggestions |
| **Portfolio Manager** | `PORTFOLIO_INTEL` | attribution, drift, regime router, allocation (Propose) | Rebalance and pause proposals |
| **Execution Trader** | new | order preview, bot control (Paper-with-approval) | Intents awaiting approval |
| **Journal Coach** | new | journal, fills, post-trade analytics (Observe) | Post-mortems, behavior patterns |
| **Supervisor** | new | delegates to the agents above | Multi-step plans (for example "find, validate, and paper-deploy a strategy") |

The three depth levels (`CONCISE`, `IN_DEPTH`, `DEEP_BRIEF`) become a `depth` parameter mapped to model choice, reasoning budget, and output length.

### 7.3 Permission tiers

| Tier | Name | Allowed | Approval |
| --- | --- | --- | --- |
| T0 | **Observe** | Read-only tools: data, research, reports | None |
| T1 | **Propose** | Create drafts: strategies, intents, policy changes, bot configs | Each proposal needs human approval to take effect |
| T2 | **Paper with approval** | Submit paper or testnet intents and control bots | Every side effect queued for approval (TUI, CLI, or notification) |
| T3 | **Paper autonomous (budgeted)** | Paper/testnet actions within a budget (max notional, orders/day, loss/day, expiry date) | Pre-authorized by the operator; auto-revoked when the budget is exhausted |
| T4 | **Live** | **Never for agents.** Live orders always require an interactive human confirmation in the TUI or CLI | Human only |

Tier grants are per agent **and** per MCP client, are time-limited, and are recorded as audit events. Agents cannot raise their own tier, and no tool exists for doing so.

### 7.4 Agent run lifecycle

```mermaid
sequenceDiagram
    autonumber
    actor O as Operator
    participant T as TUI agent console
    participant R as Agent runtime
    participant L as LLM provider
    participant TL as Tools
    participant P as Permission manager
    participant Q as Approval queue
    participant OMS as OMS

    O->>T: "Find a mean-reversion setup on ETH and paper-trade it small"
    T->>R: start run (Supervisor, tier T2, budget 0.50 USD)
    R->>L: plan with tool schemas
    L-->>R: call scanner + backtest + cpcv
    R->>TL: execute (T0 tools)
    TL-->>R: results (marked as untrusted data)
    R->>L: observe and continue
    L-->>R: call orders.preview(ETH, buy, 0.5)
    R->>P: check tier and budget
    P->>Q: enqueue approval (intent, rationale, risk checks)
    Q-->>T: approval card (A approve / D deny / E edit)
    O->>T: approve
    T->>Q: approved
    Q->>OMS: confirm intent (actor Agent, approved by Operator)
    OMS-->>R: filled
    R-->>T: final report + trace link + token and cost usage
```

### 7.5 Guardrails (ported and extended)

- Kept from the web version: grounding JSON, untrusted-input framing, schema-constrained outputs, allowlist re-validation, numeric clamping, and model fallback chains.
- New:
  - Tool outputs from external text (news, RSS, webhooks, MCP client tools) are tagged `untrusted`.
  - Agents cannot turn untrusted text into side-effecting tool calls without approval.
  - History is server-side only, so clients cannot forge assistant turns (audit S6).
  - Per-run and per-day cost caps.
  - Max tool calls per run.
  - Wall-clock timeouts.
  - Deterministic replays of agent traces for debugging and evals.

### 7.6 Memory

- **Episodic:** runs, decisions, approvals, and outcomes in SQLite.
- **Semantic:** embeddings of journal entries, research reports, and strategy docs in a local vector index (`sqlite-vec` or LanceDB). Retrieval is scoped to the operator's own data.
- **Strategy notebook:** every strategy keeps a chronological research log that agents append to, so a strategy's history stays reviewable.

---

## 8. MCP, plugins, and coding-agent integration

### 8.1 MCP server (`ap-mcp`, built on `rmcp`)

**Transports:**

| Transport | Use | Defaults |
| --- | --- | --- |
| **stdio** | Local agent hosts spawn `algopal mcp serve --stdio` | On. Inherits the user's daemon socket. Client identity comes from the `--client` flag plus a key file of its own, after the owner let the name in (`D-197`) |
| **Streamable HTTP** | Remote agents (for example Hermes on another machine), multiple clients | Off. Binds `127.0.0.1`. Bearer token or OAuth 2.1. Expose remotely only through an SSH tunnel or reverse proxy with TLS |

**Tool catalog** (the same registry the internal agents use; each tool declares a tier and MCP annotations such as `readOnlyHint`, `destructiveHint`, and `idempotentHint`):

| Namespace | Tools | Tier |
| --- | --- | --- |
| `market.*` | `quote`, `candles`, `orderbook`, `trades`, `funding`, `scan`, `calendar`, `news` | T0 |
| `research.*` | `indicators`, `backtest`, `walk_forward`, `cpcv`, `optimize`, `monte_carlo`, `compare`, `report` | T0 |
| `strategy.*` | `list`, `get`, `validate`, `explain`, `save_draft`, `promote` | T0 / T1 (`save_draft`) / human (`promote`) |
| `portfolio.*` | `summary`, `positions`, `orders`, `fills`, `attribution`, `risk_report` | T0 |
| `orders.*` | `preview` (creates an intent), `request_confirm`, `cancel` | T1 / T2 |
| `bots.*` | `list`, `get`, `create_draft`, `request_start`, `pause`, `stop` | T1 / T2 (pause and stop allowed at T1, because they reduce risk) |
| `risk.*` | `policy`, `propose_change`, `kill_switch_status` | T0 / T1 |
| `journal.*` | `append`, `search` | T1 |
| `alerts.*` | `list`, `create_draft` | T0 / T1 |
| `audit.*` | `tail`, `verify` | T0 |

**Resources** (read-only, subscribable): `algopal://portfolio`, `algopal://positions`, `algopal://orders/open`, `algopal://strategies/{id}`, `algopal://backtests/{run_id}/report`, `algopal://market/{symbol}/{tf}/candles`, `algopal://audit/tail`, `algopal://health`.

**Prompts** (reusable workflows that MCP hosts list as slash commands): `daily-brief`, `research-asset`, `improve-strategy`, `validate-strategy`, `post-mortem`, `risk-review`.

**Confirmations.** When a tool needs approval, the server returns a pending-approval result and, if the client supports it, sends an MCP **elicitation**. **The authoritative approval is always the daemon's approval queue** (TUI, CLI, or notification). A client-side "yes" alone never authorizes a side effect, because remote clients may auto-approve.

### 8.2 MCP client

The daemon can also **consume** external MCP servers (configured in `config.toml`) and expose their tools to internal agents at **T0, tagged untrusted**. Examples: a news or search server, a GitHub server for strategy repositories, and a notes server (Notion or Obsidian) for journals.

### 8.3 Connecting coding agents

**Hermes Agent** reads MCP servers from `~/.hermes/config.yaml`. Illustrative shape; confirm the current schema in the Hermes MCP docs:

```yaml
mcp_servers:
  algopal:
    command: "algopal"
    args: ["mcp", "serve", "--stdio", "--client", "hermes"]
  # or, for a remote daemon reached over HTTP:
  # algopal-remote:
  #   url: "http://127.0.0.1:7878/mcp"
  #   headers:
  #     Authorization: "Bearer ${ALGOPAL_MCP_TOKEN}"
```

**Claude Code:**

```powershell
claude mcp add algopal -- algopal mcp serve --stdio --client claude-code
```

**Codex CLI** (`~/.codex/config.toml`):

```toml
[mcp_servers.algopal]
command = "algopal"
args = ["mcp", "serve", "--stdio", "--client", "codex"]
```

**Gemini CLI, Cursor, VS Code, and similar** use their JSON `mcpServers` entries with the same command and arguments.

The reverse direction also works. Hermes can run as an MCP server, so Algo Pal's MCP client can call **into** Hermes: for example, an internal Supervisor can delegate a coding task ("write a WASM strategy plugin that does X") to Hermes and then validate the result with `strategy.validate` and `research.cpcv`.

**Optional (Phase 7+): embedded external agents.** The TUI's agent pane can host external coding agents through the Agent Client Protocol (ACP), which Zed introduced and several CLIs support. The operator could then run Claude Code, Codex, Gemini CLI, or Hermes inside Algo Pal against the strategy workspace. Treat this as an extension point. Evaluate protocol maturity when you reach it.

### 8.4 Plugins (`ap-plugin`, Extism WASM)

```mermaid
flowchart LR
    M["plugin.toml manifest<br/>name, version, kind, capabilities, hash, signature"] --> I["algopal plugin install"]
    I --> V["verify signature + hash<br/>show requested capabilities"]
    V -->|"operator grants"| H["Extism host<br/>memory limit · fuel / timeout · no WASI fs"]
    H --> K1["kind: indicator"]
    H --> K2["kind: strategy"]
    H --> K3["kind: data-source (allowlisted hosts)"]
    H --> K4["kind: notifier (allowlisted hosts)"]
    H --> K5["kind: tool (exposed to agents and MCP at a declared tier)"]
    H --> K6["kind: panel (declarative TUI widget spec)"]
```

- **Capabilities:** `net:<host>` (allowlist), `kv` (plugin-scoped storage), `market:read`, `portfolio:read`, `orders:propose`. Plugins never receive secrets; the host performs authenticated calls on their behalf.
- **Determinism:** strategy and indicator plugins get no clock, randomness, or network (required for backtest parity).
- **Authoring:** `algopal plugin new --kind strategy --lang rust` scaffolds a project using the Extism PDK (Rust, Go, JS, Python, Zig, and others are supported).
- **Registry:** a Git-based index (TOML) of signed plugins; `algopal plugin search|install|update|remove|inspect`.

---

## 9. TUI design

### 9.1 Layout

```text
┌ ALGO PAL ▸ PAPER ● HL ● KR ● FX ◌ YF │ EQ $102,341.22 ▲ +1.24% day │ RISK ▓▓▓░░ 38% │ KILL off │ AGENTS 1 run · 2 approvals │ 14:32:07 UTC ┐
├────┬───────────────────────────────────────────────────────────────┬────────────────────────────────────────────────────┤
│ R  │ BTC/USD 1h · Candles · EMA20/50 · Vol                         │ Order book BTC (L2, 20 levels)                     │
│ M  │ ⣀⣤⣶⣿⣷⣦⣤⣀  (braille or kitty-graphics chart)                    │ 61,245.0  ████████▌   3.21                         │
│ E  │                                                               │ 61,240.5  ███▌        1.02                         │
│ I  │                                                               │ ───── spread 0.5 (0.8 bps) ─────                   │
│ G  │                                                               │ 61,240.0  ██████      2.44                         │
├────┼───────────────────────────────────────────────────────────────┼────────────────────────────────────────────────────┤
│    │ Positions · Orders · Fills · Bots                             │ Agent console / approvals                          │
│    │ BTC  +0.150  61,010  uPnL +35.3  bot:trend-btc                │ [Risk Officer] Exposure 38% of limit …             │
│    │ ETH  -1.200   3,412  uPnL -12.9  manual                       │ ⚠ Approve: BUY 0.5 ETH LMT 3,405 (Quant Researcher)│
├────┴───────────────────────────────────────────────────────────────┴────────────────────────────────────────────────────┤
│ :backtest ema_crossover BTC 1h --from 2024-01-01 --wf      ? ask anything      ^K palette   ^W window   F1 help            │
└───────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

### 9.2 Workspace mapping (web → TUI)

| Workspace | Panes (web component → TUI widget) |
| --- | --- |
| **R**esearch | `BacktestEngine` → Backtest runner + report · `YamlStrategyLab` → DSL editor with live validation and highlighting · `ResearchLab` / `AiStrategyArchitectLab` → Research wizard with agent assist · `IndicatorVisualizers` → indicator sub-plots · new: optimization heatmap, CPCV/DSR report, experiment browser |
| **M**arkets | `MarketWatchPanel` → watchlist with sparklines · `AsciiChartPanel` → chart (candles, Heikin-Ashi, line, area; braille, half-block, or kitty/sixel image) · `OrderBookPanel` → L2 ladder + depth heatmap · `IntelligenceStrip` → scanner radar · news and calendar panes · new: time-and-sales tape, funding/OI pane |
| **E**xecution | `OperationsDeck` → keyboard order ticket with intent → confirm modal · `ExecutionLogPanel` / `ExecutionLogTerminal` → blotter and log stream · positions, orders, fills tables · new: DOM ladder (paper click-to-trade), what-if risk preview |
| **I**ntelligence | `AiBotCommandCenter` → bot fleet manager · `PortfolioIntelligenceSuite` → drift, regime, risk parity, MAE/MFE · `StrategyManager` → strategy table · `QuantAiChatWorkspace` → agent console with tool-trace view |
| **G**overnance | `RbacAuthPanel` → principals and grants (operator, agents, MCP clients, plugins) · risk policy editor (versioned) · audit viewer with chain verification · approvals queue · alerts · plugin manager · secrets status · health and diagnostics |

### 9.3 Interaction model

- **Modal-light, keyboard-first.** `Ctrl+K` command palette (fuzzy, via `nucleo`). `:` command line (same grammar as the CLI). `?` asks an agent in natural language. Vim-style navigation (configurable keymap). Full mouse support.
- **Tiling windows:** split, resize, zoom, tabs, and swap. Layouts saved as named presets in `layouts/*.toml`.
- **Safety UX:** a mode badge that is always visible (PAPER/TESTNET in color; LIVE in reverse-video red, when compiled in). Confirm modals show the risk-check table and require typing the symbol for large or live orders. A global `Ctrl+Alt+K` arms the kill switch (with confirmation).
- **Themes:** the 8 web themes (obsidian, alabaster, amber, green, mono, dos, cyber, contrast) plus user themes in TOML; `NO_COLOR` respected; a `--plain` accessible mode with linear output for screen readers.
- **Performance:** render only on state change (dirty flags) with a frame cap (default 30 fps, configurable). Data reaches the UI only through `watch` channels, so the render loop never blocks on I/O.

### 9.4 TUI architecture

```mermaid
flowchart LR
    IN["crossterm events<br/>(keys, mouse, resize)"] --> RED["Action reducer<br/>(pure: State + Action → State + Effects)"]
    IPC["daemon watch streams<br/>(JSON-RPC subscriptions)"] --> RED
    RED --> ST["App state"]
    RED --> FX["Effects<br/>(RPC calls, agent requests)"]
    FX --> IPC2["IPC client"]
    ST --> VIEW["View tree<br/>(panes → ratatui widgets)"]
    VIEW --> TERM["Terminal backend"]
```

This is an Elm-style (TEA) architecture. A pure reducer makes UI logic unit-testable, and `ratatui::backend::TestBackend` with `insta` snapshots covers rendering.

---

## 10. Interfaces

### 10.1 Local API (`ap-api`)

- **Transport:** JSON-RPC 2.0 over a Unix domain socket (mode `0600`) on macOS/Linux or a named pipe (ACL restricted to the current user) on Windows. Optional `axum` HTTP + WebSocket for remote dashboards, off by default and token-protected.
- **Methods** mirror the CLI nouns (`market.*`, `research.*`, `orders.*`, `bots.*`, `risk.*`, `agents.*`, `approvals.*`, `audit.*`, `plugins.*`, `system.*`) plus `subscribe(topic)` for streams.
- **Compatibility:** the API schema is versioned (`api_version`). The TUI and CLI check compatibility on connect.

### 10.2 CLI surface (abbreviated)

```text
algopal [--store PATH]                    # TUI (shows the ledger's daemon, read only)
algopal daemon run|start|stop|status|logs
algopal quote BTC ETH SPY [--json]
algopal candles BTC --tf 1h --limit 500 [--json|--csv]
algopal book BTC --depth 20
algopal data backfill BTC --tf 1m --from 2022-01-01
algopal backtest --strategy ema_crossover --symbol BTC --tf 1h --from 2023-01-01 [--wf] [--cpcv] [--compat] [--json]
algopal strategy new|validate|list|show|explain|promote <file|id>
algopal order preview BTC buy 0.01 --type limit --price 60000      # prints an intent id
algopal order confirm <intent-id> | order cancel <order-id>
algopal positions | orders [--all] | fills [--limit 50] [--book manual|bot:<id>]
algopal bots list|create|start|pause|stop|logs|compare
algopal risk show | risk set max_daily_loss_pct=2.0
algopal kill halt|flatten|off
algopal ask "summarize my risk and today's catalysts"
algopal agent run daily-brief | agent approvals | agent approve <id>
algopal mcp serve --stdio | --http 127.0.0.1:7878
algopal mcp clients list|grant|revoke
algopal plugin search|install|list|inspect|remove
algopal audit tail|verify|export
algopal config path|edit|validate
algopal doctor
algopal completions <shell>
```

Exit codes are stable. `--json` output is schema-versioned, so the CLI works as an API for scripts and coding agents.

---

## 11. Configuration and secrets

- **Paths** come from the `directories` crate. On Windows: config in `%APPDATA%\algopal\`, data in `%LOCALAPPDATA%\algopal\`. On Linux: `~/.config/algopal/`, `~/.local/share/algopal/`. On macOS: `~/Library/Application Support/algopal/`.
- **Layering** (`figment`): built-in defaults < `config.toml` < `ALGOPAL_*` environment variables < CLI flags. `algopal config validate` reports unknown keys and range errors.
- **Secrets** (exchange keys, LLM keys, webhook URLs, MCP tokens) are stored only in the **OS keyring** (`keyring` crate), held in memory as `secrecy::SecretString`, zeroized on drop, and redacted by a `tracing` layer. Config files reference secrets by name (`llm.anthropic.key = "keyring:anthropic"`).

```toml
# config.toml (excerpt)
mode = "paper"                       # paper | testnet  (live requires a build with the `live` feature)
timezone = "UTC"                     # trading-day boundary for risk
reporting_currency = "USD"           # USD | EUR | GBP | GHS

[risk]
max_order_notional_usd = 5000
max_daily_loss_pct = 2.0
max_drawdown_pct = 10.0
max_gross_leverage = 2.0

[alerts]                        # what the daemon tells its owner (D-109)
desktop = true                  # also as a desktop notification
loss_warning_pct = 80           # percent of a loss limit

[ai]
default_provider = "anthropic"
monthly_budget_usd = 25
[ai.providers.anthropic]
key = "keyring:anthropic"
[ai.providers.ollama]
base_url = "http://127.0.0.1:11434"

[mcp]
stdio = true
http = { enabled = false, bind = "127.0.0.1:7878" }

[[mcp.clients]]
name = "hermes"
tier = "T1"
expires = "2027-03-01"
```

---

## 12. Security architecture

```mermaid
flowchart TB
    subgraph Trust0["Trusted: operator"]
        TUI2["TUI / CLI (same OS user)"]
    end
    subgraph Trust1["Semi-trusted: authenticated principals with tiers"]
        AG2["Internal agents"]
        MC2["MCP clients"]
        PL2["Plugins (sandboxed)"]
    end
    subgraph Trust2["Untrusted: data"]
        NEWS["News / RSS / webhooks / external MCP tool output"]
        MKT2["Market data payloads"]
    end
    TUI2 -->|"socket ACL = same user"| CORE2["Daemon policy enforcement point"]
    AG2 -->|"tier + budget check"| CORE2
    MC2 -->|"token + tier + rate limit"| CORE2
    PL2 -->|"capabilities + fuel"| CORE2
    NEWS -->|"tagged untrusted, never direct side effects"| CORE2
    MKT2 -->|"schema validation, sanity bounds"| CORE2
    CORE2 --> AUD2[("Hash-chained audit")]
```

| Threat | Control |
| --- | --- |
| Unintended live trading | `live` Cargo feature off in default builds. When on: `mode = "live"` + typed confirmation at startup + per-order human confirm + notional caps + exchange keys with withdrawals disabled and an IP allowlist |
| Prompt injection via news or tool output | Untrusted tagging, approval for side effects, no tier escalation tools, budgets |
| Rogue MCP client | Per-client tokens, tiers, expiry, rate limits, audit; HTTP off by default and loopback-bound |
| Malicious plugin | WASM sandbox, signed manifests, capability grants, no secrets, fuel and memory limits |
| Secret leakage | Keyring only, `secrecy`, log redaction, webhook URLs treated as secrets, nothing secret in `--json` outputs |
| Tampering with history | Append-only events, hash chain, `audit verify`, signed exports |
| Supply chain | `cargo-deny`, `cargo-audit`, pinned toolchain, SBOM (CycloneDX), signed release artifacts, minimal features |
| Local privilege issues | Socket file mode `0600` and named-pipe ACLs; no world-readable data dirs |

---

## 13. Observability and operations

- **Logging:** `tracing` with JSON file logs (rolling via `tracing-appender`) and a human-readable console. A span per command, bar, order, and agent run, with correlation IDs that match audit events.
- **Metrics:** internal registry shown in the TUI health pane. Optional Prometheus endpoint. OpenTelemetry export behind a feature flag.
- **Health:** feed status per venue, bar lag, bus lag, OMS queue depth, DB write latency, LLM error rate and spend.
- **Service install:** `algopal daemon install` generates a systemd user unit, launchd plist, or Windows service.
- **Remote:** run the daemon on a VPS. Locally, `ssh -L` forwards the socket or HTTP port and `algopal tui --attach` connects.

---

## 14. Performance targets (initial SLOs)

| Metric | Target |
| --- | --- |
| Cold start (TUI attach to an existing daemon) | < 300 ms to first frame |
| TUI frame render (200×60, 6 panes) | < 4 ms p99 |
| Market event → strategy signal (in-process) | < 1 ms p99 |
| Backtest, 1 strategy, 1M 1-minute bars, event-driven | < 3 s on a modern laptop |
| Parameter sweep, 1,000 configs × 100k bars (fast path) | < 30 s with `rayon` |
| Daemon idle CPU with 30 streaming symbols | < 2% of one core |
| Daemon RSS with 30 streaming symbols | < 200 MB |

Benchmarks live in `benches/` (`criterion` or `divan`) and gate regressions in CI (±10%).

---

## 15. Architecture decision records to write first

| ADR | Decision |
| --- | --- |
| 001 | Daemon + thin clients over local JSON-RPC |
| 002 | Event-sourced ledger with hash-chained audit (SQLite) |
| 003 | `rust_decimal` for money; `f64` only for statistics |
| 004 | Market history in Parquet + DuckDB |
| 005 | `ratatui` + `crossterm`, Elm-style state management |
| 006 | Closed-bar strategy semantics; intrabar opt-in |
| 007 | Shared engine for backtest, paper, and live (clock and venue injection) |
| 008 | MCP via `rmcp`; tool catalog shared with internal agents |
| 009 | Agent permission tiers T0–T4; no autonomous live trading |
| 010 | Extism WASM plugins with capability manifests |
| 011 | `live` trading as a compile-time feature, off by default |
| 012 | Multi-provider LLM via `rig-core`; local models via Ollama |
