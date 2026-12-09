# Audit remediation — live status board

This file is the running record for the `REM-T*` program defined in
`docs/rust-tui/REMEDIATION_IMPLEMENTATION_PLAN.md` and sequenced by
`docs/rust-tui/REMEDIATION_ROADMAP.md`. `PROGRESS.md` stays the phase board;
this file tracks remediation alone.

Baseline audit: `AUDIT_REPORT.md` (30 findings: 12 P0, 10 P1, 6 P2, 2 P3).
Branch: `phase-5/engine-oms-risk`.

## How this run is orchestrated

- One task at a time within a wave, with a verification gate after each.
  Rationale: every crate in this workspace shares one `CARGO_TARGET_DIR`, so
  `cargo` serialises on the build-directory lock anyway; and `ap-cli`, `ap-tui`
  and `ap-api` sit on top of each other in the dependency graph, so an edit in
  one crate can be picked up half-written by another task's build. Sequential
  execution removes both hazards at no real throughput cost.
- Every task is implemented by a subagent with an explicit `YOU OWN` file list,
  then re-verified by the lead with the task's own acceptance commands before
  the lead commits. Nothing is marked done on a subagent's self-report.
- No task edits `Cargo.toml`, `Cargo.lock` or `PROGRESS.md` except the
  lead-owned tasks (`REM-T01`, `REM-T02`, `REM-T18`, `REM-T22`).

## Status

| Task | Wave | Scope | Status | Commit / note |
| --- | --- | --- | --- | --- |
| REM-T01 | W0 | `serde`/`serde_core`/`serde_derive`/`serde_json` off yanked + RUSTSEC advisories | **done** | `5ee9cff` |
| REM-T02 | W0 | `[profile.dev]`/`[profile.test]` debuginfo caps for MSVC `LNK1140` | **done** | `f317f31`, D-062 |
| REM-T03 | W1 | `ap-api`: owner-only IPC, JSON-RPC 2.0 codes, typed kill/stop params | **done** | `0f10ffb` |
| REM-T04 | W1 | `ap-cli` + `ap-oms`: kill over daemon IPC, real `daemon stop`, restart rehydration | split | `T04a` = `ap-oms` rehydration (running), `T04b` = `ap-cli` kill/stop routing |
| REM-T05 | W1 | `ap-cli`: 26 stub commands exit non-zero and report `ok: false` | **done** | `cb4f256` |
| REM-T06 | W2 | `ap-risk`: per-book `reduce_only` isolation, `contract_multiplier`, short margin | todo | |
| REM-T07 | W2 | `ap-store`: risk policy + book budget enforced in `Projection::validate` | todo | |
| REM-T08 | W2 | `ap-oms`: worst-case limit sizing, atomic `preview()`, bracket take-profit, funding checkpoint, monotonic ids | todo | |
| REM-T09 | W3 | `ap-data`: DuckDB external access off, WS JSON depth cap, no unbounded timeouts | todo | |
| REM-T10 | W3 | `ap-strategy`: YAML alias/depth/node/size caps | todo | |
| REM-T11 | W3 | `ap-tui`: RSI slice clamps, `numfmt`, NaN PF, ANSI, cmdline quoting, theme rename | todo | |
| REM-T12 | W4 | `ap-config`: `ALGOPAL_HISTORY_DIR`, IANA timezone validation, log redaction + `0600` | todo | |
| REM-T13 | W4 | `ap-data`: bar dedup high-water mark, compressed Parquet, `sync_all` | todo | |
| REM-T14 | W4 | `ap-cli`: fresh-store `risk show`, daemon/kill/rehydration integration tests | todo | |
| REM-T15 | W5 | `ap-indicators`: `AdxStream` warmup parity, rolling-sum drift, Pearson clamp | todo | |
| REM-T16 | W5 | `ap-backtest`: opt-in margin/short/leverage/funding model, default parity kept | todo | |
| REM-T17 | W5 | `ap-tui`: `IndicatorSnapshot` off the reducer thread | todo | |
| REM-T18 | W6 | Lead: `chrono` advisory tracking, dependency dedupe | todo | |
| REM-T19 | W6 | `ap-oms`: split `service/` into modules | todo | |
| REM-T20 | W6 | `ap-data`: split crate, DuckDB feature ADR | todo | |
| REM-T21 | W6 | Stub-crate rustdocs (`ap-ai`, `ap-engine`, `ap-mcp`, `ap-plugin`) | todo | |
| REM-T22 | W6 | Lead + reviewer: full gate, `reports/REMEDIATION-P5.md` | todo | |

## Wave gates

| Wave | Gate | Result |
| --- | --- | --- |
| W0 | `cargo deny check`, `cargo audit`, `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo nextest run --workspace` | **PASS** 2026-12-09: deny `advisories ok, bans ok, licenses ok, sources ok`; audit clean except the tracked `chrono` advisory; fmt 0; clippy 0; nextest 1788 passed, 8 skipped, 0 failed |

## Deviations from the written plan

- **D-REM-1 (sequencing).** The roadmap allows parallel tasks inside a wave.
  This run executes each wave sequentially (see "How this run is orchestrated")
  because one shared build directory and the crate dependency edges make
  parallel builds unsafe, not merely slow. No task's acceptance criteria change.
- **D-REM-2 (`kill --book`).** The plan text says to make `--book` scope the
  kill switch. D-049 (5) makes the level account-wide on purpose. The fix will
  keep the account-wide safety semantics and make the command's reporting
  honest about what it halted, rather than narrowing a safety control.

## Found during remediation (not in the original 30)

- **REM-B1 — `kill --reason` never reaches the ledger.** `kill::set` prints
  `args.reason` but never passes it to `OmsService::set_kill_switch`, which has
  no reason parameter; the `KILL_SWITCH_SET` event therefore records whatever
  reason the service invents. Fixing it needs an `ap-oms` signature change, so
  it belongs with REM-T08 rather than W1.
- **REM-B2 — `Outcome::Stub` had two construction paths.** `Dispatched::stub()`
  set `exit: 0` and `From<Outcome>` hardcoded `exit: 0`, so a per-constructor
  fix would have missed `strategy promote`, `config edit` and `secrets *`.
  Fixed in REM-T05 by deriving the exit status from the outcome.

## Open questions for the human

None yet.
