# QUANT//OS: Current Architecture (web reference implementation)

> **Purpose.** This document records how the existing TypeScript/Next.js system (and its Python sidecar) is built and how it behaves at runtime. Treat it as the **reference specification** for the Rust TUI rewrite. Findings and ratings are in [AUDIT_REPORT.md](AUDIT_REPORT.md). The target design is in [../rust-tui/TARGET_ARCHITECTURE.md](../rust-tui/TARGET_ARCHITECTURE.md).
>
> All diagrams are Mermaid and render on GitHub.

---

## 1. System context

```mermaid
flowchart LR
    OP(["Operator"])

    subgraph Browser["Browser tab"]
        UI["React 19 terminal UI<br/>components/terminal/*"]
        WS["Live WebSocket client<br/>lib/market/ws-client.ts"]
    end

    subgraph Server["Next.js 15 server (Node runtime)"]
        API["Route handlers<br/>app/api/v1/* (17 routes)"]
        ENG["Paper engine singleton<br/>lib/engine/store.ts"]
        LIB["Pure quant library<br/>lib/quant/*"]
        MKT["Market adapters<br/>lib/market/providers.ts"]
        AI["Gemini wrapper<br/>lib/gemini.ts"]
        DB[("SQLite WAL<br/>.quant-os-data/quant-os.sqlite")]
    end

    subgraph External["External services"]
        HL["Hyperliquid REST"]
        KR["Kraken REST"]
        YF["Yahoo Finance v8 (unofficial)"]
        FX["Frankfurter ECB + open.er-api"]
        RSS["Federal Reserve + BBC RSS"]
        GEM["Google Gemini API"]
        HOOK["Discord / Slack / Telegram webhooks"]
        HLWS["Hyperliquid WS allMids"]
        KRWS["Kraken WS v2 ticker"]
    end

    PY["Python quant_os<br/>(separate CLI / Textual TUI / FastAPI)"]

    OP --> UI
    UI -->|"fetch() polling"| API
    WS --> HLWS
    WS --> KRWS
    API --> ENG
    API --> LIB
    API --> MKT
    API --> AI
    ENG --> DB
    ENG --> MKT
    MKT --> HL
    MKT --> KR
    MKT --> YF
    MKT --> FX
    MKT --> RSS
    AI --> GEM
    API --> HOOK
    PY -.->|"independent, no shared state"| HL
```

**Key observation.** Everything that "runs" is triggered by the browser. The server has no background jobs, so the engine only advances when a request arrives.

---

## 2. Technology stack

| Layer | Technology | Notes |
| --- | --- | --- |
| UI | React 19, Next.js 15 App Router, Tailwind 4, `lucide-react`, `motion` | Single page; 28 terminal components |
| Server | Next.js route handlers (`runtime = nodejs`, `dynamic = force-dynamic`) | `output: 'standalone'` |
| Persistence | `node:sqlite` `DatabaseSync`, WAL mode | Experimental Node API; synchronous |
| Numerics | `decimal.js` in accounting paths; JS `number` elsewhere | Stored as `REAL` |
| AI | `@google/genai` (Gemini), schema-constrained JSON | Model chain hardcoded |
| Config / DSL | `yaml` | Strategy DSL parsing |
| Tests | `node:test` (19 files, ~2.9k lines) | No `test` script, no CI |
| Python sidecar | Typer, Rich, Textual, FastAPI, httpx, scikit-learn, SQLAlchemy | ~1.4k lines |
| Packaging | `bun.lock` (no `package-lock.json`), npm scripts `dev` / `build` / `start` / `lint`, Dockerfile (Python only) | No CI workflows (`.github/` absent) |

---

## 3. Repository structure

```text
algo-pal-cli/
├── app/
│   ├── layout.tsx, page.tsx, globals.css      # Single-page shell → <QuantTerminal/>
│   └── api/v1/                                 # 17 route handlers (the "backend")
│       ├── markets/      GET  quotes for all / one symbol
│       ├── candles/      GET  OHLCV by symbol + timeframe
│       ├── orderbook/    GET  L2 snapshot
│       ├── news/         GET  RSS headlines + keyword sentiment
│       ├── calendar/     GET  heuristic macro calendar + blackout status
│       ├── telemetry/    GET  process CPU / heap / uptime
│       ├── engine/       GET  snapshot · POST 18 engine actions
│       ├── backtests/    GET  correlation matrix · POST backtest + research suite
│       ├── bots/analyze/ POST tournament + market prediction
│       ├── bots/metrics/ GET  per-bot causal metrics
│       ├── quant/portfolio-intelligence/ GET drift, regime, risk parity, MAE/MFE
│       ├── alerts/       GET  rules + events · POST create/delete/toggle/evaluate
│       ├── auth/         GET  status · POST claim/login/enforce
│       └── ai/{research, research-lab, strategy-architect, strategy-gen}/ POST
├── components/terminal/                        # 28 React components (~19.7k lines)
├── lib/
│   ├── types.ts                                # Canonical domain model (810 lines)
│   ├── gemini.ts                               # AI copilot, architect, research-lab synthesis
│   ├── engine/   store.ts risk.ts db.ts auth.ts alerts.ts
│   ├── market/   providers.ts instruments.ts calendar.ts ws-client.ts
│   ├── quant/    indicators strategies backtest research yaml-strategy tick-backtest
│   │             algo-predictor scanner portfolio-intelligence strategy-architect
│   │             research-lab visualizer-data
│   └── terminal/ ascii-* renderers, cli-parser, execution-log*, strategy-manager, pro-chart-geometry
├── quant_os/                                   # Python sidecar (cli, tui, api, bots, core, ai, integrations, storage)
├── tests/test_quant_os.py                      # 3 Python tests
├── docs/                                       # ARCHITECTURE_AND_SECURITY.md, IMPLEMENTATION_STATUS.md, audit/, rust-tui/
├── .quant-os-data/quant-os.sqlite              # ⚠ runtime DB, currently tracked by git
├── Dockerfile, docker-compose.yml              # Python stack only
└── package.json, next.config.ts, tsconfig.json, pyproject.toml
```

---

## 4. Logical layers and module dependencies

```mermaid
flowchart TB
    subgraph L1["Presentation (client)"]
        QT["QuantTerminal.tsx (root state, polling)"]
        WSP["Workspaces: Research · Markets · Execution · Intelligence · Governance"]
        CMD["CommandBar + cli-parser · CommandPalette"]
    end

    subgraph L2["API (server)"]
        R_MKT["markets · candles · orderbook · news · calendar · telemetry"]
        R_ENG["engine (18 actions)"]
        R_RES["backtests · bots/analyze · bots/metrics · quant/portfolio-intelligence"]
        R_AI["ai/research · ai/research-lab · ai/strategy-architect · ai/strategy-gen"]
        R_GOV["auth · alerts"]
    end

    subgraph L3["Domain services"]
        STORE["engine/store.ts (OMS, ledger, bots, audit)"]
        RISK["engine/risk.ts (pre-trade checks)"]
        AUTH["engine/auth.ts (RBAC, HMAC tokens)"]
        ALERT["engine/alerts.ts (rules, webhooks)"]
        GEMI["gemini.ts"]
    end

    subgraph L4["Pure libraries"]
        IND["quant/indicators"]
        STRAT["quant/strategies · yaml-strategy"]
        BT["quant/backtest · tick-backtest · research"]
        PRED["quant/algo-predictor · scanner · portfolio-intelligence · strategy-architect · research-lab"]
        TERM["terminal/* ascii renderers"]
    end

    subgraph L5["Infrastructure"]
        PROV["market/providers.ts + instruments.ts + calendar.ts"]
        DBL["engine/db.ts (node:sqlite)"]
    end

    QT --> WSP
    QT --> CMD
    WSP --> L2
    WSP --> TERM
    R_MKT --> PROV
    R_ENG --> STORE
    R_ENG --> AUTH
    R_RES --> BT
    R_RES --> PRED
    R_AI --> GEMI
    R_AI --> BT
    R_GOV --> AUTH
    R_GOV --> ALERT
    STORE --> RISK
    STORE --> PROV
    STORE --> DBL
    RISK --> PROV
    ALERT --> DBL
    AUTH --> DBL
    GEMI --> STRAT
    BT --> STRAT
    STRAT --> IND
    PRED --> BT
    PRED --> IND
```

**Dependency rule (mostly respected):** `lib/quant` and `lib/terminal` are pure and do not import from `engine` or `market`. That makes them easy to port and test.

---

## 5. Domain model (from `lib/types.ts`)

```mermaid
classDiagram
    class Instrument {
        symbol, providerSymbol, exchange
        assetClass: CRYPTO|FOREX|COMMODITIES|STOCKS|INDICES
        instrumentType: PERPETUAL|SPOT|FX_PAIR|FUTURES|EQUITY|ETF|INDEX
        provider: HYPERLIQUID|KRAKEN|YAHOO_FINANCE|ECB_FRANKFURTER
        tickSize, lotSize, contractMultiplier, maxLeverage
        tradableInPaper, hasOrderBook
    }
    class MarketQuote {
        symbol, bid, ask, last
        provider, status: FeedStatus
        timestamp, latencyMs, dataQualityScore
    }
    class Candle {
        time, open, high, low, close, volume
    }
    class OrderIntent {
        id, symbol, side, type, tif
        qty, limitPrice, stopPrice
        riskChecks[]
        expiresAt = createdAt + 120 s
    }
    class PaperOrder {
        id, intentId, clientOrderId
        orderType, timeInForce, status: OrderStatus
        qty, filledQty, fillPrice, feeUsd, slippageUsd
        stopLossPrice, takeProfitPrice, twapSlices
        mode: PAPER, reduceOnly, botId
    }
    class PaperPosition {
        symbol, qty signed, avgEntryPrice
        markPrice, unrealizedPnlUsd, realizedPnlUsd
        stopLossPrice, takeProfitPrice, botId
    }
    class PortfolioState {
        cashBalanceUsd, equityUsd, peakEquityUsd
        drawdownPct, dailyStartEquityUsd, dailyPnlPct
        leverage, positions[], equityHistory[]
    }
    class RiskPolicy {
        maxOrderNotionalUsd
        maxPositionConcentrationPct
        maxDailyLossPct, maxAccountDrawdownPct
        maxLeverage, maxSpreadBps
        killSwitchActive, liveTradingLocked
    }
    class TradingBot {
        id, name, strategyId|customYaml
        symbol, timeframe
        status: BotLifecycleStatus
        allocatedCapitalUsd, riskPerTradePct
    }
    class AuditEntry {
        id, timestamp, category, action
        actor, status, details
    }
    class AlertRule {
        id, symbol, condition, threshold
        webhookUrl, enabled
    }

    Instrument "1" --> "*" MarketQuote
    Instrument "1" --> "*" Candle
    OrderIntent "1" --> "0..1" PaperOrder : confirmed into
    PaperOrder "*" --> "1" PaperPosition : fills update
    PortfolioState "1" --> "*" PaperPosition
    TradingBot "1" --> "*" PaperOrder : places
    RiskPolicy ..> OrderIntent : gates
    AlertRule "1" --> "*" AuditEntry : events
```

Enumerations to port verbatim:

| Enum | Values |
| --- | --- |
| `OrderSide` | BUY, SELL |
| `OrderType` | MARKET, LIMIT, STOP_LOSS, STOP_LIMIT, BRACKET, TWAP |
| `TimeInForce` | GTC, IOC, FOK, POST_ONLY |
| `OrderStatus` | CREATED, VALIDATED, RISK_APPROVED, SUBMITTED, ACKNOWLEDGED, PARTIALLY_FILLED, FILLED, CANCELED, REJECTED, EXPIRED, UNKNOWN |
| `BotLifecycleStatus` | DRAFT, VALIDATED, BACKTESTED, PAPER_TRADING, PAUSED, STOPPED, ERROR |
| `OperationalMode` | RESEARCH, BACKTEST, PAPER, TESTNET, LIVE_LOCKED |
| `FeedStatus` | LIVE, DELAYED, HISTORICAL, TESTNET, STALE, DISCONNECTED, UNAVAILABLE |
| `AssetClass` | CRYPTO, FOREX, COMMODITIES, STOCKS, INDICES |
| `InstrumentType` | PERPETUAL, SPOT, FX_PAIR, FUTURES, EQUITY, ETF, INDEX |
| `Timeframe` | 1m, 5m, 15m, 1h, 4h, 1d |
| `CashLedgerEntry.type` | INITIAL_CAPITAL, DEPOSIT, WITHDRAWAL, TRADE_FILL, FEE, REALIZED_PNL |
| `MarketSessionState` | OPEN_24_7, REGULAR, PRE_MARKET, AFTER_HOURS, CLOSED |
| `OperatorRole` | VIEWER, TRADER, ADMIN |
| `ReportingCurrency` | USD, EUR, GBP, GHS |
| `TerminalTheme` | obsidian, alabaster, amber, green, mono, dos, cyber, contrast |
| `ChartMode` | CANDLE, HEIKIN_ASHI, LINE, AREA |

---

## 6. Runtime workflows

### 6.1 Client polling and streaming loops

Each timer lives in a React component, so **they exist only while a tab is open**.

| Loop | Interval | Owner | Endpoint / source |
| --- | --- | --- | --- |
| Market quotes | 10 s | `QuantTerminal.tsx` | `GET /api/v1/markets` |
| Engine snapshot (triggers reconcile) | 12 s | `QuantTerminal.tsx` | `GET /api/v1/engine` |
| Candles (active symbol) | 18 s | `QuantTerminal.tsx` | `GET /api/v1/candles` |
| Order book | 6 s | `QuantTerminal.tsx` | `GET /api/v1/orderbook` |
| Macro calendar | 45 s | `QuantTerminal.tsx` | `GET /api/v1/calendar` |
| Bot scheduler | 15 s | `ExecutionLogPanel.tsx` | `POST /api/v1/engine {tick_bots}` |
| Live mids / tickers | push | `ws-client.ts` | Hyperliquid `allMids`, Kraken v2 `ticker` |
| Telemetry | periodic | status bar | `GET /api/v1/telemetry` |
| Alerts evaluation | on demand / periodic | alerts panel | `POST /api/v1/alerts {evaluate}` |

```mermaid
sequenceDiagram
    autonumber
    participant T as Browser timers
    participant API as Next.js routes
    participant P as providers.ts (TTL cache)
    participant E as store.ts
    participant X as Exchanges / APIs

    loop every 6 to 45 s
        T->>API: GET markets / candles / orderbook / calendar
        API->>P: fetch*()
        alt cache fresh
            P-->>API: cached payload
        else cache stale
            P->>X: HTTPS request
            X-->>P: JSON
            P-->>API: normalized + provenance
        end
        API-->>T: JSON
    end
    loop every 12 s
        T->>API: GET engine
        API->>E: getEngineSnapshot()
        E->>E: reconcileWorkingOrders() fills resting orders at current price
        E-->>API: snapshot (portfolio, orders, bots, audit)
        API-->>T: JSON
    end
```

### 6.2 Manual order lifecycle (intent → confirm)

```mermaid
sequenceDiagram
    autonumber
    actor O as Operator
    participant UI as OperationsDeck
    participant R as POST /api/v1/engine
    participant A as auth.ts
    participant S as store.ts
    participant K as risk.ts
    participant P as providers.ts
    participant D as SQLite

    O->>UI: Enter symbol, side, type, qty
    UI->>R: action preview_order
    R->>A: authorizeRequest(TRADER)
    R->>P: fetchAllMarketQuotes() (TTL cache)
    R->>S: createOrderIntent(input, quote, spreadBps)
    S->>K: evaluatePreTradeRisk(instrument, quote, portfolio, policy)
    K-->>S: checks[] (pass / warn / block)
    S-->>R: OrderIntent (expires in 120 s)
    R-->>UI: intent + risk table
    O->>UI: Confirm
    UI->>R: action confirm_order (intentId)
    R->>P: fetchAllMarketQuotes() again
    R->>S: confirmOrderIntent(id, latestQuote)
    S->>S: return existing order if already confirmed, throw if rejected or expired
    S->>K: re-run risk with the latest quote
    alt blocked
        S-->>R: REJECTED + audit entry
    else MARKET / IOC / FOK / TWAP
        S->>S: applyPaperFill (fee + slippage, cash, position, ledger)
        S-->>R: FILLED
    else LIMIT / STOP / BRACKET
        S->>S: status ACKNOWLEDGED (working)
        Note over S: filled later by reconcileWorkingOrders()<br/>only when an engine request arrives
    end
    S->>D: dbSetKv(engine_state_v2 full JSON blob)
    S->>D: dbUpsertOrder + dbInsertCashLedger + dbInsertAudit
    R-->>UI: updated snapshot
```

### 6.3 Order status state machine

```mermaid
stateDiagram-v2
    [*] --> CREATED
    CREATED --> VALIDATED: input checks
    VALIDATED --> RISK_APPROVED: risk pass
    VALIDATED --> REJECTED: risk block
    RISK_APPROVED --> EXPIRED: intent older than 120 s
    RISK_APPROVED --> SUBMITTED: confirm + re-check pass
    RISK_APPROVED --> REJECTED: re-check block
    SUBMITTED --> FILLED: marketable
    SUBMITTED --> ACKNOWLEDGED: resting LIMIT / STOP / BRACKET
    ACKNOWLEDGED --> FILLED: reconcile, price crosses
    ACKNOWLEDGED --> CANCELED: cancel_all_orders / kill switch
    ACKNOWLEDGED --> EXPIRED: TIF expiry
    FILLED --> [*]
    CANCELED --> [*]
    REJECTED --> [*]
    EXPIRED --> [*]
```

`PARTIALLY_FILLED` and `UNKNOWN` exist in the type but are never produced by the paper engine.

### 6.4 Bot tick workflow (browser-driven)

```mermaid
sequenceDiagram
    autonumber
    participant UI as ExecutionLogPanel (setInterval 15 s)
    participant R as POST /engine tick_bots
    participant S as store.ts
    participant P as providers.ts
    participant Q as strategies / yaml-strategy

    UI->>R: tick_bots
    loop each bot with status PAPER_TRADING
        R->>P: fetchCandlesForSymbol(symbol, timeframe, 120)
        Note over P: last candle is still forming. Fewer than 35 bars means HOLD (warm-up)
        R->>Q: evaluateStrategyAtBar or evaluateYamlStrategyAtBar at the last index
        Q-->>R: BUY / SELL / HOLD
        R->>S: getEngineSnapshot() and read the per-symbol position (shared by all bots)
        alt BUY, symbol flat, kill switch off
            R->>P: fetchOrderBookForSymbol (spread)
            R->>S: createOrderIntent BRACKET with ATR stop and RR take-profit, sized by risk pct of allocation
            R->>S: confirmOrderIntent if risk approved
        else SELL and symbol long
            R->>S: createOrderIntent MARKET reduce-only for the whole symbol position
            R->>S: confirmOrderIntent if risk approved
        end
        R->>S: recordBotEvaluation(signal, price, outcome)
    end
    R-->>UI: evaluations + snapshot
```

### 6.5 Bot lifecycle

```mermaid
stateDiagram-v2
    [*] --> VALIDATED: create_bot
    [*] --> PAPER_TRADING: create_bot with autoStart and kill switch off
    VALIDATED --> PAPER_TRADING: bot_action start
    PAPER_TRADING --> PAUSED: pause / drift guard / regime router
    PAUSED --> PAPER_TRADING: start (blocked while kill switch active)
    PAPER_TRADING --> STOPPED: stop
    PAUSED --> STOPPED: stop
    STOPPED --> PAPER_TRADING: start
    VALIDATED --> [*]: delete_bot
    PAUSED --> [*]: delete_bot
    STOPPED --> [*]: delete_bot
```

As implemented, `setBotStatus` ([store.ts:1347-1369](../../lib/engine/store.ts#L1347-L1369)) allows `start`, `pause`, and `stop` from any state. `DRAFT`, `BACKTESTED`, and `ERROR` exist in the type but are never assigned. The Rust version should enforce the full lifecycle (DRAFT → VALIDATED → BACKTESTED → PAPER) with guarded transitions.

### 6.6 Research and backtest pipeline

```mermaid
flowchart LR
    REQ["POST /backtests<br/>symbol, timeframe, strategyId or YAML"] --> C["fetchCandlesForSymbol<br/>(240 bars)"]
    C --> I["computeIndicatorSnapshot<br/>(causal arrays)"]
    I --> BT["runHistoricalBacktest<br/>next-bar-open fills · fees · slippage · ATR stop"]
    BT --> M["Metrics: return, CAGR, Sharpe, Sortino,<br/>max DD, win rate, PF, exposure, vs buy and hold"]
    BT --> G["runParameterGridOptimization<br/>(risk% × ATR mult)"]
    BT --> WF["runWalkForwardValidation<br/>(3 windows)"]
    BT --> MC["runBlockBootstrapMonteCarlo<br/>(seeded)"]
    M --> OUT["JSON + buildBacktestHtmlReport"]
    G --> OUT
    WF --> OUT
    MC --> OUT
```

### 6.7 AI copilot and strategy architect flow

```mermaid
sequenceDiagram
    autonumber
    actor O as Operator
    participant UI as QuantAiChatWorkspace / AiStrategyArchitectLab
    participant R as /api/v1/ai/*
    participant G as gemini.ts
    participant GM as Gemini API
    participant V as yaml-strategy + strategy-architect
    participant B as backtest

    O->>UI: Question or "improve this strategy"
    UI->>R: prompt + persona + depth + history + live telemetry
    R->>G: runQuantCopilotQuery / runAiStrategyArchitect
    G->>G: build grounding JSON and untrusted-input framing
    G->>GM: generateContent (responseSchema, model chain with fallback)
    GM-->>G: structured JSON
    G->>V: sanitizeConditionList (allowlist) + clamp numbers
    V->>B: backtest baseline vs AI candidate
    B-->>V: metrics for both
    V-->>R: diffStrategyUpgrades + score
    R-->>UI: markdown answer, YAML block, follow-ups, comparison table
    Note over UI: AI never places orders directly.<br/>"Execute predicted trade" still creates a paper intent.
```

### 6.8 Prediction and "tournament" flow

```mermaid
flowchart LR
    A["POST /bots/analyze"] --> B["candles (~180 bars)"]
    B --> C["computeSixFactorScores<br/>TREND · MOMENTUM · FLOW · VOLATILITY · MEAN_REVERSION · ORDERBOOK"]
    B --> D["evaluateAllAlgorithmsOnMarket<br/>14 in-sample backtests"]
    C --> E["computeAlgoCompositeScore"]
    D --> E
    E --> F["generateMarketPrediction<br/>direction, heuristic confidence 32 to 90%, trade blueprint"]
    F --> G["UI: deploy fleet / execute predicted trade"]
```

### 6.9 Authentication and RBAC

```mermaid
flowchart TB
    S{"operator_auth.admin_hash set?"}
    S -- no --> OPEN["RBAC off: every caller is ADMIN<br/>claim_admin open to anyone"]
    S -- yes --> E{"rbac_enforced?"}
    E -- no --> OPEN2["Still every caller is ADMIN"]
    E -- yes --> L["login with passcode (scrypt + timingSafeEqual)"]
    L --> T["HMAC token with role chosen by client<br/>(VIEWER / TRADER / ADMIN)"]
    T --> Z["authorizeRequest(minRole)<br/>used by engine, alerts, auth routes only"]
```

---

## 7. Persistence

### 7.1 SQLite schema

```mermaid
erDiagram
    engine_kv {
        TEXT key PK
        TEXT value_json "entire engine state blob (engine_state_v2)"
        INTEGER updated_at
    }
    cash_ledger {
        TEXT id PK
        INTEGER timestamp
        TEXT type
        TEXT symbol
        REAL amount_usd
        REAL balance_after_usd
        TEXT reference_id
        TEXT note
    }
    orders {
        TEXT id PK
        TEXT intent_id
        TEXT client_order_id
        TEXT symbol
        TEXT side
        TEXT order_type
        TEXT status
        REAL qty
        REAL filled_qty
        REAL fill_price
        REAL fee_usd
        TEXT payload_json
        INTEGER created_at
        INTEGER updated_at
    }
    portfolio_snapshots {
        INTEGER id PK
        INTEGER time
        REAL equity
        REAL cash_usd
        REAL drawdown_pct
    }
    custom_strategies {
        TEXT id PK
        TEXT name
        TEXT description
        TEXT yaml_source
        TEXT payload_json
        INTEGER created_at
    }
    alert_rules {
        TEXT id PK
        TEXT symbol
        TEXT condition
        REAL threshold
        INTEGER enabled
        TEXT payload_json
        INTEGER created_at
    }
    alert_events {
        TEXT id PK
        TEXT rule_id FK
        TEXT symbol
        TEXT severity
        TEXT message
        REAL observed_value
        REAL threshold
        TEXT webhook_status
        INTEGER triggered_at
    }
    audit_log {
        TEXT id PK
        INTEGER timestamp
        TEXT category
        TEXT action
        TEXT actor
        TEXT status
        TEXT details
    }
    operator_auth {
        INTEGER id PK "always 1"
        TEXT admin_hash
        TEXT admin_salt
        INTEGER rbac_enforced
        INTEGER updated_at
    }
    alert_rules ||--o{ alert_events : triggers
    cash_ledger }o--|| orders : "reference_id"
```

### 7.2 Write path

1. A mutation changes the in-memory `globalThis` engine state.
2. `saveState()` writes the **entire state** as JSON into `engine_kv['engine_state_v2']`.
3. Mirror rows go to `orders`, `cash_ledger`, `audit_log`, and `portfolio_snapshots`.
4. All DB calls are wrapped in `try { … } catch { /* ignore */ }`.
5. On cold start the blob is loaded. The relational tables are **not** used to rebuild state.

In-memory caps: orders 100, ledger 120, audit 200.

---

## 8. Engine API (`POST /api/v1/engine`)

| Action | Min role | Effect |
| --- | --- | --- |
| `preview_order` | TRADER | Creates an `OrderIntent` with risk checks |
| `confirm_order` | TRADER | Re-checks risk and fills or rests the order |
| `cancel_all_orders` | TRADER | Cancels working orders |
| `deposit_withdraw` | ADMIN | Paper cash movement; resets `dailyStartEquityUsd` |
| `save_custom_strategy` / `delete_custom_strategy` | TRADER | YAML strategy CRUD |
| `toggle_kill_switch` | ADMIN | Blocks new risk-increasing orders and bot starts |
| `update_risk_policy` | ADMIN | Sanitized policy update; live lock forced on |
| `create_bot` / `bot_action` / `delete_bot` | TRADER | Bot CRUD and lifecycle |
| `deploy_bot_fleet` | TRADER | Creates bots from tournament ranking |
| `execute_predicted_trade` | TRADER | Turns a prediction blueprint into a paper order |
| `tick_bots` | TRADER | Evaluates all running bots once |
| `apply_bot_allocations` | TRADER | Risk-parity capital reallocation |
| `apply_regime_routing` | TRADER | Pauses/resumes bots by regime fit |
| `enforce_drift_guard` | TRADER | Pauses bots whose live stats drift from backtest |
| `reset_paper_account` | ADMIN | Wipes paper tables (including audit) |

The ADMIN set is defined at [engine/route.ts:81-87](../../app/api/v1/engine/route.ts#L81-L87). Everything else requires TRADER. Roles apply only when RBAC is enforced (see §6.9). `GET /api/v1/engine` has no role check.

---

## 9. UI composition

```mermaid
flowchart TB
    QT["QuantTerminal (root, 2,193 lines)"]
    QT --> TSB["TopStatusBar · AsciiTelemetryBar · AsciiSystemClock"]
    QT --> NAV["WorkspaceNavRail (5 workspaces)"]
    QT --> CB["CommandBar · CommandPalette"]
    QT --> AID["AI drawer: QuantAiChatWorkspace"]

    NAV --> W1["RESEARCH<br/>ResearchLab · BacktestEngine · YamlStrategyLab · AiStrategyArchitectLab · IndicatorVisualizers"]
    NAV --> W2["MARKETS<br/>MarketWatchPanel · AsciiChartPanel · OrderBookPanel · AsciiDataVisualizer · IntelligenceStrip"]
    NAV --> W3["EXECUTION<br/>OperationsDeck · ExecutionLogPanel · ExecutionLogTerminal · AsciiTerminalStrip"]
    NAV --> W4["INTELLIGENCE<br/>AiBotCommandCenter · PortfolioIntelligenceSuite · StrategyManager · MaeMfeScatterChart · BacktestDrawdownChart"]
    NAV --> W5["GOVERNANCE<br/>RbacAuthPanel · risk policy · audit · alerts"]
```

Panel mapping to the TUI is in [../rust-tui/TARGET_ARCHITECTURE.md §9](../rust-tui/TARGET_ARCHITECTURE.md#9-tui-design).

---

## 10. Python sidecar (`quant_os/`)

```mermaid
flowchart LR
    CLI["quant (Typer)<br/>doctor · quote · chart · orderbook · backtest · train · adapters · terminal"]
    TUI["Textual app (62 lines)<br/>watchlist + BTC book"]
    APIp["FastAPI server /api/v1/*<br/>system/health · quotes · candles · orderbooks · backtests · portfolio · orders/paper · risk/kill-switch"]
    WK["Headless bot worker"]
    CORE["core: risk_and_paper (Decimal ledger, in memory)"]
    MD["market data: Hyperliquid only"]
    ML["ai/ml_pipeline (broken import)"]
    AD["integrations/adapters (read-only account summaries)"]

    CLI --> MD
    CLI --> CORE
    CLI --> ML
    CLI --> AD
    TUI --> MD
    APIp --> CORE
    WK --> CORE
    WK --> MD
```

It shares no state with the web engine. Treat it as a secondary reference.

---

## 11. Deployment topology (as is)

```mermaid
flowchart LR
    subgraph Dev["Developer machine / AI Studio container"]
        N["next dev / next start :3000"]
        F[(".quant-os-data/*.sqlite")]
        N --- F
    end
    B["Browser"] -->|HTTP| N
    N -->|HTTPS| EXT["Public market APIs · Gemini · webhooks"]
    subgraph Docker["docker-compose (Python only)"]
        PA["FastAPI :8000"]
        PW["worker"]
    end
```

There is no reverse proxy, TLS termination, auth gateway, process supervisor, or scheduler.
