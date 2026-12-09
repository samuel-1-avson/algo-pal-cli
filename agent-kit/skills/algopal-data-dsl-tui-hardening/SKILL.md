---
name: algopal-data-dsl-tui-hardening
description: Sandbox parsers/DuckDB and harden data, config, and TUI.
version: 1.0.0
platforms: [linux, macos, windows]
metadata:
  hermes:
    tags: [algopal, security, duckdb, parsers, config, tui, data]
    related_skills: [algopal-rust-engineering, algopal-safety, algopal-tui, algopal-parity-testing]
---

# Algo Pal Data, DSL, Config, Indicators & TUI Hardening

Guided engineering rules for subagents executing Waves W3, W4 (`REM-T12`, `REM-T13`), W5 (`REM-T15`, `REM-T17`), and W6 (`REM-T20`) across `ap-data`, `ap-strategy`, `ap-config`, `ap-indicators`, and `ap-tui`.

## When to Use

- Implementing `REM-T09`, `REM-T10`, `REM-T11`, `REM-T12`, `REM-T13`, `REM-T15`, `REM-T17`, or `REM-T20`.
- Hardening DuckDB SQL execution, hand-rolled JSON/YAML parsers, HTTP clients, Parquet persistence, `BarBuilder` deduplication, Figment config loading, log redaction, indicator streaming parity, or TUI rendering/threading safety.
- **Don't use for:** `ap-oms`, `ap-risk`, `ap-store`, `ap-api`, or daemon/kill-switch work — use `algopal-oms-risk-hardening` instead.

## Non-Negotiable Hardening Invariants

1. **DuckDB sandboxing order matters (`crates/ap-data/src/history.rs`).**
   - Register ONLY the curated, validated history Parquet views first.
   - Immediately execute `SET enable_external_access = false;` (and `SET lock_configuration = true;` where supported) BEFORE running any caller/user SQL string.
   - Never interpolate raw user strings into view registration paths.
2. **Bound every recursive parser against stack overflow and exponential blowup.**
   - Kraken WS JSON parser (`kraken/ws.rs`): track `depth: usize` with a hard cap (`MAX_JSON_DEPTH = 64`), returning `Err(DataError::Protocol { ... })` on overflow.
   - Strategy DSL YAML parser (`dsl/v2/yaml.rs`, `dsl/parse.rs`): enforce hard caps on nesting depth (`32`), alias expansion count (`256`), total expanded nodes (`10_000`), and input byte length (`1 MiB`), returning typed `DslError`.
3. **Never fall back to an infinite-timeout HTTP client.**
   - Replace every `Client::builder()...build().unwrap_or_default()` across `coinbase.rs`, `fx.rs`, `kraken/rest.rs`, `hyperliquid/rest.rs`, and `yahoo.rs` with explicit connect + request timeouts and fallible `Result<Client, DataError>` propagation.
4. **Prevent duplicate bars and corrupt Parquet files.**
   - `BarBuilder` (`bar_builder.rs`): track `last_flushed_open_time`; never reopen a flushed bucket for late/out-of-order ticks.
   - `query_sql` (`history.rs`): deduplicate on `(symbol, venue, timeframe, open_time_ms)` keeping the latest `received_at_ms` rather than `SELECT DISTINCT` over `received_at_ms`.
   - Parquet writes (`history.rs`): enable `ZSTD` or `SNAPPY` compression (using features already enabled in `Cargo.toml`), call `sync_all()` on the temp file prior to atomic rename, and handle Windows replace semantics safely.
5. **Path env vars must not collide with `deny_unknown_fields` (`ap-config`).**
   - Register `ALGOPAL_HISTORY_DIR` in `paths.rs` and strip all `ALGOPAL_*_DIR` path variables before Figment deserializes `Config`.
   - Validate `timezone` with `jiff::tz::TimeZone::get` (supporting all IANA timezones while rejecting invalid names like `"Mars/Olympus"`).
   - Redact URL query credentials, HTTP auth headers, and JSON credential values in `logging.rs`; create Unix log files with `0o600` permissions.
6. **Indicator math must preserve 505/505 golden parity.**
   - Streaming `AdxStream` must match batch `adx` within `1e-12` across all bars including the first `2 * period` warmup bars.
   - Bound rolling-sum drift over 100k+ bars (periodic recomputation or Kahan/Neumaier summation) and clamp finite Pearson correlation strictly to `[-1.0, 1.0]`.
7. **TUI render path is pure, panic-free, theme-clean, and `< 4 ms p99`.**
   - Never directly index `&slice[start..end]` without clamping both bounds to `slice.len()` (fix `hd_chart.rs` and `chart.rs` RSI and all sibling indicator slices).
   - Never hardcode ANSI colors in widgets (`help.rs`); use `Theme` tokens so `NO_COLOR=1` and light themes work.
   - Render `NaN` profit factor as `"--"`, never `"9.99x"`.
   - Use retry-safe atomic rename in `saved_theme.rs` (matching `preset.rs`) for Windows/OneDrive safety.
   - Offload heavy `IndicatorSnapshot` computation off the synchronous reducer thread into an async `Effect` (`spawn_blocking`) guarded by a generation counter.

## Procedure

1. **Read the exact target lines first** with `read_file` before changing code (`history.rs:415-489,826-881`, `kraken/ws.rs:1854-1919`, `dsl/v2/yaml.rs:215-254`, `hd_chart.rs:380-409`, `chart.rs:565-594`, `config.rs:357-390`, `validate.rs:96-103`, `logging.rs:58-90`, `streaming.rs:102-112,809-815`).
   - Completion criterion: Exact failing behavior and sibling occurrences in the crate are identified.
2. **Write adversarial / regression tests first.**
   - Examples: DuckDB `read_text('Cargo.toml')` query rejection; 10,000-nested Kraken JSON frame; 10-level YAML "Billion Laughs" bomb; short `rsi14` chart render under `TestBackend`; `ALGOPAL_HISTORY_DIR` config load; late-tick `BarBuilder` drop; 100k-bar streaming sum drift.
   - Completion criterion: Adversarial test reproduces the failure cleanly without mutating repo files or touching external networks.
3. **Implement the fix strictly inside your `YOU OWN` paths.**
   - Do not add dependencies to `Cargo.toml`; inspect existing crate features before picking e.g. `ZSTD` vs `SNAPPY` in `parquet`.
   - Completion criterion: All new adversarial tests and existing crate tests pass.
4. **Run crate verification commands.**
   - Run `cargo fmt -p <crate> -- --check`, `cargo clippy -p <crate> --all-targets -- -D warnings`, and `cargo nextest run -p <crate>`.
   - If you touched `ap-strategy` or `ap-indicators`, also run `cargo nextest run -p ap-testkit --features parity`.
   - Completion criterion: All commands exit `0` and outputs are captured in your final report.

## Pitfalls

- **Breaking `query_sql` views when locking DuckDB:** Calling `SET enable_external_access = false` BEFORE reading/creating the history Parquet view will cause legitimate `SELECT * FROM bars` queries to fail. Always bind/materialize the allowed history source first, then lock external access before executing caller SQL.
- **Re-introducing `unwrap_or_default` or `expect` in parsers/TUI:** Workspace lints deny `unwrap_used`, `expect_used`, and `panic` in non-test code. Return typed errors or clamped slices.
- **Breaking `insta` TUI snapshots accidentally:** When fixing `help.rs` or `research.rs`, inspect any snapshot diff carefully and confirm only the intended fix changed.
- **Breaking Windows `fs::rename`:** `std::fs::rename` fails on Windows if the destination exists and is temporarily locked by OneDrive/AV. Reuse the retry + temp-file cleanup helper from `preset.rs`.

## Verification

- Every adversarial / DoS / crash / parity test passes cleanly without panics or leaks.
- `cargo fmt -p <crate> -- --check` -> exit `0`.
- `cargo clippy -p <crate> --all-targets -- -D warnings` -> exit `0`.
- `cargo nextest run -p <crate>` (plus `-p ap-testkit --features parity` for strategy/indicator changes) -> exit `0`.
- `git diff --stat` contains only files listed in `YOU OWN`.
