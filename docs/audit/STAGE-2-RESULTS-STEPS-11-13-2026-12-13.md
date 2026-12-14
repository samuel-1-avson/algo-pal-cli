# Algo Pal: Stage 2 results, steps 11 to 13

Continues [the results of steps 1 to 10](STAGE-2-RESULTS-2026-12-13.md). Scope: steps 11 to 13 of the plan in [the independent audit](INDEPENDENT_AUDIT_2026-12-13.md), section 11. Base commit `092777d`, branch `phase-5/engine-oms-risk`. Live trading stayed disabled, no credentials were used, and every order was a local paper order.

## 1. Result

| | |
| --- | --- |
| Fully fixed | AP-010, AP-014, AP-016, AP-020 |
| Partly fixed, as planned | AP-019: reading positions, orders and fills, and canceling an order. Budgets, policy changes, deposits, reset, scheduler and snapshots stay open |
| Still open from the audit | AP-022 to AP-025, AP-027 to AP-031, and a working `[KILL]` in the app (AP-012, section 9) |
| Could not be fixed | None |

Everything the plan puts before the 7-day run (steps 1 to 13) is done. Design choices are D-099 to D-103 in [PROGRESS.md](../rust-tui/PROGRESS.md).

## 2. Final checks

All on the final code, on Windows 11.

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | Exit 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | Exit 0 |
| `cargo nextest run --workspace` | **2,199 passed**, 10 skipped (live network or manual). After step 10: 2,155 |
| `cargo nextest run -p ap-testkit --features parity` | 6 passed; golden files unchanged |
| `cargo test --workspace --doc` | Exit 0 |
| `cargo deny check`, `cargo audit` | Exit 0 |
| The 13 Stage 1 proofs, unchanged | **13 pass**. The one for AP-022 measures time and can fail on a busy machine; AP-022 itself is not fixed |
| Real program, throw-away ledgers | Three scenarios: list and cancel, bot creation, and fills on the public Hyperliquid feed. BTC was bought at 47,653 and sold at 47,652, the venue's ask and bid, and the ledger verifies |

The TypeScript reference was not touched, so its checks were not run again.

## 3. Change by change

"Before" is the number of new tests that failed on the old code.

| Fix | Problem | Correction | Main files | Before | After |
| --- | --- | --- | --- | --- | --- |
| **AP-010** | Bars sampled from tickers were stored as venue history | Stored apart; research ignores them; a backfill fetches the real ones. Old ones are recognised, not deleted | `ap-data/history/`, `live.rs`, `live_s1.rs` | 3 failed | 977 passed |
| **AP-019** | No way to see an account or cancel one order | `positions`, `orders`, `fills`, `order cancel`, through the daemon or without one | `account.rs` (new), `order.rs`, `daemon.rs` | 6 failed | 823 passed |
| **AP-016** | Fills used an invented market and the same depth twice | The venue's own book; depth is used up; a stated 3 bps when only a price is known | `paper/book.rs`, `paper/assumed.rs` (new), `depth.rs` (new), `ledger.rs`, `feed.rs` | 6 failed | 404 passed |
| **AP-014** | Bots ignored what they held, had no stop and saw no volume | Entries only when flat, exits sell everything, a stop for every position, optional sizing by risk, volume in bars | `ap-engine`: `position.rs` (new), `execution.rs`, `bars.rs`, `bot.rs` | 3 failed | 256 passed; the 2 failures were the tests waiting for AP-020 |
| **AP-020** | Every market was annualized as if always open | Bars a year come from the session calendar; `backtest --compat` keeps the old rule | `ap-backtest/metrics.rs`, `ap-data/session.rs`, `backtest.rs` | 2 failed | 1,125 passed |

Two notes on "before":

- One of the six AP-016 tests first failed for a wrong reason: my order was above the default $5,000 limit. I corrected the test.
- The volume and replay tests for AP-014, and one of the two for AP-020, use functions or a flag that did not exist, so they could not show the old behaviour.

One existing test changed. `d_marketable_limit_buy…` in `ap-oms/tests/paper_matching.rs` bought the same two price levels twice, which is what AP-016 is about. It now sends a newer book first, and its assertions are the same. Two stored screens changed because the Execution pane names the new commands.

### The proof for AP-014

`crates/ap-engine/tests/replay.rs` sends 1,000 recorded BTC hours through the backtester and through the daemon's own path: bars, strategy, risk, ledger and paper venue.

| Strategy | Trades, both | Stopped out | Largest price difference | Net result, bot | Net result, backtest |
| --- | ---: | ---: | ---: | ---: | ---: |
| EMA crossover | 6 | 3 | 2.7 bps | $17,689.64 | $17,733.96 |
| MACD momentum | 25 | 1 | 1.0 bps | $4,007.53 | $4,047.93 |
| Donchian breakout | 21 | 5 | 0.9 bps | $15,131.03 | $15,196.24 |

Every trade opens and closes in the same hour and for the same reason. The test fails if a price differs by more than 4 bps, a size by more than 0.2%, or a total by more than 0.2% of the capital. The results show that the two paths agree. They say nothing about whether a strategy is good.

The replay also found a mistake in my first version: a bot sized by risk never traded, because its quantity had more digits than an order may have.

## 4. Remaining limits and new behaviour

- **Existing bots change (AP-014).** A bot in an old `bots.json` keeps its size, gains a stop at 2 ATR and no longer adds to its position.
- **Size and limits (AP-014).** One order may be worth $5,000 by default. A bot with more than about $5,250 of capital can ask for more and is then refused, with the reason.
- **Moment without a stop (AP-014).** A new position waits up to 0.3 s for its stop. A stop that was canceled by hand comes back when the next bar closes.
- **A restarted bot starts blind (AP-014, B-66).** Fixed on 2026-12-14, see section 7.
- **Live bars are not the venue's candles (AP-014, B-65).** Hyperliquid's mid prices also move them. The replay does not cover this.
- **Large orders (AP-016).** An order larger than the published levels (20 on Hyperliquid, 10 on Kraken) fills in part and the rest expires. For a bot's exit, the stop still covers what is left.
- **Refilled depth (AP-016).** Each new book counts as full again, which flatters an account that trades much of the visible depth many times a second.
- **Old ticker bars (AP-010).** They are recognised by having no volume and no trade count. A chart still shows them where there is nothing better.
- **Calendars (AP-020).** The holiday tables cover 2026 and 2027; London and Xetra miss some 2026 dates. Strategy parameters are still not applied (D-019).
- **Not tested:** a live feed for longer than a few seconds in this round, Kraken's live book (only a recording of it), Linux and macOS, and the TUI by hand.

## 5. Updated scorecard

I wrote these fixes, so treat the new scores as provisional until somebody else reviews them.

| Area | Stage 1 | After step 10 | Now | Why |
| --- | ---: | ---: | ---: | --- |
| A. Money, orders, accounting | 6 | 8 | 8 | Unchanged |
| B. Trading safety and risk | 4 | 7 | 8 | Bots have stops, and the spread check sees the real spread |
| C. Security | 7 | 7 | 7 | Unchanged (AP-023) |
| D. Reliability and recovery | 5 | 7 | 7 | Unchanged; still no long run |
| E. Market data and backtesting | 6 | 6 | 7 | Clean history, real depth, correct ratios. Parameters are not applied |
| F. TypeScript parity | 6 | 6 | 7 | Bots follow the backtester; the remaining differences are recorded |
| G. Architecture and code quality | 7 | 7 | 7 | Unchanged |
| H. Testing quality | 6 | 7 | 7 | The replay comparison is new. Still no CI run |
| I. Performance | 6 | 6 | 6 | Not measured again |
| J. CLI and TUI usability | 5 | 6 | 7 | An account can be seen and managed from the command line |
| K. Docs, build, CI, release | 5 | 6 | 6 | Roadmap corrected. README and CI unchanged |
| L. Roadmap readiness | 6 | 6 | 7 | Nothing in the plan stands before the 7-day run any more |
| **Overall (mean)** | **5.0** | **6.6** | **7.0** | Stage 1 was capped at 5 by its Critical findings |

## 6. Roadmap readiness

| Capability | After step 10 | Now | What is still needed |
| --- | --- | --- | --- |
| Finish Phase 5 | Partially ready | **Ready for the exit run** | The 7-day run from the start (step 14), then the paper-against-backtest report on one of its weeks |
| AI agents, MCP server | Not ready | Not ready | Caller identity and tiers (AP-023) |
| WASM plugins | Partially ready | Partially ready | Host, manifest, limits |
| More market data | Ready | Ready | — |
| Advanced research | Partially ready | Partially ready | Applied parameters, CPCV, PSR and DSR |
| Testnet venues | Not ready | Not ready, closer | Comparing the ledger with the venue, and an asynchronous venue |

## 7. Follow-up on 2026-12-14: a restarted bot gets its past (B-66)

| | |
| --- | --- |
| Problem | A bot's window lives in memory. After a restart it needed up to 50 new bars before it could decide, while its backtest would have traded |
| Correction | With a live feed, a bot that starts, resumes or comes back with the daemon gets the closed bars it missed, from the history store and, where that is behind, from the feed's venue. It never trades on them (D-104) |
| Files | `ap-engine`: `runner.rs`, `engine.rs`, `bars.rs`. `ap-cli`: `windows.rs` (new), `daemon.rs`, `daemon_health.rs` |
| Failed first | The replay with a restart every 24 hours made 0 of the crossover's 6 trades. A restarted daemon's bot did not enter in 40 bars of a rising market. A third test failed on my first version: it dropped a live bar that the venue was late with |
| After | `cargo nextest run --workspace`: 2,210 passed, 10 skipped. Formatting, lint, parity, doc tests, `cargo deny` and `cargo audit`: exit 0 |
| Replay | With a restart every 24 hours all three strategies still make the 52 trades of their backtests, within the same tolerances |
| Real program | Hyperliquid: after 70 s off, both bots had 2,000 bars again within seconds, and the store had no gap. Kraken: 720 bars, all it serves. With the history endpoint cut off, the bot ran on and `daemon status` named the problem |

What still differs from a bot that never stopped: a signal from a bar that closed while the daemon was off is not acted on, and the bar in which the daemon starts is built from the rest of its interval (B-65). The replay restarts exactly between two bars, so it does not cover either.

New behaviour: a daemon with `--live` now reads the venue's public history and writes it to the history store.

## 8. Follow-up on 2026-12-14: gaps while the daemon runs (B-68)

| | |
| --- | --- |
| Problem | After the computer slept or the feed was down, the bots went on with a hole in their windows. And the bar that was being built when the computer fell asleep was decided on when it woke |
| Correction | Missing bars are loaded as soon as the first price after the gap arrives. A bar that closes more than a minute after its end causes no order (D-105) |
| Files | `ap-engine`: `runner.rs`, `engine.rs`, `lib.rs`. `ap-cli`: `daemon.rs`, and comments in `daemon_health.rs` and `windows.rs` |
| Failed first | A two-hour gap was not noticed. After a three-hour sleep a bot bought on the signal from before it |
| After | `cargo nextest run --workspace`: 2,214 passed, 10 skipped. Formatting, lint, parity, doc tests, `cargo deny` and `cargo audit`: exit 0 |
| Real program | A daemon on the live Hyperliquid feed was frozen for 190 s. When it went on, the half-built bar closed without an order, and 3 s later the bot had all 2,000 bars |

Not tested: a real sleep of the computer. A bar that closes in the few seconds in which the missing ones are loaded is still decided on with the hole.

## 9. Follow-up on 2026-12-14: the app shows the daemon (AP-012, connection part)

| | |
| --- | --- |
| Problem | The terminal app could not show bots, orders, positions, limits or the kill switch. After step 8 it said so honestly |
| Correction | It looks at the daemon of its ledger once a second and shows all of them. It only reads (D-107) |
| Files | `ap-api`: `monitor.rs` (new), `types.rs`. `ap-tui`: `daemon.rs` and `workspaces/daemon_panes.rs` (new), the state, the reducer and three workspaces. `ap-cli`: `risk.status` in the daemon, `--store` for the app |
| Failed first | With a daemon running, `algopal --plain` said it was waiting for one, and the app could not be pointed at another ledger. `algopal --store X kill halt` halted the default ledger: my own first version, found in review |
| After | 2,253 tests passed, 10 skipped. Formatting, lint, parity, doc tests, `cargo deny` and `cargo audit`: exit 0 |
| Real program | On run 4: five bots, their orders and results, no open position, switch off. 60 looks took 3.7 ms each at the median and 24 ms at most. Equity and limits read as unknown, because that daemon is older than `risk.status` |

Still open: `[KILL]` and the order ticket do nothing in the app. They change the account, and the daemon cannot yet tell who is asking (AP-023). The audit's proof of fix also asks for a working kill, so AP-012 stays partly open.

Found on the way and fixed (B-69): `algopal risk show` took its limits from the configuration file. A running daemon keeps the limits it started with, so after an edit the command showed limits that were not enforced. It now asks the daemon.

## 10. Follow-up on 2026-12-14: `daemon start` and `daemon logs` (AP-011, last part)

| | |
| --- | --- |
| Problem | Both were stubs. A background run needed a script of its own, and its log had to be found by hand |
| Correction | `daemon start` runs the daemon on its own and reports whether it answers; `daemon logs` shows the newest lines and follows them (D-108) |
| Files | `ap-cli`: `daemon_start.rs` and `daemon_logs.rs` (new), `daemon.rs`, `cli.rs`, `output.rs`. `ap-config`: `logging.rs` |
| Failed first | The tests of `crates/ap-cli/tests/daemon_start.rs`. Without the protection of the output handles the start test hangs. My first version wiped the message of a crash at the next start |
| After | 2,264 tests passed, 10 skipped. Formatting, lint, parity, doc tests, `cargo deny` and `cargo audit`: exit 0 |
| Real program | Started on the live Hyperliquid feed from a terminal that was then closed: the daemon streamed on. `daemon logs -f` showed a halt, a stop and a new start |

AP-011 is closed with this. Not tested: Linux and macOS, which have their own way of starting the process. A daemon ends when the user signs out of Windows; only a service would not.

## 11. Follow-up on 2026-12-14: alerts on this computer (optional improvement 6)

| | |
| --- | --- |
| Problem | A halted bot, a fault, a dead feed or a loss near its limit was in the log or on a screen, for whoever looked. Run 3 ended after three hours and nobody knew |
| Correction | The daemon looks at itself once a second and alerts its owner: log, `daemon status`, the app and a desktop notification. `daemon check` notifies when the daemon itself is gone (D-109) |
| Files | `ap-cli`: `daemon_alerts.rs`, `daemon_check.rs`, `daemon_record.rs` and `desktop.rs` (new), `daemon.rs`, `daemon_health.rs`, `daemon_start.rs`, `cli.rs`. `ap-api`: `monitor.rs`, `types.rs`. `ap-config`: `config.rs`, `validate.rs`. `ap-tui`: `daemon.rs`, `state.rs`, `daemon_panes.rs`, `nav_rail.rs` |
| New dependency | `notify-rust` 4.19 (MIT or Apache-2.0), the plan's choice |
| Failed first | 26 tests, all but one with the types in place and nothing behind them. The last one: asked about the 7-day run, whose daemon is older, the check said `no alerts` where it should have said unknown. Two more came with the code: several alerts in one notification, and a daemon that hangs |
| After | 2,294 tests passed, 10 skipped. Formatting, lint, parity, doc tests, `cargo deny` and `cargo audit`: exit 0 |
| Real program | On a ledger of its own and the live Hyperliquid feed: Windows took a notification for a test, a halted bot, a killed daemon and the halted bot after the restart. After `daemon stop` the check stayed quiet |

What this does not do: nothing is sent to a phone or another computer. Nothing runs `daemon check` until it is put into the system's task scheduler. A daemon from before this change writes no record, so the check reports it as gone once it does not answer, whoever ended it. A feed that fails was tested with a scripted feed, not by cutting the network. Not tested: Linux and macOS.

## 12. Follow-up on 2026-12-14: four display faults (D-110)

| Fault | Cause | Correction |
| --- | --- | --- |
| The order book showed no prices | They needed a pane of 40 columns; 80- and 120-column terminals give it 18 and 26 | The price is the last thing to go, then the size, then the bar |
| On Kraken the best bid could be above the best ask | Kraken maintains ten levels a side and does not say when one drops out; the app kept twenty | The app keeps as many as the venue maintains. The daemon did already, so no fill was affected |
| A strategy read 90 to 100% accurate | Seven to fifteen signals in the window | No percentage below 20 signals; the table says how many there were |
| A bot whose halt was cleared read as halted (B-71) | A bot keeps its reason, and two places looked only at that | They look at the state |

Seven tests failed first. After: 2,301 tests passed, 10 skipped. Formatting, lint, parity, doc tests, `cargo deny` and `cargo audit`: exit 0. Seven stored screens changed, in the order book only. Seen in the real app on both venues at three sizes.

No strategy looks ahead: on real candles of three symbols and four timeframes, each of the 14 gave the same signal with and without the bars after it, 2,424 times. Their accuracy over all of them was between 44 and 60%.

## 13. Follow-up on 2026-12-14: who calls the daemon (AP-023, first part, D-111)

| Gap | Correction |
| --- | --- |
| One shared token: every client was the operator | One key per kind of client. The key names the caller, and the daemon maps it to an actor and a tier |
| Any client could call any method | Each method is a read or a change. The command line may do both; the app may only read until it has a confirmed way to change something |
| Lines without a size limit before authentication | 1 MiB; a longer line is refused before it ends |
| Connections without a time limit before authentication | 5 s to send a request with a valid key |
| No limit on connections | 32 at once; one more is told the daemon is busy |

Eight of ten new tests failed first: the matrix of both clients against all 18 methods, the keys, the three limits, the app's monitor, and a real daemon that let the app's key halt trading. The other two keep what must not change: the app reads a daemon that has only the shared key. After: 2,311 tests passed, 10 skipped. Formatting, lint, parity, doc tests, `cargo deny` and `cargo audit`: exit 0. Tried on two practice ledgers, with a daemon of this build and one of the build before, which writes only the shared key as run 4's does.

Still open: the ledger records the app and the command line both as `USER` (B-72); agents and MCP clients need their own keys and tiers (Phases 6 and 7); every key can be read by the account that runs the daemon.

## 14. Follow-up on 2026-12-14: the app's stop button (D-112)

| Before | After |
| --- | --- |
| `[KILL]` said that it stopped nothing | It opens a confirmation; `HALT` and Enter halt trading through the daemon |
| — | A stray key, a key held down or Enter alone does not pass; Esc says nothing stopped |
| — | The answer is the daemon's: set, refused, not reached, or unknown when nobody answered; each failure names the shell command first |
| The app's key could only read | It may read and stop trading (`halt`, `flatten`); clearing the switch and every other change stay with the command line |
| A halt from the app could not be told from the command line's | The ledger records the reason `app`, and the daemon's log the caller |

Nine of eleven new or rewritten tests failed first; the other two keep a session without a daemon as it was and place the box on screen. After: 2,320 tests passed, 10 skipped. Formatting, lint, parity, doc tests, `cargo deny` and `cargo audit`: exit 0. Tried in the real app on a practice ledger, with a daemon that answered, one that stopped during the session, and none.
