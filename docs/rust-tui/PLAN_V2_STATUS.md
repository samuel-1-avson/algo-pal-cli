# Algo Pal — Path to 9 v2 Live Execution Board & Build Memory

> **Single source of truth for day-to-day execution of [`PATH_TO_9_IMPLEMENTATION_PLAN_V2.md`](./PATH_TO_9_IMPLEMENTATION_PLAN_V2.md).**
> Every builder session MUST read this file before writing code and update it after every completed micro-slice.

## 1. Current State Snapshot

| Field | Value |
| --- | --- |
| **Active branch** | `phase-5/engine-oms-risk` (local only, unpushed) |
| **Baseline commit** | `cef9f65` (`D-112` `[KILL]` button on top of `d803f93` `D-111` caller identity) |
| **Active package / slice** | `T-00a` → Slice 2: **`AP-028`** (bot registry named per ledger, fail closed on read/write error) — **NEXT** (Slice 1 `AP-027` done, uncommitted) |
| **Active Run 4 Guardrail** | **DO NOT TOUCH** `C:\Users\samue\.algopal\soak-e07c` (pid 19480, scheduled task `Algo Pal daemon check (7-day run)`, `bin\algopal-20261214.exe`). Ends **`2026-12-21T03:30Z`**. Read-only inspection only. |
| **Next doc IDs** | Decision: **`D-114`** · Backlog: **`B-73`** |
| **Last known full gate** | `2026-12-14` (`AP-027` uncommitted): 2,321 passed, 10 skipped; parity 6/6; fmt/clippy/doctests/deny/audit exit 0 |
| **Build target & cleanup** | `CARGO_TARGET_DIR` = `C:/Users/samue/.algopal-audit-20261213/target` (18.98 GB, C: 47.90 GB free after Tier-1 clean) · Cleanup: `bash scripts/dev/plan-gate.sh cleanup --dry-run` |

### Gate Progress Summary (45 Core + 2 Optional = 47 Packages)

| Gate | Scope | Done | In Progress | Remaining | Status |
| --- | --- | ---: | ---: | ---: | --- |
| **G1 — Trust Loop** | `T-00a..T-07a` (10 pkgs) | 0 | 1 (`T-00a` partial: `D-112` committed, `AP-027` done uncommitted) | 9 | Sprint 0 active (`T-00a` safe during Run 4) |
| **G2 — Prove & Ship** | `V-01..V-06` (7 pkgs) | 0 | 0 | 7 | `V-01`, `V-02a` safe during Run 4 |
| **G3 — Research Depth** | `R-01a..R-04` (+ opt `R-05`) | 0 | 0 | 5 (+1 opt) | Queued after `T-01` |
| **G4 — Onboarding & Ops** | `O-01..O-05` (6 pkgs) | 0 | 0 | 6 | `O-01`, `O-01a` safe during Run 4 |
| **G5 — Audited MCP** | `M-01..M-07` (+ opt `M-08`) | 0 | 0 | 7 (+1 opt) | Queued after `V-04` + `T-04` |
| **G6 — Plugins & Hosts** | `P-00a..P-05` (6 pkgs) | 0 | 0 | 6 | Queued after `V-01` / `M-05` |
| **G7 — Venue Realism** | `N-01..N-04` (4 pkgs) | 0 | 0 | 4 | Queued after `T-03`, `T-07a`, `P-00a` |

---

## 2. Active Package Micro-Slices (`T-00a` — All Safe During Run 4)

Work **strictly one slice at a time** (RED failing test -> smallest fix -> targeted test -> full gate once -> real binary on practice ledger -> update docs/memory -> review diff -> ask owner before commit):

- [x] **Slice 0 (`D-112`):** App `[KILL]` button & `Tier::Guard` halt-only access — committed at `cef9f65`
- [x] **Slice 1 (`AP-027`):** `algopal audit verify --store <missing>` fails closed with non-zero exit — **DONE 2026-12-14 (uncommitted; awaiting owner approval)**
- [ ] **Slice 2 (`AP-028`):** Name bot registry per ledger & fail closed on I/O error instead of silently overwriting — **ACTIVE NEXT**
- [ ] **Slice 3 (`AP-031`):** Add random/UUID suffix to `flatten` client order IDs to prevent collisions
- [ ] **Slice 4 (`B-67`):** Fix env URL override conflict in `ap-config`
- [ ] **Slice 5 (D-111 limit):** Atomically clean stale `<endpoint>.app.token` on daemon startup/shutdown
- [ ] **Slice 6 (D-112 limit):** Word-wrap long TUI modal/toast messages so `--store` commands are never truncated
- [ ] **Slice 7 (H.3 bug):** Fix TUI 500-bar backtest cap (`crates/ap-tui/src/state.rs:3052`) when `--from` asks for more
- [ ] **Slice 8 (H.3 bug):** Fix debug-only `SYS CRITICAL` false alarm in TUI status strip (`crates/ap-tui/src/chrome.rs:172`)

---

## 3. Master 47-Package Board

Legend: `[ ]` Pending · `[~]` In Progress · `[x]` Done · `[!]` Blocked · `SAFE NOW` = does not restart Run 4 or change Run 4 ledger schema

### WS1 — Trust Loop & Phase 5 Closeout (Gate G1)
| Status | ID | Package | Deps | Run 4 Constraint | Commit(s) | Notes |
| :---: | --- | --- | --- | --- | --- | --- |
| `[~]` | `T-00a` | Quick AP/B bugs & TUI polish (`AP-027/028/031`, `B-67`, stale token, wrap, 500-bar, `SYS CRITICAL`) | — | **SAFE NOW** | `cef9f65` (`D-112`) | Next slice: `AP-027` |
| `[ ]` | `T-01` | Close & publish 7-day Run 4 (`docs/rust-tui/reports/PHASE-5.md`) | — | **WAIT `2026-12-21T03:30Z`** | — | Remove scheduled task after close |
| `[ ]` | `T-02` | Exact per-book/actor daily budgets (`B-54`) | `T-01` | After Run 4 | — | — |
| `[ ]` | `T-03` | Complete restart reconciliation (GTD/trailing/venue drift) + `B-70` | `T-02` | After Run 4 | — | — |
| `[ ]` | `T-03a` | `AP-022` O(1) append + Phase 5 CLI (`risk set`, deposits/resets, `import web-sqlite`, `bots logs`, `strategy promote`, `audit export`) + governance jobs | `T-01` | After Run 4 | — | — |
| `[ ]` | `T-04` | Ledger caller identity (`B-72`, Schema v3) | `T-03` | **WAIT `2026-12-21T03:30Z`** | — | Reuse `ap_api::access::Client` |
| `[ ]` | `T-04a` | `AP-023` Slice 3 — TUI Order Ticket (narrow app tier: `order.preview`/`confirm`/`cancel` only, NEVER `Operator`) | `T-04` | Strictly after `T-04` | — | Keep `flatten` & kill-clear denied |
| `[ ]` | `T-05` | Bar fidelity (`B-65` incl. partial first bar), Parquet compaction (`B-64`), HL `fastAssetCtxs` (`B-07`), clock skew (`B-58c`), LSE/Xetra holidays (`B-09`) | `T-01` | After Run 4 | — | — |
| `[ ]` | `T-06` | Money-path property tests & invariants | `T-02`, `T-03` | After Run 4 | — | — |
| `[ ]` | `T-07a` | Online SQLite backup/restore, DuckDB memory caps, HTTP 429 pacing | `T-03a` | After `T-03a` | — | — |

### WS2 — Verification, CI & Release Engineering (Gate G2)
| Status | ID | Package | Deps | Run 4 Constraint | Commit(s) | Notes |
| :---: | --- | --- | --- | --- | --- | --- |
| `[ ]` | `V-01` | Hash-stamped preflight gate | — | **SAFE NOW** | — | — |
| `[ ]` | `V-02a` | Licenses (`LICENSE-MIT`/`APACHE`), `THIRD_PARTY_NOTICES.md`, `AP-025` hygiene | `V-01` | **SAFE NOW** | — | — |
| `[ ]` | `V-02` | Real 3-OS GitHub Actions CI (Linux/macOS/Windows, pinned SHAs) | `V-01` | **SAFE NOW** | — | — |
| `[ ]` | `V-03` | 7 `cargo-fuzz` parser targets | `V-01` | **SAFE NOW** | — | — |
| `[ ]` | `V-04` | Freeze IPC v1 contract (`1 MiB` line cap, golden fixtures, deprecate pre-D-111 fallback) | `V-01`, `T-00a` | Deprecate fallback after Run 4 | — | — |
| `[ ]` | `V-05` | 3-OS signed release pipeline + SBOM + checksums | `V-02`, `V-02a`, `O-01a` | — | — | — |
| `[ ]` | `V-06` | Criterion performance regression gate | `V-01`, `T-03a` | — | — | — |

### WS3 — Statistical Research Depth (Gate G3)
| Status | ID | Package | Deps | Run 4 Constraint | Commit(s) | Notes |
| :---: | --- | --- | --- | --- | --- | --- |
| `[ ]` | `R-01a` | CPCV, Deflated Sharpe (DSR), PBO backend | `T-01` | — | — | — |
| `[ ]` | `R-01` | TUI Walk-Forward + CPCV surfaces | `R-01a`, `O-04` | — | — | — |
| `[ ]` | `R-02` | Reality-Check statistical verdict | `R-01a` | — | — | — |
| `[ ]` | `R-03` | Offline self-contained HTML tearsheet | `R-01`, `R-02` | — | — | — |
| `[ ]` | `R-04` | Shadow-mode strategy arena | `R-02`, `T-05` | — | — | — |
| `[ ]` | `R-05` | *(Optional post-24w)* Order-flow CVD & tick replay | `R-04` | — | — | Optional |

### WS4 — Onboarding, Docs & Operations (Gate G4)
| Status | ID | Package | Deps | Run 4 Constraint | Commit(s) | Notes |
| :---: | --- | --- | --- | --- | --- | --- |
| `[ ]` | `O-01` | Rewrite `README.md`, `SECURITY.md`, `PRIVACY.md` | — | **SAFE NOW** | — | — |
| `[ ]` | `O-01a` | Fix installer (`AP-029`) + Homebrew/Scoop/Winget manifests | `O-01` | **SAFE NOW** | — | — |
| `[ ]` | `O-02` | `algopal tour` interactive offline onboarding | `O-01`, `T-01` | — | — | — |
| `[ ]` | `O-03` | `doctor --json` (incl. stale tokens), `daemon health --json`, price alerts + webhooks, `OPERATIONS.md` + 4 runbooks | `T-03`, `T-07a` | — | — | — |
| `[ ]` | `O-04` | TUI 80x24 & 200x60 `insta` snapshots, `[KILL]` mouse-click test, News/Calendar empty state (`B-73`), `--plain`/`NO_COLOR` tests | `O-01` | **SAFE NOW** (after `O-01`) | — | — |
| `[ ]` | `O-05` | Versioned `mdBook` documentation site | `O-02`, `V-05` | — | — | — |

### WS5 — Audited MCP Platform (Gate G5)
| Status | ID | Package | Deps | Run 4 Constraint | Commit(s) | Notes |
| :---: | --- | --- | --- | --- | --- | --- |
| `[ ]` | `M-01` | `ap-mcp` skeleton over frozen IPC v1 + stdio transport | `V-04`, `T-04` | — | — | — |
| `[ ]` | `M-02` | Tier T0 read-only tools + cursor pagination | `M-01` | — | — | — |
| `[ ]` | `M-03` | Standard JSON envelope, typed errors, per-client rate limits | `M-02` | — | — | — |
| `[ ]` | `M-04` | Tier T1 draft proposals + idempotency keys | `M-03` | — | — | — |
| `[ ]` | `M-05` | Tier T2 human approval queue (CLI + TUI review) | `M-04` | — | — | — |
| `[ ]` | `M-06` | Agent strategy authoring loop (DSL validate -> backtest -> compare) | `M-04` | — | — | — |
| `[ ]` | `M-07` | MCP conformance & adversarial security suite | `M-05`, `M-06` | — | — | — |
| `[ ]` | `M-08` | *(Optional post-24w)* Streamable HTTP MCP transport | `M-07` | — | — | Optional |

### WS6 — Plugins & Agent Hosts (Gate G6)
| Status | ID | Package | Deps | Run 4 Constraint | Commit(s) | Notes |
| :---: | --- | --- | --- | --- | --- | --- |
| `[ ]` | `P-00a` | OS keyring secrets + IPC token rotation CLI | `V-01` | **SAFE NOW** (after `V-01`) | — | — |
| `[ ]` | `P-01` | Sandboxed Extism WASM plugin host | `M-05`, `P-00a` | — | — | — |
| `[ ]` | `P-02` | Six plugin kinds (indicator, strategy, risk, feed, exporter, alert) | `P-01` | — | — | — |
| `[ ]` | `P-03` | Plugin CLI & signed local/remote registry | `P-01` | — | — | — |
| `[ ]` | `P-04` | Reference polyglot plugins (Rust, Python, TypeScript) | `P-02` | — | — | — |
| `[ ]` | `P-05` | Hermes native plugin + Claude/Codex/Cursor host recipes | `M-07` | — | — | — |

### WS7 — Multi-Venue Testnet Realism (Gate G7)
| Status | ID | Package | Deps | Run 4 Constraint | Commit(s) | Notes |
| :---: | --- | --- | --- | --- | --- | --- |
| `[ ]` | `N-01` | Hyperliquid testnet `ExecutionVenue` adapter | `T-03`, `T-07a`, `P-00a` | Owner approval before any external order | — | — |
| `[ ]` | `N-02` | Alpaca paper `ExecutionVenue` adapter | `N-01` | Owner approval before any external order | — | — |
| `[ ]` | `N-03` | OANDA practice `ExecutionVenue` adapter | `N-01` | Owner approval before any external order | — | — |
| `[ ]` | `N-04` | Cross-venue `ExecutionVenue` conformance suite | `N-02`, `N-03` | — | — | — |

---

## 4. Step-by-Step Build Memory Log (Append-Only)

> **Rule for every builder session (including DeepSeek V4.1 Flash):** Append one compact block here after EVERY finished micro-slice (and whenever stopping mid-task) so the next turn or model can resume with zero guessing.

### Entry 000 — 2026-12-14 (Plan v2 Finalized & Builder Harness Ready)
- **Baseline:** `phase-5/engine-oms-risk` @ `cef9f65` (19 commits ahead of origin, nothing pushed).
- **Done:** Merged Appendix H from stop-button session into `PATH_TO_9_IMPLEMENTATION_PLAN_V2.md` (45 core + 2 optional = 47 packages, 203d P50 / 327d P80); created `PLAN_V2_STATUS.md`, `scripts/dev/cargo-cleanup.{py,sh,ps1}`, `scripts/dev/plan-gate.sh`, and Hermes builder skill `algopal-path-to-9-builder`.
- **Disk snapshot:** `C:/Users/samue/.algopal-audit-20261213/target` is ~27 GB (`13.3 GB` `.pdb`, `9.2 GB` older duplicate hashes in `deps/`); `C:` has ~43 GB free. Cleanup tested `--dry-run` only (no files deleted without owner approval).
- **Not tested:** Did not re-run the 10-minute full `all.sh` gate; did not touch live Run 4 (`pid 19480`, `soak-e07c`).
- **Next exact step:** Wait for owner's yes, then execute **`T-00a` Slice 1 (`AP-027`)** — write failing test for `algopal audit verify --store <missing-path>`, confirm RED, apply smallest fix, run targeted test + `bash scripts/dev/plan-gate.sh full`, verify real `algopal.exe` on a nonexistent practice path, update docs/status, and ask before committing.

### Entry 001 — 2026-12-14 (`T-00a` / Slice 1: `AP-027`)
- **Status:** DONE (awaiting owner approval to commit)
- **Cleanup first:** `plan-gate.sh cleanup --apply --prune-pdbs` → `27.49 GB -> 11.61 GB` (`15.88 GB` freed, `1,665` items: `8,739 MB` dup-hash + `7,518 MB` pdb-symbol; `C:` free `39.38 -> 55.02 GB`; `libduckdb-sys` preserved, Run 4 untouched). After the full gate the target grew to `21.0 GB`; a Tier-1 `cleanup --apply` freed another `2.02 GB` (`18.98 GB`, `C:` free `47.90 GB`).
- **RED test proof:** `ap-cli::ledger_commands::i_audit_verify_explicit_missing_store_fails_closed` failed with exit code `Some(0)` (expected `Some(1)`), stdout `no ledger at ...\data\typo.sqlite`, empty stderr. (First build after cleanup recompiled `libduckdb-sys` + `duckdb` + `ap-data`/`ap-tui`/`ap-cli`, 6m54s.)
- **Change:** `crates/ap-cli/src/commands/audit.rs` — `verify()` now returns `CliError::new(ErrorKind::Config, "no ledger at <path>; `--store` must name an existing ledger file")` when `--store` is explicit and the file is missing (exit 1, text + JSON `status: error`); default path missing stays exit 0 first-run state; module doc updated. `crates/ap-cli/tests/ledger_commands.rs` — new test `i_audit_verify_explicit_missing_store_fails_closed` (covers exit 1, stderr, JSON envelope, and default-path exit 0).
- **Verification:** targeted `1 passed, 248 skipped`; full gate `FULL GATE PASSED` — fmt/clippy/doctests/deny/audit exit 0, `2321 passed, 10 skipped`, parity `6 passed`; real `algopal.exe` on isolated `iso/` sandbox: `audit verify --store ...nope-does-not-exist.sqlite` → exit 1 `error: no ledger at ...; --store must name an existing ledger file`; `--json` → exit 1 `{"status":"error","ok":false,"error":{"kind":"config",...}}`; `audit verify` (no `--store`) → exit 0 `no ledger at ...\iso\data\ledger.sqlite`.
- **Not tested:** Linux/macOS; `audit tail` with a missing `--store` (left unchanged on purpose); Run 4 (not touched).
- **Commit:** uncommitted — awaiting owner approval (`audit.rs`, `ledger_commands.rs`, plus the uncommitted Plan v2 harness files from Entry 000).
- **Next exact step:** **`T-00a` Slice 2 (`AP-028`)** — failing test for bot registry naming per ledger + fail-closed read/write errors.

<!-- APPEND NEW ENTRIES BELOW USING THIS FORMAT:
### Entry NNN — YYYY-MM-DD (<Task ID> / <Slice>)
- **Status:** DONE | IN_PROGRESS | BLOCKED
- **RED test proof:** `<crate>::<test_name>` failed because `<exact reason>`
- **Change:** `<file:line>` — `<1-line summary>`
- **Verification:** targeted `<pass/fail>`, full gate `<pass/fail + counts>`, real binary `<exact command & result>`
- **Cleanup:** `cargo-cleanup` `<action & GB freed>`
- **Not tested:** `<honest list>`
- **Commit:** `<uncommitted awaiting approval | sha>`
- **Next exact step:** `<single concrete next slice>`
-->
