# Algo Pal — Path to 9 v2 Live Execution Board & Build Memory

> **Single source of truth for day-to-day execution of [`PATH_TO_9_IMPLEMENTATION_PLAN_V2.md`](./PATH_TO_9_IMPLEMENTATION_PLAN_V2.md).**
> Every builder session MUST read this file before writing code and update it after every completed micro-slice.

## 1. Current State Snapshot

| Field | Value |
| --- | --- |
| **Active branch** | `phase-5/engine-oms-risk` (tracked by `origin/phase-5/engine-oms-risk`, pushed through `6c5ab04`) |
| **Baseline commit** | `6c5ab04` (`O-01` docs on `55137b5` `T-00a` slices 2–8 + gate env fix on `03815e2` `AP-027` + `D-113` on `257ce17` execution board on `cef9f65` `D-112`) |
| **Active package / slice** | `T-00a` Slices 0–8 + `O-01` docs **DONE + COMMITTED + PUSHED** (`55137b5`, `6c5ab04`); next: `V-01`, then parallel wave `V-02a`, `V-02`, `V-03`, `O-01a`, `O-04`, `P-00a` (all safe during Run 4) |
| **Active Run 4 Guardrail** | **DO NOT TOUCH** `C:\Users\samue\.algopal\soak-e07c` (pid 19480, scheduled task `Algo Pal daemon check (7-day run)`, `bin\algopal-20261214.exe`). Ends **`2026-12-21T03:30Z`**. Read-only inspection only. |
| **Next doc IDs** | Decision: **`D-122`** · Backlog: **`B-75`** (B-73 reserved for O-04 News/Calendar empty state) |
| **Last known full gate** | `2026-12-14 18:52Z` (`T-00a` slices 2–8 + `plan-gate.sh` env fix): 2,346 passed, 10 skipped; parity 6/6; fmt/clippy/doctests/deny/audit exit 0 |
| **Build target & cleanup** | `CARGO_TARGET_DIR` = `C:/Users/samue/.algopal-audit-20261213/target` (~12 GB, C: 41 GB free after full gate) · Cleanup: `bash scripts/dev/plan-gate.sh cleanup --dry-run` |
| **Owner-approved operating protocol (2026-12-14, `D-120`)** | Lead commits each finished gated slice locally without a per-commit ask; approved commits are pushed to `origin/phase-5/engine-oms-risk` as we go; merge, tags/releases, branch ops, deletes, history rewrites and stopping live services still need a fresh yes (one action each). Cleanup `--apply` freely; `--prune-pdbs` only when C: free < 15 GB. Up to 5 parallel subagents on disjoint crates; one full gate per integrated wave; branch stays `phase-5/engine-oms-risk`; `T-01` closeout pre-approved at `2026-12-21T03:30Z` (never before). |

### Gate Progress Summary (45 Core + 2 Optional = 47 Packages)

| Gate | Scope | Done | In Progress | Remaining | Status |
| --- | --- | ---: | ---: | ---: | --- |
| **G1 — Trust Loop** | `T-00a..T-07a` (10 pkgs) | 1 (`T-00a`, `55137b5`) | 0 | 9 | `T-00a` done; `T-01` waits for Run 4 end (`2026-12-21T03:30Z`) |
| **G2 — Prove & Ship** | `V-01..V-06` (7 pkgs) | 0 | 0 | 7 | Starting with `V-01`; `V-02a`/`V-02`/`V-03` safe during Run 4 (hosted runners blocked by owner's GitHub billing lock until fixed, `DEC-01`) |
| **G3 — Research Depth** | `R-01a..R-04` (+ opt `R-05`) | 0 | 0 | 5 (+1 opt) | Queued after `T-01` |
| **G4 — Onboarding & Ops** | `O-01..O-05` (6 pkgs) | 1 (`O-01`, `6c5ab04`) | 0 | 5 | `O-01a`, `O-04` safe during Run 4 |
| **G5 — Audited MCP** | `M-01..M-07` (+ opt `M-08`) | 0 | 0 | 7 (+1 opt) | Queued after `V-04` + `T-04` |
| **G6 — Plugins & Hosts** | `P-00a..P-05` (6 pkgs) | 0 | 0 | 6 | Queued after `V-01` / `M-05` |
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
| `[x]` | `O-01` | Rewrite `README.md`, `SECURITY.md`, `PRIVACY.md` | — | **SAFE NOW** | `6c5ab04` | README.md (Rust-first) + `docs/PRIVACY.md` committed 2026-12-14; `SECURITY.md` lands with `V-02a` per its package scope |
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
