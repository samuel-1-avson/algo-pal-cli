---
name: algopal-tui
description: Building the Algo Pal terminal UI with ratatui and crossterm. Covers the Elm-style architecture, layout and pane system, keymaps and command line, widgets ported from the web app's ASCII renderers, themes and accessibility, performance budgets, and snapshot testing. Load for Phase 4 and any later TUI work.
version: 1.0.0
metadata:
  hermes:
    tags: [algopal, tui, ratatui, ux]
    related_skills: [algopal-rust-engineering, algopal-parity-testing, algopal-tui-design-system, algopal-tui-web-parity]
---

# TUI engineering (ap-tui)

The design is in `TARGET_ARCHITECTURE.md` §9: layout mock, workspace mapping, interaction model, and TEA diagram. The UX reference is the web app's `components/terminal/*`, especially `QuantTerminal.tsx`, `WorkspaceNavRail.tsx`, and `CommandPalette.tsx`.

## 1. Architecture (Elm-style)

```text
Event (key/mouse/resize/tick/daemon update) → Action → reducer(State, Action) → (State, Vec<Effect>)
Effects (RPC calls, agent requests, clipboard, notify) run asynchronously and feed back as Actions
render(&State, &mut Frame) is pure: no I/O, no locking, no allocation-heavy work
```

- `State` is a plain struct tree:
  - `AppState { workspaces, layout, focus, panes: SlotMap<PaneId, PaneState>, cmdline, palette, toasts, theme, conn }`
- Every pane implements a small trait:
  ```rust
  trait Pane {
      fn title(&self) -> Cow<str>;
      fn handle(&mut self, a: &Action) -> Vec<Effect>;
      fn render(&self, area: Rect, buf: &mut Buffer, theme: &Theme, focused: bool);
  }
  ```
- Data arrives from the daemon over `ap-api` subscriptions, which become `watch` receivers. Each tick, the app reads the latest values into state and marks dirty panes.
- In Phase 4 the daemon does not exist yet. Implement an `ApiClient` trait with an `InProcessClient` (calls `ap-data` and `ap-backtest` directly) and later an `IpcClient`. The TUI code must not change when the client is swapped.

## 2. Event loop and performance

- One `tokio` task reads `crossterm::event::EventStream`. One render loop redraws **only when state is dirty**, capped at the configured frame rate (default 30 fps).
- Budget: render under 4 ms p99 at 200×60 with 6 panes. Precompute chart geometry in the reducer, not in `render`.
- Never `.await` inside `render`. Never block the event task.
- Restore the terminal on panic (install a panic hook that leaves the alternate screen and disables raw mode) and on SIGINT/SIGTERM.

## 3. Layout and interaction

- Tiling tree (splits with ratios), tabs per workspace, zoom (`z`), swap and move panes. Presets serialize to `layouts/<name>.toml`.
- Workspaces R, M, E, I, G (Research, Markets, Execution, Intelligence, Governance) are mapped from the web app (TARGET_ARCHITECTURE §9.2).
- Input modes:
  - normal (vim-style navigation; `h/j/k/l` focus, `Tab` cycle)
  - `:` command line: same grammar as the CLI, shared parser from `ap-cli`
  - `?` natural-language ask (Phase 6)
  - `Ctrl+K` palette (fuzzy with `nucleo`)
  - insert mode in editors
- Keymap: defaults in code, overrides in `keymap.toml`. Show conflicts in `algopal config validate`.
- Mouse: focus, scroll, resize splits, click rows. Everything must also be reachable by keyboard.
- Safety UX:
  - the mode badge is always visible
  - order confirmation is a modal with the risk-check table
  - large orders (above a configurable notional) require typing the symbol
  - a global kill-switch shortcut asks for confirmation

## 4. Widgets to port (from `lib/terminal/`)

| Web source | Rust widget | Parity |
| --- | --- | --- |
| `ascii-chart.ts` (candles, Heikin-Ashi, equity, drawdown, sparkline) | `widgets::chart::{Candles, Line, Area, Equity, Drawdown}` | Golden `render/` string snapshots for geometry; the visual style may improve |
| `ascii-telemetry.ts` (density gauge, spark tape) | `widgets::gauge`, `widgets::tape` | Golden strings |
| `ascii-clock.ts` (block clock, session status) | `widgets::clock` | Golden strings |
| `ascii-price-visualizer.ts` | `widgets::price_columns` | Golden strings |
| `pro-chart-geometry.ts` | `chart::geometry` (pure) | Golden numeric |
| `execution-log*.ts`, `strategy-manager.ts` | table formatters | Golden strings |

Higher-resolution output: use braille (`ratatui::widgets::canvas` or a custom braille buffer) by default. Use `ratatui-image` (kitty, sixel, iTerm2) only when capability detection succeeds; otherwise fall back silently.

## 5. Themes and accessibility

- Port the 8 web themes (obsidian, alabaster, amber, green, mono, dos, cyber, contrast) to `themes/*.toml` with semantic slots: `bg`, `fg`, `muted`, `accent`, `up`, `down`, `warn`, `danger`, `border`, `focus`, `selection`.
- Respect `NO_COLOR`. Degrade truecolor to 256 and then to 16 colors.
- `--plain` mode prints linear, screen-reader-friendly output with no box drawing.
- Never use color as the only signal: up and down also get ▲/▼ or +/− signs.

## 6. Testing

- Reducers: unit tests for every action (pure functions).
- Rendering: `ratatui::backend::TestBackend` at 80×24 and 200×60, snapshotted with `insta` (`assert_snapshot!(terminal.backend())`). Review changes with `cargo insta review`. Never blindly accept.
- Key flows: scripted action sequences (open palette → run backtest → view report) asserted on the resulting state.
- Benchmarks: `render` of the busiest layout in `benches/`, with a regression gate.

## 7. Check ratatui APIs before using them

ratatui 0.30 split into modular crates and changed some APIs. Look up the current docs on docs.rs and the ratatui website before using widget or layout APIs, and pin the version in `[workspace.dependencies]`.

## 8. Visual design & web parity

For the `QUANT//OS` 3-tier surface system, 8-theme token contract, component wireframes, and full Web UI → Ratatui porting workflow, pair this skill with `algopal-tui-design-system` and `algopal-tui-web-parity`, and follow `docs/rust-tui/TUI_WEB_PARITY_PLUS_PLAN.md`.

## 9. A cold open must show history, not the void

A live session start is not a fresh market: the venue already serves the past, and a chart that begins at process start shows one candle and a `-0.00%` change when a trader needs the day.

- Run `commands::backfill_live_chart` **before** the first frame (`main.rs::launch_tui`, on a dedicated current-thread runtime): plan the chart symbol across `TIMEFRAME_LADDER` (1m/5m/15m/1h/4h/1d) plus every other streamed symbol at the feed's interval, so the interval shortcuts and the MTF grid also open populated.
- Read how current each series is in **one** store pass (`HistoryStore::newest_opens`, new). One `query` per series re-bootstraps DuckDB and re-reads every part; that was 14 of the 15 s the first cold open took (15.2 s -> 3.5 s).
- Resume one interval after the newest stored bar, and keep only `bar.open_time >= from && bar.is_closed(now)`: the venue answers with the forming candle and with one before the window (golden rule 4).
- Never gate the open on the venue. Budget the fetch (20 s in `main.rs`), print one `history: ...` line on stderr per failure, and draw whatever the store holds. `--no-backfill` (on `algopal live`) opts out for offline work and benchmarks.
- Acceptance check is the chart header and axis: `CHART · <symbol> · <interval> · N bars` with `N` at the full window (1439 on a 24 h 1m window), a non-zero 24 h change, and dates spanning the window on the price axis.
