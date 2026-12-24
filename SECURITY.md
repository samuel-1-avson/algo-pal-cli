# Security Policy

Algo Pal (QUANT//OS) is a local, single-user tool for paper trading only. This policy covers the Rust `algopal` binary and the `crates/ap-*` workspace in this repository. The frozen Next.js web application (`app/`, `components/`, `lib/`) and Python sidecar (`quant_os/`, `tests/`) are historical reference code and are not part of the shipped binary.

## Supported versions

Algo Pal is pre-1.0 (the workspace version is `0.1.x` in `Cargo.toml`). Only the current development trunk is supported. There are no maintained release lines, no LTS branches, and no backports to older tags or commits. Fixes land on trunk first and reach a published tag only in a later release. If you reproduced a problem on an older tag or commit, say which one and check whether trunk still has it.

## Reporting a vulnerability

Report privately through GitHub Security Advisories:

https://github.com/samuel-1-avson/algo-pal-cli/security/advisories/new

Do not open a public issue, pull request, or discussion for a suspected vulnerability, and do not post exploit details publicly. No email address is published for security reports; the advisory form is the reporting channel.

Please include:

- the affected commit or version;
- the component and how it was run (daemon, CLI, or TUI; `--store` or default directories; live feed or offline; operating system);
- steps to reproduce or a proof of concept;
- the impact you believe it has.

Reports are handled in the advisory thread: confirmation, questions, fix coordination, and publication when a fix is available.

## What is in scope

- **Daemon IPC and local transport.** Caller authentication, per-client token files and their cleanup, MCP clients (one that the owner did not let in gets no key, one that has a key only reads, and a revoked key is void at once), Unix socket permissions and same-uid peer checks, Windows named pipe access, and the one-writer boundary (a second process mutating a ledger owned by a daemon).
- **Ledger, audit chain, and trading safety.** BLAKE3 audit-chain verification, event actor attribution, bypasses of the deterministic pre-trade risk gate on `order preview` or `order confirm`, intent expiry, kill-switch behaviour, direct-write refusals while a daemon owns a ledger, and `--mode live` refusals.
- **CLI and TUI.** Argument and command parsing, `--json` output, file-path handling for `--store` and for the config, data, cache, log, and history directories (including `ALGOPAL_*` overrides), terminal rendering and escape handling of untrusted strings (for example venue-supplied symbols or names), and the read-only `sql` and TUI `:sql` boundary.
- **Parsers of untrusted input.** Venue REST and WebSocket market-data responses, custom YAML strategy files, macro-calendar ICS files, config and calendar-override TOML, Parquet history files read by the local store, and recorded fixture JSON. A panic, hang, unbounded allocation, path traversal, or SQL escape reachable from any of these is in scope.
- **Secret handling.** There are no exchange credentials and no real-money account data in the program. `algopal secrets` stores values that you give it in the OS keyring, under the service name `algopal-ipc`; a variable `ALGOPAL_SECRET_<NAME>` takes their place when the keyring cannot be used. Two features use such a value: the signature of `audit export`, and the address of a webhook, which is a credential too. In scope is anything that leaks environment values, keyring material, webhook addresses, daemon tokens, ledger contents, or private file paths into logs, command output, panic messages, or network requests. `algopal secrets get` prints a value on purpose.
- **Webhooks.** Off by default. In scope is a message that goes out while they are off, goes to a server other than the four in `docs/PRIVACY.md`, or goes there without HTTPS, and a way to make a rule from an import send anything before the owner enables it.
- **Paper-only boundary.** Algo Pal sends no order to any exchange, not even to a test network. Live trading is a compile-time Cargo feature that stays off; `--mode live` is refused and the order ticket shows `Live Gate LOCKED (compile-time off)`. Attempts to enable the live feature, bypass that gate, route a real-money order, or make the project request or store real exchange credentials are security issues. Never include real exchange keys in a report, issue, test, or pull request; use synthetic values.

## What is out of scope

- **The frozen legacy web reference and its secrets.** The old Next.js application and Python sidecar are frozen reference code, are not deployed, and are not part of `algopal`. Bugs and secrets in them are not fixed or handled as vulnerabilities.
- **The retired legacy web passcode.** See the section below; it is treated as exposed by owner decision.
- **Third-party venues and data providers.** Outages, rate limits, API changes, account restrictions, or incorrect market data from Hyperliquid, Kraken, Coinbase Exchange, Frankfurter (ECB), open.er-api, or the feature-gated Yahoo Finance path are outside this policy; report them to the provider. The same applies to webhook delivery at Discord, Telegram and Slack, to desktop notification delivery and terminal-emulator behaviour.
- **Builds that enable live trading.** Issues that require a modified binary or a build with the `live` Cargo feature enabled are out of scope.
- **Compromised local environment.** An attacker who already controls your OS user account, has Administrator or root access, or has your unlocked terminal session is outside the local single-user threat model.
- **Dependency advisories already tracked.** Known advisories recorded in `deny.toml` (including the time-bounded `RUSTSEC-2026-0543` ignore with its review date) are tracked there. A vulnerability in a dependency that has a reachable path in Algo Pal is welcome.

When testing, use an isolated practice ledger (`--store <path>` or `scripts/dev/plan-gate.sh`, which isolates `ALGOPAL_*` directories). Do not test against another user's ledger, do not touch an active paper soak run, and do not probe public venue endpoints in ways that break their terms.

## Retired legacy web passcode

The legacy Next.js application in this repository is a frozen reference, is never deployed again, and has no place in Algo Pal (which has no web passcode). Its old SQLite database (`.quant-os-data/quant-os.sqlite`) was committed from the first commits and removed from tracking at `61fdb1f`, but it remains in the public git history. The repository is public.

By owner decision (D-119 in `docs/rust-tui/PROGRESS.md`), git history is not rewritten and the legacy passcode is treated as exposed and retired. The old database can contain the admin scrypt hash and any data that app stored; it must not be treated as confidential.

- Anyone still running the old app must set a new passcode. Never reuse the retired passcode.
- If the passcode was ever reused anywhere else, rotate it there and record a new decision in `docs/rust-tui/PROGRESS.md`.
- Do not report the legacy passcode or the contents of the old database as a new vulnerability; neither is used by Algo Pal.
