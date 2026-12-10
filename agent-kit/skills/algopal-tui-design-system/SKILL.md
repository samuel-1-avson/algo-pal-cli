---
name: algopal-tui-design-system
description: Visual design system and craft standard for Algo Pal (QUANT//OS) in Ratatui — covering the 3-tier surface elevation hierarchy, 8-theme token contract, semantic color restraint, 4-zone responsive terminal chrome, tabular alignment, non-color redundancy, and subpixel charting craft. Load whenever designing, styling, refactoring, or visually auditing any pane, header, rail, modal, or workspace in `crates/ap-tui` alongside `algopal-tui` and `algopal-tui-web-parity`.
version: 1.0.0
metadata:
  hermes:
    tags: [algopal, tui, ratatui, design-system, themes, ux, accessibility]
    related_skills: [algopal-tui, algopal-tui-web-parity, algopal-rust-engineering]
---

# Algo Pal TUI Design System (`QUANT//OS` Craft)

This skill defines the visual language, spatial hierarchy, and interaction standards that make `ap-tui` match the institutional polish of the `QUANT//OS` web reference (`app/globals.css`, `components/terminal/*`) while beating it in speed, sharpness, responsiveness, and keyboard ergonomics.

Load [web-ui-design-tokens.md](references/web-ui-design-tokens.md) for the exact hex values of all 8 themes and [component-anatomy.md](references/component-anatomy.md) for cell-exact wireframes of every signature `QUANT//OS` component.

---

## 1. Visual Philosophy: Institutional Quiet Power

The `QUANT//OS` look comes from **restraint and surface separation**, not rainbow widgets:

1. **Matte depth over harsh black:** The default `obsidian` canvas sits at deep slate `#08090c` (`bg`), workspace panes lift to `#0f1117` (`surface`), and chrome bars / sub-headers / overlays lift to `#161a24` (`surface_alt`).
2. **Whisper-quiet borders:** Inactive pane frames use hairline `#1e2432` (`ColorRole::Border`) with `BorderType::Rounded`. Only the focused pane upgrades to `BorderType::Thick` + `ColorRole::Focus` (`#10b981`) and `bright_style()` title with `◈`.
3. **Surgical semantic color:**
   - `Accent` (`#10b981` in Obsidian): active nav badge, brand wordmark, primary CTA pills, key benchmark highlights.
   - `Up` (`#22c55e`) & `Down` (`#ef4444`): strictly directional price movement, candle bodies/histograms, positive/negative PnL, and L2 bid/ask bias.
   - `Info` (`#38bdf8`): volume strips, technical overlays (`EMA-20`), timestamps/metadata badges, and neutral guidance.
   - `Warn` (`#f59e0b`): `PAPER` mode pills, stale-feed warnings, amber thresholds.
   - `Danger` (`#ef4444`): Kill Switch actions, hard risk limit breaches, critical log rows.
4. **High-signal ASCII + subpixel geometry:** Pair crisp typographic headers and tabular metrics with block-digit clocks (`widgets/clock.rs`), density gauges (`widgets/gauge.rs`), fractional column histograms (`▁..█`), and 2×4 Braille / half-block charts (`widgets/hd_chart.rs`).

---

## 2. The 3-Tier Surface & Elevation Contract

Always style via `ResolvedTheme` (`crates/ap-tui/src/theme.rs`). Never hardcode `Color::Rgb(...)`, named ANSI colors, or raw strings outside `theme.rs`.

| Tier | Rust Helper | Role in Layout |
| --- | --- | --- |
| **Tier 0 — Canvas** | `theme.canvas_style()` | Full-frame backdrop, recessed wells, modal backdrop dim |
| **Tier 1 — Pane Surface** | `theme.surface_style()` | Workspace pane interiors (`Block::bordered().style(...)`), table bodies, chart plot areas |
| **Tier 2 — Chrome & Elevated** | `theme.surface_alt_style()` | Top status bar, telemetry strip, nav rail, pane sub-header bands, segmented pills, keycaps, command bar, popovers |

### Anti-clutter framing rules
- **No double-boxed chrome:** A pane is already wrapped by `render_pane`'s `Block::bordered()`. Inside a pane, separate sections with horizontal `─` hairlines (`ColorRole::Border`) or full-width `surface_alt_style()` header bands — never nest another full Unicode border inside a bordered pane except inside standalone modal dialogs (`HelpView`, `CommandPalette`, `KillSwitchModal`).
- **One badge cluster per top-right border:** Check width with `text_width()` before adding top-right pane badges so titles never collide or wrap.

---

## 3. Typography, Alignment & Non-Color Redundancy

1. **Tabular numbers everywhere:** Right-align prices, quantities, percentages, latencies, and timestamps to fixed column widths (`widgets/numfmt.rs`).
2. **Exact money, zero floats:** Format `Price`, `Qty`, `Money`, and PnL directly from `rust_decimal::Decimal` (never `f64`).
3. **Color never carries meaning alone:**
   - Pair `Up`/`Down`/`Flat` with `▲`/`▼`/`=` (`Movement::glyph()`) and `+`/`-` (`Movement::sign()`).
   - Pair feed states with `●` (`Live`), `◐` (`Stale`), `○` (`Down`), `◌` (`Unknown`) via `FeedHealth::glyph()`.
   - Pair focus and selection with `Modifier::BOLD`, `◈`, and `theme.selection_style()` / `Modifier::REVERSED` so `NO_COLOR=1` and `--plain` remain crystal clear.
4. **Strict ASCII (`--ascii` / `strict_ascii`) parity:** Every Unicode block widget (`█▀█`, `▁..█`, `░▒▓█`, `◈`, `●`) must provide an explicit ASCII twin (`###`, `._-=+*#`, `.:#@`, `*`, `o~x?`).

---

## 4. 4-Zone Terminal Shell & Responsive Breakpoints

Every workspace sits inside one predictable shell solved deterministically by `layout::frame_regions` (so visual layout and mouse hit-testing always agree):

```text
+-------------------------------------------------------------------------+
| [1] Top Status Bar (1-row standard; optional 3-row wide clock header)    |
+-------------------------------------------------------------------------+
| [2] Optional Live Telemetry Strip (CPU/FR, NET, OMS, PULSE/RSI/L2 %B)   |
+------+------------------------------------------------------------------+
| [3]  | Optional Workspace Tab Strip                                     |
| Nav  +------------------------------------------------------------------+
| Rail | [3b] Tiling Split Tree Body (panes, zoom 'z', mouse resize)      |
| 5/20 |                                                                  |
+------+------------------------------------------------------------------+
| [4] Footer Keycaps / quant@os:~$ Command Bar (+ optional output drawer) |
+-------------------------------------------------------------------------+
```

### Viewport degradation matrix (Zero right-edge clipping)
| Width × Height | Status Bar | Telemetry Strip | Nav Rail | Body Panes |
| --- | --- | --- | --- | --- |
| `>= 180 × 50` (Ultrawide) | Optional 3-row dual block clock + full metrics + `[KILL]` | Shown (Logo + PULSE + RSI + L2 + FR/NET/OMS) | Expanded (`20` cols, `[1] Research` + live badges) | Full workspace split tree + MTF 2×2 |
| `140..179 × 36..49` (Desktop) | 1-row full + compact UTC/NY + Equity + Mode + `[KILL]` | Shown compact (1-row PULSE/RSI/L2 + gauges) | Expanded (`20` cols) or toggled (`b`) | Full workspace split tree |
| `100..139 × 28..35` (Laptop) | 1-row drop-priority right-pinned clock + `[KILL]` | Hidden by default (toggleable) | Compact (`5` cols `[R/M/E/I/G]`) | 2–3 pane split; `z` zoom handy |
| `80..99 × 24..27` (Compact SSH) | Mandatory: Identity + `[PAPER]` + Workspace + Clock + `[KILL]` | Hidden | Compact (`5` cols) | Focused pane or min-constrained split |

**Golden layout rule:** Right-pinned safety indicators (`Mode`, `UTC/NY Clock`, `Kill Switch`) are **never** pushed off-screen; lower-priority middle items yield first (`elide()` + drop priority).

---

## 5. How `ap-tui` Beats the Web UI ("10× Better")

Preserve every ounce of the Web UI's aesthetic polish while fixing its flaws and unlocking terminal-native superpowers:

1. **Zero clipping, zero layout thrash:** Deterministic integer `Rect` geometry (`layout.rs`) guarantees `Kill Switch`, prices, and tables never clip at `1280px` equivalent (`120–160` cols).
2. **Sub-4 ms p99 frame latency:** Web UI showed `EL 7796.5ms` stalls during heavy tick/recalc spikes. `ap-tui` precomputes geometry in `reduce` and renders dirtied frames in **< 4 ms p99** at `200×60` using `< 25 MB` RAM.
3. **Higher-resolution charting:** Combine the Web UI's iconic green/red block columns (`Matrix` & `Ribbon`) with **2×4 Braille** (`2×` horiz × `4×` vert) and **Half-Block** (`2×` vert) OHLC candlesticks (`widgets/hd_chart.rs`), plus **Synchronized 2×2 MTF Grids** (`1m`/`15m`/`1h`/`4h`).
4. **True tiling + vim ergonomics:** Keyboard pane focus (`h/j/k/l`), split resize (`Ctrl+Arrows` / mouse drag), instant zoom (`z`), swap (`s`), workspace tabs (`1..5`), and saved layouts (`:layout save <name>`).
5. **Direct DuckDB `:sql` & `--live` WS preview:** Query local Parquet files in `< 100 ms` inside Research and stream unauthenticated read-only Hyperliquid/Kraken ticks immediately via `--live`.
6. **Honest zero-fabrication UI:** Offline or empty states render explicit, reassuring institutional empty cards (`AWAITING ENGINE`, `NO PAPER ORDERS`, `LIVE LOCKED`) — never synthetic demo P&L.

---

## 6. Visual QA Checklist Before Finishing Any TUI Change

- [ ] No hardcoded colors; every widget accepts `&ResolvedTheme` and honors `colors_enabled() == false`.
- [ ] Tested in both `Obsidian` (default dark) and `Alabaster` (light), plus `NO_COLOR=1` and `--plain`.
- [ ] Zero clipped labels, broken box borders, or truncated safety badges at `80×24`, `120×36`, and `200×60`.
- [ ] `insta` snapshots reviewed (`cargo insta review` / `cargo nextest run -p ap-tui`).
- [ ] `render` performs zero I/O, zero locks, zero wall-clock reads, and stays within `< 4 ms p99` at `200×60`.
