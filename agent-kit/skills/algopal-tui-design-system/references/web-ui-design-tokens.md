# QUANT//OS Web UI → `ap-tui` Design Tokens Reference

All 8 palettes are defined identically in the frozen web reference (`app/globals.css`) and embedded TOML themes (`crates/ap-tui/themes/*.toml` + `surfaces_for` in `crates/ap-tui/src/theme.rs`).

## 1. Exact 8-Theme Color Matrix

Every palette carries 11 TOML `ColorRole` slots (`bg`, `fg`, `muted`, `accent`, `up`, `down`, `warn`, `danger`, `border`, `focus`, `selection`) plus 9 `SurfaceTokens` (`surface`, `surface_alt`, `border_strong`, `fg_bright`, `info`, `accent_fg`, `up_fg`, `down_fg`, `warn_fg`).

Note: `selection` in `app/globals.css` uses translucent `rgba(...)`; `ap-tui` stores the pre-composited opaque hex value over `bg` so terminal cells paint cleanly.

| Token | `obsidian` (default) | `alabaster` (light) | `amber` (CRT) | `green` (phosphor) | `mono` | `dos` | `cyber` | `contrast` (a11y) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `bg` | `#08090c` | `#f6f7f9` | `#070604` | `#030905` | `#060606` | `#000042` | `#04070d` | `#000000` |
| `surface` | `#0f1117` | `#ffffff` | `#0e0b07` | `#07120a` | `#0e0e0e` | `#000066` | `#09101c` | `#000000` |
| `surface_alt` | `#161a24` | `#eef1f6` | `#16110a` | `#0c1d11` | `#181818` | `#000088` | `#101b2e` | `#121212` |
| `border` | `#1e2432` | `#e2e6ef` | `#362710` | `#174023` | `#2a2a2a` | `#3b55cc` | `#1b3659` | `#767676` |
| `border_strong` | `#2e374d` | `#c6cfdf` | `#6b4b18` | `#2d7d44` | `#525252` | `#7390ff` | `#2d629e` | `#ffffff` |
| `fg` | `#d8dee9` | `#1e293b` | `#ffb000` | `#33ff66` | `#e2e2e2` | `#e8eefc` | `#66e0ff` | `#ffffff` |
| `fg_bright` | `#f8fafc` | `#090d16` | `#ffd466` | `#9bffb3` | `#ffffff` | `#ffff55` | `#ccf5ff` | `#ffff00` |
| `muted` | `#7c879c` | `#64748b` | `#9e7428` | `#248a41` | `#8a8a8a` | `#8ca4e8` | `#4b89a6` | `#c2c2c2` |
| `accent` / `focus` | `#10b981` | `#0f172a` | `#ff8c00` | `#00e676` | `#ffffff` | `#55ffff` | `#ffb84d` | `#ffff00` |
| `accent_fg` | `#03150e` | `#ffffff` | `#0a0602` | `#031409` | `#0a0a0a` | `#000033` | `#090c14` | `#000000` |
| `up` | `#22c55e` | `#059669` | `#2ee66b` | `#4aff80` | `#34d399` | `#55ff55` | `#2ee6a6` | `#00ff66` |
| `up_fg` | `#03150e` | `#ffffff` | `#031409` | `#031409` | `#03150e` | `#002200` | `#03150e` | `#000000` |
| `down` / `danger` | `#ef4444` | `#dc2626` | `#ff4a4a` | `#ff5252` | `#f87171` | `#ff5555` | `#ff4d6d` | `#ff3333` |
| `down_fg` | `#ffffff` | `#ffffff` | `#ffffff` | `#ffffff` | `#1a0404` | `#ffffff` | `#ffffff` | `#ffffff` |
| `warn` | `#f59e0b` | `#d97706` | `#ffcc00` | `#ffd740` | `#fbbf24` | `#ffff55` | `#ffc857` | `#ffff00` |
| `warn_fg` | `#140c02` | `#ffffff` | `#0a0602` | `#0a0602` | `#140c02` | `#000033` | `#090c14` | `#000000` |
| `info` | `#38bdf8` | `#0284c7` | `#4cc2ff` | `#40c4ff` | `#93c5fd` | `#55ffff` | `#80bfff` | `#00e5ff` |
| `selection` (composited) | `#0a3029` | `#d6d8dc` | `#3e2b03` | `#0d3a18` | `#383838` | `#143d6f` | `#1a3742` | `#4d4d00` |

## 2. CSS → Ratatui Style API Mapping

| Web CSS Variable | Rust `ResolvedTheme` Method | Primary Usage |
| --- | --- | --- |
| `--term-bg` | `theme.canvas_style()` | Full frame background, recessed well |
| `--term-surface` | `theme.surface_style()` | Pane bodies, table & chart backgrounds |
| `--term-surface-alt` | `theme.surface_alt_style()` | Top bar, telemetry strip, nav rail, footer, modal surfaces, segmented bars |
| `--term-border` | `theme.style(ColorRole::Border)` | Rounded inactive borders, hairline `─` / `│` dividers |
| `--term-border-strong` | `theme.keycap_style()` / `border_strong_color()` | Elevated rule highlights, keycap pill backgrounds (`[Ctrl+K]`) |
| `--term-fg` | `theme.style(ColorRole::Fg)` | Standard body copy & table rows |
| `--term-fg-bright` | `theme.bright_style()` | Focused titles, KPI headline values, active prices |
| `--term-fg-muted` | `theme.style(ColorRole::Muted)` | Column headers, secondary metadata, timestamps |
| `--term-accent` | `theme.style(ColorRole::Accent)` | Brand emblem, active indicators, chart EMA/mean accents |
| `--term-accent-fg` + `--term-accent` | `theme.badge_style(surfaces.accent_fg, palette.get(ColorRole::Focus))` | Active workspace badge, active tab/filter pill |
| `--term-up` / `--term-up-fg` | `theme.movement_style(Movement::Up)` / `badge_style` | Positive candles, bids, wins, nominal health badges |
| `--term-down` / `--term-down-fg` | `theme.movement_style(Movement::Down)` / `badge_style` | Negative candles, asks, drawdowns, error/kill badges |
| `--term-warn` / `--term-warn-fg` | `theme.style(ColorRole::Warn)` / `badge_style` | `[PAPER]` mode badge, elevated telemetry, halt warning |
| `--term-info` | `theme.info_style()` | Volume bars, RSI/oscillator bars, EMA-20 curve, links |
| `--term-selection` | `theme.selection_style()` | Focused table row, active cursor column |

## 3. Terminal Capability & Strict ASCII Parity

- **TrueColor (`COLORTERM=truecolor|24bit`, `WT_SESSION`, WezTerm/Kitty/Ghostty/VSCode/iTerm2):** Paint exact 24-bit RGB.
- **Ansi256 (`TERM=*-256color`):** Deterministic xterm-256 ramp via `Rgb::to_ansi256()`.
- **Ansi16:** Fixed 16-color Euclidean RGB map via `Rgb::to_ansi16()`.
- **Monochrome (`NO_COLOR=1`, `TERM=dumb`):** `strip_colors()` resets `fg`/`bg` on every buffer cell; `Modifier::BOLD`, `Modifier::REVERSED`, and glyphs preserve 100% hierarchy.

| Role | Unicode Glyph | Strict ASCII (`--ascii`) |
| --- | --- | --- |
| Movement Up / Down / Flat | `▲` / `▼` / `=` | `^` / `v` / `=` |
| Feed Live / Stale / Down / Unknown | `●` / `◐` / `○` / `◌` | `o` / `~` / `x` / `?` |
| Focused Pane Icon | `◈` | `*` |
| Price Block Ramp (8 levels) | `▁ ▂ ▃ ▄ ▅ ▆ ▇ █` | `. _ - = + * #` (7 levels) |
| Density Gauge Ramp (4 levels) | `░ ▒ ▓ █` | `. : # @` |
| Box Borders | `╭─╮│╰─╯` / `┏━┓┃┗━┛` | `+-+|+-+` |
