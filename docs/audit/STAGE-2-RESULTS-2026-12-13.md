# Algo Pal: Stage 2 results

Follow-up to [the independent audit](INDEPENDENT_AUDIT_2026-12-13.md). Scope: steps 1 to 10 of its plan (section 11), one fix at a time. [Steps 11 to 13](STAGE-2-RESULTS-STEPS-11-13-2026-12-13.md) have their own report; this one describes the state before them. Base commit `14fe34b`, branch `phase-5/engine-oms-risk`. Live trading stayed disabled, no credentials were used, and every order was a local paper order.

## 1. Result

| | |
| --- | --- |
| Fully fixed | AP-001 to AP-009, AP-013, AP-015, AP-017, AP-018, AP-021, AP-026 |
| Partly fixed, as planned | AP-011 (logging and status; `daemon start` and `daemon logs` are still stubs), AP-012 (honest display; the TUI is still not connected to the daemon) |
| Not in scope, still open | AP-010, AP-014, AP-016, AP-019, AP-020, AP-022 to AP-025, AP-027 to AP-031 |
| Could not be fixed | None |

The three Critical findings are closed. Design choices are recorded as D-090 to D-098 in [PROGRESS.md](../rust-tui/PROGRESS.md).

## 2. Final checks

All on the final code, on Windows 11.

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | Exit 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | Exit 0 |
| `cargo nextest run --workspace` | **2,155 passed**, 10 skipped (live network or manual). Stage 1: 2,105 |
| `cargo nextest run -p ap-testkit --features parity` | 6 passed |
| `cargo test --workspace --doc` | Exit 0 |
| `cargo deny check` | Exit 0 |
| `cargo audit` | Exit 0 |
| The 13 Stage 1 proofs, unchanged | **11 pass** (Stage 1: none). The other two belong to AP-016 and AP-022, which are not in scope. The one for AP-022 measures time and passed on an earlier run |
| Real program, throw-away ledgers | Six scenarios covering the kill switch, the halt, resting orders, stacked orders, shared bot series and the public price feed: all behave as intended, and the ledger from the live-feed run verifies |

The TypeScript reference was not touched, so its checks were not run again.

## 3. Change by change

"Before" is the number of new tests that failed on the old code, each for the audited reason. "After" is the suite run right after that fix.

| Fix | Problem | Correction | Main files | Before | After |
| --- | --- | --- | --- | --- | --- |
| **AP-011** | Faults left no trace | Daily log; `daemon status` keeps the last fault, its time and a count | `ap-cli`: `daemon.rs`, `daemon_health.rs` | 2 failed | 167 passed |
| **AP-015** | Any quantity or price was accepted | Whole lots and ticks only; a close of the whole position is exempt | `ap-core/types.rs`, `ap-oms/validation.rs` | 2 failed | 442 passed |
| **AP-001** | One unknown order made `flatten` fail for good | Every order and position is attempted, then failures are named; an order the venue does not hold is recorded as canceled | `control.rs`, `execution.rs`, `error.rs` | 4 failed | 349 passed |
| **AP-002** | A fill without a mark locked the account | The quote is recorded with the order; held symbols are marked once a minute; the steps of a tick are independent | `maintenance.rs`, `confirm.rs` | 3 failed | 2,120 passed |
| **AP-007** | Two writers could make the ledger unreadable | A write names the entry it follows and is refused if the log has moved | `ap-store/log.rs`, `commit.rs` | 1 failed | 506 passed |
| **AP-006, AP-018** | A failed write lost fills; a fill and its fee were saved apart | Venue events stay queued until stored; fill and fee are one transaction; the venue never drops an order silently | `execution.rs`, `paper/mod.rs` | 6 failed | 512 passed |
| **AP-003, AP-005, AP-013** | Working orders were not counted; closes could open; a halt left orders working and trapped bots | Risk assumes the worst fill of every working order; the venue stops a close at flat; a halt cancels what adds risk and stays in force; a bot may close | `exposure.rs` (new), `control.rs`, `paper/mod.rs` | 12 failed | 530 passed |
| **AP-012** | The TUI showed built-in limits and "OFF" | It says it is not connected and names the commands that know; `[KILL]` says it stopped nothing | `ap-tui`: three workspaces, `reduce.rs` | 3 failed | 455 passed, and the 3 stored-screen tests after their six screens were reviewed and updated |
| **AP-021** | The kill-switch reason was not recorded | It is, as one clean line; the reported entry is the real one | `control.rs`, `kill.rs` | 1 failed | 323 passed |
| **AP-026** | The status file contradicted the code | Corrected, with a check to make before calling a run "in progress" | `PROGRESS.md`, `ap-config/policy.rs` | Documentation | Review |
| **AP-008** | Stopping one bot silenced the others on its series | A series ends with its last bot | `ap-engine/engine.rs` | 1 failed | 224 passed |
| **AP-017** | A buy stop was risked at today's price | Risked, and counted against the caps, at its trigger | `risk_bridge.rs` | 2 failed | 380 passed; the 3 failures were the tests waiting for the next two fixes |
| **AP-009** | A restart filled orders in the past | Orders return at the time of the restart; resting ones rest | `rehydrate.rs`, `paper/mod.rs` | 2 failed | 382 passed; the 1 failure was the test waiting for AP-004 |
| **AP-004** | Trades never reached the paper venue | Feed trades do, with their quantity; a typed mark trades only without a feed | `feed.rs`, `daemon.rs` | 1 failed | 384 passed |

Most regression tests are in `crates/ap-oms/tests/safety.rs`. One of them is a property test: no set of accepted orders may breach a cap, in whatever order they fill.

Existing tests that changed, because they described the old behaviour:

- `ap-engine` `a_closed_bar_marks_its_symbol…` expected a filled position to have no value (AP-002).
- `ap-oms` `a_end_to_end_preview_confirm_pump_and_exact_sequence` lists one more event (AP-002).
- `ap-store` `an_order_must_copy_its_intents_execution_terms`: an order may now be stricter than its intent about opening a position. A new test proves that it may never be looser (AP-003).
- Two TUI tests and six stored screens (AP-012).

### Found while fixing

- A confirm that could not be saved made the next tick lose the events of other orders. Fixed with AP-006.
- A buy that was in flight when `FLATTEN` was set filled behind the close and stayed open. Fixed with AP-005.
- A canceled order could still fill if a trade arrived before the next tick. My own test missed it. Rerunning the original Stage 1 proofs and the real program showed it. Fixed with AP-005.

## 4. Remaining limits and new behaviour

- **Daemon restart after a ledger conflict (AP-007).** If another process writes to the ledger while the daemon runs, the daemon refuses every later write, the kill switch included, until it is restarted.
- **Orders canceled at startup (AP-001, AP-009).** An order that cannot be restored, such as a good-till-date one, is canceled when the daemon starts, with the reason in the log.
- **Second close (AP-003).** While a plain sell of the whole position is resting, another plain sell counts as a new short. `--reduce-only` always works.
- **Halt and cancel delay (AP-005).** A cancel takes 25 ms at the paper venue. A trade inside that window can still fill the order, as at a real venue.
- **Flatten needs a price (AP-001).** A position without a quote cannot be closed. It is named in the error and tried again every 5 seconds.
- **Working stops (AP-017).** A buy stop is checked at its trigger when it is placed. Once resting, later orders count it at the market price.
- **Stop-limit orders after a restart (AP-009).** The ledger does not record that one has triggered, so it is armed again.
- **More ledger entries (AP-002).** About 1,440 marks a day per held symbol. Entries still copy the whole account state (AP-022).
- **Paper fills are still generous (AP-016).** Filled depth is not used up and the spread is one tick. This matters more now that resting orders trade.
- **Not tested:** power loss, a full disk, Linux and macOS, long runs, and the TUI by hand.

## 5. Updated scorecard

I wrote these fixes, so treat the new scores as provisional until somebody else reviews them.

| Area | Was | Now | Why |
| --- | ---: | ---: | --- |
| A. Money, orders, accounting | 6 | 8 | Fills are no longer lost, back-dated or split from their fee |
| B. Trading safety and risk | 4 | 7 | Kill switch, caps and reduce-only hold in every reproduced case. Bots still have no stops, and the spread check sees an invented spread |
| C. Security | 7 | 7 | Unchanged; callers over IPC are still all the same (AP-023) |
| D. Reliability and recovery | 5 | 7 | Failures keep state and leave a log. No start, no alerts, no long run |
| E. Market data and backtesting | 6 | 6 | Unchanged (AP-010, AP-016, AP-020) |
| F. TypeScript parity | 6 | 6 | Resting orders fill now; bots still behave differently (AP-014) |
| G. Architecture and code quality | 7 | 7 | Unchanged |
| H. Testing quality | 6 | 7 | A safety suite, a property test and daemon-level tests. Still no CI run, no scenario suite on the real program |
| I. Performance | 6 | 6 | Not measured again |
| J. CLI and TUI usability | 5 | 6 | Screens no longer mislead. Positions and cancel still have no command |
| K. Docs, build, CI, release | 5 | 6 | Status file corrected. README and CI unchanged |
| L. Roadmap readiness | 6 | 6 | Unchanged |
| **Mean** | **5.8** | **6.6** | No Critical finding is open, so the cap of 5 no longer applies |
| **Overall** | **5.0** | **6.6** | |

## 6. Roadmap readiness

| Capability | Was | Now | What is still needed |
| --- | --- | --- | --- |
| Finish Phase 5 | Partially ready | Partially ready, controls in place | Steps 11 to 13 of the plan, then the 7-day run from the start |
| AI agents, MCP server | Not ready | Not ready | Caller identity and tiers (AP-023) |
| WASM plugins | Partially ready | Partially ready | Host, manifest, limits |
| More market data | Ready | Ready | A source label on stored bars (AP-010) |
| Advanced research | Partially ready | Partially ready | AP-020 |
| Testnet venues | Not ready | Not ready, closer | Lot rules, reduce-only and event queueing exist. Comparing the ledger with the venue, and an asynchronous venue, do not |

Before the 7-day run: AP-010 (bars built locally are stored as venue history), AP-019 (read positions, cancel an order) and AP-014, AP-016 and AP-020 (bots and fills that can be compared with a backtest).
