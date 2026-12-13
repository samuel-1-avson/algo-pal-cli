# Algo Pal: independent full-project audit (Stage 1)

| | |
| --- | --- |
| Date | 2026-12-13 |
| Commit | `14fe34b3352050b69aa046c85e07ce2cd1dae870`, branch `phase-5/engine-oms-risk`, 7 commits ahead of origin, clean tree |
| Auditor | Claude (Opus 5.5) |
| Mode | Read-only. Builds and tests ran in separate clones. This file is the only change in the repository |
| Overall | **5.0 / 10** (12-area mean 5.8, capped at 5 because Critical findings are open) |

---

## 1. Executive summary

**Algo Pal has an excellent core and an unfinished, currently unsafe control layer around it.**

The parts that are hard to get right are right. Money is exact. The ledger is append-only and hash-chained. The quant library matches the TypeScript reference on every golden fixture. I recomputed a real 1,002-event ledger with my own code and got the same cash and equity to the last digit. Live trading is not merely disabled: there is no code that could perform it.

The problems are in the wiring between those parts, and they hit the controls an operator relies on:

1. **The kill switch can fail permanently.** One ordinary CLI order makes `kill flatten` return an error, leave the position open, and keep failing after a restart (AP-001).
2. **In live-feed mode, one manual order can lock the account.** Risk reporting, new orders, reduce-only exits and `kill flatten` all fail until someone types a price in by hand (AP-002).
3. **Risk limits do not count orders that are still working.** Ten default-policy orders reached 2.4x leverage against a 1.0x cap. Three "reduce-only" sells turned a long into a short with shorting disabled (AP-003).

These three are Critical and cap the rating at 5. No real money is at risk, because this is a paper-only system. But the purpose of Phase 5 is to prove that the safety machinery works, and today it does not.

**All 2,105 Rust tests pass, and none of them catches any of this.** The tests hand-feed the venue with trade prints that the shipped daemon never sends, so they pass over the gap.

| | |
| --- | --- |
| Maturity | Phases 0–4 delivered with recorded deferrals. Phase 5 partly delivered. Phases 6–9 are placeholders |
| Biggest strengths | Exact accounting, parity discipline, structural live-trading lock, honest CLI errors, clean security baseline |
| Biggest risks | Kill switch, working-order risk, lost fills, unopenable ledger, silent failures with no logs |
| Continue development? | **Yes**, but fix AP-001 to AP-012 before starting Phase 6 or restarting the 7-day run |

---

## 2. Scorecard

| Audit area | Score / 10 | Confidence | One-line reason |
| --- | ---: | --- | --- |
| A. Money, orders, accounting | 6 | High | Arithmetic is exact and independently reproduced; fills can be lost, back-dated, or split from their fee |
| B. Trading safety and risk | 4 | High | Live trading is structurally impossible, but the kill switch and exposure caps fail in reproducible cases |
| C. Security | 7 | Medium | No `unsafe`, no secrets found at HEAD, authenticated IPC, sandboxed SQL, clean advisories; one shared IPC identity |
| D. Reliability and recovery | 5 | High | Hard kill lost no event; append failures, a second writer and a stopped bot each cause silent damage |
| E. Market data and backtesting | 6 | Medium | No lookahead, exact parity; ticker-built bars contaminate history and equity Sharpe is overstated |
| F. TypeScript parity | 6 | High | Quant core is exact (505 fixtures); bot and working-order behaviour is missing or different |
| G. Architecture and code quality | 7 | High | Strong boundaries and lints; several finished components are not connected to anything |
| H. Testing quality | 6 | High | Large, well-written suite, but all 13 targeted tests I wrote failed |
| I. Performance | 6 | Low | No problem seen in short runs; per-append cost grows with history; little was measured |
| J. CLI and TUI usability | 5 | Medium | Excellent CLI errors; the TUI shows risk limits and kill-switch state that are not real |
| K. Docs, build, CI, release | 5 | High | Deep docs, but several claims are stale, the README omits the product, and CI has no recorded run |
| L. Roadmap readiness | 6 | Medium | Proposal and approval model exists in the ledger; IPC has no notion of who is calling |
| **Mean** | **5.8** | | |
| **Overall after Critical cap** | **5.0** | | |

I fixed these scores before opening any earlier audit. One exception to independence: the header of `PROGRESS.md`, which I had to read first, displays "7.6/10" from an earlier report.

---

## 3. Scope and verification results

### Environment

Windows 11 Pro (26320), Rust 1.98.1, Node 24.20.0, Python 3.14.7, MSVC 14.51, 16 logical CPUs. The tree was clean with no stashes before and after the audit.

The sandboxed shells could not start in this session (their temp folder was unreadable), so commands ran in the app's Terminal panel. All work happened in `C:\Users\samue\.algopal-audit-20261213`, outside the repository and OneDrive. The scripts, logs and test sources are still there (about 0.6 MB); 28 GB of build output was deleted.

### Commands

| Command | Purpose | Result |
| --- | --- | --- |
| `cargo fmt --all --check` | Formatting | Exit 0 |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Lint | Exit 0 |
| `cargo nextest run --workspace --locked --no-fail-fast` | All tests | Exit 0: **2,105 passed, 10 skipped** (live-network or manual) |
| `cargo nextest run -p ap-testkit --features parity` | Fixture contract | Exit 0 |
| `cargo test --workspace --doc --locked` | Doc tests | Exit 0 |
| `cargo deny check` | Licences, bans, advisories | Exit 0 |
| `cargo audit` | Advisories | Exit 0, one allowed warning (`chrono` unmaintained, transitive) |
| `fixtures:check`, `npm test` equivalent, `tsc`, `eslint` | TypeScript reference | Exit 0: 505 fixtures reproduced, 94 tests passed |
| 13 proof-of-concept tests (mine) | Each asserts the safe or realistic behaviour | **0 passed, 13 failed** (see section 4) |
| Independent ledger recomputation (mine) | Accounting | Matches exactly |

### Components inspected

- **Read in detail:** `ap-store` (log, schema, audit, projection), `ap-oms` (service, paper venue), `ap-risk` (evaluators), `ap-engine`, the daemon, ledger, order, kill, feed and history commands, IPC, the backtest simulator and metrics.
- **Read in part:** `ap-core`, `ap-config`, `ap-data`, `ap-strategy`, `ap-tui`, and the reference's `lib/engine/store.ts` and `engine/route.ts`.
- **Documents:** `AGENTS.md`, `PROGRESS.md` (board, decisions, blockers, backlog), the roadmap, the architecture outline, `SOAK-P2.md`, workflows, release scripts.

### Workflows exercised with the real binary

- **CLI:** help, version, invalid input, missing ledger, config validation, live and testnet refusal (flag, environment, file), marks, preview, confirm, kill switch, bots, audit, SQL sandbox, public quote and tape.
- **Daemon:** start, routed orders, forced termination, restart, `--live` with the public Hyperliquid stream, clean stop.
- **TUI:** launched offline in a real terminal with the `ops` preset, inspected, closed with Ctrl-C (exit 0, terminal restored).

No order left the machine. All orders were local paper orders in throw-away ledgers.

---

## 4. Findings

Line numbers refer to commit `14fe34b`. "PoC" names one of my tests. To rerun one, copy `poc\generated\ap-oms_audit_poc.rs` and `ap-engine_audit_poc.rs` from the audit folder into the matching `tests/` directories of a clone, add `rusqlite.workspace = true` to `ap-oms` dev-dependencies, and run `cargo nextest run -p ap-oms -p ap-engine --test audit_poc`.

### Critical

### AP-001: One unknown order makes FLATTEN fail permanently

- **Severity:** Critical
- **Status:** Verified (real binary, plus PoC 04 and 07)
- **Area:** B, D
- **Location:** `crates/ap-oms/src/service/control.rs:52-61, 92-98`; `crates/ap-oms/src/service/execution.rs:47`; trigger at `crates/ap-oms/src/paper/mod.rs:389-410, 696-699`
- **Affected component:** `kill flatten`, the `DISCONNECT` level, order cancel
- **Evidence:** `flatten` cancels every order the ledger calls open before closing positions, and returns on the first error. If the in-memory venue does not know one of those orders, the cancel fails with "unknown or finished order" and no position is closed. The same order can never be cancelled, so every retry fails.
- **Reproduction:** Start a daemon, then: `mark set BTC 60000.5`; buy 0.05 BTC; buy 0.012345678901234567 BTC (accepted); `kill flatten`. Result: `error: venue: unknown or finished order …`, exit 1, twice, and again after a clean restart. The 0.05 BTC position stayed open while the kill switch displayed `flatten`.
- **Impact:** The emergency control does not work. Any route to an orphaned order triggers it: over-precise quantities (AP-015), a failed append (AP-006), or a GTD or trailing order after a restart. An open order also blocks an account reset, so there is no recovery path.
- **Recommended fix:** Treat "venue does not know this order" as a completed cancel and record `ORDER_CANCELED`. Make `flatten` and `DISCONNECT` best-effort across all orders and books, collecting errors and reporting them at the end. At startup, resolve every order that cannot be re-registered instead of leaving it open.
- **Effort:** M
- **Dependencies:** Decide whether an orphan is recorded as cancelled or rejected
- **Proof of fix:** PoC 04 and 07 pass; a test with several orphans across books still closes every position

### AP-002: A fill on an unmarked symbol locks the account in live mode

- **Severity:** Critical
- **Status:** Verified (real binary with the public feed)
- **Area:** A, B
- **Location:** `crates/ap-cli/src/commands/daemon.rs:395-400, 430-444`; `crates/ap-oms/src/service/control.rs:106`; `crates/ap-store/src/projection/valuation.rs:248-254`
- **Affected component:** `daemon run --live`, manual orders, valuation, all risk checks
- **Evidence:** The feed updates in-memory quotes only. The ledger receives a mark only when a bar closes for a series that has a bot. An order is priced from the in-memory quote and fills, and the position then has no ledger mark, so valuation refuses every later operation.
- **Reproduction:** `daemon run --live --symbols BTC/USD` with no bots, then buy 0.01 BTC. `risk show`, `kill flatten` and a reduce-only sell all fail with "BTC/USD has an open position but no mark". Still failing 75 seconds later with the feed live. `daemon status` reported no error.
- **Impact:** No risk reporting, no exit and no kill switch until an operator runs `mark set`. By inspection, the next day roll would also fail, which stops the venue pump. Decision D-086 fixed this for bots only. The same design means a bot on daily bars refreshes the marks behind the loss and drawdown breakers once a day.
- **Recommended fix:** Write a mark in the same transaction as any fill that opens an unmarked position. Mark every symbol with an open position on a fixed cadence, whatever bots exist. Let `flatten` fall back to the latest quote.
- **Effort:** M
- **Dependencies:** Choose the mark cadence (event volume against freshness)
- **Proof of fix:** An end-to-end daemon test: live-style feed, no bots, manual buy, then `risk show` and `kill flatten` succeed

### AP-003: Risk checks ignore working and in-flight orders

- **Severity:** Critical
- **Status:** Verified at the OMS API (PoC 01, 03, 03b); daemon reachability partly by inspection
- **Area:** B
- **Location:** `crates/ap-oms/src/service/risk_bridge.rs:61-137, 201-218`; `crates/ap-oms/src/venue.rs:303-327` (`SubmitRequest` has no `reduce_only`); `crates/ap-risk/src/eval.rs:317-373`
- **Affected component:** Exposure, concentration, capital, shorting and reduce-only rules
- **Evidence:** The evaluator sees filled positions only. Each order is judged as if no other order existed, and the reduce-only flag is dropped before the order reaches the venue.
  - Default policy, ten limit buys of $23,600: all approved. After they filled, exposure was **2.42x** equity against a 1.0x cap and a 35% concentration cap.
  - Ten market buys confirmed before one venue pump: **2.40x**.
  - Long 0.1 BTC, three reduce-only sells of 0.1, `allow_shorting = false`: position became **-0.2 BTC**.
- **Reproduction:** PoC 01, 03, 03b
- **Impact:** Every exposure limit can be exceeded with ordinary orders. In the daemon this needs several orders between two 250 ms pumps, or resting limits that fill together. `route_bars` evaluates every bot on a bar before the next pump, so a fleet on one symbol reaches it naturally. The TypeScript reference has the same gap in its exposure checks.
- **Recommended fix:** Reserve working orders in the portfolio that risk evaluates, at worst case. Carry `reduce_only` to the venue and clamp each fill to the book's current position. Count earlier reduce-only orders when admitting a new one.
- **Effort:** L
- **Dependencies:** None, but design it together with AP-005
- **Proof of fix:** PoC 01, 03, 03b, plus a property test: no accepted order set can breach a cap when everything fills

### High

### AP-004: The daemon never sends trades to the paper venue

- **Severity:** High
- **Status:** Verified (real binary; no production caller found by search)
- **Area:** A, F
- **Location:** `crates/ap-cli/src/commands/daemon.rs:395-413`; `crates/ap-cli/src/commands/feed.rs:116-124`; `crates/ap-oms/src/service/execution.rs:69`
- **Affected component:** Resting limits, stops, trailing stops
- **Evidence:** The venue fills resting limits and triggers stops only from `on_trade`. Only tests call it. The feed also discards trade quantity.
- **Reproduction:** Limit buy at 59,000, then marks at 59,500, 59,000, 58,500 and 58,000. The ledger shows `ORDER_ACCEPTED` and no fill.
- **Impact:** A resting limit order never fills in normal operation, and a stop would never fire. The CLI refuses stop orders today, so limits are what users meet. The TypeScript reference does fill both.
- **Recommended fix:** Route each trade, with price and quantity, to `on_trade`. Define how a manual `mark set` should behave.
- **Effort:** M
- **Dependencies:** AP-002, AP-003 and AP-005 first, because this makes resting orders live
- **Proof of fix:** A daemon end-to-end test in which a feed trade through the limit produces `ORDER_FILLED`

### AP-005: HALT_NEW leaves risk-increasing orders working

- **Severity:** High
- **Status:** Verified (real binary, PoC 02)
- **Area:** B
- **Location:** `crates/ap-oms/src/service/control.rs:50-64`
- **Affected component:** `kill halt`
- **Evidence:** Only `FLATTEN` and `DISCONNECT` cancel orders. With a resting buy, `kill halt`, then a daemon restart, the buy filled while the switch read `halt`.
- **Reproduction:** Section K of `logs/cli2.txt`, or PoC 02
- **Impact:** "Halt new orders" does not stop new exposure. Decision D-035 does not say what happens to resting orders.
- **Recommended fix:** On `HALT_NEW`, cancel every working order that would increase risk and keep the reducing ones
- **Effort:** S
- **Dependencies:** Confirm the intended meaning of `HALT_NEW`
- **Proof of fix:** PoC 02

### AP-006: A failed write in the pump loses fills permanently

- **Severity:** High
- **Status:** Verified (PoC 05)
- **Area:** A, D
- **Location:** `crates/ap-oms/src/service/execution.rs:104-113`
- **Affected component:** Venue event persistence
- **Evidence:** `pump` empties the venue's event buffer, then appends events one by one and stops at the first error. The remaining events are discarded. I held the SQLite write lock past its 5-second timeout: the venue had filled the order, while the ledger stayed at `Submitted` with no position, for good.
- **Reproduction:** PoC 05
- **Impact:** The ledger disagrees with the venue after any transient database error, and the orphaned order then triggers AP-001.
- **Recommended fix:** Peek, persist in one transaction, then acknowledge. Keep unpersisted events queued for the next pump.
- **Effort:** M
- **Dependencies:** None; combine with AP-018
- **Proof of fix:** PoC 05, plus a randomised append-failure test

### AP-007: Two writers can make the ledger impossible to open

- **Severity:** High
- **Status:** Verified at the service API (PoC 08); not reproduced in 5 rounds of 4 concurrent CLI processes
- **Area:** A, D
- **Location:** `crates/ap-oms/src/service/commit.rs:47-61, 84-92`; probe at `crates/ap-cli/src/commands/ledger.rs:258-282`
- **Affected component:** Direct CLI writes without a daemon
- **Evidence:** `commit` validates against its own copy of the state, the store assigns the next `seq`, and nobody checks that they agree. Two services confirmed one intent. Both reported success, the hash chain verified as intact, and every later open failed with "INTENT_CONFIRMED is not allowed".
- **Reproduction:** PoC 08
- **Impact:** Total loss of access to the account, with `audit verify` still reporting success. The window is narrow in practice. Decision D-061 (5) notes the race but not this outcome.
- **Recommended fix:** Pass the expected head to the store and refuse the append when it has moved. Hold an exclusive lock for the life of a writer.
- **Effort:** S
- **Dependencies:** None
- **Proof of fix:** PoC 08: the second writer gets a typed conflict and the store reopens

### AP-008: Stopping one bot silences every bot on the same series

- **Severity:** High
- **Status:** Verified (real binary, PoC 20)
- **Area:** D
- **Location:** `crates/ap-engine/src/engine.rs:235-238, 255-259`; `crates/ap-engine/src/bars.rs:124-131`
- **Affected component:** Bot engine
- **Evidence:** Stopping a bot stops the bar builder for its symbol and timeframe without checking for other users. With two running bots, stopping one left `engine status` listing no series while the other still read `running`.
- **Reproduction:** Section F of `logs/cli.txt`, or PoC 20
- **Impact:** The surviving bot never evaluates again, including exits for open positions, and nothing reports it. It recovers only on a daemon restart. The soak fleet had two BTC and two ETH bots.
- **Recommended fix:** Unwatch only when no other non-terminal bot uses the series
- **Effort:** S
- **Dependencies:** None
- **Proof of fix:** PoC 20

### AP-009: Restart fills orders in the past at a later price

- **Severity:** High
- **Status:** Verified (real binary)
- **Area:** A, D
- **Location:** `crates/ap-oms/src/service/rehydrate.rs:118-134`
- **Affected component:** Order recovery after a restart
- **Evidence:** Orders are resubmitted with their original creation time, so they match at once against today's book and the fill is stamped in the past. In the test ledger, seq 20 is a fill stamped 15:48:37.101 at 58,000. That price was first recorded at 15:48:40.475, and seq 19 is stamped 15:48:44.
- **Reproduction:** Section G of `logs/cli.txt`
- **Impact:** The audit trail contains a fill at a price that did not exist at its timestamp. Profit by day and any paper-versus-backtest comparison become unreliable.
- **Recommended fix:** Re-register at the current time, keep the original time as metadata, and restore resting orders as resting. Consider rejecting fills that precede the last event.
- **Effort:** M
- **Dependencies:** AP-004
- **Proof of fix:** After a restart, no new entry is stamped before the previous one

### AP-010: Ticker-built bars are stored as venue history and never replaced

- **Severity:** High
- **Status:** Verified by code inspection
- **Area:** E
- **Location:** `crates/ap-tui/src/tape_bars.rs:1-31`; `crates/ap-tui/src/live.rs:327-335`; `crates/ap-cli/src/main.rs:191-195`; `crates/ap-cli/src/commands/live_history.rs:151-165, 395-422`; `crates/ap-data/src/history/schema.rs:26-27`
- **Affected component:** Local market history, 1-minute backtests
- **Evidence:** A plain `algopal` launch folds ticker quotes into 1-minute bars with zero volume and saves them under the real venue name. The stored columns have no field that marks them. Later downloads resume after the newest stored bar, so those minutes are never fetched again, and a hole before them is never filled.
- **Reproduction:** Launch the TUI for over an hour, then compare stored volumes for that hour with `algopal candles`. I did not run this one.
- **Impact:** Backtests mix sampled prices and zero volume with real bars, with no way to tell them apart. Volume-based strategies are affected most.
- **Recommended fix:** Add a source column or a separate partition, exclude locally built bars from backtests by default, and let real venue bars replace them
- **Effort:** M
- **Dependencies:** A decision on bars already stored
- **Proof of fix:** A test in which a venue bar replaces a locally built bar, and a gap before it is backfilled

### AP-011: The daemon keeps no log, and its errors disappear

- **Severity:** High
- **Status:** Verified
- **Area:** D, K
- **Location:** `crates/ap-config/src/logging.rs:221` (no caller outside its tests); `crates/ap-cli/src/commands/daemon.rs:90, 366`
- **Affected component:** Daemon observability
- **Evidence:** The logging module is never started, so adapter warnings go nowhere. The last pump error is overwritten every 250 ms. `daemon logs` is a stub. Both soak log files end at startup: stderr is empty, and the final ledger event is at 15:19:00 UTC on 2026-12-11, 2 h 53 min into a planned 7 days.
- **Reproduction:** Run the daemon with `ALGOPAL_LOG_DIR` set; the directory stays empty
- **Impact:** Nobody can tell why the soak stopped. A fault like AP-006 would leave no trace.
- **Recommended fix:** Initialise logging at startup, log every pump, halt and venue error, keep error counts and the last error time in `daemon status`, and implement `daemon start` and `daemon logs`
- **Effort:** M
- **Dependencies:** None; do this early because it helps with everything else
- **Proof of fix:** An induced append failure appears in the log file and stays visible in `daemon status`

### AP-012: The TUI shows risk limits and kill-switch state that are not real

- **Severity:** High
- **Status:** Verified (screen and code)
- **Area:** J, B
- **Location:** `crates/ap-tui/src/workspaces/governance.rs:55-104, 228`; `crates/ap-tui/src/reduce.rs:852-860`
- **Affected component:** Governance workspace, the `[KILL]` control
- **Evidence:** The TUI never connects to the daemon. Governance displays built-in defaults ($25,000 order cap, 5% daily loss, 12% drawdown) while the CLI and daemon enforce $5,000, 2% and 10%. It shows "Kill Switch OFF" whatever the ledger says. `[KILL]` only displays a message saying it is awaiting the daemon.
- **Reproduction:** `algopal tui --offline --preset ops`, compared with `algopal risk show`
- **Impact:** An operator can believe limits are looser than they are, believe trading is not halted, or press `[KILL]` in an emergency and stop nothing.
- **Recommended fix:** First, replace the values with "unknown, not connected" and hide or disable `[KILL]`. Then connect the pane to the daemon.
- **Effort:** S for the honest display, L for the connection
- **Dependencies:** A read API for account state (AP-019)
- **Proof of fix:** A snapshot test without a daemon shows no limits; an end-to-end test shows daemon values and a working kill

### Medium

### AP-013: Bots cannot exit while trading is halted

- **Severity:** Medium
- **Status:** Verified (PoC 09)
- **Area:** B
- **Location:** `crates/ap-engine/src/execution.rs:141-154`; `crates/ap-oms/src/service/preview.rs:290-304`
- **Affected component:** Bots under `HALT_NEW`
- **Evidence:** Bots always send `reduce_only = false`, and the halt gate looks at that flag rather than at whether the order reduces risk
- **Reproduction:** PoC 09
- **Impact:** Halting traps bot positions. D-035 says reducing orders should pass.
- **Recommended fix:** Set the flag when a bot's order closes its own position, or let the gate use the evaluator's definition of reducing
- **Effort:** S
- **Dependencies:** AP-003
- **Proof of fix:** PoC 09

### AP-014: Bots trade differently from both the reference and the backtester

- **Severity:** Medium
- **Status:** Verified (code and soak ledger)
- **Area:** E, F
- **Location:** `crates/ap-engine/src/execution.rs:135-154`; `crates/ap-engine/src/bars.rs:73-87`; reference `app/api/v1/engine/route.ts:443-491`
- **Affected component:** Bot runner
- **Evidence:** The reference buys only when flat, sizes by risk, attaches a stop and target, and sells its whole position. Rust bots buy a fixed size on every buy signal, have no stop, and send sells when flat. In the soak, 146 of 183 bot intents were rejected, all for trying to open a short. Bot bars always have zero volume, so volume filters pass or fail artificially.
- **Reproduction:** Count `INTENT_REJECTED` reasons in the soak ledger
- **Impact:** Bot results cannot match the backtest that justified the bot, so the Phase 5 divergence exit test cannot pass as defined. Fixed size and missing stops are documented (D-078); the rest is not.
- **Recommended fix:** Trade on position state, add stops and sizing, and carry trade volume into bars
- **Effort:** L
- **Dependencies:** AP-003, AP-004
- **Proof of fix:** Replay one recorded week through both paths within a stated tolerance

### AP-015: Lot size and tick size are never enforced

- **Severity:** Medium
- **Status:** Verified (search, PoC 07)
- **Area:** A
- **Location:** `crates/ap-oms/src/service/validation.rs:20-157`
- **Affected component:** Order validation
- **Evidence:** The registry sets BTC's lot size to 0.0001, yet an order for 0.012345678901234567 was accepted. The venue then failed with "fill notional left the exact arithmetic range" and dropped the order.
- **Reproduction:** Section J of `logs/cli2.txt`
- **Impact:** Unrealistic orders, and the simplest trigger for AP-001
- **Recommended fix:** Reject quantities and prices that are not multiples of lot and tick size at preview
- **Effort:** S
- **Dependencies:** Confirm registry lot sizes suit paper trading
- **Proof of fix:** PoC 07, plus boundary tests per instrument

### AP-016: Paper fills are more generous than the documentation says

- **Severity:** Medium
- **Status:** Verified (code, PoC 11)
- **Area:** E
- **Location:** `crates/ap-cli/src/commands/ledger.rs:476-549`; `crates/ap-oms/src/paper/mod.rs:471-576`
- **Affected component:** Paper venue in the daemon
- **Evidence:** The daemon builds a one-tick book with 1,000,000 units on each side from the last price and discards the venue's real bid and ask. Filled depth is not consumed: five orders each took the same 0.1 BTC.
- **Reproduction:** PoC 11
- **Impact:** Slippage is close to zero, the spread check always passes, and results look better than they should. D-041 describes L2-aware matching.
- **Recommended fix:** Feed the real book (or at least real bid and ask), consume depth, and apply a stated slippage model when depth is unknown
- **Effort:** M
- **Dependencies:** AP-004
- **Proof of fix:** PoC 11, and a recorded-book test of fill prices

### AP-017: Buy stops are risk-checked at today's price, not the trigger

- **Severity:** Medium (the CLI cannot place stops yet)
- **Status:** Verified (PoC 06)
- **Area:** B
- **Location:** `crates/ap-oms/src/service/risk_bridge.rs:385-419`
- **Affected component:** Stop orders
- **Evidence:** A buy stop worth $48,000 at its trigger passed a $25,000 cap
- **Reproduction:** PoC 06
- **Impact:** A cap bypass as soon as stop orders are exposed
- **Recommended fix:** Risk a buy stop at the higher of trigger and quote
- **Effort:** S
- **Dependencies:** Before any stop order reaches the CLI or bots
- **Proof of fix:** PoC 06

### AP-018: A fill and its fee are saved separately

- **Severity:** Medium
- **Status:** Verified by code inspection
- **Area:** A
- **Location:** `crates/ap-oms/src/service/execution.rs:237-264`
- **Affected component:** Fill accounting
- **Evidence:** `ORDER_FILLED` and `FEE_CHARGED` are two transactions, and I found no startup step that adds a missing fee. The batch function that would fix this already exists.
- **Reproduction:** Stop the process between the two appends (not attempted)
- **Impact:** A crash at that moment overstates cash permanently. All 37 soak fills did have fees.
- **Recommended fix:** Save both with `commit_batch`
- **Effort:** S
- **Dependencies:** Combine with AP-006
- **Proof of fix:** A crash test at that point leaves both events or neither

### AP-019: Finished features have no way to be used

- **Severity:** Medium
- **Status:** Verified (search and CLI help)
- **Area:** G, J
- **Location:** `crates/ap-cli/src/cli.rs:548-553, 715-720`; `crates/ap-cli/src/commands/daemon.rs:909-928`; `crates/ap-engine/src/scheduler.rs`; `crates/ap-cli/src/commands/ledger.rs:110`
- **Affected component:** Operator controls
- **Evidence:** No command cancels an order, lists positions, orders or fills, deposits cash, resets the account, sets a budget, changes the risk policy or approves a proposal. The scheduler has no caller. Snapshots are switched off (the soak ledger has none). Bracket and TWAP planners and funding rates are not connected.
- **Reproduction:** `algopal order --help`, `algopal risk set …` (exit 69)
- **Impact:** The only way to remove a resting order is `kill flatten`. Bot budgets, shown in the docs as a safety layer, cannot be set. Restarts replay the whole log.
- **Recommended fix:** Add read commands and `order cancel` first, then budgets and policy, then wire the scheduler and snapshots
- **Effort:** L in total, S to M each
- **Dependencies:** AP-001 for cancel
- **Proof of fix:** An end-to-end test per command

### AP-020: Backtests annualise every market as if it never closes

- **Severity:** Medium
- **Status:** Verified
- **Area:** E
- **Location:** `crates/ap-backtest/src/metrics.rs:261-270`; `docs/rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md` section 6.3
- **Affected component:** Sharpe and Sortino, strategy parameters
- **Evidence:** Hourly bars always use 8,760 periods a year. US equities have about 1,640 regular-session hours, so their Sharpe is overstated by about 2.3 times. Strategy parameters are validated but not applied (D-019). The roadmap says the default mode corrects both, but no corrected mode exists. `PHASE-3.md` does record the deferral.
- **Reproduction:** Run a backtest on an hourly SPY series and read the annualisation line
- **Impact:** Misleading results for anything but crypto
- **Recommended fix:** Use the session calendars already in `ap-data`, keep the old behaviour as `compat`, and correct the roadmap until then
- **Effort:** M
- **Dependencies:** None
- **Proof of fix:** Corrected-mode tests beside the unchanged golden tests

### AP-021: The kill-switch reason is reported as recorded but is not

- **Severity:** Medium
- **Status:** Verified (real binary)
- **Area:** A, J
- **Location:** `crates/ap-oms/src/service/control.rs:42`; `crates/ap-cli/src/commands/kill.rs:242-245`
- **Affected component:** Audit trail
- **Evidence:** `kill halt --reason audit-reason-xyz` printed "reason: audit-reason-xyz; recorded as seq 18". The stored reason is "set by USER".
- **Reproduction:** Section E of `logs/cli.txt`
- **Impact:** The audit log loses the explanation for its most important event
- **Recommended fix:** Pass the reason through to the event
- **Effort:** S
- **Dependencies:** None
- **Proof of fix:** `kill status` returns the given text

### AP-022: Every ledger write copies the whole account state

- **Severity:** Medium
- **Status:** Verified (code); measurement is indicative only
- **Area:** I
- **Location:** `crates/ap-oms/src/service/commit.rs:53, 75, 102`; `crates/ap-store/src/projection/state.rs`
- **Affected component:** Long-running daemon
- **Evidence:** Each append clones the full projection, which keeps every intent, order and fill of the epoch. In a debug build, one mark append rose from 1.2 ms at 250 orders to 3.8 ms at 1,500, with noise.
- **Reproduction:** PoC 10
- **Impact:** Cost and memory grow without limit in exactly the always-on use the project is built for
- **Recommended fix:** Use the existing plan step for validation instead of a clone, and archive finished records
- **Effort:** M
- **Dependencies:** Measure a release build first
- **Proof of fix:** A benchmark that stays flat from 1,000 to 100,000 events

### AP-023: Every daemon client is treated as the operator

- **Severity:** Medium now, blocking for Phases 6 and 7
- **Status:** Verified by code inspection
- **Area:** C, L
- **Location:** `crates/ap-api/src/ipc.rs:414-421, 818-841`; `crates/ap-cli/src/commands/ledger.rs:580`
- **Affected component:** IPC
- **Evidence:** There is one shared token and no caller identity, and commands run as the operator. Input lines have no size limit and connections no timeout, both before authentication. Transport protection is otherwise good: owner-only socket on Unix, remote clients refused on Windows, constant-time comparison, deletion on exit.
- **Reproduction:** Inspection
- **Impact:** An agent or MCP client holding the token could approve its own proposals, so the approval model in the ledger would not protect anything. Today the exposure is limited to the same user account.
- **Recommended fix:** Issue tokens per client, map each to an actor and a permission tier in the daemon, and add limits on size, time and connections
- **Effort:** L
- **Dependencies:** Must come before AI or MCP work
- **Proof of fix:** A test matrix of client type against every method

### AP-024: Other platforms and CI are unproven

- **Severity:** Medium
- **Status:** Verified for Windows; other platforms not checked
- **Area:** K
- **Location:** `.github/workflows/rust-ci.yml`; `docs/rust-tui/PROGRESS.md` (H-08)
- **Affected component:** Portability, release process
- **Evidence:** The project's own log says GitHub Actions has never run. Releases are built on one machine, unsigned, for Windows only. Workflow actions use moving tags.
- **Reproduction:** See blocker H-08. I could not query GitHub from the audit session.
- **Impact:** The Unix IPC code has never been compiled here, and the pre-push gate is optional
- **Recommended fix:** Run the suite in WSL now, restore CI when possible, pin actions by commit
- **Effort:** M
- **Dependencies:** GitHub billing, which is your decision
- **Proof of fix:** A green run on three systems for one commit

### AP-025: The old web database is still in git history

- **Severity:** Medium
- **Status:** Verified that the files are reachable from `origin/main`; contents not opened
- **Area:** C
- **Location:** `.quant-os-data/quant-os.sqlite` and its `-wal` and `-shm` files, added in `9749238`, untracked in `61fdb1f`
- **Affected component:** Repository history
- **Evidence:** `git log origin/main -- .quant-os-data`. The project notes describe the repository as public and the file as able to hold an admin passcode hash.
- **Reproduction:** The command above
- **Impact:** Anyone can download it. It matters if a passcode was ever set.
- **Recommended fix:** Treat any passcode as exposed and rotate it. Whether to rewrite history is your decision (H-01).
- **Effort:** S to rotate, M to rewrite
- **Dependencies:** Your approval; needs a force-push
- **Proof of fix:** The path no longer appears in any ref

### AP-026: Status documents claim things the code contradicts

- **Severity:** Medium
- **Status:** Verified
- **Area:** K
- **Location:** `docs/rust-tui/PROGRESS.md`; `crates/ap-config/src/policy.rs:45-46`
- **Affected component:** Project status
- **Evidence:**
  - The 7-day run is listed as in progress. It stopped after 2 h 53 min.
  - A backlog row says positions are available through API queries and the TUI's account view. Neither exists.
  - B-52 says the engine's first slice must feed trades to the order system. That slice is marked done, without the feed.
  - Policy comments give a 2.0x default leverage; the program reports 1x.
- **Reproduction:** Compare with AP-004, AP-011 and AP-012
- **Impact:** Agents take this file as the source of truth, so errors spread
- **Recommended fix:** Correct these entries and tie "in progress" runs to a check that they are alive
- **Effort:** S
- **Dependencies:** None
- **Proof of fix:** Review

### Low

### AP-027: `audit verify` succeeds when the ledger does not exist

- **Severity:** Low
- **Status:** Verified
- **Area:** J
- **Location:** `crates/ap-cli/src/commands/audit.rs:6, 132-133`
- **Affected component:** `audit verify`
- **Evidence:** `audit verify --store typo.sqlite` exits 0. This is deliberate for first use.
- **Reproduction:** The command above
- **Impact:** A typo in a script looks like a passed check
- **Recommended fix:** Fail when `--store` is given and missing
- **Effort:** S
- **Dependencies:** None
- **Proof of fix:** A CLI test

### AP-028: Bot definitions are easy to lose

- **Severity:** Low
- **Status:** Verified by code inspection
- **Area:** D
- **Location:** `crates/ap-engine/src/registry.rs:86-89`; `crates/ap-cli/src/commands/daemon.rs:818-839`
- **Affected component:** Bot registry
- **Evidence:** Every ledger in a folder shares one `bots.json` (D-080 describes a per-ledger name). Any read error, even a temporary file lock, moves the registry aside and starts with no bots.
- **Reproduction:** Inspection
- **Impact:** Two daemons in one folder overwrite each other; positions can be left without their bots
- **Recommended fix:** Name the file after the ledger, and refuse to start on an I/O error
- **Effort:** S
- **Dependencies:** A migration for existing files
- **Proof of fix:** Tests for both cases

### AP-029: Installer weaknesses

- **Severity:** Low
- **Status:** Verified by code inspection
- **Area:** K
- **Location:** `scripts/install/install.ps1:40, 76-83, 94-108`
- **Affected component:** Installation
- **Evidence:** A missing checksum file only prints a note. Running it again never updates without `-Force`, though it is described as an updater. It installs under `%LOCALAPPDATA%\AlgoPal`, which Windows treats as the same folder as the data directory `%LOCALAPPDATA%\algopal`.
- **Reproduction:** Inspection
- **Impact:** Deleting the program folder also deletes the ledger and history
- **Recommended fix:** Fail without a checksum, compare versions, install under `Programs\AlgoPal`
- **Effort:** S
- **Dependencies:** Migration of existing installs
- **Proof of fix:** A scripted install, update and uninstall

### AP-030: The front door describes a different product

- **Severity:** Low
- **Status:** Verified
- **Area:** K, J
- **Location:** `README.md`; stub messages in `crates/ap-cli/src/commands`
- **Affected component:** First-run experience
- **Evidence:** The README covers the web app and the Python engine only. `daemon start` and `risk set` say "available in Phase 5" while `doctor` reports Phase 5.
- **Reproduction:** Read the file; run the commands
- **Impact:** New users cannot find the product
- **Recommended fix:** A short Rust-first README; say "not built yet" in stubs
- **Effort:** S
- **Dependencies:** None
- **Proof of fix:** Review

### AP-031: Generated order references might repeat after a restart

- **Severity:** Low
- **Status:** **Suspected**
- **Area:** A
- **Location:** `crates/ap-oms/src/service/open.rs:130-134, 234-245`
- **Affected component:** `flatten` client order ids
- **Evidence:** The id counter restarts from the last event number. Failed previews use ids without writing events, so the counter could move backwards and reuse a `flatten-N` name. An identical old request would then be returned instead of a new close.
- **Reproduction:** Not attempted
- **Impact:** A flatten could report an old order and close nothing
- **Recommended fix:** Use a random or time-based component
- **Effort:** S
- **Dependencies:** None
- **Proof of fix:** A test with many failed previews, a restart, and a flatten

---

## 5. What was not verified

| Item | Category | Why, and what is needed |
| --- | --- | --- |
| Linux and macOS | Not checked | Windows host only. Needs WSL or CI |
| GitHub Actions history | Blocked | `gh` did not recognise the remote here. Relied on H-08 |
| Interactive TUI use (keys, resize, errors) | Blocked | I could launch and read the TUI but not type into it. Relied on 458 `ap-tui` tests |
| TUI losing the daemon connection | Not applicable | The TUI never connects to it |
| Code coverage | Blocked | `cargo-llvm-cov` is not installed, and installing tools was out of scope |
| 7-day run and paper-versus-backtest divergence | Not checked | The run stopped early; the comparison has no implementation to run |
| Performance targets, release build | Not checked | Debug builds only |
| Power loss, full disk, corrupted files | Not checked | Existing crash and tamper tests pass; I added only a forced termination |
| Venue adapters line by line | Not checked | Sampled; relied on the 383 `ap-data` tests and a short live read |
| AP-010 end to end, AP-018 crash timing | Not checked | Confirmed by inspection only |
| Contents of the old web database | Not checked | Deliberately not opened |
| Full security review of the web app and `quant_os/` | Not checked | Frozen reference; examined for parity only |
| AI, MCP and plugin security | Not applicable | Crates are placeholders |

---

## 6. TypeScript-to-Rust behaviour parity

| Feature | TypeScript | Rust | Verdict |
| --- | --- | --- | --- |
| Indicators, 14 strategies, DSL v1, backtests | Reference | Match all golden fixtures | **Reproduced** |
| 16 pre-trade checks | `lib/engine/risk.ts` | 200 of 200 cases in compat mode | **Reproduced** |
| Strategies see closed bars only | Yes, after the Phase 0 fix | Yes, by construction | **Reproduced** |
| Resting limits and stops | Fill when a quote crosses (`store.ts:425-515`) | Never fill in the daemon | **Defective** (AP-004) |
| Bracket stop and target | Triggered on quotes (`store.ts:517-587`) | Planner exists, not connected | **Missing** |
| Bot entry | Only when flat, sized by risk, with bracket | Fixed size on every signal, no stop | **Different**; partly documented (D-078) |
| Bot exit | Whole position, reduce-only | Fixed size, sent even when flat | **Defective** (AP-014) |
| TWAP | Simulated at once | Planner exists, not connected | **Missing**; new design intentional (D-043) |
| Limits count open orders | No | No | **Same gap** in both (AP-003) |
| Perpetual positions | Treated as cash | Margined | **Intentional** (D-038) |
| Realised profit | Net of exit fee | Fees kept separate | **Intentional** (D-038) |
| Confirmation deadline | Inclusive | Exclusive | **Intentional** (D-039) |
| Market order slippage | 3 bps | One tick at most | **Different**, less conservative (AP-016) |
| Deposits adjust daily and peak equity | Yes (`store.ts:1208-1210`) | No | **Known gap** (B-47); no command reaches it yet |
| Positions, orders, cancel, reset | Available in the UI | No command | **Missing** (AP-019) |
| Change the risk policy | Available | Stub | **Missing** (AP-019) |
| Kill switch | One flag | Three levels | **Improved design**, unreliable (AP-001, AP-005) |
| Equity annualisation | 24/7 | 24/7 | **Same flaw**; correction planned, not built (AP-020) |

**Practical impact:** research results transfer. Trading behaviour does not. The roadmap says Phase 5 replaces the web app for paper trading; on working orders and bot behaviour, the web app is still ahead.

---

## 7. Pros and cons

**Strengths, each confirmed by evidence**

- **Accounting is exact.** My recomputation of 37 fills gave cash 99,971.74325993 and equity 99,971.77625993, identical to the ledger.
- **Live trading is structurally impossible.** No signing code, no order endpoint, a concrete paper venue type, and refusal by flag, environment and file.
- **A forced kill of the daemon lost no recorded event**, and the hash chain verified afterwards.
- **Parity is a real contract.** The reference regenerated all 505 fixtures byte for byte.
- **The SQL console is properly sandboxed.** File, folder and network reads were all refused.
- **Good error messages.** They name the field, the value and the next step, with consistent exit codes.
- **Decisions are written down**, with reasons and rejected alternatives. Most findings here were quick to locate because of that.

**Weaknesses**

- Safety controls stop at the first error instead of doing as much as possible.
- The ledger and the in-memory venue can disagree, and nothing detects or repairs it.
- Components are marked done when they pass their own tests, not when the product uses them.
- Failures are silent.
- Screens and documents state things that are not true.

---

## 8. Improvements to existing functionality

| Current limitation | Proposed improvement | Benefit | Components | Complexity | How to verify |
| --- | --- | --- | --- | --- | --- |
| Venue and ledger can drift | Compare them on every tick; report and repair | Turns AP-001 and AP-006 into visible, recoverable events | `ap-oms`, daemon | M | Inject drift; expect a logged repair |
| Tests bypass the daemon | A scenario suite that drives the real binary with a scripted feed | Would have caught AP-002, 004, 005, 008 and 009 | `ap-cli/tests` | M | Those scenarios fail before, pass after |
| `daemon status` reads healthy during faults | Show last error with time, halted bots, unmarked positions, orphan orders, last bar per series | Faults seen in seconds | daemon, `ap-api` | S | Induce each fault |
| Full replay on every start | Switch on snapshots | Restart time stays flat | `ledger.rs` | S | Time a restart at 100,000 events |
| Many small history files (B-64) | Compaction step | Faster charts and backtests | `ap-data` | M | File count and query time |
| Feed and quote timing is invented | Use real session state and bid/ask in risk quotes | Spread and freshness checks mean something | `ledger.rs`, `feed.rs` | M | Recorded-feed test |

---

## 9. New feature recommendations

| Priority | Feature | Value | Effort | Dependencies | Reason |
| --- | --- | --- | --- | --- | --- |
| 1 | `positions`, `orders`, `fills`, `order cancel` | Very high | M | AP-001 | The operator cannot see or manage what they hold |
| 2 | Safety drill command that rehearses halt, flatten and restart in a scratch ledger | High | S | AP-001, 005 | Cheap, repeatable proof that the controls work |
| 3 | Stops and risk-based sizing for bots | High | L | AP-003, 004, 017 | Makes bots comparable to their backtests |
| 4 | Paper-versus-backtest divergence report | High | M | AP-014, 016 | It is a Phase 5 exit requirement |
| 5 | Live TUI connection, read-only first | High | L | AP-012, 019, 023 | Makes three of the five workspaces useful |
| 6 | Local alerts for halts, faults and loss limits | Medium | M | AP-011 | An always-on process needs to call for help |
| 7 | Session replay (B-43) | Medium | L | Recorded feeds | Valuable for tests as well as users |

---

## 10. Roadmap readiness

By the roadmap's own week estimates, I judge about **40–45%** of the planned work is delivered. This is separate from the quality rating.

| Phase | Status | Notes |
| --- | --- | --- |
| 0 Reference freeze | Delivered | Fixtures reproduce |
| 1 Workspace and CLI | Delivered | Three-system check never made |
| 2 Market data | Delivered | 24-hour soak passed per `SOAK-P2.md`; BLS calendar open |
| 3 Quant core | Delivered with deferrals | Missing: CPCV, PSR and DSR, tick backtest, applied parameters, session annualisation |
| 4 TUI | Delivered with deferrals | DSL editor, heatmap and others moved |
| 5 Engine and daemon | Partial | Missing: alerts, governance, TUI workspaces, web import, exit runs |
| 6–9 | Not started | `ap-ai`, `ap-mcp` and `ap-plugin` contain no code |

| Capability | Readiness | Foundations | Missing | Main risk | Controls needed |
| --- | --- | --- | --- | --- | --- |
| Finish Phase 5 | Partially ready | OMS, risk, store, engine | AP-001 to AP-014 | Building on unsafe controls | Scenario suite, restarted 7-day run |
| AI agents | **Not ready** | Actor types, propose-only rule, approval events, agent budgets in the ledger | Caller identity, reachable approve command, secrets store, tool registry. The 120-second approval window is short for a person | Agents inheriting operator rights | Permission matrix tests, injection tests |
| MCP server | **Not ready** | JSON-RPC, local authentication | Per-client tokens, tiers, limits, versioned contract (AP-023) | Same as above | Conformance tests, tier enforcement tests |
| WASM plugins | Partially ready | Pure, deterministic strategy interface | Host, manifest, grants, limits | Low; the interface suits isolation | Determinism and resource tests |
| More market data | Ready | Adapter trait, failover, recorded fixtures | A source label on stored bars (AP-010) | History contamination | Provenance tests |
| Advanced research | Partially ready | Fast, causal engine | Parameters, calendars, CPCV, DSR (AP-020) | Overfitting without the planned gates | Corrected-mode tests |
| Testnet venues | **Not ready** | Venue trait, order state machine | Reconciliation, async venue, lot rules, `reduce_only` | An external venue will expose every drift bug | Simulated venue with faults |

**The architecture can carry the remaining phases without a redesign.** The boundaries are right. What must come first is caller identity on IPC, ledger-to-venue reconciliation, and controls that work under failure.

---

## 11. Prioritised plan

Each item needs a failing test first. My PoC tests are ready to use for the ones marked *.

| # | Issue | Change | Why now | Effort | Proof | Outcome |
| ---: | --- | --- | --- | --- | --- | --- |
| 1 | AP-011 (logging part) | Start logging; keep errors visible | Every later fix is easier to verify | S | Fault appears in the log | Failures are visible |
| 2 | AP-015* | Enforce lot and tick size | Removes the easiest trigger for #3 | S | PoC 07 | No malformed orders |
| 3 | AP-001* | Best-effort flatten; resolve orphans | Emergency control | M | PoC 04, 07 | Flatten always closes what it can |
| 4 | AP-002 | Mark on fill and on a cadence | Emergency control | M | New daemon test | No lockout |
| 5 | AP-007* | Check the head on append | Protects the ledger before more writes | S | PoC 08 | Conflict, not corruption |
| 6 | AP-006*, AP-018 | Persist venue events atomically | Ends silent drift | M | PoC 05, crash test | Ledger equals venue |
| 7 | AP-003*, AP-005*, AP-013* | Count working orders; enforce reduce-only; halt cancels risk | One design covers all three | L | PoC 01, 02, 03, 03b, 09 | Caps hold |
| 8 | AP-012 (display part), AP-021, AP-026 | Stop showing false information | Small, high trust value | S | Snapshot and CLI tests | Honest screens and logs |
| 9 | AP-008* | Count series users | Small, and the soak depends on it | S | PoC 20 | Bots keep running |
| 10 | AP-004, AP-009, AP-017* | Feed trades; fix restart timing; risk stops at trigger | Only safe after #7 | M | Daemon tests, PoC 06 | Resting orders work |
| 11 | AP-010 | Label or separate local bars | Damage accumulates daily | M | History tests | Clean backtests |
| 12 | AP-019 (read and cancel) | Operator commands | Needed to run the soak properly | M | End-to-end tests | Manageable account |
| 13 | AP-014, AP-016*, AP-020 | Bot behaviour, fill realism, annualisation | Needed for the divergence exit test | L | Replay comparison, PoC 11 | Comparable results |
| 14 | **Restart the 7-day run** | | Phase 5 exit | | Zero faults | Phase 5 evidence |
| 15 | AP-022*, AP-024, AP-027 to AP-031 | Scale, platforms, hygiene | Not blocking | M | Per finding | Maintainable base |
| 16 | AP-023 | Caller identity and tiers | Gate for Phase 6 | L | Permission matrix | Ready for agents |

AP-025 needs only your decision and can happen at any time.

**Must be finished before new features:** items 1 to 10. **Before the 7-day run:** items 1 to 13.

---

## 12. Comparison with earlier assessments

I read these after fixing my scores.

| Report | Subject | Rating | Mine |
| --- | --- | --- | --- |
| `docs/audit/AUDIT_REPORT.md`, 2026-12-05 | TypeScript app | 5.5 blended, 3 as trading software | Not rescored |
| `AUDIT_REPORT.md`, 2026-12-09 | Rust at `2aef005` | 4.5 | 5.0 |
| `DEEP-DIVE-2026-12-11.md` | Rust at `989155d` | 7.6 | 5.0 |

**Agreement.** All three praise exact money, the hash-chained store, determinism and documentation. The 2026-12-11 report also lists missing stops, sizing, CI and a README.

**Now resolved, and how I know**

| Earlier finding | Evidence |
| --- | --- |
| Kill commands fail while a daemon runs | Routed and worked in my runs, apart from AP-001 and AP-002 |
| Cross-book reduce-only bypass; limit price ignored | Code and tests now cover both |
| SQL can read any file | Eight escape attempts tested, all refused |
| Workspace tests fail to link on Windows | Full suite linked and ran |
| Vulnerable and yanked `serde` packages | `cargo deny` and `cargo audit` pass |
| Stubs exit 0 | They exit 69 |
| Orders not restored after restart | Restored, but see AP-009 |
| Lint failure; tests not runnable (2026-12-11) | Clippy clean; 2,105 tests pass |

**Still open:** web database in history (AP-025), no CI run (AP-024), stale README (AP-030), no stops or sizing (AP-014).

**New in this audit:** AP-001 to AP-003, AP-005 to AP-013, AP-015 to AP-018, AP-021, AP-028, AP-029 and AP-031. I did not find them in the earlier reports.

**Where I disagree with the 2026-12-11 report**

- It scored correctness and safety **9.2**. It did so by reading the code, and says it could not run the tests. Running the product gives a very different answer.
- It noted that `on_trade` has no caller but described it as a missing risk input. It is actually how orders fill.
- It said the TUI's bot pane can talk to the daemon. No such code exists.
- It listed the SQL sandbox as an open Critical. It was already closed.
- Its scale is weighted, includes unbuilt features, and has no Critical cap, so the totals are not directly comparable.

**Not independently re-tested:** the 2026-12-09 findings on the Kraken JSON parser, YAML expansion, the chart crash, bracket validation, and several P1 and P2 items. The remediation report marks them fixed and the suite passes.

---

## 13. Final verdict

**How good is the software today?** The foundation is strong; the operating layer is not yet safe to rely on. **5.0 out of 10.**

**How much of the roadmap exists?** About 40–45% by planned effort. Phases 0 to 4, with deferrals, and part of Phase 5.

**Are the financial and safety controls trustworthy?** The arithmetic and the live-trading lock: yes. The kill switch, exposure caps and crash handling: no, not yet.

**What are the biggest obstacles?** Controls that give up on the first error, a ledger and venue that can disagree unnoticed, failures that leave no trace, and tests that exercise parts rather than the product.

**What must be fixed before the next phase?** AP-001 to AP-012, plus AP-015. Then restart the 7-day run. Caller identity (AP-023) before any agent or MCP work.

**What should be built next?** Commands to see positions and orders and to cancel an order, then bot stops and sizing, then the paper-versus-backtest report.

**Recommendation: continue, and spend the next stretch on Phase 5 safety rather than Phase 6.** The fixes are contained, the architecture supports them, and most are small. Every Critical finding has a reproduction ready to become a regression test.

*Stage 1 ends here. No source, configuration or test file was changed. Stage 2 needs your explicit approval.*
