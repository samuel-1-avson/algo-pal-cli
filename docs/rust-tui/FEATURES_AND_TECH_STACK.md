# Algo Pal (Rust TUI): Features and Technology Recommendations

> **A plan, not a status.** What is built, what is next and how the runs went is on the dated live board: [PLAN_V2_STATUS.md](PLAN_V2_STATUS.md). What the program can do today is in [COMMANDS.md](../COMMANDS.md).

> Companion to [TARGET_ARCHITECTURE.md](TARGET_ARCHITECTURE.md) and [ROADMAP_AND_IMPLEMENTATION_PLAN.md](ROADMAP_AND_IMPLEMENTATION_PLAN.md).
>
> **Priority legend**
> - **P0:** required for v1.0 (parity and correctness)
> - **P1:** high value, v1.x
> - **P2:** later
> - **P3:** experimental
>
> **Phase** refers to the roadmap phases.

---

## 1. Feature parity matrix

Every feature of the web reference, where it goes, and what changes.

| Web feature | Source | Rust home | Phase | Priority | Change in the port |
| --- | --- | --- | --- | --- | --- |
| 33-instrument registry | `lib/market/instruments.ts` | `ap-core::instrument` + `instruments.toml` | 1 | P0 | Data-driven; session calendar per instrument |
| Quotes, candles, L2 from Hyperliquid / Kraken / Yahoo / FX | `lib/market/providers.ts` | `ap-data::venues::*` | 2 | P0 | Streaming-first, explicit symbol maps, Yahoo behind `unofficial-sources` feature |
| Browser WebSockets | `lib/market/ws-client.ts` | `ap-data` venue actors | 2 | P0 | Moves into the daemon; the engine sees every tick |
| Provenance and data quality | providers | `ap-data::quality` | 2 | P0 | Adds gap, outlier, and cross-venue divergence checks |
| News + keyword sentiment | providers | `ap-data::news` | 6 | P1 | Plus LLM-classified sentiment with untrusted tagging |
| Macro calendar + blackout | `lib/market/calendar.ts` | `ap-data::calendar` + `ap-risk` | 2 / 5 | P0 | Official schedules, time-zone/DST correct, freshness indicator |
| Reporting FX (USD/EUR/GBP/GHS) | providers | `ap-core::fx` | 2 | P0 | Kept |
| 23 indicator functions | `lib/quant/indicators.ts` | `ap-indicators` | 3 | P0 | Streaming ≡ batch; session VWAP; aligned correlation |
| 14 strategies | `lib/quant/strategies.ts` | `ap-strategy::builtin` | 3 | P0 | Typed params actually used; long/short capable |
| YAML DSL (39 predicates) | `lib/quant/yaml-strategy.ts` | `ap-strategy::dsl` | 3 | P0 | v1 compatibility + v2 AST (expressions, params, crosses, multi-timeframe) |
| Backtester | `lib/quant/backtest.ts` | `ap-backtest` | 3 | P0 | Shares the engine path; calendar-aware annualization; long history |
| Grid optimization | `lib/quant/research.ts` | `ap-backtest::optimize` | 3 | P0 | Optimizes signal params; rayon; heatmaps |
| Walk-forward | `research.ts` | `ap-backtest::validate` | 3 | P0 | Window sizing ≥ k × warmup; anchored and rolling |
| Monte Carlo | `research.ts` | `ap-backtest::montecarlo` | 3 | P0 | Stationary bootstrap and trade reshuffle |
| HTML backtest report | `research.ts` | `ap-backtest::report` | 4 | P1 | Markdown/HTML/JSON export plus TUI report view |
| Tick CSV backtest | `lib/quant/tick-backtest.ts` | `ap-backtest::ticks` | 3 | P1 | Parquet/CSV; same limits made configurable |
| Tournament + 6-factor prediction | `lib/quant/algo-predictor.ts` | `ap-backtest::tournament` + `ap-ai` | 6 | P1 | Out-of-sample ranking; calibrated or relabeled confidence |
| Live scanner | `lib/quant/scanner.ts` | `ap-engine::scanner` | 5 | P1 | Streaming, multi-timeframe |
| Portfolio intelligence (drift, regime router, risk parity, MAE/MFE) | `lib/quant/portfolio-intelligence.ts` | `ap-engine::governance` + `ap-backtest::stats` | 5 | P0 | Sample-size gates; time-aligned series |
| Strategy architect (AI) | `lib/quant/strategy-architect.ts`, `lib/gemini.ts` | `ap-ai::agents::quant_researcher` | 6 | P0 | Tool-using agent, CPCV/DSR-validated |
| Research lab wizard | `lib/quant/research-lab.ts` | `ap-tui::research` + `ap-ai` | 6 | P1 | Kept as a guided flow |
| AI copilot (5 personas × 3 depths) | `lib/gemini.ts` | `ap-ai::agents` | 6 | P0 | Multi-provider, tools, memory, traces |
| Paper OMS, 6 order types, 4 TIF | `lib/engine/store.ts` | `ap-oms` | 5 | P0 | Event-sourced; partial fills; TWAP over time; per-bot books |
| Intent → confirm (120 s) | `store.ts` | `ap-oms::intent` | 5 | P0 | Kept and extended with an approval state for agents |
| Risk engine (16 checks) + kill switch | `lib/engine/risk.ts` | `ap-risk` | 5 | P0 | Day roll, real leverage cap, kill-switch levels |
| Bots + lifecycle | `store.ts`, `engine/route.ts` | `ap-engine::bots` | 5 | P0 | Daemon-driven, closed bars, guarded lifecycle |
| Fleet deploy, allocations, regime routing, drift guard | `engine/route.ts` | `ap-engine::governance` | 5 | P1 | Proposals with optional auto-apply policy |
| Alerts + webhooks (Discord/Slack/Telegram) | `lib/engine/alerts.ts` | `ap-engine::alerts` | 5 | P0 | Telegram `chat_id` fixed; DSL conditions; desktop notifications |
| RBAC (VIEWER/TRADER/ADMIN) | `lib/engine/auth.ts` | `ap-api::auth` | 5 | P0 | Principals (operator, agent, MCP client, plugin) with tiers; OS-level socket auth |
| Audit log | `store.ts`, `db.ts` | `ap-store::audit` | 5 | P0 | Hash-chained, never deleted, verifiable |
| ASCII charts, telemetry, clock, sparklines | `lib/terminal/*` | `ap-tui::widgets` | 4 | P0 | Direct port of the algorithms to ratatui widgets |
| CLI command bar | `lib/terminal/cli-parser.ts` | `ap-cli` + `ap-tui::cmdline` | 1 / 4 | P0 | One grammar for the TUI `:` line and the shell CLI; all 14 strategies |
| Execution log stream | `lib/terminal/execution-log*.ts` | `ap-tui::execution` | 4 | P0 | Fed from events |
| 8 themes, CRT mode | components | `ap-tui::theme` | 4 | P0 | TOML themes; CRT becomes an optional scanline/glow style where the terminal supports it |
| Command palette | `CommandPalette.tsx` | `ap-tui::palette` | 4 | P0 | Fuzzy (`nucleo`) |
| 5 workspaces | `WorkspaceNavRail.tsx` | `ap-tui::workspaces` | 4 | P0 | Tiling layouts + presets |
| System telemetry | `app/api/v1/telemetry` | `ap-engine::health` | 5 | P1 | Plus bus lag, feed health, DB latency, LLM spend |
| Python CLI / TUI / worker | `quant_os/` | Superseded | — | — | ML training may live on as an optional Python sidecar exporting ONNX |

---

## 2. New features

### 2.1 Trading core

| Feature | Priority | Notes |
| --- | --- | --- |
| Always-on daemon with scheduler | P0 | Fixes audit H1 |
| Closed-bar signal semantics | P0 | Fixes audit H3 |
| Trading-day roll per account time zone | P0 | Fixes audit H2 |
| Event-sourced ledger with hash-chained audit | P0 | Fixes audit M4 and M5 |
| Signed positions, shorting, margin, and liquidation simulation for perps | P0 | Fixes the latent short hole (audit M6) |
| Per-bot sub-accounts and capital reservation | P0 | Fixes audit M3 |
| L2-aware paper matching, partial fills, latency model, fees by venue tier | P0 | Realistic paper results |
| Funding-rate accrual (perps) and borrow cost (shorts) | P0 | Hyperliquid funding is material |
| Order types: OCO, trailing stop, iceberg, TWAP and VWAP executed over time, GTD | P1 | Execution-algorithm actor |
| Position sizing: fixed-fractional, ATR-risk, volatility targeting, capped Kelly | P1 | Selectable in the DSL |
| Kill-switch levels (halt / flatten / disconnect) | P0 | Plus a keyboard shortcut |
| Multi-account profiles (`--profile research\|paper\|testnet`) | P1 | Separate stores per profile |
| Reconciliation with venues | P0 (testnet) | Halts the bot on mismatch |

### 2.2 Market data and integrations

| Source | Asset classes | Cost / access | Priority | Notes |
| --- | --- | --- | --- | --- |
| Hyperliquid (REST + WS) | Crypto perps, funding, OI | Free; testnet for execution | P0 | Primary crypto venue (existing) |
| Kraken (REST + WS v2), Kraken Futures | Crypto spot, FX-like pairs, PAXG | Free public data | P0 | Existing |
| Frankfurter (ECB) / open.er-api | FX reference rates | Free | P0 | Existing |
| Binance, Bybit, OKX, Coinbase (public WS) | Crypto spot and perps | Free public data; regional restrictions apply | P1 | Cross-venue prices, funding comparison. Consider `barter-data` for normalized streams |
| Alpaca | US equities and ETFs, crypto; paper trading | Free paper account; IEX feed free, SIP paid | P1 | Replaces Yahoo for equities; paper execution |
| OANDA v20 | FX, CFDs; practice accounts | Free practice account | P1 | FX execution and streaming |
| Databento / Polygon.io / Tiingo | Equities, futures, options history and live | Paid tiers | P2 | Research-grade history when needed |
| FRED | Macro series (rates, CPI, unemployment) | Free API key | P1 | Macro factors and agent context |
| Official release schedules (BLS, BEA, Fed FOMC, ECB, BoE) | Macro calendar | Free (published schedules) | P0 | Replaces rule-based dates; manual override file |
| Yahoo Finance (unofficial) | Equities, indices, FX, futures | Free, unofficial, may break or violate ToS | P2 | Optional feature, off by default |
| RSS (Fed, BBC, more) + external news MCP servers | News | Free / varies | P1 | Untrusted content; LLM summarization |

**Notifiers:** Telegram (with `chat_id`), Discord, Slack, ntfy, Pushover, email (SMTP), desktop notifications, terminal bell (P0/P1).

### 2.3 Research and quant rigor

| Feature | Priority | Why |
| --- | --- | --- |
| Local historical store (Parquet + DuckDB) with backfill and recording | P0 | Years of data instead of 240 bars (audit H4) |
| Session-calendar annualization, CAGR from timestamps | P0 | Correct statistics (audit M10) |
| Minimum-sample gates and bootstrap confidence intervals on all metrics | P0 | Stops small-sample noise from looking like edge |
| Purged k-fold, Combinatorial Purged CV with embargo | P0 | Overfitting-resistant validation |
| Probabilistic and Deflated Sharpe Ratio (counting all trials) | P0 | Corrects for multiple testing |
| Parameter-stability heatmaps and plateau detection | P1 | Prefer robust regions over the single best point |
| Regime-sliced performance | P1 | Ties into the regime router |
| Portfolio-level backtests (multi-asset, multi-strategy, with allocation) | P1 | Matches how bots actually run |
| Cost models: maker/taker, spread from L2, square-root impact, funding | P0 | Realistic net results |
| Experiment tracking (config + data + code hash + seed) | P0 | Reproducibility |
| Forecast logging and calibration (Brier score, reliability) | P1 | Makes "confidence" honest (audit M9) |
| Stress testing and scenario engine (historical shocks, custom shocks, correlation breaks) | P1 | Risk Officer agent uses it |
| Hierarchical Risk Parity and correlation clustering | P2 | Upgrade from naive risk parity |
| ML signals: ONNX models via `ort`; training in an optional Python sidecar | P2 | Keeps the core in Rust |
| Execution quality analytics (slippage vs. arrival, implementation shortfall) | P1 | Per venue, per bot |

### 2.4 Agentic AI

| Feature | Priority | Notes |
| --- | --- | --- |
| Multi-provider LLM layer (Anthropic, OpenAI, Gemini, OpenRouter, Ollama) with per-task routing | P0 | Cheap models for classification, strong models for reasoning |
| Tool-using agents (8 roles, see the architecture doc §7.2) | P0 | Same tool catalog as MCP |
| Permission tiers T0–T4, budgets, approval queue | P0 | Live never autonomous |
| Agent console with tool-trace view, token and cost meter | P0 | Transparency |
| Routines: daily brief, pre-market checklist, weekly post-mortem, overnight research | P1 | Scheduler-driven |
| Memory: episodic + semantic (local vector index) | P1 | Scoped to the operator's data |
| Evals harness (golden tasks, regression on prompt or model change, cost tracking) | P1 | Required before changing models |
| "Explain this pane" (press `e` on any pane) | P1 | Grounded on the pane's data |
| Natural-language command line (`?`), translated to commands with a preview | P0 | Never executes without showing the command |
| Autoresearch loop: hypothesis → DSL → CPCV/DSR → reject or keep → leaderboard, under budget | P1 | The flagship agentic feature |
| Multi-agent "war room" (bull, bear, and risk debate with a moderator) | P2 | Decision support only |
| Approvals from phone (Telegram buttons or ntfy actions) with signed, expiring tokens | P2 | Paper and testnet only |
| Voice push-to-talk (local whisper) | P3 | Optional |

### 2.5 MCP, plugins, and coding agents

| Feature | Priority | Notes |
| --- | --- | --- |
| MCP server over stdio: tools, resources, prompts | P0 | Hermes, Claude Code, Codex, Gemini CLI, Cursor |
| MCP over Streamable HTTP with tokens or OAuth, loopback by default | P1 | Remote agents through a tunnel |
| MCP client (consume external servers at T0, untrusted) | P1 | News, GitHub, notes |
| Per-client grants, expiry, rate limits, audit | P0 | Governance pane |
| WASM plugins (Extism): indicator, strategy, data source, notifier, tool, panel | P1 | Signed manifests, capabilities |
| `algopal plugin new` scaffolding (Rust, Go, JS, Python PDKs) | P1 | Coding agents can author plugins |
| Plugin registry (Git index) | P2 | Search, install, update |
| `AGENTS.md` and machine-readable `--json` CLI | P0 | So any coding agent can drive and develop the system |
| Delegation to Hermes over MCP (Hermes as MCP server) | P2 | Supervisor delegates coding tasks |
| Embedded external agents in the TUI via ACP | P3 | Evaluate when Phase 7 is complete |

### 2.6 TUI experience

| Feature | Priority |
| --- | --- |
| Tiling panes, tabs, zoom, saved layout presets | P0 |
| Command palette (fuzzy) and `:` command line sharing the CLI grammar | P0 |
| Vim-style and configurable keymaps; full mouse support | P0 |
| Candles, Heikin-Ashi, line, and area charts with braille or half-block rendering; kitty/sixel/iTerm2 images when supported | P0 / P1 |
| Multi-chart layout with synchronized crosshair and timeframe | P1 |
| L2 ladder, depth heatmap over time (truecolor), time-and-sales tape | P1 |
| DOM ladder click-to-trade (paper) with keyboard bracket presets | P1 |
| What-if risk preview before an order (exposure, margin, drawdown budget) | P0 |
| Time-travel replay: scrub recorded sessions; rerun bots on them | P1 |
| Shadow mode: run a candidate strategy beside a running bot and compare | P1 |
| DSL editor with syntax highlighting, inline validation (`miette` diagnostics), and autocomplete | P0 |
| Journal with tags and chart snapshots (SVG export) | P1 |
| Desktop notifications and toasts | P0 |
| Remote attach (daemon on a VPS, TUI over an SSH tunnel) | P1 |
| Session recording to asciinema `.cast`; pane export to SVG/PNG | P2 |
| Guided onboarding (`algopal tour`) and paper "challenge" mode | P2 |
| Accessible `--plain` mode, `NO_COLOR`, high-contrast theme | P0 |

---

## 3. Technology stack

Choices reflect the state of the Rust ecosystem as of December 2026. Pin exact versions in `[workspace.dependencies]` and verify each one when you add it (`cargo add`, then `cargo deny check`).

### 3.1 Runtime, networking, serialization

| Need | Choice | Alternatives | Notes |
| --- | --- | --- | --- |
| Async runtime | `tokio` (multi-thread) | — | Industry standard |
| HTTP client | `reqwest` (rustls) | `hyper` directly | Connection pooling, timeouts |
| WebSockets | `tokio-tungstenite` (rustls) | `fastwebsockets` | Swap in `fastwebsockets` only if profiling demands it |
| Rate limiting / retry | `governor` / `backon` | `tower` middleware | Per-venue limits |
| JSON | `serde`, `serde_json` | `simd-json` for hot paths | |
| TOML | `toml` | — | Config, themes, layouts, manifests |
| YAML | `serde_norway` or `saphyr`-based | — | **Avoid the deprecated `serde_yaml`**; check maintenance status of YAML crates before choosing |
| DSL expression parser | `winnow` or `chumsky` | `pest` | Good error recovery for the editor |
| Diagnostics | `miette` | `ariadne` | Pretty DSL errors with spans |
| Errors | `thiserror` (libraries), `anyhow` or `color-eyre` (binaries) | — | |

### 3.2 Domain, data, storage

| Need | Choice | Alternatives | Notes |
| --- | --- | --- | --- |
| Money | `rust_decimal` (+ `rust_decimal_macros`) | `fixed` | Never `f64` for money |
| Time and time zones | `jiff` | `chrono` + `chrono-tz` | DST-correct calendars |
| IDs | `ulid` | `uuid` v7 | Sortable |
| Event store | `rusqlite` (bundled, WAL) | `sqlx` (SQLite) | One writer thread; migrations via `refinery` or embedded SQL |
| Market history | `parquet` / `arrow` + `duckdb` | `polars` | DuckDB for ad-hoc SQL over Parquet |
| Dataframes (research) | `polars` (optional) | — | Vectorized screening, feature engineering |
| Hashing / signatures | `blake3` / `ed25519-dalek` (or `minisign`) | — | Audit chain; plugin and release signing |
| Statistics | `statrs` | `ndarray` + custom | Normal CDF and friends for PSR/DSR |
| Parallelism | `rayon` | — | Sweeps, CPCV folds |
| Vector index (memory) | `sqlite-vec` | `lancedb` | Local only |
| ML inference | `ort` (ONNX Runtime) | `candle` | Models trained elsewhere |

### 3.3 Trading-domain references and SDKs

| Project | Use it for | Caution |
| --- | --- | --- |
| `hyperliquid_rust_sdk` | Signing and API shapes for Hyperliquid testnet execution | Check how actively it is maintained; wrap it behind your own `Venue` trait |
| `barter` ecosystem (`barter-data`, `barter-execution`, `barter-instrument`) | Normalized multi-exchange streams; event-driven engine reference | Adopt pieces only if they fit the event-sourced design |
| `nautilus_trader` (Rust core) | Design reference for OMS, cache, venue simulation, and the backtest/live parity model | Large; take the ideas, not the dependency |
| `hftbacktest` | Queue-position and latency modeling ideas for the L2 paper matcher | HFT-oriented |

### 3.4 TUI and CLI

| Need | Choice | Notes |
| --- | --- | --- |
| TUI framework | `ratatui` 0.30 + `crossterm` | Modular crates in 0.30; `TestBackend` for tests |
| Text editing | `tui-textarea` | DSL editor, prompts |
| Fuzzy matching | `nucleo` | Palette, symbol search |
| Syntax highlighting | `syntect` or `tree-sitter-highlight` | YAML/DSL |
| Images in the terminal | `ratatui-image` | kitty, sixel, iTerm2 with fallback |
| Extra widgets | `tui-tree-widget`, `tui-logger`, `throbber-widgets-tui` | |
| Clipboard / notifications | `arboard` / `notify-rust` | |
| CLI | `clap` 4 (derive) + `clap_complete` | Completions for PowerShell, bash, zsh, fish |
| CLI output | `comfy-table` or `tabled`, `indicatif`, `anstream`/`owo-colors` | `--json` for machines |

### 3.5 Interfaces, AI, MCP, plugins

| Need | Choice | Notes |
| --- | --- | --- |
| Local IPC | `interprocess` (Unix sockets and Windows named pipes) + a thin JSON-RPC 2.0 layer | Same-user access only |
| Optional HTTP / WS API | `axum` + `tower-http` | Off by default |
| MCP server and client | `rmcp` (official Rust SDK) | stdio + Streamable HTTP, auth features, elicitation |
| LLM providers and agents | `rig-core` | Multi-provider, tools, embeddings; wrap behind an `ap-ai` trait so you can swap it |
| OpenAI-compatible fallback | `async-openai` | Works with OpenRouter, Ollama, vLLM |
| Plugins | `extism` (host) + `extism-pdk` (guest) | Alternative: `wasmtime` component model with WIT, more power and more work |
| Scheduler | `tokio-cron-scheduler` | Or a small in-house timer wheel |
| Email | `lettre` | Notifier |
| Service install | `service-manager` | systemd, launchd, Windows service |

### 3.6 Configuration, security, observability

| Need | Choice |
| --- | --- |
| Layered config | `figment` + `directories` |
| Secrets | `keyring`, `secrecy`, `zeroize` |
| Logging and tracing | `tracing`, `tracing-subscriber`, `tracing-appender` |
| Metrics | `metrics` + `metrics-exporter-prometheus` (optional) |
| Distributed tracing (optional) | `opentelemetry` + `tracing-opentelemetry` |

### 3.7 Quality, release, docs

| Need | Choice |
| --- | --- |
| Test runner | `cargo-nextest` |
| Snapshot tests (TUI frames, reports, JSON) | `insta` |
| Property tests (ledger invariants, streaming ≡ batch) | `proptest` |
| Fuzzing (DSL parser, venue message parsers) | `cargo-fuzz` |
| HTTP mocking / recorded WS replays | `wiremock` + recorded fixture files |
| Benchmarks | `criterion` or `divan` |
| Coverage / mutation | `cargo-llvm-cov` / `cargo-mutants` |
| Supply chain | `cargo-deny`, `cargo-audit`, `cargo-auditable`, `cargo-cyclonedx` |
| Releases and installers | `dist` (cargo-dist): shell/PowerShell installers, MSI, Homebrew; Scoop and winget manifests via CI |
| Docs | mdBook (user and developer guide), rustdoc |

---

## 4. Anti-recommendations

| Avoid | Reason |
| --- | --- |
| `f64` for money or quantities | Rounding drift in the ledger |
| Unbounded channels | Memory blowups during bursts |
| Embedding Python in the core engine | Deployment pain, GIL, nondeterminism. Use ONNX or a sidecar |
| Letting LLMs generate executable code that runs in-process | Use the DSL (AST) or sandboxed WASM only |
| Fuzzy symbol matching | Wrong instrument risk |
| Treating Yahoo Finance as a core dependency | Unofficial, unstable, ToS risk |
| Running the MCP HTTP transport on `0.0.0.0` | Exposes trading controls to the network |
| Auto-approving agent actions in client UIs as authorization | Approval must happen in the daemon's queue |
| Deleting or rewriting events | Breaks audit and reproducibility |
| A big-bang port | Port in phases with golden-fixture parity tests |

---

## 5. Sources consulted (December 2026)

- [Ratatui v0.30 highlights](https://ratatui.rs/highlights/v030/)
- [rmcp (official Rust MCP SDK) on docs.rs](https://docs.rs/crate/rmcp/3.12.0)
- [Hermes Agent: MCP features](https://hermes-agent.nousresearch.com/docs/user-guide/features/mcp)
- [hyperliquid_rust_sdk on docs.rs](https://docs.rs/crate/hyperliquid_rust_sdk/latest)
- [rig-core on docs.rs](https://docs.rs/crate/rig-core/0.47.1)
- [Extism on docs.rs](https://docs.rs/crate/extism)
- [barter on docs.rs](https://docs.rs/crate/barter/latest)
- [nautilus_trader on PyPI](https://pypi.org/project/nautilus_trader)
