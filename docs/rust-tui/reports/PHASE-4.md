# Phase 4 gate report: TUI v1

| Field | Value |
| --- | --- |
| Phase | P4 — TUI v1 |
| Branch | `phase-4/tui-v1`, stacked on `phase-3/quant-parity 965015f` → `phase-2/market-data 7bee369` → `main e431f17` |
| Commits | `8b2bb83..df6b29b`: 32 commits before this report revision (30 Phase 4, plus `7748d9e`/`081c60f`, which are Phase 2 soak work, D-026). The P4.1 closeout is `e81e4d0` (B-18, D-029) and `df6b29b` (B-21) |
| Dates | 2026-12-06 → 2026-12-07. Workspace gate on `a2ee190` 12:46–13:14Z; P4.1 re-run on the closeout tree 13:48–13:59Z |
| Result | **ACCEPTED WITH CAVEATS by the human in chat on 2026-12-07** (D-030). The caveats are (1) the literal cold start is unproven: the app starts in about 23 ms warm, but a first launch on this host takes 1082 ms (B-22); and (2) snapshots are unverified on Linux and macOS. GitHub Actions created no runs (H-08), and the human chose to skip that check for now. Two of the four exit criteria are met: render p99 on the busiest loaded layout, and keyboard-only operation. `cargo deny` and `cargo audit` stay red on two serde_json advisories until the approved post-soak update (H-07). Eight ROADMAP deliverables are deferred by D-028 and not counted as done (§5). The branch stays unmerged until the Phase 2 soak gate closes |

Every number below comes from a real run on this Windows 11 host. Linux and macOS have never been exercised. The startup numbers were measured on the release build from 12:31Z (see `HANDOFF-2026-12-07.md` §3.3). That binary predates the P4.1 commits, which did not change the `--plain` path. The render numbers in §1 come from the P4.1 tree.

## 1. Exit criteria

| Criterion (ROADMAP §4, Phase 4) | Evidence (command and result) | Pass |
| --- | --- | --- |
| Cold start under 300 ms | Release `algopal.exe` (54,838,784 bytes, built 2026-12-07 12:31Z), ten runs of `algopal --plain`: `1082.4, 25.2, 24.3, 25.2, 23.2, 21.5, 21.9, 26.7, 21.8, 23.4` ms. Warm median **23.4 ms** (min 21.5, max 26.7). First launch **1082.4 ms**. A copy of the same bytes under a never-executed file name (already in the OS file cache, so no disk read) took **647.3 ms** on its first run and 21.3 / 20.7 ms on the next two. So about 625 ms of the first launch is Windows first-execution image work (loader, image verification, on-access scan) and about 435 ms is reading 55 MB from disk. `--plain` prints one linear frame and exits, so this times process start, state setup and the plain renderer. It does not time alternate-screen entry | ⚠️ **Unproven as written.** The application starts in about 23 ms. A literal cold first launch on this host takes 1082 ms. The budget has not been redefined |
| Frame render under 4 ms p99 at 200×60 | `cargo run --release -p ap-tui --example render_budget` (`df6b29b`): 1,000 frames per scenario through `TestBackend`, run three times. **Five-pane Markets** with the last 500 bars of the frozen `btc_1h` dataset (real Hyperliquid candles) in the watchlist and full chart: p99 **1.579 / 1.803 / 1.635 ms** (p50 1.04–1.10, max 1.86–3.50). **Research** with a real `ema_crossover` replay over all 3,000 bars plus the strategy lab: p99 **1.024 / 1.042 / 0.968 ms**. The empty default frame: p99 0.691 / 0.754 / 0.745 ms. Five panes is the busiest layout the TUI ships. The `algopal-tui` skill's "6 panes" has no default layout to measure | ✅ **Met.** The busiest loaded layout has more than 2× headroom. `TestBackend` is slower than a real terminal backend, but it does not include terminal I/O |
| Every Markets and Research action works by keyboard only | **Markets:** `Enter` on the focused watchlist row or `:candles <symbol> [--tf] [--limit] [--provider]` loads stored history (D-029). `↑/↓` selects a row, `PgUp/PgDn` pans the chart, and `h/j/k/l`/`Tab`/`z`/`s` handle focus and tiling. **Research:** `:backtest …`, `:strategy <id>` and the `Ctrl+K` palette. `candles_flow.rs` drives `KeyEvent` → `normal_mode_action` → reducer → effect for the Markets path, and `runtime.rs`, `keymap.rs`, `palette.rs`, `tiling.rs`, `research.rs` and `effects.rs` cover the rest. A real-store smoke (`local_history_store_loads_the_first_watchlist_symbol`, run on demand) turned `Enter` into a read of **462 BTC/USD 1h bars from Coinbase, 2026-11-16T18:00Z .. 2026-12-05T23:00Z**, with strictly increasing open times and only closed bars | ✅ **Met for every action the workspaces have.** Order Book, News and Calendar have no data source, because `ApiClient` has no book, news or calendar method. They have no actions to reach, and they stay empty states (§5) |
| Snapshot tests green on all three OSes | 22 `insta` snapshots (80×24 and 200×60) pass on Windows with `INSTA_UPDATE=no` (`snapshot_test` 17/17). With approval, `phase-2/market-data`, `phase-3/quant-parity` and `phase-4/tui-v1` were pushed to `origin` (`phase-4` twice, the second time at `df6b29b`). `rust-ci.yml` triggers on `push: [main, "phase-*/**"]`, but the repository shows **0 workflow runs**. Nine third-party apps created check suites for the pushed commit; GitHub Actions created none (H-08) | ❌ **Unverified.** Windows only |

Additional checks that are not ROADMAP exit criteria:

- **No live trading paths.** The workspace defines no `live` feature, and Phase 4 added no order, venue or credential path. `InProcessClient` does no network I/O and holds no credentials (`crates/ap-tui/src/client.rs:7`). ✅
- **Bare invocation.** `crates/ap-cli/src/main.rs` passes a no-subcommand invocation to `ap_tui::run`, and `--plain` prints one linear frame. `ap-cli` 102/102 passed. ✅

### 1.1 Always-on check suite

Environment: `. .\scripts\dev\cargo-env.ps1` (MSVC 14.51, SDK 10.0.26100.0, `CARGO_TARGET_DIR=C:/Users/samue/.cargo-target/algopal`, `CARGO_BUILD_JOBS=4`), `INSTA_UPDATE=no`, one cargo invocation at a time. The 24 h soak (pid 17924) was alive at every step boundary.

| Command | `a2ee190` (gate) | P4.1 tree (`e81e4d0` + `df6b29b`) | Pass |
| --- | --- | --- | --- |
| `cargo fmt --all --check` | exit 0 | exit 0 | ✅ |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit 0, 9m54s (including a fresh DuckDB build for the check shape) | exit 0, 30 s | ✅ |
| `cargo nextest run --workspace --no-fail-fast` | **1248 run, 1248 passed, 6 skipped** | **1260 run, 1260 passed, 7 skipped** (+12 tests, +1 on-demand smoke) | ✅ |
| `cargo deny check` | exit 1: `advisories FAILED, bans ok, licenses ok, sources ok` | not re-run (lockfile unchanged) | ❌ |
| `cargo audit` | exit 1: **2 vulnerabilities** in `serde_json 1.0.154`. RUSTSEC-2026-0649 (*Deserializing RawValue from Map skips JSON validation*) and RUSTSEC-2026-0650 (*Parsing Value from untrusted input can overflow stack*), both published 2026-12-06 and patched in `>= 1.0.157`. 1 allowed warning (`chrono 0.4.45` unmaintained) | not re-run (lockfile unchanged) | ❌ |

On the P4.1 tree, the first `nextest` run failed exactly the three snapshot tests whose text changed. Seven snapshot lines changed: two help rows, the wide watchlist hint and the empty-chart hint. All were read line by line, then regenerated, and the full suite passed with `INSTA_UPDATE=no`. The pre-fix baseline on the Phase 4 tree was 1247 run / 1242 passed / 5 failed / 6 skipped, fixed in `733166a`.

Per-crate passes at `a2ee190`: `ap-api` 6, `ap-backtest` 110, `ap-cli` 102, `ap-config` 51, `ap-core` 82, `ap-data` 287, `ap-indicators` 79, `ap-strategy` 276, `ap-tui` 255. P4.1 adds 12 `ap-tui` tests: 9 in `tests/candles_flow.rs` and 3 command-line unit tests.

The quant parity suite (461/461 at the Phase 3 gate) was **not** re-run. No quant crate or fixture changed between `phase-3/quant-parity` and this tree; the only `ap-data` change is `examples/soak.rs`. If the serde_json fix (H-07) lands, parity must be re-run, because D-017 depends on serde_json's `float_roundtrip` parsing.

## 2. What was built

- **`ap-api`**: an object-safe `ApiClient` trait with `health`, `candles`, `strategies`, `strategy` and `run_backtest`, plus serializable request/response/error types. `InProcessClient` (`crates/ap-tui/src/client.rs`) calls `ap-data` and `ap-backtest` directly until the Phase 5 daemon exists. When a request names no venue, it keeps one stored venue per series (D-029).
- **Shell** (`state.rs`, `action.rs`, `reduce.rs`, `event.rs`, `app.rs`): a pure Elm reducer that returns effects. Effects run off the render path, and redraw happens only when state is dirty, capped at 30 fps. There is a panic hook with idempotent terminal restore, and Ctrl+C / SIGTERM handling. The status clock and toast expiry tick once per wall-clock second; before P4.1 they never ticked.
- **Layout** (`layout.rs`, `keymap.rs`): an integer per-mille split tree with tabs, focus, zoom, swap, move, keyboard and mouse resize. Render and hit-testing share one geometry. A vim-style default keymap, `keymap.toml` overrides with typed conflict errors, and mouse focus, scroll and drag.
- **Chrome** (`widgets/status.rs`, `toast.rs`, `help.rs`): a status bar with drop priorities; an always-visible `PAPER` badge; feed and API health; `EQ —` / `RISK —` / `AGENTS —` placeholders until P5/P6; toasts; and a scrollable `F1`/`?` help overlay.
- **Palette and command line** (`palette.rs`, `cmdline.rs`): a `Ctrl+K` fuzzy palette (`nucleo-matcher`) with workspaces, panes, actions and all 14 strategies. The `:` line implements the executable CLI subset locally (D-024), now including `:candles` (D-029).
- **Widgets** (`widgets/`): ASCII candle, Heikin-Ashi, line and area chart; equity and drawdown curves; sparkline; density gauge; spark tape; telemetry card; compact block clock; and the price visualizer. All **17/17** frozen `render/` fixtures match cell for cell.
- **Markets** (`workspaces/markets.rs`): five panes (Watchlist, Chart, Order Book, News, Calendar). The watchlist uses the D-027 width tiers, and `Enter` loads the selected symbol's history into the watchlist row and the chart. The order book is a schematic L2 ladder. News and Calendar are deterministic empty states.
- **Research** (`workspaces/research.rs`): a backtest runner driven by `:backtest`, a report (metrics, equity, drawdown), a strategy-lab preview, and single-ellipsis elision for narrow panes.
- **Themes** (`theme.rs`, `themes/*.toml`): the eight web palettes, truecolor → 256 → 16 degradation, a full-frame `NO_COLOR` pass, a linear `--plain` renderer, and image-protocol **detection**.
- **CLI** (`crates/ap-cli/src/main.rs`): bare `algopal` runs `ap_tui::run` with an `InProcessClient`, and `--plain` prints one linear frame (D-025).
- **Tests**: 267 `ap-tui` tests (plus one on-demand real-store smoke), covering reducer, effects, keymap, tiling, mouse, palette, theme, render parity, the keyboard data path, the client venue rule over a real on-disk store, and 22 snapshots at both reference sizes.

## 3. Quality metrics

- Workspace: **1260 / 1260 passed, 7 skipped**: 6 ignored live-network smokes and 1 on-demand local-history smoke, which passed when run.
- Render parity: 17 / 17 `render/` fixtures. Snapshots: 22.
- fmt and clippy are clean (workspace, all targets, `-D warnings`). **deny and audit fail** on the serde_json advisories.
- Release render p99 at 200×60: Markets loaded 1.58–1.80 ms, Research loaded 0.97–1.04 ms, empty default 0.69–0.75 ms (three runs). Earlier single runs of the empty default measured 0.499 ms and 0.993 ms, so sub-millisecond p99 is noisy on this host while the soak and other load run.
- Release startup: warm median 23.4 ms; first launch 1082.4 ms; first execution of the cached bytes under a new name 647.3 ms.
- Coverage was not measured.

## 4. Decisions made (D-NNN)

| ID | Decision | Reason |
| --- | --- | --- |
| D-024 | The TUI `:` line implements the executable CLI subset locally instead of linking `ap-cli` | `ap-cli` depends on `ap-tui` for bare invocation, so the reverse dependency would be a cycle |
| D-025 | Bare `algopal` runs `ap_tui::run` with an `InProcessClient`. `--plain` prints one linear frame and exits | Launches the real TUI with no arguments, without duplicating the shell in `ap-cli` |
| D-027 | The Markets watchlist uses four width tiers and a legend that wraps to two lines | At 80×24 the change column and both direction signs must stay visible |
| D-028 | **Approved in chat.** The execution-log formatter and strategy-manager table move to P5b. The DSL editor, optimization heatmap and walk-forward/CPCV views move to P5b ("Research v2"). Braille/half-block charts, image rendering and the 5-row clock move to P9. None counts as done | Their data arrives with the OMS and bots, or their backends already exist; building them now would add empty panes |
| D-029 | One stored venue per history series (Coinbase when present, else the first `ProviderId`; the `algopal backtest` rule). `:candles` mirrors `algopal candles` over the local store. Watchlist `Enter` loads 500 × 1h bars ending at a shell-injected `now`. The shell ticks the clock and toasts once per second | This host stores BTC/USD 1h from two venues. Before this, nothing in the shipped app loaded data, set the clock or expired a toast |
| D-026 | (Phase 2, committed on this branch as `7748d9e`/`081c60f`) soak harness v2 and its pre-registered pass criteria | Must be cherry-picked to `phase-2/market-data` before that branch merges |

## 5. Deviations from the plan

ROADMAP Phase 4 deliverables, audited against the P4.1 tree:

| Deliverable | Status |
| --- | --- |
| App shell: reducer, tiling, focus, keymaps + `keymap.toml`, mouse | Built |
| Status bar, toasts, help overlay | Built. Equity, risk and agents are placeholders by design until P5/P6 |
| Palette and `:` line "sharing the CLI parser", all 14 strategies | Built, but the parser is a **local reimplementation** of the executable subset, not shared (D-024). `--wf`/`--cpcv` remain CLI-only |
| Widgets: chart "(braille and half-block)", sparklines, gauges, telemetry, block clock, execution-log formatter, strategy-manager table | **Partial; the rest deferred by D-028.** The chart is ASCII block art only. The execution-log formatter and the strategy-manager table were **not ported**, even though an earlier version of this report listed them as built. Only the compact block clock exists |
| Markets: watchlist, chart, order-book ladder, news, calendar | **Watchlist and chart load stored history** (D-029). **Order Book, News and Calendar have no data source**: `ApiClient` has no book, news or calendar method, and the order book is a labelled schematic (`L2 placeholder`). Those methods belong to the Phase 5 `ap-api` work |
| Research: runner + report, DSL editor, optimization heatmap, walk-forward/CPCV views | **Partial; the rest deferred by D-028.** Runner, report and strategy-lab preview are built. There is no DSL editor (`Editor empty · YAML v1`), no heatmap, and no WF/CPCV view (`Optimizer not run` / `Walk-forward not run`) |
| Themes: 8 TOML themes, `NO_COLOR`, `--plain` | Built |
| Optional `ratatui-image` rendering with fallback | **Detection only**; rendering is deferred to P9 by D-028 |
| Tests: reducer tests, `TestBackend` + `insta` for every pane at both sizes | Built for every pane in the default layouts. The Execution, Intelligence and Governance snapshots capture placeholder bodies |

Other deviations, stated plainly:

1. **Execution, Intelligence and Governance are placeholders.** Their panes render the generic `pane placeholder` body (`crates/ap-tui/src/render.rs:154-162`). These workspaces are Phase 5 deliverables in the ROADMAP. It still means three of the five workspaces a user can switch to are empty.
2. **The cold start criterion is unproven as written** (§1). The fresh-name experiment points to Windows first-execution image work, not application startup. Testing that needs a Defender/on-access-scan exclusion, which is a host security decision for the human.
3. **Snapshots are self-snapshots.** They prove layout stability on Windows; golden parity is limited to the 17 `render/` primitive fixtures.
4. **Linux and macOS are unverified.** The branches are pushed, but CI has never run (H-08).
5. **Coinbase wins even when another venue may be fresher.** On this host Coinbase BTC/USD 1h ends 2026-12-05T23:00Z, so `Enter` shows 462 of the requested 500 bars, while the Hyperliquid series in the store may be more recent. This is the documented `algopal backtest` rule (D-016/D-029). A freshness-based rule is a product decision (B-23).

## 6. Known issues and risks

| Issue | Impact | Proposed handling |
| --- | --- | --- |
| **H-07: serde_json 1.0.154 advisories** RUSTSEC-2026-0649 / -0650 | `cargo deny` and `cargo audit` are red on all four branches; every `Cargo.lock` pins 1.0.154. The graph enables only serde_json's `default`, `std` and `float_roundtrip` features. Both advisories go through the `$serde_json::private::RawValue` token, which I expect is handled only under the `raw_value` feature, so they are probably unreachable here. **No test has verified that** | Approved plan: `cargo update -p serde_json` to ≥ 1.0.157 **after the soak ends**. `libduckdb-sys` builds with serde_json, so this means fresh DuckDB C++ builds for each shape, then a parity re-run for D-017 |
| **H-08: GitHub Actions does not run** | Pushing `phase-*/**` branches produced **0 workflow runs** and no Actions check suite. Checked read-only through the API: Actions is enabled for the repository (`enabled: true`, `allowed_actions: all`), the repository is public and not archived, both workflow files exist on the pushed `phase-4/tui-v1`, both parse as valid YAML, and their `push` filter `[main, "phase-*/**"]` matches the branch. The Actions API still lists **0 workflows** and **0 runs**. githubstatus.com reported Actions operational at the time. Without CI, the three-OS criterion cannot be checked | The human should check the repository's Actions tab, and the account's Actions, billing and spending-limit status. The agent cannot change those settings |
| Cold start as written | The 300 ms budget is not met on a literal first launch (1082 ms), which is mostly Windows first-execution work on a 55 MB image | Accept as a named caveat. The lasting fix is a smaller binary; bundled DuckDB is probably most of the 55 MB, but that has not been measured. Proposed as a P9 item (B-22) |
| B-15 / B-19: ratio-only geometry | At 200×60, Markets gives the chart the least space, and Research squeezes the equity/drawdown curves into a 73-column Report pane while the Backtest pane uses about 17 of its 56 rows | Content-sized min/max splits in the layout engine |
| B-20: deferred deliverables | Listed in §5 | Scheduled by D-028 |
| B-12: `LNK1318` on `cargo build --workspace --all-targets` | That exact command can fail on this host while linking the `ap-data` test binary. clippy all-targets and nextest are green | Unchanged |
| B-10 / B-17: host build limits | Default parallelism exhausts commit charge. These runs used `CARGO_BUILD_JOBS=4`; free RAM dropped to 0.4 GB during linking | Keep jobs at 4, one cargo invocation at a time |
| Phase 2 coupling | `phase-4` is stacked on `phase-2`, whose gate waits on the soak (ends about 2026-12-08T09:43Z). `7748d9e` must be cherry-picked to `phase-2/market-data` first (D-026) | Approved plan: wait for the soak, then merge 2 → 3 → 4 in one sitting |

## 7. Needs from the human

Decided in chat on 2026-12-07:

- The phase branches were pushed, and P4.1 is done.
- Merge after the soak, and update serde_json after the soak.
- **Gate verdict: accepted with the two caveats above.**
- **H-08 skipped for now**: three-OS verification is deferred.
- Phase 5 starts now, stacked on `phase-4/tui-v1` (D-030).

Still optional: whether to test the cold-start hypothesis with a Defender exclusion for `C:\Users\samue\.cargo-target\algopal\release`.

## 8. Next phase

Phase 5 (engine, OMS, risk, bots, daemon) was approved to start on 2026-12-07, stacked on this branch (D-030). Its board is in PROGRESS.md. The planned split:

| ID | Goal | Depends on | Owner |
| --- | --- | --- | --- |
| P5a-T00 | Read ROADMAP P5, TARGET_ARCHITECTURE §6.2/§6.7, AUDIT_REPORT and the 16 web risk checks; finalize the board; branch `phase-5/engine-oms-risk` | P4 approval | lead |
| P5a | `ap-store` (hash-chained events, UPDATE/DELETE triggers, projections, snapshots, migrations, `audit verify`, signed export) | T00 | subagent + reviewer |
| P5a | `ap-risk` (16 checks, per-account-timezone day roll with `DayRolled`, leverage/margin/liquidation, per-bot/agent budgets, kill-switch levels) | T00 | subagent + reviewer |
| P5a | `ap-oms` (state machine, intent → confirm with 120 s TTL, `ExecutionVenue`, paper venue v2, brackets/OCO, TWAP, sub-accounts) | store, risk | subagent + reviewer |
| P5b | `ap-engine`, alerts + notifiers, `ap-api` JSON-RPC IPC with book/news/calendar methods, daemon, TUI Execution/Intelligence/Governance with the execution-log and strategy-manager ports, Research v2 (D-028), `import web-sqlite` | P5a | subagents |
| P5 exit | 7-day paper run with 5 bots, zero ledger-invariant violations, `audit verify`, kill/restart loses nothing, backtest-vs-paper divergence inside tolerance | all | lead |

## Appendix: archived task board

| ID | Task | Depends on | Owner | Status |
| --- | --- | --- | --- | --- |
| P4-T00 | `ApiClient`/`InProcessClient`, app state tree, dependencies, renderable shell | — | subagent | done |
| P4-T01 | Elm reducer, action/effect loop, crossterm event stream, panic/terminal restore | T00 | subagent | done |
| P4-T02 | Tiling layout, focus, zoom/swap, vim keymap + `keymap.toml`, mouse | T01 | subagent | done |
| P4-T03 | Status bar, toasts, help overlay (`F1`), mode badge | T02 | subagent | done |
| P4-T04 | `Ctrl+K` palette (`nucleo`) and `:` command line sharing the CLI grammar | T02 | subagent | done |
| P4-T05 | Port chart/gauge/clock/price/spark/telemetry widgets with `render/` parity | T01 | subagent | done |
| P4-T06 | Markets workspace: watchlist, chart, ladder, news, calendar | T03–T05 | subagent | done (data path added in T11) |
| P4-T07 | Research workspace: backtest runner/report, DSL editor, optimization/WF views | T03–T05 | subagent | done (runner/report; rest deferred by D-028) |
| P4-T08 | 8 themes, `NO_COLOR`, `--plain`, optional image protocol fallback | T03 | subagent | done (image detection only) |
| P4-T09 | Reducer tests + `TestBackend`/`insta` snapshots at 80×24 and 200×60 | T06–T08 | subagent | done (B-13/B-14 closed in `733166a`) |
| P4-T10 | CLI bare invocation, cold-start/render budgets, exit gate/report | all | lead | done; gate CONDITIONAL |
| P4-T11 | P4.1 closeout: keyboard data path and venue rule (B-18, D-029), loaded render probe (B-21), deferral decision (D-028) | T10 | lead | done (`e81e4d0`, `df6b29b`) |
