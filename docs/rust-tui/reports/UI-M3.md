# UI-M3 report: Strategy manager, execution log and Research Lab v2

Milestone `UI-M3` of `docs/rust-tui/TUI_WEB_PARITY_PLUS_PLAN.md` (UI-T09 … UI-T12).
Decision **D-060** (the UI-T09 scope). D-054 and D-055 belong to the P5b session.

## Status

- **UI-T09** — done in the working tree, not committed. See below.
- **UI-T10** — not started: `ExecutionLogTerminal` and the `^L` overlay.
- **UI-T11** — not started: Research Lab v2.
- **UI-T12** — not started: catalog and parameter inspector polish.

## UI-T09: Strategies table

Files: `crates/ap-tui/src/widgets/strategy_table.rs` (model, pure), `crates/ap-tui/src/workspaces/intelligence.rs`
(the Strategies pane), `crates/ap-tui/src/state.rs` (view settings and the accuracy cache),
`crates/ap-tui/src/action.rs`, `keymap.rs`, `reduce.rs` (keys and Enter), `widgets/help.rs`.

What it does, against the reference `lib/terminal/strategy-manager.ts`:

- **Rows** are the 14 built-in strategies, not bots. This build has no bot runtime, so every row is
  `IDLE`. The `ACTIVE` and `PAUSED` filters are empty, and the pane says why.
- **Directional accuracy** is computed causally from the last 240 loaded bars, with the reference's
  rules (3-bar horizon, warm-up of a quarter of the window capped at 35). It is cached when candles
  load. A window under 36 bars gives `--`.
- **Win rate, trades and net PnL** come from the last backtest, and only when it ran that strategy.
- **Bars** are the reference's glyphs: `[=====]` in Unicode mode, `[#####]` in strict 7-bit mode.
- **Columns** drop in a fixed order as the pane narrows: category, PnL, trades, status, win rate.
  Bars go first when fewer than four columns remain. The name column narrows to 14 cells before
  anything else gives way.
- **Keys:** `Alt+f` cycles the filter (ALL, ACTIVE, PAUSED), `Alt+o` the sort (STATUS, ACCURACY,
  WIN RATE, PNL, NAME), `Alt+b` the bars. Enter opens the selected row in the Strategy Lab, resolved
  through the displayed order.

Verification (this build):

- `cargo clippy -p ap-tui --all-targets -- -D warnings`: clean.
- `cargo nextest run -p ap-tui`: 394 passed, 1 skipped. New tests: 8 model unit tests in
  `strategy_table`, 4 layout tests in `intelligence`, 6 integration tests in `tests/strategy_table.rs`.
- Snapshots accepted after a diff review: `intelligence_80x24`, `intelligence_200x60`, `help_200x60`.
  The 80×24 frame was reviewed twice. The first pass showed bars drawn with columns sized for no bars,
  and the fix was one `Layout` value that the header and rows share.

Not measured: the accuracy pass runs on each candle load, not per frame, but its cost against the
4 ms render budget was not timed. Run `render_budget` before UI-M3 closes.

Deviations from the plan (recorded in D-060): no bot rows; the change is in `intelligence.rs`, not
`research.rs`; the view keys are `Alt+f/o/b`, because the plan named no keys and the plain letters
were taken.
