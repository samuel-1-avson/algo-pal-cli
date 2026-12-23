# Algo Pal (`algo-pal-cli`) — Audit Remediation Roadmap

> **Finished on 2026-12-10** ([report](reports/REMEDIATION-P5.md)). The runs that it names are over. The present state is on the dated live board: [PLAN_V2_STATUS.md](PLAN_V2_STATUS.md).

**Source Audit:** `AUDIT_REPORT.md` (2026-12-09, branch `phase-5/engine-oms-risk` @ `2aef005`)  
**Baseline Readiness:** `4.5 / 10` (paper-trading production)  
**Target Readiness:** `8.5+ / 10` (unattended paper-trading production ready; live trading remains compile-time locked off)  
**Companion Documents:**
- Detailed task briefs: `docs/rust-tui/REMEDIATION_IMPLEMENTATION_PLAN.md` (`REM-T01`..`REM-T22`)
- Lead kickoff prompt: `agent-kit/REMEDIATION_ORCHESTRATOR_PROMPT.md`
- Guided skills:
  - `agent-kit/skills/algopal-remediation-orchestrator/SKILL.md`
  - `agent-kit/skills/algopal-oms-risk-hardening/SKILL.md`
  - `agent-kit/skills/algopal-data-dsl-tui-hardening/SKILL.md`

---

## 1. Strategic Sequencing (Exact Execution Order)

Waves `W0` through `W4` execute the **Top 5 Highest-Leverage Fixes** in exact order before any P2/P3 improvements begin. No wave starts until the previous wave's exit gate is 100% green.

```text
[W0: Top Fix #1 — Supply Chain & Windows Test Link Gate]   (Lead-only: Cargo.toml, Cargo.lock)
         │
         ▼
[W1: Top Fix #2 — Daemon IPC Auth, Kill Switch, Rehydration & Honest Stubs]
   ├── REM-T03 (ap-api IPC auth + kill/stop RPC + JSON-RPC error codes)  ──┐
   ├── REM-T05 (ap-cli honest non-zero stub exits) [parallel]              ├─► REM-T04 (daemon.rs + kill.rs + rehydrate)
   └── Mandatory Reviewer Pass (security & daemon ownership)               ┘
         │
         ▼
[W2: Top Fix #3 — P0 Risk, OMS & Store Financial Correctness]
   ├── REM-T06 (ap-risk: per-book reduce_only, contract_multiplier, short margin) ──┐
   ├── REM-T07 (ap-store: Projection::validate risk/budget invariants) [parallel]   ├─► REM-T08 (ap-oms: limit price, atomic preview, bracket TP, funding, order IDs)
   └── Mandatory Reviewer Pass (money, risk, OMS, ledger)                           ┘
         │
         ▼
[W3: Top Fix #4 — Input Sandboxing & Crash/DoS Elimination]  (3-way parallel, zero file overlap)
   ├── REM-T09 (ap-data: DuckDB sandbox, Kraken WS depth cap, 5 REST timeouts)
   ├── REM-T10 (ap-strategy: YAML alias/node DoS bounds)
   └── REM-T11 (ap-tui: RSI slice clamp + P2-5 polish + safe theme rename)
         │
         ▼
[W4: Top Fix #5 — Config, Log Security & Data Durability]    (3-way parallel, zero file overlap)
   ├── REM-T12 (ap-config: ALGOPAL_HISTORY_DIR, IANA TZ via jiff, log redaction + 0o600)
   ├── REM-T13 (ap-data: BarBuilder watermark, query_sql dedup, Parquet ZSTD + sync_all)
   └── REM-T14 (ap-cli: fresh-store DAY_ROLLED / risk show + live daemon E2E test suite)
         │
         ▼
[W5: P2 Quant Parity, Backtest Enhancements & TUI Frame-Budget Perf]  (3-way parallel)
   ├── REM-T15 (ap-indicators: AdxStream warmup parity, rolling-sum drift, Pearson clamp)
   ├── REM-T16 (ap-backtest: opt-in margin/short/funding mode, spot default unchanged)
   └── REM-T17 (ap-tui: async background IndicatorSnapshot for large backtests)
         │
         ▼
[W6: P3 Hygiene, Modularization & Final Production Gate]
   ├── REM-T18 (Lead: chrono audit / dep dedup in Cargo.lock & deny.toml)
   ├── REM-T19 (ap-oms: split 2,100-LOC service/mod.rs into focused submodules) [parallel]
   ├── REM-T20 (ap-data: split kraken/ws.rs & history.rs + DuckDB feature ADR) [parallel]
   ├── REM-T21 (docs-writer: stub-crate rustdocs + PROGRESS.md sync)            [parallel]
   └── REM-T22 (Lead + Reviewer: full gate, live CLI smoke, REMEDIATION-P5.md report)
```

---

## 2. Full Audit-to-Task Traceability Matrix

Every single finding from `AUDIT_REPORT.md` (12 P0s, 10 P1s, 6 P2s, 2 P3s, 5 architectural bottlenecks, 2 unverified risks) is mapped below:

| Audit ID | Severity | Short Description | Wave | Task ID | Owner |
| --- | :---: | --- | :---: | :---: | --- |
| **P0-6** | P0 | `serde_json 1.0.154` CVEs (RUSTSEC-2026-0649/0650/0659) & yanked `serde 1.0.229` | W0 | `REM-T01` | Lead |
| **P0-5** | P0 | `cargo nextest run --workspace` fails MSVC `LNK1140` PDB overflow | W0 | `REM-T02` | Lead |
| **P1-3** | P1 | Unauthenticated local IPC (Windows pipe DACL / Unix `0o600` + `SO_PEERCRED`) | W1 | `REM-T03` | Subagent (`implementer`) |
| **P2-6** | P2 | JSON-RPC 2.0 error code deviations in `ap-api` | W1 | `REM-T03` | Subagent (`implementer`) |
| **P0-1** | P0 | `kill halt`/`flatten`/`resume` fail when daemon runs & drop `--book` | W1 | `REM-T04` | Subagent (`implementer`) |
| **P1-4** | P1 | Daemon fails to rehydrate pre-existing `SUBMITTED` orders into `PaperVenue` | W1 | `REM-T04` | Subagent (`implementer`) |
| **P1-2** | P1 | 26 unimplemented CLI stubs exit `0` with `"ok": true` | W1 | `REM-T05` | Subagent (`implementer`) |
| **P0-2** | P0 | Cross-book netting lets halted/exhausted bot open shorts via `reduce_only` | W2 | `REM-T06` + `REM-T08` | Subagents (`implementer`) |
| **P1-6** | P1 | Missing `contract_multiplier` & short `AVAILABLE_CAPITAL` margin bypass | W2 | `REM-T06` | Subagent (`implementer`) |
| **P0-12** | P0 | `Projection::validate` skips account risk policy & book budget invariants | W2 | `REM-T07` | Subagent (`implementer`) |
| **P0-3** | P0 | `OmsService::evaluate_risk` ignores `request.limit_price` (uses `quote.price`) | W2 | `REM-T08` | Subagent (`implementer`) |
| **P0-10** | P0 | `ExitSpec::validate` rejects `OrderType::Limit` for bracket take-profits | W2 | `REM-T08` | Subagent (`implementer`) |
| **P0-11** | P0 | Non-atomic multi-call event append in `OmsService::preview` | W2 | `REM-T08` | Subagent (`implementer`) |
| **P1-5** | P1 | 8-hour funding/borrow accrual evasion via micro-fills across boundary | W2 | `REM-T08` | Subagent (`implementer`) |
| **Arch §3.1 #5** | P1 | Deterministic order ID collision risk across daemon restarts | W2 | `REM-T08` | Subagent (`implementer`) |
| **P0-4** | P0 | Unsandboxed DuckDB `open_in_memory()` allows local file reads | W3 | `REM-T09` | Subagent (`implementer`) |
| **P0-7** | P0 | Unbounded recursive JSON parser in `kraken/ws.rs` (stack overflow DoS) | W3 | `REM-T09` | Subagent (`implementer`) |
| **P1-9** | P1 | 5 REST adapters `.unwrap_or_default()` silently build infinite-timeout HTTP clients | W3 | `REM-T09` | Subagent (`implementer`) |
| **P0-8** | P0 | Unbounded YAML alias expansion ("Billion Laughs" OOM DoS) in strategy DSL | W3 | `REM-T10` | Subagent (`implementer`) |
| **P0-9** | P0 | TUI out-of-bounds panic slicing `&snapshot.rsi14[start..end]` | W3 | `REM-T11` | Subagent (`implementer`) |
| **P2-5** | P2 | TUI `numfmt` double-round, `NaN` PF `9.99x`, hardcoded ANSI in `help.rs`, `cmdline` quotes | W3 | `REM-T11` | Subagent (`implementer`) |
| **Risk §3.2 #1** | P2 | Bare `fs::rename` in `saved_theme.rs:59` under Windows/OneDrive locks | W3 | `REM-T11` | Subagent (`implementer`) |
| **P1-1** | P1 | `ALGOPAL_HISTORY_DIR` breaks `config validate` (`unknown field`) | W4 | `REM-T12` | Subagent (`implementer`) |
| **P1-10** | P1 | Log redaction gaps & missing `0o600` log file permissions | W4 | `REM-T12` | Subagent (`implementer`) |
| **P2-2** | P2 | `ap-config` still locks `timezone` to `"UTC"` (Phase 1 message) | W4 | `REM-T12` | Subagent (`implementer`) |
| **P1-7** | P1 | `BarBuilder` reopens flushed buckets; `query_sql` `DISTINCT` keeps dupes | W4 | `REM-T13` | Subagent (`implementer`) |
| **P1-8** | P1 | Parquet writes uncompressed, fragmented, no `sync_all()` before rename | W4 | `REM-T13` | Subagent (`implementer`) |
| **P2-1** | P2 | `risk show` fails on fresh store after `mark set` (missing `DAY_ROLLED`) | W4 | `REM-T14` | Subagent (`implementer`) |
| **P2-3** | P2 | `AdxStream` warmup divergence, rolling-sum drift, unclamped Pearson `r` | W5 | `REM-T15` | Subagent (`implementer`) |
| **P2-4** | P2 | `ap-backtest` long-only spot limitation vs `ap-oms` margin/perp | W5 | `REM-T16` | Subagent (`implementer`) |
| **Risk §3.2 #2** | P2 | Synchronous `IndicatorSnapshot` on TUI reducer thread stalls large backtests | W5 | `REM-T17` | Subagent (`implementer`) |
| **P3-1** | P3 | Unmaintained `chrono` warning (RUSTSEC-2026-0543) & duplicate `base64`/`foldhash` | W6 | `REM-T18` | Lead |
| **Arch §3.1 #3** | P3 | Split `ap-oms/src/service/mod.rs` (>2,100 LOC god file) | W6 | `REM-T19` | Subagent (`implementer`) |
| **Arch §3.1 #1,#3** | P3 | Split `kraken/ws.rs` & `history.rs` + DuckDB feature-decoupling ADR | W6 | `REM-T20` | Subagent (`implementer`) |
| **P3-2** | P3 | Explicit stub-crate rustdocs & status tracking (`ap-ai/engine/mcp/plugin`) | W6 | `REM-T21` | Subagent (`docs-writer`) |
| **All** | Gate | Full verification gate, live CLI smoke script & `REMEDIATION-P5.md` report | W6 | `REM-T22` | Lead + `reviewer` |

---

## 3. Milestones, Projected Readiness & Wave Exit Gates

| Wave | Scope | Projected Score After Wave | Mandatory Exit Gate (Lead Runs All Commands) |
| :---: | --- | :---: | --- |
| **Baseline** | Audit snapshot (`2aef005`) | `4.5 / 10` | `nextest --workspace` FAILS (`LNK1140`), `deny`/`audit` FAIL, `kill` broken on daemon. |
| **W0** | Supply chain + Windows PDB link fix (`REM-T01..02`) | `5.5 / 10` | `cargo deny check`, `cargo audit`, `cargo clippy --workspace --all-targets -- -D warnings`, and **`cargo nextest run --workspace`** ALL exit `0`. |
| **W1** | Daemon IPC auth, kill switches, stop, rehydration, honest stubs (`REM-T03..05`) | `6.5 / 10` | Live isolated daemon smoke test proves `kill halt --book`, `kill flatten`, `kill resume`, `daemon stop`, offline-order rehydration, and non-zero exit on all 26 stubs. **Independent `reviewer` pass required.** |
| **W2** | OMS, Risk & Store financial invariants (`REM-T06..08`) | `7.5 / 10` | New regression tests prove every P0/P1 risk/OMS/store flaw fails before and passes after; `ap-testkit --features parity` (505/505) passes. **Independent `reviewer` pass required.** |
| **W3** | Input sandboxing & crash/DoS hardening (`REM-T09..11`) | `8.0 / 10` | Adversarial tests confirm DuckDB `read_text` rejected, 10k-deep Kraken JSON rejected without stack overflow, YAML alias bomb rejected, TUI short-RSI frame renders panic-free. |
| **W4** | Config, log redaction, Parquet durability & fresh-store UX (`REM-T12..14`) | `8.5 / 10` | `ALGOPAL_HISTORY_DIR` + non-UTC TZ pass `config validate`; Parquet files verified compressed; `mark set` -> `risk show` works; E2E daemon integration suite green. |
| **W5** | Indicator parity, opt-in perp backtest, async TUI indicators (`REM-T15..17`) | `8.8 / 10` | 505/505 golden parity green; streaming ≡ batch ADX property test passes; 250k-candle TUI load keeps render p99 `< 4 ms`. |
| **W6** | Hygiene, god-file modularization & final report (`REM-T18..22`) | `9.0 / 10` | Full workspace suite + web reference + Python + live smoke script green; `docs/rust-tui/reports/REMEDIATION-P5.md` committed; `PROGRESS.md` updated. |

---

## 4. Concurrency & Safety Rules for AI Orchestration

1. **Max 3 parallel subagents per wave.** Never dispatch two subagents that own any overlapping file path.
2. **Lead-only files:** Root `Cargo.toml`, `Cargo.lock`, `deny.toml`, `docs/rust-tui/PROGRESS.md`, `AGENTS.md`, `.github/**`. Subagents must NEVER edit these or run `git commit`/`checkout`/`reset`/`push`.
3. **Preserve pre-existing user work:** Before starting, check `git status` and never revert or stage unrelated dirty files (`agent-kit/README.md`, `agent-kit/skills/algopal-tui/SKILL.md`, `agent-kit/TUI_REDESIGN_PROMPT.md`, `docs/rust-tui/TUI_WEB_PARITY_PLUS_PLAN.md`, etc.).
4. **Preserve active soak watchdog:** Never terminate `soak.exe` or delete `$LOCALAPPDATA/algopal/soak/`.
5. **Windows build environment:** Always set `CARGO_TARGET_DIR="C:/Users/samue/.cargo-target/algopal"` (outside OneDrive) and export MSVC/Windows SDK paths per `docs/rust-tui/PROGRESS.md` §Local Rust build environment.
6. **Mandatory `reviewer` gate:** Waves **W1**, **W2**, and **W6** MUST pass an independent read-only `reviewer` subagent check against `agent-kit/skills/algopal-code-review/SKILL.md` before the lead commits or advances to the next wave.
7. **Golden parity lock:** `cargo nextest run -p ap-testkit --features parity` (505/505 golden outputs) and `npm run fixtures:check` must remain 100% green after every quant-touching wave (`W2`, `W3`, `W5`, `W6`).
