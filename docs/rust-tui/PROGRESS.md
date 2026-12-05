# Algo Pal: Build Progress

> **Single source of truth for build state.** The lead agent updates this file after every task. Subagents do not edit it.
> Status values: `todo` · `in-progress` · `blocked` · `review` · `done` · `skipped` (with reason)

| Field | Value |
| --- | --- |
| Current phase | **P0: Prep and reference freeze** |
| Autonomy mode | `gated` (stop at each phase end for human approval) |
| Active branch | `phase-0/reference-freeze` (created by P0-T01) |
| Reference tag | `web-reference-v0` → `1689d0f` (pre-existed from the planning session; verified and reused by P0-T01) |
| Last updated | 2026-12-05 by Phase 0 build session |

---

## Phase status

| Phase | Name | Status | Report |
| --- | --- | --- | --- |
| P0 | Prep and reference freeze | todo | — |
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

## Current phase task board: P0

Full instructions for every task are in `agent-kit/skills/algopal-phase0-reference-freeze/SKILL.md`.

| ID | Task | Depends on | Owner | Status | Commit | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| P0-T01 | Environment check, reference tag, phase branch, commit planning docs and kit | — | lead | done | 49df44d | Tag pre-existed at 1689d0f; reused. Node 24.20.0, npm 11.19.0, Rust 1.98.1. Kit skills installed to `~/.hermes/skills/algopal/`. |
| P0-T02 | Untrack runtime DB, fix `.gitignore` | T01 | lead | done | 61fdb1f | `.quant-os-data/` untracked and ignored; dev server smoke test passed (Next 15.5.29, port 3100, stopped). |
| P0-T03 | TypeScript test runner + scripts; npm canonical; get tests green or quarantined | T02 | lead | done | bacec02 | npm canonical, `bun.lock` removed, `package-lock.json` committed, tsx 4.23.15. `typecheck` green; 75/75 tests pass, 0 skipped. Stale post-1689d0f `generateSampleTickCsv` imports localized in the UI/test; test fixture types aligned with `lib/types.ts`. |
| P0-T04 | Web CI workflow; remove `ignoreDuringBuilds`; single ESLint config | T03 | subagent | done | d781aa7 | CI workflow added; `.eslintrc.json` deleted; `next.config.ts` cleaned. `eslint.config.mjs` needed no rule downgrades: lint was clean. Verified lint, typecheck, 75/75 tests, build. |
| P0-T05 | Record frozen candle datasets + manifest | T03 | subagent | done | 7576156 | 3000 BTC 1h, 3000 ETH 15m, 2000 SPY 1h, 3000 EURUSD 1h, 720 PAXG 1d. Closed bars only; gaps reported not filled; MANIFEST hashes verified independently. |
| P0-T06 | Golden fixture exporter + `fixtures:check` | T05 | lead | done | f438f98 | 485 golden files + 20 DSL inputs, 17 MB. Gzip above 64 KiB (D-002); snapshot scalars (D-003). `fixtures:check` passed twice; 3 signal spot-checks and one backtest total-return matched. |
| P0-T07 | Interim web fixes H2, H3, S2, S4 | T06 | subagent | done | f9e559b | UTC day roll + `dailyStartAt` + DAY_ROLLED audit; closed-bar bot evaluation + per-bar claim (`claimBotBarEvaluation`) using the series fetch time; VIEWER/TRADER auth on engine GET, backtests, bots metrics/analyze, quant, ai/*; 20/min AI token bucket; webhook origin redaction. Independent reviewer required UI bearer-token propagation and the cached-partial-bar fix; both resolved. 93 tests, fixtures byte-identical, build green. |
| P0-T08 | Correct `docs/IMPLEMENTATION_STATUS.md` | T01 | subagent | done | 2911658 | Corrected against audit §3/§7; 14 feature rows with reasons + audit links; link check clean. |
| P0-T09 | ADR stubs 001–012 | T01 | subagent | done | e782772 | 12 ADRs + index; all required sections present; relative link check clean. |
| P0-T10 | Rust toolchain and cargo tools installed and recorded | T01 | lead | done | | rustc/cargo 1.98.1, clippy 0.1.98, rustfmt 1.9.0-stable, nextest 0.9.152, deny 0.22.3, insta 1.49.0, audit 0.23.0. `CARGO_TARGET_DIR` persisted for bash and PowerShell. cargo tools need a VS developer environment (`vcvars64`) on this host. |
| P0-T11 | Exit verification, Phase 0 report, stop for approval | all | lead | todo | | |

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

---

## Session log

One line per working session: date, phase, tasks touched, outcome.

- 2026-12-05: planning session created the docs and the agent kit. No build work yet.
- 2026-12-05: Phase 0 build session started. P0-T01 done (branch, tag verified, planning docs committed).
- 2026-12-05: P0-T02 done (DB untracked, dev smoke test). P0-T03 done (npm canonical, 75/75 tests, typecheck green).
- 2026-12-05: P0-T04/T05/T06/T09 done (CI, datasets, golden fixtures, ADRs). Wave 4 (T07 fixes, T08 status doc) launched; T10 toolchain installing.
- 2026-12-05: P0-T08 done (status matrix corrected). P0-T10 done (all cargo tools installed). B-01 fixed (tsbuildinfo untracked, LF attributes added). T07 under independent review.
- 2026-12-05: P0-T07 done after reviewer fixes (UI auth propagation, per-bar claim, cached partial bars). All Phase 0 tasks done; running the exit gate.
