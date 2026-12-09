# Algo Pal (`algo-pal-cli`) — Deep Technical Audit Report

**Audit Date:** 2026-12-09  
**Repository:** `C:\Users\samue\OneDrive\Desktop\projects\algo-pal-cli`  
**Branch / Commit:** `phase-5/engine-oms-risk` @ `2aef005` (5 commits ahead of `main` @ `22f1837`)  
**Mode:** Read-only code audit (no source files modified; all CLI tests executed in isolated scratch directories; active soak watchdog `soak.exe` PID 1768 left undisturbed).  

---

## Executive Verdict

Algo Pal has strong foundational discipline in its domain primitives (`rust_decimal` money types, BLAKE3 hash-chained SQLite event store, `unsafe_code = "forbid"`, zero `clippy -D warnings`, 505/505 golden parity fixtures passing), **but it is not production-ready — even for unattended paper trading.**

Right now, the project has **critical operational and safety contradictions**:
1. You **cannot trigger the kill switch (`kill halt` / `kill flatten`) while the daemon is running** — it fails with `"a daemon owns ...; stop it, or run this command through it"`, yet `daemon stop` is an unimplemented stub that exits `0` with `"ok": true`.
2. **26 of 56 CLI leaf commands are stubs that exit `0` with `"ok": true`** (`daemon stop`, `bots stop`, `risk set`, `audit export`, etc.), silently lying to scripts and CI.
3. The documented test command **`cargo nextest run --workspace` fails to link out of the box on Windows MSVC** (`LNK1140: limit exceeded for program database`) because bundled `libduckdb-sys` + `arrow` + `parquet` blow past MSVC's PDB limit.
4. **`cargo deny check` and `cargo audit` both fail** due to 3 active RUSTSEC advisories in `serde_json 1.0.154` and 3 yanked `serde 1.0.229` crates.
5. Multiple **P0 risk/OMS/security flaws** exist in verified code paths: cross-book `reduce_only` netting bypass, `OmsService::evaluate_risk` ignoring `request.limit_price` on confirm/direct calls, unsandboxed DuckDB `Connection::open_in_memory()` allowing local file reads, stack-overflow-prone recursive JSON parsing in Kraken WS, YAML "Billion Laughs" expansion DoS in strategy DSL, TUI RSI slice panic, and broken bracket take-profit validation.

**Overall Production Readiness Score: `4.5 / 10`** (paper-trading production; live trading is intentionally compile-time locked off and verified rejected at runtime).

---

## 1. Current State & Reality Check

### 1.1 Tech Stack, Repo Structure, and LOC Breakdown (Verified)

| Component | Language / Stack | Files | Source LOC | Test / Other LOC | Status |
| --- | --- | ---: | ---: | ---: | --- |
| Rust workspace (`crates/ap-*`, 17 crates) | Rust 1.98 (Edition 2024), Tokio, Ratatui, Rusqlite, DuckDB, Arrow/Parquet, `rust_decimal` | 205 src / 87 test | 91,162 | 48,319 test / 1,062 ex / 70 bench | Active development (Phase 5b) |
| Stub crates (`ap-ai`, `ap-engine`, `ap-mcp`, `ap-plugin`) | Rust | 4 | 12 (3 LOC each) | 0 | **Empty stubs** |
| Web reference (`app/`, `components/`, `lib/`) | Next.js 15, TypeScript, Node 22+ | — | 44,336 (24,482 TS + 19,854 TSX) | 94 unit tests | Frozen executable spec |
| Python sidecar (`quant_os/`, `tests/`) | Python 3.11+ | — | 1,488 | 3 pytest tests | Reference only |

**Git & Host Reality:**
- Branch: `phase-5/engine-oms-risk` @ `2aef005` (`fix(ap-cli): a market order takes --price as its reference, not a limit`).
- Recent commits: `db9c11e` (synchronous IPC bind/client, Unix socket in runtime dir), `e51cb55` (daemon owns ledger store & paper venue).
- Pre-existing dirty working tree (untouched by this audit): 2 modified (`agent-kit/README.md`, `agent-kit/skills/algopal-tui/SKILL.md`), 4 untracked (`agent-kit/TUI_REDESIGN_PROMPT.md`, `agent-kit/skills/algopal-tui-design-system/`, `agent-kit/skills/algopal-tui-web-parity/`, `docs/rust-tui/TUI_WEB_PARITY_PLUS_PLAN.md`).
- 9 active git worktrees under `C:\Users\samue\algopal-wt\`.
- Disk: ~42 GB free on `C:`; `CARGO_TARGET_DIR` = `C:/Users/samue/.cargo-target/algopal` (1.1+ GB).
- Background soak watchdog: Run #2 ran 83,531s (23h 12m, 0 late recoveries) before host reboot at `2026-12-09T06:05:29Z`; Run #3 is running (`soak.exe`, PID 1768, started `06:26:10Z`).

### 1.2 Exact Build, Test, Lint, Security & CLI Smoke-Test Results (Verified)

All commands below were actually executed during this audit.

| Gate / Command | Result | Exit | Exact Observed Output / Notes |
| --- | --- | ---: | --- |
| `cargo fmt --all --check` | **PASS** | `0` | Clean formatting across all 17 crates. |
| `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** | `0` | Zero warnings/errors across workspace (required manually exporting MSVC 14.51 & Windows SDK 10.0.26100.0 `LIB`/`INCLUDE`/`PATH`). |
| `cargo build -p ap-cli` | **PASS** | `0` | Built `algopal.exe` (133.7 MB debug binary) in 10m 15s (dominated by `libduckdb-sys v1.20001.0` C++ amalgamation). |
| `cargo nextest run --workspace --no-fail-fast` | **FAIL** | `101` | **`LINK : fatal error LNK1140: limit exceeded for program database; link with /PDB:NONE`** while linking `ap-cli (test "quant_commands")` and `ap-tui (test "tiling_render")`. |
| `cargo nextest run -p ap-core ...` (14 non-DuckDB crates) | **PASS** | `0` | `Summary [ 24.074s] 976 tests run: 976 passed, 0 skipped` (confirms failures are isolated to MSVC `LNK1140` linking on DuckDB-coupled `ap-cli`/`ap-tui` tests). |
| `cargo nextest run -p ap-testkit --features parity --no-fail-fast` | **PASS** | `0` | `Summary [ 6.848s] 6 tests run: 6 passed, 0 skipped` (validates 505 frozen golden JSON files). |
| `cargo deny check` | **FAIL** | `1` | 3 vulnerabilities in `serde_json 1.0.154` (RUSTSEC-2026-0649, 0650, 0659), 3 yanked crates (`serde`, `serde_core`, `serde_derive` `1.0.229`), unmaintained warning `chrono 0.4.45` (RUSTSEC-2026-0543), duplicate crates (`base64`, `foldhash`). |
| `cargo audit` | **FAIL** | `1` | Same 3 `serde_json` CVEs + yanked `serde 1.0.229` + unmaintained `chrono 0.4.45`. |
| `npm run typecheck` | **PASS** | `0` | Clean TS typecheck. |
| `npm run lint` | **PASS** | `0` | Clean ESLint. |
| `npm test` | **PASS** | `0` | 94/94 web reference tests passed (13.7s). |
| `npm run fixtures:check` | **PASS** | `0` | 505/505 golden fixtures match deterministically. |
| `.venv/Scripts/python.exe -m pytest tests -q` | **PASS** | `0` | 3/3 Python tests passed. |

*Note:* The 3 DuckDB-linked crates (`ap-data`, `ap-tui`, `ap-cli`) are the only ones affected by the Windows MSVC `LNK1140` PDB overflow on `cargo nextest run --workspace`.

#### Isolated `algopal.exe` CLI Smoke Tests (Verified Live)

Executed against `C:\Users\samue\.cargo-target\algopal\debug\algopal.exe` with isolated config/data/cache/log directories:

| Test Command | Exit | Result & Verified Behavior |
| --- | ---: | --- |
| `algopal --version` / `--json config path` / `--json config validate` | `0` | **PASS** — clean versioned JSON envelope (`algopal.cli.v1`). |
| `algopal --json strategy list` | `0` | **PASS** — lists built-in strategies cleanly. |
| `algopal --json --mode live risk show --store ...` | `1` | **PASS** — cleanly rejects live mode (`paper only; live trading is a compile-time feature that is off`). |
| `mark set BTC/USD 100000` -> `order preview BTC/USD buy 0.01` -> `order confirm <id>` -> `daemon run` -> `daemon status` -> `audit verify` | `0` | **PASS** — full offline + daemon RPC order flow works; BLAKE3 hash chain verified intact across 12 events (`head.seq = 12`). |
| `algopal --json kill halt --reason "..." --store ...` **(while daemon running)** | `1` | **FAIL (P0-1 REPRODUCED)** — `"a daemon owns ...; stop it, or run this command through it"`. Same failure for `kill flatten`. |
| `algopal --json daemon stop` / `bots stop mybot` / `audit export` / `risk set ...` | `0` | **FAIL (P1-2 REPRODUCED)** — returns `exit 0` with `{"ok": true, "status": "unimplemented", "availableIn": "Phase 5"}`. |
| Setting `ALGOPAL_HISTORY_DIR` then `algopal --json config validate` | `1` | **FAIL (P1-1 REPRODUCED)** — `unknown field: found 'history_dir', expected 'one of mode, timezone, reporting_currency, risk, ai, mcp'`. |
| `algopal --json risk show --store <fresh_after_mark_set>` | `1` | **FAIL (P2-1 REPRODUCED)** — `the ledger has no DAY_ROLLED entry, so there is no start-of-day equity`. |
| Offline-confirmed order after daemon starts (`8` pumps) | `0` | **FAIL (P1-4 REPRODUCED)** — offline order remained `phase: "SUBMITTED", filledQty: "0"` while daemon-confirmed order pumped 2 venue events (`events: 2`). |
| `config.toml` with `timezone = "Mars/Olympus"` | `1` | **REJECTED (P2-2)** — `"only 'UTC' is supported in Phase 1"` (disproves arbitrary-timezone acceptance, but reveals Phase 1 timezone lock still active in Phase 5). |
| `config.toml` with invalid `reporting_currency` | `1` | **PASS** — strictly enum-validated (`USD`, `EUR`, `GBP`, `GHS`). |

### 1.3 What Works End-to-End vs. Stubbed / Incomplete / Broken

- **Genuinely Working End-to-End:**
  - `ap-core`: Exact `rust_decimal` `Price`/`Qty`/`Money`, ULID IDs, instrument specs, causal bar/order domain types.
  - `ap-store`: SQLite WAL event store with BLAKE3 hash chaining, `audit verify`, deterministic projection folding (minus risk/budget validation gap).
  - `ap-indicators`, `ap-strategy`, `ap-backtest`: Batch indicators, DSL v1/v2 parsing & evaluation, causal long-only spot backtester, 505/505 golden parity fixtures.
  - `ap-oms` + `ap-api` + `ap-cli` (partial): Paper order preview/confirm/cancel, daemon named-pipe/Unix-socket JSON-RPC for `mark`/`order`/`daemon status`, config validation (default path).
  - `ap-data`: Kraken & Hyperliquid WS/REST adapters, Yahoo/FX adapters, Parquet history storage & DuckDB SQL query engine (with security/reliability bugs below).
  - `ap-tui`: Ratatui multi-workspace terminal UI (Markets, Research, Execution, Governance, Intelligence views, keymaps, command line).
- **Broken When Combined (Integration Failures):**
  - `kill halt`, `kill flatten`, `kill resume` cannot talk to the running daemon (3 CLI commands broken with active daemon).
  - Pre-existing `SUBMITTED` orders are not rehydrated into `PaperVenue` when daemon starts.
  - `cargo nextest run --workspace` fails linking on Windows MSVC (`LNK1140`).
- **Stubbed / Not Built Yet:**
  - 4 crates are 3-line placeholders: `ap-ai`, `ap-engine`, `ap-mcp`, `ap-plugin`.
  - **26 of 56 CLI leaf commands** are unimplemented stubs that silently exit `0` with `"ok": true` (including `daemon stop`, `bots *`, `risk set`, `audit export`, `ai *`, `mcp *`, `plugin *`), plus 1 placeholder.

---

## 2. Critical Issues & Bugs (Ranked P0 -> P3)

### P0 — Production / Safety / Security Blockers

#### P0-1: Kill-Switch CLI Commands Fail While Daemon Is Running & Drop `--book` Argument
- **Location:** `crates/ap-cli/src/commands/kill.rs:115-154` (`kill::set`, `kill::halt`, `kill::flatten`, `kill::resume`)
- **Evidence (Verified Code + Live Execution):**
  - `kill.rs:124` calls `open_service(...)` directly against the SQLite store instead of routing over the daemon IPC client (`crates/ap-api/src/ipc.rs`).
  - Live smoke test against running `algopal daemon run` returned exit `1`: `"a daemon owns ...; stop it, or run this command through it"`. Meanwhile `algopal daemon stop` is an unimplemented stub returning exit `0`!
  - Additionally, `kill.rs:123` parses the `--book` CLI argument and drops it before calling `service.set_kill_switch(...)` at line 127.
- **Impact:** Operators have **zero working CLI path** to halt trading, flatten positions, or stop the daemon while the daemon is active. Scoped `--book` kill switches silently ignore scope.
- **Fix:** Add `kill.set` / `kill.halt` / `kill.flatten` / `kill.resume` and `daemon.stop` RPC methods to `ap-api` and `daemon.rs`, route `kill.rs` through the daemon client when a daemon lock is present, and pass `book` through `set_kill_switch`.

#### P0-2: Cross-Book Netting Allows Halted/Budget-Exhausted Bot to Open Shorts via `reduce_only: true`
- **Location:** `crates/ap-oms/src/service/mod.rs:1630-1632`; `crates/ap-risk/src/eval.rs:247-254`
- **Evidence (Verified Code):**
  - Pre-trade risk evaluates `reduce_only` against the **account-wide net position** rather than the submitting book's (`bot` vs `manual`) position.
  - Because `reduce_only` orders are exempt from exposure/shorting/budget checks, a bot holding `0` position on an account where `MANUAL` holds `+1.0 BTC` can submit a reduce-only sell on the bot book, bypassing `allow_shorting = false`, freeze flags, and bot capital budgets, leaving the bot book short `-1.0 BTC`.
- **Impact:** Complete bypass of per-book isolation, bot budget caps, and short-selling lockouts.
- **Fix:** Compute `reducing` strictly against the requesting book's own open position (and cap reducing quantity to `book_pos.abs()`).

#### P0-3: `OmsService::evaluate_risk` Ignores `request.limit_price` and Prices Checks at `quote.price`
- **Location:** `crates/ap-oms/src/service/mod.rs:1610-1620`
- **Evidence (Verified Code + Live CLI Nuance):**
  - `let order_price = positive_price(quote).ok_or_else(|| OmsError::NoQuote { ... })?;` — `request.limit_price` is never consulted when sizing notional/margin for pre-trade risk.
  - Nuance observed live: CLI `order preview --price 500000` masks this during preview because the CLI passes `--price` as the preview quote override, **but** `order preview --help` explicitly notes `"The OMS re-reads the store's mark when the intent is confirmed"`, so `confirm()` (and any direct `OmsService`/daemon API call with a live quote feed) evaluates limit orders at `quote.price` instead of worst-case limit price.
- **Impact:** A buy limit order priced far above the current mark can bypass `MAX_ORDER_NOTIONAL` and `AVAILABLE_CAPITAL` on confirmation or direct OMS invocation.
- **Fix:** For `OrderType::Limit` / `StopLimit`, price pre-trade notional and margin requirements at worst-case execution price (`limit_price.max(quote_price)` for buys, `limit_price` for sells/exposure).

#### P0-4: Unsandboxed DuckDB `Connection::open_in_memory()` Enables Arbitrary Local File Read
- **Location:** `crates/ap-data/src/history.rs:422`
- **Evidence (Verified Code):**
  - `query_sql` opens `duckdb::Connection::open_in_memory()` without disabling external filesystem access (`SET enable_external_access = false`) or configuring `allowed_directories` / `allowed_paths`.
  - DuckDB exposes file-reading table functions (`read_text`, `read_csv`, `read_parquet`, `glob`) by default.
- **Impact:** Any user, TUI SQL console input, or future AI/MCP query routed to `query_sql` can enumerate the host filesystem and read arbitrary local files.
- **Fix:** Register curated history Parquet views first, then lock the connection with `SET enable_external_access = false;` (or `SET disabled_filesystems = 'LocalFileSystem';`) before executing user/agent SQL.

#### P0-5: `cargo nextest run --workspace` Fails Linking on Windows MSVC (`LNK1140`)
- **Location:** `Cargo.toml` (missing `[profile.test]`/`[profile.dev]` debug overrides); `crates/ap-data/Cargo.toml` (statically bundling `libduckdb-sys`)
- **Evidence (Verified Execution):**
  - Running `cargo nextest run --workspace --no-fail-fast` exited `101`:
    - `LINK : fatal error LNK1140: limit exceeded for program database; link with /PDB:NONE` on `ap-cli (test "quant_commands")` and `ap-tui (test "tiling_render")`.
  - Every integration test binary that depends transitively on `ap-data` links the full C++ `libduckdb-sys` amalgamation + `arrow 60.2` + `parquet 60.2` debuginfo into a single `.pdb`, exceeding MSVC's PDB limit.
- **Impact:** The primary documented test command in `AGENTS.md §5` is broken on native Windows.
- **Fix:** Add `[profile.dev] debug = "line-tables-only"` (or `[profile.dev.package."*"] debug = 0`) and `[profile.test] debug = "line-tables-only"` in root `Cargo.toml`, and consider isolating DuckDB behind a Cargo feature or storage trait.

#### P0-6: Supply-Chain Gate Fails — 3 Active `serde_json` CVEs & 3 Yanked `serde` Crates
- **Location:** `Cargo.lock` (`serde_json 1.0.154`, `serde 1.0.229`, `serde_core 1.0.229`, `serde_derive 1.0.229`)
- **Evidence (Verified Execution):**
  - `cargo deny check` (exit 1) and `cargo audit` (exit 1) report:
    - **RUSTSEC-2026-0649** (`serde_json 1.0.154`): Stack overflow parsing untrusted JSON.
    - **RUSTSEC-2026-0650** (`serde_json 1.0.154`): Arbitrary value stack overflow.
    - **RUSTSEC-2026-0659** (`serde_json 1.0.154`): Non-UTF-8 error message vulnerability.
    - **Yanked crates:** `serde`, `serde_core`, `serde_derive` `1.0.229`.
- **Impact:** Every exchange WebSocket/REST adapter, IPC endpoint, and CLI input parses JSON through vulnerable `serde_json 1.0.154`, exposing the daemon to remote DoS/crash and breaking `cargo deny`/`cargo audit` CI gates.
- **Fix:** Run `cargo update -p serde -p serde_core -p serde_derive -p serde_json` to patched non-yanked versions and re-verify `cargo deny check` and `cargo audit`.

#### P0-7: Unbounded Recursive-Descent JSON Parser in Kraken WS Adapter (Stack Overflow DoS)
- **Location:** `crates/ap-data/src/kraken/ws.rs:1854-1919` (`parse_value`, `parse_object`, `parse_array`)
- **Evidence (Verified Code):**
  - Hand-rolled recursive descent parser recurses directly on `{` (`parse_object`) and `[` (`parse_array`) with zero nesting-depth counter or limit.
- **Impact:** A malformed or hostile deeply nested WebSocket frame triggers immediate stack overflow and terminates the daemon/TUI process.
- **Fix:** Thread a `depth: usize` parameter capped at e.g. `MAX_JSON_DEPTH = 64`, returning `Err(DataError::Parse(...))` on overflow.

#### P0-8: Unbounded YAML Anchor/Alias Expansion ("Billion Laughs" OOM DoS) in Strategy DSL
- **Location:** `crates/ap-strategy/src/dsl/v2/yaml.rs:215-254`; `crates/ap-strategy/src/dsl/parse.rs:290`
- **Evidence (Verified Code):**
  - The custom YAML resolver expands aliases (`*anchor`) recursively into owned values without bounding total expanded node count, output size, or expansion depth.
- **Impact:** Loading a small crafted strategy YAML file can allocate gigabytes of memory and OOM-kill the CLI, daemon, or TUI.
- **Fix:** Enforce hard caps on alias expansion count (e.g., max 1,000), nesting depth (e.g., max 32), and total parsed nodes, or disallow YAML aliases in strategy DSL specs.

#### P0-9: TUI Out-of-Bounds Slice Panic in HD Chart RSI Overlay
- **Location:** `crates/ap-tui/src/widgets/hd_chart.rs:388`; `crates/ap-tui/src/widgets/chart.rs:565-594`
- **Evidence (Verified Code):**
  - Directly slices `&snapshot.rsi14[start..end]` using candle window indices `start..end` without clamping against `snapshot.rsi14.len()`.
- **Impact:** Any chart viewport where `snapshot.rsi14` has fewer elements than visible candles panics and crashes the terminal UI.
- **Fix:** Use `snapshot.rsi14.get(start..end)` or clamp `end = end.min(snapshot.rsi14.len())` and `start = start.min(end)`.

#### P0-10: `ExitSpec::validate` Rejects `OrderType::Limit` for Bracket Take-Profit Legs
- **Location:** `crates/ap-oms/src/algo/bracket.rs:85-139` (lines `92-127`)
- **Evidence (Verified Code):**
  - `match self.order_type` only permits `OrderType::StopLoss` and `OrderType::StopLimit`; `OrderType::Limit` returns `Err(AlgoError::InvalidExit { reason: "an exit leg must be a stop-loss or stop-limit order" })`.
- **Impact:** Standard bracket orders (entry + stop-loss + limit take-profit) cannot be constructed or validated.
- **Fix:** Differentiate stop-loss vs take-profit leg validation and accept `OrderType::Limit` with a positive `limit_price` for take-profit legs.

#### P0-11: Non-Atomic Event Append / Commit in `OmsService::preview`
- **Location:** `crates/ap-oms/src/service/mod.rs:582-626`
- **Evidence (Verified Code):**
  - `preview` performs separate store append calls rather than committing `[IntentCreated, IntentApprovalRequested]` (or `[IntentCreated, IntentRejected]`) inside one SQLite transaction.
- **Impact:** A crash between the two appends orphans the intent and permanently consumes its `client_order_id`.
- **Fix:** Commit all events emitted by `preview()` inside a single atomic `store.append_batch(...)` transaction.

#### P0-12: `Projection::validate` Skips Account Risk Policy and Budget Invariants
- **Location:** `crates/ap-store/src/projection/mod.rs:305-334`
- **Evidence (Verified Code):**
  - `Projection::validate` only validates instrument specs (`InstrumentSpec::validate`), skipping account risk policies and book budget constraints.
- **Impact:** Corrupted or invalid risk policies and budgets survive snapshot load/replay silently.
- **Fix:** Extend `Projection::validate` to validate every account's risk policy, book budget allocations, and ledger conservation invariants.

---

### P1 — High-Severity Correctness, Security & Operational Defects

| ID | Location | Verified Defect & Evidence | Impact | Concrete Fix |
| --- | --- | --- | --- | --- |
| **P1-1** | `crates/ap-config/src/config.rs` | Setting `ALGOPAL_HISTORY_DIR` breaks `config validate` (**reproduced live**: `unknown field: found 'history_dir'`). Figment maps `ALGOPAL_*` env vars into `Config` with `deny_unknown_fields`. | Documented history-dir env override breaks all config loading. | Add `history_dir` to `Config` or filter path env vars out of the Figment env provider. |
| **P1-2** | `crates/ap-cli/src/commands/mod.rs` (26 leaf commands) | 26 unimplemented CLI commands (`daemon stop`, `bots stop`, `risk set`, `audit export`, etc.) exit **`0`** with `{"ok": true, "status": "unimplemented"}` (**reproduced live**). | Automation and CI checking exit codes or `.ok` silently assume operations succeeded. | Return non-zero exit code (e.g., `2` or `69`) and `"ok": false` for unimplemented commands. |
| **P1-3** | `crates/ap-api/src/ipc.rs:265-329` | Windows named pipe uses default `ServerOptions::new()` with no explicit owner-only DACL; Unix socket lacks explicit `0o600` + peer UID verification. | On multi-user hosts, another local user can send arbitrary trading/mark RPC calls to the daemon. | Restrict Windows pipe DACL to current user SID (`reject_remote_clients(true)` + explicit `SECURITY_ATTRIBUTES`); enforce `0o600` + `SO_PEERCRED` on Unix. |
| **P1-4** | `crates/ap-cli/src/commands/daemon.rs` / `crates/ap-oms/src/service/mod.rs` | Daemon does not rehydrate pre-existing `SUBMITTED` orders into `PaperVenue` on startup (**observed live**: offline-submitted order remained `phase: "SUBMITTED", filledQty: "0"` after 8 daemon pumps). | Resting limit/stop or offline-submitted orders are permanently stranded across restarts. | Replay open/submitted orders from `Projection` into `PaperVenue` on daemon boot. |
| **P1-5** | `crates/ap-oms/src/service/mod.rs:2111-2131` | 8-hour perpetual funding/borrow accrual can be evaded via micro-fills across 8h boundaries. | Paper PnL diverges from realistic funding/borrow costs. | Track funding/borrow index checkpoints independently of fill timestamps and settle pro-rata before applying fill deltas. |
| **P1-6** | `crates/ap-risk/src/eval.rs:266, 498`; `crates/ap-risk/src/corrected.rs:407-413` | `contract_multiplier` omitted in notional/exposure math; `AVAILABLE_CAPITAL` check can be bypassed on short-opening orders. | Multiplied contracts underestimate exposure; under-margined shorts slip past risk. | Include `spec.contract_multiplier` consistently and enforce initial margin reservation for shorts. |
| **P1-7** | `crates/ap-data/src/history.rs:210-213, 427-447` | `BarBuilder` reopens already-flushed buckets on late/out-of-order ticks; `query_sql` includes `received_at_ms` in `SELECT DISTINCT`, preventing deduplication. | Duplicate OHLCV rows corrupt backtests and indicators. | Reject/quarantine ticks older than the flushed high-water mark; deduplicate on `(symbol, timeframe, open_time_ms)` keeping latest `received_at_ms`. |
| **P1-8** | `crates/ap-data/src/history.rs:826-881` | Parquet history writes are uncompressed (`Compression::UNCOMPRESSED`), create many tiny files, and rename temp files without `sync_all()`. | Disk bloat, slow scans, and potential corrupt Parquet files on power loss. | Enable `ZSTD`/`SNAPPY` compression, coalesce partitions, and call `sync_all()` before atomic rename. |
| **P1-9** | `crates/ap-data/src/` (5 REST adapters) | `reqwest::Client::builder().timeout(...).build().unwrap_or_default()` silently falls back to an **infinite-timeout** HTTP client on builder error. | Hung upstream HTTP calls wedge ingestion tasks indefinitely. | Return typed `DataError` via `?` instead of `.unwrap_or_default()`. |
| **P1-10** | `crates/ap-config/src/logging.rs:58-90` | Log redaction patterns miss common credential formats (query params, dotted/hyphenated auth headers, JSON fields) and log files omit `0o600` owner-only permissions. | Sensitive auth material can leak into world-readable logs. | Broaden redaction patterns and enforce owner-only file permissions on log creation. |

---

### P2 — Medium-Severity Bugs & Parity / UX Gaps

- **P2-1: `risk show` fails on a fresh store after `mark set` (Reproduced Live)** — `mark set` initializes `AccountDeposited` + `MarkUpdated` without rolling a trading day (`DAY_ROLLED`), causing `algopal risk show` to fail until an order preview happens to roll the day.
- **P2-2: `ap-config` still locks `timezone` to `"UTC"` with Phase 1 message (Reproduced Live)** — Non-UTC timezones fail `config validate` with `"only 'UTC' is supported in Phase 1"`, contradicting Phase 5 `tradingDayTimeZone` support in `ap-risk`.
- **P2-3: Indicator math edge divergences (`crates/ap-indicators/`)**:
  - `AdxStream` (`streaming.rs:809-815`) diverges from batch `adx` (`volatility.rs:142`) on the first `2 * period` bars.
  - Incremental rolling sums (`streaming.rs:102-112`) accumulate floating-point drift over long streams.
  - Pearson correlation (`stats.rs:46-51`) can breach `[-1.0, 1.0]` without clamping.
- **P2-4: `ap-backtest` is long-only spot cash (`crates/ap-backtest/src/sim.rs:215-269`)** — No shorting, leverage, margin liquidation, or perpetual funding simulation, creating a structural parity gap with `ap-oms`.
- **P2-5: TUI formatting, theme & command-line edge bugs (`crates/ap-tui/`)**:
  - `widgets/numfmt.rs:22-27`: `round` suffers IEEE-754 double-rounding.
  - `workspaces/research.rs:903`: renders `NaN` profit factor as `9.99x`.
  - `widgets/help.rs:38`: hardcoded ANSI colors break `NO_COLOR` and light themes.
  - `cmdline.rs:558-585`: parser edge bugs on quoted/escaped arguments.
- **P2-6: JSON-RPC 2.0 error code deviations (`crates/ap-api/src/ipc.rs`)** — Custom codes returned where standard JSON-RPC 2.0 codes apply.

---

### P3 — Low-Severity Hygiene & Debt

- **P3-1: Unmaintained & duplicate dependencies (`Cargo.lock`, `deny.toml`)** — `chrono 0.4.45` triggers RUSTSEC-2026-0543 (workspace already uses `jiff 0.2.46`), plus duplicate `base64` and `foldhash` versions.
- **P3-2: Four empty 3-line stub crates (`ap-ai`, `ap-engine`, `ap-mcp`, `ap-plugin`)** — Inflate crate count (17 vs 13 real crates) and mask missing Phase 6–8 work.

---

## 3. Performance & Architecture Bottlenecks

### 3.1 Verified Bottlenecks & Scaling Limits
1. **Monolithic C++ DuckDB + Arrow + Parquet Coupling (`ap-data` -> `ap-tui` / `ap-cli`):** 10m 15s cold `ap-cli` build, 133.7 MB debug `algopal.exe`, and MSVC `LNK1140` PDB overflow across integration test binaries.
2. **Uncompressed Parquet Small-File Amplification (`crates/ap-data/src/history.rs:826-881`):** Uncompressed tiny Parquet files degrade disk efficiency and DuckDB glob scan latency.
3. **God Files:** `crates/ap-oms/src/service/mod.rs` (>2,100 LOC), `crates/ap-data/src/kraken/ws.rs` (>1,900 LOC), and `crates/ap-data/src/history.rs` (~900+ LOC) concentrate unrelated responsibilities and make changes brittle.
4. **Split-Brain Ownership During Daemon Transition:** Phase 5b moved ledger ownership to the daemon (`D-061`), but left `kill` and other legacy direct-store paths un-migrated and omitted open-order rehydration on daemon boot.
5. **Deterministic Order ID Collisions on Restart (`ap-oms`):** Restart-safe monotonic ID derivation needs strict anchoring to persisted sequence state to prevent collisions.

### 3.2 Hypotheses / Unverified Risks (Explicitly Separated from Verified Facts)
- **UNVERIFIED — OneDrive / Windows File-Lock Rename Contention:** `ap-tui` `:theme save` (`saved_theme.rs:59`) calls bare `fs::rename` without retry/backoff (unlike `preset.rs`). Under OneDrive sync or AV scanning on Windows, bare renames may intermittently fail and orphan `.tmp` files. *(Static inspection only; not reproduced live.)*
- **UNVERIFIED — TUI Frame Freeze / Memory Spike on Large Backtests:** `ap-tui` `cmdline.rs:745` computes `IndicatorSnapshot` synchronously on the reducer thread; importing very large candle windows (e.g., `--limit 250,000`) is likely to freeze TUI frames and spike RSS. *(Static call-graph inspection only; not benchmarked live.)*

---

## 4. Honest Project Rating & Readiness Score (No Sugarcoating)

| Dimension | Score | Justification |
| --- | :---: | --- |
| **Architecture & Code Quality** | **6.5 / 10** | Strong core invariants (`rust_decimal`, BLAKE3 hash-chained event store, `unsafe_code = "forbid"`, zero `clippy -D warnings`), dragged down by 2,100-LOC god files, 4 empty stub crates, and DuckDB statically coupled into UI/CLI test binaries. |
| **Reliability & Error Handling** | **4.5 / 10** | Critical operational failures under real daemon usage (`kill halt`/`flatten` fail when daemon runs, `daemon stop` is a stub, offline orders strand on restart, non-atomic `preview`, plus crash/DoS vectors in Kraken WS, YAML DSL, and TUI RSI charts). |
| **Test Coverage & Verification** | **6.0 / 10** | Strong 48k LOC test corpus + 505/505 golden parity fixtures + passing web/Python suites (976/976 passed across the 14 non-DuckDB crates), **but** `cargo nextest run --workspace` fails linking on Windows MSVC (`LNK1140`), `cargo deny`/`cargo audit` fail, and critical daemon/risk integration bugs escaped coverage. |
| **Performance** | **5.5 / 10** | Native Rust quant/replay paths are fast, but 10m+ cold builds, 133.7 MB debug binaries, uncompressed Parquet small-file explosion, and synchronous TUI indicator calculation degrade scalability and developer velocity. |
| **CLI UX & Maintainability** | **4.5 / 10** | Good versioned JSON output (`algopal.cli.v1`) undermined by 26 stub commands exiting `0` with `"ok": true`, `ALGOPAL_HISTORY_DIR` breaking `config validate`, `risk show` failing on fresh stores, and dead-end daemon error messages. |
| **Overall Production Readiness** | **4.5 / 10** | **Not ready for unattended paper trading (0/10 for live trading, intentionally disabled).** Core quant/ledger primitives are solid, but safety controls, daemon lifecycle, supply-chain gates, and Windows test execution have P0 blockers. |

### How Far Is This Project From Genuinely Production-Ready?

For **unattended paper trading (CLI + daemon + TUI)** — i.e., shipping Phase 5 honestly — it is **~2 to 4 focused engineering weeks away**. The math, event sourcing, parity harness, and adapters exist; the gap is resolving P0 safety/risk bugs, finishing daemon RPC ownership, hardening parsers/DuckDB, fixing dependency CVEs, and making stub CLI commands fail honestly.

For the **full platform vision** (embedded AI agents, MCP server, WASM plugins, live-capable engine, margin/perp backtesting), it is **months away** — `ap-ai`, `ap-engine`, `ap-mcp`, and `ap-plugin` are 3-line stubs today.

### Top 5 Highest-Leverage Fixes (In Exact Execution Order)

1. **Restore Supply-Chain & Windows Test Gates (`Cargo.lock`, `Cargo.toml`)** — Update `serde` / `serde_json` to clear RUSTSEC-2026-0649/0650/0659 and yanked `1.0.229`, and configure `[profile.dev]`/`[profile.test]` `debug = "line-tables-only"` (or per-dep `debug = 0`) so `cargo deny check`, `cargo audit`, and `cargo nextest run --workspace` pass cleanly on Windows MSVC.
2. **Finish Daemon Control, Kill Switches & Honest Stub Exit Codes (`ap-api`, `ap-cli/kill.rs`, `daemon.rs`, `ap-oms`)** — Route `kill halt`/`flatten`/`resume` (honoring `--book`) and `daemon stop` over authenticated local IPC (`DACL` / `0o600` + `SO_PEERCRED`), rehydrate `SUBMITTED` orders into `PaperVenue` on daemon boot, and make all 26 unimplemented CLI stubs exit non-zero with `"ok": false`.
3. **Fix P0 Risk & OMS Financial Correctness Bugs (`ap-oms`, `ap-risk`, `ap-store`)** — Scope `reduce_only` strictly to the submitting book, price limit orders at worst-case limit price in `OmsService::evaluate_risk`, make `preview()` single-transaction atomic, allow `OrderType::Limit` take-profits in `ExitSpec::validate`, multiply by `contract_multiplier` in `ap-risk`, and validate risk policies/budgets in `Projection::validate`.
4. **Sandbox Untrusted Inputs & Close Crash/DoS Vectors (`ap-data`, `ap-strategy`, `ap-tui`)** — Lock DuckDB `Connection::open_in_memory()` with `SET enable_external_access = false`, bound recursion depth in Kraken WS JSON parser, cap YAML alias expansion in `ap-strategy`, clamp `&snapshot.rsi14[start..end]` in `ap-tui`, and remove `.unwrap_or_default()` infinite-timeout HTTP fallbacks.
5. **Fix Config & Data Durability Traps (`ap-config`, `ap-data`)** — Resolve `ALGOPAL_HISTORY_DIR` vs `deny_unknown_fields`, handle missing `DAY_ROLLED` cleanly on fresh stores (`risk show`), enable Parquet compression + `sync_all()` before rename, and deduplicate `BarBuilder` / `query_sql` bars on `(symbol, timeframe, open_time_ms)`.
