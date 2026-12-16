# Algo Pal — Path to 9 v2 Live Execution Board & Build Memory

> **Single source of truth for day-to-day execution of [`PATH_TO_9_IMPLEMENTATION_PLAN_V2.md`](./PATH_TO_9_IMPLEMENTATION_PLAN_V2.md).**
> Every builder session MUST read this file before writing code and update it after every completed micro-slice.

## 1. Current State Snapshot

| Field | Value |
| --- | --- |
| **Active branch** | `phase-5/engine-oms-risk` (tracked by `origin/phase-5/engine-oms-risk`, pushed through `T-03a` (`D-141`–`D-150`); `T-03` (`D-140`) and `T-02` (`D-139`) landed earlier; `main` was last fast-forwarded to this branch through `af29947` on 2026-12-15 and has not been moved since) |
| **Baseline commit** | `8f51c6b` (`P-00a` on `64a359a` `O-04` TUI robustness, on `1d22cfb` `V-04` IPC contract freeze, on `9ae7045` `V-03` fuzz targets, on `6cf1ed7` `V-02` pinned workflows, on `8bd5f45` `V-01` preflight, on `1120d1b` `O-01a` installer/packaging, on `633fc95` `V-02a` licenses/metadata, on `6c5ab04` `O-01` docs, on `55137b5` `T-00a` slices 2–8) |
| **Active package / slice** | **`T-04` Ledger caller identity (`B-72`, Schema v3) — READY:** next exact package in WS1 after `T-03a` DONE (`D-141`–`D-150`: `risk set`, `paper`, `import web-sqlite`, `bots logs`, `strategy promote`, `audit export`, governance jobs, `AP-022` O(1) append with `append_scaling` bench). Prior: `T-03` DONE (`D-140`), `T-02` DONE (`D-139`), `T-01` DONE (`D-138`), soak deferred to `B-79`. |
| **Active Run Guardrail** | **NO LIVE SOAK — Run 5 ENDED 2026-12-15T22:16:56Z by owner directive (`D-138`).** `soak-run5-20261215` is read-only evidence; do not resume or write to it; supervisor task `Algo Pal soak supervisor (Run 5)` is **Disabled**. `soak-e07c` remains archived read-only. Code freeze for daemon/OMS/ledger work is **lifted** so implementation can continue; fresh soak tracked as `B-79`. |
| **Next doc IDs** | Decision: **`D-151`** · Backlog: **`B-80`** (`B-76` tracks pre-D-111 IPC fallback removal; `B-79` tracks post-implementation fresh soak; `B-78` elevated pre-logon supervision) |
| **Last known full gate** | `2026-12-16` `bash scripts/dev/plan-gate.sh full --no-cleanup` on complete `T-03a`: **FULL GATE PASSED** — fmt exit 0, clippy exit 0, nextest **2,454 passed, 12 skipped**, parity **6/6**, doctests exit 0, deny exit 0, audit exit 0; cleanup not run (warm DuckDB preserved) |
| **Build target & cleanup** | `CARGO_TARGET_DIR` = `C:/Users/samue/.cargo-target/algopal` in this run; `C:` free 55 GB after the `T-03` gate (warm DuckDB kept; cleanup pending) · Cleanup: `bash scripts/dev/plan-gate.sh cleanup --dry-run` |
| **Owner-approved operating protocol (2026-12-14, `D-120`)** | Lead commits each finished gated slice locally without a per-commit ask; approved commits are pushed to `origin/phase-5/engine-oms-risk` as we go; merge, tags/releases, branch ops, deletes, history rewrites and stopping live services still need a fresh yes (one action each). Cleanup `--apply` freely; `--prune-pdbs` only when C: free < 15 GB. Up to 5 parallel subagents on disjoint crates; one full gate per integrated wave; branch stays `phase-5/engine-oms-risk`; `T-01` closeout pre-approved at `2026-12-21T03:30Z` (never before). |

### Gate Progress Summary (45 Core + 2 Optional = 47 Packages)

| Gate | Scope | Done | In Progress | Remaining | Status |
| --- | --- | ---: | ---: | ---: | --- |
| **G1 — Trust Loop** | `T-00a..T-07a` (10 pkgs) | 5 (`T-00a` `55137b5`, `T-01` `D-138`, `T-02` `D-139`, `T-03` `D-140`, `T-03a` `D-141`–`D-150`) | 0 | 5 | `T-03a` complete (this commit); `T-04` next, `T-05`/`T-07a` unblocked in plan order |
| **G2 — Prove & Ship** | `V-01..V-06` (7 pkgs) | 3 (`V-01` `8bd5f45`, `V-02a` `633fc95`, `V-03` `9ae7045`) | 2 (`V-02` `6cf1ed7` blocked by GitHub billing lock `DEC-01`; `V-04` `1d22cfb` partial until post-Run-4 fallback removal `B-76`) | 2 | `V-04` fallback removal waits for `T-04`; `V-05` needs signed release/v2 CI; `V-06` needs `T-03a` |
| **G3 — Research Depth** | `R-01a..R-04` (+ opt `R-05`) | 4 (`R-01a` `f12917d`, `D-132`; `R-02` `7a4c4a9`, `D-133`; `R-01` `af29947`, `D-136`; `R-03` `f352501`, `D-137`) | 0 | 1 (+1 opt) | `R-01` and `R-03` done offline (`F6` tabs, golden snapshots, 1,000-fold windowed render; HTML/SVG tearsheet CLI + TUI `F7`); `R-04` needs `T-05`; no strictly offline research slice remains while Run 5 is live |
| **G4 — Onboarding & Ops** | `O-01..O-05` (6 pkgs) | 3 (`O-01` `6c5ab04`, `O-01a` `1120d1b`, `O-04` `64a359a`) | 0 | 3 | `O-02` needs `T-01`; `O-03` needs `T-03`+`T-07a`; `O-05` needs `O-02`+`V-05` |
| **G5 — Audited MCP** | `M-01..M-07` (+ opt `M-08`) | 0 | 0 | 7 (+1 opt) | Queued after `V-04` + `T-04` |
| **G6 — Plugins & Hosts** | `P-00a..P-05` (6 pkgs) | 1 (`P-00a` `8f51c6b`) | 0 | 5 | `P-00a` done; `P-01` next in WS6 |
| **G7 — Venue Realism** | `N-01..N-04` (4 pkgs) | 0 | 0 | 4 | Queued after `T-03`, `T-07a`, `P-00a` |

---

## 2. Active Package Micro-Slices (`T-00a` — All Safe During Run 4)

Work **strictly one slice at a time** (RED failing test -> smallest fix -> targeted test -> full gate once -> real binary on practice ledger -> update docs/memory -> review diff -> commit locally per `D-120` standing approval; push and any destructive action per fresh yes):

- [x] **Slice 0 (`D-112`):** App `[KILL]` button & `Tier::Guard` halt-only access — committed at `cef9f65`
- [x] **Slice 1 (`AP-027`):** `algopal audit verify --store <missing>` fails closed with non-zero exit — **DONE + COMMITTED `03815e2` (D-113)**
- [x] **Slice 2 (`AP-028`):** Registry named `<ledger file name>.bots.json`; legacy `bots.json` adopted (renamed) when per-ledger absent; corrupt JSON moves aside `.json.bad`; I/O error refuses to start (`config` error, exit 1) — **DONE 2026-12-14 (uncommitted, D-114)**
- [x] **Slice 3 (`AP-031`):** `flatten` client IDs now `flatten-<counter>-<32 hex>` from OS-seeded random + nanos/PID/counter, no new dependency — **DONE 2026-12-14 (uncommitted, D-115)**
- [x] **Slice 4 (`B-67`):** `ap-config` ignores `ALGOPAL_{KRAKEN,HYPERLIQUID,COINBASE}_BASE_URL` like directory env keys; other unknown `ALGOPAL_*` still refused — **DONE 2026-12-14 (uncommitted, D-116)**
- [x] **Slice 5 (D-111 limit):** Token files written atomically (temp + rename, `0600` Unix); stale `.app.token`/shared token removed at bind; app retries once with shared key on `UNAUTHORIZED` — **DONE 2026-12-14 (uncommitted, D-117)**
- [x] **Slice 6 (D-112 limit):** Toast and kill-confirm messages word-wrap (`wrap_text` in `widgets/mod.rs`), paths split mid-token; toast stack capped, modal capped at 16 rows — **DONE 2026-12-14 (uncommitted, D-118)**
- [x] **Slice 7 (H.3 bug):** Live series capped at `max(loaded, 5_000)` (`MAX_LIVE_SERIES_BARS`); explicitly loaded window never trimmed on live bar; `:backtest --from` was never capped at 500 (pinned by test) — **DONE 2026-12-14 (uncommitted, D-118)**
- [x] **Slice 8 (H.3 bug):** Frame timing banded only in release builds; debug frames with no banded channel show muted `◇ DEBUG` / `sys DEBUG` instead of `SYS CRITICAL`; network round trips stay banded in every build — **DONE 2026-12-14 (uncommitted, D-118)**
- [x] **O-01 docs:** `README.md` rewritten Rust-first (no Next.js 15) + `docs/PRIVACY.md` (Zero-Telemetry notice) — **DONE 2026-12-14, delegated (uncommitted)**; README links `docs/DATA_LICENSING.md`, which lands with `V-02a`

---

## 3. Master 47-Package Board

Legend: `[ ]` Pending · `[~]` In Progress · `[x]` Done · `[!]` Blocked · `SAFE NOW` = does not restart Run 4 or change Run 4 ledger schema

### WS1 — Trust Loop & Phase 5 Closeout (Gate G1)
| Status | ID | Package | Deps | Run 4 Constraint | Commit(s) | Notes |
| :---: | --- | --- | --- | --- | --- | --- |
| `[x]` | `T-00a` | Quick AP/B bugs & TUI polish (`AP-027/028/031`, `B-67`, stale token, wrap, 500-bar, `SYS CRITICAL`) | — | **SAFE NOW** | `cef9f65` (`D-112`), `03815e2` (`AP-027`), `55137b5` (slices 2–8 + gate env fix) | Slices 0–8 all done, committed and pushed (`D-113`–`D-118`); B-74 governance pane elision recorded in backlog |
| `[x]` | `T-01` | Close & publish 7-day Run 4 (`docs/rust-tui/reports/PHASE-5.md`) | — | **DONE `D-138` 2026-12-15** | `012f399` | Owner paused Run 5 (4h13m, 1,128 events verified, compare archived); supervisor disabled; 7-day soak deferred `B-79`; no 7-day evidence claimed |
| `[x]` | `T-02` | Exact per-book/actor daily budgets (`B-54`) | `T-01` | **DONE `D-139` 2026-12-15** | `6d086e3` | Per-book `day_start` baseline + `book_day_pnl` exact realized/unrealized day PnL excluding cash flows, fail-closed `MissingDayBaseline`; `created_by`/`origin` actor tracking; exact bot/agent `budget_usage` + `risk.budget_evaluated`; tests: 4 budget/attribution, 2 projection split/fail-closed, 12-case randomized proptest; full gate 2,434 passed / 12 skipped |
| `[x]` | `T-03` | Complete restart reconciliation (GTD/trailing/venue drift) + `B-70` | `T-02` | **DONE `D-140` 2026-12-15** | this commit | `Order` persists trailing distance/GTD expiry; rehydration resubmits both; startup `reconcile()` refuses to open with `OmsError::Unreconciled` (`EXIT_BLOCKED`) on any venue/ledger drift; `oms.reconciled` log; `audit tail --follow` exits clean on closed reader (`B-70` closed); full gate 2,439 passed / 12 skipped |
| `[x]` | `T-03a` | `AP-022` O(1) append + Phase 5 CLI (`risk set`, deposits/resets, `import web-sqlite`, `bots logs`, `strategy promote`, `audit export`) + governance jobs | `T-01` | **DONE `D-141`–`D-150` 2026-12-16** | this commit | All slices complete: `risk set`, `paper deposit/withdraw/reset`, `import web-sqlite`, `bots logs`, `strategy promote`, `audit export`, `ledger compact` + `db vacuum` + daemon 24 h schedule, metrics/gauge, `Projection::dry_run_batch` undo log (no projection clone), `append_scaling` bench flat ~594 vs ~566 µs; full gate 2,454 passed / 12 skipped |
| `[ ]` | `T-04` | Ledger caller identity (`B-72`, Schema v3) | `T-03` | **READY — NEXT** | — | Reuse `ap_api::access::Client` |
| `[ ]` | `T-04a` | `AP-023` Slice 3 — TUI Order Ticket (narrow app tier: `order.preview`/`confirm`/`cancel` only, NEVER `Operator`) | `T-04` | Strictly after `T-04` | — | Keep `flatten` & kill-clear denied |
| `[ ]` | `T-05` | Bar fidelity (`B-65` incl. partial first bar), Parquet compaction (`B-64`), HL `fastAssetCtxs` (`B-07`), clock skew (`B-58c`), LSE/Xetra holidays (`B-09`) | `T-01` | After Run 4 | — | — |
| `[ ]` | `T-06` | Money-path property tests & invariants | `T-02`, `T-03` | After Run 4 | — | — |
| `[ ]` | `T-07a` | Online SQLite backup/restore, DuckDB memory caps, HTTP 429 pacing | `T-03a` | After `T-03a` | — | — |

### WS2 — Verification, CI & Release Engineering (Gate G2)
| Status | ID | Package | Deps | Run 4 Constraint | Commit(s) | Notes |
| :---: | --- | --- | --- | --- | --- | --- |
| `[x]` | `V-01` | Hash-stamped preflight gate | — | **SAFE NOW** | `8bd5f45` | `preflight.ps1`/`preflight.sh` with fmt, clippy -D warnings, nextest, parity, doctests, deny, audit, `cargo llvm-cov` JSON; full PS stamp PASS 2,346/10 skipped, parity 6/6, 88.66% line; `--quick` verified both shells; bash full coverage not run yet |
| `[x]` | `V-02a` | Licenses (`LICENSE-MIT`/`APACHE`), `THIRD_PARTY_NOTICES.md`, `AP-025` hygiene | `V-01` | **SAFE NOW** | `633fc95` | Dual MIT/Apache + LICENSE pointer, SECURITY.md, CONTRIBUTING.md, docs/DATA_LICENSING.md, generated THIRD_PARTY_NOTICES.md (42 direct crates from 561 locked packages), repository + cargo-binstall metadata; AP-025 policy D-119 |
| `[~]` | `V-02` | Real 3-OS GitHub Actions CI (Linux/macOS/Windows, pinned SHAs) | `V-01` | **SAFE NOW** | `6cf1ed7` | Workflows pinned by 40-char SHA + least privilege; 3-OS matrix runs `preflight.sh --stamp` / `preflight.ps1 -Stamp` with cargo-llvm-cov and llvm-tools-preview, 90-min timeout; YAML validated. Hosted `gh run` still blocked by GitHub billing lock (DEC-01) — needs owner |
| `[x]` | `V-03` | 7 `cargo-fuzz` parser targets | `V-01` | **SAFE NOW** | `9ae7045` | 7 targets (Hyperliquid, Kraken, Coinbase, Yahoo, TOML config, strategy DSL, IPC JSON-RPC) each ran 100,000 executions with 0 crashes; `fuzz/` crate, seed corpora, `fuzz-parsers` features and pinned nightly workflow `.github/workflows/fuzz-nightly.yml` |
| `[~]` | `V-04` | Freeze IPC v1 contract (`1 MiB` line cap, golden fixtures, deprecate pre-D-111 fallback) | `V-01`, `T-00a` | Deprecate fallback after Run 4 | `1d22cfb` | Versioned strict IPC v1 schema + golden contract fixtures landed; pre-D-111 versionless fallback kept with a deprecation warning until after Run 4 / `T-04` (`B-76`); contract tests pass, full suite 2,371 |
| `[ ]` | `V-05` | 3-OS signed release pipeline + SBOM + checksums | `V-02`, `V-02a`, `O-01a` | — | — | — |
| `[ ]` | `V-06` | Criterion performance regression gate | `V-01`, `T-03a` | — | — | — |

### WS3 — Statistical Research Depth (Gate G3)
| Status | ID | Package | Deps | Run 4 Constraint | Commit(s) | Notes |
| :---: | --- | --- | --- | --- | --- | --- |
| `[x]` | `R-01a` | CPCV, Deflated Sharpe (DSR), PBO backend | `T-01` | **SAFE NOW (offline; D-132)** | `f12917d` | DONE 2026-12-15: `ap-backtest::cpcv` (`cpcv_splits`, `cscv_pbo`, PSR, DSR, MinTRL, `run_cpcv_validation_with`), CLI `--cpcv` + group/test/purge/embargo flags, JSON `research` envelope, golden `research/{btc_1h,spy_1h}__cpcv.json`; full gate 2,400 passed / 11 skipped, parity 6/6 |
| `[x]` | `R-01` | TUI Walk-Forward + CPCV + Monte Carlo surfaces | `R-01a`, `O-04` | — | `af29947` | DONE 2026-12-15 (`D-136`): live tabs `F6` / `:research wf|cpcv|mc`, golden snapshots 80x24 & 200x60, per-fold OOS matrix, PBO histogram, OOS decay, Monte Carlo fan; windowed fold render 1,000 folds ~4.8–6.5 ms; full gate 2,419 passed / 12 skipped; real `algopal.exe tui --offline --plain` exit 0 |
| `[x]` | `R-02` | Reality-Check statistical verdict | `R-01a` | **SAFE NOW (offline; D-132, D-133)** | `7a4c4a9` | DONE 2026-12-15: `ap-backtest::reality_check` (`RealityCheckReport`, explicit required assumptions and 1x/2x/3x fee+slippage sweep, 8 structured checks with reason codes, `PASS`/`WARN`/`FAIL` + `PROCEED_TO_PAPER`/`REVIEW`/`REJECT`); 100-trial deterministic noise grid rejected `FAIL`; golden `research/{btc_1h,spy_1h}__reality_check.json`; full gate 2,404 passed / 12 skipped, parity 6/6 |
| `[x]` | `R-03` | Offline self-contained HTML tearsheet | `R-01`, `R-02` | **SAFE NOW (offline)** | `f352501` | DONE 2026-12-15 (`D-137`): CLI `--export-html` + TUI `F7`/palette to `<config>/tearsheets/`; 6 sections, inline SVG, zero external URLs/scripts; `verify_tearsheet.py` passes a 96,867 B export; full gate 2,428 passed / 12 skipped, parity 6/6 |
| `[ ]` | `R-04` | Shadow-mode strategy arena | `R-02`, `T-05` | — | — | — |
| `[ ]` | `R-05` | *(Optional post-24w)* Order-flow CVD & tick replay | `R-04` | — | — | Optional |

### WS4 — Onboarding, Docs & Operations (Gate G4)
| Status | ID | Package | Deps | Run 4 Constraint | Commit(s) | Notes |
| :---: | --- | --- | --- | --- | --- | --- |
| `[x]` | `O-01` | Rewrite `README.md`, `SECURITY.md`, `PRIVACY.md` | — | **SAFE NOW** | `6c5ab04` | README.md (Rust-first) + `docs/PRIVACY.md` committed 2026-12-14; `SECURITY.md` lands with `V-02a` per its package scope |
| `[x]` | `O-01a` | Fix installer (`AP-029`) + Homebrew/Scoop/Winget manifests | `O-01` | **SAFE NOW** | `1120d1b` | Installer to `%LOCALAPPDATA%\Programs\AlgoPal` (AP-029), SHA-256 fail-closed, HTTPS guard, downgrade guard, legacy notice; 11/11 lifecycle checks pass; Scoop manifest + Homebrew template + packaging README + RELEASING/README docs. Winget deferred to V-05 (needs signed/public artifact) |
| `[ ]` | `O-02` | `algopal tour` interactive offline onboarding | `O-01`, `T-01` | — | — | — |
| `[ ]` | `O-03` | `doctor --json` (incl. stale tokens), `daemon health --json`, price alerts + webhooks, `OPERATIONS.md` + 4 runbooks | `T-03`, `T-07a` | — | — | — |
| `[x]` | `O-04` | TUI 80x24 & 200x60 `insta` snapshots, `[KILL]` mouse-click test, News/Calendar empty state (`B-73`), `--plain`/`NO_COLOR` tests | `O-01` | **SAFE NOW** (after `O-01`) | `64a359a` | 80x24/200x60 snapshots updated, `[KILL]` mouse click covered, News/Calendar empty states, `--plain`/`NO_COLOR` tests and 5 robustness tests; 47 `insta` snapshots (12 new, 5 defined workspaces × 2 states × 2 sizes); `ap-tui` full crate 505 passed, 3 skipped, O-04 acceptance 5/5; real `tui --offline --plain` exit 0 |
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
| `[x]` | `P-00a` | OS keyring creds + IPC token rotation CLI | `V-01` | **SAFE NOW** (after `V-01`) | `8f51c6b` | DONE 2026-12-15 (D-130); `algopal creds`/`secrets`, `daemon rotate-auth`, real Windows keyring smoke PASS |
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

### Entry 002 — 2026-12-14 (`T-00a` / Slices 2–8 + `O-01` docs + gate env fix)
- **Status:** DONE, committed `55137b5` (T-00a slices 2–8 + gate env fix + board docs) and `6c5ab04` (O-01 README + PRIVACY), pushed to origin. Parallel subagent wave `deleg_6a3a6d8e` (5 leaf agents) implemented Slices 2–8 on disjoint crates; a separate delegated agent wrote `README.md` + `docs/PRIVACY.md`.
- **RED test proof (from each subagent, all seen failing first):**
  - `AP-028`: `ap-engine::registry` failed on old `/data/bots.json` path; `ap-cli::open_engine` failed on equal path / I/O error moving a directory aside.
  - `AP-031`: `flatten` after restart reused `"flatten-69"` (`left == right`).
  - `B-67`: `Figment ... path: ["coinbase_base_url"], kind: UnknownField`.
  - Token ACLs: `a_stale_app_token_falls_back_to_the_shared_key` got `Rpc(-32001)` UNAUTHORIZED.
  - TUI wrap: "the store path's tail was elided" / "the ledger path's tail was elided"; 500-bar: loaded 720 bars then live bar left 500; SYS: strip read `SYS ▲ CRITICAL` in debug for 30 ms frames.
- **Changes:**
  - `crates/ap-engine/src/registry.rs`: `beside_ledger` = `<ledger file name>.bots.json`; `adopt_legacy()` renames legacy `bots.json` when per-ledger absent (`RegistryError::Io` on inspection/rename failure).
  - `crates/ap-cli/src/commands/daemon.rs` (+`daemon_tests.rs`): `open_engine` adopts legacy, fails closed (`CliError::Config`, exit 1) on `RegistryError::Io`, keeps move-aside `.json.bad` for JSON/version errors.
  - `crates/ap-oms/src/service/open.rs` (+`tests/safety.rs`): `fresh_client_id` = `"{prefix}-{counter}-{32 hex}"` (RandomState hashers + nanos + pid + atomic counter; no new dep).
  - `crates/ap-config/src/config.rs`: `VENUE_URL_ENV_KEYS` (`kraken_base_url`, `hyperliquid_base_url`, `coinbase_base_url`) skipped in `MapEnv` like `PATH_ENV_KEYS`.
  - `crates/ap-api/src/ipc.rs` (+`tests/ipc.rs`): atomic token publish (temp+rename, `0600` Unix, temp removed on error), stale tokens removed at bind (non-NotFound errors fail bind), drop-time removal failure logged as JSON stderr line, `call_as` retries once with shared key on `UNAUTHORIZED` (retry answers as `cli`).
  - `crates/ap-tui/`: `widgets/mod.rs` `wrap_text`; `toast.rs` wraps + stack cap; `kill_confirm.rs` wraps + `MAX_HEIGHT=16`; `state.rs` `MAX_LIVE_SERIES_BARS=5_000` + `trim_live_series` + `candles_loaded`; `chrome.rs` `frame_band_for(release)` (`FRAME_TIMING_IS_REPRESENTATIVE = !cfg!(debug_assertions)`); `telemetry_strip.rs` muted `◇ DEBUG`; `render.rs` `sys DEBUG`. Snapshot `daemon_alert_80x24.snap` updated (warning toast now 4 rows).
  - `scripts/dev/plan-gate.sh`: unset `ALGOPAL_GATE_SANDBOX`/`GATE_SANDBOX` after resolving `SANDBOX_ROOT` (`ap-config` treated the var as `gate_sandbox` → spawned daemon failed in `daemon_logging_e2e`).
  - `README.md` (rewritten Rust-first; no Next.js 15) + `docs/PRIVACY.md` (Zero-Telemetry notice).
  - Fixed clippy `unnecessary_clone` in `daemon_tests.rs` (`std::slice::from_ref`) and simplified `CliError` creation in `daemon.rs`.
- **Verification:** targeted tests green per subagent (ap-api 50/50, ap-config 81/81, ap-oms 163/163, ap-tui 497 passed/3 skipped, ap-engine 77/77); after rebuilding DuckDB sequentially (`-j 1`, fixing MSVC `cl.exe` `0xc0000142` under memory pressure) full gate `FULL GATE PASSED`: fmt/clippy/doctests/deny/audit exit 0, `2346 passed, 10 skipped`, parity 6/6. Rebuilt real `algopal.exe` (previous binary was stale, so earlier e2e ran old binary); real binary on isolated practice env: venue URL vars accepted (`config validate` exit 0), unknown var refused; per-ledger `ledger.sqlite.bots.json` created by daemon `bot.create`; legacy `bots.json` moved to per-ledger on daemon start and bot restored (`bots list` shows alpha; WARN log adoption); corrupt registry moved aside `.bots.json.bad` and daemon starts empty; directory at registry path → daemon refuses exit 1, `bot registry <path>: Access is denied. (os error 5)`; `tui --offline --plain` renders and exits 0.
- **Cleanup:** DuckDB preserved; target ~12 GB after runs; C: 41 GB free.
- **Not tested:** Unix-only token assertions (`0600`, rename semantics, Unix `call_blocking`); release-profile test run for `frame_band_for(true)`; 5 000-bar eviction through live AppState; full O-01 doc link check (`docs/DATA_LICENSING.md` comes with `V-02a`); governance pane elision at 80x24 (backlog B-74); Run 4 untouched.
- **Commit:** `55137b5` (T-00a slices 2–8 + gate env fix + board docs) and `6c5ab04` (O-01 README + PRIVACY), pushed to `origin/phase-5/engine-oms-risk`.
- **Next exact step:** `V-01` (hash-stamped preflight), then parallel wave `V-02a`, `V-02`, `V-03`, `O-01a`, `O-04`, `P-00a`.

### Entry 003 — 2026-12-14 (Owner approvals `D-119`–`D-121`, commits + push)
- **Status:** owner answered the full question list with the recommended options; `T-00a` and `O-01` are committed and pushed.
- **Commits:** `55137b5` `fix(ap-workspace): finish T-00a quick fixes, token hygiene and TUI polish [T-00a]` (25 files, +1840/−178: slices 2–8, `plan-gate.sh` env fix, `AGENTS.md` ID pointer, plan/status/PROGRESS docs); `6c5ab04` `docs(readme): rewrite README as Rust-first and add the privacy notice [O-01]` (`README.md`, `docs/PRIVACY.md`). Pushed `35d376e..6c5ab04` to `origin/phase-5/engine-oms-risk`.
- **Decisions:** `D-119` (AP-025: no history rewrite; legacy passcode treated as exposed and retired); `D-120` (DEC-01..DEC-10 accepted: hosted 3-OS CI once the owner clears the GitHub billing lock; dual MIT/Apache with "The Algo Pal Authors"; all 47 packages in dependency order; explicit schema migrate after backup; SignPath OSS signing; adapters + offline conformance first, no testnet order until a separate go + owner keys; MCP T0+T1 default; signed Git plugin index; `ap-ai` dormant); `D-121` (operating protocol: standing local-commit approval, push approved commits as we go, branch stays, cleanup policy, 5-agent waves, `T-01` closeout pre-approved at `2026-12-21T03:30Z`).
- **External finding:** GitHub Actions jobs fail in ~3 s; annotation on run `48828005447`: "The job was not started because your account is locked due to a billing issue." The owner will fix billing; pinned workflows can be prepared but hosted runs cannot execute until then.
- **Not tested:** nothing new in this entry; push verified (`git status -sb` shows in sync). Run 4 untouched.
- **Next exact step:** `V-01` (hash-stamped `scripts/dev/preflight.ps1`/`.sh` and stamp verification), then parallel wave `V-02a`, `V-02`, `V-03`, `O-01a`, `O-04`, `P-00a`.

### Entry 004 — 2026-12-14 (`V-01`, `V-02a`, `O-01a` done; `V-02` workflows prepared/blocked)
- **Status:** `V-01`, `V-02a`, `O-01a` DONE and committed (`8bd5f45`, `633fc95`, `1120d1b`); `V-02` committed (`6cf1ed7`) with hosted runs blocked by GitHub Actions billing (DEC-01). Parallel subagent wave `deleg_aa190516` produced the initial governance docs; V-01, V-02, O-01a, coverage wiring and verification were done by the lead.
- **RED / failure proof:** no TDD test for these docs/CI packages; installer lifecycle test `scripts/install/test-install-lifecycle.ps1` had one mock regex failure caused by `Out-String` line wrapping (fixed with `-Width 4096`) and now passes **11 checks / 0 failed** (fresh install, same-version no-op, upgrade, downgrade guard, checksum missing/mismatch, non-HTTPS URL, legacy/data-folder refusal, legacy notice, simulated uninstall keeps data). PowerShell stamp first failed because `$Stamp`/`$stamp` collide case-insensitively; fixed with `$stampDoc`. Bash stamp failed `SCAN_STATE: unbound variable`; fixed `SECRET_`→`SCAN_`.
- **Changes:** `scripts/dev/preflight.sh` (new POSIX gate), `scripts/dev/preflight.ps1` (hash-stamped full gate + coverage by default, `-Quick` skips coverage, `-NoCoverage` opt-out, cargo bin PATH), `scripts/dev/cargo-env.ps1` (forward-slash `LIB`/`INCLUDE` matching `cargo-env.sh` to keep one `libduckdb-sys` fingerprint), `scripts/dev/release.ps1` (bundles `LICENSE-MIT`/`LICENSE-APACHE`), `scripts/install/install.ps1` (`%LOCALAPPDATA%\Programs\AlgoPal`, SHA-256 against `SHA256SUMS.txt`, HTTPS-only, downgrade guard), `scripts/install/test-install-lifecycle.ps1`, `packaging/{scoop,homebrew,README.md}`, `LICENSE*`, `SECURITY.md`, `CONTRIBUTING.md`, `docs/DATA_LICENSING.md`, `THIRD_PARTY_NOTICES.md`, Cargo repository/cargo-binstall metadata, `deny.toml` B-75 pointer, `.github/workflows/{rust-ci,web-ci}.yml` pinned actions, `README.md`/`RELEASING.md` updates.
- **Verification:** full PowerShell preflight with coverage on dirty tree `0f7442b` **overall PASS** in 27m59s: fmt 3.2s, clippy 2.8s, nextest 93.7s (**2,346 passed, 10 skipped**), parity 7.8s (**6/6**), doctests 52.8s, deny 23.3s, audit 9.5s, coverage 1,481.3s (**88.66% line**); stamp `target/preflight-stamp.json` schema_version 1 with `counts` and `coverage`. Bash `preflight.sh --quick --stamp` PASS; PS `-Quick -Stamp` PASS; both YAML workflows parse and every `uses:` is a 40-char SHA (`checkout 11d5960`, `rust-toolchain e3de266`, `rust-cache d1527c8`, `install-action 062d828`, `upload-artifact ea165f`, `setup-node 49933ea` verified via `gh api`). Installer lifecycle 11/11. `cargo metadata --no-deps` confirmed workspace repository and `ap-cli` binstall metadata.
- **Cleanup:** `libduckdb-sys` cache preserved; coverage added `target/llvm-cov-target` (~3.5 GB mid-build); C: free ~26 GB (above 15 GB floor). Scratch `cargo-install-target` from installing cargo-llvm-cov is disposable.
- **Not tested:** hosted GitHub Actions run (billing lock; no `gh run list` log yet); Linux/macOS builds; bash full `preflight.sh --stamp` with coverage (costly, PS full covers same gates; quick verified); winget manifest (deferred to V-05); coverage on CI fresh runners may approach 60 min (timeout set 90).
- **Commit:** `633fc95` (V-02a), `1120d1b` (O-01a), `8bd5f45` (V-01), `6cf1ed7` (V-02).
- **Next exact step:** parallel safe wave on disjoint trees — `V-03` (strip-push before share, 100k runs), `V-04` (5 §8 contracts frozen + IPC fixtures; pre-D-111 fallback kept until after Run 4), `O-04` (snapshots at 80x24/200x60, mouse-click kill, News/Calendar empty state, NO_COLOR); then `V-06` after `T-03a` and `T-01` after `2026-12-21T03:30Z`.

### Entry 005 — 2026-12-15 (`V-03`, `V-04` partial, `O-04`)
- **Status:** `V-03` and `O-04` DONE + COMMITTED; `V-04` partial (fallback removal waits for Run 4 close / `T-04`); full gate PASS on the integrated wave; working tree committed and docs commit follows.
- **RED / failure proof:** `V-03` is verification harness (fuzz targets), not a behavioural fix; no RED test was applicable. `V-04` contract golden tests and `O-04` TUI robustness tests were authored alongside the changes and pass in the gated suite; no separate RED capture was recorded for those subagent-owned tests.
- **Changes:** `fuzz/` (workspace-excluded `cargo-fuzz` crate with 7 targets: Hyperliquid, Kraken, Coinbase, Yahoo, TOML config, strategy DSL, IPC JSON-RPC), seed corpus for all 7, `fuzz-parsers` feature hooks in `ap-data`/`ap-config`/`ap-strategy`/`ap-api` (`fuzz_parse_request_line`), `.github/workflows/fuzz-nightly.yml`; `crates/ap-api/src/ipc.rs` + `tests/contract_goldens.rs` (8 integration tests) + `tests/golden/*` (36 fixtures for all 18 IPC methods) frozen v1 envelope with strict schema, versionless fallback deprecation warning and golden fixtures; `crates/ap-tui` snapshots at 80x24/200x60, `[KILL]` mouse-click test, News/Calendar empty states (`B-73`), `--plain`/`NO_COLOR` tests, `widgets/numfmt.rs`, 5 robustness tests in `tests/robustness.rs`, and 12 new snapshots (35 → 47).
- **Verification:** `ap-api` 67 passed (contract_goldens 8/8) and `ap-data`/`ap-config`/`ap-strategy` parser tests pass; `ap-tui` full crate 505 passed, 3 skipped and O-04 acceptance filter 5/5; all 7 fuzz targets ran `100,000` executions each with 0 crashes/panics/artifacts (`fuzz_hyperliquid` 117s cov 3529, `fuzz_kraken` 66s cov 3760, `fuzz_coinbase` 22s cov 1891, `fuzz_yahoo` 32s cov 2540, `fuzz_config_toml` 160s cov 4157, `fuzz_strategy_dsl` 59s cov 3085, `fuzz_ipc_jsonrpc` 15s cov 1478); full PowerShell `preflight.ps1 --stamp` **overall PASS** in 35m54s — fmt 7.8s, clippy 85.4s, nextest 595.5s (**2,371 passed, 10 skipped**), parity 31s (**6/6**), doctests 43.8s, deny 16.4s, audit 9.0s, coverage 1,362.5s (**88.66% line**); stamp `target/preflight-stamp.json`. Real `algopal.exe` on isolated practice env (`ALGOPAL_DATA_DIR`/`CONFIG_DIR`/`LOG_DIR` under scratch `real-o04-iso`): `audit verify --store <missing>` exit 1 fails closed; `config validate` exit 0; `tui --offline --plain` exit 0 rendered plain frame with research workspace.
- **Cleanup:** during coverage gate C: free disk fell below 15 GB; deleted 311 `.pdb` files from `C:/Users/samue/.algopal-audit-20261213/target` (14.82 GB freed, free back to 38 GB) without touching DuckDB artifacts or Run 4.
- **Not tested:** hosted GitHub Actions runs (owner billing lock DEC-01); Linux/macOS builds; fuzzing beyond 100,000 runs/target locally (nightly workflow covers scheduled longer runs); pre-D-111 versionless IPC fallback removal (deferred until after Run 4 / `T-04`, `B-76`); Run 4 untouched (read-only guardrail respected).
- **Commit:** `9ae7045` (`V-03`), `1d22cfb` (`V-04` partial), `64a359a` (`O-04`); docs commit follows.
- **Next exact step:** `P-00a` (OS keyring secrets + IPC token rotation CLI); then after `2026-12-21T03:30Z`, close Run 4 (`T-01`) and remove the pre-D-111 fallback in `V-04` (`B-76`).

### Entry 006 — 2026-12-15 (`P-00a` OS keyring creds + IPC token rotation CLI)
- **Status:** DONE + COMMITTED (`8f51c6b`); full gate PASS; docs commit follows.
- **RED / failure proof:** the behavioural tests were authored alongside the feature, so no clean initial RED capture was recorded. Gates then failed for the right reasons during integration: clippy flagged `ap-api` `type_complexity`, `ap-cli` panic/unneeded conversion and moved error argument; `cargo deny` rejected the newly added `keyring` v1 graph on unmaintained `zbus_names`/`zvariant` advisories. Each was fixed at root cause and re-run green.
- **Changes:** `crates/ap-config/src/secrets.rs` (+ `secrets/tests.rs`, 7 tests): `SecretStore` with OS keyring backend, `ALGOPAL_SECRET_<UPPER_NAME>` fallback when the keyring is unavailable or has no entry, validated `SecretName`, atomic validated index through `jiff` temp files, env reload so `set`/env precedence behaves consistently; direct `keyring-core` + `windows-native-keyring-store` / `apple-native-keyring-store` providers, Linux via `secret-tool` (Secret Service), unsupported OS returns unavailable. `crates/ap-api/src/ipc.rs`: key sets keep current + previous keys under one lock with bounded grace; atomic rewrite of both token files and request trigger file; JSON security events `security.auth_rotated` / `security.auth_rotation_failed` with no token material; 2 rotation tests. `crates/ap-cli`: `algopal secrets` with visible alias `creds` (`set`/`get`/`delete`/`list`), no-echo terminal prompt or non-echoed stdin for `set`, value printed only by `get`, `daemon rotate-auth`, 4 command tests + 2 integration/e2e tests. `docs/rust-tui/PROGRESS.md` `D-130`, `B-77`.
- **Verification:** cross-target `cargo check -p ap-config --target x86_64-unknown-linux-gnu` and `--target x86_64-apple-darwin` PASS; targeted credential/rotation tests PASS; real `algopal.exe` on isolated scratch dirs: `printf` stdin `secrets set p00a-smoke-<pid>` stored in Windows Credential Manager, `secrets list` showed only the name, `creds get` matched (no value echoed by set/list/delete), `secrets delete` removed it and a later `get` exited missing; full `bash scripts/dev/plan-gate.sh full --no-cleanup` on `8f51c6b`: **FULL GATE PASSED** — fmt 3s, clippy 10s, nextest **2,385 passed, 10 skipped** (80s), parity **6/6** (5s), doctests 20s, deny 15s, audit 9s.
- **Cleanup:** `libduckdb-sys` artifacts preserved (`--no-cleanup`); C: free ~61 GB. Deleted the smoke entry from Windows Credential Manager.
- **Not tested:** real macOS Keychain and Linux Secret Service runtime smoke (cross-target compilation only; tracked as `B-77` because hosted Actions are blocked by `DEC-01`); locked/unavailable keyring on Windows live host (hermetic fallback tests use in-memory unavailable backend). Run 4 untouched.
- **Commit:** `8f51c6b` (`feat(ap-config): add OS keyring credentials and IPC token rotation [P-00a]`); docs `8c4c977`; status correction `2775439`.
- **Next exact step:** none before `2026-12-21T03:30Z`; at Run 4 closeout start `T-01` (pre-approved per `D-120`; never before the deadline) and read `PLAN_V2_STATUS.md` §1–§3 before any edit.

### Entry 006b — 2026-12-15 (`R-01a`, `R-02`; offline during Run 4)
- **Status:** DONE + COMMITTED (`f12917d`, `7a4c4a9`); full gate PASS (2,404 passed, 12 skipped; parity 6/6).
- **Changes:** `ap-backtest::cpcv` (combinatorial purged CV, PBO/PSR/DSR/MinTRL, offline `backtest --cpcv`, goldens) and `ap-backtest::reality_check` (deterministic PASS/WARN/FAIL verdict with assumptions and stress replay); strictly offline, no daemon/IPC/ledger/soak edits (`D-132`, `D-133`).
- **Verification:** `plan-gate.sh full --no-cleanup` FULL GATE PASSED; real `algopal.exe` offline on isolated roots; Run 4 untouched.
- **Not tested:** hosted CI (billing blocked); TUI surfaces (`R-01`) and HTML tearsheet (`R-03`) remain.

### Entry 007 — 2026-12-15 (Run 4 incident `D-134`; Run 5 recovery)
- **Status:** IN_PROGRESS — incident recorded; durable token directory, republish, supervision, rehearsal and Run 5 launch pending. Run 4 mission ended `2026-12-15T01:45:00Z`; archive `soak-e07c` retired read-only.
- **RED / failure proof:** incident evidence read from `check-run4.log` and the Task Scheduler definition: token missing from `2026-12-14T13:00:00Z`; daemon absent from `2026-12-15T01:58:44Z`; check exit `3`, task result `0` through `conhost.exe --headless`; audit chain valid through seq 6182.
- **Changes:** `docs/rust-tui/reports/RUN4-INCIDENT-2026-12-15.md`; `PROGRESS.md` `D-134` entry.
- **Verification:** read-only inspection only; `soak-e07c` untouched; no daemon/IPC/ledger edits during Run 4 mission.
- **Cleanup:** none.
- **Not tested:** pending fixes below.
- **Commit:** docs commit follows.
- **Next exact step:** move endpoint token files out of `%TEMP%` to the per-user runtime directory with restricted permissions; then daemon republish + delete/restart tests; then boot/periodic supervision + scratch rehearsal; then full gate, isolated real-binary burn-in, fresh Run 5.

### Entry 008 — 2026-12-15 (Run 5 recovery `D-134`, `D-135`; durable IPC tokens + soak supervision)
- **Status:** DONE — code, tests and supervisor gated; frozen release burned in on scratch; fresh Run 5 launched and verified under the scheduled supervisor.
- **RED test proof:** `auth_tokens_use_a_durable_per_user_directory` failed because endpoint tokens resolved under `%TEMP%`; `a_token_deleted_while_the_daemon_runs_is_republished_and_clients_recover` failed because a running daemon never rewrote removed keys; `pre_d111_shared_key_fallback_is_covered_and_bad_keys_still_fail` waited out the old stale-key fallback path.
- **Changes:** `crates/ap-api/src/ipc.rs` — Windows endpoint tokens now live under `%LOCALAPPDATA%\algopal\run`, and `Keys::republish_missing` runs every 1 s inside `watch_auth_rotation`; `crates/ap-api/tests/ipc.rs` and `contract_goldens.rs` — durability and delete/recover coverage; `scripts/dev/supervise-soak.cmd` — Task Scheduler-friendly health check, restart on failure, and real exit-code propagation.
- **Verification:** `bash scripts/dev/plan-gate.sh full` **FULL GATE PASSED** (fmt 0, clippy 0, nextest **2,406 passed / 12 skipped**, parity **6/6**, doctests 0, deny 0, audit 0; cleanup 53.07 → 61.37 GB). Frozen release `algopal-run5.exe` (SHA-256 `6e03cbd3…d0088`, 65 MiB) burned in on scratch ledger `rehearsal-run5-release-20261215`: supervisor start exit 0; deleting both endpoint tokens restored them with identical hashes in 2.2 s; `taskkill /F` -> `daemon check` exit **3** -> supervisor exit **0**, new PID 34516, bot still running, `audit verify` clean; clean stop exited 0. Fresh Run 5 launched `2026-12-15T18:03:50Z` on `soak-run5-20261215/ledger.sqlite`, daemon PID **30644**, feed **live on Hyperliquid (3 symbols)**; all 5 bots (`btc-trend`, `btc-breakout`, `eth-revert`, `eth-momentum`, `sol-revert`, $5,000 capital, 1% risk, 2 ATR stop) created and running; at `18:05Z` each had `barsSeen=1`, `lastBarAt=2026-12-15T18:04:00Z`, `audit verify` passed seq 1..15 (head `e38b128e…`). Task Scheduler `Algo Pal soak supervisor (Run 5)` is **Ready**, last run `18:04:30Z` result **0**, log shows `daemon healthy, check=0`; logon + every 5 min, `StartWhenAvailable`.
- **Cleanup:** `plan-gate.sh full` cleanup freed 8.30 GB (53.07 → 61.37 GB); `libduckdb-sys` artifacts preserved.
- **Not tested:** pre-logon `BootTrigger` (non-admin Task Scheduler rejects it — tracked as `B-78`); a full 7-day Run 5 duration; real macOS/Linux hosts (`B-77`). `soak-e07c` remains untouched as archive.
- **Commit:** this commit (production Run 5 recovery).
- **Next exact step:** begin strictly offline `R-01` (TUI Walk-Forward + CPCV surfaces) without touching the live Run 5 daemon, IPC or ledger; `T-01` closeout waits for `2026-12-21T03:30Z`.

### Entry 009 — 2026-12-15 (`R-01`; TUI Walk-Forward, CPCV, Monte Carlo research views)
- **Status:** DONE — offline TUI research surfaces render golden CLI envelopes; live Run 5 never touched.
- **RED test proof:** `crates/ap-tui/tests/research.rs` initially failed because `ResearchTab`/study storage and the Walk-Forward/CPCV/Monte Carlo views did not exist; `f6_cycles_research_report_tabs` failed without a tab action; `:research` parse tests failed without the command; snapshot tests had no `golden_research` loader.
- **Changes:** `crates/ap-api/src/client.rs` — added `walk_forward`, `cpcv`, `monte_carlo` client methods; `crates/ap-tui/src/{state,action,reduce,event,client}.rs` — study storage, boxed results, F6 tab cycling, offline study execution through `ap-backtest`; `crates/ap-tui/src/{keymap,cmdline}.rs` — F6 + `:research wf|cpcv|mc` commands and completions; `crates/ap-tui/src/workspaces/research.rs` — tab strip, compact equity summary, per-fold OOS matrix, histogram bars, OOS equity/decay, Monte Carlo confidence fan and summary fields; windowed fold rendering keeps 1,000-fold studies inside the frame budget. Tests and snapshots cover golden Walk-Forward/CPCV at 80x24 and 200x60.
- **Verification:** targeted `cargo nextest run -p ap-tui --test research` and `--test snapshot_test` pass; `clippy -p ap-api -p ap-tui --all-targets -- -D warnings` clean; `bash scripts/dev/plan-gate.sh full --no-cleanup` **FULL GATE PASSED** (fmt 0, clippy 0, nextest **2,419 passed / 12 skipped**, parity **6/6**, doctests 0, deny 0, audit 0). Large-study perf test: 1,000-fold CPCV frame **~4.8–6.5 ms** (assertion `< 16 ms`); scrolling reaches `F1000`. Real binary smoke: `algopal.exe tui --offline --plain` exit 0 under isolated `ALGOPAL_*` dirs.
- **Cleanup:** none this slice; warm `libduckdb-sys` artifacts kept (`C:` free 31 GB).
- **Not tested:** hosted 3-OS CI (`V-02` blocked by GitHub billing `DEC-01`); interactive terminal keystrokes outside TestBackend (covered by reducer/keymap tests); real-time daemon feed untouched by design.
- **Commit:** `af29947` (code + tests + snapshots); docs in this commit.
- **Next exact step:** strictly offline `R-03` HTML/SVG tearsheet export (zero external URLs, `< 500 KB`), without touching the live Run 5 daemon, IPC or ledger.

### Entry 010 — 2026-12-15 (`R-03`; offline self-contained HTML/SVG tearsheet)
- **Status:** DONE — offline HTML tearsheet renderer, CLI + TUI export and offline verifier landed; live Run 5 never touched.
- **RED test proof:** Tests were authored alongside the feature; no clean initial RED capture was recorded. The first full gate failed for the right reason: `clippy` flagged four hygiene lints in `ap-backtest::tearsheet` (collapsible `if`s, non-inlined format arg, float equality) and `too_many_arguments` in `ap-cli`'s backtest report; all fixed before the passing gate.
- **Changes:** `crates/ap-backtest/src/tearsheet.rs` — self-contained HTML/CSS + inline SVG renderer (`render_html`, `write_tearsheet`, `suggested_file_name`, byte cap plus curve/scatter/table sampling, HTML escaping) for equity + buy-and-hold curve, drawdown, monthly returns heatmap/YTD, MAE/MFE scatter, trade table and Reality-Check block; `crates/ap-backtest/src/{lib,tests/tearsheet}.rs`; `crates/ap-cli/src/{cli,commands/backtest}.rs` and `tests/quant_commands.rs` — `backtest --export-html <PATH>` prints path + size in human mode and includes a `tearsheet` object in JSON; `crates/ap-tui/src/{action,event,keymap,lib,palette,preset,reduce,widgets/help,workspaces/research}.rs` and `tests/tearsheet_export.rs` — `F7`/palette action exports the stored backtest off-thread (`spawn_blocking`) to `<config>/tearsheets/` with exported/failed toasts; snapshots updated for help/palette/research hint; `scripts/dev/verify_tearsheet.py` — stdlib-only offline contract validator (size < 500 KB, six unique sections, inline SVG geometry, no scripts/remote URLs/`@import`/frames/handlers, balanced tags, unique ids).
- **Verification:** targeted `cargo nextest run -p ap-backtest --test tearsheet` (3/3), `-p ap-tui --test tearsheet_export` (5/5), `-p ap-cli --test quant_commands` `backtest_export_html` (1/1) pass; `cargo clippy -p ap-backtest -p ap-tui -p ap-cli --all-targets -- -D warnings` clean; `bash scripts/dev/plan-gate.sh full --no-cleanup` **FULL GATE PASSED** (fmt 0, clippy 0, nextest **2,428 passed / 12 skipped**, parity **6/6**, doctests 0, deny 0, audit 0). Real `algopal.exe` on isolated `ALGOPAL_*` dirs: `backtest --strategy ema_crossover --symbol BTC/USD --tf 1h --from 2026-01-01 --export-html <scratch>/r03-final.html` printed `tearsheet: ... (96867 bytes)`; `verify_tearsheet.py` reported valid offline tearsheet (size 96,867 B, 6 sections, 3 inline SVG charts with 54 elements, no scripts/URLs/handlers); negative validator probes (script tag, remote URL, missing `monthly-returns` section) all exited 1; `algopal.exe tui --offline --plain` exit 0.
- **Cleanup:** none this slice; warm `libduckdb-sys` artifacts kept (`C:` free 39 GB).
- **Not tested:** hosted 3-OS CI (`V-02` blocked by GitHub billing `DEC-01`); interactive live-terminal `F7` keystroke end-to-end outside keymap/reducer + TestBackend tests; real-time daemon feed untouched by design.
- **Commit:** `f352501` (code + tests + snapshots + verifier, pushed); docs in this commit.
- **Next exact step:** hold code freeze for live Run 5; `T-01` closeout opens at `2026-12-21T03:30Z` (pre-approved), then `T-05` unblocks `R-04`; do not touch Run 5 daemon, IPC or ledger before then.

### Entry 011 — 2026-12-15 (`T-01` closeout; Run 5 paused by owner `D-138`)
- **Status:** DONE (closeout report; soak evidence deferred) — owner ended Run 5 early so implementation can proceed; ledger closed cleanly and preserved.
- **Changes:** `docs/rust-tui/reports/PHASE-5.md` preliminary closeout report; `docs/rust-tui/reports/run5_compare.json` scrubbed structured paper-vs-backtest comparison; `PROGRESS.md` `D-138` + `B-79`; plan/status board updated; `T-02` unlocked.
- **Run 5 final state:** started `2026-12-15T18:03:50Z`, stopped `2026-12-15T22:16:56Z` (4h13m06s); `audit verify` PASS 1,128 events seq 1..=1128, head `d1a4556183493a9993776d85a608fdbae9251ba164a7b24e040c37e8f1a69107`; `daemon check` clean pre-stop (5 bots running, 0 alerts); `bots compare` 5/5 within cost model; `Algo Pal soak supervisor (Run 5)` disabled; no `algopal*.exe` remains.
- **Verification:** post-stop `daemon check` reports last daemon stopped `2026-12-15 22:16:56 UTC`; post-stop `audit verify` PASS (1,128 events); `bots compare --json` exit 0; no code changed in this slice so prior full gate (`2,428 passed / 12 skipped`, parity 6/6) remains current.
- **Not tested / deferred:** full 7-day soak and multi-bot/user-deployed-bot soak evidence (`B-79`); no 9.0 reliability claim without it.
- **Commit:** this docs commit (push follows).
- **Next exact step:** `T-02` exact per-book/actor daily budgets (`B-54`), TDD first failing test, then smallest fix, targeted tests, full gate once, real `algopal.exe` smoke, docs update.

### Entry 012 — 2026-12-15 (`T-02` exact per-book/actor daily budgets, `B-54`; `D-139`)
- **Status:** DONE — exact daily budget usage per book and actor, with fail-closed missing-baseline handling, randomized sequence proof, full gate and real-binary smoke.
- **RED test proof:** `budget_usage_scopes_bot_daily_loss_to_the_bots_own_book` failed because bot B's preview was blocked by bot A's account-wide loss; `budget_usage_counts_orders_for_the_proposing_agent_not_every_order` failed because an order confirmed by an operator did not charge the proposing agent; `budget_usage_excludes_cash_flows_from_a_bots_daily_loss` failed because a withdrawal counted as a bot loss. `book_day_pnl_splits_realized_and_unrealized_and_ignores_cash_flows` failed without per-book baselines/`book_day_pnl`, and `book_day_pnl_fails_closed_without_a_baseline` failed because legacy snapshots had no fail-closed error.
- **Changes:** `crates/ap-store/src/projection/state.rs` — `BookDayStart`, `BookDayPnl`, `BookState.day_start`, `IntentState.created_by`, `OrderState.origin`; `fold.rs` — snapshot baselines on `DAY_ROLLED` for every existing book and zero baseline for books opened later, propagate proposing actor to intent/order state; `mod.rs` — `Projection::book_day_pnl` exact realized+unrealized day PnL excluding contributions; `error.rs` — `ProjectionError::MissingDayBaseline`; `crates/ap-oms/src/service/risk_bridge.rs` — exact bot-book loss lookup, agent order counts by `OrderState.origin` (missing legacy origin charged conservatively), structured `risk.budget_evaluated` tracing; `crates/ap-oms/Cargo.toml` — `tracing.workspace`; `crates/ap-oms/tests/service.rs` — 3 budget integration tests + 12-case proptest randomized sequence; `crates/ap-store/tests/projection.rs` — realized/unrealized split with deposits/withdrawals and missing-baseline fail-closed; `PROGRESS.md` `D-139`/`B-54` closed; plan/status board updated.
- **Verification:** `bash scripts/dev/plan-gate.sh test ap-oms --test service -- budget_usage` 4/4 passed; `ap-risk` 119/119; `ap-store` full projection suite passed; `ap-oms` full service suite passed; `clippy -p ap-store -p ap-oms --all-targets -- -D warnings` clean; `bash scripts/dev/plan-gate.sh full --no-cleanup` **FULL GATE PASSED** (fmt 0, clippy 0, nextest **2,434 passed / 12 skipped**, parity **6/6**, doctests 0, deny 0, audit 0; `C:` free 36 GB); real `algopal.exe` built debug (`cargo build -p ap-cli` exit 0) and ran `--version`, `--help`, `doctor` (exit 0) under isolated `ALGOPAL_*` dirs `C:/Users/samue/.algopal-audit-20261213/t02-real`.
- **Cleanup:** none this slice; warm `libduckdb-sys` artifacts kept.
- **Not tested:** hosted 3-OS CI (`V-02` blocked by GitHub billing `DEC-01`); missing-baseline fail-closed is proven at the projection unit boundary and propagates through `budget_usage`'s ledger error, not through a daemon-tampered SQLite snapshot; proptest runs 12 cases per gate (seed default config). Run 5 archive and `soak-e07c` untouched.
- **Commit:** this commit (push follows).
- **Next exact step:** `T-03` complete restart reconciliation (GTD/trailing/venue drift) + `B-70`, TDD first failing test.

### Entry 013 — 2026-12-15 (`T-03` complete restart reconciliation + `B-70`; `D-140`)
- **Status:** DONE — restart restores GTD and trailing orders, refuses to open on venue/ledger drift, and `audit tail --follow` exits cleanly on a closed reader; full gate and real-binary smoke passed.
- **RED test proof:** Tests added with the slice: `rehydration` covers restoring GTD expiry and trailing distance against a matching venue and refusing side/price/type/trailing/extra-order drift; `ledger_commands::a_following_tail_exits_cleanly_when_the_reader_closes_the_pipe` initially hung because the follower never checked `Output::is_closed()`. The first full-gate run failed `safety::cancel_settles_an_order_the_venue_has_forgotten` after GTD restoration made the old skipped-order setup disappear; fixed by a hidden `PaperVenue::forget_live_order` seam called after reconciliation in both AP-001 runtime-loss tests.
- **Changes:** `crates/ap-core/src/types.rs` — `Order.trailing_distance_bps`, `Order.gtd_expires_at`; `crates/ap-oms/src/service/confirm.rs` — persist both terms on `ORDER_SUBMITTED`; `crates/ap-oms/src/service/rehydrate.rs` — resubmit GTD/trailing terms; `crates/ap-oms/src/service/reconcile.rs` (new) — compare venue `OpenOrder`s and live ledger orders on inflight/fill/price/type/TIF/expiry/trailing and report all drift as `Drift` list; `crates/ap-oms/src/service/error.rs` — `Drift`, `OmsError::Unreconciled`; `crates/ap-oms/src/service/open.rs` — call `reconcile()`, log `oms.reconciled` restored/skipped/drift counts; `crates/ap-oms/src/venue.rs`, `paper/mod.rs` — `OpenOrder.trailing_distance_bps`, hidden `forget_live_order`; `crates/ap-oms/src/service/queries.rs` — hidden `forget_venue_order_for_test`; `crates/ap-oms/tests/rehydration.rs`, `safety.rs` — drift/GTD/trailing/runtime-loss tests; `crates/ap-cli/src/commands/audit.rs` — break follow loop on `out.is_closed()`; `crates/ap-cli/src/output.rs` — broken-pipe marks closed unit test; `crates/ap-cli/src/commands/ledger.rs` — map `Unreconciled` to `EXIT_BLOCKED`; `crates/ap-cli/tests/ledger_commands.rs` — real follower closed-pipe test; `PROGRESS.md` `D-140`/`B-70` closed, plan/status board updated.
- **Verification:** `cargo nextest run -p ap-oms --test rehydration` 8/8 passed; `cargo nextest run -p ap-cli --test daemon_lifecycle_e2e --test ledger_commands` passed including the closed-pipe follower; `cargo clippy -p ap-core -p ap-oms -p ap-cli --all-targets -- -D warnings` clean; `bash scripts/dev/plan-gate.sh full --no-cleanup` **FULL GATE PASSED** (fmt 0, clippy 0, nextest **2,439 passed / 12 skipped**, parity **6/6**, doctests 0, deny 0, audit 0; `C:` free 55 GB); real `algopal.exe --version` and `doctor` exit 0 under isolated `ALGOPAL_*` dirs `C:/Users/samue/.algopal-audit-20261213/t03-real`.
- **Cleanup:** none this slice; warm `libduckdb-sys` artifacts kept.
- **Not tested:** hosted 3-OS CI (`V-02` blocked by GitHub billing `DEC-01`); closed-pipe detection occurs on the follower's next write after the reader closes (a completely quiet follower exits when its next event arrives); Run 5 and `soak-e07c` archives untouched.
- **Commit:** this commit (push follows).
- **Next exact step:** finish remaining `T-03a` slices.

### Entry 014 — 2026-12-15 (`T-03a` slices: `risk set` + `paper`; IN_PROGRESS)
- **Status:** IN_PROGRESS — `risk set` and `paper deposit|withdraw|reset` complete; remaining `T-03a` slices listed above.
- **RED test proof:** `risk_set_changes_limits_in_the_ledger` added in `crates/ap-cli/tests/ledger_commands.rs`; it caught that `max_daily_loss_pct=0` is a valid policy (test updated to `101`, the real invalid bound) and exited 1 on validation. `paper_deposit_withdraw_and_reset_keep_history` failed first on a wrong JSON assertion (`risk show` uses `valuation.cash` after a reset), then passed after reading the real shape.
- **Changes:** `crates/ap-oms/src/service/control.rs` — `set_risk_policy`, `deposit_cash`, `withdraw_cash`, `reset_paper_account`; each validates actor (`Operator`/`System` only), currency, positive amounts, and reset refuses while any order is open, appending `RISK_POLICY_SET`, `CASH_DEPOSITED`, `CASH_WITHDRAWN`, or `PAPER_ACCOUNT_RESET` in a new epoch. `crates/ap-oms/src/service/error.rs` — `InvalidPolicy` and `InvalidAmount`. `crates/ap-cli/src/commands/risk.rs` — `risk set` with `--store`, key=value parsing (decimal/float/u32/bool/timezone; hyphen or underscore; rejects unknown keys, `live_trading_locked`, `kill_switch_level`), writes from effective policy preserving untouched limits. `crates/ap-cli/src/commands/paper.rs` + `cli.rs` — new `paper deposit|withdraw|reset` noun (`--amount`, `--book`, `--store`, reset requires `--yes`); CLI noun and leaf parser tests updated. `crates/ap-cli/tests/ledger_commands.rs` — end-to-end tests cover policy append/readback, zero appends on refused input, cash movements, overdraft refusal, reset confirmation, epoch advances, retained history, and cleared lists.
- **Verification:** targeted tests pass; full gate `bash scripts/dev/plan-gate.sh full --no-cleanup` **FULL GATE PASSED** (fmt/clippy clean, nextest **2,441 passed / 12 skipped**, parity 6/6, doctests/deny/audit clean).
- **Cleanup:** none this slice; warm artifacts kept.
- **Not tested:** setting limits or cash movements through a running daemon (direct writes correctly refuse while a daemon owns the store; RPC methods for these are not in this slice); hosted 3-OS CI still billing-blocked.
- **Commit:** this commit (push follows).
- **Next exact step:** `T-03a` next slice — `import web-sqlite` (write failing test first).

### Entry 015 — 2026-12-16 (`T-03a` remaining slices complete; `D-142`–`D-150`)
- **Status:** DONE — `import web-sqlite`, `bots logs`, `strategy promote`, `audit export`, governance jobs (`ledger compact`, `db vacuum`, daemon 24 h schedule), metrics/projection gauge, and `AP-022` O(1) append validation are implemented and gated.
- **RED test proof / failure fixes:** Targeted tests were added per slice (`import_web_sqlite`, `bots_logs`, `strategy_promote`, `audit_export`, `governance_job`, `append_scaling`). First full gate of this entry caught stale expectations (`cli::cli` still asserted `bots logs` was unimplemented, noun list lacked `ledger`/`db`, and `daemon_bots_e2e` expected exit 69); updated those to the implemented behavior and added missing test imports/allow attributes. Second full gate passed.
- **Changes:** `crates/ap-cli/src/commands/{import,strategy,bots,audit,governance,daemon}.rs`, `crates/ap-cli/src/cli.rs` — new nouns/flags and real implementations; `crates/ap-store/src/maintenance.rs`, `metrics.rs`, `export.rs`, `projection/mod.rs` — snapshot/WAL retention + vacuum, append histogram/projection gauge, portable audit export, `Projection::dry_run_batch` undo-log validation; `crates/ap-oms/src/service/{maintenance,commit,control}.rs` — governance service methods, commit/dry-run without full projection clone; `crates/ap-oms/tests/append_scaling.rs` — rollback equivalence test; `crates/ap-oms/benches/append_scaling.rs` + `Cargo.toml` — Criterion 1k vs 100k accounts benchmark; CLI integration tests and docs.
- **Verification:** `cargo test -p ap-store -p ap-oms` passed; `cargo bench -p ap-oms --bench append_scaling -- --sample-size 20 --measurement-time 2 --warm-up-time 1` medians ~594 µs (1k) vs ~566 µs (100k) — flat, SQLite fsync dominates; `bash scripts/dev/plan-gate.sh full --no-cleanup` **FULL GATE PASSED** (fmt 0, clippy 0, nextest **2,454 passed / 12 skipped**, parity **6/6**, doctests 0, deny 0, audit 0). Real binary `cargo run -q -p ap-cli -- --help` lists `ledger`, `db`, `paper`, `risk`, `import`.
- **Cleanup:** none this slice; warm `libduckdb-sys` artifacts kept.
- **Not tested:** hosted 3-OS CI (`V-02` / `V-05` blocked by GitHub billing `DEC-01`); benchmark uses accounts-only history (append flatness also proven by code structure: no projection clone); long-running daemon memory after completed-record archive compaction not soak-tested.
- **Commit:** this commit (push follows).
- **Next exact step:** `T-04` strict Rivest JSON schema (`B-58`), TDD first failing test, then smallest fix, targeted tests, full gate once, real `algopal.exe` smoke, docs update.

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
