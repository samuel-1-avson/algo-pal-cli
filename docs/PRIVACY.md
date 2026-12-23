# Algo Pal Privacy and Zero-Telemetry Guarantee

Algo Pal is a local, single-user desktop and terminal tool for quantitative research and paper trading. It does not operate a service, does not create an account, and does not collect usage data. This document states what it guarantees, what it stores on your machine, what it sends over the network, and how to check those claims.

## Zero-Telemetry Guarantee

Algo Pal contains no analytics, no usage metrics, no crash reporting, no error-tracking SDK, no advertising identifiers, no update checker, no remote configuration, and no phone-home requests.

A static scan of every non-test Rust source file under `crates/` finds zero telemetry, analytics, crash-reporting, or advertising endpoints. The audit finding is recorded in `docs/rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md` section 2.3. The outbound HTTP hosts found in the source tree are public market-data and reference-rate providers, plus two loopback-only defaults for features that are not implemented yet:

- Venue and market data: `api.hyperliquid.xyz`, `api.hyperliquid-testnet.xyz`, `api.kraken.com`, `api.exchange.coinbase.com` (candles backfill only), `api.frankfurter.dev`, `open.er-api.com`.
- Feature-gated and off in default builds: `query1.finance.yahoo.com` (requires Cargo feature `unofficial-sources`).
- Loopback only, not contacted in this build: `http://127.0.0.1:11434` (default Ollama provider entry in `config.toml`) and MCP HTTP bind `127.0.0.1:7878` (validation accepts loopback addresses only). `algopal ask`, `agent`, and `mcp serve` are stubs that make no calls.

No request carries an installation ID, user ID, machine fingerprint, or ledger contents. As with any HTTPS request, a venue sees your IP address and the standard client request headers. There is no third-party proxy in front of those calls.

## What Algo Pal stores locally

Algo Pal resolves its directories through the platform's standard config and data roots (`directories::BaseDirs`) with the application name `algopal`: on Windows `%APPDATA%\algopal` for config and `%LOCALAPPDATA%\algopal` for data, on Linux `~/.config/algopal` and `~/.local/share/algopal`, and the equivalent Application Support locations on macOS. Each directory can be overridden with an environment variable (`ALGOPAL_CONFIG_DIR`, `ALGOPAL_DATA_DIR`, `ALGOPAL_CACHE_DIR`, `ALGOPAL_LOG_DIR`, `ALGOPAL_HISTORY_DIR`).

- Config directory: `config.toml` (settings you write: risk limits, provider chain, alerts, AI provider entries) and `calendar_overrides.toml` (macro-calendar overrides). Read-only commands such as `algopal config path` create nothing.
- Data directory: `ledger.sqlite` plus its SQLite WAL/SHM files (event-sourced paper ledger with the BLAKE3 audit chain), `<ledger>.bots.json` (bot registry), `<ledger>.bots.json.unsaved` (present only while a change to the registry could not be saved), `<ledger>.alerts.json` (price alert rules, what they did, and imported rules that cannot be used; it holds the name of a webhook secret, never its address), `<ledger>.alerts.lock` (empty, held while the rules change), `<ledger>.daemon.json` (daemon heartbeat record), `<ledger>.daemon.out` (daemon startup output), `<ledger>.restore-journal` and `restore-<time>.incoming/` (present only while `backup restore` works), `before-restore-<time>/` (what a restore with `--force` replaced, kept until you delete it; also beside `config.toml`), `history/` (ZSTD Parquet candle partitions and `warm-universe.log`), and `logs/` (rolling daemon tracing logs).
- Cache directory: disposable artifacts only.
- OS runtime or temporary directory: the daemon's local IPC endpoint is a Unix socket under `$XDG_RUNTIME_DIR` or the temp directory, or a Windows named pipe `\\.\pipe\algopal-<hash>`. Beside it sits the random per-client token file (`*.token`, and `*.app.token` for the TUI client) used to authenticate callers. On Unix the socket is mode 0600 and the token file is created with owner-only permissions; on Windows the token files are in `%LOCALAPPDATA%\algopal\run`, a folder of your user account. Each program presents its own key only, and the daemon's log never contains a key. The daemon removes its key files when it stops cleanly. On Windows the pipe uses the default security descriptor (owner, Administrators, SYSTEM), as documented in `crates/ap-api/src/ipc.rs`.
- Explicit ledgers: with `--store ./practice.sqlite`, all ledger, bot, daemon record, and output files live beside the path you name, not in the data directory.

No exchange credentials, API keys, or real-money account data are stored. The OS keyring holds only what you put there with `algopal secrets set`. The program reads such an entry when you ask for it, or when it sends a price alert to a webhook that names it. The default config contains a `keyring:anthropic` reference under `ai.providers`, but the AI adapter is a placeholder and does not resolve it. Nothing is uploaded, synced, or backed up by Algo Pal.

## When Algo Pal uses the network

Only when you run a command that fetches market data or open a feed: `quote`, `candles`, `book`, `data backfill`, `data warm`, `live`, a bare `algopal` or `algopal tui` interactive start (which streams the public tape by default), or a daemon started with `--live`. `algopal tui --offline` and `algopal tui --plain` with no explicit feed make no outbound market-data connections. `backtest`, `scan` (after data exists), `sql`, `strategy` commands, `calendar` (reads local ICS files you pass with `--ics`), `audit`, `positions`, `orders`, `fills`, and `risk show` read local files only. Daemon alerts use the operating system's desktop notification service, not a remote push service. Price alerts can also go to a webhook of yours at Discord, Telegram or Slack. This is off unless you set `alerts.webhooks_enabled` and give a rule a webhook; the message then holds the symbol, the condition and the price.

## How to verify

From the repository root:

```bash
# 1. Expect no matches for telemetry or analytics terms in non-test Rust sources
grep -rnE "telemetry|analytics|sentry|posthog|segment|mixpanel|amplitude|bugsnag|crash" crates/*/src --include="*.rs"

# 2. List every URL literal in the source tree
grep -rhoE "https?://[a-zA-Z0-9./_-]+" crates/*/src --include="*.rs" | sort -u
```

The second command prints only provider API bases, documentation links, example placeholders, and the two loopback defaults described above. To verify behaviour at runtime, run `algopal tui --offline` or a backtest with network access disabled (for example in a network namespace or firewall-isolated session) and inspect the files written under the directories printed by `algopal config path`. Running the build and tests needs Cargo's normal dependency downloads; the built binary does not contact those registries.

## Changes and contact

Any future network feature must be documented here and in `README.md`, and telemetry would have to be strictly opt-in before it could ship; the current policy is none at all. This policy covers the Rust `algopal` binary in this repository; the frozen TypeScript web reference and Python sidecar are historical reference code and are not part of the shipped binary.

Questions or reports about privacy or telemetry: open an issue on the project's GitHub issue tracker. The repository URL is recorded in `scripts/install/install.ps1` and `docs/rust-tui/RELEASING.md`. No contact email is published with this build.
