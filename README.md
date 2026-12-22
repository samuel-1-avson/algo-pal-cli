# Algo Pal

Algo Pal (working name in the TUI chrome: `QUANT//OS`) is a terminal-first quantitative research and paper-trading platform written in Rust. One `algopal` binary gives you an interactive TUI, a local daemon that owns the paper ledger, and a CLI for market data, backtesting, risk checks, and audit.

Algo Pal is **paper and testnet only**. Live trading is a compile-time feature that stays off. Nothing in this repository places real-money orders.

Status as of 2026-12-14: Phases 0-4 are complete. Phase 5 (daemon, engine, paper broker, remediation) is in progress with a 7-day paper soak running. Phase 6 (AI) and Phase 7 (MCP and plugins) have not started; those crates are placeholders.

## What works today

- **Market data (public, no API keys).** Venue adapters cover Hyperliquid mainnet and testnet (REST and WebSocket quotes, candles, L2 book, funding and open-interest contexts), Kraken public REST and WebSocket, and Coinbase Exchange candles for history backfill. FX reference rates come from Frankfurter (ECB) and open.er-api. Macro releases come from official ICS files you supply, plus a local override file. The compiled universe has 759 symbols (756 crypto, 3 FX) with per-venue spellings. Yahoo Finance is feature-gated behind `unofficial-sources` and off in default builds.
- **Local history and SQL.** Closed bars are stored as ZSTD Parquet hive partitions under `<data_dir>/history`; prices and volumes are decimal strings, never floats. `algopal sql` runs read-only DuckDB queries over that history (bare `algopal sql` prints a per-symbol bar count).
- **Indicators and strategies.** 23 indicator functions ported from the frozen TypeScript reference (EMA, RSI, MACD, ATR, VWAP, Supertrend, and others), with streaming and batch parity. 14 built-in strategies (`ema_crossover`, `rsi_mean_reversion`, `macd_momentum`, `bollinger_reversion`, `donchian_breakout`, and others), custom YAML strategy files (`validate`, `show`, `explain`), and golden-fixture parity tests.
- **Backtests and scans.** Causal closed-bar backtester with next-bar-open fills and exact decimal money. Chronological walk-forward is available with `--wf`; `--compat` selects compatibility mode. `algopal scan` ranks every built-in strategy on the latest closed bar. `--cpcv` is refused with an explicit message instead of being silently ignored.
- **Paper trading and risk.** Deterministic pre-trade risk gate on every order; `order preview` then `order confirm` (intent valid for 120 seconds) or `order cancel`; marks; positions, orders, and fills; an account-wide kill switch (`halt`, `flatten`, `off`) that records its reason in the ledger; and a SQLite event ledger whose rows are chained with BLAKE3 (`audit verify`, `audit tail`).
- **Daemon, engine, and bots.** One daemon per ledger owns the SQLite store, the paper venue, quotes, and a per-ledger bot registry (`<ledger>.bots.json`). CLI writes route to the daemon over local IPC (Unix socket or Windows named pipe); direct writes are refused while a daemon owns the ledger. Bots support create, list, info, start, pause, resume, stop, halt, clear-halt, and `bots compare` against a backtest of the same bars. Daemon commands: `start`, `run` (foreground), `stop`, `status`, `logs`, `check` (alerts when a daemon that should be running is gone).
- **TUI.** Ratatui with an Elm-style update loop. Five workspaces (Research, Markets, Execution, Intelligence, Governance), 8 colour themes, 5 layout presets, split panes with focus, zoom, and swap, fuzzy command palette (`Ctrl-K`), `:` command line, help modal (`F1` or `?`), a clickable `[KILL]` button with a confirmation dialogue, a read-only daemon watcher, a direct public WebSocket preview (`algopal live`), and a DuckDB `:sql` console. `--plain` renders one static screen; `NO_COLOR` is respected.
- **CLI conventions.** `--json` emits one versioned JSON object; exit codes distinguish success (0), error (1), blocked command or broken audit chain (2), ledger state refusal (3), and unimplemented stub (69). `--store <path>` isolates a ledger; `ALGOPAL_CONFIG_DIR`, `ALGOPAL_DATA_DIR`, `ALGOPAL_CACHE_DIR`, `ALGOPAL_LOG_DIR`, and `ALGOPAL_HISTORY_DIR` override platform paths; `algopal completions <shell>` prints shell completions.

## Install on Windows

From a checkout of this repository (needs PowerShell 5.1 or newer; the release job publishes the same script next to the zip):

```powershell
powershell -ExecutionPolicy Bypass -File scripts\install\install.ps1
```

Once the release carrying the current installer is tagged, the one-liner is:

```powershell
irm https://github.com/samuel-1-avson/algo-pal-cli/releases/latest/download/install.ps1 | iex
```

The installer downloads `algopal-x86_64-pc-windows-msvc.zip`, verifies its SHA-256 against `SHA256SUMS.txt` (failing closed when the checksum file, entry or HTTPS URL is missing), and installs to `%LOCALAPPDATA%\Programs\AlgoPal` on your user PATH. Program and data are kept apart: your ledger, Parquet history and config stay in `%LOCALAPPDATA%\algopal` and `%APPDATA%\algopal`, and deleting the program folder (uninstall) never touches them. Installs that still live in the old `%LOCALAPPDATA%\AlgoPal\bin` folder get a notice that the folder overlaps the data directory and must not be deleted. Re-running the same version is a no-op; a newer release upgrades; pass `-Force` to reinstall or downgrade. The installer logs the version, verified SHA-256, program path and data directory separately.

Scoop and `cargo binstall` use the same release zip (see `packaging/README.md`); the Homebrew formula there is a template until macOS and Linux archives exist. `scripts/install/test-install-lifecycle.ps1` exercises install, upgrade, checksum failures and a simulated uninstall offline.

## Quickstart (5 minutes)

Requirements: Rust stable (the workspace uses edition 2024 and `rust-version = "1.98"`), git, and a terminal of at least 80x24. Node and Python are only needed to regenerate fixtures from the frozen web reference, not to build the Rust binary.

```bash
# From the repository root
cargo build --workspace
cargo run -p ap-cli -- --help
```

The binary is `algopal` in your Cargo target directory (`target/debug/algopal`, or `$CARGO_TARGET_DIR/debug/algopal` when `CARGO_TARGET_DIR` is set). Put that directory on `PATH` for the shorter examples below. Release build: `cargo build --release -p ap-cli`.

**Windows notes.** Export the MSVC environment first: `source scripts/dev/cargo-env.sh` in Git Bash, or `. .\scripts\dev\cargo-env.ps1` in PowerShell. Both helpers contain paths specific to the development host, so adjust the Visual Studio and Windows SDK paths for your machine. Keep `CARGO_TARGET_DIR` outside OneDrive; the workspace debug profile uses `debug = "line-tables-only"` so DuckDB, Arrow, and Parquet debug info does not overflow the MSVC linker. WSL2 (Ubuntu) is the recommended runtime; Linux, macOS, and Windows are all covered by CI.

Try it offline (no network required):

```bash
cargo run -p ap-cli -- doctor              # build version and phase; diagnostics stub
cargo run -p ap-cli -- config path         # print resolved config, data, cache, log dirs
cargo run -p ap-cli -- tui --offline       # interactive TUI with no market feed
cargo run -p ap-cli -- tui --offline --plain   # one static screen to stdout
```

Quit the TUI with `q` or `Ctrl-C`; press `F1` or `?` for the keymap.

Fetch and store public market data (network required):

```bash
algopal quote BTC/USD --provider hyperliquid
algopal candles BTC/USD --tf 1h --limit 20
algopal data backfill BTC/USD --tf 1h --from 2026-01-01
algopal sql "SELECT count(*) FROM candles"
```

Research from the local history store (offline after the backfill above):

```bash
algopal strategy list
algopal backtest --strategy ema_crossover --symbol BTC/USD --tf 1h --from 2026-01-01
algopal scan BTC/USD --tf 1h
```

Run a paper session on an isolated practice ledger (network required for `--live` market data):

```bash
algopal daemon start --store ./practice.sqlite --live --venue hyperliquid --symbols BTC/USD,ETH/USD,SOL/USD
algopal daemon status --store ./practice.sqlite
algopal mark set BTC/USD 60000 --store ./practice.sqlite
algopal order preview BTC buy 0.01 --type market --store ./practice.sqlite
algopal order confirm <INTENT_ID> --store ./practice.sqlite   # INTENT_ID from the preview output
algopal positions --store ./practice.sqlite
algopal audit verify --store ./practice.sqlite
algopal kill halt --reason "practice" --store ./practice.sqlite
algopal daemon stop --store ./practice.sqlite

# Optional: a bot on the same practice ledger
algopal bots create btc-trend --strategy ema_crossover --symbol BTC/USD --timeframe 1m --qty 0.01 --store ./practice.sqlite
algopal bots list --store ./practice.sqlite
algopal bots start <BOT_ID> --store ./practice.sqlite
algopal bots compare <BOT_ID> --store ./practice.sqlite
```

The daemon pumps the paper venue every 250 ms, so paper orders fill only while a daemon (or the `engine`) owns the ledger. A `--store` path writes `<ledger>`, `<ledger>.bots.json`, `<ledger>.daemon.json`, and `<ledger>.daemon.out` beside the file you name. While the bot list cannot be saved, there is also a `<ledger>.bots.json.unsaved`, which keeps stopped bots stopped over a restart.

## TUI preview

The block below is copied from the snapshot corpus: `crates/ap-tui/snapshots/chrome_markets_80x24.snap`, an 80x24 Markets screen. The prices and `api 0.1.0 online` status are deterministic fixture data, not a live session. The chrome still uses the working name `QUANT//OS`.

```text
 ◈ QUANT//OS   PAPER  │ Markets │ ●◐◌○◌ │ api 0.1.0 online   14:32:07 UTC [KILL]
╭───╮┏ ◈ Watchlist ━━━━━━━┓╭ Chart ─────────── [HD CANDLE] ╮╭ Order Book ──────╮
│ R │┃WATCHLIST · 760     ┃│CHART · BTC/USD · 1h · 48 bars…││ORDER BOOK · BTC/…│
│▌M │┃1 with candles      ┃│┄ ┄ ┄ ┄ ┄ ┄ ┄ ┄╷╷ ┄ │ 119.46   ││ASKS              │
│ E │┃    SYMBOL      CHG ┃│              │██   │          ││a5          -- ███│
│ I │┃  ▲ BTC/USD  +0.83% ┃│┄ ┄ ┄ ┄ ┄ ┄ ╷▄█▀█ ┄╷│ 116.69   ││a4          -- ███│
│ G │┃  · ETH/USD      -- ┃│    ╷╷     ╷█▀╵ █ │█ ◄   115.25││a3          -- ██▓│
│   │┃  · SOL/USD      -- ┃│┄ ╷▄██┄ ┄╷▄█▀╵┄ █▄█▀│ 113.92   ││a2          -- █▓░│
│   │┃  · XAU/USD      -- ┃│ ╷▄█│█  ╷▄█│   ─██│─│          ││a1          -- █░░│
│   │┃  · PAXG/USD     -- ┃││█▀╵┄█┄│█▀╵ ─── ╵╵┄ │ 111.15   ││--- SPREAD --  · …│
│   │┃▲ up · ▼ down       ┃│█▀╵  █▄█▀╵──        │          ││BIDS              │
│   │┃= flat · · no feed  ┃││ ┄ ─██╵─ ┄ ┄ ┄ ┄ ┄ │ 108.38   ││b1          -- █░░│
│   │┃focused · ↑/↓ rows  ┃│ ─── ╵╵             │          ││b2          -- █▓░│
│   │┗━━━━━━━━━━━━━━━━━━━━┛│─ ┄ ┄ ┄ ┄ ┄ ┄ ┄ ┄ ┄ │ 105.61   ││b3          -- ██▓│
│   │╭ Calendar ──────────╮│█▆▇▇▇██▇▇▇▇█▆▇▇▇██▆▇│ VOL      ││b4          -- ███│
│   ││CALENDAR · ECONOMIC…││01/02 04:00 → 01/02 23:00      ││b5          -- ███│
│   ││No scheduled econom…│╰───────────────────────────────╯╰──────────────────╯
│   ││Times are UTC; the …│╭ News ─────────────────────────────────────────────╮
│   ││Feed: online        ││NEWS · MARKET INTELLIGENCE                         │
│^K ││                    ││No verified headlines loaded.                      │
│^J ││                    ││The pane stays empty until a news feed is connecte…│
│ » ││                    ││Feed: online                                       │
╰───╯╰────────────────────╯╰───────────────────────────────────────────────────╯
 quant@os:~$  :  cmd  ^K  palette  ↑/↓  row  F1  help          ^O  Exec Log (0)
```

Controls shown in the footer: `:` opens the command line, `Ctrl-K` the palette, `F1` help, `Ctrl-O` the execution log drawer. Other defaults: `r`/`m`/`e`/`i`/`g` switch workspace, `h`/`j`/`k`/`l` or `Tab` move focus, `z` zooms a pane, `s` swaps panes, `q` or `Ctrl-C` quits. Try other looks with `algopal tui --theme amber --preset scalping` (themes: `obsidian`, `alabaster`, `amber`, `green`, `mono`, `dos`, `cyber`, `contrast`; presets: `default`, `scalping`, `swing`, `quant`, `ops`).

## Safety model

- **Paper and testnet only.** Live trading is a compile-time Cargo feature that is never enabled in released builds. `--mode live` is refused; the order ticket shows `Live Gate LOCKED (compile-time off)`. No exchange order-placement adapter exists yet: the only venue is the in-process paper venue, and `--venue hl-testnet` selects public testnet market data for preview, not trading.
- **Exact money.** `Price`, `Qty`, and `Money` are `rust_decimal` types. Config, ledger, and Parquet history keep decimal values exact; floating point is used only for indicator math.
- **No lookahead.** Strategies evaluate closed bars only; backtests fill at the next bar's open.
- **One writer.** The daemon that owns a ledger is the only process that mutates trading state. Every mutation is an event carrying an `Actor`; CLI commands route writes over IPC and are refused when a daemon already owns the store.
- **Risk gate and kill switch.** Every order passes the deterministic pre-trade risk gate on `order preview` and is re-checked on `order confirm`; intents expire after 120 seconds. The kill switch is account-wide (`halt` stops new orders, `flatten` closes positions, `off` re-engages) and each change records its reason in the ledger. The TUI `[KILL]` button requires a confirmation dialogue.
- **Tamper-evident audit.** Ledger rows are chained with BLAKE3. `algopal audit verify` recomputes the chain and exits 2 at the first break.
- **Local IPC.** The daemon endpoint is derived from the ledger path: a Unix socket (mode 0600, same-uid peer check) or Windows named pipe (`\\.\pipe\algopal-<hash>`, rejects remote SMB clients). Callers present a random token from a per-client key file; the daemon removes its key files on clean stop.
- **No silent stubs.** Commands scheduled for later phases return exit code 69 and an explicit stub outcome; they never exit 0 without doing work.

## Zero-Telemetry Guarantee

Algo Pal has no analytics, no telemetry, no crash reporting, no advertising identifiers, no user accounts, no update beacons, and no phone-home of any kind. A static scan of all non-test Rust sources found zero telemetry or analytics endpoints; the outbound hosts in the tree are public venue market-data and reference-rate APIs, plus a preconfigured loopback Ollama URL (`127.0.0.1:11434`) and loopback-only MCP bind for features that are still stubs. See `docs/rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md` section 2.3.

What leaves your machine is limited to the provider requests you invoke: `quote`, `candles`, `book`, `data backfill`, `data warm`, `live`, `tui` in its default streaming mode, and a daemon started with `--live`. Use `tui --offline` (or `--plain`) for a no-network session; backtests, `sql`, calendar import, and audit run locally. `docs/PRIVACY.md` lists every file Algo Pal writes and shows how to verify these claims yourself.

## Limitations

- **Not v1.0 yet.** Phase 5 remediation is active and a 7-day paper soak is still running; Phase 6 (AI) and Phase 7 (MCP, plugins) are not started.
- **Stubs.** `ask`, `agent`, and `secrets` (Phase 6) and `mcp` and `plugin` (Phase 7) are placeholder crates and typed stubs; `crates/ap-ai`, `crates/ap-mcp`, and `crates/ap-plugin` contain no implementation. `config edit`, `risk set`, `bots logs`, `audit export`, and `strategy promote` also return stubs. `doctor` reports only version and phase; the full diagnostic suite is planned for Phase 9. `backtest --cpcv` always refuses; use `--wf`. `NO_COLOR` and plain rendering exist, but a full accessibility audit is still open.
- **Data coverage.** The compiled universe is 756 crypto symbols (including tokenized gold XAUT/USD) and 3 FX pairs (EUR/USD, GBP/USD, AUD/USD). Equities, commodities, and indices are not in the free universe, and the Yahoo adapter is off unless you build with `unofficial-sources`. The BLS calendar feed is never fetched; supply a locally downloaded ICS file. Stored L2 depth is whatever the venue streams, not full depth.
- **Single user, single machine.** The daemon and IPC are local-only; there is no HTTP API, remote access, or multi-user role model. On Windows the named pipe uses the default security descriptor (owner, Administrators, SYSTEM) rather than a current-user-only DACL; the Unix socket path is exercised by CI rather than on Windows. Alerts rely on the OS desktop notification service.
- **Operational gaps.** `algopal backup create` and `algopal backup restore` cover the ledger, the bot list and `config.toml`. Strategies, alert rules and calendar overrides are not in a backup, and candle files are only listed; see runbook R3 in `docs/rust-tui/OPERATIONS.md`. Nothing makes backups on a schedule. Release artifacts are Windows x64 only: a PowerShell installer, a Scoop manifest and `cargo-binstall` metadata; the Homebrew formula is a template and no macOS or Linux archives or winget manifest are published yet. There is no signing pipeline; `scripts/dev/release.ps1` and `scripts/install/install.ps1` are Windows-oriented PowerShell scripts.
- **Naming and model assumptions.** The TUI chrome still displays `QUANT//OS`. The market-data adapters, paper venue, and risk checks are proven against fixture data and paper sessions, not live-money reconciliation. Testnet order execution is not implemented.

## Documentation

- `docs/rust-tui/PROGRESS.md`: phase status, decisions log (`D-NNN`), backlog (`B-NN`), blockers, build log
- `docs/rust-tui/PLAN_V2_STATUS.md`: live execution board, active slice and guardrails
- `docs/rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md`: the 45+2 package plan to v1.0, Gates G1-G7
- `docs/rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md`: phases, deliverables, exit criteria, parity contract
- `docs/rust-tui/TARGET_ARCHITECTURE.md`: target Rust architecture
- `docs/rust-tui/FEATURES_AND_TECH_STACK.md`: feature matrix, indicators, strategies, crates
- `docs/rust-tui/RELEASING.md`: release and preflight commands
- `docs/PRIVACY.md`: what Algo Pal stores locally and how to verify zero telemetry
- `docs/DATA_LICENSING.md`: what data is in the tree, where it came from, and what is claimed about venue data
- `SECURITY.md`: vulnerability reporting, scope, and the retired legacy web passcode
- `CONTRIBUTING.md`: build/test commands, golden rules, commit and documentation conventions
- `LICENSE`, `LICENSE-MIT`, `LICENSE-APACHE`: dual-license texts (`MIT OR Apache-2.0`)
- `docs/ARCHITECTURE_AND_SECURITY.md`: provider matrix and security model notes from the frozen web reference (historical)
- `AGENTS.md`: working rules, golden rules, and repository map

## License and contributing

Algo Pal is dual-licensed under `MIT OR Apache-2.0`: see `LICENSE`, `LICENSE-MIT`, and `LICENSE-APACHE`. Contributions are accepted under the same dual license unless stated otherwise; read `CONTRIBUTING.md` and `SECURITY.md` before sending a pull request. The working rules live in `AGENTS.md` and the decision log in `docs/rust-tui/PROGRESS.md`: one small change at a time, a failing test first, targeted tests, then the full gate (`bash scripts/dev/plan-gate.sh full` or `scripts/dev/preflight.ps1`), real-binary verification, and owner approval before commits, pushes, merges, or deletions. Branch names follow `phase-N/<slug>`. Do not commit secrets, real user paths, or live-trading code.
