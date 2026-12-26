# Algo Pal

Algo Pal (working name in the TUI chrome: `QUANT//OS`) is a terminal-first quantitative research and paper-trading platform written in Rust. One `algopal` binary gives you an interactive TUI, a local daemon that owns the paper ledger, and a CLI for market data, backtesting, risk checks, and audit.

Algo Pal is for **paper trading only**. Live trading is a compile-time feature that stays off. This build sends no order to any exchange, not even to a test network.

Status as of 2026-12-25: Phases 0-4 are complete. Phase 5 (daemon, engine, paper broker, remediation) is in progress. No long paper run is active: the last two ended early, on 2026-12-15, and a new one of seven days has not started. Until it is done, do not expect proof that a daemon runs for days without help. Phase 6 (AI) has not started. Of Phase 7 (MCP and plugins) the MCP server has begun, with fifteen tools that read the health of the daemon, prices and stored price bars, the paper account and its history, the risk limits and the built-in strategies, that check and explain a strategy text, and that run bounded in-memory historical backtests, walk-forward validation, CPCV, and eight-check reality checks of a built-in strategy, and with read resources under `algopal://`. Plugins are not built. [PLAN_V2_STATUS.md](docs/rust-tui/PLAN_V2_STATUS.md) is the dated live board.

## What works today

[docs/COMMANDS.md](docs/COMMANDS.md) lists every command as supported, experimental or planned, and says which ones use the network. It is generated from the program, and the tests keep it up to date.

- **Market data (public, no API keys).** Venue adapters cover Hyperliquid mainnet and testnet (REST and WebSocket quotes, candles, L2 book, funding and open-interest contexts), Kraken public REST and WebSocket, and Coinbase Exchange candles and live prices. Adapters for FX reference rates (Frankfurter and open.er-api) exist, but no command uses them yet. Macro releases come from official ICS files you supply, plus a local override file. The compiled universe has 759 symbols (756 crypto, 3 FX) with per-venue spellings. Yahoo Finance is feature-gated behind `unofficial-sources` and off in default builds.
- **Local history and SQL.** Closed bars are stored as ZSTD Parquet hive partitions under `<data_dir>/history`; prices and volumes are decimal strings, never floats. `algopal sql` runs read-only DuckDB queries over that history (bare `algopal sql` prints a per-symbol bar count).
- **Indicators and strategies.** 23 indicator functions ported from the frozen TypeScript reference (EMA, RSI, MACD, ATR, VWAP, Supertrend, and others), with streaming and batch parity. 14 built-in strategies (`ema_crossover`, `rsi_mean_reversion`, `macd_momentum`, `bollinger_reversion`, `donchian_breakout`, and others), custom YAML strategy files (`strategy new`, `validate`, `promote`), which so far run only as candidates in a shadow trial beside a paper bot, and golden-fixture parity tests.
- **Backtests and scans.** Causal closed-bar backtester with next-bar-open fills and exact decimal money. Chronological walk-forward is available with `--wf`; `--compat` selects compatibility mode. `--cpcv` adds purged cross-validation, and `--export-html` writes a report file. `algopal scan` ranks every built-in strategy on the latest closed bar. All of this reads stored prices, so run `data backfill` first.
- **Paper trading and risk.** Deterministic pre-trade risk gate on every order; `order preview` then `order confirm` (intent valid for 120 seconds) or `order cancel`; marks; positions, orders, and fills; an account-wide kill switch (`halt`, `flatten`, `off`) that records its reason in the ledger; and a SQLite event ledger whose rows are chained with BLAKE3 (`audit verify`, `audit tail`, and a signed `audit export`). `risk show` and `risk set` read and change the limits; `paper deposit`, `withdraw` and `reset` change the paper cash.
- **Daemon, engine, and bots.** One daemon per ledger owns the SQLite store, the paper venue, quotes, and a per-ledger bot registry (`<ledger>.bots.json`). CLI writes route to the daemon over local IPC (Unix socket or Windows named pipe); direct writes are refused while a daemon owns the ledger. Bots support create, list, info, start, pause, resume, stop, halt, clear-halt, `logs`, and `bots compare` against a backtest of the same bars. Daemon commands: `start`, `run` (foreground), `stop`, `status`, `health` (for monitoring), `logs`, `rotate-auth` (new keys), `check` (alerts when a daemon that should be running is gone).
- **Price alerts.** `alerts add` makes a rule for a price, the RSI or a drawdown. A running daemon checks the rules, records what fired and shows a desktop notification. Sending to a webhook is possible and off until you switch it on.
- **MCP server (experimental).** A program with a language model, such as Hermes, Claude Code or Codex, can start `algopal mcp serve --stdio --client <NAME>` and ask your daemon through it. It works after you let the name in with `algopal mcp clients grant <NAME>`. So far it can read the health of the daemon, the last recorded price of a symbol, the price bars stored on your computer, the paper account with its positions, orders and fills, the history in the ledger, the risk limits, and the built-in strategies, it can have a strategy text checked and explained, and it can run bounded in-memory historical backtests, walk-forward validation, combinatorial purged cross-validation (CPCV), and eight-check reality checks of a built-in strategy over stored closed bars; [docs/COMMANDS.md](docs/COMMANDS.md#mcp-tools-and-plugin-kinds) lists the tools. It can also read resources under the `algopal://` scheme: the health of the daemon, the paper account with its positions and open orders, the newest entries of the ledger page by page, one strategy, and stored price bars page by page, the same data the tools give. No tool changes or approves anything. Every answer wraps its data in an envelope with a schema version, source, as-of time and an `untrusted` mark, and failures carry a stable code such as `VALIDATION_ERROR`, `FORBIDDEN_TIER`, `RATE_LIMITED` or `DAEMON_UNAVAILABLE`. Each client has its own rate limit: 60 read requests a minute with a burst of 15, and 10 research requests a minute with a burst of 2 and at most 2 running at once. [Runbook R8](docs/rust-tui/OPERATIONS.md) says how to set it up.
- **Backup and repair.** `backup create` and `backup restore`, `store migrate`, `ledger compact`, `db vacuum`, `doctor`, and `import web-sqlite` for rules and strategies of the old web app.
- **TUI.** Ratatui with an Elm-style update loop. Five workspaces (Research, Markets, Execution, Intelligence, Governance), 8 colour themes, 5 layout presets, split panes with focus, zoom, and swap, fuzzy command palette (`Ctrl-K`), `:` command line, help modal (`F1` or `?`), a clickable `[KILL]` button with a confirmation dialogue, a paper order ticket (`F8`), a view of the running daemon, a direct public WebSocket preview (`algopal live`), and a DuckDB `:sql` console. `--plain` renders one static screen; `NO_COLOR` is respected.
- **CLI conventions.** `--json` emits one versioned JSON object. Exit codes: success (0), error (1), blocked command, broken audit chain or wrong usage (2), no daemon or a refusal by the state of the ledger (3), and a planned command (69). `doctor` exits 0 also when a check fails; read its last line, or `ok` with `--json`. `--store <path>` isolates a ledger; `ALGOPAL_CONFIG_DIR`, `ALGOPAL_DATA_DIR`, `ALGOPAL_CACHE_DIR`, `ALGOPAL_LOG_DIR`, and `ALGOPAL_HISTORY_DIR` override platform paths; `algopal completions <shell>` prints shell completions.

## Install on Windows

The newest release is `v0.1.0` of 2026-12-11. It is older than this page and lacks much of what is described here, so build from source ([Quickstart](#quickstart-5-minutes)) to get all of it. To install the release anyway, run this from a checkout of this repository (needs PowerShell 5.1 or newer; the release job publishes the same script next to the zip):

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

**Windows notes.** Export the MSVC environment first: `source scripts/dev/cargo-env.sh` in Git Bash, or `. .\scripts\dev\cargo-env.ps1` in PowerShell. Both helpers contain paths specific to the development host, so adjust the Visual Studio and Windows SDK paths for your machine. Keep `CARGO_TARGET_DIR` outside OneDrive; the workspace debug profile uses `debug = "line-tables-only"` so DuckDB, Arrow, and Parquet debug info does not overflow the MSVC linker. All checks so far ran on Windows 11. The automatic checks for Linux and macOS are set up and have not run yet, so treat those systems as untested.

Try it offline (no network required):

```bash
cargo run -p ap-cli -- doctor              # checks settings, ledger, disk, memory and daemon
cargo run -p ap-cli -- config path         # print resolved config, data, cache, log dirs
cargo run -p ap-cli -- tour --offline      # guided tour in its own practice folder
cargo run -p ap-cli -- tui --offline       # interactive TUI with no market feed
cargo run -p ap-cli -- tui --offline --plain   # one static screen to stdout
```

Quit the TUI with `q` or `Ctrl-C`; press `F1` or `?` for the keymap.

Fetch and store public market data (network required):

```bash
algopal quote BTC/USD --provider hyperliquid
algopal candles BTC/USD --tf 1h --limit 20
algopal data backfill BTC/USD --tf 1h --from 2026-01-01 --provider coinbase
algopal sql "SELECT count(*) FROM candles"
```

`--provider coinbase` matters here: Coinbase keeps years of bars. Without it the bars come from Kraken, which gives only the newest 720 of each timeframe, and `backtest` then says how many are missing.

Research from the local history store (offline after the backfill above):

```bash
algopal strategy list
algopal backtest --strategy ema_crossover --symbol BTC/USD --tf 1h --from 2026-01-01
algopal scan BTC/USD --tf 1h
```

Run a paper session on an isolated practice ledger (network required for `--live` market data):

```bash
algopal daemon start --store ./practice.sqlite --live --venue hyperliquid --symbols BTC/USD,ETH/USD,SOL/USD
algopal daemon status --store ./practice.sqlite               # repeat until it says "feed live"
algopal order preview BTC buy 0.01 --type market --store ./practice.sqlite
algopal order confirm <INTENT_ID> --store ./practice.sqlite   # INTENT_ID from the preview output
algopal positions --store ./practice.sqlite

# Optional: a bot on the same practice ledger
algopal bots create btc-trend --strategy ema_crossover --symbol BTC/USD --timeframe 1m --qty 0.01 --store ./practice.sqlite
algopal bots list --store ./practice.sqlite                   # shows the BOT_ID
algopal bots start <BOT_ID> --store ./practice.sqlite
algopal bots compare <BOT_ID> --store ./practice.sqlite       # useful once the bot has seen some bars

# Stop: first the trading, then the daemon
algopal kill halt --reason "practice" --store ./practice.sqlite
algopal audit verify --store ./practice.sqlite
algopal daemon stop --store ./practice.sqlite
```

The kill switch stays on after a restart. `algopal kill off --reason "practice again" --store ./practice.sqlite` releases it. Without network, leave out `--live` and set the price yourself: `algopal mark set BTC/USD 60000 --store ./practice.sqlite`. Do not do that while a live feed runs: your order would trade at your price, and the next real price would show the difference as a profit or loss.

The daemon pumps the paper venue every 250 ms, so paper orders fill only while a daemon (or the `engine`) owns the ledger. A `--store` path keeps the ledger and its companions (`<ledger>.bots.json`, `<ledger>.alerts.json`, `<ledger>.mcp-clients.json`, `<ledger>.daemon.json`, `<ledger>.daemon.out` and a few temporary files) beside the file you name. [docs/PRIVACY.md](docs/PRIVACY.md#what-algo-pal-stores-locally) lists all of them. Logs and stored prices stay in the usual data folder.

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

- **Paper only.** Live trading is a compile-time Cargo feature that is never enabled in released builds. `--mode live` is refused; the order ticket shows `Live Gate LOCKED (compile-time off)`. No exchange order-placement adapter exists yet: the only venue is the in-process paper venue, and `--venue hl-testnet` selects public testnet market data for preview, not trading.
- **Exact money.** `Price`, `Qty`, and `Money` are `rust_decimal` types. Config, ledger, and Parquet history keep decimal values exact; floating point is used only for indicator math.
- **No lookahead.** Strategies evaluate closed bars only; backtests fill at the next bar's open.
- **One writer.** The daemon that owns a ledger is the only process that mutates trading state. Every mutation is an event carrying an `Actor`; CLI commands route writes over IPC and are refused when a daemon already owns the store.
- **Risk gate and kill switch.** Every order passes the deterministic pre-trade risk gate on `order preview` and is re-checked on `order confirm`; intents expire after 120 seconds. The kill switch is account-wide (`halt` stops new orders, `flatten` closes positions, `off` releases the switch) and each change records its reason in the ledger. The TUI `[KILL]` button requires a confirmation dialogue.
- **Tamper-evident audit.** Ledger rows are chained with BLAKE3. `algopal audit verify` recomputes the chain and exits 2 at the first break.
- **Local IPC.** The daemon endpoint is derived from the ledger path: a Unix socket (mode 0600, same-uid peer check) or Windows named pipe (`\\.\pipe\algopal-<hash>`, rejects remote SMB clients). Callers present a random token from a per-client key file; the daemon removes its key files on clean stop. An MCP client has a key only after you let it in with `algopal mcp clients grant <NAME>`; it can read and nothing else, and `algopal mcp clients revoke <NAME>` ends that at once.
- **No silent stubs.** Planned commands say so in their help, do nothing, and exit with 69; they never exit 0 without doing work.

## Zero-Telemetry Guarantee

Algo Pal has no analytics, no telemetry, no crash reporting, no advertising identifiers, no user accounts, no update beacons, and no phone-home of any kind. A test compares every server name in the program with the list in [docs/PRIVACY.md](docs/PRIVACY.md) and fails when they differ.

What can leave your machine:

- **Requests for public prices**, from `quote`, `candles`, `book`, `tape`, `live`, `data backfill`, `data warm`, `bots compare`, `tour`, the app in its default mode, and a daemon started with `--live`. Use `tui --offline` (or `--plain`) and `tour --offline` for a session without network. Backtests, `sql`, the calendar and audit run locally.
- **A request for the time**, only with `doctor --online`.
- **A price alert to your own webhook** at Discord, Telegram or Slack. This is off by default. It needs `alerts.webhooks_enabled = true` and a rule with `--webhook-ref`.
- **What an MCP client reads**, when you let one in. Algo Pal gives it only to that program on your computer, but such a program usually sends it to the company behind its language model.

[docs/PRIVACY.md](docs/PRIVACY.md) names each server, each switch and every file Algo Pal writes, and shows how to check it yourself.

## Limitations

- **Not v1.0 yet.** Phase 5 remediation is active; Phase 6 (AI) is not started, and Phase 7 (MCP, plugins) has only begun. No paper run of seven days has been completed: Run 4 ended after 22 h 15 min and Run 5 after 4 h 13 min, both on 2026-12-15.
- **Planned commands.** `ask`, `agent`, `plugin` and `config edit` do nothing yet; `crates/ap-ai` and `crates/ap-plugin` contain no implementation. `mcp serve` has 15 of 21 planned tools, read resources under `algopal://`, and no HTTP transport; resources cannot be subscribed to. Everything else works, see [docs/COMMANDS.md](docs/COMMANDS.md). `NO_COLOR` and plain rendering exist, but a full accessibility audit is still open.
- **Data coverage.** The compiled universe is 756 crypto symbols (including tokenized gold XAUT/USD) and 3 FX pairs (EUR/USD, GBP/USD, AUD/USD). Equities, commodities, and indices are not in the free universe, and the Yahoo adapter is off unless you build with `unofficial-sources`. The BLS calendar feed is never fetched; supply a locally downloaded ICS file. Stored L2 depth is whatever the venue streams, not full depth.
- **Single user, single machine.** The daemon and IPC are local-only; there is no HTTP API, remote access, or multi-user role model. On Windows the named pipe uses the default security descriptor (owner, Administrators, SYSTEM) rather than a current-user-only DACL; the Unix socket path has not run on a real Linux or macOS system yet. Alerts use the OS desktop notification service and, if you switch it on, one webhook per rule; a message that fails is not sent again.
- **Operational gaps.** `algopal backup create` and `algopal backup restore` cover the ledger, the bot list and `config.toml`. Strategies, alert rules, the list of MCP clients, calendar overrides, and saved themes, layouts and reports are not in a backup, and candle files are only listed. Secrets in the OS keyring are never in one. See [what a backup leaves out](docs/PRIVACY.md#what-a-backup-leaves-out) and runbook R3 in `docs/rust-tui/OPERATIONS.md`. Nothing makes backups on a schedule. Release artifacts are Windows x64 only: a PowerShell installer, a Scoop manifest and `cargo-binstall` metadata; the Homebrew formula is a template and no macOS or Linux archives or winget manifest are published yet. Releases are not signed and have no software inventory (SBOM), and the program does not look for updates; `docs/rust-tui/RELEASING.md` lists what is missing. `scripts/dev/release.ps1` and `scripts/install/install.ps1` are Windows-oriented PowerShell scripts.
- **Naming and model assumptions.** The TUI chrome still displays `QUANT//OS`. The market-data adapters, paper venue, and risk checks are proven against fixture data and paper sessions, not live-money reconciliation. Testnet order execution is not implemented.

## Documentation

- `docs/COMMANDS.md`: every command, as supported, experimental or planned (generated)
- `docs/rust-tui/OPERATIONS.md`: monitoring, alert thresholds and runbooks
- `docs/rust-tui/PLAN_V2_STATUS.md`: the dated live board: status, active slice and guardrails
- `docs/rust-tui/PROGRESS.md`: decisions log (`D-NNN`), backlog (`B-NN`), blockers, build log
- `docs/rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md`: the 45+2 package plan to v1.0, Gates G1-G7
- `docs/rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md`: phases, deliverables, exit criteria, parity contract
- `docs/rust-tui/TARGET_ARCHITECTURE.md`: target Rust architecture
- `docs/rust-tui/FEATURES_AND_TECH_STACK.md`: feature matrix, indicators, strategies, crates
- `docs/rust-tui/RELEASING.md`: release and preflight commands
- `docs/PRIVACY.md`: servers and switches, what Algo Pal stores locally, what a backup leaves out
- `docs/DATA_LICENSING.md`: what data is in the tree, where it came from, and what is claimed about venue data
- `SECURITY.md`: vulnerability reporting, scope, and the retired legacy web passcode
- `CONTRIBUTING.md`: build/test commands, golden rules, commit and documentation conventions
- `LICENSE`, `LICENSE-MIT`, `LICENSE-APACHE`: dual-license texts (`MIT OR Apache-2.0`)
- `docs/ARCHITECTURE_AND_SECURITY.md`: provider matrix and security model notes from the frozen web reference (historical)
- `AGENTS.md`: working rules, golden rules, and repository map

## License and contributing

Algo Pal is dual-licensed under `MIT OR Apache-2.0`: see `LICENSE`, `LICENSE-MIT`, and `LICENSE-APACHE`. Contributions are accepted under the same dual license unless stated otherwise; read `CONTRIBUTING.md` and `SECURITY.md` before sending a pull request. The working rules live in `AGENTS.md` and the decision log in `docs/rust-tui/PROGRESS.md`: one small change at a time, a failing test first, targeted tests, then the full gate (`bash scripts/dev/plan-gate.sh full` or `scripts/dev/preflight.ps1`), real-binary verification, and owner approval before commits, pushes, merges, or deletions. Branch names follow `phase-N/<slug>`. Do not commit secrets, real user paths, or live-trading code.
