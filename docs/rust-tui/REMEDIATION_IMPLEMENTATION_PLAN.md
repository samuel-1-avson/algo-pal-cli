# Algo Pal (`algo-pal-cli`) — Audit Remediation Implementation Plan

> **Finished on 2026-12-10** ([report](reports/REMEDIATION-P5.md)). The runs that it names are over. The present state is on the dated live board: [PLAN_V2_STATUS.md](PLAN_V2_STATUS.md).

**Purpose:** Actionable, copy-paste-ready task specifications (`REM-T01` through `REM-T22`) for an AI lead orchestrator and parallel AI subagents to resolve every finding in `AUDIT_REPORT.md` in exact dependency order.

**How to use this document:**
- The lead orchestrator executes **Lead** tasks directly and dispatches **Subagent** tasks via `delegate_task` using `agent-kit/templates/DELEGATION_BRIEF.md` filled verbatim from each task card below.
- Load `agent-kit/skills/algopal-remediation-orchestrator/SKILL.md` before starting.
- Every task includes exact `YOU OWN` and `YOU MUST NOT TOUCH` lists so parallel tasks inside a wave never collide on files.

---

## Global Environment & Verification Baseline (Include in Every Subagent Context)

- **Repo root:** repository root (`algo-pal-cli`)
- **Branch:** `phase-5/engine-oms-risk` (or a dedicated branch `phase-5/audit-remediation` created from it by the lead — subagents never switch branches or commit)
- **Target dir:** set `CARGO_TARGET_DIR` outside OneDrive per `docs/rust-tui/PROGRESS.md` §Local Rust build environment
- **Git for `cargo deny`/`cargo audit` on Windows:** prepend Git for Windows `cmd` dir to `PATH` per `AGENTS.md §8`
- **MSVC environment (Windows bash):** export MSVC `bin/Hostx64/x64`, Windows SDK `ucrt`/`um`/`shared` `INCLUDE` & `LIB` per `docs/rust-tui/PROGRESS.md` §Local Rust build environment (never invoke `vcvars64.bat`).
- **Golden rules:** `unsafe_code = "forbid"`, no `unwrap`/`expect`/`panic`/`todo` in non-test Rust, `rust_decimal` only for money/qty, paper/testnet only (`live` feature stays off), never touch `soak.exe` or unrelated dirty files.

---

## Wave W0 — Top Fix #1: Restore Supply-Chain & Windows Test Gates (Lead-Only)

> **Concurrency:** Sequential, executed directly by Lead (modifies workspace `Cargo.toml`, `Cargo.lock`, `deny.toml`).  
> **Gate:** Do not dispatch W1 until `cargo deny check`, `cargo audit`, and `cargo nextest run --workspace` ALL exit `0`.

### `REM-T01` — Clear `serde_json` CVEs & Yanked `serde` Crates (`P0-6`)
- **Wave:** W0 | **Role:** `lead` | **Depends on:** none
- **Skills:** `agent-kit/skills/algopal-remediation-orchestrator/SKILL.md`, `agent-kit/skills/algopal-safety/SKILL.md`
- **YOU OWN:** `Cargo.lock`, `deny.toml` (only if advisory exception metadata needs updating — prefer upgrading over ignoring)
- **YOU MUST NOT TOUCH:** any `crates/*/src/**`, `app/**`, `components/**`, `lib/**`
- **Requirements:**
  1. Run `cargo update -p serde -p serde_core -p serde_derive -p serde_json` so `serde_json` upgrades past `1.0.154` (fixing RUSTSEC-2026-0649, RUSTSEC-2026-0650, RUSTSEC-2026-0659) and `serde`/`serde_core`/`serde_derive` upgrade off yanked `1.0.229`.
  2. Verify `cargo deny check` and `cargo audit` report **0 vulnerabilities** and **0 yanked crates**. (Note: `chrono` unmaintained warning RUSTSEC-2026-0543 is tracked in `REM-T18`; do not add permanent blanket ignores for CVEs.)
- **Acceptance:**
  - `cargo deny check` -> exit `0` (zero CVE/yanked errors)
  - `cargo audit` -> zero `RUSTSEC-2026-0649/0650/0659`, zero yanked crate errors
  - `cargo check --workspace --all-targets` -> exit `0`
- **Commit:** `fix(deps): update serde and serde_json to clear RUSTSEC-2026-0649/0650/0659 and yanked 1.0.229 [REM-T01]`

### `REM-T02` — Fix Windows MSVC `LNK1140` PDB Overflow (`P0-5`)
- **Wave:** W0 | **Role:** `lead` | **Depends on:** `REM-T01`
- **Skills:** `agent-kit/skills/algopal-remediation-orchestrator/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `Cargo.toml` (root workspace profiles only)
- **YOU MUST NOT TOUCH:** any `crates/*/src/**`
- **Requirements:**
  1. Add workspace dev/test debug-info tuning in root `Cargo.toml` so bundled `libduckdb-sys` + `arrow` + `parquet` do not overflow MSVC's 4 GB PDB limit during `ap-cli` and `ap-tui` integration test linking:
     ```toml
     [profile.dev]
     debug = "line-tables-only"

     [profile.dev.package."*"]
     debug = 0

     [profile.test]
     debug = "line-tables-only"

     [profile.test.package."*"]
     debug = 0
     ```
  2. Verify that stack traces in workspace crates still carry file/line info (`line-tables-only`) while third-party C++/Arrow/Parquet deps strip heavy debuginfo (`debug = 0`).
  3. Record decision `D-062` in `docs/rust-tui/PROGRESS.md` explaining the profile change and Windows MSVC `LNK1140` root cause.
- **Acceptance:**
  - `cargo fmt --all --check` -> exit `0`
  - `cargo clippy --workspace --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run --workspace --no-fail-fast` -> exit `0` (all 17 crates compile, link, and pass — zero `LNK1140`!)
  - `cargo nextest run -p ap-testkit --features parity` -> exit `0` (6/6 passed, 505 golden files)
- **Commit:** `build(workspace): cap dev/test debuginfo to fix Windows MSVC LNK1140 PDB overflow [REM-T02]`

---

## Wave W1 — Top Fix #2: Daemon Control, Kill Switches, IPC Auth & Honest Stubs

> **Concurrency Plan:**
> - **Step W1-A (Parallel — 2 subagents):** `REM-T03` (`crates/ap-api/**`) + `REM-T05` (`crates/ap-cli/src/commands/mod.rs`, `output.rs`, `main.rs`, stub tests). Zero file overlap!
> - **Step W1-B (Sequential after W1-A):** `REM-T04` (`crates/ap-cli/src/commands/daemon.rs`, `kill.rs`, `ledger.rs` + `crates/ap-oms/src/service/mod.rs` boot rehydration hook).
> - **Step W1-C (Mandatory Gate):** Read-only `reviewer` subagent reviews combined W1 diff (IPC ACLs + kill routing + stub exit codes). Lead runs live isolated daemon smoke test.

### `REM-T03` — Local IPC Authentication, Kill/Stop RPC Protocol & JSON-RPC 2.0 Codes (`P1-3`, `P2-6`)
- **Wave:** W1-A | **Role:** `subagent:implementer` | **Depends on:** `REM-T02`
- **Skills:** `agent-kit/skills/algopal-oms-risk-hardening/SKILL.md`, `agent-kit/skills/algopal-safety/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-api/src/**`, `crates/ap-api/tests/**` (if any)
- **YOU MUST NOT TOUCH:** `Cargo.toml`, `Cargo.lock`, `crates/ap-cli/**`, `crates/ap-oms/**`, `docs/rust-tui/PROGRESS.md`
- **Requirements:**
  1. **RPC Methods (`types.rs`, `client.rs`, `ipc.rs`):** Add typed request/response params for:
     - `kill.set` / `kill.halt` / `kill.flatten` / `kill.resume` (explicitly carrying optional `book: Option<BookId>`, `reason: String`, `actor`)
     - `daemon.stop` (graceful shutdown signal returning `{ stopping: true, pid }`)
  2. **Owner-Only Local IPC Auth (`ipc.rs:265-329`, `P1-3`):**
     - **Windows:** Configure named pipe creation with `reject_remote_clients(true)` and an explicit owner-only DACL restricting access to the current user SID (respect `unsafe_code = "forbid"` — use safe crate wrappers already in workspace or escalate a `D-NNN` proposal to Lead rather than using `unsafe`). Also enforce a per-session random IPC nonce stored in an owner-only runtime file beside the pipe/socket as defense-in-depth so unauthorized local processes cannot dispatch RPCs.
     - **Unix:** Create socket parent dir `0o700`, set socket permissions `0o600` immediately on bind, and verify peer UID matches `geteuid()` (`SO_PEERCRED` / `getpeereid`) before dispatching requests.
  3. **JSON-RPC 2.0 Standard Error Codes (`error.rs`, `ipc.rs`, `P2-6`):** Map parse error (`-32700`), invalid request (`-32600`), method not found (`-32601`), invalid params (`-32602`), internal error (`-32603`), and domain/application errors strictly in `-32000..-32099`.
  4. **Tests:** Add unit & integration tests verifying standard JSON-RPC error codes, rejection of unauthenticated/wrong-nonce clients, and round-trip serialization for `kill.*` and `daemon.stop`.
- **Acceptance:**
  - `cargo fmt -p ap-api -- --check` -> exit `0`
  - `cargo clippy -p ap-api --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-api` -> exit `0`
- **Commit (by Lead):** `feat(ap-api): add authenticated local IPC, kill/stop RPCs, and JSON-RPC 2.0 codes [REM-T03]`

### `REM-T05` — Make All 26 Unimplemented CLI Stubs Exit Non-Zero with `"ok": false` (`P1-2`)
- **Wave:** W1-A (parallel with `REM-T03`) | **Role:** `subagent:implementer` | **Depends on:** `REM-T02`
- **Skills:** `agent-kit/skills/algopal-oms-risk-hardening/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-cli/src/commands/mod.rs`, `crates/ap-cli/src/output.rs`, `crates/ap-cli/src/main.rs`, `crates/ap-cli/tests/**` (only stub exit-code assertions)
- **YOU MUST NOT TOUCH:** `crates/ap-cli/src/commands/daemon.rs`, `crates/ap-cli/src/commands/kill.rs`, `crates/ap-api/**`, `Cargo.toml`
- **Requirements:**
  1. Change `Outcome::Stub { phase }` handling so every unimplemented leaf command returns a deterministic **non-zero exit code** (e.g., exit code `2` or `69` `EX_UNAVAILABLE` — document in CLI contract) and emits `"ok": false` with structured error fields (`"code": "UNIMPLEMENTED"`, `"status": "unimplemented"`, `"availableIn": phase`) in `--json` mode.
  2. Remove the misleading doc comment at `commands/mod.rs:185` that claimed stubs exit zero.
  3. Update existing CLI tests that asserted exit `0` for stubs, and add a table-driven test asserting representative stubs (`bots stop`, `risk set`, `audit export`, `ai ask`, `mcp serve`, `plugin list`) all exit non-zero and set `"ok": false`.
  4. Leave `daemon stop` ready to be wired as a real command in `REM-T04`.
- **Acceptance:**
  - `cargo fmt -p ap-cli -- --check` -> exit `0`
  - `cargo clippy -p ap-cli --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-cli` -> exit `0`
- **Commit (by Lead):** `fix(ap-cli): return non-zero exit and ok=false for unimplemented CLI stubs [REM-T05]`

### `REM-T04` — Route `kill *` (with `--book`) & `daemon stop` Over Daemon IPC + Rehydrate Open Orders on Boot (`P0-1`, `P1-4`)
- **Wave:** W1-B | **Role:** `subagent:implementer` | **Depends on:** `REM-T03`, `REM-T05`
- **Skills:** `agent-kit/skills/algopal-oms-risk-hardening/SKILL.md`, `agent-kit/skills/algopal-safety/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-cli/src/commands/daemon.rs`, `crates/ap-cli/src/commands/kill.rs`, `crates/ap-cli/src/commands/ledger.rs` (only daemon-routing helper if shared), `crates/ap-cli/src/commands/mod.rs` (wiring `daemon stop` off stub), `crates/ap-oms/src/service/mod.rs` (ONLY adding `rehydrate_open_orders` method — keep diff surgical), `crates/ap-cli/tests/**`
- **YOU MUST NOT TOUCH:** `crates/ap-risk/**`, `crates/ap-store/**`, `Cargo.toml`, `Cargo.lock`
- **Requirements:**
  1. **Route `kill halt` / `kill flatten` / `kill resume` / `kill status` through daemon IPC (`P0-1`):**
     - In `crates/ap-cli/src/commands/kill.rs:115-154`, use the same daemon-discovery / IPC-routing pattern as `order.rs` and `mark.rs`: if a daemon owns the store, send the `kill.*` RPC over the authenticated `ap-api` client; only open the store directly when no daemon is running.
     - **Fix dropped `--book` argument (`kill.rs:123-127`):** Forward `--book` into both direct `service.set_kill_switch(...)` and the `kill.*` RPC payload so book-scoped kill switches actually target that book (and fail cleanly if the book does not exist).
  2. **Implement real `daemon stop` (`daemon.rs`, `commands/mod.rs`):**
     - Handle `daemon.stop` RPC inside the daemon event loop by triggering graceful shutdown (`CancellationToken` / stop flag), flushing pending store writes, removing socket/lock/nonce files cleanly, and returning `exit 0` from `algopal daemon stop`.
     - If no daemon is running, `algopal daemon stop` returns a clean non-zero error (`DAEMON_NOT_RUNNING`).
  3. **Rehydrate Pre-Existing `SUBMITTED` / Open Orders on Daemon Boot (`P1-4`):**
     - Add `OmsService::rehydrate_open_orders(&mut self)` (called during daemon startup before entering the pump loop) that scans `self.projection` for all non-terminal orders (`Submitted`, `Accepted`, `PartiallyFilled`, resting limit/stop orders) and registers them into `PaperVenue` with their remaining quantity and order spec so subsequent venue pumps fill/trigger them accurately.
     - Verify idempotency: restarting the daemon twice must not duplicate orders or fills.
  4. **Tests:** Add integration tests proving:
     - While daemon is running: `kill halt --book ...` succeeds via IPC, subsequent `order preview` on that book is rejected, `kill resume` restores it, `kill flatten` flattens open positions, and `daemon stop` cleanly shuts down the daemon.
     - Offline `order preview` -> `order confirm` (leaving order `SUBMITTED`) -> start daemon -> pump -> order transitions to `FILLED` cleanly.
- **Acceptance:**
  - `cargo fmt -p ap-cli -p ap-oms -- --check` -> exit `0`
  - `cargo clippy -p ap-cli -p ap-oms --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-cli -p ap-oms` -> exit `0`
  - Lead live smoke test: start `algopal daemon run` in isolated scratch dir -> run `algopal --json kill halt`, `kill resume`, `daemon stop` -> all exit `0`, daemon exits cleanly, `audit verify` passes.
- **Commit (by Lead):** `fix(ap-cli,ap-oms): route kill/stop over daemon IPC, honor --book, and rehydrate open orders [REM-T04]`

---

## Wave W2 — Top Fix #3: P0 Risk, OMS & Store Financial Correctness

> **Concurrency Plan:**
> - **Step W2-A (Parallel — 2 subagents):** `REM-T06` (`crates/ap-risk/**`) + `REM-T07` (`crates/ap-store/**`). Zero file overlap!
> - **Step W2-B (Sequential after W2-A):** `REM-T08` (`crates/ap-oms/**`, consuming updated `ap-risk` / `ap-store` APIs).
> - **Step W2-C (Mandatory Gate):** Read-only `reviewer` subagent reviews the entire W2 diff against `algopal-code-review` + `algopal-oms-risk-hardening` + `algopal-safety`. Lead runs `ap-testkit --features parity`.

### `REM-T06` — Per-Book `reduce_only` Isolation, `contract_multiplier` & Short Margin Sizing (`P0-2`, `P1-6`)
- **Wave:** W2-A | **Role:** `subagent:implementer` | **Depends on:** Wave W1 complete
- **Skills:** `agent-kit/skills/algopal-oms-risk-hardening/SKILL.md`, `agent-kit/skills/algopal-quant-domain/SKILL.md`, `agent-kit/skills/algopal-safety/SKILL.md`
- **YOU OWN:** `crates/ap-risk/src/**`, `crates/ap-risk/tests/**`
- **YOU MUST NOT TOUCH:** `crates/ap-oms/**`, `crates/ap-store/**`, `Cargo.toml`, `Cargo.lock`
- **Requirements:**
  1. **Per-Book `reduce_only` Isolation (`eval.rs:247-254`, `P0-2`):**
     - Pass and evaluate `book_position_qty` (the submitting book's own signed open position for `symbol`) instead of account-wide net position when computing whether an order is reducing.
     - Enforce that a `reduce_only` order can ONLY reduce up to `book_position_qty.abs()` in the opposite direction of `book_position_qty`. If `book_position_qty == 0` (even when another book like `MANUAL` holds `+1.0 BTC`), reject with explicit risk violation (`REDUCE_ONLY_NO_POSITION` / `REDUCE_ONLY_EXCEEDS_POSITION`) and NEVER exempt it from shorting, freeze, or budget checks.
  2. **`contract_multiplier` & Short Margin (`eval.rs:266, 498`; `corrected.rs:407-413`, `P1-6`):**
     - Multiply `qty * price * spec.contract_multiplier` consistently in order notional, gross exposure, net exposure, and margin requirement calculations (using exact `rust_decimal` checked arithmetic — never `f64`).
     - Enforce `AVAILABLE_CAPITAL` / initial margin reservation for short-opening orders (and short-increasing portions of flip orders), not only long buys.
  3. **Tests:** Add unit + property tests covering:
     - `MANUAL` holds `+1.0 BTC`, halted/zero-position `BOT` submits `reduce_only` sell -> **REJECTED**.
     - `BOT` holds `+0.5 BTC`, submits `reduce_only` sell for `0.8 BTC` -> **REJECTED** (exceeds book position).
     - `contract_multiplier = 10` (e.g., futures/mini contract) accurately trips `MAX_ORDER_NOTIONAL` and `MAX_GROSS_LEVERAGE`.
     - Short-opening order exceeding available margin trips `AVAILABLE_CAPITAL`.
- **Acceptance:**
  - `cargo fmt -p ap-risk -- --check` -> exit `0`
  - `cargo clippy -p ap-risk --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-risk` -> exit `0`
- **Commit (by Lead):** `fix(ap-risk): scope reduce_only per book, apply contract_multiplier, and enforce short margin [REM-T06]`

### `REM-T07` — Validate Account Risk Policies & Book Budgets in `Projection::validate` (`P0-12`)
- **Wave:** W2-A (parallel with `REM-T06`) | **Role:** `subagent:implementer` | **Depends on:** Wave W1 complete
- **Skills:** `agent-kit/skills/algopal-oms-risk-hardening/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-store/src/projection/**`, `crates/ap-store/tests/**`
- **YOU MUST NOT TOUCH:** `crates/ap-risk/**`, `crates/ap-oms/**`, `Cargo.toml`, `Cargo.lock`
- **Requirements:**
  1. Extend `Projection::validate` (`crates/ap-store/src/projection/mod.rs:305-334`) so in addition to `InstrumentSpec::validate`, it validates:
     - Every account's risk policy invariants (non-negative finite limits, valid leverage/drawdown bounds, valid trading-day timezone string, no NaN/negative caps).
     - Every book's budget allocations (non-negative allocated capital, valid book IDs, budget invariants).
     - Core ledger conservation / non-negative reserved quantities and valid order state references.
  2. Return rich, structured validation errors identifying the offending `account_id`, `book_id`, or `field` (never secrets).
  3. **Tests:** Add negative tests feeding corrupted snapshots / projections with invalid risk policy or invalid book budget into `Projection::validate` and asserting `Err(...)`.
- **Acceptance:**
  - `cargo fmt -p ap-store -- --check` -> exit `0`
  - `cargo clippy -p ap-store --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-store` -> exit `0`
- **Commit (by Lead):** `fix(ap-store): validate account risk policies and book budgets in Projection::validate [REM-T07]`

### `REM-T08` — Fix OMS Limit-Price Risk Sizing, Atomic `preview`, Bracket Take-Profit, Funding Accrual & Restart-Safe Order IDs (`P0-2`, `P0-3`, `P0-10`, `P0-11`, `P1-5`, `Arch §3.1 #5`)
- **Wave:** W2-B | **Role:** `subagent:implementer` | **Depends on:** `REM-T06`, `REM-T07`
- **Skills:** `agent-kit/skills/algopal-oms-risk-hardening/SKILL.md`, `agent-kit/skills/algopal-quant-domain/SKILL.md`, `agent-kit/skills/algopal-safety/SKILL.md`
- **YOU OWN:** `crates/ap-oms/src/**`, `crates/ap-oms/tests/**`
- **YOU MUST NOT TOUCH:** `crates/ap-risk/**`, `crates/ap-store/**`, `crates/ap-cli/**`, `Cargo.toml`, `Cargo.lock`
- **Requirements:**
  1. **Book-Scoped Position in `evaluate_risk` (`service/mod.rs:1630-1632`, `P0-2`):** Pass the submitting book's exact open position to `ap-risk` (wired to `REM-T06`).
  2. **Worst-Case Limit-Price Risk Sizing (`service/mod.rs:1610-1620`, `P0-3`):**
     - For `OrderType::Limit` and `OrderType::StopLimit`, compute `order_price` using `request.limit_price` worst-case vs `quote.price` (for buys: `limit_price.max(quote_price)`; for sells: `limit_price.max(quote_price)` for notional cap / `limit_price` for worst-case fill exposure, failing closed if `limit_price` is missing or `<= 0`).
     - Ensure BOTH `preview()` and `confirm()` enforce this identical worst-case pricing.
  3. **Atomic `preview()` Event Commit (`service/mod.rs:582-626`, `P0-11`):**
     - Commit `[IntentCreated, IntentApprovalRequested]` or `[IntentCreated, IntentRejected]` inside a **single** `store.append_batch(...)` SQLite transaction so a mid-call crash can never orphan an intent or burn its `client_order_id`.
  4. **Allow `OrderType::Limit` Take-Profit Legs (`algo/bracket.rs:85-139`, `P0-10`):**
     - Differentiate stop-loss validation (`StopLoss`/`StopLimit` with trigger price) from take-profit validation (`Limit` with positive `limit_price`, or `StopLimit`), and validate directional sanity relative to entry side/price (long: `SL < entry < TP`; short: `TP < entry < SL`).
  5. **Checkpoint-Based 8h Perpetual Funding/Borrow Accrual (`service/mod.rs:2111-2131`, `P1-5`):**
     - Track per-position `last_funding_checkpoint_ms` aligned to 8h epoch boundaries independently of fill timestamps. Before applying any fill delta, settle all crossed 8h checkpoints against the pre-fill position so micro-fills across 8h boundaries can never evade funding/borrow fees.
  6. **Restart-Safe Monotonic Order IDs (`Arch §3.1 #5`):**
     - Anchor deterministic order/intent sequence counters to the persisted `Projection` max sequence/order count on `OmsService::open` so restarts never collide with previously emitted IDs.
  7. **Tests:** Add targeted regression tests for ALL 6 items above (including confirm-time limit-price jump, crash-atomic preview batch count, valid/invalid bracket TP+SL, micro-fill across 8h funding boundary, and restart ID monotonicity).
- **Acceptance:**
  - `cargo fmt -p ap-oms -- --check` -> exit `0`
  - `cargo clippy -p ap-oms --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-oms -p ap-risk -p ap-store` -> exit `0`
  - `cargo nextest run -p ap-testkit --features parity` -> exit `0`
- **Commit (by Lead):** `fix(ap-oms): price limit risk at worst-case, make preview atomic, fix bracket TP and funding accrual [REM-T08]`

---

## Wave W3 — Top Fix #4: Input Sandboxing & Crash/DoS Elimination

> **Concurrency Plan:** **3-way parallel** across completely disjoint crates (`ap-data`, `ap-strategy`, `ap-tui`). Zero file overlap!

### `REM-T09` — Sandbox DuckDB, Bound Kraken WS JSON Depth & Eliminate Infinite-Timeout REST Clients (`P0-4`, `P0-7`, `P1-9`)
- **Wave:** W3 (parallel with `REM-T10`, `REM-T11`) | **Role:** `subagent:implementer` | **Depends on:** Wave W2 complete
- **Skills:** `agent-kit/skills/algopal-data-dsl-tui-hardening/SKILL.md`, `agent-kit/skills/algopal-safety/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-data/src/history.rs` (ONLY `query_sql` DuckDB connection locking — leave Parquet writer & dedup for `REM-T13`), `crates/ap-data/src/kraken/ws.rs`, `crates/ap-data/src/kraken/rest.rs`, `crates/ap-data/src/hyperliquid/rest.rs`, `crates/ap-data/src/coinbase.rs`, `crates/ap-data/src/fx.rs`, `crates/ap-data/src/yahoo.rs`
- **YOU MUST NOT TOUCH:** `crates/ap-data/src/bar_builder.rs`, `crates/ap-strategy/**`, `crates/ap-tui/**`, `Cargo.toml`
- **Requirements:**
  1. **Sandbox DuckDB (`history.rs:422`, `P0-4`):**
     - Inside `query_sql`, register ONLY the validated history Parquet files/views first (while local access is needed to bind those explicit paths), then immediately execute `SET enable_external_access = false;` (and `SET lock_configuration = true;` if supported by bundled DuckDB v1.2) **before** executing the user/caller SQL query.
     - Verify a malicious query such as `SELECT * FROM read_text('Cargo.toml')` or `SELECT * FROM glob('*')` fails with a DuckDB permission/external-access error!
  2. **Bound Kraken WS JSON Parser Depth (`kraken/ws.rs:1854-1919`, `P0-7`):**
     - Thread `depth: usize` through `parse_value`, `parse_object`, and `parse_array`, enforcing `const MAX_JSON_DEPTH: usize = 64;`. Exceeding it returns `Err(DataError::Protocol { ... })` cleanly instead of overflowing the stack.
  3. **Remove Infinite-Timeout HTTP Fallbacks (`P1-9`):**
     - In `coinbase.rs:417-424`, `fx.rs:623-630`, `kraken/rest.rs:392-399`, `hyperliquid/rest.rs:466-473`, and `yahoo.rs:1275-1282`, replace `.build().unwrap_or_default()` with fallible `Result<Client, DataError>` propagation (and explicit connect + request timeouts) so a TLS/builder failure errors loudly instead of silently producing an infinite-timeout client.
  4. **Tests:** Add unit tests proving: (a) DuckDB `read_text`/`read_csv`/`glob` is rejected by `query_sql` while normal `bars` SQL succeeds; (b) 10,000-level nested `[` or `{` payload returns `Err` in Kraken WS parser without stack overflow; (c) all 5 REST client constructors return `Result` cleanly.
- **Acceptance:**
  - `cargo fmt -p ap-data -- --check` -> exit `0`
  - `cargo clippy -p ap-data --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-data` -> exit `0`
- **Commit (by Lead):** `fix(ap-data): sandbox DuckDB SQL, cap Kraken WS JSON depth, and remove infinite-timeout HTTP fallbacks [REM-T09]`

### `REM-T10` — Bound YAML Anchor/Alias Expansion ("Billion Laughs" DoS) in Strategy DSL (`P0-8`)
- **Wave:** W3 (parallel with `REM-T09`, `REM-T11`) | **Role:** `subagent:implementer` | **Depends on:** Wave W2 complete
- **Skills:** `agent-kit/skills/algopal-data-dsl-tui-hardening/SKILL.md`, `agent-kit/skills/algopal-safety/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-strategy/src/dsl/**`, `crates/ap-strategy/tests/**`
- **YOU MUST NOT TOUCH:** `crates/ap-data/**`, `crates/ap-tui/**`, `Cargo.toml`
- **Requirements:**
  1. In `crates/ap-strategy/src/dsl/v2/yaml.rs:215-254` and `crates/ap-strategy/src/dsl/parse.rs:290`, enforce explicit hard caps on:
     - Maximum nesting depth (`MAX_YAML_DEPTH = 32`)
     - Maximum alias expansions per document (`MAX_ALIAS_EXPANSIONS = 256`)
     - Maximum total expanded nodes (`MAX_YAML_NODES = 10_000`) and input byte cap (e.g., `MAX_YAML_BYTES = 1_048_576`)
  2. Return a clear typed parse error (e.g., `DslError::ResourceLimitExceeded { ... }`) on violation — never panic or OOM.
  3. **Tests:** Add a "Billion Laughs" exponential alias bomb test (10-level nested `*a` -> `[a, a, ...]` = billions of nodes) and confirm it returns `Err` in `< 50 ms` with negligible memory allocation, while all valid DSL v1/v2 strategy fixtures continue parsing identically.
- **Acceptance:**
  - `cargo fmt -p ap-strategy -- --check` -> exit `0`
  - `cargo clippy -p ap-strategy --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-strategy` -> exit `0`
  - `cargo nextest run -p ap-testkit --features parity` -> exit `0`
- **Commit (by Lead):** `fix(ap-strategy): cap YAML alias expansion, depth, and node count against OOM DoS [REM-T10]`

### `REM-T11` — Fix TUI RSI Slice Panic, Numeric/Theme Polish & Atomic Theme Save (`P0-9`, `P2-5`, `Risk §3.2 #1`)
- **Wave:** W3 (parallel with `REM-T09`, `REM-T10`) | **Role:** `subagent:implementer` | **Depends on:** Wave W2 complete
- **Skills:** `agent-kit/skills/algopal-data-dsl-tui-hardening/SKILL.md`, `agent-kit/skills/algopal-tui/SKILL.md`
- **YOU OWN:** `crates/ap-tui/src/widgets/hd_chart.rs`, `crates/ap-tui/src/widgets/chart.rs`, `crates/ap-tui/src/widgets/numfmt.rs`, `crates/ap-tui/src/workspaces/research.rs`, `crates/ap-tui/src/widgets/help.rs`, `crates/ap-tui/src/cmdline.rs` (quoting/escaping parser ONLY — leave async indicator work to `REM-T17`), `crates/ap-tui/src/saved_theme.rs`, `crates/ap-tui/tests/**`
- **YOU MUST NOT TOUCH:** `crates/ap-data/**`, `crates/ap-strategy/**`, `Cargo.toml`
- **Requirements:**
  1. **Clamp RSI Slice (`hd_chart.rs:388`, `chart.rs:565-594`, `P0-9`):** Replace direct `&snapshot.rsi14[start..end]` indexing with clamped slice bounds (`let end = end.min(snapshot.rsi14.len()); let start = start.min(end);` or `.get(start..end).unwrap_or(&[])`) and audit sibling indicator overlay slices in both files for the exact same class of panic.
  2. **P2-5 Minimal TUI Fixes:**
     - `widgets/numfmt.rs:22-27`: fix IEEE-754 double-rounding (round cleanly in one step or via `rust_decimal` / exact formatting).
     - `workspaces/research.rs:903`: render `NaN` profit factor as `"--"` (and `+inf` explicitly as `"INF"`), never `"9.99x"`.
     - `widgets/help.rs:38`: replace hardcoded ANSI colors with `Theme` semantic styles so `NO_COLOR=1` and light themes render legibly.
     - `cmdline.rs:558-585`: fix quoted/escaped argument tokenization edge cases (unclosed quote error, escaped quotes, spaces inside quotes).
  3. **Windows/OneDrive-Safe Theme Rename (`saved_theme.rs:59`, `Risk §3.2 #1`):** Reuse the same atomic-rename-with-retry / fallback pattern already used in `preset.rs`, cleaning up `.tmp` on failure so Windows/OneDrive file locks do not orphan temp files.
  4. **Tests:** Add regression tests for short `rsi14` slice rendering (`TestBackend`, zero panic), `NaN`/`inf` profit factor formatting, `NO_COLOR` help rendering, quoted cmdline parsing, and `numfmt` edge rounding.
- **Acceptance:**
  - `cargo fmt -p ap-tui -- --check` -> exit `0`
  - `cargo clippy -p ap-tui --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-tui` -> exit `0`
- **Commit (by Lead):** `fix(ap-tui): clamp RSI chart slices, fix numfmt/NaN/help/cmdline edge bugs, harden theme rename [REM-T11]`

---

## Wave W4 — Top Fix #5: Config, Log Security & Data Durability

> **Concurrency Plan:** **3-way parallel** across disjoint crates (`ap-config`, `ap-data`, `ap-cli`). Zero file overlap!

### `REM-T12` — Fix `ALGOPAL_HISTORY_DIR`, IANA Timezone Support & Log Redaction / `0o600` (`P1-1`, `P1-10`, `P2-2`)
- **Wave:** W4 (parallel with `REM-T13`, `REM-T14`) | **Role:** `subagent:implementer` | **Depends on:** Wave W3 complete
- **Skills:** `agent-kit/skills/algopal-data-dsl-tui-hardening/SKILL.md`, `agent-kit/skills/algopal-safety/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-config/src/**`, `crates/ap-config/tests/**`
- **YOU MUST NOT TOUCH:** `crates/ap-data/**`, `crates/ap-cli/**`, `Cargo.toml`
- **Requirements:**
  1. **`ALGOPAL_HISTORY_DIR` Handling (`paths.rs`, `config.rs:357-390`, `P1-1`):**
     - Define `ENV_HISTORY_DIR = "ALGOPAL_HISTORY_DIR"` in `paths.rs` alongside `ENV_CONFIG_DIR`/`ENV_DATA_DIR`/`ENV_CACHE_DIR`/`ENV_LOG_DIR`, add `history_dir()` on `AppPaths`, and filter `ALGOPAL_HISTORY_DIR` out of the Figment `Config` env provider (just like the other four path env vars) so setting `ALGOPAL_HISTORY_DIR` never triggers `unknown field 'history_dir'`.
  2. **IANA Timezone Validation (`validate.rs:96-103`, `policy.rs:47, 164`, `P2-2`):**
     - Replace the Phase 1 `timezone == "UTC"` hard lock with real IANA validation via `jiff::tz::TimeZone::get(timezone)` (accepting `"UTC"`, `"America/New_York"`, `"Europe/London"`, etc., while rejecting invalid zones like `"Mars/Olympus"` with a clear error).
     - Wire validated `config.timezone` into `policy.rs` (`trading_day_time_zone`) instead of hardcoding `"UTC"`.
  3. **Log Redaction & File Permissions (`logging.rs:58-90`, `P1-10`):**
     - Broaden secret redaction to mask URL query parameters carrying keys, credentials, or signatures; dotted/hyphenated HTTP auth headers; HTTP authorization scheme values; and JSON credential key-value fields.
     - Set owner-only permissions (`0o600` on Unix via `OpenOptionsExt::mode(0o600)`) when creating log files.
  4. **Tests:** Add unit tests proving: `ALGOPAL_HISTORY_DIR` passes `Config::load` + `validate`; `"America/New_York"` passes and `"Mars/Olympus"` fails; synthetic redaction fixtures are scrubbed in log output; Unix log file mode is `0o600`.
- **Acceptance:**
  - `cargo fmt -p ap-config -- --check` -> exit `0`
  - `cargo clippy -p ap-config --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-config` -> exit `0`
- **Commit (by Lead):** `fix(ap-config): support ALGOPAL_HISTORY_DIR and IANA timezones, harden log redaction and permissions [REM-T12]`

### `REM-T13` — `BarBuilder` Watermark, `query_sql` Deduplication & Durable Compressed Parquet (`P1-7`, `P1-8`)
- **Wave:** W4 (parallel with `REM-T12`, `REM-T14`) | **Role:** `subagent:implementer` | **Depends on:** Wave W3 complete (`REM-T09` touched `history.rs`)
- **Skills:** `agent-kit/skills/algopal-data-dsl-tui-hardening/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-data/src/bar_builder.rs`, `crates/ap-data/src/history.rs` (Parquet writer & dedup query — preserve `REM-T09`'s DuckDB sandbox!), `crates/ap-data/tests/**`
- **YOU MUST NOT TOUCH:** `crates/ap-config/**`, `crates/ap-cli/**`, `crates/ap-data/src/kraken/**`, `Cargo.toml`
- **Requirements:**
  1. **`BarBuilder` Late-Tick Watermark (`bar_builder.rs`, `P1-7`):**
     - Track `last_flushed_open_time: Option<Timestamp>` (high-water mark).
     - Reject or quarantine ticks/trades whose computed bucket `open_time <= last_flushed_open_time` instead of reopening an already-flushed bar bucket (expose a counter/metric or typed status for late drops).
  2. **Deduplicate `query_sql` Bars (`history.rs:427-447`, `P1-7`):**
     - Replace `SELECT DISTINCT ... received_at_ms` (which fails to dedupe bars re-ingested at different `received_at_ms`) with deterministic deduplication by `(symbol, venue, timeframe, open_time_ms)` keeping the row with the latest `received_at_ms` (e.g., `QUALIFY row_number() OVER (PARTITION BY symbol, venue, timeframe, open_time_ms ORDER BY received_at_ms DESC) = 1`).
     - Keep `REM-T09`'s `SET enable_external_access = false` intact!
  3. **Durable Compressed Parquet Writes (`history.rs:826-881`, `P1-8`):**
     - Switch writer properties from `Compression::UNCOMPRESSED` to `Compression::ZSTD(ZstdLevel::default())` (or `Compression::SNAPPY` if ZSTD feature isn't enabled on `parquet` — check `Cargo.toml` first without adding deps!).
     - Call `file.sync_all()?` on the temporary Parquet file before atomic rename (and handle Windows replace-rename safely).
     - Coalesce/merge writes into daily/monthly partition files where the existing layout supports it, or compact small fragments cleanly without breaking existing readers.
  4. **Tests:** Add tests proving: late tick does not emit a duplicate closed bar; re-ingesting same bar with newer `received_at_ms` yields exactly 1 deduplicated row from `query_sql`; written Parquet metadata reports non-uncompressed codec and reads back bit-for-bit identically.
- **Acceptance:**
  - `cargo fmt -p ap-data -- --check` -> exit `0`
  - `cargo clippy -p ap-data --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-data` -> exit `0`
- **Commit (by Lead):** `fix(ap-data): enforce BarBuilder watermark, dedupe SQL bars, and enable compressed synced Parquet writes [REM-T13]`

### `REM-T14` — Fix Fresh-Store `risk show` (`DAY_ROLLED`) & Add End-to-End Daemon Lifecycle Integration Tests (`P2-1`)
- **Wave:** W4 (parallel with `REM-T12`, `REM-T13`) | **Role:** `subagent:implementer` | **Depends on:** Wave W3 complete
- **Skills:** `agent-kit/skills/algopal-oms-risk-hardening/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-cli/src/commands/mark.rs`, `crates/ap-cli/src/commands/risk.rs`, `crates/ap-cli/tests/daemon_lifecycle_e2e.rs` (new integration test)
- **YOU MUST NOT TOUCH:** `crates/ap-config/**`, `crates/ap-data/**`, `Cargo.toml`
- **Requirements:**
  1. **Fix `risk show` on Fresh Store (`P2-1`):**
     - When `algopal risk show` inspects a freshly initialized store (e.g., immediately after `mark set` or initial deposit, before the first order preview triggers `DAY_ROLLED`), either seed an initial `DAY_ROLLED` baseline during store bootstrap / initial deposit, or have `risk show` cleanly compute current-equity baseline (`day_rolled: false`, `daily_pnl: 0`) instead of crashing with exit `1`. Prefer seeding `DAY_ROLLED` consistently at initial store bootstrap if that matches `ap-store` invariants — verify no existing tests break.
  2. **End-to-End Daemon + Kill-Switch + Rehydration Integration Test (`daemon_lifecycle_e2e.rs`):**
     - Spawn real `algopal` CLI subprocesses against an isolated `tempdir` exercising the full lifecycle:
       1. `config validate` with `ALGOPAL_HISTORY_DIR` set and non-UTC timezone
       2. `mark set` -> `risk show` (must exit `0`!)
       3. Offline `order preview` -> `order confirm` (`SUBMITTED`)
       4. Start `daemon run` -> verify offline order rehydrates and fills -> verify `kill halt --book ...` -> verify blocked order -> `kill resume` -> `daemon stop` -> `audit verify` passes!
- **Acceptance:**
  - `cargo fmt -p ap-cli -- --check` -> exit `0`
  - `cargo clippy -p ap-cli --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-cli` -> exit `0`
- **Commit (by Lead):** `fix(ap-cli): handle fresh-store risk show baseline and add daemon lifecycle E2E tests [REM-T14]`

---

## Wave W5 — P2 Quant Parity, Backtest Enhancements & TUI Frame Performance

> **Concurrency Plan:** **3-way parallel** across completely disjoint crates (`ap-indicators`, `ap-backtest`, `ap-tui`). Zero file overlap!

### `REM-T15` — Fix `AdxStream` Warmup Parity, Rolling-Sum Drift & Pearson Clamping (`P2-3`)
- **Wave:** W5 (parallel with `REM-T16`, `REM-T17`) | **Role:** `subagent:implementer` | **Depends on:** Wave W4 complete
- **Skills:** `agent-kit/skills/algopal-data-dsl-tui-hardening/SKILL.md`, `agent-kit/skills/algopal-quant-domain/SKILL.md`, `agent-kit/skills/algopal-parity-testing/SKILL.md`
- **YOU OWN:** `crates/ap-indicators/src/streaming.rs`, `crates/ap-indicators/src/stats.rs`, `crates/ap-indicators/tests/**`
- **YOU MUST NOT TOUCH:** `crates/ap-backtest/**`, `crates/ap-tui/**`, `fixtures/golden/**`, `Cargo.toml`
- **Requirements:**
  1. **ADX Streaming ≡ Batch Warmup Parity (`streaming.rs:809-815` vs `volatility.rs:142`):** Align `AdxStream`'s first `2 * period` bar initialization with batch `adx` so streaming and batch outputs match within `1e-12` on every bar including warmup.
  2. **Eliminate Rolling-Sum Floating-Point Drift (`streaming.rs:102-112`):** Periodically recompute the window sum from the ring buffer (e.g., every `N = 256` updates or using Neumaier/Kahan compensation) so 100k+ bar streams stay within `1e-12` of exact batch sums.
  3. **Clamp Pearson Correlation (`stats.rs:46-51`):** Clamp finite correlation output to `r.clamp(-1.0, 1.0)` so floating-point rounding on collinear series never returns `1.0000000000000002` or `-1.0000000000000002`.
  4. **Tests:** Add `proptest` verifying streaming ≡ batch ADX across all bar indices, 100k-bar drift test, collinear Pearson clamp test, and confirm all 505 golden parity fixtures remain untouched and green.
- **Acceptance:**
  - `cargo fmt -p ap-indicators -- --check` -> exit `0`
  - `cargo clippy -p ap-indicators --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-indicators` -> exit `0`
  - `cargo nextest run -p ap-testkit --features parity` -> exit `0`
- **Commit (by Lead):** `fix(ap-indicators): align AdxStream warmup with batch, bound rolling-sum drift, clamp Pearson r [REM-T15]`

### `REM-T16` — Add Opt-In Margin / Short / Leverage / Funding Simulation to `ap-backtest` (`P2-4`)
- **Wave:** W5 (parallel with `REM-T15`, `REM-T17`) | **Role:** `subagent:implementer` | **Depends on:** Wave W4 complete
- **Skills:** `agent-kit/skills/algopal-quant-domain/SKILL.md`, `agent-kit/skills/algopal-parity-testing/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-backtest/src/**`, `crates/ap-backtest/tests/**`
- **YOU MUST NOT TOUCH:** `crates/ap-indicators/**`, `crates/ap-tui/**`, `fixtures/golden/**`, `Cargo.toml`
- **Requirements:**
  1. Keep default `BacktestConfig` behavior **100% identical** (long-only spot cash) so all 505 golden parity fixtures stay bit-for-bit green.
  2. Add an opt-in `AccountMode::MarginPerp { max_leverage, maintenance_margin_ratio, funding_rate_8h }` config mode to `sim.rs` supporting:
     - Short entries and position flips using exact `rust_decimal` accounting (never `f64` for cash/positions/PnL),
     - Deterministic 8h funding accrual at closed bar timestamps (no lookahead!),
     - Maintenance-margin liquidation simulation at next bar's open / adverse excursion with explicit liquidation trade event in the report.
  3. **Tests:** Add unit tests covering short profit/loss, leverage margin rejection, 8h funding drag, liquidation trigger, and verify zero regression on all existing spot backtest & parity tests.
- **Acceptance:**
  - `cargo fmt -p ap-backtest -- --check` -> exit `0`
  - `cargo clippy -p ap-backtest --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-backtest` -> exit `0`
  - `cargo nextest run -p ap-testkit --features parity` -> exit `0`
- **Commit (by Lead):** `feat(ap-backtest): add opt-in margin/short/funding simulation mode preserving spot parity [REM-T16]`

### `REM-T17` — Offload Heavy `IndicatorSnapshot` Computation Off TUI Reducer Thread (`Risk §3.2 #2`)
- **Wave:** W5 (parallel with `REM-T15`, `REM-T16`) | **Role:** `subagent:implementer` | **Depends on:** Wave W4 complete
- **Skills:** `agent-kit/skills/algopal-data-dsl-tui-hardening/SKILL.md`, `agent-kit/skills/algopal-tui/SKILL.md`
- **YOU OWN:** `crates/ap-tui/src/cmdline.rs` (backtest/candle load effect), `crates/ap-tui/src/effect.rs` / `crates/ap-tui/src/reduce.rs` / `crates/ap-tui/src/action.rs` / `crates/ap-tui/src/state.rs` (only indicator-loading effect & generation token), `crates/ap-tui/tests/**`
- **YOU MUST NOT TOUCH:** `crates/ap-indicators/**`, `crates/ap-backtest/**`, `Cargo.toml`
- **Requirements:**
  1. Move `IndicatorSnapshot` computation triggered by `:backtest` / large candle loads (`cmdline.rs:745`) out of synchronous `reduce` into an async background `Effect` (using `spawn_blocking`) tagged with a monotonic request generation ID so stale results are discarded cleanly.
  2. Display a non-blocking loading indicator/toast while computing, and cap/downsample rendered chart window without holding redundant full-series clones in the render loop.
  3. **Tests:** Add a test verifying `reduce` returns immediately with an async `Effect` on large candle imports and discards out-of-order stale completions.
- **Acceptance:**
  - `cargo fmt -p ap-tui -- --check` -> exit `0`
  - `cargo clippy -p ap-tui --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-tui` -> exit `0`
- **Commit (by Lead):** `perf(ap-tui): compute IndicatorSnapshot asynchronously off reducer thread [REM-T17]`

---

## Wave W6 — P3 Hygiene, Modularization & Final Production Gate

> **Concurrency Plan:**
> - **Step W6-A (Lead):** `REM-T18` (`Cargo.toml` / `Cargo.lock` / `deny.toml`).
> - **Step W6-B (Parallel — 3 subagents):** `REM-T19` (`ap-oms/src/service/`), `REM-T20` (`ap-data/src/{kraken,history}` + `docs/adr/`), `REM-T21` (stub crates + docs). Zero file overlap!
> - **Step W6-C (Lead + Read-only `reviewer`):** `REM-T22` final verification gate & report.

### `REM-T18` — Clean Up `chrono` Advisory & Duplicate Dependencies (`P3-1`)
- **Wave:** W6-A | **Role:** `lead` | **Depends on:** Wave W5 complete
- **Skills:** `agent-kit/skills/algopal-remediation-orchestrator/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `Cargo.toml`, `Cargo.lock`, `deny.toml` (plus any workspace crate directly importing `chrono` if removable)
- **Requirements:**
  1. Run `cargo tree -i chrono`, `cargo tree -i base64`, `cargo tree -i foldhash`.
  2. Remove any direct workspace dependency on `chrono` (replacing with `jiff`). If `chrono` is only pulled transitively by `duckdb`/`arrow`, record a time-bounded, justified `ignore` entry in `deny.toml` with expiry date and `D-063` in `PROGRESS.md` (per `algopal-safety §7`).
  3. Deduplicate `base64` / `foldhash` where workspace updates allow without breaking MSRV or `cargo deny`.
- **Acceptance:**
  - `cargo deny check` -> exit `0`
  - `cargo audit` -> exit `0` (or only documented transitive `chrono` warning)
  - `cargo nextest run --workspace` -> exit `0`
- **Commit:** `chore(deps): resolve chrono advisory tracking and deduplicate Cargo.lock deps [REM-T18]`

### `REM-T19` — Modularize `crates/ap-oms/src/service/mod.rs` God File (`Arch §3.1 #3`)
- **Wave:** W6-B (parallel with `REM-T20`, `REM-T21`) | **Role:** `subagent:implementer` | **Depends on:** `REM-T18`
- **Skills:** `agent-kit/skills/algopal-oms-risk-hardening/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-oms/src/service/**`
- **YOU MUST NOT TOUCH:** any other crate, `Cargo.toml`, `Cargo.lock`
- **Requirements:**
  1. Pure mechanical refactor — zero behavior change! Split `crates/ap-oms/src/service/mod.rs` (>2,100 LOC) into cohesive submodules (e.g., `preview.rs`, `confirm.rs`, `risk_bridge.rs`, `funding.rs`, `rehydrate.rs`, `queries.rs`) keeping all public exports and `service::*` paths backward-compatible.
  2. Keep every file under ~500 LOC.
- **Acceptance:**
  - `cargo fmt -p ap-oms -- --check` -> exit `0`
  - `cargo clippy -p ap-oms --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-oms -p ap-cli` -> exit `0`
- **Commit (by Lead):** `refactor(ap-oms): split service/mod.rs into focused submodules [REM-T19]`

### `REM-T20` — Modularize `kraken/ws.rs` & `history.rs` + Write DuckDB Decoupling ADR (`Arch §3.1 #1, #3`)
- **Wave:** W6-B (parallel with `REM-T19`, `REM-T21`) | **Role:** `subagent:implementer` | **Depends on:** `REM-T18`
- **Skills:** `agent-kit/skills/algopal-data-dsl-tui-hardening/SKILL.md`, `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-data/src/kraken/ws/**` (replacing `ws.rs`), `crates/ap-data/src/history/**` (replacing `history.rs`), `docs/adr/ADR-000X-duckdb-feature-boundary.md` (check existing ADR numbering first)
- **YOU MUST NOT TOUCH:** `crates/ap-oms/**`, `Cargo.toml`, `Cargo.lock`
- **Requirements:**
  1. Pure structural split of `kraken/ws.rs` (>1,900 LOC -> `mod.rs`, `parser.rs`, `messages.rs`, `transport.rs`) and `history.rs` (~900 LOC -> `mod.rs`, `writer.rs`, `query.rs`, `schema.rs`) preserving all public APIs and security fixes (`REM-T09`, `REM-T13`).
  2. Write an ADR analyzing optional `duckdb-sql` feature-gating / trait abstraction so `ap-tui` and `ap-cli` tests can avoid monolithic C++ `libduckdb-sys` linking where SQL is unused.
- **Acceptance:**
  - `cargo fmt -p ap-data -- --check` -> exit `0`
  - `cargo clippy -p ap-data --all-targets -- -D warnings` -> exit `0`
  - `cargo nextest run -p ap-data` -> exit `0`
- **Commit (by Lead):** `refactor(ap-data): modularize kraken ws and history store and add DuckDB boundary ADR [REM-T20]`

### `REM-T21` — Document Stub Crates (`P3-2`)
- **Wave:** W6-B (parallel with `REM-T19`, `REM-T20`) | **Role:** `subagent:docs-writer` | **Depends on:** `REM-T18`
- **Skills:** `agent-kit/skills/algopal-rust-engineering/SKILL.md`
- **YOU OWN:** `crates/ap-ai/src/lib.rs`, `crates/ap-engine/src/lib.rs`, `crates/ap-mcp/src/lib.rs`, `crates/ap-plugin/src/lib.rs` (crate-level `//!` rustdocs ONLY — clearly stating target phase and stub status)
- **YOU MUST NOT TOUCH:** `docs/rust-tui/PROGRESS.md` (Lead updates), `Cargo.toml`, any implemented crate
- **Requirements:**
  1. Add clear crate-level `//!` documentation to the 4 placeholder crates (`ap-ai`, `ap-engine`, `ap-mcp`, `ap-plugin`) stating their planned architecture section (`TARGET_ARCHITECTURE.md`), target phase (Phases 6–8), and explicit current placeholder status.
- **Acceptance:**
  - `cargo doc --no-deps -p ap-ai -p ap-engine -p ap-mcp -p ap-plugin` -> exit `0`, zero warnings
  - `cargo fmt --all --check` -> exit `0`
- **Commit (by Lead):** `docs(stubs): document placeholder status and target phases on ap-ai/engine/mcp/plugin [REM-T21]`

### `REM-T22` — Full Final Verification Gate, Independent Review & Remediation Report
- **Wave:** W6-C | **Role:** `lead` + `subagent:reviewer` | **Depends on:** `REM-T19`, `REM-T20`, `REM-T21`
- **Skills:** `agent-kit/skills/algopal-remediation-orchestrator/SKILL.md`, `agent-kit/skills/algopal-code-review/SKILL.md`, `agent-kit/skills/algopal-safety/SKILL.md`
- **YOU OWN:** `docs/rust-tui/reports/REMEDIATION-P5.md`, `docs/rust-tui/PROGRESS.md`
- **Requirements:**
  1. Dispatch a read-only `reviewer` subagent across `git diff 2aef005..HEAD` checking every P0–P3 item in `AUDIT_REPORT.md` against the actual diff.
  2. Run the full verification suite yourself and paste real outputs into `docs/rust-tui/reports/REMEDIATION-P5.md`:
     - `cargo fmt --all --check`
     - `cargo clippy --workspace --all-targets -- -D warnings`
     - `cargo nextest run --workspace --no-fail-fast`
     - `cargo nextest run -p ap-testkit --features parity`
     - `cargo deny check`
     - `cargo audit`
     - `npm run typecheck && npm run lint && npm test && npm run fixtures:check`
     - `.venv/Scripts/python.exe -m pytest tests -q`
     - Live isolated `algopal.exe` smoke run verifying: daemon start, `kill halt --book`, `kill resume`, `daemon stop`, offline-order rehydration, `ALGOPAL_HISTORY_DIR` + non-UTC TZ `config validate`, fresh-store `risk show`, non-zero stub exit, and `audit verify`.
  3. Update `docs/rust-tui/PROGRESS.md` with completed remediation log and decisions (`D-062`, `D-063`, etc.).
- **Commit:** `docs(report): complete Phase 5 audit remediation gate and verification report [REM-T22]`
