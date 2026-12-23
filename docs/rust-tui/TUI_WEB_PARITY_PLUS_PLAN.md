# QUANT//OS TUI Web-Parity-Plus Implementation Plan

> **A plan, not a status.** What is built, what is next and how the runs went is on the dated live board: [PLAN_V2_STATUS.md](PLAN_V2_STATUS.md).

**Goal:** Bring every signature visual craft, layout hierarchy, and institutional workflow from the Next.js 15 web UI (`app/`, `components/terminal/*`, `lib/terminal/*`) into `crates/ap-tui` — and make the Rust TUI noticeably sharper, faster, more ergonomic, and strictly clip-free ("10× better than Web").

**Primary Skills to Load Before Coding:**
- [`algopal-tui`](../../agent-kit/skills/algopal-tui/SKILL.md) — Elm loop, `layout.rs`, `ApiClient`, `insta` snapshots, `< 4 ms p99` budget.
- [`algopal-tui-design-system`](../../agent-kit/skills/algopal-tui-design-system/SKILL.md) — 3-tier surface elevation, 8-theme token contract, responsive shell, typography/glyph rules.
- [`algopal-tui-web-parity`](../../agent-kit/skills/algopal-tui-web-parity/SKILL.md) — 6-step porting workflow, "DO NOT PORT" bug filter, and complete Web → Rust port map.
- [`algopal-safety`](../../agent-kit/skills/algopal-safety/SKILL.md) & [`algopal-quant-domain`](../../agent-kit/skills/algopal-quant-domain/SKILL.md) — paper-only, exact `rust_decimal`, closed-bar causal safety.

---

## 1. Visual Audit of the Web UI (`QUANT//OS`)

From live visual inspection (`http://localhost:3000`) and direct review of `app/globals.css`, `TopStatusBar.tsx`, `AsciiTelemetryBar.tsx`, `AsciiTerminalStrip.tsx`, `AsciiSystemClock.tsx`, `WorkspaceNavRail.tsx`, `AsciiDataVisualizer.tsx`, `StrategyManager.tsx`, `ExecutionLogTerminal.tsx`, `CommandBar.tsx`, and `QuantTerminal.tsx`, the Web UI looks institutional and distinctive for five concrete reasons:

1. **Disciplined 3-Tier Depth Palette (`obsidian` default):** Deep matte canvas (`#08090c`), card surface (`#0f1117`), and elevated chrome (`#161a24`), framed by whisper-quiet hairline borders (`#1e2432`) and elevated active borders (`#2e374d`).
2. **Surgical Semantic Color Restraint:** Emerald accent (`#10b981`) appears only on brand marks, active workspace indicators, and primary benchmarks; green (`#22c55e`) and red (`#ef4444`) strictly encode market/PnL direction; sky blue (`#38bdf8`) highlights volume and technical overlays; amber (`#f59e0b`) marks `[PAPER]` safety state and warnings.
3. **High-Signal Block Art Fused with Structured Cards:** Compact `QUANT//OS` ASCII wordmark, dual `UTC` + `NY/NYSE` block-digit clocks, density gauges (`░▒▓█`), `PULSE` sparklines, `RSI`/`L2 %B` meters, and full-width green/red multi-row price columns (`▁..█`) paired with blue volume bars and crisp `High / Low / Mean / Range` footer stats.
4. **Clear 4-Zone Terminal Chrome:** Top Status Bar → Live Telemetry Bar → Collapsible Labeled Workspace Rail (`1 Research`..`5 Governance` with live position/alert counts & `⌘K`/`⌘J` triggers) + Workspace Deck → Persistent `quant@os:~$` Command Footer.
5. **Ergonomic Operator Workflows:** Segmented pill toggles (`[Matrix|Ribbon]`, `[24B|48B|72B]`), hover bar inspector, `StrategyManager` causal bars, severity-railed `ExecutionLogTerminal`, two-step `Intent → Confirm` ticket, and global `⌘J` / pop-out drawers.

### 1.1 Known Web UI Flaws We MUST NOT Port (and Fix in `ap-tui`)

| Observed Web UI Issue | Why It Happens in Web | How `ap-tui` Beats It |
| --- | --- | --- |
| Right-edge clipping of `Kill Switch` at 1280px | Fixed flex groups overflow header container | Integer `Rect` drop-priority layout pins Mode, Clocks & `[KILL]` right edge at every width `80..240` |
| Event-loop spikes (`EL 7796.5ms` observed) | Single JS thread running indicators + DOM diffs | Async background effects + precomputed geometry in `reduce`; pure render **< 4 ms p99** at `200×60` |
| Static CSS grid without pane tiling or zoom | Fixed breakpoints in `QuantTerminal.tsx` | Full binary split tree, `h/j/k/l` focus, `z` zoom, `s` swap, mouse drag resize, `:layout save/load` |
| Lower-density ASCII candlesticks | HTML `<pre>` text grid limits vertical resolution | Both **Matrix/Ribbon** (`price_matrix.rs`) AND **2×4 Braille / Half-Block HD Charts** (`hd_chart.rs`) + **2×2 MTF Grid** |
| Mouse-first popovers & hidden hotkeys | Click-triggered dropdowns | 100% keyboard-accessible (`^K`, `^J`, `^L`, `Shift+T`, `Alt+B`, `F1`) + symmetrical mouse hit-test |
| No local SQL engine or lightweight preview | Requires Next.js server + Chromium (~400+ MB) | Native **DuckDB `:sql` console** (< 100 ms over Parquet) + **`--live` WS preview** in **< 25 MB** RSS |

---

## 2. Current `ap-tui` Baseline vs Target State

### Already Built & Verified in `crates/ap-tui` (Foundation Ready)
- **8 themes + SurfaceTokens** (`theme.rs`, `themes/*.toml`): exact hex parity with `app/globals.css`, plus `TrueColor` → `Ansi256` → `Ansi16` → `NO_COLOR` fallback.
- **Core layout & input primitives:** split tree (`layout.rs`), presets (`preset.rs`), keymaps (`keymap.rs`), `nucleo` fuzzy palette (`palette.rs`), `ap-cli` command grammar (`cmdline.rs`), toasts & help modal.
- **Widgets & Markets power features:** compact 3-row clock digits (`clock.rs`), density gauges (`gauge.rs`), sparklines (`spark.rs`), fixed telemetry card (`telemetry.rs`), HD Half-Block & 2×4 Braille charts (`hd_chart.rs`), 2×2 MTF synchronized grid, `--live` WS preview (`live.rs`), and Research DuckDB `:sql` console.

### Gaps Closing in This Plan
1. **Chrome (`render.rs`, `widgets/status.rs`, `layout.rs`):** Currently a bare 1-row status bar, 5-column bare `[R/M/E/I/G]` rail, no top telemetry strip, no dual UTC/NY block clock, no global `[KILL]` trigger pill, and footer hides keycaps when `:` is active without a `quant@os:~$` drawer experience.
2. **Chart Variety & Crosshair:** `markets.rs` has HD Braille/Half-Block/MTF, while Research/Markets lack the Web UI's signature multi-row **Price History Matrix/Ribbon** (`AsciiDataVisualizer`) with `24B/48B/72B` windows, blue `VOL` strip, and cursor OHLCV bar inspector.
3. **Strategy Manager & Execution Log:** `lib/terminal/{strategy-manager,execution-log*}.ts` formatters are not yet ported (`intelligence.rs` shows a static placeholder for Bots/Agent Console; Research has no Strategy Manager or Execution Log panel).
4. **Interactive Workflows in E / I / G:** `workspaces/{execution,intelligence,governance}.rs` currently display static info lists. They need full interactive widgets (Order Ticket `Intent → Confirm` + 16-check gate, Blotter/Positions, Portfolio Intelligence tabs, News/Scanner/Macro Calendar, `^J` AI Drawer, Risk Policy editor, BLAKE3 Audit verifier, Kill Switch 3-tier modal, Display/Theme live modal).
5. **Unresolved Backlog Bugs:** `B-15` (tight min-width constraints in `layout.rs` so panes never collapse to 0 inside narrow terminals) and `B-19` (clean multi-pane responsive scaling across `80×24`..`240×70`).

---

## 3. Phased Execution Roadmap (`UI-M1` – `UI-M6`)

> **Build Environment Reminder (Windows Host):** Follow `docs/rust-tui/PROGRESS.md` §Local Rust build environment (`CARGO_TARGET_DIR="C:/Users/samue/.cargo-target/algopal"`). Run `cargo clippy --no-deps -p ap-tui -p ap-cli --all-targets -- -D warnings` because pre-existing `crates/ap-config/src/policy.rs:68` fails workspace-wide clippy. Never introduce `unwrap`/`expect`/`panic` in non-test code.

---

### Milestone UI-M1: Institutional 4-Zone Shell Chrome, Dual Clocks, Telemetry Strip & Command Footer
**Goal:** Instantly transform the entire visual frame of `ap-tui` so every screen looks as crisp and structured as the Web UI shell, with zero clipping at any terminal size (`80×24` to `240×70`).

- **UI-T01 — Upgrade Status Bar + Dual UTC/Market Block Clock & Venue Session**
  - **Files:** `crates/ap-tui/src/widgets/clock.rs`, `crates/ap-tui/src/widgets/status.rs`, `crates/ap-tui/src/state.rs`, `crates/ap-tui/src/action.rs`, `crates/ap-tui/src/reduce.rs`, `crates/ap-tui/src/layout.rs`, `crates/ap-tui/src/render.rs`
  - **Scope:**
    - Port `LARGE_BLOCK_FONT`, `MARKET_VENUES` (`NYSE`, `LSE`, `TSE`), and pure session-status evaluation (`OPEN` / `PRE_MARKET` / `AFTER_HOURS` / `CLOSED`) from `lib/terminal/ascii-clock.ts` into `widgets/clock.rs`.
    - Enhance `widgets/status.rs` 3-zone layout (left: `◈ QUANT//OS` + active symbol & 24h delta pill; center: `[PAPER]` / `[HALTED]` mode badge + provider dots + equity/FX tag; right: dual `UTC` + active venue `NY`/`LDN`/`TYO` clock + session tag + `[Theme]` + `[KILL]`) with strict right-pinned drop priority so nothing clips at 80+ cols.
    - Optional 3-row compact block-clock header mode when viewport height `>= 44` & width `>= 160` and header-clock display mode is enabled (toggle via `:header clock` or Display Modal).
- **UI-T02 — Live Telemetry Strip & Compact `QUANT//OS` Ribbon (`AsciiTerminalStrip` + `AsciiTelemetryBar`)**
  - **Files:** Create `crates/ap-tui/src/widgets/telemetry_strip.rs`; wire into `layout.rs` (`FrameRegions::telemetry: Option<Rect>`), `render.rs`, `state.rs` (store ring buffer of frame-render µs, WS tick rate, OMS throughput, API RTT).
  - **Scope:**
    - Render compact 1-row (`height 1`) or optional 2-row telemetry strip below the status bar when `height >= 30` (toggleable via `g` / `:telemetry`):
      `QUANT//OS` compact logo (`ascii-art.ts` port) | `PULSE <SYM> <spark> <chg%>` | `RSI <bar> <val>` | `L2 <bar> <%B>` | `FR <ms>` + `NET <ms>` + `OMS <n/m>` + rolling spark tape (`gauge.rs`).
    - Explicit semantic band coloring (`NOMINAL`/`ELEVATED`/`CRITICAL`). Zero fake metrics: show `SYNC` / `--` until real samples arrive.
- **UI-T03 — Collapsible Labeled Nav Rail with Live Counts & Quick Action Triggers**
  - **Files:** Create `crates/ap-tui/src/widgets/nav_rail.rs`; update `layout.rs`, `render.rs`, `state.rs`, `action.rs`, `reduce.rs`, `keymap.rs`.
  - **Scope:**
    - Replace fixed 5-col `[R/M/E/I/G]` strip in `render.rs` with adaptive `NavRail`: `5` cols compact (`[R/M/E/I/G]`) or `20` cols expanded (`1 Research`..`5 Governance`, `>K Palette ^K`, `>_ AI Term ^J`, toggle `[«]/[»]` via hotkey `b` or mouse click).
    - Auto-expand when `viewport.width >= 140` unless user collapsed explicitly; collapse automatically below `120` cols.
    - Show real-time count badges (`positions/bots` on `3 Execution`, `alerts` on `4 Intel`, red `[HALT]` on `5 Governance` when kill switch active) and clean `selection_style()` / `badge_style(accent_fg, focus)` active state.
- **UI-T04 — `quant@os:~$` Command Footer, Ghost-Text Autocomplete & Minimum Pane Size Guards (`B-15`, `B-19`)**
  - **Files:** `crates/ap-tui/src/widgets/cmdline.rs`, `crates/ap-tui/src/cmdline.rs`, `crates/ap-tui/src/layout.rs`, `crates/ap-tui/src/render.rs`.
  - **Scope:**
    - Render `quant@os:~$ <input>` with muted ghost-text completion (`Tab` accepts, `↑/↓` history, `?` NL ask hint) plus collapsible transient command-output toast/drawer (`^O` / `:logs`) without resizing underlying panes unexpectedly.
    - Enforce sensible minimum split-pane dimensions in `layout.rs` (resolving `B-15` & `B-19`) so resizing down to `80×24` degrades cleanly without panicking or rendering 0-wide boxes.
- **Acceptance Commands (`UI-M1`):**
  ```powershell
  cargo fmt -p ap-tui -- --check
  cargo clippy --no-deps -p ap-tui --all-targets -- -D warnings
  cargo nextest run -p ap-tui
  # Verify 80x24, 120x36, 160x48, NO_COLOR=1, and --plain snapshots via insta
  ```

---

### Milestone UI-M2: Markets & Charting Craft (Matrix/Ribbon Visualizer, L2 Depth & Theme Picker)
**Goal:** Port the centerpiece `AsciiDataVisualizer` Matrix/Ribbon chart and polish the 3-column Markets desk + live Theme/Display configurator.

- **UI-T05 — Port `AsciiDataVisualizer` (`PriceMatrix`) with Matrix/Ribbon, `24B/48B/72B`, Blue Vol & Bar Inspector**
  - **Files:** Create `crates/ap-tui/src/widgets/price_matrix.rs`; wire into `workspaces/markets.rs`, `workspaces/research.rs`, `state.rs`, `action.rs`, `reduce.rs`.
  - **Scope:**
    - Exact port of `lib/terminal/ascii-price-visualizer.ts`: multi-row fractional block stacks (`▁..█` / `._-=+*#`), single-row `Ribbon` mode, aligned cyan (`info_style()`) `VOL` bar strip, Y-axis price labels, OHLCV delta readout, `High / Low / Mean / Range` bottom bar.
    - Interactive controls via keys & clickable header pills: `[m]` toggle `Matrix`/`Ribbon`, `[w]` cycle `24B`/`48B`/`72B`, `[v]` toggle Volume strip, `[←/→]` (or mouse hover/click) move bar cursor inspector (`CURSOR BAR #N`).
- **UI-T06 — Markets 3-Column Workstation & L2 Order Book Depth Bars**
  - **Files:** Create `crates/ap-tui/src/widgets/orderbook.rs`; enhance `crates/ap-tui/src/workspaces/markets.rs` & `widgets/hd_chart.rs`.
  - **Scope:**
    - Upgrade `Markets` tab 1 (`Desk`) so `Watchlist` (asset-class filter pills `[ALL|CRYPTO|FX|CMD|EQ]`, watchlist ★ toggle, right-aligned prices + movement glyph spark), `Chart` (hotkey toggle between `Matrix/Ribbon`, `HD Half-Block`, `HD Braille`, and `2×2 MTF Grid`), and `Order Book` (proportional cumulative bid/ask horizontal depth bars + spread `bps` + `%B/%S` imbalance gauge) look ultra-clean side by side.
- **UI-T07 — Live Display, Theme & Clock Session Popover (`Shift+T` / `:theme` Modal)**
  - **Files:** Create `crates/ap-tui/src/widgets/display_modal.rs`; update `render.rs`, `keymap.rs`, `action.rs`, `reduce.rs`.
  - **Scope:**
    - Interactive centered modal matching `TopStatusBar` Display popover: live-preview all 8 themes (`Obsidian`, `Alabaster Light`, `Amber CRT`, `Phosphor`, `Mono Slate`, `DOS Blue`, `Nordic Cyan`, `High Contrast`) with swatch preview strip, strict ASCII toggle (`a`), telemetry strip toggle (`g`), header clock density toggle, and `Esc` revert / `Enter` keep.
    - Quick venue switcher inside clock/session popup (`NYSE` / `LSE` / `TSE`) showing market open countdown & session hours.
- **UI-T08 — Copyable ASCII / Clipboard Integration (OSC-52)**
  - **Files:** Create `crates/ap-tui/src/widgets/clipboard.rs` (pure payload formatter + OSC-52 escape sequence helper run in shell side-effect); wire `[y]` in `PriceMatrix`, `TelemetryCard`, `Research Report`, and `ExecLog`.
  - **Scope:** `[y]` copies clean box-aligned plain ASCII chart/telemetry/logs over terminal OSC-52 (cross-platform SSH/Windows Terminal/WSL2 compatible) with confirmation toast (`Copied 48-bar BTC/USD ASCII chart`).
- **Acceptance Commands (`UI-M2`):** Same `fmt`, `clippy --no-deps`, `nextest`, plus unit tests matching `ascii-price-visualizer.test.ts` and Markets `insta` snapshots.

---

### Milestone UI-M3: Strategy Manager, Real-Time Execution Log & Research Lab v2
**Goal:** Replace static lists in Research & Intelligence with full institutional analytics tables, Execution Log terminal, and visual Research Lab tools.

- **UI-T09 — Port `StrategyManager` Table with Causal Metrics Bars**
  - **Files:** Create `crates/ap-tui/src/widgets/strategy_table.rs`; wire into `workspaces/research.rs`, `workspaces/intelligence.rs`, `state.rs`.
  - **Scope:**
    - Port `lib/terminal/strategy-manager.ts`: filter tabs (`[All|Active|Paused]`), sort selector (`Status|Pred Acc|Win Rate|PnL|Name`), toggleable inline ASCII accuracy & win-rate bars (`[======....] 61.4%`), status pills, exact decimal PnL, and `Enter` to load strategy in Research Lab. Uses real `StrategyRegistry` + available backtest/bot metrics without fabricating running bots.
- **UI-T10 — Port `ExecutionLogTerminal` & Global Pop-Out Overlay (`^L`)**
  - **Files:** Create `crates/ap-tui/src/widgets/exec_log.rs`; update `state.rs`, `reduce.rs`, `render.rs`, `workspaces/execution.rs`.
  - **Scope:**
    - Port `lib/terminal/execution-log-stream.ts`: ring buffer of structured records (`INFO`, `SUCCESS`, `WARN`, `ERROR`, `CRITICAL`; categories `TRADE`, `ALERT`, `ENGINE`).
    - Render severity filter chips with live counters, category tabs, `/` inline search, `[f]` follow-tail toggle, left `▎` severity rail markers, `Enter` inspect detail, `[y]` export plain log, and `^L` global pop-out overlay accessible from any workspace.
- **UI-T11 — Research Lab v2: KPI Cards, Equity/DD Braille, Optimization Heatmap & Walk-Forward View**
  - **Files:** Upgrade `crates/ap-tui/src/workspaces/research.rs`; add `crates/ap-tui/src/widgets/kpi_cards.rs` & `widgets/heatmap.rs`.
  - **Scope:**
    - Multi-tab Research UX matching Web UI `ResearchLab` + `BacktestEngine` + `OperationsDeck (BACKTEST)`:
      1. **Backtest & Report:** Price Matrix / HD Equity + Drawdown dual Braille chart, 6 institutional KPI cards (`Return`, `Sharpe`, `PSR / DSR`, `Max DD`, `Profit Factor`, `Win Rate`), Trade Ledger table, Monte Carlo fan summary.
      2. **Optimize & Walk-Forward:** 2D parameter optimization heatmap colored across theme ramp (`Down` → `Warn` → `Accent`/`Up`) + in-sample/out-of-sample Walk-Forward fold table.
      3. **YAML Studio:** Editable/inspectable strategy YAML pane with schema validation badge & quick rule snippets (`EMA Cross`, `RSI Mean Rev`, `Stop/TP`).
      4. **`:sql` Console:** Polish existing DuckDB SQL pane with tabular schema browser (`candles`, `indicators`), query timing badge (`12 ms`), and CSV/ASCII export.
- **UI-T12 — Research Strategy Catalog & Parameter Inspector Polish**
  - **Files:** `crates/ap-tui/src/workspaces/research.rs`, `workspaces/intelligence.rs`.
  - **Scope:** Unified parameter editor for the 14 built-in strategies + instant `:bt <strategy> <symbol> <tf>` launch.
- **Acceptance Commands (`UI-M3`):** `fmt`, `clippy --no-deps`, `nextest`, unit tests mirroring `strategy-manager.test.ts` & `execution-log-stream.test.ts`, Research & ExecLog snapshots.

---

### Milestone UI-M4: Execution Deck, Portfolio Intelligence Suite & Global `^J` AI Terminal
**Goal:** Give `Execution` and `Intelligence` full visual/interaction parity with `OperationsDeck`, `PortfolioIntelligenceSuite`, `IntelligenceStrip`, and `QuantAiChatWorkspace`.

- **UI-T13 — Paper Execution Deck: Two-Step `Intent → Confirm` Order Ticket + 16-Check Risk Gate + Blotter/Positions**
  - **Files:** Upgrade `crates/ap-tui/src/workspaces/execution.rs`; add `crates/ap-tui/src/widgets/order_ticket.rs`.
  - **Scope:**
    - Structured form fields (`Symbol`, `Side [BUY|SELL]`, `Type [MARKET|LIMIT|STOP|STOP_LIMIT|BRACKET|TWAP]`, `Qty`, `Limit/Stop`, `TIF`, `SL/TP`), exact decimal notional/fee/margin preview, interactive two-step `Intent → Confirm` modal (with symbol-typing confirmation above configurable notional threshold per `algopal-tui`), 16-rule pre-trade risk gate checklist (`✓`/`✗`), and tabular `Blotter` + `Positions` panes (`AWAITING ENGINE` / `NO OPEN POSITIONS` cleanly shown before P5b daemon connects).
- **UI-T14 — Portfolio Intelligence Suite (Drift, Regime, Risk Parity, Correlation & TCA)**
  - **Files:** Upgrade `crates/ap-tui/src/workspaces/intelligence.rs` with sub-tabs matching `Workspace::Intelligence` + `PortfolioIntelligenceSuite.tsx`.
  - **Scope:** Strategy Drift monitor bars, Market Regime badge (`TREND_UP` / `RANGE` / `HIGH_VOL`), Risk-Parity inverse-vol allocation preview, ASCII correlation matrix (`-1.0..+1.0`), and Transaction Cost / Slippage (`bps`) breakdown.
- **UI-T15 — Markets & Intelligence Feeds: News Sentiment, Opportunity Scanner & Macro Economic Calendar**
  - **Files:** `crates/ap-tui/src/workspaces/intelligence.rs`, `workspaces/markets.rs`.
  - **Scope:** Structured News items (headline, provider, sentiment tag), live Scanner alerts (`Enter` jumps to Markets symbol), Economic Calendar table with blackout window countdown banner (`BLACKOUT ACTIVE` in `Warn`/`Danger`).
- **UI-T16 — Global Slide-Over AI Research Terminal (`^J` Drawer + Full Tab)**
  - **Files:** Create `crates/ap-tui/src/widgets/ai_drawer.rs`; wire `^J` / `Alt+J` / `?` in `keymap.rs`, `state.rs`, `reduce.rs`, `render.rs`.
  - **Scope:** Right-anchored overlay drawer (`50%` width capped safely) + full Intelligence sub-tab with context scope toggles (`[x] Price`, `[x] Indicators`, `[x] L2`, `[x] Portfolio`), scrollable Markdown/code-block transcript, `[Apply YAML to Studio]` button, and honest status banner until Phase 6 (`ap-ai`) provider connects.
- **Acceptance Commands (`UI-M4`):** `fmt`, `clippy --no-deps`, `nextest`, Execution + Intelligence + AI drawer snapshots.

---

### Milestone UI-M5: Governance, Risk Policy Editor, Audit Chain & Kill Switch Modal
**Goal:** Turn `Governance` and safety controls into an operator-grade command post matching Web UI `OperationsDeck (RISK + SYSTEM)`.

- **UI-T17 — Interactive Risk Policy Editor & Paper Capital Controls**
  - **Files:** Upgrade `crates/ap-tui/src/workspaces/governance.rs`, `state.rs`, `reduce.rs`.
  - **Scope:** Editable policy form (`Max Position %`, `Daily Loss Breaker %`, `Max Leverage`, `Allow Shorting`, `Staleness Threshold`, `Spread Limit bps`, `Auto-Halt Blackout`) with dirty-state diff preview and `[LIVE LOCKED]` invariant indicator (live toggle explicitly disabled in UI with explanation).
- **UI-T18 — BLAKE3 Audit Hash-Chain Inspector, Provider Latency & Operator RBAC Card**
  - **Files:** `crates/ap-tui/src/workspaces/governance.rs`.
  - **Scope:** Scrollable immutable audit log table (`SEQ`, `UTC`, `ACTOR`, `EVENT`, `HASH_PREFIX`, `CHAIN ✓`) matching `AuditRecord`, plus System Diagnostics card (`Hyperliquid`, `Kraken`, `OANDA`, DuckDB, Terminal capability `TrueColor`/`ImageProtocol`, operator role `VIEWER`/`TRADER`/`ADMIN`).
- **UI-T19 — 3-Tier Global Kill Switch Safety Modal (`Ctrl+Shift+K` / Header `[KILL]` / `:kill`)**
  - **Files:** Create `crates/ap-tui/src/widgets/kill_modal.rs`; wire into `render.rs`, `keymap.rs`, `action.rs`, `reduce.rs`.
  - **Scope:** High-visibility danger-accented confirmation modal offering exact tiers:
    1. `HALT_NEW` (pause bots & block new orders)
    2. `HALT_AND_CANCEL` (cancel working paper orders + halt)
    3. `FLATTEN_ALL` (close all paper positions + halt; requires typing `FLATTEN` confirmation)
    When active, top status bar displays pulsing-safe static `[KILL ACTIVE]` (`badge_style(down_fg, danger)`) and Nav Rail `5 Governance` displays `[HALT]`.
- **Acceptance Commands (`UI-M5`):** `fmt`, `clippy --no-deps`, `nextest`, Governance & Kill Switch modal key-flow tests + snapshots.

---

### Milestone UI-M6: Performance Gate, Full Snapshot Matrix & Visual QA Polish
**Goal:** Lock in "10× better than Web" speed, zero clipping, accessibility parity, and `PROGRESS.md` integration.

- **UI-T20 — Precomputed Render Caching & Benchmark Regression Gate (`< 4 ms p99` at `200×60`)**
  - **Files:** `crates/ap-tui/benches/` (add/update Criterion/render bench), `reduce.rs`, `workspaces/*.rs`.
  - **Scope:** Ensure `PriceMatrix`, `HdChart`, and `StrategyTable` compute normalized column vectors in `reduce` / cached dirty structs rather than reallocating on every frame. Benchmark busiest 6-pane + telemetry strip layout at `200×60` and enforce `p99 < 4 ms`.
- **UI-T21 — Cross-Theme, Cross-Viewport & Accessibility Test Matrix**
  - **Files:** `crates/ap-tui/tests/snapshot_test.rs` (or modular `tests/ui_parity_snapshots.rs`).
  - **Scope:** Verify `80×24`, `120×36`, `160×48`, and `200×60` viewports across:
    - All 5 workspaces (`Research`, `Markets`, `Execution`, `Intelligence`, `Governance`)
    - Key overlays (`DisplayModal`, `CommandPalette`, `KillModal`, `AiDrawer`, `ExecLogOverlay`, `HelpView`)
    - `Obsidian` + `Alabaster` + `Amber` + `Contrast`, `NO_COLOR=1`, `--ascii`, `--plain`, and `Ansi16` degradation.
    - Assert **zero empty 0×0 pane panics** and **zero clipped right-edge status elements**.
- **UI-T22 — Dogfooding Checklist & `docs/rust-tui/PROGRESS.md` Sync**
  - Run interactive `cargo run -p ap-cli -- tui --live` manual smoke check across all 5 workspaces & 8 themes, close `B-15` and `B-19` if verified fixed, record any design decisions (`D-NNN`) and milestone status in `docs/rust-tui/PROGRESS.md`.
- **Acceptance Commands (`UI-M6`):**
  ```powershell
  cargo fmt -p ap-tui -p ap-cli -- --check
  cargo clippy --no-deps -p ap-tui -p ap-cli --all-targets -- -D warnings
  cargo nextest run -p ap-tui -p ap-cli
  cargo test -p ap-tui --features parity   # if applicable / bench verification
  ```

---

## 4. Non-Negotiable Architecture & Integration Rules

1. **Decoupled Backend Readiness (Safe with Phase 5b / 6 Pending):** Every workspace (`Execution`, `Intelligence`, `Governance`) binds to typed DTOs via `ApiClient` (`crates/ap-tui/src/client.rs`). Until Phase 5b (`ap-engine`) and Phase 6 (`ap-ai`) daemons land, UI controls gracefully queue intents or display explicit structured offline/empty banners (`AWAITING DAEMON`, `PAPER MODE · LIVE LOCKED`) — zero fake data.
2. **Exact Decimal Formatting:** All displayed prices, quantities, fees, margins, and PnL values come from `rust_decimal::Decimal` formatting helpers (`widgets/numfmt.rs`, `widgets/price.rs`).
3. **Zero New External Crate Bloat:** Implement UI upgrades using existing workspace dependencies (`ratatui`, `crossterm`, `nucleo`, `rust_decimal`, `chrono`, `serde`, `toml`, `insta`). Do not add crates without explicit approval.
4. **Frozen Web Reference Untouched:** `app/`, `components/`, `lib/` are read-only reference specifications. Never edit them during this TUI upgrade.
