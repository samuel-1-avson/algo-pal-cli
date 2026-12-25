# Algo Pal Privacy and Zero-Telemetry Guarantee

Algo Pal is a local, single-user tool for quantitative research and paper trading. It runs no service, creates no account and collects no usage data. This page says which servers it contacts and when, what it stores on your computer, what a backup leaves out, and how you can check all of that.

## Zero-Telemetry Guarantee

Algo Pal contains no analytics, no usage metrics, no crash reporting, no error-tracking SDK, no advertising identifiers, no update checker, no remote configuration, and no phone-home requests.

No request carries an installation ID, a user ID, a machine fingerprint, or anything from your ledger. The one exception is a price alert that you send to your own webhook; see below.

## Where Algo Pal connects

Nothing is contacted until you start something that needs it.

**Prices.** A price server sees your IP address, the symbols and dates that you ask for, and usually the program name `algopal/0.1`. None of them needs an account.

| Server | What for | When |
| --- | --- | --- |
| `api.kraken.com` | Prices, order books and history | `quote`, `candles`, `book` and `data backfill` ask here first when Kraken has the symbol; also `data warm`, the app, and `bots compare` for bots with Kraken prices |
| `ws.kraken.com` | Live prices | The app, `tape`, and `live` or a daemon with `--venue kraken` |
| `api.hyperliquid.xyz` | Prices, order books and history, also live | The app, `tape`, `live`, a daemon with `--live`, `tour`, `data warm`, `bots compare`, and the commands above for a symbol that Kraken does not have or with `--provider hyperliquid` |
| `api.hyperliquid-testnet.xyz` | The same, from the test network | Only with `--venue hl-testnet` |
| `api.exchange.coinbase.com` | History, and the time of day | `data backfill` with `--provider coinbase` or for a symbol that only Coinbase has; `data warm` and the app; `doctor --online` for the time |
| `ws-feed.exchange.coinbase.com` | Live prices of symbols that only Coinbase has | The app and `tape` |

**Webhooks.** Off until you switch them on. The receiver sees your IP address and the text of the alert: the symbol, the condition and the price. The program sends to no other server than these four, and only to an address that you stored.

| Server | What for | When |
| --- | --- | --- |
| `discord.com` | A price alert to your Discord channel | Both switches below are on, and a rule fires |
| `discordapp.com` | The same, with an older Discord address | As above |
| `api.telegram.org` | A price alert to your Telegram chat | As above |
| `hooks.slack.com` | A price alert to your Slack channel | As above |

**Named in the program, and not contacted by this build.**

| Server | Why its name is there |
| --- | --- |
| `api.frankfurter.dev` | A source for currency rates that no command uses yet |
| `open.er-api.com` | A second such source |
| `www.exchangerate-api.com` | Only text: it has to be named as the origin of the rates of `open.er-api.com` |
| `query1.finance.yahoo.com` | Compiled in only with the Cargo feature `unofficial-sources`, which is off |
| `json-schema.org` | Only text: the description of an MCP tool names with it the rules that it follows |

Two addresses on your own computer are in the default settings for planned features and are not contacted either: `http://127.0.0.1:11434` for a local AI model, and `127.0.0.1:7878` for an MCP server over HTTP.

## When, and how to switch it off

| What leaves the computer | What starts it | Switch |
| --- | --- | --- |
| Requests for prices | `quote`, `candles`, `book`, `tape`, `live`, `data backfill`, `data warm` and `bots compare` | Do not run them |
| Requests for prices | Opening the app (`algopal`, `algopal tui`). It shows live prices, and loads and stores history for its symbols | `algopal --offline` |
| Requests for prices | `tour`, for its example data | `tour --offline` uses data that is in the program |
| Requests for prices | A daemon that you start with `--live` | Leave `--live` out |
| A request for the time | `doctor --online` | Off without `--online` |
| A price alert to your webhook | A running daemon, when a rule fires | Off by default. It needs `alerts.webhooks_enabled = true` in the settings **and** a rule with `--webhook-ref` |

Everything else works on local files only: `backtest`, `scan`, `sql`, `strategy`, `calendar` (it reads calendar files that you downloaded), orders, risk limits, `audit`, `backup` and the rest. [COMMANDS.md](COMMANDS.md) says it for every command.

Desktop notifications stay on your computer. The daemon shows them through the operating system; `alerts.desktop = false` turns them off.

`ask`, `agent` and `plugin` do nothing in this build, so they contact nobody. `mcp clients` changes a local file.

`mcp serve` contacts no server either. It talks to your daemon and to the program that started it, for example Hermes, Claude Code or Codex. **That program usually sends what it reads to the company behind its language model.** Nothing can be read until you let the program in with `algopal mcp clients grant <NAME>`; `algopal mcp clients revoke <NAME>` ends it, and `mcp.stdio = false` in the settings keeps the server from starting at all. It can read these things:

- the health of the daemon: version, times, price feed, trading loop, size and speed of the ledger file, and what needs your attention;
- **the paper account**: cash and worth, the result of the day and of each book, open positions, open orders and fills, with prices, amounts, times and the numbers of orders;
- **the history of the ledger**, back to its first entry: every order, fill, fee, stored price, deposit, and change of the limits or the kill switch, with the time, the time zone of the trading day, the numbers of bots, and which program asked for it (`cli`, `app` or the name of an MCP client);
- the risk limits and the kill switch;
- the last price that the daemon recorded for each symbol, and all price bars that are stored on this computer. The terms of a venue can forbid passing its prices on; see [DATA_LICENSING.md](DATA_LICENSING.md#live-market-data-fetched-by-connectors);
- the built-in strategies, which are the same for everybody.

The path of the ledger and the number of the account are not in it. Neither are the texts in the history, such as the reason that you gave for a kill switch or why an order was refused. The texts of alerts and faults are: they can name a bot, a symbol with a price, or a file, and with the file your user name.

The program can also send the text of a strategy to have it checked or explained. That text stays in the memory of `mcp serve`: it is not stored, not written to a log, and not sent to the daemon. No tool reads the strategy files on your disk.

The same data can also be read by an address under `algopal://` that the host asks for as a resource: the health, the paper account with its positions and open orders, the newest entries of the ledger, one strategy, and stored price bars. A resource asks the daemon in the same way as the tool of that data.

An update can bring more tools that read, and a program that you let in before can use them. `algopal mcp clients list` shows who has access.

## What Algo Pal stores locally

`algopal config path` prints the folders. They are on Windows `%APPDATA%\algopal` for settings and `%LOCALAPPDATA%\algopal` for data, on Linux `~/.config/algopal` and `~/.local/share/algopal`, and on macOS the matching Application Support folders. These variables replace them: `ALGOPAL_CONFIG_DIR`, `ALGOPAL_DATA_DIR`, `ALGOPAL_CACHE_DIR`, `ALGOPAL_LOG_DIR` and `ALGOPAL_HISTORY_DIR`.

**Settings folder**

- `config.toml` and `calendar_overrides.toml`: you write these. No command creates or changes them, except `backup restore`.
- `tui.toml` and `layouts/`: the theme and the layouts that you save in the app.
- `tearsheets/`: research reports that you export in the app with `F7`.

**Data folder**

- `ledger.sqlite`, with `-wal` and `-shm` files of SQLite while it is open: the paper account with every order, fill and change. After `store migrate` there is also the old version, `<ledger>.v2.bak` or `.v1.bak`.
- `<ledger>.bots.json`: the bots. `<ledger>.bots.json.unsaved` is there only while a change could not be saved.
- `<ledger>.alerts.json`: price alert rules, what they did, and imported rules that cannot be used. It holds the **name** of a webhook secret, never the address. `<ledger>.alerts.lock` is empty.
- `<ledger>.mcp-clients.json`: the MCP clients that you let in, with name, number and time, and no keys. `<ledger>.mcp-clients.lock` is empty.
- `<ledger>.daemon.json` and `<ledger>.daemon.out`: whether the daemon runs, and what it printed when it started.
- `<ledger>.restore-journal` and `restore-<time>.incoming/`: only while `backup restore` works. `before-restore-<time>/` holds what a restore with `--force` replaced, until you delete it. There can be one beside `config.toml` too.
- `strategies/`: strategies that you promoted or imported, and `strategies/drafts/`.
- `history/`: stored prices as Parquet files, with `warm-universe.log` and `warm-universe.stamp`.
- `logs/`: one log file a day; the daemon keeps 14. Every request of an MCP client is in it.

With `--store ./practice.sqlite` the ledger and all `<ledger>.…` files are beside the file that you name.

**Keys of the running daemon.** Other programs of your account talk to the daemon through a Unix socket under `$XDG_RUNTIME_DIR` or the temp folder, or through a Windows named pipe `\\.\pipe\algopal-<hash>`. Beside the socket, and on Windows in `%LOCALAPPDATA%\algopal\run`, are two small files with random keys (`*.token`, and `*.app.token` for the app), and one more for each MCP client that you let in (`*.mcp-<name>.token`). They are made at every start, never logged, and removed when the daemon stops cleanly. On Unix only your account can read them. On Windows the pipe uses the default permissions: you, administrators and the system.

**Secrets.** `algopal secrets set` stores a value in the keyring of the operating system, under the service name `algopal-ipc`, together with a list of the names. A value is read when you ask for it, when `audit export` signs, and when an alert goes to a webhook. If the keyring cannot be used, a variable `ALGOPAL_SECRET_<NAME>` takes its place. There are no exchange keys and no account data of a real broker anywhere in the program.

The default settings mention `keyring:anthropic`. That is a name for a planned feature, and nothing reads it.

**Files that you ask for** go where you say: `backup create --out`, `audit export --out`, `backtest --export-html`, `strategy new`. `tour` works in a folder of its own under the temp folder, deletes it at the end, and leaves only its report there.

## What a backup leaves out

Nothing is uploaded, synchronised or backed up by itself. `algopal backup create --out <folder>` copies the ledger, the bot list and `config.toml` into a folder that you name. It does **not** copy:

- the stored prices (`history/`); the backup has only a list of them with checksums;
- strategies and drafts (`strategies/`);
- price alert rules and events (`<ledger>.alerts.json`);
- the MCP clients that you let in (`<ledger>.mcp-clients.json`);
- `calendar_overrides.toml`;
- what the app saved: `tui.toml`, `layouts/` and `tearsheets/`;
- logs and daemon records;
- the keys of the daemon and everything in the keyring. These are never in a backup, so note your secrets elsewhere.

The command lists the files it left out. Copy the ones you need yourself, and keep a copy on another disk. [Runbook R3](rust-tui/OPERATIONS.md#r3--data-corruption-and-event-store-recovery) says how to restore.

A backup holds your complete paper account and your settings in readable form. Treat it like the originals.

## How to verify

The tests check this page against the program. From the repository root:

```bash
cargo nextest run -p ap-cli public_docs
```

They fail when the source code names a server that is not in the tables above, when a table names one that the code does not have, when a command is missing in [COMMANDS.md](COMMANDS.md), or when the build gets a package of a known analytics or crash-reporting vendor.

To see for yourself, look at the connections of a running program. In PowerShell:

```powershell
Get-NetTCPConnection -OwningProcess (Get-Process algopal).Id
```

`algopal --offline` and a daemon without `--live` have none, and PowerShell then says that it found no matching object. You can also block the program in your firewall: everything but the commands in the second table works as before.

Building the program and running its tests downloads packages through Cargo. The finished program does not contact those servers.

## Changes and contact

A new feature that uses the network has to be described here and in `README.md` before it ships. Telemetry would have to be strictly opt-in; the policy today is that there is none. This page is about the Rust program `algopal`. The old web application and the Python code in this repository are historical reference code and not part of it.

Questions or reports about privacy: open an issue in the project's GitHub repository, https://github.com/samuel-1-avson/algo-pal-cli. For a security problem use the private form in [SECURITY.md](../SECURITY.md).
