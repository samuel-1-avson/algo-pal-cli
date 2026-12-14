# Algo Pal: Stage 2 results, steps 11 to 13

Continues [the results of steps 1 to 10](STAGE-2-RESULTS-2026-12-13.md). Scope: steps 11 to 13 of the plan in [the independent audit](INDEPENDENT_AUDIT_2026-12-13.md), section 11. Base commit `092777d`, branch `phase-5/engine-oms-risk`. Live trading stayed disabled, no credentials were used, and every order was a local paper order.

## 1. Result

| | |
| --- | --- |
| Fully fixed | AP-010, AP-014, AP-016, AP-020 |
| Partly fixed, as planned | AP-019: reading positions, orders and fills, and canceling an order. Budgets, policy changes, deposits, reset, scheduler and snapshots stay open |
| Still open from the audit | AP-022 to AP-025, AP-027 to AP-031, and the rest of AP-011 and AP-012 |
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
- **A restarted bot starts blind (AP-014, B-66).** It needs up to 50 new bars before it can decide, so a restart during the 7-day run will show up as a difference from the backtest.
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

Worth doing before the 7-day run, though not required by the plan: fill a bot's window from stored history at start (B-66), because a single restart otherwise costs each bot up to 50 bars.
