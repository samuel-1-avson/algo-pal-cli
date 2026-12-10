---
name: algopal-tui-web-parity
description: End-to-end porting playbook and full component/library mapping from the Next.js Web UI (`components/terminal/*.tsx`, `lib/terminal/*.ts`) into `crates/ap-tui`. Use whenever migrating a Web UI panel, telemetry widget, modal, or workspace into Rust Ratatui while stripping web bugs, preserving honest offline empty states, and upgrading keyboard ergonomics and frame latency.
version: 1.0.0
metadata:
  hermes:
    tags: [algopal, tui, web-parity, ratatui, porting, workspaces]
    related_skills: [algopal-tui, algopal-tui-design-system, algopal-parity-testing, algopal-safety]
---

# Algo Pal Web UI → Rust TUI Porting Playbook

Use this skill alongside `algopal-tui-design-system` (visual rules & tokens) and `algopal-tui` (Elm loop, `ApiClient`, `layout.rs`, tests) whenever bringing any surface from the frozen Next.js web reference into `crates/ap-tui`.

---

## 1. The 6-Step Porting Workflow

1. **Inspect both sides before writing a line:**
   - Read the target web component (`components/terminal/<Comp>.tsx`) AND its pure logic module (`lib/terminal/<mod>.ts` + `.test.ts`).
   - Check `crates/ap-tui/src/` first — `theme.rs`, `clock.rs`, `gauge.rs`, `spark.rs`, `telemetry.rs`, `price.rs`, `numfmt.rs`, `chart.rs`, and `hd_chart.rs` already implement core primitives. Extend rather than duplicate.
2. **Port pure math and formatters first:**
   - Put pure layout/formatting models into `crates/ap-tui/src/widgets/<mod>.rs` with zero Ratatui `Frame` coupling where testable, plus unit tests mirroring `lib/terminal/*.test.ts`.
   - Use `rust_decimal::Decimal` for all money, prices, quantities, and balances (`AGENTS.md` golden rule #3). Floating-point normalization (`0.0..=1.0`) is permitted **only** for pixel/block height ratios inside chart rendering.
3. **Wire interaction cleanly through the Elm loop:**
   - Add user intents to `Action` (`crates/ap-tui/src/action.rs`), update `AppState` (`state.rs`) purely in `reduce` (`reduce.rs`), and keep `render` (`render.rs`, `workspaces/*.rs`, `widgets/*.rs`) 100% pure (zero I/O, zero locks, zero wall clocks).
4. **Apply the "DO NOT PORT" bug filter:**
   Never replicate web defects in Rust:
   - **No header/right-edge clipping** (the Web UI clipped `Kill Switch` at 1280px). Use explicit drop priorities and `elide()`.
   - **No render/event-loop stalls** (Web UI hit `EL 7796.5ms`). Heavy indicator/SQL/backtest work runs asynchronously via `Effects`; `render` draws precomputed buffers under `4 ms p99`.
   - **No fabricated demo telemetry:** Never invent fake fills, balances, positions, or logs when the daemon is disconnected. Render explicit structured `AWAITING` / `SYNCING` / empty cards.
   - **No mouse-only popovers or focus traps:** Every toggle (`Matrix/Ribbon`, `24B/48B/72B`, `Theme Picker`, `Venue Clock`, `Kill Switch`, `Execution Log`) MUST work via single-key shortcuts or `:` commands as well as mouse hit-testing (`AppState::hit_test`).
   - **No `live` trading escape hatches:** Keep live trading locked off at compile time (`AGENTS.md` golden rule #1).
5. **Add "10× Better Than Web" terminal craft:**
   - Support split-tree tiling, `z` zoom, `s` swap, `:layout save/load`, 2×4 Braille & half-block HD charts, 2×2 MTF crosshair sync, `strict_ascii`, `NO_COLOR=1`, `--plain`, and OSC-52 clipboard copy.
6. **Verify thoroughly:**
   - Format (`cargo fmt -p ap-tui`), lint (`cargo clippy --no-deps -p ap-tui --all-targets -- -D warnings`), run unit/snapshot tests (`cargo nextest run -p ap-tui`), and inspect visual `insta` diffs carefully.

---

## 2. `lib/terminal/*` Pure Logic Port Map

| Web Reference Module | Rust Target (`crates/ap-tui/src/`) | Status | Notes |
| --- | --- | --- | --- |
| `ascii-art.ts` | `widgets/{spark,gauge,telemetry}.rs` + `widgets/banner.rs` | Partial | `spark`, `progress_bar`, `TelemetryCard` ported; add `render_compact_logo` + market summary table helper |
| `ascii-clock.ts` | `widgets/clock.rs` | Partial | 3-row compact font ported; add 5-row `LARGE_BLOCK_FONT`, NYSE/LSE/TSE session evaluator & NY clock parts |
| `ascii-telemetry.ts` | `widgets/gauge.rs` + `widgets/telemetry_strip.rs` | Partial | `render_density_gauge`, `render_density_spark_tape`, `TelemetryBand` exist; wire live frame-time (`FR`), `NET`, `OMS` sampler into chrome strip |
| `ascii-chart.ts` | `widgets/{chart,hd_chart}.rs` | Ported+ | Half-block, 2×4 Braille, Heikin-Ashi, Equity, Drawdown, MTF 2×2 already surpass web |
| `ascii-price-visualizer.ts` | `widgets/price_matrix.rs` | To Port | Multi-row up/down block stacks (`Matrix`), 1-row `Ribbon`, blue `VOL` strip, `24B/48B/72B`, cursor OHLCV inspector, High/Low/Mean/Range bar |
| `pro-chart-geometry.ts` | `widgets/chart.rs` / `hd_chart.rs` | Ported | Pure OHLC & Y-axis scaling geometry |
| `strategy-manager.ts` | `widgets/strategy_table.rs` | To Port | Causal metrics row builder, status/accuracy/win-rate/PnL sort & filter, inline ASCII `%` bars |
| `execution-log.ts` & `execution-log-stream.ts` | `widgets/exec_log.rs` | To Port | Ring buffer of typed `ExecutionLogRecord` (`TRADE`/`ALERT`/`ENGINE`), severity counts, search/filter, follow mode |
| `cli-parser.ts` | `cmdline.rs` + `crates/ap-cli` | Ported+ | Shared grammar + autocomplete; add ghost-text completion + `quant@os:~$` prompt polish |

---

## 3. `components/terminal/*` UI Component Port Map

| Web Component | Target `ap-tui` Module | Milestone | Key Craft Upgrade Over Web |
| --- | --- | --- | --- |
| `TopStatusBar.tsx` + `AsciiSystemClock.tsx` | `widgets/status.rs`, `widgets/clock.rs`, `render.rs` | `UI-M1` | Zero clipping at 80–240 cols; dual UTC + NY/LDN/TYO block clock; venue session badge |
| `AsciiTelemetryBar.tsx` + `AsciiTerminalStrip.tsx` | `widgets/telemetry_strip.rs`, `render.rs`, `layout.rs` | `UI-M1` | Compact 1–2 row top telemetry ribbon (`PULSE`, `RSI`, `L2 %B`, `FR`, `NET`, `OMS`) toggleable for small panes |
| `WorkspaceNavRail.tsx` | `widgets/nav_rail.rs`, `layout.rs`, `state.rs` | `UI-M1` | Collapsible `5` ↔ `20` col rail with live counts (`E`, `I`), `[HALT]` alert, `^K` / `^J` quick buttons |
| `CommandBar.tsx` | `widgets/cmdline.rs`, `cmdline.rs`, `reduce.rs` | `UI-M1` | `quant@os:~$` footer prompt, Tab ghost-text completion, `↑/↓` history, expandable log drawer |
| `AsciiDataVisualizer.tsx` | `widgets/price_matrix.rs`, `workspaces/markets.rs`, `workspaces/research.rs` | `UI-M2` | Segmented `[Matrix|Ribbon]`, `[24B|48B|72B]`, Vol toggle, `←/→` cursor inspector, `c` switch to HD Braille |
| `MarketWatchPanel.tsx` + `AsciiChartPanel.tsx` + `OrderBookPanel.tsx` | `workspaces/markets.rs`, `widgets/orderbook.rs` | `UI-M2` | 3-col Markets deck + L2 cumulative depth bars + imbalance meter + seamless `z` zoom & 2×2 MTF sync |
| Theme/Display Popover in `TopStatusBar.tsx` | `widgets/display_modal.rs` | `UI-M2` | Live 8-theme preview modal (`Obsidian`..`Contrast`), ASCII toggle, compact/wide density, instant revert on `Esc` |
| `StrategyManager.tsx` | `widgets/strategy_table.rs`, `workspaces/intelligence.rs`, `workspaces/research.rs` | `UI-M3` | Filterable/sortable 14-strategy + bot table with inline causal bars & Enter-to-Research jump |
| `ExecutionLogTerminal.tsx` | `widgets/exec_log.rs`, `workspaces/execution.rs` | `UI-M3` | Category/severity filters, `▎` severity rails, live search `/`, `^L` pop-out overlay |
| `ResearchLab.tsx` + `BacktestEngine.tsx` + `OperationsDeck` (`BACKTEST`) | `workspaces/research.rs` | `UI-M3` | KPI cards, Equity/DD Braille plots, Optimization grid heatmap, Walk-Forward folds, YAML Studio, `:sql` console |
| `OperationsDeck.tsx` (`EXECUTION`) | `workspaces/execution.rs` | `UI-M4` | 2-step `Intent → Confirm` ticket, live 16-rule pre-trade risk gate checkmarks, Blotter & Positions tables |
| `PortfolioIntelligenceSuite.tsx` + `IntelligenceStrip.tsx` | `workspaces/intelligence.rs` | `UI-M4` | Drift/Regime/Risk Parity/Correlation panes + News/Scanner/Economic Calendar + blackout alerts |
| `QuantAiChatWorkspace.tsx` | `widgets/ai_drawer.rs`, `workspaces/intelligence.rs` | `UI-M4` | Global `^J` slide-over drawer with context scope pills (`Price`, `Indicators`, `L2`, `Portfolio`) & YAML apply |
| Kill Switch & Governance (`OperationsDeck` `RISK` + `SYSTEM`) | `workspaces/governance.rs`, `widgets/kill_modal.rs` | `UI-M5` | Risk Policy editor, BLAKE3 Audit Hash-Chain verifier, RBAC status, 3-tier Kill Switch confirmation modal |
| `CommandPalette.tsx` | `widgets/palette.rs`, `palette.rs` | `UI-M2`/`UI-M5` | Already fuzzy (`nucleo`); add symbol quick-jump, theme switcher, layout presets, and Kill Switch command |
