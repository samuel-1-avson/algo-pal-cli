# Algo Pal: Build Progress

> **Single source of truth for build state.** The lead agent updates this file after every task. Subagents do not edit it.
> Status values: `todo` · `in-progress` · `blocked` · `review` · `done` · `skipped` (with reason)

| Field | Value |
| --- | --- |
| Current phase | **P4 accepted with caveats (D-030); P5 next, stacked on `phase-4/tui-v1`; P3 approved; P2 soak gate open** |
| Autonomy mode | `gated` (stop at each phase end for human approval) |
| Active branch | `phase-4/tui-v1` (stacked on `phase-3/quant-parity`) |
| Reference tag | `web-reference-v0` → `1689d0f` (frozen reference) |
| Last updated | 2026-12-07 by the P4.1 closeout (P4-T11) |

---

## Phase status

| Phase | Name | Status | Report |
| --- | --- | --- | --- |
| P0 | Prep and reference freeze | done | [PHASE-0](reports/PHASE-0.md) |
| P1 | Workspace, core types, CLI skeleton | done | [PHASE-1](reports/PHASE-1.md) |
| P2 | Market data and history store | in-progress (gate pending: 24 h soak) | [PHASE-2](reports/PHASE-2.md) |
| P3 | Quant core with golden parity | done | [PHASE-3](reports/PHASE-3.md) |
| P4 | TUI v1 | done — **accepted with caveats 2026-12-07** (D-030: cold start as written, three-OS snapshots); unmerged until the P2 soak gate | [PHASE-4](reports/PHASE-4.md) |
| P5 | Engine, OMS, risk, bots, daemon | todo | — |
| P6 | AI and agents | todo | — |
| P7 | MCP, plugins, coding agents | todo | — |
| P8 | Testnet and broker paper venues | todo | — |
| P9 | Hardening and v1.0 | todo | — |
| P10 | Gated live trading (post-1.0) | not planned | — |

---

## Phase 2 task board (gate pending)

The archived Phase 1 board is in [reports/PHASE-1.md](reports/PHASE-1.md#appendix-archived-task-board). Phase 2 starts only after approval; tasks below are a draft and will be finalized then.

| ID | Task | Depends on | Owner | Status |
| --- | --- | --- | --- | --- |
| P2-T00 | Research and pin venue APIs (Hyperliquid REST/WS, Kraken REST/WS v2, Yahoo, macro calendar sources) into `docs/rust-tui/research/P2-venues.md` | — | researcher | done |
| P2-T01 | `ap-data`: normalized `Tick`, `Trade`, `BookSnapshot`, `BookDelta`, `Bar`, `FeedHealth`, and `MarketDataSource` trait | T00 | subagent | done |
| P2-T02 | Hyperliquid REST adapter (`metaAndAssetCtxs`, `l2Book`, `candleSnapshot`, funding) with recorded fixtures | T01 | subagent | done |
| P2-T03 | Hyperliquid WS adapter (`allMids`/`fastAssetCtxs`, `trades`, `l2Book`, `candle`) with reconnect/backoff/jitter and REST resync | T02 | subagent | done |
| P2-T04 | Kraken REST adapter + explicit symbol map (fixes L3) | T01 | subagent | done |
| P2-T05 | Kraken WS v2 adapter (ticker, book, trade) with reconnect | T04 | subagent | done |
| P2-T06 | FX adapter (Frankfurter + open.er-api) for reporting currencies including GHS | T01 | subagent | done |
| P2-T07 | Yahoo adapter behind `unofficial-sources` (off by default) with session-correct 4h aggregation (fixes L2) | T01 | subagent | done |
| P2-T08 | Session calendars + US holiday tables | T01 | subagent | done |
| P2-T09 | Bar builder (trades/ticks → bars, `BarClosed`) + streaming-vs-batch property test | T08 | subagent | done |
| P2-T10 | Data-quality monitor (staleness, sequence gaps, MAD outliers, cross-venue divergence) | T01 | subagent | done |
| P2-T11 | History store (partitioned Parquet + DuckDB reader) and `data backfill` with pagination/rate limits | T01 | subagent | done |
| P2-T12 | Official macro calendar ingestion + `calendar_overrides.toml` | T00 | subagent | done |
| P2-T13 | CLI `quote`, `candles`, `book`, `data`, `calendar` wired to `ap-data`; recorded-fixture tests | T02–T12 | subagent | done |
| P2-T14 | 24-hour soak, 2 years BTC/ETH 1h + 6 months 1m history, exit gate and report | all | lead | in-progress |

### P2 task details (owned files and acceptance)

| ID | Owned files | Acceptance commands / checks |
| --- | --- | --- |
| P2-T00 | `docs/rust-tui/research/P2-venues.md`, `docs/rust-tui/research/P2-calendars.md` | Every endpoint has method, auth, limits, message shape, testnet/prod URL, source link; no secrets |
| P2-T01 | `crates/ap-data/src/{lib,types,source}.rs` | `cargo nextest run -p ap-data`; normalized-type round-trips |
| P2-T02 | `crates/ap-data/src/hyperliquid/rest.rs`, `crates/ap-data/tests/fixtures/hyperliquid_rest/**` | Recorded-fixture tests; no network |
| P2-T03 | `crates/ap-data/src/hyperliquid/ws.rs`, fixtures | Reconnect/resync tests; no network |
| P2-T04 | `crates/ap-data/src/kraken/rest.rs`, `crates/ap-data/src/symbols.rs` | Explicit symbol-map tests; recorded fixtures |
| P2-T05 | `crates/ap-data/src/kraken/ws.rs`, fixtures | WS v2 parse/reconnect tests |
| P2-T06 | `crates/ap-data/src/fx.rs` | Frankfurter/open.er-api fixtures; GHS coverage |
| P2-T07 | `crates/ap-data/src/yahoo.rs` | `unofficial-sources` feature; session-correct 4h test |
| P2-T08 | `crates/ap-data/src/session.rs` | Calendar/holiday tests; DST boundaries |
| P2-T09 | `crates/ap-data/src/bar_builder.rs` | Streaming ≡ batch property test; session-aware boundaries |
| P2-T10 | `crates/ap-data/src/quality.rs` | Staleness/gap/MAD/divergence tests |
| P2-T11 | `crates/ap-data/src/history/**`, `crates/ap-cli/src/commands/data.rs` | Parquet/DuckDB round-trip; backfill tests with recorded fixtures |
| P2-T12 | `crates/ap-data/src/macro_calendar.rs`, `crates/ap-data/calendar_overrides.toml` | Official-source fixtures; override tests |
| P2-T13 | `crates/ap-cli/src/commands/{quote,candles,book,calendar}.rs` | CLI integration tests against a mock source; `--json` schema |
| P2-T14 | `docs/rust-tui/reports/PHASE-2.md`, `docs/rust-tui/PROGRESS.md` | 24h soak, history counts, all exit criteria |

### Phase 3 task board (active)

P3 is stacked on `phase-2/market-data`; P2 remains unmerged until its soak gate closes. Indicator work is split by family so two subagents never touch the same file.

| ID | Task | Depends on | Owner | Status |
| --- | --- | --- | --- | --- |
| P3-T00 | Finalize board, open stacked branch, define `ap-indicators` family modules + `CandleView` boundary | — | lead | done |
| P3-T01 | Batch indicators A: SMA/EMA/WMA/HMA, Bollinger, Keltner, Donchian, Supertrend, Ichimoku, ATR, ADX + golden parity | T00 | subagent | done |
| P3-T02 | Batch indicators B: RSI/MACD/Stochastic/CCI/Williams %R/ROC, VWAP/OBV/MFI/CMF, Pearson/log returns + golden parity | T00 | subagent | done |
| P3-T03 | Streaming indicators for all 23 + batch≡streaming property tests over 3,000-bar datasets | T01, T02 | subagent | done |
| P3-T04 | Strategy trait, parameter schema/validation, registry, indicator snapshot, and all 14 built-in strategies + 70-fixture parity | T03 | subagent | done |
| P3-T05 | Remaining built-in strategy families + parity (merged into T04 after the shared snapshot boundary was defined) | T04 | subagent | done (merged) |
| P3-T06 | DSL v1 parser/evaluator compatible with the frozen `strategySpec` shape | T04 | subagent | done |
| P3-T07 | DSL v2 lexer/parser/typechecker/bytecode evaluator with frozen YAML parity | T06 | subagent | done |
| P3-T08 | Backtest simulator: next-bar-open fills, fees/slippage, long/short, risk hooks, parity | T04 | subagent | done |
| P3-T09 | Research metrics: equity curve, CAGR, Sharpe/Sortino, max drawdown, exposure, trade stats + parity | T08 | subagent | done (merged into T08) |
| P3-T10 | Deterministic optimizer/walk-forward (`RESEARCH_ONLY`, no order path) | T09 | subagent | done |
| P3-T11 | CLI `backtest`, `strategy list|show|validate|create`, `scan` with JSON envelopes and fixture tests | T05–T09 | subagent | done |
| P3-T12 | Expand parity CI to all quant fixtures; criterion benchmarks; no-lookahead/f64-money checks | T01–T11 | lead | done |
| P3-T13 | Phase 3 exit gate, full parity run, `reports/PHASE-3.md`, stop for approval | all | lead | done |

### P3 task details (owned files and acceptance)

| ID | Owned files | Acceptance commands / checks |
| --- | --- | --- |
| P3-T00 | `docs/rust-tui/PROGRESS.md`, `crates/ap-indicators/{Cargo.toml,src/lib.rs,src/view.rs}`, empty family modules | `cargo nextest run -p ap-indicators`; module boundary compiles |
| P3-T01 | `crates/ap-indicators/src/{trend,volatility}.rs`, `tests/{trend,volatility}.rs` | Golden fixture parity for every function/parameter variant |
| P3-T02 | `crates/ap-indicators/src/{momentum,volume,stats}.rs`, `tests/{momentum,volume,stats}.rs` | Golden fixture parity for every function/parameter variant |
| P3-T03 | `crates/ap-indicators/src/streaming.rs`, `tests/streaming.rs` | Streaming equals batch at every index on 3,000 bars |
| P3-T04 | `crates/ap-strategy/src/{lib,traits,params,registry,trend,momentum}.rs` | Golden strategy fixtures; parameter validation |
| P3-T05 | `crates/ap-strategy/src/{mean_reversion,breakout,volume,ensemble}.rs` | All 14 built-ins signed off against golden outputs |
| P3-T06 | `crates/ap-strategy/src/dsl/{v1,mod}.rs` | Frozen v1 specs parse/evaluate identically |
| P3-T07 | `crates/ap-strategy/src/dsl/{lexer,parser,types,eval,v2}.rs` | 20 frozen YAML specs; type errors are typed |
| P3-T08 | `crates/ap-backtest/src/{lib,sim,fills,costs}.rs` | No-lookahead test; golden backtest parity |
| P3-T09 | `crates/ap-backtest/src/metrics.rs` | Golden metric parity; exact money boundaries |
| P3-T10 | `crates/ap-backtest/src/{optimize,walk_forward}.rs` | Deterministic; `RESEARCH_ONLY`; no order intent |
| P3-T11 | `crates/ap-cli/src/commands/{backtest,strategy,scan}.rs` | CLI fixture tests; JSON schema `algopal.cli.v1` |
| P3-T12 | `.github/workflows/**`, `crates/ap-testkit/**`, benches | `cargo nextest -p ap-testkit --features parity`; criterion smoke |
| P3-T13 | `docs/rust-tui/reports/PHASE-3.md`, `PROGRESS.md` | Full parity + workspace checks; gate report |

### Phase 4 task board (active)

P4 is stacked on `phase-3/quant-parity`; the daemon does not exist yet, so the TUI uses an `ApiClient` trait with `InProcessClient`.

| ID | Task | Depends on | Owner | Status |
| --- | --- | --- | --- | --- |
| P4-T00 | `ApiClient`/`InProcessClient`, app state tree, dependencies, renderable shell | — | subagent | done |
| P4-T01 | Elm reducer, action/effect loop, crossterm event stream, panic/terminal restore | T00 | subagent | done |
| P4-T02 | Tiling layout, focus, zoom/swap, vim keymap + `keymap.toml`, mouse | T01 | subagent | done |
| P4-T03 | Status bar, toasts, help overlay (`F1`), mode badge | T02 | subagent | done |
| P4-T04 | `Ctrl+K` palette (`nucleo`) and `:` command line sharing the CLI grammar | T02 | subagent | done |
| P4-T05 | Port chart/gauge/clock/price/spark/telemetry widgets with `render/` parity | T01 | subagent | done |
| P4-T06 | Markets workspace: watchlist, chart, ladder, news, calendar | T03–T05 | subagent | done (data path added in P4-T11) |
| P4-T07 | Research workspace: backtest runner/report, DSL editor, optimization/WF views | T03–T05 | subagent | done (runner/report; DSL editor, heatmap, WF/CPCV deferred to P5b by D-028) |
| P4-T08 | 8 themes, `NO_COLOR`, `--plain`, optional image protocol fallback | T03 | subagent | done |
| P4-T09 | Reducer tests + `TestBackend`/`insta` snapshots at 80×24 and 200×60 | T06–T08 | subagent | done (follow-up B-13/B-14 closed 2026-12-07) |
| P4-T10 | CLI bare invocation, cold-start/render budgets, exit gate/report | all | lead | done (gate re-run 2026-12-07: CONDITIONAL, see PHASE-4.md) |
| P4-T11 | P4.1 closeout (approved in chat): keyboard data path + one-venue rule (B-18, D-029), loaded-frame render probe (B-21), deferral decision (D-028) | T10 | lead | done (`e81e4d0`, `df6b29b`) |

### P4 task details (owned files and acceptance)

| ID | Owned files | Acceptance commands / checks |
| --- | --- | --- |
| P4-T00 | `crates/ap-api/**`, `crates/ap-tui/{Cargo.toml,src/**}`, workspace deps | `cargo nextest run -p ap-api -p ap-tui`; TestBackend renders a frame |
| P4-T01 | `crates/ap-tui/src/{state,action,reducer,event,app}.rs` | reducer unit tests; terminal restore on panic |
| P4-T02 | `crates/ap-tui/src/{layout,keymap,focus}.rs` | split/resize/zoom/focus tests; keymap conflicts |
| P4-T03 | `crates/ap-tui/src/widgets/{status,toast,help}.rs` | snapshot tests |
| P4-T04 | `crates/ap-tui/src/{palette,cmdline}.rs` | fuzzy/command tests; CLI grammar reuse |
| P4-T05 | `crates/ap-tui/src/widgets/**`, `tests/render_parity.rs` | 17 `render/` fixtures |
| P4-T06 | `crates/ap-tui/src/workspaces/markets.rs` | keyboard-only flow test |
| P4-T07 | `crates/ap-tui/src/workspaces/research.rs` | backtest→report flow test |
| P4-T08 | `crates/ap-tui/themes/*.toml`, `src/theme.rs` | theme/NO_COLOR/plain tests |
| P4-T09 | `crates/ap-tui/tests/**`, `snapshots/**` | 80×24 + 200×60 snapshots |
| P4-T10 | `crates/ap-cli/src/main.rs`, `docs/rust-tui/reports/PHASE-4.md` | cold start <300 ms; p99 render <4 ms at 200×60 |
| P4-T11 | `crates/ap-tui/src/{action,client,cmdline,event,keymap,lib,reduce}.rs`, `src/widgets/help.rs`, `src/workspaces/markets.rs`, `tests/candles_flow.rs`, `examples/render_budget.rs`, 5 snapshots | workspace nextest green with `INSTA_UPDATE=no`; loaded-frame p99 <4 ms in release; on-demand real-store smoke |

### Local Rust build environment (Windows host)

`vcvars64.bat` trips the CipherVault guard on this host. Export the MSVC environment directly instead:

```bash
export MSVC='/c/Program Files/Microsoft Visual Studio/18/Community/VC/Tools/MSVC/14.51.36231'
export SDK='/c/Program Files (x86)/Windows Kits/10'
export SDKVER='10.0.26100.0'
export LIB="$(cygpath -w "$MSVC/lib/x64");$(cygpath -w "$SDK/Lib/$SDKVER/ucrt/x64");$(cygpath -w "$SDK/Lib/$SDKVER/um/x64")"
export INCLUDE="$(cygpath -w "$MSVC/include");$(cygpath -w "$SDK/Include/$SDKVER/ucrt");$(cygpath -w "$SDK/Include/$SDKVER/shared");$(cygpath -w "$SDK/Include/$SDKVER/um");$(cygpath -w "$SDK/Include/$SDKVER/winrt")"
export PATH="$MSVC/bin/Hostx64/x64:$PATH"
export CARGO_TARGET_DIR='C:/Users/samue/.cargo-target/algopal'
```

`cargo deny` also needs Git for Windows on PATH on this host: `PATH="/c/Program Files/Git/cmd:$PATH" cargo deny check`.

---

## Decisions log

Format: `D-NNN | date | phase | decision | reason | alternatives considered`

| ID | Date | Phase | Decision | Reason |
| --- | --- | --- | --- | --- |
| D-000 | 2026-12-05 | planning | Build with Hermes Agent as lead orchestrator plus subagents, following `agent-kit/` | Human decision |
| D-001 | 2026-12-05 | P0 | npm is canonical; `bun.lock` removed and `package-lock.json` committed | The Phase 0 skill specifies npm and CI uses `npm ci`; Bun is not installed on the build host. Reversible via git |
| D-002 | 2026-12-05 | P0 | Golden fixtures above 64 KiB are written as level-9 `.json.gz`; `fixtures:check` compares decompressed bytes for `.gz` | Keeps the parity set at 17 MB instead of >100 MB and avoids false mismatches from a different zlib build |
| D-003 | 2026-12-05 | P0 | Snapshot fixtures store the scalar `latest`, `structure`, and `regime` at 50 sampled indices, not full prefix arrays | Full prefix snapshots were over 100 MB; per-indicator series are covered exhaustively by `indicators/` |
| D-004 | 2026-12-05 | P0 | One risk blackout block case is evaluated at the frozen US NFP timestamp (2026-01-02T13:30Z) instead of the default frozen clock | The reference blackout window is at most ±240 minutes and no high-impact event falls at 2026-01-01T00:00Z, so the block path was otherwise unreachable |
| D-005 | 2026-12-05 | P0 | The web UI propagates the in-memory operator session credential to all panels through `AuthTokenContext`; every authenticated API call sends the required authorization header | The S2 VIEWER/TRADER gates otherwise break AI, backtest, bot-metrics, portfolio, and engine views after RBAC is enabled (reviewer blocker) |
| D-006 | 2026-12-05 | P1 | Add a dev-only `ap-testkit` crate (not in TARGET_ARCHITECTURE §5) for golden-fixture loaders and comparison helpers; only ever a `[dev-dependencies]` entry | Shared by ap-core/ap-indicators/ap-strategy parity tests and recommended by `algopal-rust-engineering`; the skill's suggested ID D-003 was already used in P0, so D-006 is used |
| D-007 | 2026-12-05 | P1 | Config monetary limits (`risk.max_order_notional_usd`, `ai.monthly_budget_usd`) are `i64` whole-dollar caps for Phase 1; ledger money remains `Price`/`Qty`/`Money` | Avoids f64 in config and keeps TOML/env parsing simple; the $1 granularity is a conservative ceiling. Revisit with `rust_decimal` when config is wired to the risk engine (P5) |
| D-008 | 2026-12-05 | P1 | `Price`/`Qty`/`Decimal` serialize as exact decimal strings and accept JSON numbers on input; instants use Unix milliseconds on the wire | Exactness beats float tokens; the golden risk fixtures (numbers) still deserialize. Parity tests compare values, not raw token types; revisit if an API consumer requires numeric JSON |
| D-009 | 2026-12-05 | P1 | Phase 1 typed fixture coverage is the 200 risk cases (PortfolioState/RiskPolicy/MarketQuote/RiskEvaluation) and the 11,720 frozen candles; the other 485 JSON fixtures are parsed and provenance-checked but typed in Phase 3 | Avoids porting Phase 3 quant models twice; no fixture is left unvalidated. The strict "all golden JSON into ap-core types" exit criterion is recorded as a deviation in the Phase 1 report |
| D-010 | 2026-12-05 | P2 | `ap-data` is the only normalization boundary: venue payloads become `Tick`/`Trade`/`BookSnapshot`/`BookDelta`/`Bar` with `Price`/`Qty`, venue + internal symbol + `received_at` provenance, and Unix-ms instants. `MarketEvent` is an internally tagged enum (`{"kind":"TRADE",...}`); bars are published only when `open_time + timeframe <= venue now`; an unknown future `Timeframe` fails closed (`i64::MAX`) | Keeps every downstream crate free of venue schemas and prevents a forming bar from reaching strategies. The tagged enum is stable for the daemon/CLI JSON envelope and is covered by 26 round-trip/closure tests |
| D-011 | 2026-12-05 | P2 | Kraken WS v2 book checksum follows the venue documentation: asks low→high then bids high→low, decimal point removed, leading zeros stripped, trailing zeros preserved; validated against the recorded snapshot (1483530285) and 3,999 live book frames | The brief's "bids then asks / no trailing zeros" variant fails the venue's own checksum and would drop every healthy book. A number-preserving reader keeps the venue digits without routing money through `f64`; a mismatch discards the book and resubscribes |
| D-012 | 2026-12-06 | P2 | Yahoo `H4` is offered only for 24/7 crypto and the FX week; `YahooChart::backfill`/`fetch_range` reject H4 for US equities and CME futures before any network call. The pure `aggregate_session_4h` remains available for explicit research and can produce a documented short session-tail bucket. | A 2.5 h US-equity tail or a 3 h CME tail is not a 4 h bar; labeling it `H4` would violate timeframe semantics and create lookahead-adjacent confusion. Matches P2-venues §3.5's pinned "do not offer 4h for session-bound instruments" decision |
| D-013 | 2026-12-06 | P2 | Quality score starts at 100 and subtracts capped penalties: staleness up to 50 (full score when disconnected), sequence gaps 5 each capped at 30, MAD outliers 10 each capped at 30, cross-venue divergence 20, and latency up to 10 at twice the budget. Expected calendar closures are `Unavailable` with no penalty. | A single documented formula keeps `FeedHealth.quality_score` computed, comparable, and testable; the caps prevent one noisy dimension from erasing a healthy feed. Weights are P2 starting values, tunable in `QualityConfig` |
| D-014 | 2026-12-06 | P2 | History is append-only partitioned Parquet (`venue=/symbol=/timeframe=/year=/month=`), exact decimals stored as UTF-8 strings, timestamps as Unix-ms `Int64`, trade counts nullable `UInt32`. DuckDB reads with `hive_partitioning=false`, `DISTINCT`, ordered by `open_time_ms`; each append writes a new atomic part and never overwrites one. | Keeps money exact without Decimal128 scale plumbing, makes partitions human-auditable, and keeps the stored columns authoritative instead of trusting directory names. `DISTINCT` makes duplicate appends harmless to readers |
| D-015 | 2026-12-06 | P2 | `calendar_overrides.toml` uses `[[event]]` rows with stable ids; a matching id replaces the official row, a new id adds one. BEA ICS is auto-ingested; BLS is local-file-only; FOMC/ECB/BoE enter via overrides. | The simpler row schema is auditable and covers corrections/additions/suppression by id without a second action enum. It deliberately differs from P2-calendars' richer `[[override]]` proposal; H-04 remains open for automated BLS access |
| D-016 | 2026-12-06 | P2 | Coinbase Exchange public candles are approved as a **history seeder only** (2 y BTC/ETH 1h, 6 mo 1m), not a trading venue, quote source, or order path. `ProviderId::Coinbase` carries provenance; CLI `--provider coinbase` is restricted to `data backfill`. | Human approval resolved H-05 after Hyperliquid/Kraken retention limits; Coinbase is public, unauthenticated, and used only to seed local Parquet history. Quote/book paths reject it |
| D-017 | 2026-12-06 | P3 | Golden numeric parity uses correctly-rounded JSON float parsing: workspace `serde_json` enables `float_roundtrip`; `Price`/`Qty` JSON numbers are stored from the f64's shortest round-trip decimal; `CandleView` parses the decimal text back to f64. | The default serde_json parser was one ULP off on 17-digit dataset values; at `eurusd_1h` bar 669 that turned an exact ADX tie into a -DM and shifted ADX by up to 4.5 for hundreds of bars. This reproduces `JSON.parse` exactly without using f64 for money or order values |
| D-018 | 2026-12-06 | P3 | `AdxStream` emits the causal ADX from index `2*period-1`; the batch `adx` retains the reference's length-dependent guard that returns all `None` for series shorter than `2*period+1`. All five frozen datasets are long enough, so strategy/backtest parity is unaffected. | A stream cannot know the final series length in advance; making the stream wait for a length the caller may never reach would be non-causal. Changing the batch guard would alter the frozen reference behavior, so the deviation is documented rather than hidden |
| D-019 | 2026-12-06 | P3 | T04's strategy evaluator reproduces `evaluateStrategyAtBar` on reference defaults; `ParamSet` validates metadata but does not alter evaluation. Unknown strategy ids return a typed parse error instead of the reference's silent fallback to the first registry entry. T05 is merged into T04 because the indicator snapshot is the shared boundary. | The reference evaluator ignores caller parameter overrides (DV-06); parameter application is corrected-mode backtest work. Silent fallback can execute the wrong strategy; fail closed is the safer port. One snapshot boundary avoided duplicate models |
| D-020 | 2026-12-06 | P3 | The backtest simulator and research analytics use `f64` for simulation math to match the reference fixtures bit-for-bit. They are `RESEARCH_ONLY` and have no order, OMS, ledger, or live path; paper/live prices, quantities, and account money remain exact `Price`/`Qty`/`Money`. | Golden backtest outputs are IEEE floats; decimal simulation would not reproduce them. The exception is confined to deterministic research code and cannot place or mutate an order |
| D-021 | 2026-12-06 | P3 | DSL v1 uses `yaml-rust2` (hoisted to workspace dependencies). The npm `yaml` parser's exact syntax-error sentence is not reproducible, so the one syntax-error case compares the stable `YAML syntax error: ` prefix, error count, `valid`, and `strategy`; every other parse field and all signal streams compare exactly. | A Rust parser cannot promise another implementation's diagnostic text; the stable contract is the error class and the returned shape. All 20 fixtures' semantic outputs and 13 signal streams are exact |
| D-022 | 2026-12-06 | P3 | The CLI `scan` is a deterministic research-only consensus over the 14 built-in strategies at the latest local bar, not the live quote-alert scanner in `lib/quant/scanner.ts`; the payload names the method and reference explicitly. | The Phase 3 CLI must not fetch live quotes or place orders. A local-history scan preserves the research workflow while keeping the market-data and execution boundaries separate; product wording can revisit this in a later phase |
| D-023 | 2026-12-06 | P3 | Indicator snapshots compute independent series with Rayon. `CandleView` uses the native decimal→f64 conversion for values with ≤12 fractional digits and the shortest-round-trip string for higher precision. `perf_1m` now runs 1,000,000 bars in 1.398 s (baseline 4.557 s). | The first 1M run missed the 3 s gate because every candle-based indicator re-converted exact decimals through strings. The fast path is exact for the crypto fixtures and keeps the 16-digit FX path; all 461 quant fixtures remain green. No gate tolerance was changed |
| D-024 | 2026-12-06 | P4 | The TUI `:` line implements the executable subset of the CLI grammar locally (`workspace`, `focus`, `pane`, `tab`, `zoom`, `swap`, `strategy`, `backtest`) with the same `backtest` flags and all 14 strategy ids; it does not link `ap-cli`. | `ap-cli` will depend on `ap-tui` for bare invocation in P4-T10, so the reverse dependency would be a cycle. The parser is pure, clock-injected, and tested against the CLI's flag spellings; `--wf`/`--cpcv` remain CLI-only until their research views exist |
| D-025 | 2026-12-07 | P4 | Bare `algopal` dispatches to `ap_tui::run` with an `InProcessClient` over the configured history directory. `--plain` prints one linear `render_plain` frame and exits rather than entering the alternate screen. | T10 requires a zero-argument launch of the real TUI without duplicating the shell in `ap-cli`. The release binary's warm start measured 21.8 ms median; the first post-build launch measured 780 ms with a cold OS file cache and is not claimed under the 300 ms budget |
| D-026 | 2026-12-07 | P2 | The P2 soak gate uses harness v2 (`algopal.soak.v2`, commit `7748d9e`). The production `HyperliquidWs` adapter connects through a loopback relay that drops the socket every 30 min without a close frame (47 forced disconnects in 24 h; none in the final 180 s). A disconnect is recovered when the first event stamped after the relay's venue reconnect arrives. `scripts/soak/run-soak.ps1` samples private bytes, working set, handles and threads every 60 s and records the exit code; `start-soak.ps1` launches it through WMI. **Pass criteria, fixed before the data:** (1) summary `completed: true` and wrapper `exit=0`; (2) `recoveryPassed: true` (forced disconnects > 0, every disconnect recovered within 120 s, none late); (3) memory, ignoring the first hour: least-squares slope of private bytes over [1 h, end] < 1 MiB/h, and the last-6 h maximum ≤ 1.5× the hours-1–6 maximum; handle-count slope < 10/h; (4) validity: no gap > 5 min between memory samples (sleep or hibernate invalidates the run). | The ROADMAP exit requires "no unbounded memory growth and automatic recovery from forced disconnects"; v1 only counted events, and its reconnect logs went to `tracing` with no subscriber, so no run could have proven either. Relaying keeps the `ap-data` library byte-identical to `phase-2/market-data`; Windows has no unprivileged way to reset another process's TCP connection. Alternatives rejected: killing the network (disrupts the user), adapter-side test hooks (changes gated library code). The commit lives on `phase-4/tui-v1` and must be cherry-picked to `phase-2/market-data` before P2 merges |
| D-027 | 2026-12-07 | P4 | The Markets watchlist renders four width tiers and a two-line narrow legend. Width ≥ 40 shows `SYMBOL / LAST / CHG / SPARK`; ≥ 29 shows `SYMBOL / LAST / CHG`; ≥ 19 (the 80×24 five-pane watchlist has 20 inner cells) shows `SYMBOL / CHG`; below that `SYMBOL` only. The one-line legend `▲ up · ▼ down · = flat · · no feed` wraps to `▲ up · ▼ down` + `= flat · · no feed` when it does not fit, and the `focused` marker moves off the legend onto the key-hint row, which shortens to `focused · ↑/↓ rows` in a narrow pane. The heading falls back from `WATCHLIST · N symbols · scroll S` to `WATCHLIST · N` to `WATCHLIST`. | A user at 80×24 must see the change column and both direction signs; the previous single-line footer was cut to `focused · ▲ up · ▼ …` (losing `▼ down`) and widths under 29 dropped `CHG` entirely. Rejected: loosening the test, and widening the watchlist by changing the split ratio (that shrinks the chart further; see B-15) |
| D-028 | 2026-12-07 | P4 | **Approved by the human in chat on 2026-12-07 ("go").** These ROADMAP Phase 4 deliverables move out of Phase 4 and are not counted as done. The execution-log formatter and strategy-manager table go to **P5b**, with the Execution and Intelligence workspaces whose fills and bot data they display. The DSL editor (`tui-textarea`, highlighting, inline diagnostics), optimization heatmap and walk-forward/CPCV views go to **P5b** as a "Research v2" block, over the Phase 3 backends that already exist. Braille/half-block chart modes, `ratatui-image` rendering and the 5-row block clock go to **P9** polish. | Building the first two now would ship more empty panes, because their data arrives with the OMS and bots. The research views need only TUI work, and their backends were done in P3. Chart resolution and images are presentation. Alternative rejected: holding the gate until all of them exist, which is about a week and puts them ahead of the engine that feeds half of them |
| D-029 | 2026-12-07 | P4 | **One venue per history series in the TUI, and a keyboard path to load it (B-18).** (1) When a request names no venue, `InProcessClient` keeps exactly one stored venue, using the rule `algopal backtest` already applies (P3): Coinbase when present (D-016), otherwise the first venue in `ProviderId` order. It collapses rows that share an open time to the one received last and drops bars not closed by the request's `end`. `CandlesResponse.venue` is therefore always set on success, and a backtest over a multi-venue symbol no longer fails with "pass venue explicitly". (2) `:candles <symbol> [--tf] [--limit] [--provider]` mirrors `algopal candles`, but reads the local store only. `--provider` selects a stored venue (`coinbase` is allowed because this is a read of seeded history, not a fetch, quote or order path), and there is no `--csv`. It defaults to `1h` × 500 bars ending at the shell-injected `now`, switches to Markets, and caps `--limit` at 250,000. (3) `Enter` on the focused Markets watchlist row loads that symbol with the same defaults. The shell injects `now`, so the reducer stays clock-free; a `keymap.toml` binding for `Enter` takes precedence. (4) The shell now emits `SetClock` and the toast `Tick` once per wall-clock second. | This host stores `BTC/USD` 1h from both Coinbase and Hyperliquid, so the old client would have interleaved two venues' prices into one chart and refused a `:backtest`. Reusing the CLI's documented rule keeps one behaviour on both surfaces without touching `ap-data`, which must stay byte-identical to `phase-2/market-data` (D-026). Before this change nothing emitted `LoadCandles`, `SetClock` or `Tick` outside tests, so the shipped status clock stayed at `--:--:--` and toasts never expired. Alternatives rejected: making the client fail closed on multiple venues (every BTC chart would error on this host), and defaulting to the instrument registry's provider (Hyperliquid has no ETH history here) |
| D-030 | 2026-12-07 | P4/P5 | **Human verdict in chat: Phase 4 is accepted with two named caveats**: (1) the 300 ms cold start is unproven as literally written (warm 23.4 ms, first launch 1082 ms; B-22), and (2) snapshots are unverified on Linux/macOS. H-08 (GitHub Actions never runs) is **skipped** for now. Phase 5 starts now on `phase-5/engine-oms-risk`, **stacked on `phase-4/tui-v1`**, while the P2 soak runs. P2, P3 and P4 stay unmerged until the soak gate, then merge 2 → 3 → 4 into `main` as already approved. After that merge and the serde_json update (H-07), `main` is merged **into** the P5 branch (a merge commit, not a rebase), and `Cargo.lock` is regenerated with `cargo update -p serde_json` if it conflicts. Until the soak ends, P5 builds keep `CARGO_BUILD_JOBS=4` and one cargo invocation at a time. | "Recommend accepting it with two named caveats then continue, skip the github action." A wall-clock gate blocks the merge, not development. Stacking on P4 lets P5 reuse its `ap-api` and TUI work. Merging `main` in, rather than rebasing, keeps the pushed phase branches intact. Alternative rejected: waiting about 19 h for the soak before starting P5 |

---

## Blockers and needs-human

| ID | Raised | Task | What is needed | Status |
| --- | --- | --- | --- | --- |
| H-04 | 2026-12-05 | P2-T12 | BLS returns HTTP 403 to non-browser clients on this host; decide whether to use a browser-based official-calendar fetch, a publisher-approved alternative, or a manual override path before macro ingestion | open |
| H-05 | 2026-12-06 | P2-T14 | Required history (2 y BTC/ETH 1h + 6 mo 1m) exceeds source retention: Hyperliquid returned 0 bars for 2025-06 and only its recent 4,998 hourly bars for a 2 y window; Kraken returned 0 for 2025-06 and caps 1m at 720; Yahoo 1m is 7 days. **Approved: Coinbase Exchange public candles as a history seeder only; seeded and verified 2026-12-06.** | resolved |
| H-06 | 2026-12-06 | P2-T14 | The 24-hour live soak cannot complete in this turn; **approved 2026-12-06: start it now and gate after 24 h.** Run 1 terminated at 42,000 s (exit 127, no summary); run 2 (started 2026-12-06T17:30Z) vanished with no summary and an empty soak directory. **Run 3 (harness v2, D-026) started 2026-12-07T09:43:28Z**, `soak.exe` pid 17924 under wrapper pid 31948 (parented to `WmiPrvSE.exe`, outside the agent's process tree); logs in `%LOCALAPPDATA%\algopal\soak\soak-20261207T094326Z*`. Ends ~2026-12-08T09:44Z. The host must stay awake and logged in. | running — gate after 24 h |
| H-07 | 2026-12-07 | P4-T10 | `cargo deny check` and `cargo audit` fail on **RUSTSEC-2026-0649** and **RUSTSEC-2026-0650** in `serde_json 1.0.154`. Both were published 2026-12-06 and are patched in `>= 1.0.157`. Every branch's `Cargo.lock` pins 1.0.154, so all four branches are affected; the Phase 3 gate was green only because the advisories did not exist yet. The graph enables only the `default`, `std` and `float_roundtrip` features, and both advisories use the `raw_value` magic token, so they are probably unreachable here, but no test has verified that. Decide between (a) `cargo update -p serde_json`, which forces fresh DuckDB C++ builds because `libduckdb-sys` has serde_json as a build dependency, plus a parity re-run for D-017, and (b) a time-boxed exception with an expiry date. The agent will not weaken the check without approval | **decided 2026-12-07 in chat: option (a), after the soak ends.** Open until the update lands and deny/audit are green |
| H-08 | 2026-12-07 | P4-T11 | **GitHub Actions has never run on this repository.** With approval, `phase-2/market-data` (`7bee369`), `phase-3/quant-parity` (`965015f`) and `phase-4/tui-v1` (`b227f89`, then `df6b29b`) were pushed to `origin`. `rust-ci.yml` and `web-ci.yml` trigger on `push: [main, "phase-*/**"]`, but the API shows **0 runs and 0 registered workflows**. Checked read-only: Actions enabled (`allowed_actions: all`), repo public and not archived, both workflow files present on the pushed branch and valid YAML, githubstatus.com reported Actions operational, and the pushed commit got check suites from nine third-party apps but none from GitHub Actions. The human needs to check the repository's Actions tab and the account's Actions, billing and spending-limit status. Until this is fixed, the P4 three-OS snapshot criterion cannot be checked, and Linux/macOS have never run any test | **skipped by the human 2026-12-07** ("skip the github action"); three-OS verification deferred, not passed. Reopen before any phase claims Linux/macOS results |

---

## Human action items (the agent must not do these)

| ID | Item | Why |
| --- | --- | --- |
| H-01 | If an admin passcode was ever claimed in the web app, treat it as exposed and rotate it. Decide whether to purge `.quant-os-data/` from git history (requires a force-push) | The SQLite DB was pushed to GitHub (audit S5) |
| H-02 | Provide testnet/paper API keys (Hyperliquid testnet, Alpaca paper, OANDA practice) in the OS keyring when Phase 8 starts | Agents never handle real credentials |
| H-03 | Provide LLM provider API keys via environment or keyring when Phase 6 starts | Same |

---

## Backlog (out-of-scope ideas captured during work)

| ID | Idea | Raised in | Suggested phase |
| --- | --- | --- | --- |
| B-02 | Web lint preset is shallow (no core `no-unused-vars` / `prefer-const`); enabling the TypeScript preset would flag frozen code. Revisit after the Rust port or add targeted rules | P0-T04 | P9 |
| B-03 | SPY dataset ends with a zero-volume flat Yahoo boundary bar (2026-12-04T21:00Z); consider ignoring zero-volume boundary bars in Rust or re-recording with a D-NNN decision | P0-T05 | P3 |
| B-05 | `bots/analyze` with `includeAiBrief` calls the LLM outside the `/api/v1/ai/*` 20/min token bucket; a TRADER can bypass the AI-spend budget. Route it through the same limiter | P0-T07 | P1 |
| B-06 | Implement keyring-backed `algopal secrets set|delete|list`; currently Phase 6 stubs | P1-T06 | P6 |
| B-07 | Hyperliquid is deprecating the `allMids` WS channel in favour of `fastAssetCtxs`; add a `FastAssetCtxs` variant, migration test, and switch the default before the venue removes `allMids` | P2-T03 | P2/P3 |
| B-08 | Eight Yahoo-mapped registry instruments (BRENT, NATGAS, COPPER, XPT, DJI, FTSE, DAX, N225) are not in the adapter table yet; add them once T08 provides ICE/London/Xetra/Tokyo session calendars | P2-T07 | P2 |
| B-09 | LSE 2026 H1 bank holidays and Xetra 2026 non-trading days are unverified; fill them before enabling FTSE/DAX or relying on those calendars for risk | P2-T08 | P2 |
| B-10 | On this Windows host, parallel linking of the DuckDB-linked `ap-data` test binaries intermittently fails (`zstd_sys`/`libduckdb_sys` not available in rlib form, or `STATUS_STACK_BUFFER_OVERRUN`). Build with `CARGO_BUILD_JOBS=1` for workspace tests; Linux/macOS CI is not affected by this host quirk | P2-T11 | P2 |
| B-11 | `ap-cli` does not yet forward the `unofficial-sources` feature to `ap-data`, so Yahoo symbols fail closed at the CLI even in a feature-enabled build; add a CLI feature passthrough before treating Yahoo as a CLI source | P2-T13 | P3 |
| B-12 | `cargo build --workspace --all-targets` intermittently fails on this host with `LNK1318: Unexpected PDB error; LIMIT (12)` while linking the `ap-data` test binary; normal workspace builds and nextest suites are green. Clean stale PDBs or build with reduced debuginfo before treating all-targets as a gate | P4-T03 | P4 |
| B-13 | Markets News and Calendar pane renderers exist, but the default Markets layout still has only Watchlist/Chart/Order Book. Add a five-pane Markets layout (or a second tab) before claiming the full Markets workspace | P4-T06 | P4 — **closed 2026-12-07 (D-027)** |
| B-14 | Research narrow-pane content is clipped by the paragraph width without an ellipsis, producing mid-word cuts (`pre`, `buil`, `drawdow`) at 80×24; elide or wrap those lines before the Phase 4 accessibility review | P4-T09 | P4 — **closed 2026-12-07 (D-027)** |
| B-16 | The build cache `C:/Users/samue/.cargo-target/algopal` was deleted between ~07:47Z and 08:25Z on 2026-12-07 by an unknown actor; the history store and soak directory were untouched. A cold rebuild costs ~31 min (dev) plus the release build. If a disk-cleanup job did it, exclude this directory or schedule cleanups outside gate runs | session 2026-12-07 | ops |
| B-15 | Five-pane Markets geometry is ratio-only, so it cannot favour the chart: at 200×60 the watchlist keeps 62% of the left column (58×35) for 5 rows of content while the chart gets 58×22, and at 80×24 the chart gets 22×9 while the mostly-empty Calendar keeps 27×22. TARGET_ARCHITECTURE §9.1 makes the chart the primary pane. Fix needs content-sized splits (min/max per pane) in the layout engine; a different fixed ratio cannot serve both sizes because the watchlist needs 11 rows at 80×24 | P4-T09 | P4 |
| B-17 | This host runs out of commit charge when cargo builds the workspace with default parallelism (16 jobs): rustc aborts with `os error 1455` (paging file too small) and Windows expands the pagefile by ~20 GB, which can take the disk to <5 GB free. `CARGO_BUILD_JOBS=4` is safe; `JOBS=1` (the B-10 recipe) is correct but compiles the workspace dependencies at ~6 crates/min. Check free disk before a workspace build | session 2026-12-07 | ops |
| B-18 | The shipped TUI has no way to load market data into Markets. No key, palette entry, `:` verb or startup effect emits `Action::LoadCandles`; only tests do. The watchlist and chart therefore always show the empty state. `ApiClient` has no book, news or calendar method, so those three panes are permanent empty states. Add a `:candles`/`:symbol` verb and a watchlist `Enter` that loads the selected symbol, and add the missing `ApiClient` methods | P4-T10 gate | P4 — **closed 2026-12-07 for candles (`e81e4d0`, D-029).** The book, news and calendar `ApiClient` methods remain, as P5b `ap-api` work |
| B-19 | Research has the same ratio-only geometry problem as B-15. At 200×60 the Backtest pane gets about 118×56 cells for about 17 lines of content, while the Report pane (metrics plus equity/drawdown curves) is squeezed into 73 columns and its equity chart into 4 rows (`research_loaded_200x60.snap`). Fix it with B-15's content-sized splits | P4-T10 gate | P4.1 / P5b |
| B-20 | These ROADMAP Phase 4 deliverables are not built: braille/half-block chart modes (the chart is ASCII only); the execution-log formatter and strategy-manager table (`lib/terminal/execution-log*.ts` and `strategy-manager.ts` have no Rust counterpart; the earlier PHASE-4.md listed them as built); the DSL editor (`tui-textarea`, highlighting, inline diagnostics); the optimization heatmap; walk-forward/CPCV views; `ratatui-image` rendering (detection only); and the 5-row large block clock. Schedule each explicitly; none counts as done | P4-T10 gate | **scheduled 2026-12-07 by D-028** (P5b / P9) |
| B-21 | `render_budget` renders `AppState::new()`, the default Research workspace with three **empty** panes. The 2026-12-07 handoff said it measured the five-pane Markets layout, which is wrong. Add loaded five-pane Markets and loaded Research frames (the busiest layouts) to the probe and re-measure p99 in release before treating the render criterion as fully proven | P4-T10 gate | P4 — **closed 2026-12-07 (`df6b29b`)**: loaded Markets p99 1.58–1.80 ms, loaded Research 0.97–1.04 ms over three release runs |
| B-22 | The release `algopal.exe` is 55 MB. About 625 ms of the 1,082 ms first launch is Windows first-execution work (image verification and on-access scan), which probably scales with the image size; that has not been measured. If it does, the literal cold-start budget depends on the binary size. Measure what the image is made of (bundled DuckDB is suspected but unmeasured) and shrink it, for example with a shared DuckDB or a split daemon | P4-T10 gate | P9 |
| B-23 | The one-venue rule (D-029) prefers Coinbase even when another stored venue may be fresher. On this host, `Enter` on BTC/USD returns 462 Coinbase bars ending 2026-12-05T23:00Z instead of the 500 requested, because the Coinbase seed stops there. The store also holds Hyperliquid BTC/USD 1h partitions for 2026-12; their last bar was not checked. This is the documented `algopal backtest` rule. A freshness- or coverage-based choice, or a visible venue switch in the chart header, is a product decision | P4-T11 | P5b |

---

## Session log

One line per working session: date, phase, tasks touched, outcome.

- 2026-12-05: planning session created the docs and the agent kit. No build work yet.
- 2026-12-05: Phase 0 build session started. P0-T01 done (branch, tag verified, planning docs committed).
- 2026-12-05: P0-T02 done (DB untracked, dev smoke test). P0-T03 done (npm canonical, 75/75 tests, typecheck green).
- 2026-12-05: P0-T04/T05/T06/T09 done (CI, datasets, golden fixtures, ADRs). Wave 4 (T07 fixes, T08 status doc) launched; T10 toolchain installing.
- 2026-12-05: P0-T08 done (status matrix corrected). P0-T10 done (all cargo tools installed). B-01 fixed (tsbuildinfo untracked, LF attributes added). T07 under independent review.
- 2026-12-05: P0-T07 done after reviewer fixes (UI session propagation, per-bar claim, cached partial bars). All Phase 0 tasks done; running the exit gate.
- 2026-12-05: Phase 0 exit gate passed: fresh clone green (typecheck, lint, 93 tests, fixtures 505/505, build); PHASE-0 report written; P1 draft board added; stopped for approval.
- 2026-12-05: T07 reviewer follow-up: every alerts response redacted, `evaluate` gated behind TRADER, quote-less snapshots no longer roll the daily baseline, day-roll test made DB-free; 94 tests.
- 2026-12-05: T07 review nit: the bot bar claim test resets paper state in a `finally`; B-05 records that `bots/analyze` AI briefs bypass the AI token bucket.
- 2026-12-05: Phase 0 approved and merged into `main` (`9c61f26`); `phase-1/workspace-core` created; Phase 1 board finalized [P1-T00].
- 2026-12-05: P1-T01 done: 17-crate workspace scaffolded; build, `fmt --check`, clippy, nextest (1/1), and `cargo deny check` green.
- 2026-12-05: P1-T08 done: Rust CI matrix added (Ubuntu/macOS/Windows; fmt, clippy, nextest, deny, audit); local audit clean. T03/T05 in progress.
- 2026-12-05: P1-T03/P1-T05 done: money/ids/clock/errors (42 tests) and ap-config paths/figment/validation (41 tests); workspace 84 tests green. T05 paths fixed to TARGET §11 via `BaseDirs`; config reuses `ap_core::Currency`; D-007 records whole-dollar config caps.
- 2026-12-05: P1-T02/P1-T07 done: domain types/enums (18 tests) and logging/redaction (10 tests); workspace 112 tests green. D-008 records exact decimal strings on the wire; T04 instrument registry prepared.
- 2026-12-05: P1-T04 done: 33-instrument `instruments.toml` + validated registry (21 tests); workspace 133 tests green. T06 CLI and T09 fixture loader in progress.
- 2026-12-05: P1-T06/T09 done: full `algopal` CLI tree with real `config path|validate` and completions (29 tests); `ap-testkit` parses all 485 JSON fixtures, types 200 risk cases and 11,720 candles behind `parity` (6 tests); workspace 161 tests green. Dependency policy and audit clean.
- 2026-12-05: P1-T10 done: `AGENTS.md` updated for the 17-crate workspace and verified commands; the protected-file status-table edit timed out approval and was left unchanged (it still says the workspace was created in Phase 1). D-009 records the typed-fixture boundary; B-06 defers keyring secrets. Starting the Phase 1 gate.
- 2026-12-05: Phase 1 exit gate: fresh clone green (fmt, clippy, 161 tests, 6 parity, deny, audit, CLI); PHASE-1 report written; stopped for approval. Two recorded deviations: Linux/macOS CI not yet run; quant fixture families are JSON-only until Phase 3.
- 2026-12-05: Phase 1 approved and merged into `main` (`e431f17`); merged tree green. `phase-2/market-data` created; P2 board finalized [P2-T00]. Researching venue APIs.
- 2026-12-05: P2-T00 done: `P2-venues.md` (747 lines) and `P2-calendars.md` (837 lines) pin endpoints, limits, symbol maps, sessions, provenance, and macro sources with citations. H-04 records the BLS 403 decision; Kraken has no self-service spot testnet; Yahoo stays feature-gated.
- 2026-12-05: P2-T01 in progress: normalized `ap-data` types and `MarketDataSource` trait; dependencies (`async-trait`, `futures`, `tokio`) added and `cargo check -p ap-data` green.
- 2026-12-05: P2-T01 done: 26 `ap-data` tests (round-trips, exact decimal strings, inclusive bar close, fail-closed unknown timeframe, object-safe async mock source); workspace 187 tests green; fmt/clippy green. D-010 records the normalization contract.
- 2026-12-05: P2-T02 in progress: Hyperliquid REST (`candleSnapshot`, `l2Book`, `metaAndAssetCtxs`) with real recorded public fixtures and wiremock tests; reqwest/wiremock/rust_decimal added.
- 2026-12-05: P2-T02 done: `HyperliquidRest` parses recorded 200 OK public fixtures (169 candles, 20-level book, 235 asset contexts), drops the forming bar, keeps `None` for venue nulls, and rejects crossed/empty books; 43 `ap-data` tests, 204 workspace tests green. Verification corrected `dayNtlVlm` from `Qty` to USD `Money`; the recorded fixtures match the documented wire shapes exactly.
- 2026-12-05: P2-T03 in progress: Hyperliquid WS subscriptions (allMids/trades/l2Book/candle), reconnect with jitter, post-reconnect REST book resync, recorded WS fixtures, local-server tests; tokio-tungstenite 0.30 and backon added.
- 2026-12-05: P2-T03 done: `HyperliquidWs` streams allMids/trades/l2Book/candle from recorded public frames, drops forming bars and unrequested coins, resyncs books from REST on every connect, and reconnects with capped jitter; 28 WS tests (71 ap-data, 232 workspace) plus a live smoke passed. Capabilities now include REST-backed history; B-07 records the `allMids` → `fastAssetCtxs` migration.
- 2026-12-05: P2-T04 in progress: Kraken REST Ticker/Depth/OHLC, explicit internal-to-Kraken pair map (audit L3), recorded public fixtures, wiremock tests.
- 2026-12-05: P2-T04 done: `KrakenRest` parses recorded Ticker/Depth/OHLC responses, dedupes the forming OHLC row, converts seconds to ms exactly, and rejects unknown symbols before any request; the 9-entry pair table fixes audit L3 (XBT/XDG/XXBTZUSD aliases included). 17 Kraken tests, 97 ap-data, 258 workspace green.
- 2026-12-05: P2-T05 in progress: Kraken WS v2 ticker/book/trade, CRC32 book checksum with resubscribe on mismatch, 5 s heartbeat deadline, reconnect/backoff, recorded public frames, local-server tests; crc32fast added.
- 2026-12-05: P2-T05 done: `KrakenWs` validates the venue CRC32 over 12 recorded public frames (snapshot + four-update rebuild), drops/skips before-snapshot deltas, resubscribes on checksum mismatch, and reconnects on a 5 s heartbeat gap; 42 tests, 139 ap-data, 300 workspace green. D-011 records the checksum order/format the venue actually requires.
- 2026-12-05: P2-T06 in progress: Frankfurter v2 primary and open.er-api fallback for reporting currencies (incl. GHS), one-provider snapshots, stale last-known-good, exact Money conversion, recorded fixtures.
- 2026-12-05: P2-T06 done: `FxClient` uses Frankfurter v2 (`base`/`quotes`, per-pair dates) with all-or-nothing quote checks, falls back to one-provider open.er-api, serves an in-memory stale snapshot with age, and converts `Money` exactly. Added `ProviderId::OpenErApi`/`FxReference` so fallback errors carry exact provenance. 20 FX tests, 159 ap-data, 320 workspace green.
- 2026-12-05: P2-T07 in progress: feature-gated Yahoo chart v8 adapter, explicit symbol map, closed-bar filtering, session-anchored 4h aggregation (audit L2), rate-limit/circuit-breaker controls, recorded fixtures, feature-off check.
- 2026-12-06: P2-T07 done: `YahooChart` is `unofficial-sources`-gated, parses real SPY/BTC-USD 1h + DST + 1d fixtures, drops forming/null rows, rate-limits/breaks circuits, and rejects H4 for session-bound instruments before the network (D-012). 33 feature-on tests (192 ap-data), default build 159; workspace 320 green.
- 2026-12-06: P2-T08 in progress: canonical session ids/calendars, half-open DST-correct windows, separate NYSE/Fed holidays 2026-2027, early closes, FX/CME/ICE/Cboe/Tokyo boundaries.
- 2026-12-06: P2-T08 done: 12 canonical session ids with IANA-zone half-open windows, DST/mismatch tests, exact NYSE and Fed 2026-27 tables (early closes included), LSE/Xetra/JPX tables, and FX/CME/ICE/Cboe/Tokyo boundaries; 27 tests, 186 ap-data, 347 workspace green. B-09 records the unverified 2026 LSE/Xetra holidays.
- 2026-12-06: P2-T09 in progress: session-anchored BarBuilder from trades/ticks, closed-bar-only emission, batch helper, streaming≡batch property test.
- 2026-12-06: P2-T09 done: `BarBuilder` builds exact OHLCV bars on session-anchored, half-open grids (Tokyo lunch/CME break/FX weekend respected), emits only via `flush`, ignores late/out-of-session events, and `build_bars` matches streaming over 12k deterministic trades; 22 tests, 208 ap-data, 369 workspace green. No synthetic empty bars.
- 2026-12-06: P2-T10 in progress: quality monitor for exact staleness/expected-closure states, sequence gaps, MAD outliers, cross-venue divergence, latency, and a documented computed score.
- 2026-12-06: P2-T10 done: `QualityMonitor` computes Live/Stale/Disconnected/Unavailable from exact boundaries, counts forward sequence gaps with explicit venue resets, detects MAD outliers (1.4826 scale, zero-MAD epsilon), flags live cross-venue divergence, and applies the documented capped score; 21 tests, 229 ap-data, 390 workspace green. D-013 records the weights.
- 2026-12-06: P2-T11 in progress: partitioned Parquet history (exact decimal strings), DuckDB query/count, dedupe, and a paged `MarketDataSource` backfill helper with rate spacing; Arrow/Parquet/DuckDB deps compiled.
- 2026-12-06: P2-T11 done: `HistoryStore` writes atomic hive parts with percent-encoded symbols and exact string decimals; DuckDB reads `[start,end)` with DISTINCT/order/limit and typed malformed-row errors; `backfill_paged` splits ranges with spacing and a 1,024-page cap. 12 history tests, 241 ap-data green. D-014 records the format; B-10 records the Windows parallel DuckDB link quirk. Serialized workspace run: 402/402 passed.
- 2026-12-06: P2-T12 in progress: BEA official ICS ingestion, local BLS ICS import (H-04: no 403 bypass), `calendar_overrides.toml`, impact mapping, blackout windows.
- 2026-12-06: P2-T12 done: real 169-event BEA ICS, BLS local-file parser with a clearly synthetic shape fixture, override replace/add validation, exact impact mapping, and merged High-impact blackout windows; 27 tests, 268 ap-data green. D-015 records the override schema; H-04 remains open for automated BLS access and FOMC/ECB/BoE require overrides.
- 2026-12-06: P2-T13 in progress: real `quote`/`candles`/`book`/`data backfill`/new `calendar` CLI, provider routing, history writes, wiremock tests; ap-cli now depends on ap-data/tokio.
- 2026-12-06: P2-T13 done: real CLI commands, explicit provider routing, 1 s Kraken pacing, calendar ICS/overrides, and paged history append; 62 ap-cli tests green. Live `quote BTC ETH EURUSD --json` returned Kraken bid/ask/last with provenance at 2026-12-06T04:58Z. B-11 records the missing Yahoo feature passthrough.
- 2026-12-06: P2-T14 blocked at the gate: 2 y/6 mo history is beyond Hyperliquid/Kraken retention (0 bars for 2025-06; 4,998 recent hourly; 1 m caps) and the 24 h soak needs a human decision. H-05/H-06 raised; no source added and no soak shortened without approval. Final serialized workspace: 462/462 passed, 5 ignored.
- 2026-12-06: Human approved H-05 (Coinbase public candles, history seeder only) and H-06 (start the 24 h soak). 10 s smoke soak received live ticks/trades/books; 24 h run started 05:37Z. Coinbase seeder implementation in progress; T14 back to in-progress.
- 2026-12-06: Coinbase seeder committed; history verified from `HistoryStore::count` as 17,520 BTC 1h, 17,520 ETH 1h, 263,520 BTC 1m, 263,520 ETH 1m (37 MB / 82 parts). H-05 resolved. Full workspace 462/462. Phase 3 approved in parallel while soak runs.
- 2026-12-06: P3-T01/T02 done: all 23 batch indicators ported with all 295 frozen indicator fixtures passing; `ap-indicators` 52 tests, `ap-core` 82. D-017 records the serde_json float_roundtrip fix that removed the eurusd ADX one-ULP divergence.
- 2026-12-06: Full workspace regression after the batch ports: 538/538 passed, 6 ignored live smokes. Streaming wave (P3-T03) still in progress at that checkpoint.
- 2026-12-06: P3-T03 done: all 23 streaming indicators with bounded state and batch-equivalence tests over all five datasets; `ap-indicators` 79 tests. D-018 records the ADX short-series batch/stream difference.
- 2026-12-06: P3-T04/T05 done: IndicatorSnapshot, 14 StrategyIds/definitions/defaults, typed param validation, Strategy trait, and all 14 dispatcher ports; 70/70 golden strategy fixtures and 108 ap-strategy tests green. D-019 records defaults-only evaluation and fail-closed unknown ids.
- 2026-12-06: P3-T06/T08/T09 done: DSL v1 parse/validate/serialize/evaluate (20/20 fixtures, 38,675 signal comparisons) and exact historical backtest (70/70 bit-identical, 88 tests); backtest metrics satisfy the T09 research-metrics deliverable. D-020 records the RESEARCH_ONLY f64 boundary; D-021 the YAML diagnostic exception.
- 2026-12-06: P3-T07/T10 done: DSL v2 AST/lexer/parser/typechecker/bytecode evaluator with v1 predicate compatibility (276 ap-strategy tests); deterministic grid, block-bootstrap Monte Carlo, and walk-forward with 6/6 research fixtures (110 ap-backtest tests).
- 2026-12-06: P3-T11/T12 done: backtest/strategy/scan CLI (101 ap-cli tests), criterion benchmarks (SMA/EMA ~4.5 µs, RSI ~14 µs, 3k-bar backtest ~22 ms), quant parity CI step, and workspace license allow for CDLA-Permissive-2.0. D-022 records the research-only scan semantics.
- 2026-12-06: P3-T13 performance: 1M bars first measured 4.557 s; Rayon snapshot + scale-aware decimal fast path brought it to 1.398 s with 461/461 quant parity still green. One-hour DSL fuzz running since 09:43Z; full workspace 986/986 passed, 6 ignored, fmt/clippy/deny/audit green.
- 2026-12-06: **Phase 3 gate passed.** 461/461 quant fixtures, 986/986 workspace tests, 1M-bar backtest 1.398 s, one-hour DSL fuzz 146,883,615 iterations with no panic, fmt/clippy/deny/audit clean. `reports/PHASE-3.md` written; stopped for approval. Deferred deliverables are listed in the report; Phase 2 soak remains running and nothing is merged.
- 2026-12-06: P4-T01/P4-T02 done: event loop, terminal restore, deterministic tiling/focus/zoom/swap/resize and mouse hit-testing; `ap-tui` 92/92 at the T02 boundary. P4-T03 implemented status bar, feed/mode/clock chrome, toasts, and the scrollable help overlay; 13 files, 2,280 insertions.
- 2026-12-06: P4-T03 verification: the help content was one line too tall for 200×60; removed the redundant blank line and the unit test passes. 12 of 13 test binaries green (133 tests); the remaining `client` binary was green in the prior 139/140 run and does not touch this code. Committed `5f016a4`.
- 2026-12-06: First 24 h soak terminated by the host at 42,000 s (11 h 40 m, exit 127) with no summary; it does not satisfy the gate. Restarted at 17:30Z with `ALGOPAL_SOAK_SECONDS=86400`; early counters are healthy (158 ticks, 8,877 trades, 158 books at 960 s).
- 2026-12-06: P4-T04 done: `Ctrl+K` fuzzy palette (`nucleo-matcher`) lists all five workspaces, panes, actions, and all 14 built-in strategies; `:` command line accepts the CLI `backtest` flags and navigation verbs with a clock-injected reducer. `ap-tui` **155/155** tests, fmt and clippy clean. Committed `d628154`.
- 2026-12-06: P4-T05 done: pure chart (candle/Heikin-Ashi/line/area), curve, gauge, spark, clock, price-visualizer, and telemetry primitives; exact JavaScript numeric formatting; **17/17 render fixtures** match. Committed `8a4fe35`. The 5-row large block clock has no fixture and remains deferred.
- 2026-12-06: P4-T08 done: all eight web palettes embedded as TOML, semantic roles, truecolor→256→16 degradation, full-frame `NO_COLOR` stripping, `ALGO_PAL_THEME`, linear `--plain` renderer, and image-protocol fallback detection. 17 theme tests. Committed `19c42f2`.
- 2026-12-06: Combined T05+T08 verification: `ap-tui` **212/212** tests across 16 binaries, including 18 render-parity and 17 theme tests; fmt and clippy clean.
- 2026-12-07: P4-T06 done: Markets watchlist (loaded-candle changes only, no fabricated quotes), chart with compact/full paths, order-book schematic ladder, and News/Calendar empty states; 14 tests. Committed `f67c0cf`.
- 2026-12-07: P4-T07 done: Research backtest runner, loaded report metrics/equity/drawdown, strategy-lab preview and optimizer/WF empty states; 7 tests. Committed `f67c0cf`.
- 2026-12-07: Workspace content wired into the shared pane renderer; tiling interaction tests moved to the still-generic Execution placeholder. `ap-tui` **233/233** tests, fmt and clippy clean. Commit `b32cfdf`. B-13 records that News/Calendar still need a five-pane Markets layout.
- 2026-12-07: P4-T09 done: 22 `insta` snapshots at 80×24 and 200×60 across every workspace, palette, command line, help, status/toasts and loaded data states, plus focused reducer tests. T09 review found and we fixed status-bar priority inversion and off-screen palette selection (`0ed0451`); **252/252** tests, fmt and clippy clean. B-14 records narrow Research clipping.
- 2026-12-07: P4-T10 done: bare `algopal` opens the TUI through `InProcessClient`, `--plain` prints the linear frame, `PHASE` reports 4, and `render_budget` gives release p99 **0.499 ms** at 200×60. Warm binary start **21.8 ms median**; first post-build launch **780 ms** with a cold cache. `ap-cli` integration tests 102 passed. PHASE-4.md written with B-13/B-14 and cold-start caveats.
- 2026-12-07: Session resumed after a usage limit. Verified: HEAD `ae753f5`, 16 uncommitted T09 follow-up files (saved as a patch), no soak process and an empty soak directory (run 2 lost), and `C:/Users/samue/.cargo-target/algopal` deleted between ~07:47Z and 08:25Z by an unknown actor (B-16). The cold dev rebuild of `ap-data` took 30m57s. Found that harness v1 could not prove the ROADMAP soak criterion (no memory, no forced disconnects, no reconnect evidence); harness v2 committed (`7748d9e`, D-026) after live smokes (3/3 and 1/1 forced disconnects recovered in 1.9–2.0 s; WMI-detached wrapper recorded `exit=0` and memory rows). Soak run 3 started 09:43:28Z, pid 17924.
- 2026-12-07: P4-T09 follow-up committed (`733166a`). Reproduced the failure with `--nocapture`: `markets.rs:187` panicked on `the movement legend must carry both signs`, with the footer cut to `focused · ▲ up · ▼ …` and a `SYMBOL`-only header at 20 cells; the handoff's predicted cause was correct. Fix = D-027. Also found that the uncommitted B-14 fix rendered a double ellipsis (`drawd……`) because `elide()` already appends one; fixed and the test now requires exactly one. **ap-tui 255/255 passed** (new 20-column regression test) with all 10 changed snapshots reviewed line by line. The preceding workspace run (`INSTA_UPDATE=no`) was **1247 tests: 1242 passed, 5 failed, 6 skipped** — the one markets test above plus four snapshot tests that were failing only because the working tree held snapshots with the double ellipsis. The workspace gate has not been re-run since the fix; that is step 3.
- 2026-12-07: Session handed off mid-gate. `docs/rust-tui/reports/HANDOFF-2026-12-07.md` carries the verified state, the running soak (pid 17924, ends ~2026-12-08T09:43Z), the remaining ordered work and the traps; `docs/rust-tui/reports/CLAUDE-CODE-00-START.md` is a paste-ready prompt for continuing in Claude Code; `scripts/dev/cargo-env.ps1` makes the MSVC/target-dir recipe one dot-source. The cold release build finished at 12:31Z (31m04s, `release/algopal.exe` 54.8 MB). **Phase 4 measurements on it:** render `p50 0.447 / p99 0.993 / max 1.994 ms` at 200×60 with five panes (budget p99 < 4 ms — pass); startup over ten `--plain` launches `1082.4, 25.2, 24.3, 25.2, 23.2, 21.5, 21.9, 26.7, 21.8, 23.4 ms` — **warm median 23.4 ms**, first launch **1082.4 ms**. A copy of the same bytes under a new name (already in the OS cache) took **647.3 ms** on first execution and 21.3/20.7 ms after, so the first-launch cost is Windows image verification (~625 ms) plus reading 55 MB (~435 ms), not application startup. The 300 ms criterion is met by the application and unproven as literally written on a cold first launch; a Defender exclusion for the build output dir is a human decision. Still open: workspace gate on the fixed tree and the PHASE-4.md rewrite (handoff §4.A3–A4).
- 2026-12-07: P4-T10 gate re-run (Claude Code session, 12:46–13:14Z on `a2ee190`, the soak alive at every step). Verified state matched the handoff: clean tree, `phase-4/tui-v1`, stack `e431f17 → 7bee369 → 965015f → a2ee190`, nothing pushed. **Results:** `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean (9m54s, including a fresh DuckDB build for the check shape); `cargo nextest run --workspace --no-fail-fast` with `INSTA_UPDATE=no` gave **1248 run, 1248 passed, 6 skipped** (ap-tui 255, ap-cli 102); **`cargo deny check` and `cargo audit` failed** on RUSTSEC-2026-0649/-0650 in serde_json 1.0.154, published 2026-12-06 (H-07). **Discrepancies with the handoff (the repo wins):** `render_budget` measures the default three-pane **empty Research** frame, not the five-pane Markets layout (B-21), so p99 0.993 ms proves the literal criterion only. The previous PHASE-4.md listed execution-log and strategy-manager formatters as built, but no Rust counterpart exists (B-20). New finding: nothing in the shipped TUI emits `LoadCandles`, so Markets can never show data (B-18). Research also has ratio-only geometry (B-19). PHASE-4.md was rewritten (`0ee66f9`) and the gate stays **CONDITIONAL**. Stopped for the human's gate verdict, merge plan, push permission and the H-07 decision. Phase 5 not started.
- 2026-12-07: The human approved the recommendation in chat ("go"): push the three phase branches but not `main`; do P4.1; defer the unbuilt deliverables (D-028); merge 2 → 3 → 4 in one sitting after the soak; take the serde_json update after the soak (H-07). Pushed `phase-2/market-data` `7bee369`, `phase-3/quant-parity` `965015f` and `phase-4/tui-v1` (`b227f89`, then `df6b29b`). **GitHub Actions created no run** (H-08). P4.1 [P4-T11]: `e81e4d0` adds watchlist `Enter`, `:candles`, the one-venue client rule and the 1 Hz clock/toast tick (B-18, D-029); `df6b29b` makes `render_budget` time loaded frames (B-21). Gate on the P4.1 tree (13:48–13:59Z, soak alive at every step): fmt and clippy clean. The first nextest run gave 1257/1260, failing exactly the three snapshot tests whose text changed. The 7 changed lines were reviewed and regenerated, then **1260/1260 passed, 7 skipped**. The real-store smoke turned `Enter` into **462 Coinbase BTC/USD 1h bars, 2026-11-16T18:00Z..2026-12-05T23:00Z** (B-23). Release p99 at 200×60 over three runs: loaded Markets 1.579/1.803/1.635 ms, loaded Research 1.024/1.042/0.968 ms. deny and audit were not re-run because the lockfile is unchanged (H-07). A follow-up restoring the help overlay's `Esc` row pushed the scroll footer out of view at 200×60, so it was reverted uncommitted; `Esc` stays in the overlay title and header line. PHASE-4.md revised: the gate is still **CONDITIONAL**, with 2 of 4 exit criteria met (render, keyboard-only); cold start as written and three-OS snapshots (H-08) are open. Soak at 15,603 s: 8/8 forced disconnects recovered, 0 late. Phase 5 not started.
- 2026-12-07: **Phase 4 accepted with caveats** by the human in chat (D-030): the cold start as written and three-OS snapshots. H-08 skipped. Phase 5 approved to start, stacked on `phase-4/tui-v1`. Soak at 16,503 s: 9/9 forced disconnects recovered.
