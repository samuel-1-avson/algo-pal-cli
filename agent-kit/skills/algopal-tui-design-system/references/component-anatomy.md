# QUANT//OS Component Anatomy (Web → Ratatui Reference)

Cell-level blueprints matching the web reference's 4-zone shell and core panels.

## 1. Top Status Bar (3-Zone Layout)

Drop priority guarantees the Brand (`Left`), `[PAPER]` badge, UTC/NY clock, and `[KILL]` (`Right`) never clip even at 80 cols.

**Standard 1-Row Chrome (default at height < 44 or compact density):**
```text
 ◈ QUANT//OS  [BTC/USD ▾ $89,700.0 +1.42%] │ [PAPER]  LIVE 2/2  EQ $100,000.00 │ 14:32:07 UTC  NY 09:32  [THEME]  [KILL]
```

**Expanded 3-Row Chrome (optional at width >= 160 & height >= 44, mirrors TopStatusBar + compact AsciiSystemClock):**
```text
 ◈ QUANT//OS   BTC/USD $89,700.0 ▲ +1.42% │ [PAPER]  ● HL ● KR  LIVE 2/2 │ UTC █▀█ ▄ ▀▀█   NY █▀█ ▄ ▀▀█   [NYSE OPEN] │ [KILL]
   QUANT//OS   HYPERLIQUID · 15m · LIVE   │ EQ $100,000.00  FX USD        │     █▀█   ▀█▀      ▀▀█   ▀█▀  Display ▾  │ [STOP]
```

## 2. Live Telemetry Strip (Optional 1–2 Row Band Below Status Bar)

Mirrors `AsciiTerminalStrip.tsx` + `AsciiTelemetryBar.tsx`:
```text
 ▄▀▀▄ █ █ ╱╱ │ PULSE BTC/USD ▁▂▃▄▃▅▆▇█ +1.42% │ RSI ▓▓▓░░░░░░ 48.2 │ L2 ▓▓▓▓▓▓░░░ 62%B │ FR 1.4ms │ NET 18ms │ OMS 0/m  ░▒▓█
```
- `PULSE` sparkline uses `Up`/`Down` based on 24h change; `RSI` bar uses `info_style()`; `L2` bar uses `Up`.
- Telemetry gauges (`FR` frame render time in Rust, replacing JS event-loop lag) classify into `NOMINAL` (`Accent`/`Up`), `ELEVATED` (`Warn`), and `CRITICAL` (`Danger`).

## 3. Collapsible Workspace Nav Rail

Mirrors `WorkspaceNavRail.tsx`: toggleable between **Compact (5 cols)** and **Expanded (20 cols)** via `[b]` or clicking the collapse toggle.

**Expanded (`20` cols, `surface_alt_style()`):**
```text
╭─ NAV ────────[«]─╮
│ >K Palette   ^K  │
│ >_ AI Term   ^J  │
├──────────────────┤
│ ◈ 1 Research     │  <- badge_style(accent_fg, focus)
│   2 Markets      │
│   3 Execution  2 │  <- live open-positions badge
│   4 Intel      1 │  <- live scanner/alert badge
│   5 Governance   │  <- shows HALT (Danger) if kill switch active
╰──────────────────╯
```

**Compact (`5` cols):**
```text
╭───╮
│ ◈R│
│  M│
│  E│
│  I│
│  G│
╰───╯
```

## 4. ASCII Price History Matrix & Ribbon Card (`AsciiDataVisualizer`)

Directly mirrors the centerpiece chart in the web screenshot (`BTC/USD · 15m · HYPERLIQUID · 48 bars`):
```text
 ◈ Price History  BTC/USD · 15m · HYPERLIQUID · 48 bars · ● LIVE       [Matrix|Ribbon] [24B|48B|72B] [Vol:ON] [Copy]
 O $89,450.0  H $89,890.0  L $89,320.0  C $89,700.0  ▲ +0.28%  V 1.42K  │  CURSOR BAR #48 · 14:30 UTC
────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
 89,900 ┤                          ▄█                                      ██
 89,650 ┤            ▆█  ██      ▄███   ▄▄                ▄█▄      ▄▆█    ███  ██
 89,400 ┤    ▄█▄    ███  ███    █████  ████     ▄█       █████    █████  ████  ███
 89,150 ┤   █████  ████  ███▄  ██████  █████   ████  ▄▆ ███████  ██████  ████  ███
────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
    VOL │   ▁▂▃▄█  ▂▅█▃  ▄▆█▂  ▃▄██▆▄  ▂▃▅▆▃   ▃▄▆█  ▃▅ ▂▄▆████  ▃▅▇██▆  ▂▄▆█  ▃▅█   <- info_style() (#38bdf8)
        └───────────────────────────────────────────────────────────────────────────────────────────────────────────────
 High $89,890.0   Low $89,120.0   Mean $89,482.5   Range 0.86%   [c] HD Chart  [←/→] Inspect  [y] Copy ASCII
```
- Green (`Up`) columns when `close >= open`, Red (`Down`) columns when `close < open`.
- Hover/keyboard crosshair cursor (`←/→`) highlights one column with `selection_style()` and updates the right-aligned OHLCV inspector readout in real time.

## 5. Strategy Manager & Execution Log Panels

**Strategy Manager (`StrategyManager.tsx`):**
```text
 ◈ Strategy Manager · 14 Registered · Causal Backtest Metrics        [All|Active|Paused] [Sort:Status] [Bars:ON]
 BOT / STRATEGY      SYMBOL    TF   STATUS      PRED ACC            WIN RATE            TRADES   REALIZED PNL
────────────────────────────────────────────────────────────────────────────────────────────────────────────────
 momentum_breakout   BTC/USD   15m  [PAPER]     [======....] 61.4%  [=====.....] 54.0%      42    ▲ +$1,240.50
 mean_reversion      ETH/USD   1h   [PAUSED]    [=====.....] 52.0%  [====......] 48.1%      19    ▼   -$185.20
```

**Execution Log Terminal (`ExecutionLogTerminal.tsx`):**
```text
 ◈ Execution Log  [All|Trades|Alerts|Engine]  [INFO:12][OK:4][WARN:2][ERR:0][CRIT:0]   / Filter...   [FOLLOW ●]
────────────────────────────────────────────────────────────────────────────────────────────────────────────────
▎14:31:52 UTC  [OK  ] [TRADE] BTC/USD · Intent confirmed LIMIT BUY 0.05 @ $89,680.0 (Latency 1.2ms)
▎14:31:04 UTC  [WARN] [ALERT] ETH/USD · Spread widened 4.8 bps (> 4.0 threshold)
```
- Left `▎` gutter colored per severity (`Info`, `Up`, `Warn`, `Down`, `Danger`) with soft background tint only when `WARN`/`ERROR`/`CRITICAL`.

## 6. Persistent Command Footer (`CommandBar.tsx`)

```text
 quant@os:~$ bt momentum BTC/USD 15m                         [Tab] complete: backtest run momentum  │  ^L Logs  F1 Help
```
- Pressing `:` focuses the `quant@os:~$` prompt cleanly in the footer bar; pressing `↑`/`↓` recalls command history; `Tab` accepts ghost-text suggestion; output expands in an overlay drawer toggleable without shifting the layout.
