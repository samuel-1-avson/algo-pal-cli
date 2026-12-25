# Commands: what works today

This file is generated from the help texts and a reviewed list. Do not edit it:
`crates/ap-cli/src/public_docs.rs` says how to write it again, and the tests fail
when it is out of date. The help of a command (`--help` behind it) has its options.

- **Everything is paper trading.** No command sends an order to an exchange.
- **Checked on Windows 11 only.** The automatic checks for Linux and macOS are set
  up and have not run yet.
- **Network** says what a command sends or asks for outside your computer.
  [PRIVACY.md](PRIVACY.md) names the servers and the switches.

## Supported

These work, and tests cover them.

| Command | What it does | Network | Note |
| --- | --- | --- | --- |
| `tui` | Launch the interactive TUI with optional preset, MTF grid, and live WS flags | prices, unless `--offline` | `algopal` alone does the same. The app shows a daemon, can stop its trading and can give it paper orders |
| `live` | Open Markets directly with a read-only live WebSocket feed (`algopal --live`) | prices | |
| `sql` | Run a read-only `DuckDB` SQL query over local Parquet market history | no | Reads the stored prices only |
| `daemon stop` | Stop a running daemon | no | |
| `daemon status` | Report daemon health | no | |
| `daemon health` | Report daemon health for monitoring: uptime, heartbeat age, kill switch and open orders in one document | no | |
| `daemon rotate-auth` | Rotate every IPC client key; current callers drain during a grace period | no | |
| `daemon logs` | Print or follow the daemon log | no | |
| `daemon check` | Notify when the daemon should be running and is not | no | For the task scheduler of the system |
| `engine stop` | Stop the daemon that owns the engine | no | |
| `engine pause` | Pause every bot that can be paused | no | |
| `engine resume` | Resume every paused bot | no | |
| `engine status` | Report the engine's counters and series | no | |
| `quote` | Show the latest quote for one or more symbols | prices | |
| `candles` | Print historical candles | prices | |
| `book` | Print the order book for a symbol | prices | |
| `tape` | Stream one live public quote per symbol for the whole universe | prices | |
| `data backfill` | Download historical bars into the local history store | prices | Add `--provider coinbase` for more than the newest 720 bars |
| `data compact` | Compact partitioned Parquet history into one file per partition per UTC day | no | |
| `data symbols` | List the symbol universe and the venue spellings of each symbol | no | |
| `data warm` | Fill one day of `1m` history for every symbol the public tape streams | prices | |
| `calendar` | Show scheduled macro releases from official ICS calendars | no | Reads files that you downloaded yourself |
| `backtest` | Run a backtest over historical bars | no | Needs stored prices: run `data backfill` first |
| `strategy new` | Scaffold a new strategy file | no | |
| `strategy validate` | Validate a strategy file | no | The values under `risk` are checked and have no effect yet |
| `strategy list` | List available strategies | no | |
| `strategy show` | Show a strategy's metadata and parameters | no | |
| `strategy explain` | Explain a strategy's signals bar by bar | no | Needs stored prices: run `data backfill` first |
| `strategy promote` | Move a strategy to its next lifecycle stage | no | No bot runs a promoted strategy yet. A draft can be a candidate in a shadow trial: `bots create --shadow draft:<name>` |
| `scan` | Rank every built-in strategy at the latest closed bar | no | Needs stored prices: run `data backfill` first |
| `order preview` | Build an order intent and print its id | no | Market and limit orders only |
| `order confirm` | Confirm a previewed intent (paper only) | no | |
| `order cancel` | Cancel one working order. `algopal orders` lists them | no | |
| `positions` | Show every open position at its latest mark | no | |
| `orders` | List the orders that are still working | no | |
| `fills` | List executed trades | no | |
| `bots list` | List configured bots | no | |
| `bots create` | Create a bot | no | |
| `bots info` | Show one bot | no | |
| `bots pause` | Pause a running bot | no | |
| `bots stop` | Stop a bot for good | no | |
| `bots halt` | Halt a bot and record why | no | |
| `bots clear-halt` | Clear a bot's halt and leave it paused | no | |
| `bots logs` | Print or follow a bot's log | no | |
| `risk show` | Show the account's portfolio, limits, and kill-switch level | no | |
| `risk set` | Change one or more risk limits | no | |
| `paper deposit` | Credit paper cash to a book (default: the manual book) | no | |
| `paper withdraw` | Debit paper cash from a book (default: the manual book) | no | |
| `paper reset` | Start a new paper epoch with fresh starting cash; history is kept | no | |
| `import web-sqlite` | Import custom strategies and alert rules from a Quant//OS web SQLite DB | no | Imported alert rules are off until you enable them |
| `ledger compact` | Trim old snapshots (retention) and checkpoint the WAL | no | Run it while no daemon runs |
| `db vacuum` | Rebuild the database with VACUUM and checkpoint the WAL | no | Run it while no daemon runs |
| `store migrate` | Back up an older ledger and migrate its schema to v3 | no | Run it while no daemon runs |
| `backup create` | Snapshot the ledger, config, and bot registry into a checksummed directory | no | [What a backup leaves out](PRIVACY.md#what-a-backup-leaves-out) |
| `backup restore` | Verify a backup, its ledger's hash chain included, and install all of it or nothing | no | |
| `kill status` | Print the level recorded by the last kill-switch event | no | |
| `kill halt` | Halt new orders and keep positions | no | |
| `kill flatten` | Flatten every open position | no | |
| `kill off` | Disengage the kill switch | no | |
| `mark set` | Record the price for one symbol | no | |
| `mcp clients list` | List the MCP clients that have access | no | |
| `mcp clients grant` | Let an MCP client read from the daemon | no | |
| `mcp clients revoke` | Take the access of an MCP client away, at once | no | |
| `audit tail` | Print the audit log | no | |
| `audit verify` | Verify the hash chain | no | |
| `audit export` | Export a signed audit bundle | no | Needs the secret `audit_signing_key` |
| `config path` | Print the resolved configuration, data, cache, and log directories | no | |
| `config validate` | Load the layered configuration and validate it | no | |
| `secrets set` | Store a secret in the OS keyring (reads the value from the terminal or stdin) | no | |
| `secrets get` | Print a secret from the OS keyring or the environment fallback | no | |
| `secrets delete` | Delete a secret from the OS keyring | no | |
| `secrets list` | List secret names (never values) | no | |
| `doctor` | Report build and environment health | clock with `--online` | Exits `0` also when a check fails: read the last line, or `ok` with `--json` |
| `alerts list` | List configured alert rules | no | |
| `alerts add` | Add a price alert rule | no | A running daemon checks the rules |
| `alerts enable` | Enable a disabled alert rule | no | |
| `alerts disable` | Disable an alert rule without deleting it | no | |
| `alerts remove` | Delete an alert rule (its recorded events stay) | no | |
| `alerts events` | List triggered alert events, newest first | no | |
| `tour` | Guided offline-first tour: backtest, Reality Check, tearsheet, paper bot and audit | prices, unless `--offline` | |
| `completions` | Print shell completion scripts | no | |

## Experimental

These work, and tests cover them. The note says what is not proven yet.

| Command | What it does | Network | Note |
| --- | --- | --- | --- |
| `daemon run` | Run the daemon in the foreground | prices with `--live`; webhooks if on | A run of seven days has not been completed yet |
| `daemon start` | Start the daemon in the background and return once it answers | prices with `--live`; webhooks if on | A run of seven days has not been completed yet |
| `engine run` | Run the daemon (and its engine) in the foreground | webhooks if on | A run of seven days has not been completed yet |
| `bots compare` | Compare what the bots did with a backtest of the same bars | prices | It cannot know when a bot was paused, and then counts trades that the bot could not make |
| `bots start` | Start a bot | no | A run of seven days has not been completed yet |
| `bots resume` | Resume a paused bot | no | A run of seven days has not been completed yet |
| `mcp serve` | Let an MCP host, such as Claude Code, ask the daemon. The host starts this | no | Its tools only read. The program that starts it can pass on what it reads, also your paper account: see [PRIVACY.md](PRIVACY.md) |

## Planned

These have a name and a help text, and do nothing. They say so and exit with `69`.

| Command | What it does | Network | Note |
| --- | --- | --- | --- |
| `ask` | Ask the embedded agent a question (planned, not in this build) | no | Comes with the embedded agent |
| `agent run` | Run a named agent routine (planned, not in this build) | no | Comes with the embedded agent |
| `agent approvals` | List pending approvals (planned, not in this build) | no | Comes with the embedded agent |
| `agent approve` | Approve a pending action (planned, not in this build) | no | Comes with the embedded agent |
| `plugin search` | Search the plugin registry (planned, not in this build) | no | Comes with plugins |
| `plugin install` | Install a plugin (planned, not in this build) | no | Comes with plugins |
| `plugin list` | List installed plugins (planned, not in this build) | no | Comes with plugins |
| `plugin inspect` | Show a plugin's manifest and capabilities (planned, not in this build) | no | Comes with plugins |
| `plugin remove` | Remove an installed plugin (planned, not in this build) | no | Comes with plugins |
| `config edit` | Open `config.toml` in `$EDITOR` (planned, not in this build) | no | No date. `config path` prints where the file is; edit it yourself |

## Options that this build refuses

| Option | Answer |
| --- | --- |
| `--mode testnet`, `--mode live` | Refused in front of every command: this build trades on paper only |
| `--provider yahoo` | Refused: the source is unofficial and not compiled into this build |
| `order preview` with `--type stop` | Refused: this command takes market and limit orders |
| `mcp serve` with `--http` | Refused: the server speaks over the standard input and output only |

## MCP tools and plugin kinds

A host that you let in can use these tools. Each asks the running daemon, only reads,
and changes nothing.

| Tool | What it gives | Arguments |
| --- | --- | --- |
| `capabilities` | What this server can do | none |
| `daemon_health` | Health of the daemon | none |
| `market_quote` | Price of a symbol | `symbol` |
| `market_bars` | Stored price bars | `cursor`, `end`, `limit`, `start`, `symbol`, `timeframe`, `venue` |
| `strategy_list` | Built-in strategies | `category`, `cursor`, `limit` |
| `strategy_get` | One built-in strategy | `id` |
| `strategy_validate` | Check of a strategy text | `source` |
| `strategy_explain` | Explanation of a strategy text | `source` |
| `research_backtest` | Backtest one built-in strategy | `end`, `fee_bps`, `initial_cash`, `slippage_bps`, `start`, `strategy_ref`, `symbol`, `timeframe` |
| `research_walk_forward` | Walk-forward validate one built-in strategy | `end`, `fee_bps`, `folds`, `initial_cash`, `slippage_bps`, `start`, `strategy_ref`, `symbol`, `timeframe`, `train_ratio` |
| `research_cpcv` | Run CPCV over one built-in strategy | `embargo_bars`, `end`, `fee_bps`, `groups`, `initial_cash`, `n_trials`, `purge_bars`, `slippage_bps`, `start`, `strategy_ref`, `symbol`, `test_groups`, `timeframe` |
| `research_reality_check` | Run 8-check reality check on one built-in strategy | `cost_multipliers`, `cpcv_groups`, `cpcv_test_groups`, `embargo_bars`, `end`, `fee_bps`, `initial_cash`, `n_trials`, `purge_bars`, `slippage_bps`, `start`, `strategy_ref`, `symbol`, `timeframe` |
| `portfolio_state` | The paper account | `limit` |
| `risk_policy` | Risk limits in force | none |
| `audit_query` | History of the ledger | `actor`, `book`, `caller_client`, `cursor`, `event_type`, `from_seq`, `limit`, `to_seq` |

The [implementation plan](rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md) has the one list of
the 21 planned tools (section 9.1), and of the six planned kinds of plugin (section 9.5),
of which none exists yet.
