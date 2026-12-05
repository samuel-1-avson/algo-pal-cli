# Algo Pal: Build Progress

> **Single source of truth for build state.** The lead agent updates this file after every task. Subagents do not edit it.
> Status values: `todo` · `in-progress` · `blocked` · `review` · `done` · `skipped` (with reason)

| Field | Value |
| --- | --- |
| Current phase | **P0 review — awaiting approval to merge and start P1** |
| Autonomy mode | `gated` (stop at each phase end for human approval) |
| Active branch | `phase-0/reference-freeze` (created by P0-T01) |
| Reference tag | `web-reference-v0` → `1689d0f` (pre-existed from the planning session; verified and reused by P0-T01) |
| Last updated | 2026-12-05 by Phase 0 exit gate |

---

## Phase status

| Phase | Name | Status | Report |
| --- | --- | --- | --- |
| P0 | Prep and reference freeze | review | [PHASE-0](reports/PHASE-0.md) |
| P1 | Workspace, core types, CLI skeleton | todo | — |
| P2 | Market data and history store | todo | — |
| P3 | Quant core with golden parity | todo | — |
| P4 | TUI v1 | todo | — |
| P5 | Engine, OMS, risk, bots, daemon | todo | — |
| P6 | AI and agents | todo | — |
| P7 | MCP, plugins, coding agents | todo | — |
| P8 | Testnet and broker paper venues | todo | — |
| P9 | Hardening and v1.0 | todo | — |
| P10 | Gated live trading (post-1.0) | not planned | — |

---

## Next phase task board: P1 (draft, not started)

The archived P0 board is in [reports/PHASE-0.md](reports/PHASE-0.md#appendix-archived-task-board). Full Phase 1 instructions are in the ROADMAP §4.

| ID | Task | Depends on | Owner | Status |
| --- | --- | --- | --- | --- |
| P1-T01 | Workspace scaffolding: `Cargo.toml`, workspace deps/lints, `rust-toolchain.toml`, `deny.toml`, `rustfmt.toml`, 16 empty `ap-*` crates | — | lead | todo |
| P1-T02 | `ap-core`: port `lib/types.ts` domain types with wire-compatible serde | T01 | subagent | todo |
| P1-T03 | `ap-core`: `Price`/`Qty`/`Money` over `rust_decimal`, ULID ids, `Clock` (`WallClock`/`SimClock`) | T01 | subagent | todo |
| P1-T04 | `instruments.toml` with 33 instruments + session-calendar ids | T02 | subagent | todo |
| P1-T05 | `ap-config`: paths, layered figment config, validation, `config path|validate` | T01 | subagent | todo |
| P1-T06 | `ap-cli`: clap tree for every noun, `--json`, completions, friendly unimplemented messages | T02, T05 | subagent | todo |
| P1-T07 | `tracing` logging, secret redaction, rolling file logs | T01 | subagent | todo |
| P1-T08 | Rust CI matrix (Windows/macOS/Linux): fmt, clippy `-D warnings`, nextest, deny, audit | T01 | lead | todo |
| P1-T09 | `ap-testkit`: deserialize every golden fixture into `ap-core` types | T02, T03 | test-engineer | todo |
| P1-T10 | Phase 1 exit gate and report | all | lead | todo |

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

---

## Blockers and needs-human

| ID | Raised | Task | What is needed | Status |
| --- | --- | --- | --- | --- |
| | | | | |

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
