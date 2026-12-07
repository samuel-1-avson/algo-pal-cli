# Phase 4 gate report: TUI v1

| Field | Value |
| --- | --- |
| Phase | P4 — TUI v1 |
| Branch | `phase-4/tui-v1`, stacked on `phase-3/quant-parity 965015f` → `phase-2/market-data 7bee369` → `main e431f17` |
| Commits | `8b2bb83..a2ee190`: 28 commits before this report (26 Phase 4, plus `7748d9e`/`081c60f`, which are Phase 2 soak work, D-026) |
| Dates | 2026-12-06 → 2026-12-07 (workspace gate re-run 2026-12-07 12:46–13:14Z on `a2ee190`) |
| Result | **CONDITIONAL. Not a pass.** Of the four exit criteria, one is met (render p99, measured on the default frame only). Cold start is unproven as written, keyboard-only is partial, and three-OS snapshots are unverified. `cargo deny` and `cargo audit` fail on two serde_json advisories published 2026-12-06. Several ROADMAP deliverables were not built (§5). |

Nothing has been pushed or merged. Every number below comes from a real run on this Windows 11 host. Linux and macOS have never been exercised. The release startup and render numbers were measured on 2026-12-07 at about 12:35Z on the release build from 12:31Z (see `HANDOFF-2026-12-07.md` §3.3). The workspace check suite in §1.1 was run in this session.

## 1. Exit criteria

| Criterion (ROADMAP §4, Phase 4) | Evidence (command and result) | Pass |
| --- | --- | --- |
| Cold start under 300 ms | Release `algopal.exe` (54,838,784 bytes, built 2026-12-07 12:31Z), ten runs of `algopal --plain`: `1082.4, 25.2, 24.3, 25.2, 23.2, 21.5, 21.9, 26.7, 21.8, 23.4` ms. Warm median **23.4 ms** (min 21.5, max 26.7). First launch **1082.4 ms**. A copy of the same bytes under a never-executed file name (already in the OS file cache, so no disk read) took **647.3 ms** on its first run and 21.3 / 20.7 ms on the next two. So about 625 ms of the first launch is Windows first-execution image work (loader, image verification, on-access scan) and about 435 ms is reading 55 MB from disk. `--plain` prints one linear frame and exits, so this times process start, state setup and the plain renderer. It does not time alternate-screen entry | ⚠️ **Unproven as written.** The application starts in about 23 ms. A literal cold first launch on this host takes 1082 ms. The budget has not been redefined |
| Frame render under 4 ms p99 at 200×60 | Release `cargo run --release -p ap-tui --example render_budget`: `init_ms=0.016 p50_ms=0.447 p99_ms=0.993 max_ms=1.994 mean_ms=0.455` over 1,000 frames through `TestBackend`. **Scope:** the example renders `AppState::new()` (`crates/ap-tui/examples/render_budget.rs:26`), which is the default **Research workspace with three empty panes**. The handoff said this was the five-pane Markets layout. It was not. No populated or busiest layout has been measured (`algopal-tui` §2 sets the budget at 6 panes) | ✅ **Met for the default empty frame only** (4× headroom). Busiest-layout proof is missing (B-21) |
| Every Markets and Research action works by keyboard only | **Research:** `:backtest --strategy … --symbol … --tf … --from …`, `:strategy <id>`, the `Ctrl+K` palette, focus (`h/j/k/l`, `Tab`), scroll (`PgUp/PgDn`) and zoom/swap all have key paths. They are tested through `KeyEvent` → keymap → reducer (`runtime.rs`, `keymap.rs`, `palette.rs`, `tiling.rs`) and at the reducer level (`research.rs`, `effects.rs`). **Markets:** focus, scroll and row selection (`↑/↓`) are bound. **However**, no key, palette entry, `:` verb or startup effect ever emits `Action::LoadCandles`, and only tests do. So in the shipped binary the watchlist and chart can never show data. `ApiClient` (`crates/ap-api/src/client.rs`) has no book, news or calendar method, so Order Book, News and Calendar are always empty states (B-18) | ⚠️ **Partial.** Every action that exists can be reached by keyboard. The core Markets action, loading a symbol, does not exist |
| Snapshot tests green on all three OSes | 22 `insta` snapshots (`crates/ap-tui/snapshots/`, 80×24 and 200×60) pass on Windows with `INSTA_UPDATE=no` (`snapshot_test` 17/17). Nothing has been pushed, so the Ubuntu and macOS CI cells have never run | ❌ **Unverified.** Windows only |

Additional checks that are not ROADMAP exit criteria:

- **No live trading paths.** The workspace defines no `live` feature, and Phase 4 added no order, venue or credential path. `InProcessClient` does no network I/O and holds no credentials (`crates/ap-tui/src/client.rs:7`). ✅
- **Bare invocation.** `crates/ap-cli/src/main.rs` passes a no-subcommand invocation to `ap_tui::run`, and `--plain` prints one linear frame. `ap-cli` 102/102 passed. ✅

### 1.1 Always-on check suite (workspace gate on `a2ee190`)

Environment: `. .\scripts\dev\cargo-env.ps1` (MSVC 14.51, SDK 10.0.26100.0, `CARGO_TARGET_DIR=C:/Users/samue/.cargo-target/algopal`, `CARGO_BUILD_JOBS=4`), `INSTA_UPDATE=no`, one cargo invocation at a time. The 24 h soak (pid 17924) was alive at every step boundary.

| Command | Result | Pass |
| --- | --- | --- |
| `cargo fmt --all --check` | exit 0, no output (6 s) | ✅ |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit 0, zero diagnostics, `Finished dev profile in 9m 54s`. This included a fresh bundled-DuckDB C++ build for the check shape, as the handoff predicted | ✅ |
| `cargo nextest run --workspace --no-fail-fast` | **1248 tests run: 1248 passed, 6 skipped** across 72 binaries. Test time 29.3 s; 17.1 min including the test-profile build. The pre-fix baseline was 1247 run / 1242 passed / 5 failed / 6 skipped. `733166a` fixed all five and added one 20-column regression test | ✅ |
| `cargo deny check` | exit 1: `advisories FAILED, bans ok, licenses ok, sources ok` | ❌ |
| `cargo audit` | exit 1: **2 vulnerabilities**. `serde_json 1.0.154` has RUSTSEC-2026-0649 (*Deserializing RawValue from Map skips JSON validation*) and RUSTSEC-2026-0650 (*Parsing Value from untrusted input can overflow stack*, denial of service). Both were published 2026-12-06 and are patched in `>= 1.0.157`. There is also 1 allowed warning (`chrono 0.4.45` unmaintained, RUSTSEC-2026-0543) | ❌ |

Per-crate nextest passes: `ap-api` 6, `ap-backtest` 110, `ap-cli` 102, `ap-config` 51, `ap-core` 82, `ap-data` 287, `ap-indicators` 79, `ap-strategy` 276, `ap-tui` 255 (19 binaries). These sum to 1248.

The quant parity suite (`cargo nextest run -p ap-testkit --features parity`, 461/461 at the Phase 3 gate) was **not** re-run. No quant crate or fixture changed between `phase-3/quant-parity` and `a2ee190`: `git diff --stat` over `ap-core`, `ap-indicators`, `ap-strategy`, `ap-backtest`, `ap-testkit` and `fixtures/` is empty, and the only `ap-data` change is `examples/soak.rs`. If the serde_json fix in §6 lands, parity must be re-run, because D-017 depends on serde_json's `float_roundtrip` parsing.

## 2. What was built

- **`ap-api`**: an object-safe `ApiClient` trait with `health`, `candles`, `strategies`, `strategy` and `run_backtest`, plus serializable request/response/error types (`crates/ap-api/src/`). `InProcessClient` (`crates/ap-tui/src/client.rs`) calls `ap-data` and `ap-backtest` directly until the Phase 5 daemon exists.
- **Shell** (`state.rs`, `action.rs`, `reduce.rs`, `event.rs`, `app.rs`): a pure Elm reducer that returns effects. Effects run off the render path. Redraw happens only when state is dirty, capped at 30 fps. A panic hook plus idempotent terminal restore, and Ctrl+C / SIGTERM handling.
- **Layout** (`layout.rs`, `keymap.rs`): an integer per-mille split tree with tabs, focus, zoom, swap, move, keyboard and mouse resize, and one geometry shared by render and hit-testing. `five_pane_default` is used for Markets. Vim-style default keymap, `keymap.toml` overrides with typed conflict errors, and mouse focus, scroll and drag.
- **Chrome** (`widgets/status.rs`, `toast.rs`, `help.rs`): a status bar with drop priorities and the clock pinned right; an always-visible `PAPER` badge; feed and API health; `EQ —` / `RISK —` / `AGENTS —` placeholders until P5/P6; toasts; and a scrollable `F1`/`?` help overlay.
- **Palette and command line** (`palette.rs`, `cmdline.rs`): a `Ctrl+K` fuzzy palette (`nucleo-matcher`) with workspaces, panes, actions and all 14 strategies. The `:` line implements the executable CLI subset locally (D-024).
- **Widgets** (`widgets/`): ASCII candle, Heikin-Ashi, line and area chart; equity and drawdown curves; sparkline; density gauge; spark tape; telemetry card; compact block clock; and the price visualizer. All **17/17** frozen `render/` fixtures match cell for cell (`render_parity`, 18 tests).
- **Markets** (`workspaces/markets.rs`): five panes (Watchlist, Chart, Order Book, News, Calendar). The watchlist has the D-027 width tiers and only ever shows changes from loaded candles; it never fabricates quotes. The chart has compact and full paths. The order book is a schematic L2 ladder, and News and Calendar are deterministic empty states.
- **Research** (`workspaces/research.rs`): a backtest runner driven by `:backtest`, a report (metrics, equity, drawdown), a strategy-lab preview of a built-in strategy's rules, and single-ellipsis elision for narrow panes.
- **Themes** (`theme.rs`, `themes/*.toml`): the eight web palettes with semantic roles, truecolor → 256 → 16 degradation, a full-frame `NO_COLOR` pass, a linear `--plain` renderer, and image-protocol **detection**.
- **CLI** (`crates/ap-cli/src/main.rs`): bare `algopal` runs `ap_tui::run` with an `InProcessClient`, and `--plain` prints one linear frame (D-025).
- **Tests**: 255 `ap-tui` tests, including reducer, effects, keymap, tiling, mouse, palette, theme, render parity and 22 snapshots at both reference sizes.

## 3. Quality metrics

- Workspace: **1248 / 1248 passed, 6 skipped** (ignored live-network smokes). `ap-tui` 255 / 255. `ap-cli` 102 / 102.
- Render parity: 17 / 17 `render/` fixtures. Snapshots: 22, covering every workspace's default layout, palette, command line, help, status/toasts and loaded Markets/Research states at 80×24 and 200×60.
- fmt and clippy are clean (workspace, all targets, `-D warnings`). **deny and audit fail** on the serde_json advisories (§1.1).
- Release render: p50 0.447 / p99 0.993 / max 1.994 ms (default frame, `TestBackend`). The P4-T10 build measured p99 0.499 ms on the same default frame, and this run is about 2× that. Treat sub-millisecond p99 values on this host as noisy: the soak and other load were running.
- Release startup: warm median 23.4 ms; first launch 1082.4 ms; first execution of the cached bytes under a new name 647.3 ms.
- Coverage was not measured.

## 4. Decisions made (D-NNN)

| ID | Decision | Reason |
| --- | --- | --- |
| D-024 | The TUI `:` line implements the executable CLI subset locally instead of linking `ap-cli` | `ap-cli` depends on `ap-tui` for bare invocation, so the reverse dependency would be a cycle |
| D-025 | Bare `algopal` runs `ap_tui::run` with an `InProcessClient`. `--plain` prints one linear frame and exits | Launches the real TUI with no arguments, without duplicating the shell in `ap-cli` |
| D-027 | The Markets watchlist uses four width tiers and a legend that wraps to two lines | At 80×24 the change column and both direction signs must stay visible |
| D-026 | (Phase 2, committed on this branch as `7748d9e`/`081c60f`) soak harness v2 and its pre-registered pass criteria | Must be cherry-picked to `phase-2/market-data` before that branch merges |

## 5. Deviations from the plan

ROADMAP Phase 4 deliverables, audited against the tree at `a2ee190`:

| Deliverable | Status |
| --- | --- |
| App shell: reducer, tiling, focus, keymaps + `keymap.toml`, mouse | Built |
| Status bar, toasts, help overlay | Built. Equity, risk and agents are placeholders by design until P5/P6 |
| Palette and `:` line "sharing the CLI parser", all 14 strategies | Built, but the parser is a **local reimplementation** of the executable subset, not shared (D-024). `--wf`/`--cpcv` remain CLI-only |
| Widgets: chart "(braille and half-block)", sparklines, gauges, telemetry, block clock, **execution-log formatter, strategy-manager table** | **Partial.** The chart is ASCII block art only: **no braille or half-block mode.** **The execution-log formatter and the strategy-manager table were not ported.** `lib/terminal/execution-log.ts`, `execution-log-stream.ts` and `strategy-manager.ts` have no Rust counterpart, even though the previous version of this report listed them as built. Only the compact block clock is ported; the 5-row large clock has no fixture and is not built |
| Markets: watchlist, chart, order-book ladder, news, calendar | **Panes exist; data does not.** No UI path loads candles (B-18). The order book is a labelled schematic (`L2 placeholder`). News and Calendar are empty states. `ApiClient` has no book, news or calendar method |
| Research: runner + report, **DSL editor** (`tui-textarea` + highlighting + inline diagnostics), **optimization heatmap**, **walk-forward/CPCV views** | **Partial.** Runner, report and strategy-lab preview are built. **No DSL editor**: `tui-textarea` is not a dependency, and the Strategy Lab shows `Editor empty · YAML v1` with `Validation not run · preview only`. **No optimization heatmap. No walk-forward or CPCV view**: the report prints `Optimizer not run` and `Walk-forward not run` |
| Themes: 8 TOML themes, `NO_COLOR`, `--plain` | Built |
| Optional `ratatui-image` rendering with fallback | **Detection only** (`theme::detect_image_protocol`). Nothing is drawn as an image, and `ratatui-image` is not a dependency |
| Tests: reducer tests, `TestBackend` + `insta` for every pane at both sizes | Built for every pane in the default layouts. The Execution, Intelligence and Governance snapshots capture placeholder bodies |

Other deviations, stated plainly:

1. **Execution, Intelligence and Governance are placeholders.** Their panes (Order Ticket, Blotter, Positions, …) render the generic `pane placeholder` body (`crates/ap-tui/src/render.rs:154-162`). Only Markets and Research have workspace modules. These workspaces are Phase 5 deliverables in the ROADMAP, so this follows the plan. It does mean three of the five workspaces a user can switch to are empty.
2. **The cold start criterion is unproven as written** (§1). The fresh-name experiment points to Windows first-execution image work, not application startup. Testing that hypothesis needs a Defender/on-access-scan exclusion for the build output directory. That is a host security decision for the human, and the agent has not changed it.
3. **Snapshots are self-snapshots.** The 22 snapshots prove layout stability on Windows. They are not golden-pixel ports of the web UI; golden parity is limited to the 17 `render/` primitive fixtures.
4. **The render budget was measured on the default empty three-pane Research frame**, not on a loaded or busiest layout (B-21).
5. **Linux and macOS are unverified.** CI has never run because nothing is pushed, so every three-OS statement in this phase is Windows-only.

## 6. Known issues and risks

| Issue | Impact | Proposed handling |
| --- | --- | --- |
| **serde_json 1.0.154 advisories** RUSTSEC-2026-0649 / -0650 (H-07) | `cargo deny` and `cargo audit` are red on all four branches, since every `Cargo.lock` pins 1.0.154. The graph enables only serde_json's `default`, `std` and `float_roundtrip` features (`cargo tree -i serde_json -e features`). Both advisories go through the `$serde_json::private::RawValue` token, which I expect is handled only under the `raw_value` feature, so they are probably unreachable here. **No test has verified this** | Needs human approval (H-07). Option A: `cargo update -p serde_json` to ≥ 1.0.157. `libduckdb-sys` has serde_json as a build dependency (per the deny tree), so this forces fresh DuckDB C++ builds for the check, test and release shapes (about 10–30 min each, ~5 GB each), plus a parity re-run for D-017. Option B: a time-boxed `deny.toml`/audit exception with a reason and an expiry date. That weakens a check, so the agent will not do it without approval |
| B-18: Markets has no data path in the shipped TUI | The default Markets workspace never shows prices, a chart, a book, news or a calendar. It is honest (no fabricated data) but not useful | Add a `:candles`/`:symbol` verb and a watchlist `Enter` that emits `LoadCandles`. Add book/news/calendar methods to `ApiClient` (Phase 5 `ap-api` work) |
| B-15 / B-19: ratio-only geometry | At 200×60, Markets gives the chart the least space (B-15). Research gives the Backtest pane about 118×56 for about 17 lines while the equity/drawdown curves are squeezed into a 73-column Report pane (B-19) | Content-sized min/max splits in the layout engine |
| B-20: unbuilt Phase 4 deliverables | Braille/half-block chart, execution-log formatter, strategy-manager table, DSL editor, optimization heatmap, WF/CPCV views and image rendering are not built | Schedule them explicitly (P5b TUI work, or a P4.1). Do not count them as done |
| B-21: render budget scope | p99 is proven only for the default empty frame | Extend `render_budget` with loaded five-pane Markets and loaded Research frames, then re-measure in release |
| B-12: `LNK1318` on `cargo build --workspace --all-targets` | That exact command can fail on this host while linking the `ap-data` test binary. clippy all-targets and nextest are green | Unchanged. Use nextest as the evidence |
| B-10 / B-17: host build limits | Default parallelism exhausts commit charge. This gate ran at `CARGO_BUILD_JOBS=4` with 0.4 GB free RAM and 10.2 GB free commit during linking | Keep jobs at 4. Never run two cargo invocations against the shared target dir |
| Phase 2 coupling | `phase-4` is stacked on `phase-2`, whose gate waits on the soak (ends ~2026-12-08T09:43Z). `7748d9e` must be cherry-picked to `phase-2/market-data` first (D-026) | Merge order is a human decision (§7) |

## 7. Needs from the human

1. **Gate verdict for Phase 4:** approve, reject, or accept with named caveats. The agent recommends not calling it a pass: one of four exit criteria is fully met, and deny/audit are red.
2. **Merge plan** for the stack `main e431f17 → phase-2 7bee369 → phase-3 965015f → phase-4`. Merging `phase-2` needs the finished soak and the `7748d9e` cherry-pick. Merging Phase 3 or Phase 4 earlier means merging Phase 2 with it.
3. **Permission to push.** Without it, nothing has run on Ubuntu or macOS.
4. **H-07:** approve the serde_json patch bump (with the DuckDB rebuilds and a parity re-run), or an exception with an expiry date.
5. Optional: whether to test the cold-start hypothesis with a Defender exclusion for `C:\Users\samue\.cargo-target\algopal\release`. This is a host security setting and the agent will not change it.

## 8. Next phase

Phase 5 (engine, OMS, risk, bots, daemon) does **not** start until the human approves this gate and the Phase 5 board. The planned split, to be finalized only after approval:

| ID | Goal | Depends on | Owner |
| --- | --- | --- | --- |
| P5a-T00 | Read ROADMAP P5, TARGET_ARCHITECTURE §6.2/§6.7, AUDIT_REPORT and the 16 web risk checks; finalize the board; branch `phase-5/engine-oms-risk` | P4 approval | lead |
| P5a | `ap-store` (hash-chained events, UPDATE/DELETE triggers, projections, snapshots, migrations, `audit verify`, signed export) | T00 | subagent + reviewer |
| P5a | `ap-risk` (16 checks, per-account-timezone day roll with `DayRolled`, leverage/margin/liquidation, per-bot/agent budgets, kill-switch levels) | T00 | subagent + reviewer |
| P5a | `ap-oms` (state machine, intent → confirm with 120 s TTL, `ExecutionVenue`, paper venue v2, brackets/OCO, TWAP, sub-accounts) | store, risk | subagent + reviewer |
| P5b | `ap-engine`, alerts + notifiers, `ap-api` JSON-RPC IPC, daemon, TUI Execution/Intelligence/Governance, `import web-sqlite` | P5a | subagents |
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
| P4-T06 | Markets workspace: watchlist, chart, ladder, news, calendar | T03–T05 | subagent | done (no data path: B-18) |
| P4-T07 | Research workspace: backtest runner/report, DSL editor, optimization/WF views | T03–T05 | subagent | done (runner/report only: B-20) |
| P4-T08 | 8 themes, `NO_COLOR`, `--plain`, optional image protocol fallback | T03 | subagent | done (image detection only) |
| P4-T09 | Reducer tests + `TestBackend`/`insta` snapshots at 80×24 and 200×60 | T06–T08 | subagent | done (B-13/B-14 closed in `733166a`) |
| P4-T10 | CLI bare invocation, cold-start/render budgets, exit gate/report | all | lead | done; gate CONDITIONAL |
