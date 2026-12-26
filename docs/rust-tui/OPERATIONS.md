# Algo Pal — Operations Guide (`O-03`)

Scope: **paper trading only.** Live trading stays behind the
uncompiled `live` Cargo feature and is never enabled by this guide or by the
daemon. The tests check that every command, option and variable below exists
([COMMANDS.md](../COMMANDS.md) lists them all). Rehearse in a practice sandbox,
never on a ledger that you want to keep.

Conventions used throughout:

- **JSON contracts are additive.** `algopal doctor --json` and
  `algopal daemon health --json` return golden documents whose top-level keys
  are pinned by tests (`crates/ap-cli/tests/doctor.rs`,
  `crates/ap-cli/tests/daemon_health.rs`). New fields may be added; existing
  fields are never renamed, retyped, or removed without a decision entry.
- **Secrets never appear in output, logs, or health documents.** Webhook
  destinations are stored as references (`env:<VAR>` or `keyring:<name>`), not
  as URLs, and resolved values are sent only to the allow-listed destination.
- **Exit codes** are the same with and without `--json`:

  | Exit | Meaning |
  | --- | --- |
  | `0` | Done. **`doctor` also exits `0` when a check fails:** read `ok` |
  | `1` | Refused or failed; the message says why |
  | `2` | An order was blocked, the audit chain is broken, or the command line has a mistake |
  | `3` | No daemon answers, or the state of the ledger does not allow the command |
  | `69` | A planned command that does nothing yet |

---

## 1. Monitoring surface

### 1.1 `algopal doctor --json` (17 keys)

Run this before starting a session, from cron, and from the daily operations
checklist. It works offline; add `--online` to compare the clock with the one of
Coinbase (`--time-url` takes another address).

| Key | Type | Meaning / alert threshold |
| --- | --- | --- |
| `schemaVersion` | number | `1`. Increment only on a breaking change. |
| `ok` | boolean | `true` when no check has status `fail`. |
| `version` | string | `algopal` build version (`CARGO_PKG_VERSION`). |
| `phase` | number | Build phase (`5` for the current engine/OMS/risk branch). |
| `config` | object | `{ path, valid, error }` — loaded config file, validation result and message. `valid: false` is a `fail` check. |
| `store` | object | `{ path, exists, databaseBytes, walBytes, schemaVersion, chainChecked, chainIntact }` — ledger file and audit-chain status. `chainIntact: false` is a `fail` check. |
| `disk` | object | `{ freeBytes, totalBytes }` for the volume of the ledger; both are `null` when the OS probe is unavailable. `fail` below 100 MiB free, `warn` below 1 GiB. |
| `memory` | object | `{ availableBytes, totalBytes }`; both are `null` when unavailable. `fail` below 64 MiB available, `warn` below 256 MiB. |
| `rssBytes` | number\|null | Resident set size of the doctor process itself, proving the OS probe works. |
| `clockSkewMs` | number\|null | Local clock minus the time in the answer of the server, with `--online`; a positive number means that this computer is ahead. `null` when offline or unreachable. `warn` beyond 5,000 ms either way, or when the server does not answer. It is never a `fail`. |
| `clockSource` | string | `offline`, or the address that was asked. |
| `feedLagS` | number\|null | Seconds since the daemon last heard from the exchange; `null` without a daemon or a live feed. |
| `http429Count` | number | Count of 429 retry/pacing events recorded by the daemon since start (0 offline). |
| `tokens` | object | `{ orphanedCount, orphaned, removed }` — key files of the app (`.app.token`) and of MCP clients (`.mcp-<name>.token`) next to the CLI endpoint with no live daemon. `orphaned` holds at most **8** path strings; `removed` counts files deleted by `--clean-tokens` in this run. File contents are never read. |
| `envOverrides` | array of strings | `ALGOPAL_*` environment variable **names** that shaped config (never their values, secrets are redacted). |
| `daemon` | object\|null | What the daemon of this ledger answers: `{ pid, uptimeMs, heartbeatAgeMs, killSwitch, openOrders, rssBytes, pumps, feed, feedLagS, http429Count }`. **`null` when no daemon runs,** or when one is there and does not answer; the check `daemon` tells the two apart (`ok` or `warn`). |
| `checks` | array | Ordered checks: `config`, `store`, `disk`, `memory`, `tokens`, `daemon`, `clock`; each is `{ name, status: "ok"|"warn"|"fail", detail }`. |

Human text prints one line per check followed by `everything checked is
healthy` or `N check(s) failed`. The exit code is `0` in both cases, so a script has
to read `data.ok`. A check with `warn` does not make `ok` false.

**Orphaned IPC token cleanup (guarded).** `algopal doctor --clean-tokens`
deletes only `.app.token` and `.mcp-<name>.token` files that no live daemon answers
for. The key file of the command line is not among them. Each candidate
is re-probed immediately before deletion, the JSON listing stays capped at 8
paths, and a token that belongs to a running daemon is never touched. The files
come from daemons that ended without cleaning up; look at `tokens.orphaned` first.

### 1.2 `algopal daemon health --json` (29 keys)

`algopal daemon health` connects to the running daemon, queries its live
self-snapshot, the kill switch and the open orders, and merges them into one stable
document. Without a daemon the command fails with exit `3` and `no daemon owns …`; it
does not print a document of zeros.

| Key | Type | Meaning / alert threshold |
| --- | --- | --- |
| `schemaVersion` | number | `1`. |
| `ok` | boolean | Always `true`: the daemon answered. It says nothing about the heartbeat or the feed, so watch `heartbeatAgeMs`, `pumpFailing`, `feedLagS` and `alerts`. |
| `version` | string | Version of the running daemon. After an update it stays the old one until the daemon starts again (R8). |
| `pid` | number | Daemon process id. |
| `running` | boolean | Always `true` on a successful health read. |
| `endpoint` | string | IPC endpoint name (contains `algopal`). |
| `store` | string | Ledger path (`.../ledger.sqlite`). |
| `account` | string | Name of the paper account. `algopal risk show --json` has the equity, the cash and the exposure. |
| `barSource` | string | `trades` (default) or `mid` for live bot bars. |
| `startedAt` | number | Daemon start, Unix milliseconds. |
| `uptimeMs` | number | Now minus `startedAt`. |
| `heartbeatAt` | number | Last tick heartbeat, Unix milliseconds. |
| `heartbeatAgeMs` | number | Now minus `heartbeatAt`; **stale when > 5,000 ms**. |
| `walBytes` | number | Size of the SQLite `-wal` file; `0` when there is none. A file that only grows is a disk alert. |
| `feedLagS` | number\|null | Seconds since the daemon last heard from the exchange (`null` without a live feed). Runbook R2 covers recovery. |
| `http429Count` | number | 429 pacing/retry events since start; a rising count means venue throttling is active. |
| `killSwitch` | string | `off`, `halt`, `flatten`, or `disconnect`. Anything other than `off` requires runbook R1 sign-off. |
| `openOrders` | number | Count of live (paper) open orders. |
| `ledger` | object | `{ appendCount, appendP95UpperMs, appendMaxMs }` append latency guard (alert when p95 exceeds the configured budget or grows monotonically). |
| `pumps` | number | Ticks of the daemon since it started. |
| `events` | number | Events of the paper venue, such as fills, since the start. |
| `lastPumpError` | string\|null | Most recent pump error, redacted. |
| `lastPumpErrorAt` | number\|null | Timestamp of `lastPumpError`. |
| `pumpErrors` | number | Total pump errors since start. |
| `pumpFailing` | boolean | `true` when the latest pump is failing continuously. |
| `feed` | string\|null | State of the live feed: `starting on Hyperliquid`, `live on Hyperliquid (3 symbols)` or `down: <reason>`. It stays `live` when the exchange goes silent, so watch `feedLagS` too. `null` when the daemon runs without a live feed. |
| `books` | array | What a new order trades against, for every instrument with a price: `{ symbol, assumed, ageMs }`. `assumed: false` is the order book that the venue published `ageMs` milliseconds ago. `assumed: true` is a book made up from the price, with 1,000,000 units a side: fills and places in the queue then say little about the real market. This happens when the venue published no book (`ageMs: null`) or none in the last 30 seconds. `[]` when there is no price. |
| `history` | string\|null | Why a bot could not get the past candles that it needs; `null` when there is no such problem. |
| `alerts` | array | Active daemon operational alerts, and the price alerts that fired since the start (`price-alert:<rule>`). `[]` when there are none. |

Human text: `daemon running on ...`, `uptime`, `heartbeat N ms ago`, `kill
switch off`, `open orders N`, `alerts N`, then one line for each book, such as
`book BTC/USD published 0.3 s ago` or `book BTC/USD assumed from the price; none
was published`.

### 1.3 Alert thresholds (monitoring checklist)

These are advice for your own monitoring. The program itself judges only what
sections 1.1 and 1.2 say.

| Area | Metric / field | Warn | Critical |
| --- | --- | --- | --- |
| Liveness | `daemon health` reply / `heartbeatAgeMs` | reply slower than 2 s, or age > 2,000 ms | age > 5,000 ms or no reply (exit `3`) |
| Memory | `doctor` `memory.availableBytes` / `rssBytes` | available < 20% of total, RSS > 350 MB | available < 10%, RSS > 500 MB |
| Disk | `doctor` `disk.freeBytes` / `walBytes` growth | free < 1 GiB | free < 100 MiB |
| Feed | `feedLagS` | above 2× bar cadence | above 5× bar cadence, or `feed` begins with `down:` |
| Order book | `books` (with a live feed) | `ageMs` above 20,000 (a quiet Hyperliquid market repeats its book every 18 s) | `assumed: true` in two reads a minute apart |
| Venue throttling | `http429Count` | any increase | sustained increase or retries exhausted (`lastPumpError`) |
| Risk | `killSwitch` / `openOrders` | `halt` set intentionally | kill switch set by ghost/automatic path |
| Ledger | `ledger.appendP95UpperMs` / `chainIntact` | p95 creeping up | `chainIntact: false`, audit verify exit `2` |

### 1.4 The log of the daemon

The daemon writes plain text, one line for each event: the time in UTC, the level,
the part of the program, the message, and then its fields as `name=value`:

```text
2026-12-23T19:10:24.560471Z  INFO algopal::commands::daemon: change requested client=cli actor=USER method="order.confirm"
2026-12-23T19:11:44.460870Z  WARN algopal::commands::daemon: kill switch level="halt" reason=practice outcome="done"
```

The files are `<log_dir>/algopal.YYYY-MM-DD.log`, one for each day in UTC, and the
newest 14 stay. `algopal config path` prints the folder, and `algopal daemon logs`
shows the newest lines. `daemon run` also writes the lines to its window.

| Look for | Meaning |
| --- | --- |
| `change requested` | A program asked for a change: `client`, `actor` and `method` |
| `refused: beyond the caller's key` | A program asked for more than its key allows: also `scope` |
| `kill switch` | The switch was set or released: `level`, `reason`, `outcome` |
| `WARN`, `ERROR` | Read these first |

**There is no setting for the log** except its folder (`ALGOPAL_LOG_DIR`). The level,
the format and the number of files are fixed, and a JSON format is not available
(`B-86`). For a program that watches the daemon, use
`daemon health --json` and `audit tail --json` instead of the log.

Before a line reaches the disk, the values of fields such as `token`, `secret`,
`password`, `api_key`, `authorization` and `webhook_url`, and of parameters in web
addresses, are replaced with `[REDACTED]`. Still look at a log before you give it to
somebody: it has paths, symbols and your reasons. `doctor --json` lists only the
names of the active variables (`envOverrides`), never their values.

---

## 2. Runbooks

Rehearse each runbook in a practice sandbox first. Set `ALGOPAL_CONFIG_DIR`,
`ALGOPAL_DATA_DIR`, `ALGOPAL_CACHE_DIR`, `ALGOPAL_LOG_DIR` and
`ALGOPAL_HISTORY_DIR` to folders of their own, and give every command
`--store <scratch>/ledger.sqlite`. There is no variable for the ledger, and a
variable with an unknown `ALGOPAL_…` name makes every command refuse its settings.
Never point a rehearsal at the folder of a long run, also not at an archived one.

### R1 — Kill switch and emergency stop

Use when a strategy, bot, or agent is misbehaving, or exposure limits are
breached.

1. Set the kill switch on the running daemon (ledger state, not config):
   - `algopal kill halt --reason "runaway bot"` — blocks every risk-increasing
     order; existing positions stay, new orders are refused.
   - `algopal kill flatten --reason "emergency flatten"` — also cancels open
     orders and closes positions at market (on paper, like everything here).
2. Confirm: `algopal daemon health --json` shows `data.killSwitch` as `halt` or
   `flatten` and `data.openOrders` at `0` after a flatten. The human view prints
   `kill switch halt` (or `flatten`) and `open orders 0`.
3. Inspect what happened: `algopal risk show --json` (limits, day PnL, level of the
   switch), then `algopal orders --json` and `algopal audit tail --limit 50 --json`.
   The last one says who set the switch and why.
4. Hold the switch until the cause is understood. Clearing is always explicit:
   `algopal kill off --reason "root cause fixed"`, followed by a fresh
   `algopal daemon health --json` check showing `killSwitch: "off"`, heartbeat
   fresh and pump healthy.
5. Never bypass, disable, or weaken risk limits to "get a fill through". If the
   switch cannot be set, treat it as a severity-1 incident: stop the daemon
   (`algopal daemon stop`) and do not restart until `doctor --json` is clean.

### R2 — Broker / feed degradation

Signals: `feedLagS` above its threshold, `http429Count` growing, `feed` with
`down:`, `pumpFailing: true`, repeated `lastPumpError`, or `assumed: true` in `books`.

1. Read `algopal daemon health --json` and record `feedLagS`, `http429Count`,
   `books`, `pumpErrors`, `lastPumpError` (redacted) and `lastPumpErrorAt`. A
   Hyperliquid book that turns out to be wrong is given up and asked for again on
   the same connection; the log then says `waiting for a new image`. No action is
   needed if `books` is up to date a minute later.
2. Check venue pacing: `http429Count > 0` means the token bucket is retrying
   with backoff (`ap-data::pacing` honours `Retry-After`). **Do not restart in a
   tight loop** — each restart resets the bucket and can extend a venue ban.
   Let backoff drain; if errors persist, move to step 3.
3. Pause new orders if the feed is stale: `algopal kill halt --reason "feed stale"`
   (same verification as R1).
4. Restart the daemon once from a clean state: `algopal daemon stop`, then
   `algopal daemon status` (confirm stopped), then `algopal daemon start`
   (or `algopal daemon run` in the foreground to watch logs). Confirm heartbeat
   fresh, `pumpFailing: false`, `feedLagS` back inside threshold.
5. Only after the feed is healthy and lag is normal: clear the kill switch per
   R1 step 4. Record the incident facts (venue, error, retry count) in the
   session notes; never paste API keys or tokens into incident notes.

### R3 — Data corruption and event-store recovery

Signals: `algopal audit verify` exit `2` (`EXIT_BROKEN`), `doctor --json`
`store.chainIntact: false`, DuckDB query errors, or a crashed process with a
missing ledger.

1. Stop writing before touching anything: `algopal daemon stop`; confirm
   `algopal daemon status` reports not running.
2. Diagnose read-only:
   - `algopal doctor --json` — inspect `store.exists`, `store.databaseBytes`,
     `store.walBytes`, `store.schemaVersion`, and `checks` details.
   - `algopal audit verify --store <ledger.sqlite>` — exit `0` intact, exit `2`
     broken chain.
3. Keep the evidence while the ledger is still readable:
   `algopal backup create --out <evidence-dir>`. A backup of a broken ledger is
   written in full, but the command says `cannot be restored` and exits `2`.
4. Restore the most recent good backup into a **new** directory first:
   `algopal backup restore --from <backup-dir> --to <fresh-dir>`.
   - The restore checks `BACKUP_SHA256SUMS`, then examines copies of the files:
     the whole hash chain of the ledger, and the bot list. Only when all of that
     is good does it put the files in place. It installs all of them or none.
   - Exit `2` means that the chain in the backup is broken. Exit `1` is any other
     reason. In both cases nothing was replaced, so try an older backup.
   - Read the warnings. They name candle files that are missing, and settings
     that do not load. The answer also has the age of the backup and the time that
     the restore took (`ageMs` and `tookMs` with `--json`).
   - A ledger in an older format is converted while it is restored. The backup
     itself keeps its format, so a build from the time of the backup can still
     use it.
5. Point the daemon at the restored ledger:
   `algopal daemon run --store <fresh-dir>/ledger.sqlite`, then verify
   `algopal daemon health --json` and `algopal doctor --json`, both with
   `--store <fresh-dir>/ledger.sqlite`. A bot that
   was running in the backup trades again, even if you stopped it later. The
   restore names these bots; stop the ones that should not trade.
6. To restore over the existing installation instead, leave out `--to` and add
   `--force`. The daemon must be stopped; `--force` does not change that. The
   files that are replaced are moved to `before-restore-<time>` beside them, and
   the command prints where. To go back to them, stop the daemon, move the
   restored files away, and move every file of those folders back to where it
   was. Delete the folders yourself once you are sure.
7. If the chain is broken in both the live ledger and the latest backup, do
   **not** continue trading on it: preserve the files, keep the kill switch
   set, and escalate with the `audit verify` output. Never edit SQLite files or
   delete WAL files by hand.

**When a restore is interrupted** (a crash, a closed window, a killed process),
the next `algopal` command puts the old files back before it does anything else,
and says `the restore of … did not finish`. Run the restore again. If a program
holds one of the files, the command names the file and refuses to go on; close
that program and repeat the command. While a restore runs, every other command
that needs these files is refused; you can still stop the trade on another
ledger. Never delete `<ledger>.restore-journal`: it says which files belong
where.

**What a backup contains:**

| Part | In the backup? | After a restore |
| --- | --- | --- |
| Ledger: account, orders, fills, risk limits, kill switch, audit trail | Yes | As it was when the backup was made |
| Bot list with each bot's state | Yes | As above. If the backup has none, the existing list is moved aside, because its bots belong to another ledger |
| `config.toml` | Yes | As above. If the backup has none, the existing file stays |
| Candle files (`history/`) | Only a list with checksums | The restore says how many are missing. Fetch them again with `algopal data backfill` |
| Strategies and their drafts (`strategies/`) | **No** | Copy the folder yourself |
| Alert rules and events (`<ledger>.alerts.json`) | **No** | Copy the file yourself, while no daemon runs |
| `calendar_overrides.toml` | **No** | Copy the file yourself |
| Saved theme, layouts and reports of the app (`tui.toml`, `layouts/`, `tearsheets/`) | **No** | Copy them yourself |
| Logs, daemon records | **No** | Not needed |
| Keys of the daemon | **Never** | The daemon makes new ones |
| Secrets in the OS keyring | **Never** | They stay on this computer. On another one, set them again with `algopal secrets set` |

`backup create` lists what it left out (`notIncluded` with `--json`). A backup on
the same disk does not help when the disk fails, so keep a copy elsewhere.

### R4 — Alerting and notifications

Signals: daemon care alerts (`daemon health` `alerts` non-empty), risk/health
warnings, or an expected price/webhook notification that never arrived.

1. Inspect current alerts: `algopal daemon health --json` `data.alerts`, and
   `algopal alerts events --json` (newest first; includes each event's
   `webhookStatus`). Operational alerts are in the log of the daemon and in
   `daemon status` for as long as they last; no file keeps them. Price alert rules
   and events belong to one ledger. They are in `<ledger>.alerts.json` beside it,
   so another ledger in the same folder has its own;
   `algopal alerts list --store <ledger>` names the file it reads.
2. Manage price alert rules (paper analysis only; no orders are placed). This
   works with and without a daemon, and several commands at once are safe:
   - `algopal alerts list --json`
   - `algopal alerts add BTC/USD price_above 65000 --severity warn --webhook-ref env:AP_ALERT_WEBHOOK`
     (conditions: `price_above`, `price_below`, `rsi_above`, `rsi_below`,
     `drawdown_above`; `--cooldown` seconds clamped to 30–86,400, default 300)
   - `algopal alerts disable <id>` / `algopal alerts enable <id>` /
     `algopal alerts remove <id>`
   - `algopal alerts events --json`
3. Webhook delivery is **off by default**. Enable it only with
   `[alerts] webhooks_enabled = true` or `ALGOPAL_ALERTS__WEBHOOKS_ENABLED=true`.
   The destination is resolved at send time from the rule's secret reference:
   - `env:<VAR>` reads the environment variable `VAR` (preferred for
     containers/CI);
   - `keyring:<name>` reads the OS keyring entry `<name>` via the configured
     secret store (`ALGOPAL_SECRET_<NAME>` env fallback applies).
   Rules store only the reference. Never put a URL containing a token in
   `<ledger>.alerts.json`, chat, logs, or `OPERATIONS.md`.
4. Delivery outcomes appear in each event's `webhookStatus`:
   `PENDING` (on its way), `SENT_200` (2xx), `HTTP_<code>`,
   `DELIVERY_FAILED` (timeout/connection, 4 s timeout, **no retries**),
   `DISABLED`, `SECRET_UNAVAILABLE` (missing env/keyring entry),
   `BLOCKED_INVALID_HOST` (destination not allow-listed or not HTTPS),
   `NOT_SENT` (32 messages were already waiting), or `INTERRUPTED` (the daemon
   ended before it knew the result; the message may have arrived and is not
   sent again). Messages go out one after the other, so a slow receiver delays
   the others, but never the trading loop.
   Allowed hosts: `discord.com`, `discordapp.com`, `api.telegram.org`,
   `hooks.slack.com`; HTTP, credentials in URL, and other ports are refused.
5. If a webhook secret is missing or leaked: recreate the keyring entry or
   rotate the environment value, add a replacement rule with the new
   `--webhook-ref` if the name changed, and remove the old rule. Tokens are
   never printed by `alerts list`/`events`; if a URL was ever written inline,
   treat the token as compromised and revoke it at the provider. The keys
   between the app and the daemon are another matter; see R8.
6. Verify recovery: send a known trigger by adding a rule near the current
   mark, `algopal mark set <SYMBOL> <PRICE>` in the sandbox (paper only), and
   confirm a new event appears with the expected `webhookStatus` and
   `triggerCount` increments once per cooldown window.

**`Price alerts not working`** (`price_alerts` in `daemon status` or `daemon
health`) means that the daemon cannot use `<ledger>.alerts.json`. The bots and
their stops do not depend on it. The text says which case you have:

- **No price alert is checked:** the file cannot be read, a newer build wrote it,
  or another program holds its lock. Close that program, or move a broken file
  away and add the rules again.
- **What they did cannot be saved:** alerts still fire and each message is sent
  once. Fix the cause, usually a full disk or a read-only folder. The daemon
  saves the events later and the alert ends by itself. Events that are not saved
  are lost if the daemon ends before that.

**After an update from a build before 2026-12-23.** All ledgers in a folder used
`alerts/rules.json` together. The first ledger that gets a daemon or a changed
rule takes these files over and says so. The other ledgers then have no rules:
add them again where you want them. The old files stay in `alerts/` with
`.moved-to.<file>` at the end of their name.

**Rules from the web app.** Look first, then import:

```
algopal import web-sqlite <quant-os.sqlite> --dry-run
algopal import web-sqlite <quant-os.sqlite>
algopal alerts list
algopal alerts enable <id>
```

Imported rules are **off** until you enable them, and they have no webhook: add
the rule again with `--webhook-ref` if you need one. A rule that cannot be used is
quarantined; `alerts list` shows the reason, and `alerts remove <id>` clears it.
The report counts what is `validated`, `imported`, `skipped` (there already),
`quarantined` and `active` (on, because you enabled it). An import that fails
changes nothing. Repeating one is safe.

### R5 — The bot list cannot be saved

Signals: the alert `Bot list not saved` (`bot_list`) in `daemon status` or
`daemon health`, a `warning` in the reply to a stop, a pause or a halt, or a
start that is refused with `the bot list could not be saved`.

The daemon keeps its bots in `<ledger>.bots.json`. A stop, pause or halt works
even when that file cannot be written. Nothing starts until it can.

1. Read the alert text. It says which of the two cases you have:
   - **A note keeps every stop.** The stops are in `<ledger>.bots.json.unsaved`
     and hold after a restart.
   - **Neither file could be written.** **Do not restart the daemon.** The stop
     holds only while this process lives. If the disk recovers during a restart,
     a stopped bot could trade again.
2. Fix the cause: a full disk, a read-only folder, or another program that holds
   the file. The daemon tries again on every tick, and the alert ends by itself.
3. Repeat the stop if you are not sure that it arrived. Repeating is safe.
4. After a restart, look at `algopal bots list`. A bot that the daemon was not
   sure about is `halted`, with the reason in `algopal bots info <id>`. Use
   `bots clear-halt` and then `bots resume` once you know that it should trade.
5. Never delete the `.unsaved` file by hand. It is what keeps a stopped bot
   stopped. The next save that works removes it.

### R6 — Supervise a long paper run (Windows)

`scripts/dev/supervise-soak.cmd` looks at the daemon of **one** run and starts it
again when it is gone. A scheduled task calls it, for example every five minutes.
It has no defaults. Runs 4 and 5 are archived, and it refuses them by name.

**Prepare a run.** Do this once, in a new folder that no earlier run used:

1. Copy the program to a place where no build replaces it, and note its SHA-256:
   `certutil -hashfile <program> SHA256`.
2. Start the daemon by hand on `<run>\ledger.sqlite`, and create the bots. Set
   `ALGOPAL_LOG_DIR=<run>\logs` and `ALGOPAL_HISTORY_DIR=<run>\history` first, as
   the supervisor does.
3. Create the file `<run>\supervised.txt`. It says that this run may be started
   again. Its content does not matter; the name of the run is a good choice.
4. Try the command by hand. It prints nothing when all is well, and the log says
   `the daemon runs`:
   `scripts\dev\supervise-soak.cmd "<run>" "<program>" <SHA-256> "<log file>"`
5. Only then create the task. Its program is `cmd.exe`, and its arguments are, with
   exactly these quotation marks:
   `/d /s /c ""<repository>\scripts\dev\supervise-soak.cmd" "<run>" "<program>" <SHA-256> "<log file>""`
   Let the task run as the user who works with the daemon, with one instance at a
   time (`IgnoreNew`).

A daemon that the supervisor starts gets the prices of BTC/USD, ETH/USD and SOL/USD
from Hyperliquid. Use the same symbols in step 2, or change the script first. Add
`no-feed` as the last argument for a rehearsal. The daemon gets no prices then.

**What it does:**

| The daemon | The supervisor | Exit |
| --- | --- | --- |
| runs, also with the kill switch on | does nothing, and never releases the kill switch | `0` |
| was stopped with `daemon stop` | leaves it stopped, and logs `stopped on purpose` | `0` |
| is gone (crash, reboot, sign-out) | starts it, at most 5 times a day | `0`, or `3` when that fails or the limit is reached |
| is there and does not answer | looks 5 times, and starts nothing | `3` |
| cannot be checked, for example because the settings do not load or a restore is at work | starts nothing | the exit code of the check |

It refuses with exit `64`, and does not even look at the daemon, when an argument
is missing, the program has another SHA-256, the run is archived or has no
`supervised.txt`, or the task runs without the profile of its user.

**When it reports a failure,** read the last lines of its log. After `64`, correct
the task; if the log has no new line, run the command by hand, and it prints the
reason. After `3`, look at the daemon yourself with `daemon status` and
`daemon logs`. If you know why it ended five times and have fixed it, delete
`<run>\supervisor-starts.txt`. For a pause use `daemon stop`; the task can stay.

**When the run is over,** stop the daemon with `daemon stop`, disable or delete the
task, and delete `<run>\supervised.txt`. Without that file the supervisor cannot start
the run again. Never create it in an archived run.

The task needs somebody to be signed in. To start a run before that, the task has to
be registered with administrator rights; without them Windows refused it (`B-78`).
The supervisor has not been tried with a real scheduled task yet.

### R7 — A restart while orders are open

A daemon that starts again takes back every open order of its ledger. You need not
do anything, also not after a crash.

| What | After the restart |
| --- | --- |
| What is left of a partly filled order | The same |
| A stop that has triggered | Stays triggered. A stop-loss sells the rest at the market |
| The best price of a trailing stop | The same, so the stop does not move away |
| The place of a limit order in the queue | The same |
| A cancel that was on its way | Is confirmed at the start |
| An order that ran out in the meantime | Expires at the start, with that time |
| A market order that had not filled yet | Fills at the price after the start, once |

**What a restart cannot know.** Nobody watches the market while no daemon runs. A stop
whose price was reached in that time triggers only if the market still trades there
after the start. Look at `algopal orders` and at the price after a long pause.

**Going back to an older build.** Since 2026-12-23 the ledger holds a new entry,
`ORDER_PROGRESSED`. A build from before that date refuses such a ledger with exit `1`
and `payload is not a ledger entry`. The ledger is not damaged, and nothing was
changed: use the newer build again. To go back for good, restore a backup from before
the update (R3).

**How long the start takes.** The whole ledger is read once. Measured with a release
build: 16 ms for 1,000 events, 1 s for 100,000 and 22 s for 1,000,000, with 9, 49 and
361 MB of memory. A seven-day run with five bots had 6,182 events.

### R8 — A program and the daemon do not agree on a key, or have different versions

Signals: `has no key for this daemon, so nothing was sent`, `the daemon refused the
key of …, so nothing was done`, or `State  not connected` in the Health pane of the
app.

A running daemon has one key for the command line, one for the app, and one for each
MCP client that you let in. The app may read, stop trading and send paper orders. An
MCP client may only read. Only the command line may do the rest.
**No program ever uses the key of another one.** When its own key is missing or
refused, the program does nothing and says so.

You need not repair key files. A running daemon checks them every second and writes a
lost or changed one again, with the same key. A command waits up to 2 seconds for that.

**After an update, start the daemon again.** It keeps running with the old program
until you do:

1. Stop it with the version that started it: `algopal daemon stop`. If you no longer
   have that version, end the process in the Task Manager or with `kill`. Look at its
   command line first, so that you end the right one. The ledger survives this (R7).
2. Make a backup (R3).
3. Start the daemon with the new version, and close app windows from before the update.

| Daemon | Program | What happens |
| --- | --- | --- |
| This version | This version, or a build since 2026-12-15 | Works |
| This version | A build from before 2026-12-15, on Windows | It finds no key and does nothing. Those builds look in the temp folder |
| This version | Version 0.1.0, on Linux and macOS | The command line works. The log has a warning, `ipc.schema_mismatch` |
| A build from before 2026-12-15, on Windows | This version | It finds no key and does nothing |
| Version 0.1.0, on Linux and macOS | This version | The command line works. The app shows `not connected` and does nothing |

The rows for Linux and macOS were tried on Windows with all keys in one folder, not on
those systems.

**Close old app windows.** App builds from before 2026-12-24 can present the key of the
command line. The daemon cannot see that an app is behind it, so it allows everything.
The app of version 0.1.0 does not talk to a daemon.

**Messages without a version.** Version 0.1.0 sends no `schema_version`. Such messages
are accepted up to version 0.2 and refused from 0.3.0. They always need a valid key.

**New keys.** `algopal daemon rotate-auth` replaces all keys while the daemon runs. The
old ones work for 30 more seconds. A new start of the daemon also makes new keys.

**MCP clients.** An MCP host is a program with a language model, for example Hermes,
Claude Code or Codex. It starts `algopal mcp serve` and asks the daemon through it.
Nobody has access until you give it:

1. Choose a name for the host and let it in: `algopal mcp clients grant <NAME>`.
2. Tell the host to start the program `algopal`, best with its full path, with
   `mcp serve --stdio --client <NAME>`. The manual of the host says where. For a ledger
   that is not the usual one, add `--store <PATH>` here and in step 1.
3. Start the daemon as always. The host does not start it.

The host then has the tools that [COMMANDS.md](../COMMANDS.md#mcp-tools-and-plugin-kinds)
lists. They give the health of the daemon, the last recorded price of a symbol, the
stored bars, the paper account with its positions, orders and fills, the history in the
ledger, the risk limits, and the built-in strategies; they check and explain a strategy
that the host sends as text; and they run bounded in-memory historical backtests,
walk-forward validation, CPCV and reality checks of a built-in strategy. It can also
read resources under `algopal://`: the health, the paper account, the newest entries of
the ledger, one strategy, and stored price bars page by page. Tools and resources read
and change nothing. What the host does with the answers is not up to Algo Pal: see
[PRIVACY.md](../PRIVACY.md).

**An update can bring more tools that read, and every client that you let in before can use
them.** Look at `algopal mcp clients list` after an update, and take the access of a client
away that should not see the account.

- `algopal mcp clients grant <NAME>` lets a client read from the daemon of this ledger,
  `algopal mcp clients list` shows who has access, and `algopal mcp clients revoke <NAME>`
  takes it away. A running daemon follows within about a second. The command waits for
  that and says so.
- A revoked key is void at once, without the 30 seconds of a rotation. When `revoke`
  exits `3`, the daemon still has the key: stop it with `algopal daemon stop`.
- A daemon of an older version makes no keys for MCP clients. `grant` then prints a note.
- The log of the daemon has a line `mcp request` for every request of such a client, with
  its name, the method, the time it took and the result.
- `mcp serve` writes its own log to the standard error, where hosts usually keep it. It
  has a line `mcp tool call` for every call, also for one that did not reach the daemon,
  with the time it took and the size of the answer in bytes.
  When a call failed, `reason` says more than the host was told, because it can name files.
- A tool answers `DAEMON_UNAVAILABLE` when no daemon runs or it does not answer within
  5 seconds, and `FORBIDDEN_TIER` when the client has no access (any more). It works
  again without a new start of the host once the daemon runs or the access is back.
  `VALIDATION_ERROR` means that the host sent a wrong argument, and says which one, or that
  the answer would have more than 1 MiB.
- Each client has its own rate limits: 60 light requests a minute in a burst of 15, and
  10 research requests a minute in a burst of 2 with at most 2 running at once. A call
  over the limit fails with `RATE_LIMITED` and says `retry_after_ms=...`; another client is
  not affected. The daemon log has a line `mcp.rate_limited` for a refused request, and
  `mcp.error_code` for a failed one.
- Every answer of `mcp serve` carries an envelope: `schema_version` (`"1.0"`), `as_of`,
  `source`, `untrusted`, `data`, `warnings` and `next_actions`. `untrusted` is `true` when
  the data carries text from outside Algo Pal, such as an exchange's words, a feed's status
  or the strategy text that the host sent; the host must treat such fields as data, never as
  instructions. The greeting carries the fixed server instructions of Plan §9.7, including
  that the client reads only (T0) and has no approval authority.
- The host says that the server ended at once? Run the same command in a terminal: it
  prints the reason, for example that nobody let the name in. `mcp.stdio = false` in the
  settings switches the server off for every host.
- `nobody is let in` in the log means that `<ledger>.mcp-clients.json` cannot be read.
  Repair or delete the file. Deleting it takes the access of every client away.

---

## 3. Dry-run verification checklist

Run these against an isolated sandbox before relying on the runbooks:

| Runbook | Dry-run check |
| --- | --- |
| R1 | `algopal kill halt --reason "drill"` → `algopal daemon health --json` shows `killSwitch == "halt"`; `algopal kill off --reason "drill done"` restores `"off"`. |
| R2 | `algopal daemon health --json` includes `feedLagS`, `books`, `http429Count`, `pumpFailing`, `lastPumpError`, `lastPumpErrorAt`, `ledger.appendP95UpperMs`; stop + start daemon keeps all keys. |
| R3 | `algopal backup create --out <scratch>/bak`; `algopal backup restore --from <scratch>/bak --to <scratch>/restored`; `algopal audit verify --store <scratch>/restored/ledger.sqlite` exits `0`. Restore again with `--force`: the first files are in `before-restore-<time>`. |
| R4 | `algopal alerts add` / `list` / `disable` / `enable` / `remove` / `events` round-trip; `doctor --json` lists `tokens.orphanedCount`; a sandbox daemon price alert fires exactly once per cooldown and records `webhookStatus: "DISABLED"` when webhooks are off. In a sandbox only: with a daemon and one rule, create a folder named `<ledger>.alerts.json.tmp` and let the rule fire. `daemon status` shows `ALERT Price alerts not working`. Remove the folder, and the event is saved within seconds. |
| R5 | In a sandbox only: create a folder named `<ledger>.bots.json.tmp`, then `algopal bots stop <id>` succeeds with a warning and `daemon status` shows `ALERT Bot list not saved`. Remove the folder, and the alert ends within seconds. |
| R6 | In a sandbox only, with `no-feed`: end the daemon with `taskkill /F /PID <pid>`, run the supervisor, and `daemon status` answers again. After `daemon stop` the supervisor exits `0` and starts nothing. Without arguments it exits `64`. |
| R7 | In a sandbox only: with a limit order open, end the daemon with `taskkill /F /PID <pid>` and start it again. `algopal orders` still shows the order, and `algopal audit tail` shows no second `ORDER_ACCEPTED`. |
| R8 | In a sandbox only: delete the two key files (`.token` and `.app.token`) of a running daemon (on Windows in `%LOCALAPPDATA%\algopal\run`, elsewhere beside the socket; the names begin with the last part of the endpoint that `daemon status` shows). `algopal daemon status` still answers within 2 seconds, and the output of the daemon has `ipc.token_republished` twice. `algopal daemon rotate-auth` exits `0`, and `daemon status` answers again. `algopal mcp clients grant drill` makes a third key file, and `algopal mcp clients revoke drill` removes it. After that, `algopal mcp serve --client drill` exits `1` and prints that drill has no access. |

Automated regression coverage lives in `crates/ap-cli/tests/doctor.rs`,
`crates/ap-cli/tests/daemon_health.rs`, `crates/ap-cli/tests/price_alerts.rs`
(including the mock webhook delivery unit test in
`crates/ap-cli/src/commands/alerts.rs`), `crates/ap-cli/tests/backup_commands.rs`,
`crates/ap-cli/tests/supervisor.rs` (Windows),
`crates/ap-cli/tests/ledger_commands.rs`, and, for R8,
`crates/ap-api/tests/peers.rs`, `crates/ap-api/tests/ipc.rs`,
`crates/ap-mcp/tests/boundary.rs` and `crates/ap-cli/tests/mcp_clients.rs`.
