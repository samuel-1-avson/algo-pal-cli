# Phase 4 gate report: TUI v1

| Field | Value |
| --- | --- |
| Phase | P4 — TUI v1 |
| Branch | `phase-4/tui-v1` (stacked on `phase-3/quant-parity`) |
| Dates | 2026-12-06 – 2026-12-07 |
| Result | **CONDITIONAL PASS — 252 TUI tests, 22 full-frame snapshots, release render 0.499 ms p99 at 200×60; Markets still lacks its default News/Calendar panes (B-13) and first-launch cold start is 780 ms on this host** |

## 1. Exit criteria

| Criterion (ROADMAP §4) | Evidence | Pass |
| --- | --- | --- |
| Cold start under 300 ms | Release `algopal --plain` launches in **21.8 ms median, 19.3–30.1 ms across 9 warm runs**; the first launch after building was **780 ms** with a cold OS file cache. The TUI's `AppState::new()` plus viewport setup measured **0.024 ms** in release. The 300 ms budget is met with a warm binary cache, but a true cold-cache launch was not proven under 300 ms on this Windows host | ⚠️ |
| Frame under 4 ms p99 at 200×60 | Release example `cargo run --release -p ap-tui --example render_budget`: **p99 0.499 ms**, p50 0.330 ms, max 0.947 ms over 1,000 frames through `TestBackend` (slower than a real terminal) | ✅ |
| Keyboard-only operation | Keymap tests cover focus, tabs, zoom, swap, splits, palette, command line, help, toasts, and quit without a pointer; mouse hit-testing is additive. The full-flow tests drive `KeyEvent`s, not clicks | ✅ |
| Snapshots at 80×24 and 200×60 on three OSes | 22 `insta` snapshots in `crates/ap-tui/snapshots/` cover every workspace, palette, command line, help, status/toast, and loaded-data states. They pass on Windows. Ubuntu/macOS CI has not executed because nothing is pushed; no claim is made for those hosts | ⚠️ |
| No live trading paths | The `live` feature stays off; no order entry or credential path was added. `ap-cli` bare invocation constructs an in-process read-only client over local history | ✅ |
| `ap-cli` bare invocation opens the TUI | `crates/ap-cli/src/main.rs` dispatches no-subcommand invocations to `ap_tui::run` with `InProcessClient`; `--plain` prints a linear snapshot. `ap-cli` integration tests exercise the non-interactive path | ✅ |

## 2. What was built

- `ap-tui` layout engine: deterministic split tree, per-workspace tabs, focus/zoom/swap, keyboard and mouse resize, shared geometry for rendering and hit-testing.
- Foundation widgets: status bar, toasts, help overlay, command palette (`Ctrl+K`), `:` command line, theme resolver with `NO_COLOR`/`--plain` support.
- P4-T05 render primitives: ASCII chart, Heikin-Ashi/line/area modes, equity/drawdown, sparkline, density gauge, telemetry cards, block clock, price visualizer, execution-log and strategy-manager formatters.
- P4-T06 Markets workspace: watchlist (derived from loaded candles only), chart, schematic order book, news/calendar renderers. **B-13:** the default Markets tab still contains only Watchlist/Chart/Order Book; News/Calendar are renderable but not visible until a five-pane layout lands.
- P4-T07 Research workspace: backtest runner, strategy lab empty state, report with metrics, equity and drawdown charts.
- P4-T08 themes and accessibility: eight themes, `NO_COLOR`, `--plain`, tick/health/theme tests.
- P4-T09 snapshot suite: 22 `insta` snapshots at 80×24 and 200×60, reducer tests for the data-backed workspaces, and fixes for the status-bar priority inversion and palette selection scrolling.
- P4-T10 CLI integration: bare `algopal` opens the TUI, `--plain` renders the linear form, phase reports 4, and a release frame probe.

## 3. Quality metrics

- `ap-tui`: **252 tests across 19 binaries, 252 passed** (latest full run with `INSTA_UPDATE=always`); no-fail-fast confirmations pass without snapshot updates.
- `ap-cli`: **102 tests passed** after the T10 changes (one ignored live Kraken smoke remains from Phase 3).
- Release render: **p99 0.499 ms**, p50 0.330 ms, max 0.947 ms at 200×60; debug probe was 9.235 ms p99, which is why the gate uses release.
- Binary cold/warm start: 21.8 ms median warm; 780 ms first run.
- `cargo fmt -p ap-tui -- --check`, `cargo fmt -p ap-cli -- --check`, `cargo clippy -p ap-tui --all-targets -- -D warnings`, and `cargo clippy -p ap-cli --all-targets -- -D warnings` are clean.
- Snapshot review found two real defects (status fields dropped at 80 columns; palette selection could leave the popup); both were fixed before the T09 commit.

## 4. Decisions made (D-NNN)

- **D-024:** the TUI `:` line implements the executable CLI subset locally rather than linking `ap-cli`, avoiding the `ap-cli → ap-tui` cycle that T10 introduces.
- **D-025:** bare `algopal` uses `ap_tui::run` with an `InProcessClient` over the configured history directory; `--plain` prints one linear `render_plain` frame and exits, so scripted/accessibility use does not need a terminal.

## 5. Deviations and gaps

1. **B-13 — Markets five-pane layout:** News and Calendar panes render correctly in isolation but are absent from the default Markets tab. The workspace therefore does not yet show the full Markets surface promised by T06.
2. **B-14 — narrow Research clipping:** at 80×24 some long Report lines are cut at the pane width without an ellipsis (`pre`, `buil`, `drawdow`). The content is correct; presentation needs elision or wrapping.
3. **Cold-start evidence:** the 300 ms budget is met only with a warm binary cache. A first launch after build measured 780 ms on this host. The release binary is 53 MB; no startup-specific optimization was attempted.
4. **Three-OS snapshots:** Windows snapshots are committed and green. Linux/macOS snapshot execution remains unverified until CI is allowed to run remotely.
5. **TUI snapshot parity:** the 22 snapshots are deterministic self-snapshots, not pixel-for-pixel ports of the 17 frozen web `render/` fixtures. The render primitives were ported against those fixtures in T05; the snapshot suite proves layout stability, not golden pixel parity.

## 6. Known issues and risks

- Phase 2's 24-hour soak is still the separate merge gate; Phase 2 remains unmerged.
- B-12 (`LNK1318`) still requires `CARGO_BUILD_JOBS=1` for full DuckDB-linked workspace links on this Windows host.
- The first full release build took 59m26s because DuckDB and Arrow rebuilt from scratch; source-unchanged incremental builds are much faster.
- Markets content is deliberately empty without a loaded feed; it never fabricates quotes. This is correct for Phase 4 but makes the default Markets screen look sparse.

## 7. Needs from the human

1. Approve, reject, or accept-with-caveats the Phase 4 gate. The render and test gates pass; B-13/B-14 and the cold-cache start are the open items.
2. Decide whether B-13 (five-pane Markets) and B-14 (Research elision) must be fixed before Phase 5, or can remain backlog.
3. The Phase 2 soak gate still needs approval after 24 hours; do not merge Phase 2/3/4 until that is decided.
4. Nothing has been pushed or merged. Confirm when you want the stacked branches merged.

## 8. Next phase

Phase 5 (paper-trading loop / strategy lab) is next after the Phase 2 soak gate and this Phase 4 gate. The DSL editor, five-pane Markets layout, and research elision should be scheduled before the Phase 5 UI work grows around them.
