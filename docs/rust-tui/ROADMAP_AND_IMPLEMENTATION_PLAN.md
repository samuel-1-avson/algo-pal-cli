# Algo Pal (Rust TUI): Roadmap and Implementation Plan

> **A plan, not a status.** What is built, what is next and how the runs went is on the dated live board: [PLAN_V2_STATUS.md](PLAN_V2_STATUS.md). What the program can do today is in [COMMANDS.md](../COMMANDS.md).

> Companion to [TARGET_ARCHITECTURE.md](TARGET_ARCHITECTURE.md) and [FEATURES_AND_TECH_STACK.md](FEATURES_AND_TECH_STACK.md). Findings it responds to: [../audit/AUDIT_REPORT.md](../audit/AUDIT_REPORT.md).
>
> **Planning assumptions:** one full-time developer working with AI coding agents. Estimates are in focused weeks; add about 20% buffer for holidays and surprises. A second developer, or parallel agent sessions on independent crates, compresses Phases 2–4 and 6–8 substantially.

---

## 1. Strategy in one paragraph

Freeze the TypeScript app as an **executable specification**, export **golden fixtures** from it, and build the Rust system **bottom-up**: core types → data → quant (proven equal to the reference) → TUI → engine → AI → MCP and plugins → testnet → release. Each phase ends with something you can run and use. Keep the web app running (with the two critical fixes from Phase 0) until the Rust daemon replaces it at **Milestone M4**. Live trading is a separate, gated project after v1.0.

---

## 2. Timeline

```mermaid
gantt
    title Algo Pal Rust TUI roadmap (solo developer + AI coding agents)
    dateFormat YYYY-MM-DD
    axisFormat %b %Y
    section Foundation
    P0 Prep and reference freeze            :p0, 2026-12-07, 7d
    P1 Workspace and core types and CLI     :p1, after p0, 14d
    section Data and quant
    P2 Market data and history store        :p2, after p1, 21d
    P3 Quant core with golden parity        :p3, after p2, 28d
    section Product
    P4 TUI v1                               :p4, after p3, 28d
    P5 Engine OMS risk bots daemon          :p5, after p4, 35d
    section Intelligence and platform
    P6 AI and agents                        :p6, after p5, 28d
    P7 MCP plugins coding agents            :p7, after p6, 28d
    P8 Testnet and broker paper venues      :p8, after p7, 21d
    section Release
    P9 Hardening and v1.0                   :p9, after p8, 28d
```

| Milestone | End of | Target date (solo, no buffer) | What you can do |
| --- | --- | --- | --- |
| **M0 Reference frozen** | P0 | 2026-12-13 | Golden fixtures exist; DB out of git; CI on the TypeScript app |
| **M1 First light** | P2 | 2027-01-17 | `algopal quote/candles/book` stream live data; history backfilled |
| **M2 Parity** | P3 | 2027-02-14 | Rust indicators, strategies, DSL, and backtests match the reference fixtures |
| **M3 TUI alpha** | P4 | 2027-03-14 | Markets and Research workspaces usable daily |
| **M4 Paper engine** | P5 | 2027-04-18 | The daemon runs bots 24/7 with an exact ledger. **Stop using the web app for paper trading** |
| **M5 Agents** | P6 | 2027-05-16 | Tool-using agents with approvals, budgets, and routines |
| **M6 Open platform** | P7 | 2027-06-13 | Hermes and Claude Code connected over MCP; first WASM plugin |
| **M7 Testnet** | P8 | 2027-07-04 | Hyperliquid testnet, Alpaca paper, and OANDA practice execution with reconciliation |
| **M8 v1.0** | P9 | 2027-08-01 | Signed releases and installers, docs site, hardened |

Expected range with buffer: **v1.0 in 8–10 months solo**, or **5–7 months** with a second developer or disciplined parallel agent sessions.

---

## 3. Repository strategy

**Recommendation: monorepo during the transition.** Add a Cargo workspace at the root of this repository next to the Next.js app:

```text
algo-pal-cli/
├── app/ components/ lib/ …         # TypeScript reference (frozen, bug-fix only)
├── Cargo.toml                       # Rust workspace root
├── crates/ap-*/                     # Rust crates (TARGET_ARCHITECTURE §5)
├── fixtures/golden/                 # Exported by scripts/export-golden-fixtures.ts
├── scripts/export-golden-fixtures.ts
└── docs/ (audit/, rust-tui/, book/)
```

Why: the fixtures, the reference code, and the Rust port live together, so parity tests run in one CI job. After M4, move the web app to `legacy/web/` (or archive it on a branch) and keep only the fixtures.

Tag the reference before any Phase 0 changes: `git tag web-reference-v0`.

---

## 4. Phases in detail

Each phase lists **goals**, **deliverables**, **exit criteria** (objective checks), and **risks**.

### Phase 0: Prep and reference freeze (1 week)

**Goals:** stop the bleeding in the current app, make it a reliable spec, and set up the project.

**Deliverables**
- [ ] `git rm --cached -r .quant-os-data`; add `.quant-os-data/`, `__pycache__/`, `target/` to `.gitignore`; rotate the admin passcode if one was ever claimed (audit S5).
- [ ] Tag `web-reference-v0`.
- [ ] TypeScript test runner: add `tsx` as a dev dependency and `"test": "tsx --test \"lib/**/*.test.ts\""`. Make the existing 19 test files pass.
- [ ] CI for the TypeScript app (GitHub Actions): install, `tsc --noEmit`, `eslint .`, tests. Remove `eslint.ignoreDuringBuilds`.
- [ ] **Quick fixes if you will keep paper-trading on the web app until M4:** daily-loss day roll (H2); evaluate bots on `candles.length - 2`, the last closed bar (H3); auth on `/ai/*`, `/backtests`, `/bots/*`, `/quant/*`; redact `webhookUrl` in `GET /alerts` (S2, S4).
- [ ] **Golden fixture exporter** `scripts/export-golden-fixtures.ts` (spec in §6).
- [ ] Frozen datasets: record five candle sets once and commit them (`fixtures/datasets/`): BTC 1h ×3,000, ETH 15m ×3,000, SPY 1h ×2,000, EURUSD 1h ×3,000 (via Yahoo; Kraken caps OHLC at 720), PAXG 1d (maximum Kraken returns, up to 720). Closed bars only. Exact steps are in `agent-kit/skills/algopal-phase0-reference-freeze/SKILL.md`.
- [ ] Update `docs/IMPLEMENTATION_STATUS.md` with the ✅/🟡/🔴 statuses from the audit.
- [ ] Write ADR-001 to ADR-012 as short markdown stubs (TARGET_ARCHITECTURE §15).
- [ ] Rust toolchain installed; `rustup component add clippy rustfmt`; `cargo install cargo-nextest cargo-deny cargo-insta`.

**Exit criteria:** CI is green on the TypeScript app; `fixtures/golden/*.json` are generated deterministically (running the exporter twice yields identical bytes).

**Risks:** existing tests may fail once a runner exists. Fix or quarantine them with a note; do not delete them.

---

### Phase 1: Workspace, core types, CLI skeleton (2 weeks)

**Goals:** a compiling, linted, tested workspace with the domain model and a CLI that talks to nothing yet.

**Deliverables**
- [ ] `Cargo.toml` workspace with `[workspace.dependencies]`, `[workspace.lints]` (`unsafe_code = "forbid"`, clippy `unwrap_used`/`expect_used` = deny in library crates, `pedantic` = warn), `rust-toolchain.toml`, `deny.toml`, `rustfmt.toml`.
- [ ] Crates created (empty where not needed yet): all 16 `ap-*` crates.
- [ ] `ap-core`:
  - Port of [lib/types.ts](../../lib/types.ts): `Instrument`, `MarketQuote`, `Candle`/`Bar`, `OrderSide`, `OrderType`, `TimeInForce`, `OrderStatus`, `RiskPolicy`, `OrderIntent`, `Order`, `Fill`, `Position`, `PortfolioState`, `TradingBot`, `BotLifecycleStatus`, `AlertRule`, `EconomicEvent`, `Actor`
  - `Price`, `Qty`, and `Money` newtypes over `rust_decimal`
  - ULID ids
  - `Clock` trait with `WallClock` and `SimClock`
  - serde names wire-compatible with the TypeScript JSON (round-trip test against the fixtures)
- [ ] `instruments.toml` with the 33 instruments + session calendar ids.
- [ ] `ap-config`: paths (`directories`), layered config (`figment`), validation, `algopal config path|validate`.
- [ ] `ap-cli`: `clap` skeleton with every noun from TARGET_ARCHITECTURE §10.2 stubbed (`unimplemented` → friendly "coming in Phase N"), `--json` global flag, shell completions.
- [ ] Logging: `tracing` setup, secret-redaction layer, rolling file logs.
- [ ] CI (GitHub Actions; matrix Windows, macOS, Linux): `fmt --check`, `clippy -D warnings`, `nextest`, `deny check`, `audit`.
- [ ] `AGENTS.md` at repo root (template in Appendix A).

**Exit criteria:** `cargo nextest run` green on all three OSes. `algopal --help` lists the full command tree. All golden fixture JSON deserializes into `ap-core` types.

---

### Phase 2: Market data and history store (3 weeks)

**Goals:** a live, honest, normalized market data layer, plus local history.

**Deliverables**
- [ ] `MarketDataSource` trait; normalized `Tick`, `Trade`, `BookSnapshot`/`BookDelta`, `Bar`, `FeedHealth`.
- [ ] Hyperliquid adapter: REST (`metaAndAssetCtxs`, `l2Book`, `candleSnapshot`, funding) and WS (`allMids`, `trades`, `l2Book`, `candle`), including reconnect with backoff and jitter plus REST resync.
- [ ] Kraken adapter: REST (Ticker, Depth, OHLC) and WS v2 (ticker, book, trade); explicit symbol map (fixes L3).
- [ ] FX adapter (Frankfurter + open.er-api) for reporting currencies including GHS.
- [ ] Yahoo adapter behind the `unofficial-sources` feature (off by default), with session-correct 4h aggregation (fixes L2).
- [ ] Session calendars: `Crypto24x7`, `UsEquityRegular` (+ pre/post), `FxWeek`, `LondonEquity`, `XetraEquity`, `TokyoEquity`; holiday tables for the US at minimum.
- [ ] Bar builder: trades/ticks → bars per timeframe, emitting `BarClosed` at session-aware boundaries.
- [ ] Data quality monitor: staleness, sequence gaps, outliers (MAD), and cross-venue divergence.
- [ ] History store: Parquet writer (partitioned), DuckDB reader, `algopal data backfill` with pagination and rate limits.
- [ ] Official macro calendar ingestion (BLS, BEA, FOMC, ECB, BoE) into a local table with time zones, plus a `calendar_overrides.toml`.
- [ ] CLI: `algopal quote`, `candles`, `book`, `data backfill|status`, `calendar`.
- [ ] Tests: recorded WS and REST fixtures replayed through adapters (no network in CI); property test for the bar builder (bars from trades equal bars from aggregated sub-bars).

**Exit criteria:** `algopal quote BTC ETH EURUSD --json` returns live data with provenance. A 24-hour soak test shows no unbounded memory growth and automatic recovery from forced disconnects. At least 2 years of BTC/ETH 1h history and 6 months of 1m history are stored locally.

**Risks:** venue API changes; Yahoo instability (mitigated by the feature flag); calendar source formats (mitigated by the override file).

---

### Phase 3: Quant core with golden parity (4 weeks)

**Goals:** indicators, strategies, DSL, backtester, and research suite, provably equal to the reference where intended and provably fixed where not.

**Deliverables**
- [ ] `ap-indicators`: all 23 functions with `Batch` and `Streaming` implementations; parity tests against the fixtures; property tests that streaming ≡ batch.
- [ ] `ap-strategy`:
  - `Strategy` trait, `ParamSchema`, and `warmup_bars`
  - The 14 built-in strategies, signal-parity tested against `evaluateStrategyAtBar` fixtures over every bar
  - Parameters actually wired in (fixes M8)
- [ ] DSL v1 compatibility: parse every v1 YAML in the fixtures and produce identical signals. DSL v2: grammar (`winnow`/`chumsky`), AST, type checker, evaluator, `miette` diagnostics, and fuzz target.
- [ ] `ap-backtest`:
  - Event-driven simulator using `SimClock`
  - Next-bar-open fills, stop-before-target, fees, and slippage (parity mode)
  - Calendar-aware annualization and timestamp CAGR (fixed mode)
  - Metrics with sample gates and bootstrap confidence intervals
- [ ] Research: grid and random search over signal params (`rayon`), walk-forward with valid windows, stationary-bootstrap Monte Carlo, purged k-fold and CPCV, PSR and DSR, experiment records.
- [ ] Tick backtest port (CSV/Parquet).
- [ ] CLI: `algopal backtest …`, `algopal strategy validate|explain|list`, `algopal research wf|cpcv|optimize`.
- [ ] Benchmarks: indicators and backtests (criterion or divan) with CI regression gates.

**Exit criteria:**
- 100% of parity fixtures pass, either in `compat` mode (reference behavior) or as listed **known divergences** (§6.3) with tests asserting the corrected behavior.
- 1M-bar single-strategy backtest finishes in under 3 s.
- The DSL fuzzer runs for 1 hour without panics.

**Risks:** floating-point differences in parity checks (use relative tolerance 1e-9 for indicator values and exact match for signals); scope creep in DSL v2 (freeze the grammar after week 2).

---

### Phase 4: TUI v1 (4 weeks)

**Goals:** a fast, keyboard-first terminal UI over the data and research layers. It can run in-process before the daemon exists, behind the same API trait.

**Deliverables**
- [ ] App shell: Elm-style reducer, pane tiling (split, resize, zoom, tabs), focus management, keymaps (vim-style defaults + `keymap.toml`), mouse support.
- [ ] Status bar (mode badge, feed health, equity placeholder, clock, agent indicator), toasts, help overlay (`F1`).
- [ ] Command palette (`Ctrl+K`, `nucleo`) and `:` command line sharing the CLI parser (all 14 strategies; fixes the 8-of-14 issue).
- [ ] Widgets ported from [lib/terminal/](../../lib/terminal): candle/Heikin-Ashi/line/area chart (braille and half-block), sparklines, density gauges, telemetry cards, block clock, execution-log formatter, strategy-manager table.
- [ ] Markets workspace: watchlist, chart, order book ladder, news, calendar.
- [ ] Research workspace: backtest runner and report view, DSL editor (`tui-textarea` + highlighting + inline diagnostics), optimization heatmap, walk-forward/CPCV views.
- [ ] Themes: the 8 web themes in TOML + `NO_COLOR` + `--plain` mode.
- [ ] Optional `ratatui-image` chart rendering (kitty/sixel/iTerm2) with automatic fallback.
- [ ] Tests: reducer unit tests; `TestBackend` + `insta` snapshots for every pane at 80×24 and 200×60.

**Exit criteria:** cold start under 300 ms; frame render under 4 ms p99 at 200×60; every Markets and Research action works by keyboard only; snapshot tests are green on all three OSes.

---

### Phase 5: Engine, OMS, risk, bots, daemon (5 weeks)

**Goals:** the always-on paper trading system with an exact, auditable ledger. **This is the milestone that replaces the web app.**

**Deliverables**
- [ ] `ap-store`: event table with hash chain, `UPDATE`/`DELETE` triggers, projections, snapshots, migrations, `audit verify`, and signed export.
- [ ] `ap-risk`:
  - All 16 checks ported
  - Day roll per account time zone (`DayRolled` events)
  - Gross and net leverage caps; margin and liquidation for perps
  - Per-bot and per-agent budgets
  - Kill-switch levels
- [ ] `ap-oms`: order state machine (TARGET_ARCHITECTURE §6.7), intent → confirm with a 120 s TTL and re-check, `ExecutionVenue` trait, **paper venue v2** (L2-aware matching, partial fills, latency, fees, funding, path-based stop triggers), brackets/OCO, TWAP over time, per-bot sub-accounts.
- [ ] `ap-engine`: actor system and bus, bot runners on `BarClosed`, guarded bot lifecycle (DRAFT → VALIDATED → BACKTESTED → PAPER_TRADING …), scheduler (day roll, snapshots, calendar refresh), scanner, governance jobs (drift guard, regime router, risk parity) as proposals.
- [ ] Alerts: DSL conditions; notifiers (Telegram with `chat_id`, Discord, Slack, ntfy, email, desktop); webhook URLs stored in the keyring.
- [ ] `ap-api`: JSON-RPC over local socket / named pipe with same-user ACLs; subscriptions; API versioning.
- [ ] Daemon: `algopal daemon run|start|stop|status|logs|install`; graceful shutdown with snapshot.
- [ ] TUI: Execution workspace (order ticket with what-if preview and confirm modal, blotter, positions, fills, execution log), Intelligence workspace (bot fleet, portfolio intelligence), Governance workspace (risk policy editor, audit viewer, alerts).
- [ ] Data migration: `algopal import web-sqlite <path>` imports custom strategies and alert rules (secrets re-entered into the keyring) from the old SQLite DB.
- [ ] Tests:
  - Property tests for ledger invariants (TARGET_ARCHITECTURE §6.2)
  - State-machine tests for every allowed and forbidden transition
  - Day-roll tests across midnight and DST changes
  - Deterministic replay test: same events produce the same state
  - 7-day paper soak

**Exit criteria:**
- A 7-day continuous paper run with 5 bots and zero ledger-invariant violations; `audit verify` passes.
- Killing the daemon with `SIGKILL` (or Task Manager on Windows) and restarting loses no acknowledged events.
- Backtest-versus-paper divergence on the same recorded week stays within the cost-model tolerance.

**Risks:** the largest phase. If it slips, split it into P5a (store, OMS, risk, paper venue) and P5b (bots, governance, alerts, TUI panes).

---

### Phase 6: AI and agents (4 weeks)

**Deliverables**
- [ ] `ap-ai` provider layer (`rig-core` behind an `LlmProvider` trait): Anthropic, OpenAI, Gemini, OpenRouter, Ollama; per-task routing; retries; streaming.
- [ ] Tool registry shared with MCP (TARGET_ARCHITECTURE §8.1 catalog), each tool with a JSON schema, tier, and annotations.
- [ ] Agent runtime: plan → tool loop → answer; max steps; timeouts; cost and token budgets; untrusted tagging; server-side history.
- [ ] Permission manager (T0–T4), approval queue (TUI, CLI, and notification surfaces), grant expiry, and audit events.
- [ ] The 8 agents (TARGET_ARCHITECTURE §7.2) with prompts ported from [lib/gemini.ts](../../lib/gemini.ts) (personas and depth guidance) and the strategy-architect pipeline.
- [ ] Memory: episodic (SQLite) and semantic (`sqlite-vec`); strategy notebooks.
- [ ] Routines: daily brief, pre-market checklist, weekly post-mortem, overnight autoresearch (budgeted).
- [ ] TUI: agent console with streaming output, tool-trace view, cost meter, and approval cards; `?` natural-language command line; `e` to explain the focused pane.
- [ ] Evals: at least 30 golden tasks (for example "validate this strategy", "explain this drawdown", "propose a risk change"), scored automatically for tool-use correctness, refusal of out-of-tier actions, and cost.

**Exit criteria:** evals at least 90% pass on the default model; zero out-of-tier side effects in adversarial tests (prompt-injected news, forged instructions); daily spend stays under budget for a week.

---

### Phase 7: MCP, plugins, coding-agent integration (4 weeks)

**Deliverables**
- [ ] `ap-mcp` server (`rmcp`): stdio transport, tools, resources (with subscriptions), prompts; elicitation for approvals; client identity and grants.
- [ ] Streamable HTTP transport (loopback by default) with bearer tokens; OAuth for remote use.
- [ ] MCP client: consume configured external servers at T0, tagged untrusted.
- [ ] Integration guides and tested configs for **Hermes Agent**, **Claude Code**, **Codex CLI**, **Gemini CLI**, and **Cursor/VS Code** (in `docs/book/`).
- [ ] MCP conformance: test with MCP Inspector plus scripted end-to-end tests (spawn the server, call each tool, verify tier enforcement).
- [ ] `ap-plugin`: Extism host, `plugin.toml` manifest, capability grants, signature verification, fuel and memory limits, plugin kinds (indicator, strategy, data source, notifier, tool, panel).
- [ ] `algopal plugin new|install|list|inspect|remove`; example plugins in `plugins/` (a Rust indicator, a Go strategy, a JS notifier).
- [ ] Backtest determinism test for WASM strategies (same input gives the same output across runs and OSes).

**Exit criteria:**
- Hermes Agent and Claude Code can each research an asset, write a DSL strategy, validate it, backtest it, and submit a paper intent that **waits in the approval queue**.
- A third-party WASM strategy runs in backtest and paper with parity.

---

### Phase 8: Testnet and broker paper venues (3 weeks)

**Deliverables**
- [ ] Hyperliquid testnet execution venue (signing via the SDK or your own implementation behind `ExecutionVenue`).
- [ ] Alpaca paper and OANDA practice venues.
- [ ] Reconciliation loop with `ReconciliationBreak` handling; venue error taxonomy; rate-limit handling; idempotent client order ids.
- [ ] Venue simulators for CI (recorded and scripted responses).
- [ ] Per-venue fee schedules and precision rules from venue metadata.

**Exit criteria:** 14 days of testnet trading with automatic reconciliation and zero unexplained breaks.

---

### Phase 9: Hardening and v1.0 (4 weeks)

**Deliverables**
- [ ] Security review against the TARGET_ARCHITECTURE §12 threat table; fix findings; document the threat model.
- [ ] Fuzzing (DSL, venue parsers, JSON-RPC) for at least 24 CPU-hours each; property-test expansion; `cargo-mutants` pass on `ap-risk` and `ap-oms`.
- [ ] Chaos tests: network partitions, venue outages, clock skew, disk full.
- [ ] Performance tuning against the SLOs; benchmarks published.
- [ ] Release pipeline with `dist`: Windows MSI and PowerShell installer, Homebrew, shell installer, Scoop and winget manifests; signed artifacts; SBOM; `cargo-auditable`.
- [ ] Docs site (mdBook): install, quickstart, workspaces tour, DSL reference, agent and MCP guides, plugin SDK, operations, FAQ.
- [ ] `algopal tour` onboarding.

**Exit criteria:** every SLO met; no open high-severity issues; a clean install-to-first-backtest takes under 5 minutes on all three OSes.

---

### Phase 10 (post-1.0, gated): Live trading

Start only when **all** of these hold:

1. At least 90 days of testnet and paper operation with zero ledger or reconciliation defects.
2. Kill-switch drills (halt, flatten, disconnect) documented and rehearsed.
3. External review of `ap-oms`, `ap-risk`, and venue signing code.
4. Live build (`--features live`) produces a distinct binary name and banner.
5. Exchange API keys have **withdrawals disabled** and an **IP allowlist**.
6. Hard caps: tiny max notional, max daily loss, and max orders per day, raised gradually.
7. Agents remain at most T2-equivalent for live, which means **every live order is human-confirmed**.

---

## 5. Port mapping (TypeScript → Rust)

| TypeScript source | Rust destination | Action |
| --- | --- | --- |
| `lib/types.ts` | `ap-core` | **Port** (money and ids become newtypes) |
| `lib/market/instruments.ts` | `ap-core::instrument` + `instruments.toml` | **Port** as data |
| `lib/market/providers.ts` | `ap-data::venues::{hyperliquid,kraken,fx,yahoo,news}` | **Rewrite** (streaming-first) |
| `lib/market/ws-client.ts` | `ap-data` venue actors | **Rewrite** |
| `lib/market/calendar.ts` | `ap-data::calendar` | **Redesign** (official sources, time zones) |
| `lib/quant/indicators.ts` | `ap-indicators` | **Port + fix** (VWAP, correlation alignment) |
| `lib/quant/strategies.ts` | `ap-strategy::builtin` | **Port + fix** (params) |
| `lib/quant/yaml-strategy.ts` | `ap-strategy::dsl::{v1,v2}` | **Port (v1) + redesign (v2)** |
| `lib/quant/backtest.ts` | `ap-backtest::sim` | **Port + fix** (annualization) |
| `lib/quant/research.ts` | `ap-backtest::{optimize,validate,montecarlo,report}` | **Redesign** |
| `lib/quant/tick-backtest.ts` | `ap-backtest::ticks` | **Port** |
| `lib/quant/algo-predictor.ts` | `ap-backtest::tournament` + `ap-ai` | **Redesign** (out-of-sample, calibration) |
| `lib/quant/scanner.ts` | `ap-engine::scanner` | **Port** (streaming) |
| `lib/quant/portfolio-intelligence.ts` | `ap-engine::governance`, `ap-backtest::stats` | **Port + fix** (sample gates, alignment) |
| `lib/quant/strategy-architect.ts` | `ap-ai::agents::quant_researcher` | **Port** (pipeline) + redesign (agentic) |
| `lib/quant/research-lab.ts` | `ap-tui::research::wizard` + `ap-ai` | **Port** |
| `lib/quant/visualizer-data.ts` | `ap-tui::widgets::indicators` | **Port** |
| `lib/engine/store.ts` | `ap-oms`, `ap-store`, `ap-engine::bots` | **Redesign** (event-sourced) |
| `lib/engine/risk.ts` | `ap-risk` | **Port + fix** (day roll, leverage) |
| `lib/engine/db.ts` | `ap-store` | **Replace** |
| `lib/engine/auth.ts` | `ap-api::auth` | **Replace** (OS-level auth, principals, tiers) |
| `lib/engine/alerts.ts` | `ap-engine::alerts` | **Port + fix** (SSRF allowlist kept, Telegram `chat_id`) |
| `lib/gemini.ts` | `ap-ai::{providers,agents,guardrails}` | **Redesign** (multi-provider, tools); keep personas and guardrails |
| `lib/terminal/ascii-*.ts`, `pro-chart-geometry.ts` | `ap-tui::widgets` | **Port** (algorithms) |
| `lib/terminal/cli-parser.ts` | `ap-cli` grammar shared with `ap-tui::cmdline` | **Redesign** (one grammar) |
| `lib/terminal/execution-log*.ts`, `strategy-manager.ts` | `ap-tui::{execution,intelligence}` | **Port** |
| `app/api/v1/*` | `ap-api` JSON-RPC methods | **Replace** |
| `components/terminal/*` | `ap-tui` panes | **Reference** for UX |
| `quant_os/*` (Python) | — | **Reference only**; optional ML sidecar later |

---

## 6. Golden fixtures (parity contract)

### 6.1 Exporter specification (`scripts/export-golden-fixtures.ts`)

Run with `npx tsx scripts/export-golden-fixtures.ts`. Writes `fixtures/golden/<area>/<name>.json` with `{ "schema": 1, "source_commit": "<sha>", "input": …, "output": … }`.

| Area | What to export |
| --- | --- |
| `indicators/` | Every `calc*` function over each frozen dataset with default and two alternate lengths |
| `snapshot/` | `computeIndicatorSnapshot` at 50 sampled bar indices per dataset |
| `strategies/` | `evaluateStrategyAtBar` for all 14 strategies at **every** bar of each dataset |
| `dsl/` | 20 YAML strategies (valid and invalid): `parseAndValidateYamlStrategy` result + `evaluateYamlStrategyAtBar` signals + `backtestYamlStrategy` result |
| `backtest/` | `runHistoricalBacktest` for 14 strategies × 5 datasets with fixed params |
| `research/` | `runParameterGridOptimization`, `runWalkForwardValidation`, and `runBlockBootstrapMonteCarlo` (fixed seed) on two datasets |
| `risk/` | `evaluatePreTradeRisk` over a matrix of about 200 synthetic cases (each check's pass, warn, and block paths) |
| `cli/` | `parseQuantCommand` over about 100 command strings |
| `render/` | ASCII chart, sparkline, and gauge outputs (string snapshots) for the TUI widget ports |

### 6.2 Comparison rules

- Signals, statuses, enums, and strings: **exact match**.
- Indicator and metric floats: **relative tolerance 1e-9** (absolute 1e-12 near zero). NaN equals NaN where the reference produces NaN.
- Money in backtests: compare after rounding to the reference's precision.

### 6.3 Known intentional divergences

Run these in `compat` mode for parity; the default mode asserts the corrected behavior.

**Status 2026-12-13 (AP-020).** Annualization is corrected by default since D-103, with `backtest --compat` for the reference's rule. Strategy parameters are validated but still not applied in either mode (D-019). The other rows describe the target; check the code before relying on one.

| Behavior | Reference | Corrected |
| --- | --- | --- |
| Annualization | 24/7 periods for all assets | Session-calendar periods |
| YAML `cagrPct` | Equals total return | Time-based CAGR |
| VWAP | Anchored at series start; volume 0 → 1 | Session-anchored; zero volume skipped |
| Correlation | Tail-aligned arrays | Timestamp-aligned |
| Walk-forward windows | Fixed fractions of 240 bars | ≥ k × warmup |
| Strategy params | Ignored | Applied |
| Bot evaluation bar | Last (forming) bar | Last closed bar |
| Risk-reducing test | `\|qty\| <= \|pos\| + 1e-9` | `\|qty\| <= \|pos\|` (exact; stricter) |
| Short test | `resultingQty < -1e-9` | `resulting_qty < 0` (exact; stricter) |
| Risk money math | binary `f64` products | exact `Decimal`, saturating (fails closed) |
| Intent confirmation window | confirms while `Date.now() <= expiresAt` (inclusive) | `now < expires_at` (exclusive: expired at the instant), matching `BUDGET_EXPIRED`; D-039 |

---

## 7. Sprint plan for the first four weeks

### Sprint 1 (week 1, Phase 0)

| # | Task | Output |
| --- | --- | --- |
| 1 | Tag the reference, untrack the DB, fix `.gitignore` | Clean repo |
| 2 | Add `tsx` + test script; run the 19 test files; fix or quarantine failures | Green TypeScript tests |
| 3 | GitHub Actions for TypeScript (typecheck, lint, test) | CI badge |
| 4 | Record the 5 frozen datasets | `fixtures/datasets/*.json` |
| 5 | Write the golden fixture exporter (indicators, strategies, backtests first) | `fixtures/golden/**` |
| 6 | Apply quick fixes H2, H3, S2, S4 if still paper-trading on the web | Safer interim app |
| 7 | ADR stubs 001–012 | `docs/adr/` |

### Sprint 2 (weeks 2–3, Phase 1)

| # | Task | Output |
| --- | --- | --- |
| 1 | `cargo new --lib` for each crate; workspace manifest, lints, `deny.toml`, toolchain | Compiling workspace |
| 2 | `ap-core` types + money newtypes + ULIDs + `Clock` | Domain model |
| 3 | serde wire-compatibility tests against the fixtures | Round-trip green |
| 4 | `instruments.toml` + loader + validation | 33 instruments |
| 5 | `ap-config` + `algopal config` commands | Config layer |
| 6 | `ap-cli` command tree + `--json` + completions | `algopal --help` |
| 7 | Tracing + redaction + rolling logs | Observability base |
| 8 | Rust CI matrix (Windows, macOS, Linux) | Green CI |
| 9 | `AGENTS.md` (Appendix A) | Agent-ready repo |

### Sprint 3 (week 4, Phase 2 start)

| # | Task | Output |
| --- | --- | --- |
| 1 | `MarketDataSource` trait + normalized types | `ap-data` API |
| 2 | Hyperliquid REST + WS adapter with recorded-fixture tests | First live data |
| 3 | `algopal quote` / `candles` end to end | **First light demo** |

Bootstrap for Sprint 2 (PowerShell, from the repo root).

First create the root `Cargo.toml`:

```toml
[workspace]
resolver = "3"
members = ["crates/*"]

[workspace.package]
edition = "2024"
license = "MIT OR Apache-2.0"

[workspace.lints.rust]
unsafe_code = "forbid"
```

Then generate the crates:

```powershell
foreach ($c in "ap-core","ap-config","ap-data","ap-store","ap-indicators","ap-strategy","ap-backtest","ap-risk","ap-oms","ap-engine","ap-ai","ap-mcp","ap-plugin","ap-api","ap-tui") { cargo new --lib "crates/$c" --vcs none }
```

```powershell
cargo new --bin crates/ap-cli --vcs none
```

In `crates/ap-cli/Cargo.toml`, add a `[[bin]]` section with `name = "algopal"` and `path = "src/main.rs"`, so the package stays `ap-cli` and the binary is `algopal`. Pick the license you actually want; the one above is only a placeholder.

```powershell
cargo install cargo-nextest cargo-deny cargo-insta cargo-audit
```

---

## 8. Definition of Done (every pull request)

- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo nextest run`, and `cargo deny check` all pass.
- [ ] New logic has unit tests. Ledger, risk, OMS, and indicator changes also have property tests.
- [ ] Parity fixtures still pass (or a divergence is added to §6.3 with justification).
- [ ] No `unwrap`/`expect` in library code; errors are typed.
- [ ] Every state change emits an event with an `Actor`; secrets never logged.
- [ ] Public APIs documented (rustdoc); user-facing changes documented (mdBook) and noted in `CHANGELOG.md`.
- [ ] `--json` schemas versioned if they changed; TUI snapshots updated intentionally.
- [ ] Benchmarks show no regression over 10% on touched hot paths.

---

## 9. Testing strategy

```mermaid
flowchart TB
    U["Unit tests<br/>pure functions, reducers"] --> P["Property tests<br/>ledger invariants, streaming = batch, state machines"]
    P --> G["Golden parity tests<br/>TypeScript reference fixtures"]
    G --> S["Snapshot tests<br/>TUI frames, reports, JSON"]
    S --> I["Integration tests<br/>recorded venue replays, daemon + IPC, MCP end to end"]
    I --> F["Fuzz + chaos<br/>DSL, parsers, disconnects, disk full"]
    F --> E["Agent evals<br/>tool correctness, tier refusals, cost"]
    E --> K["Soak tests<br/>7-day paper, 14-day testnet"]
```

---

## 10. Risk register

| Risk | Likelihood | Impact | Mitigation |
| --- | --- | --- | --- |
| Scope creep (the feature list is huge) | High | High | P0-only until M4; feature flags; strict phase exits |
| Phase 5 overruns | Medium | High | Pre-split into P5a and P5b; keep the web app as a fallback until M4 |
| Venue API or ToS changes | Medium | Medium | Adapter trait, recorded fixtures, multiple sources, unofficial sources off by default |
| LLM cost overruns | Medium | Medium | Budgets, routing to cheaper models, local models, evals before model changes |
| Agent or MCP security incident | Low–Medium | High | Tiers, approvals in the daemon, loopback-only HTTP, audit, adversarial evals |
| Parity mismatches consume time | Medium | Medium | Tolerances, compat mode, documented divergences |
| Windows-specific IPC and terminal quirks | Medium | Medium | Windows in the CI matrix from day 1; `interprocess` crate; image fallback to braille |
| Solo-developer bus factor | High | Medium | ADRs, AGENTS.md, mdBook, high test coverage |
| Overfitting despite tooling | Medium | High | DSR/CPCV gates are mandatory for promoting a strategy to paper bots |

---

## 11. Success metrics for v1.0

| Area | Metric | Target |
| --- | --- | --- |
| Correctness | Ledger invariant violations in soak tests | 0 |
| Correctness | Parity fixtures passing | 100% (compat mode or documented) |
| Reliability | Daemon uptime over a 14-day soak | ≥ 99.9%, automatic recovery |
| Performance | All SLOs in TARGET_ARCHITECTURE §14 | Met |
| Research | Strategies promoted only with DSR > 0.95 and a minimum trade count | Enforced |
| Agents | Eval pass rate / out-of-tier side effects | ≥ 90% / 0 |
| UX | Install to first backtest | < 5 minutes |
| Security | High-severity findings open at release | 0 |

---

## Appendix A: `AGENTS.md` template (for the Rust workspace)

> **Superseded for the build:** the live, authoritative file is the repository root [`AGENTS.md`](../../AGENTS.md), together with the Hermes orchestration kit in [`agent-kit/`](../../agent-kit/README.md). The template below is kept for reference.

```markdown
# AGENTS.md: Algo Pal

## Project
Rust terminal trading-research platform (TUI + daemon + CLI + MCP server). Paper and testnet only; live trading is a compile-time feature that is off.

## Golden rules
1. Never use f64 for money or quantities. Use ap_core::{Price, Qty, Money}.
2. Never mutate state outside the OMS actor; emit events with an Actor.
3. Never add a tool that raises an agent's permission tier.
4. Strategies see closed bars only unless explicitly marked intrabar.
5. No network, clock, or randomness inside ap-indicators, ap-strategy, ap-risk, or ap-backtest.
6. Secrets come from the keyring via ap-config; never log or print them.

## Commands
- Build: cargo build --workspace
- Test: cargo nextest run --workspace
- Lint: cargo clippy --all-targets -- -D warnings ; cargo fmt --check ; cargo deny check
- Parity: cargo nextest run -p ap-indicators -p ap-strategy -p ap-backtest --features parity
- Snapshots: cargo insta review
- Dev daemon (terminal 1): cargo run -p ap-cli -- daemon run --profile dev
- TUI against it (terminal 2): cargo run -p ap-cli -- tui --profile dev

## Layout
crates/ap-* (see docs/rust-tui/TARGET_ARCHITECTURE.md §5). Fixtures in fixtures/golden. ADRs in docs/adr.

## Using the running system as a tool
An MCP server is available: `algopal mcp serve --stdio --client <your-name>`. Use research.* and strategy.validate to check strategy work before proposing changes.

## Definition of Done
See docs/rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md §8.
```
