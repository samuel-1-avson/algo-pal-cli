# Phase 1 report: Workspace, core types, CLI skeleton

| Field | Value |
| --- | --- |
| Branch | `phase-1/workspace-core` |
| Commits | `8628a4d..6a1b113` (21 commits) plus this report commit |
| Dates | 2026-12-05 → 2026-12-05 |
| Result | READY FOR REVIEW — two exit criteria have recorded deviations |

## 1. Exit criteria

| Criterion (from ROADMAP §4) | Evidence (command + result) | Pass |
| --- | --- | --- |
| `cargo nextest run` green on all three OSes | Fresh clone at `6a1b113`: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo nextest run --workspace` (161/161) all pass on Windows. The Ubuntu/macOS matrix is defined but has not run remotely (no push). | ⚠️ Windows verified; Linux/macOS pending first CI run |
| `algopal --help` lists the full command tree | 20 top-level nouns: daemon, quote, candles, book, data, backtest, strategy, order, bots, risk, kill, ask, agent, mcp, plugin, audit, config, secrets, doctor, completions. 29 CLI tests pass. | ✅ |
| All golden fixture JSON deserializes into `ap-core` types | `ap-testkit` parses 485/485 JSON fixtures with `schema=1` and the `web-reference-v0` provenance tag; 200 risk cases deserialize into `PortfolioState`/`RiskPolicy`/`MarketQuote`/`RiskEvaluation`; 11,720 candles deserialize into `Candle`. The indicator, strategy, backtest, DSL, research, render, snapshot, and CLI families are parsed as JSON but typed in Phase 3 (D-009). | ⚠️ Partial by recorded decision |
| Workspace builds, lints, and passes dependency policy | Fresh clone: build, fmt, clippy, nextest, `cargo deny check` (advisories/bans/licenses/sources all ok), and `cargo audit` (0 vulnerabilities) pass. | ✅ |
| 33 instruments with session calendar ids | `instruments.toml` has 33 entries; 21 registry tests cover count, uniqueness, venue calendars, and validation. | ✅ |

## 2. What was built

**Workspace (`Cargo.toml`, `crates/*`)**

- 17-crate workspace: the 16 TARGET crates plus the dev-only `ap-testkit` (D-006). Edition 2024, resolver 3, pinned stable toolchain, workspace lints (`unsafe_code = forbid`, clippy deny/warn set), `deny.toml`, and `rustfmt.toml`.
- All crates compile; only `ap-core`, `ap-config`, `ap-cli`, and `ap-testkit` have Phase 1 implementations. The rest are placeholders.

**`ap-core`**

- `money.rs`: `Price`/`Qty`/`Money` over `rust_decimal`, `Currency` (USD/EUR/GBP/GHS), checked arithmetic, scale validation, exact decimal serde.
- `ids.rs`: ten ULID newtypes with typed `FromStr`, `Display`, transparent string serde, and clock-free constructors.
- `clock.rs`: `Clock` trait, `WallClock`, deterministic `SimClock`.
- `error.rs`: `CoreError`/`Result`.
- `types.rs`/`enums.rs`: the Phase 1 domain set ported from `lib/types.ts` with camelCase fields, reference enum names, ULID ids, Unix-millisecond wire timestamps, `Actor` string form, and a webhook-redacting `AlertRule` `Debug`.
- `instruments.rs` + `instruments.toml`: all 33 reference instruments verbatim, session calendar ids, validated registry.

**`ap-config`**

- `paths.rs`: `BaseDirs`-based platform paths matching TARGET §11 (`%APPDATA%\algopal`, `%LOCALAPPDATA%\algopal`), `ALGOPAL_*_DIR` overrides, explicit `ensure_dirs` only.
- `config.rs`/`validate.rs`: layered figment config (defaults < `config.toml` < `ALGOPAL_*` env < explicit overrides), strict unknown-key rejection, mode/currency/timezone/risk/AI/MCP validation, loopback-only MCP bind.
- `logging.rs`: tracing subscriber, daily rolling non-blocking file logs, exact-string secret redaction for keys and `Bearer` values, `LoggingGuard` flush-on-drop, no panic on double init.

**`ap-cli`**

- Full clap 4 tree for the TARGET §10.2 surface, global `--json` with the `algopal.cli.v1` envelope, real `config path` and `config validate`, shell completions, `doctor`, and friendly Phase-N stubs that perform no I/O.
- 14 unit + 15 integration tests; all stubs are inert, and no live-trading path exists.

**`ap-testkit`**

- Hermetic golden/dataset loaders rooted at `CARGO_MANIFEST_DIR`, transparent gzip, typed `FixtureError`, path-escape rejection, and a `parity` feature.
- 505 payload files enumerated (485 JSON/JSON.gz + 20 YAML DSL inputs); 485 JSON files parsed with provenance; 200 risk cases and 11,720 candles typed.

**CI and agent docs**

- `.github/workflows/rust-ci.yml`: Ubuntu/macOS/Windows matrix with fmt, clippy, nextest, deny, and audit.
- `AGENTS.md` updated for the 17-crate workspace and verified commands.

## 3. Quality metrics

- Tests: 161 workspace tests, 161 new in Phase 1, 0 skipped; plus 6 `parity` tests.
- Breakdown: `ap-core` 81, `ap-config` 51, `ap-cli` 29; `ap-testkit` 6 parity tests.
- Fixtures: 485/485 JSON parsed; 20 YAML inputs enumerated; 200 risk cases and 11,720 candles typed.
- Clippy / fmt / deny / audit: clean in the working tree and a fresh clone.
- Benchmarks: none in Phase 1.
- Coverage: not measured.

## 4. Decisions made (D-NNN)

| ID | Decision | Reason |
| --- | --- | --- |
| D-006 | Add a dev-only `ap-testkit` crate (not in TARGET §5) for golden-fixture loaders and comparison helpers; only a `[dev-dependencies]` entry | Shared by parity tests; recommended by `algopal-rust-engineering`. The skill's suggested D-003 was already used in P0 |
| D-007 | Config monetary limits (`risk.max_order_notional_usd`, `ai.monthly_budget_usd`) are `i64` whole-dollar caps; ledger money remains `Price`/`Qty`/`Money` | Avoids f64 in config and keeps TOML/env parsing simple; the $1 granularity is a conservative ceiling. Revisit when config is wired to risk (P5) |
| D-008 | `Price`/`Qty`/`Decimal` serialize as exact decimal strings and accept JSON numbers on input; instants use Unix milliseconds | Exactness beats float tokens; the golden risk fixtures still deserialize. Parity tests compare values, not token types |
| D-009 | Phase 1 typed fixture coverage is the 200 risk cases and 11,720 candles; the other golden families are parsed and provenance-checked but typed in Phase 3 | Avoids porting Phase 3 quant models twice; no fixture is left unvalidated. The strict "all golden JSON into ap-core types" criterion is therefore a recorded deviation |

## 5. Deviations from the plan

- **Typed-fixture boundary (D-009):** all 485 JSON fixtures parse and carry provenance; only risk and candle fixtures are typed into `ap-core` in Phase 1. Indicator/strategy/backtest/DSL/research/render/snapshot/CLI models are Phase 3 deliverables.
- **Linux/macOS CI not executed:** the matrix workflow is committed, but no push was permitted, so only Windows has a real green run. The first PR/push must verify the other two runners.
- **Keyring secrets are stubs (B-06):** `algopal secrets set|delete|list` report the Phase 6 stub; keyring-backed storage is deferred until the AI/provider layer needs it. The ROADMAP Phase 1 deliverables do not require it; the agent-kit phase note does.
- **`AGENTS.md` protected-file edit:** the project-status table row could not be edited (approval prompt timed out); the file still says the Rust workspace was created in Phase 1, which remains accurate. The rest of the Rust commands/layout update landed.
- **`Instrument.session_calendar`** was added as an `Option<String>` to satisfy the session-calendar deliverable; it is not in the TypeScript interface. The TOML loader always sets it.
- **`Fill`** was modeled from the reference's paper-fill/ledger fields because `lib/types.ts` has no standalone `Fill`; **`Position`** mirrors `PaperPosition` and has no id until `ap-store` persists positions.
- **`TradingBot.strategyId`** stays `String` for custom YAML strategies; built-in ids are validated in `ap-strategy` later.
- **Config `Currency`** reuses `ap_core::Currency`; paths use `BaseDirs` rather than `ProjectDirs` so Windows paths match TARGET §11 exactly.

## 6. Known issues and risks

| Issue | Impact | Proposed handling |
| --- | --- | --- |
| Linux/macOS CI not run remotely | The cross-platform exit criterion is unproven | Push the branch/PR when approved and watch the first matrix run; fix runner-only issues immediately |
| Quant fixture families are JSON-only until Phase 3 | No typed parity yet for indicators/strategies/backtests/DSL/research/render/snapshot/CLI | Phase 3 owns those models and parity tests; `ap-testkit` already proves the files parse and carry provenance |
| Keyring secrets commands are stubs | Users cannot store provider/exchange keys from the CLI yet | Implement with `keyring` in Phase 6 (B-06); no secrets are accepted or printed now |
| `AGENTS.md` status-table row not updated | Documentation says the workspace was "created in Phase 1" instead of "active" | Cosmetic; needs a protected-file edit approval |
| Native Windows needs direct MSVC exports | `cargo` fails with `link.exe` access denied if the MSVC environment is lost | Documented in PROGRESS §Local Rust build environment; WSL2 or a VS dev shell are alternatives |
| `Price`/`Qty` serialize as strings | An API consumer expecting TS numeric tokens must adapt | D-008; revisit if the JSON-RPC schema requires numbers |
| Config caps are whole dollars | Sub-dollar notional/budget ceilings are not representable | D-007; switch to `Decimal` when risk config is wired in P5 |
| CLI stubs exit 0 | Scripts cannot distinguish "not implemented" from success without `--json` | The JSON envelope carries `status: unimplemented`; revisit exit-code policy in Phase 9 |

## 7. Needs from the human

1. Approve merging `phase-1/workspace-core` into `main` and starting Phase 2.
2. Decide whether to push the branch so the Ubuntu/macOS Rust CI runs; without a push those runners remain unverified.
3. Approve the protected-file `AGENTS.md` status-row edit if the cosmetic wording matters.
4. Confirm keyring-backed `algopal secrets` can wait until Phase 6 (B-06) or require it before Phase 2.

## 8. Next phase

Draft Phase 2 task board (not started):

| ID | Task | Depends on | Owner |
| --- | --- | --- | --- |
| P2-T00 | Research and pin venue APIs (Hyperliquid REST/WS, Kraken REST/WS v2, Yahoo, macro calendar sources) into `docs/rust-tui/research/P2-venues.md` | — | researcher |
| P2-T01 | `ap-data`: normalized `Tick`, `Trade`, `BookSnapshot`, `BookDelta`, `Bar`, `FeedHealth`, and `MarketDataSource` trait | T00 | subagent |
| P2-T02 | Hyperliquid REST adapter (`metaAndAssetCtxs`, `l2Book`, `candleSnapshot`, funding) with recorded fixtures | T01 | subagent |
| P2-T03 | Hyperliquid WS adapter (`allMids`, `trades`, `l2Book`, `candle`) with reconnect/backoff/jitter and REST resync | T02 | subagent |
| P2-T04 | Kraken REST adapter + explicit symbol map (fixes L3) | T01 | subagent |
| P2-T05 | Kraken WS v2 adapter (ticker, book, trade) with reconnect | T04 | subagent |
| P2-T06 | FX adapter (Frankfurter + open.er-api) for reporting currencies including GHS | T01 | subagent |
| P2-T07 | Yahoo adapter behind `unofficial-sources` (off by default) with session-correct 4h aggregation (fixes L2) | T01 | subagent |
| P2-T08 | Session calendars + US holiday tables | T01 | subagent |
| P2-T09 | Bar builder (trades/ticks → bars, `BarClosed`) + streaming-vs-batch property test | T08 | subagent |
| P2-T10 | Data-quality monitor (staleness, sequence gaps, MAD outliers, cross-venue divergence) | T01 | subagent |
| P2-T11 | History store (partitioned Parquet + DuckDB reader) and `data backfill` with pagination/rate limits | T01 | subagent |
| P2-T12 | Official macro calendar ingestion + `calendar_overrides.toml` | T00 | subagent |
| P2-T13 | CLI `quote`, `candles`, `book`, `data`, `calendar` wired to `ap-data`; recorded-fixture tests | T02–T12 | subagent |
| P2-T14 | 24-hour soak, 2 years BTC/ETH 1h + 6 months 1m history, exit gate and report | all | lead |

## Appendix: archived task board

| ID | Task | Depends on | Owner | Status |
| --- | --- | --- | --- | --- |
| P1-T00 | Finalize board and create `phase-1/workspace-core` | — | lead | done |
| P1-T01 | Workspace scaffolding (17 crates, lints, toolchain, deny, rustfmt) | T00 | lead | done |
| P1-T02 | `ap-core` domain types/enums | T01, T03 | subagent | done |
| P1-T03 | `ap-core` money, ids, clock, errors | T01 | subagent | done |
| P1-T04 | 33-instrument registry + session calendars | T02 | subagent | done |
| P1-T05 | `ap-config` paths, figment config, validation | T01 | subagent | done |
| P1-T06 | `ap-cli` full command tree, `--json`, completions | T02, T05 | subagent | done |
| P1-T07 | Tracing, redaction, rolling logs | T01 | subagent | done |
| P1-T08 | Rust CI matrix | T01 | lead | done |
| P1-T09 | `ap-testkit` golden-fixture loader + parity feature | T02, T03 | test-engineer | done |
| P1-T10 | `AGENTS.md` Rust workspace update | T06 | lead | done |
| P1-T11 | Phase 1 exit gate and report | all | lead | this commit |
