# Phase 0 report: Prep and reference freeze

| Field | Value |
| --- | --- |
| Branch | `phase-0/reference-freeze` |
| Commits | `49df44d..923e024` (16 task commits) plus this report commit |
| Dates | 2026-12-05 → 2026-12-05 |
| Result | READY FOR REVIEW |

## 1. Exit criteria

| Criterion (from ROADMAP §4) | Evidence (command + result) | Pass |
| --- | --- | --- |
| CI workflow present and passing locally | `.github/workflows/web-ci.yml` runs `npm ci`, typecheck, lint, test, `fixtures:check`, build. Locally and in a fresh clone: typecheck 0, lint 0, 94/94 tests, fixtures 505/505, build 0. Workflow YAML parses. | ✅ |
| Golden fixtures generated deterministically | `npm run fixtures:check` exited 0 twice in the working tree and once in a fresh clone (505 files). `.json` files byte-compared; `.json.gz` compared after gunzip. | ✅ |
| Database untracked | `git ls-files .quant-os-data` returns 0 files; `.quant-os-data/` and `*.tsbuildinfo` are ignored. | ✅ |
| ADRs present | `docs/adr/ADR-001.md` … `ADR-012.md` plus `README.md`; all required sections and relative links resolve. | ✅ |
| Status doc corrected | `docs/IMPLEMENTATION_STATUS.md` reconciled with audit §3/§7, 14 rows with reasons and audit links (commit `2911658`). | ✅ |
| Rust toolchain ready | rustc/cargo 1.98.1, clippy 0.1.98, rustfmt 1.9.0-stable, cargo-nextest 0.9.152, cargo-deny 0.22.3, cargo-insta 1.49.0, cargo-audit 0.23.0 all report versions. | ✅ |

Additional Phase 0 deliverables: `web-reference-v0` tag at `1689d0f`, npm canonical with `package-lock.json`, a 94-test runner, five frozen datasets, 505 golden files, H2/H3/S2/S4 fixes, and 12 ADRs.

## 2. What was built

**Reference freeze and repository hygiene**

- Tag `web-reference-v0` → `1689d0f` (pre-existed from the planning session; verified and reused).
- Branch `phase-0/reference-freeze`; planning docs, audit, and Hermes agent kit committed (`49df44d`).
- `.quant-os-data/` untracked and ignored; `.gitignore` covers runtime data, Python caches, `target/`, temp fixtures, and `*.tsbuildinfo`.
- `bun.lock` removed; `package-lock.json` committed; npm is canonical (D-001).
- `.gitattributes` normalizes text files to LF so golden fixtures are byte-identical on Windows and Linux; `.json.gz` is marked binary.
- `tsconfig.tsbuildinfo` untracked (B-01 closed).

**Test runner, lint, and CI**

- `tsx` test runner: `npm test` discovers 21 test files; 94 tests pass, 0 skipped.
- `npm run typecheck` and `npm run lint` are clean; `.eslintrc.json` deleted; flat ESLint config kept; `next.config.ts` no longer ignores lint during builds.
- `.github/workflows/web-ci.yml` runs install, typecheck, lint, tests, fixture check, and build.

**Frozen datasets** (`fixtures/datasets/`, closed bars only)

| Dataset | Symbol | Provider | Timeframe | Bars | Gaps |
| --- | --- | --- | --- | ---: | ---: |
| `btc_1h` | BTC/USD | Hyperliquid | 1h | 3000 | 0 |
| `eth_15m` | ETH/USD | Hyperliquid | 15m | 3000 | 0 |
| `spy_1h` | SPY | Yahoo Finance | 1h | 2000 | 291 |
| `eurusd_1h` | EUR/USD | Yahoo Finance | 1h | 3000 | 25 |
| `paxg_1d` | PAXG/USD | Kraken | 1d | 720 | 0 |

SPY and EUR/USD gaps are session/weekend gaps; reported in `MANIFEST.json`, never filled. Each file is SHA-256 hashed in the manifest.

**Golden fixtures** (`fixtures/golden/`, 505 files, 17 MB)

- 295 indicator series: 23 `calc*` functions × 5 datasets × default + two alternates.
- 5 snapshot files: `computeIndicatorSnapshot` at 50 sampled indices per dataset (scalar `latest`, `structure`, `regime`; D-003).
- 70 strategy files: all 14 strategies at every index ≥ 35 of every dataset.
- 20 DSL cases (13 valid, 7 invalid) with inputs, parse results, per-bar signals, and backtests.
- 70 backtests: 14 strategies × 5 datasets with fixed request parameters.
- 6 research files: grid, walk-forward, and seeded block-bootstrap Monte Carlo on BTC and SPY.
- 1 risk file: 200 synthetic cases covering every check id in a pass and a block outcome (the reference has no warn tier).
- 1 CLI file: 100 `parseQuantCommand` inputs.
- 17 render files: ASCII chart (candle/Heikin-Ashi), sparklines, equity/drawdown curves, density gauge/tape, telemetry card, price visualizer, block clock.
- `fixtures/golden/README.md` records the layout, comparison rules, divergences, gzip policy, and snapshot compaction.
- `npm run fixtures:check` passed twice and in a fresh clone; three strategy signals and one backtest total-return matched direct calls.

**Interim web fixes** (commit `f9e559b` plus the alerts-redaction follow-up)

- H2: UTC day-roll helper, persisted `dailyStartAt`, DAY_ROLLED audit, roll before snapshot and every risk evaluation; legacy states roll on first load.
- H3: bots evaluate only closed bars, with a per-bar claim (`claimBotBarEvaluation`) so concurrent ticks cannot both act; the closure cutoff uses the series fetch time so cached partial bars stay dropped. Bot metrics and analysis also use closed bars.
- S2: VIEWER/TRADER authorization on engine GET, backtests GET/POST, bot metrics/analyze, portfolio intelligence, and all AI routes; in-process 20 req/min per-IP token bucket for AI with 429 + `Retry-After`.
- S4: every alerts response (GET and authenticated create/delete/toggle/evaluate) returns only the webhook origin plus `/…redacted`; `evaluate` requires TRADER.
- UI session propagation: `AuthTokenContext` / `useAuthHeaders` wired through QuantTerminal and every panel that calls a protected route (reviewer blocker).
- `.env.example` documents the session-signing variable with an empty value.

**Documentation**

- `docs/IMPLEMENTATION_STATUS.md` corrected against the audit (✅/🟡/🔴, reasons, links).
- `docs/adr/` with ADR-001–012 and an index.

## 3. Quality metrics

- Tests: 94 total, 19 new, 0 skipped.
- Golden fixtures: 505 files, 17 MB; gzip above 64 KiB; deterministic re-export.
- Lint rules downgraded: none.
- Dataset validation: strictly increasing times, no duplicates, OHLC bounds, no NaN; manifest hashes verified.
- Typecheck, lint, tests, fixtures, and build: all green in the working tree and in a fresh clone.
- Benchmarks: none in Phase 0.

## 4. Decisions made (D-NNN)

| ID | Decision | Reason |
| --- | --- | --- |
| D-001 | npm canonical; `bun.lock` removed; `package-lock.json` committed | CI uses `npm ci`; Bun is not installed on the build host. Reversible via git. |
| D-002 | Golden fixtures above 64 KiB are level-9 `.json.gz`; `--check` compares decompressed bytes | Keeps the set at 17 MB instead of >100 MB and avoids false mismatches from a different zlib build. |
| D-003 | Snapshot fixtures store scalar `latest`, `structure`, `regime` at 50 sampled indices, not full prefix arrays | Full prefix snapshots exceeded 100 MB; indicator series are covered exhaustively elsewhere. |
| D-004 | One risk blackout block case runs at the frozen US NFP timestamp (2026-01-02T13:30Z) | The ±240-minute blackout window has no active event at 2026-01-01T00:00Z, so the block path was otherwise unreachable. |
| D-005 | The UI passes the in-memory operator session through `AuthTokenContext`; every protected API call includes the session header | The new VIEWER/TRADER gates otherwise break AI, backtest, bot-metrics, portfolio, and engine views after RBAC is enabled (reviewer blocker). |

## 5. Deviations from the plan

- **Stale post-freeze imports:** commit `1689d0f` removed `generateSampleTickCsv` but left imports in `BacktestEngine.tsx` and `tick-backtest.test.ts`. The helper was localized in the UI and the test; no `lib/quant` behavior changed.
- **Test fixture types:** several test fixtures still used pre-freeze fields; they were aligned with `lib/types.ts` without runtime changes.
- **LF normalization:** `.gitattributes` was added because `core.autocrlf=true` rewrote fixtures to CRLF on clone and broke byte comparison.
- **T07 scope extension:** reviewer-required UI session propagation touched seven terminal components; required for the auth gates to be usable.
- **Tag pre-existed:** `web-reference-v0` already pointed at `1689d0f`; reused rather than deleted.
- **B-01:** `tsconfig.tsbuildinfo` was tracked and dirtied every typecheck; it is now ignored and untracked.

## 6. Known issues and risks

| Issue | Impact | Proposed handling |
| --- | --- | --- |
| GitHub Actions has not run remotely yet | The workflow is verified locally and parses, but the first push/PR is the real CI test | Watch the first run in Phase 1; fix any runner-only issue there |
| AI rate limit trusts `x-forwarded-for` / `x-real-ip` | A spoofed header can bypass the limit if the app is exposed directly | The app is localhost-first; keep it behind a trusted proxy if exposed. Rust replaces this layer |
| Webhook GET is redacted | The current UI does not edit existing webhooks; a future editor needs a write-only path | Keep redaction; add an explicit re-entry/replace flow if webhook editing is added |
| GET /alerts remains unauthenticated | It returns redacted rules/events only; it is not a confidentiality boundary on localhost | Do not expose the web server beyond loopback; the Rust daemon uses authenticated local RPC |
| Claimed bot bar is not released on transient failure | A failed evaluation skips that bar rather than risking a double action | Documented in `claimBotBarEvaluation`; acceptable for paper trading |
| Cached partial bars | Fixed by using the series fetch time as the closure cutoff | Covered by a unit test |
| Yahoo Finance is unofficial | SPY/EURUSD data can change or rate-limit | Datasets are frozen; Rust keeps Yahoo behind `unofficial-sources` |
| Reference engine still lacks a server-side scheduler (H1) and other audit findings | Only H2/H3/S2/S4 were in Phase 0 scope | The Rust daemon addresses H1; remaining findings stay on the roadmap |
| `node:sqlite` is experimental (audit S7) | Runtime warning risk | Rust store replaces it |
| SPY dataset ends with a zero-volume flat Yahoo boundary bar (2026-12-04T21:00Z) | Indicators/backtests see one artificial flat bar | Kept because its period ended and it is not synthetic; Rust should ignore zero-volume boundary bars, or re-record with a D-NNN decision (B-03) |
| Web lint preset is shallow: only the Next base preset (no core `no-unused-vars` / `prefer-const`) | CI lint is green but narrow; enabling the TypeScript preset would flag frozen code | Revisit after the Rust port or add targeted rules (B-02) |

## 7. Needs from the human

1. Approve merging `phase-0/reference-freeze` into `main` and starting Phase 1.
2. H-01: decide whether an admin passcode was ever claimed and must be rotated, and whether to purge `.quant-os-data/` from history (requires a force-push; not done).
3. H-02/H-03 (later phases): testnet/paper API access values and LLM provider access values via keyring or environment when Phases 6 and 8 start.

## 8. Next phase

Draft Phase 1 task board (not started):

| ID | Task | Depends on | Owner |
| --- | --- | --- | --- |
| P1-T01 | Workspace scaffolding: `Cargo.toml`, workspace deps/lints, `rust-toolchain.toml`, `deny.toml`, `rustfmt.toml`, 16 empty `ap-*` crates | — | lead |
| P1-T02 | `ap-core`: port `lib/types.ts` domain types with wire-compatible serde | T01 | subagent |
| P1-T03 | `ap-core`: `Price`/`Qty`/`Money` over `rust_decimal`, ULID ids, `Clock` (`WallClock`/`SimClock`) | T01 | subagent |
| P1-T04 | `instruments.toml` with 33 instruments and session-calendar ids | T02 | subagent |
| P1-T05 | `ap-config`: paths, layered figment config, validation, `config path|validate` | T01 | subagent |
| P1-T06 | `ap-cli`: clap tree for every noun, `--json`, completions, friendly unimplemented messages | T02, T05 | subagent |
| P1-T07 | `tracing` logging, secret redaction, rolling file logs | T01 | subagent |
| P1-T08 | Rust CI matrix (Windows/macOS/Linux): fmt, clippy `-D warnings`, nextest, deny, audit | T01 | lead |
| P1-T09 | `ap-testkit`: deserialize every golden fixture into `ap-core` types | T02, T03 | test-engineer |
| P1-T10 | Phase 1 exit gate and report | all | lead |

## Appendix: archived task board

| ID | Task | Depends on | Owner | Status | Commit |
| --- | --- | --- | --- | --- | --- |
| P0-T01 | Environment check, reference tag, phase branch, commit planning docs and kit | — | lead | done | 49df44d |
| P0-T02 | Untrack runtime DB, fix `.gitignore` | T01 | lead | done | 61fdb1f |
| P0-T03 | TypeScript test runner + scripts; npm canonical; tests green | T02 | lead | done | bacec02 |
| P0-T04 | Web CI; remove `ignoreDuringBuilds`; single ESLint config | T03 | subagent | done | d781aa7 |
| P0-T05 | Record frozen candle datasets + manifest | T03 | subagent | done | 7576156 |
| P0-T06 | Golden fixture exporter + `fixtures:check` | T05 | lead | done | f438f98 |
| P0-T07 | Interim web fixes H2, H3, S2, S4 | T06 | subagent | done | f9e559b + follow-up |
| P0-T08 | Correct `docs/IMPLEMENTATION_STATUS.md` | T01 | subagent | done | 2911658 |
| P0-T09 | ADR stubs 001–012 | T01 | subagent | done | e782772 |
| P0-T10 | Rust toolchain and cargo tools installed and recorded | T01 | lead | done | — |
| P0-T11 | Exit verification, Phase 0 report, stop for approval | all | lead | done | this commit |
