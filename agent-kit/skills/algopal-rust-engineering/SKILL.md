---
name: algopal-rust-engineering
description: Rust engineering standards for the Algo Pal workspace. Covers crate layout and dependency rules, workspace lints, error handling, money and time types, async and concurrency rules, logging, testing tools, dependency policy, cross-platform concerns, and the per-commit check suite. Load for any Rust work from Phase 1 onward.
version: 1.0.0
metadata:
  hermes:
    tags: [algopal, rust, engineering-standards]
    related_skills: [algopal-orchestrator, algopal-parity-testing, algopal-quant-domain, algopal-code-review]
---

# Rust engineering standards (Algo Pal)

The design is in `docs/rust-tui/TARGET_ARCHITECTURE.md` (§5 workspace, §6 subsystems). The chosen crates are in `docs/rust-tui/FEATURES_AND_TECH_STACK.md` §3. This skill is about **how** to write the code.

## 1. Workspace layout and dependency direction

```text
crates/
  ap-core        domain types, Price/Qty/Money, IDs, enums, errors, Clock
  ap-config      config layering, paths, validation
  ap-data        venue data adapters, bar builder, quality, history store
  ap-store       event log, projections, snapshots, audit chain
  ap-indicators  streaming + batch indicators            (pure)
  ap-strategy    Strategy trait, built-ins, DSL v1/v2, WASM bridge   (pure)
  ap-risk        risk checks, day roll, budgets           (pure)
  ap-backtest    simulator, cost models, research, stats  (pure + rayon)
  ap-oms         order state machine, venues, paper matcher
  ap-engine      actors, bus, scheduler, bots, alerts
  ap-ai          LLM providers, agent runtime, tools, approvals
  ap-mcp         MCP server + client
  ap-plugin      Extism host
  ap-api         JSON-RPC IPC, optional HTTP
  ap-tui         ratatui app
  ap-cli         binary `algopal`
  ap-testkit     (dev-only) fixture loaders, comparison helpers, builders
```

- **Pure crates** (`ap-core`, `ap-indicators`, `ap-strategy`, `ap-risk`, `ap-backtest`) never depend on `tokio`, `reqwest`, the filesystem (except tests), or the wall clock. They take a `Clock` or explicit timestamps.
- Clients (`ap-tui`, `ap-cli`) depend on `ap-api` types, not on engine internals.
- `ap-testkit` is not in the TARGET_ARCHITECTURE list. Creating it is decision D-003, recorded when it is created in Phase 1. It is only ever a `[dev-dependencies]` entry.
- Check for cycles with `cargo tree -e normal -i <crate>` when unsure.

## 2. Workspace manifest rules

- Every external dependency is declared once in root `[workspace.dependencies]` with a pinned minor version and minimal features. Crates use `dep = { workspace = true }`.
- Only the lead agent edits root `Cargo.toml` and `Cargo.lock`.
- Use edition 2024 and `resolver = "3"`, pinned in `rust-toolchain.toml` (stable channel plus `clippy` and `rustfmt` components).
- Workspace lints:
  ```toml
  [workspace.lints.rust]
  unsafe_code = "forbid"
  missing_debug_implementations = "warn"
  [workspace.lints.clippy]
  unwrap_used = "deny"      # relaxed with #[allow] in tests only
  expect_used = "deny"
  panic = "deny"
  todo = "deny"
  dbg_macro = "deny"
  print_stdout = "deny"     # except in ap-cli output module
  float_cmp = "deny"
  pedantic = { level = "warn", priority = -1 }
  ```
  Each crate's manifest has `[lints] workspace = true`.

## 3. Types and errors

- **Money and quantities:** use `ap_core::{Price, Qty, Money}` over `rust_decimal::Decimal`. Checked arithmetic returns `Result`. Never `f64`, never `as` casts on money.
- **Statistics:** `f64` is fine for indicators and metrics, which are signals rather than accounting.
- **IDs:** ULID newtypes (`OrderId`, `IntentId`, `BotId`, `AgentId`, `ClientId`, `PluginId`). Never pass raw `String` IDs across crate boundaries.
- **Time:** `jiff::Timestamp` for instants and `jiff::Zoned` for calendar logic. Never `SystemTime::now()` outside `WallClock`.
- **Enums** mirror `lib/types.ts` with `#[serde(rename_all = "SCREAMING_SNAKE_CASE")]` so JSON stays wire-compatible. Mark public enums `#[non_exhaustive]`.
- **Errors:** `thiserror` enums per crate (`ap_data::Error`, …). `anyhow` or `color-eyre` only in `ap-cli` `main`. Errors carry context (symbol, venue, order id), never secrets.
- **Constructors validate.** Invalid states should be unrepresentable where practical (for example `NonEmptyVec`, `PositiveQty`).

## 4. Async and concurrency

- `tokio` multi-thread runtime, created only in binaries (`ap-cli`). Libraries expose `async fn` and never build runtimes.
- Never block in async code. Use `spawn_blocking` for SQLite writes and heavy compute, or a dedicated thread with a channel (the event-store writer).
- **Every channel is bounded.** Market data uses `broadcast`; on `RecvError::Lagged`, mark the feed STALE and resync. Commands use `mpsc`. Latest state goes to UIs through `watch`.
- One actor owns each piece of mutable state. No `Arc<Mutex<_>>` shared across actors for trading state.
- Every external call has a timeout (`tokio::time::timeout`) and retry with backoff and jitter (`backon`). Respect venue rate limits (`governor`).
- Cancellation: actors take a `CancellationToken` (`tokio-util`) and shut down gracefully, flushing the store.

## 5. Logging and observability

- `tracing` everywhere: `#[instrument(skip(secret_fields))]` on actor handlers and adapters.
- Structured fields (`symbol`, `venue`, `order_id`, `bot_id`, `corr_id`), not formatted strings.
- Levels: `error` (needs attention), `warn` (degraded), `info` (lifecycle), `debug` (flows), `trace` (payloads, never including secrets).
- The redaction layer (Phase 1) masks known secret field names. Wrap secrets in `secrecy::SecretString`.

## 6. Testing

| Kind | Tool | Where |
| --- | --- | --- |
| Unit | built-in `#[test]`, `cargo nextest` | `src/**` `mod tests` |
| Property | `proptest` | ledger invariants, streaming ≡ batch, state machines, parsers |
| Parity | fixture tests behind feature `parity` | `crates/<crate>/tests/parity_*.rs` (see `algopal-parity-testing`) |
| Snapshot | `insta` | TUI frames (`TestBackend`), reports, `--json` output |
| Integration | `tests/` + recorded fixtures, `wiremock` | adapters (no live network in CI), daemon + IPC |
| Fuzz | `cargo-fuzz` | DSL parser, venue message parsers, JSON-RPC |
| Bench | `criterion` or `divan` | `benches/` in hot crates |

- **No network in default tests.** Live-network smoke tests are `#[ignore]` and run on demand with `--run-ignored`.
- Tests are deterministic: `SimClock`, fixed seeds, no sleeps (use `tokio::time::pause()` for timers).
- Name tests after behavior: `rejects_order_when_daily_loss_exceeded`.

## 7. Dependency policy

- Before adding a crate, check that it:
  - is maintained (a release in the last 12 months, or stable and widely used)
  - has an acceptable license (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode, MPL-2.0 with care; never GPL or AGPL in the binary)
  - pulls few transitive dependencies
  - passes `cargo deny check`
- Prefer the crates listed in FEATURES_AND_TECH_STACK §3. Choosing something else is a `D-NNN` decision.
- **Never** use `serde_yaml` (deprecated). For YAML, follow that document's guidance and verify the crate's status first.
- Verify current APIs on docs.rs. Versions move; do not rely on memory for `ratatui`, `rmcp`, `rig-core`, or `extism` APIs.

## 8. Cross-platform

- Paths come from `directories` and are joined with `Path` APIs, never string concatenation.
- IPC: the `interprocess` crate. Unix socket with mode `0600`; Windows named pipe restricted to the current user. Test on all three operating systems in CI.
- Terminal: `crossterm` only. Detect capabilities (truecolor, images) at runtime and fall back gracefully.
- Line endings: `.gitattributes` with `* text=auto eol=lf`, except for files that must stay CRLF.

## 9. Documentation

- Every public item gets a rustdoc comment; crate-level docs explain the purpose and the invariants.
- Architectural changes go in an ADR in `docs/adr/`. User-facing changes go in `docs/book/` (from Phase 9; earlier, note them in the phase report) and in `CHANGELOG.md`.

## 10. Per-commit check suite (must be green)

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace
cargo nextest run --workspace --features parity     # when quant crates changed
cargo deny check
```

## 11. Rust CI workflow (created in Phase 1)

`.github/workflows/rust-ci.yml` runs on Ubuntu, macOS, and Windows:

1. checkout
2. `dtolnay/rust-toolchain@stable` with clippy and rustfmt
3. `Swatinem/rust-cache@v2`
4. `taiki-e/install-action` for `cargo-nextest` and `cargo-deny`
5. the check suite above

Add the parity job and the benchmark-regression job in Phase 3.
