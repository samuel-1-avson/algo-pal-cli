---
name: algopal-phase0-reference-freeze
description: Step-by-step runbook for Algo Pal Phase 0. Freezes the TypeScript web app as the reference spec, adds a test runner and CI, records frozen datasets, exports golden fixtures for Rust parity, applies four interim safety fixes, writes ADR stubs, and prepares the Rust toolchain. Use when PROGRESS.md shows phase P0.
version: 1.0.0
metadata:
  hermes:
    tags: [algopal, phase-0, typescript, fixtures, ci]
    related_skills: [algopal-orchestrator, algopal-parity-testing, algopal-safety, algopal-code-review]
---

# Phase 0: Prep and reference freeze

**Goal:**
- The web app becomes a reliable, tested, CI-checked **executable specification**.
- Its behavior is captured in deterministic **golden fixtures** that the Rust port will be tested against.

**Branch:** `phase-0/reference-freeze` · **Task board:** `docs/rust-tui/PROGRESS.md`

## Dependency graph

```text
T01 → T02 → T03 ─┬→ T04 (subagent)
                 ├→ T05 (subagent) → T06 (lead) → T07 (subagent)
T01 ─────────────┼→ T08 (subagent)
                 ├→ T09 (subagent)
                 └→ T10 (lead, runs while subagents work)
all → T11 (lead)
```

Suggested parallel wave after T03: **T04 + T05 + T09** as three subagents while you do **T10**. Then T06. Then **T07 + T08** in parallel. Then T11. No two tasks in a wave touch the same file.

---

## P0-T01: Environment check, reference tag, branch, baseline commit (lead)

1. Record the output of `node -v`, `npm -v`, `git --version`, `python3 --version`, `rustc --version` (may be missing), and `uname -a` (or the OS). Node must be **22.13+ or 24+** (the app uses `node:sqlite`). Install or upgrade Node through nvm if needed.
2. Confirm you are on `main` and that `git log -1 --oneline` shows the expected head. Read `git status`. Expected pre-existing changes: `.quant-os-data/*` (handled in T02) and untracked `AGENTS.md`, `agent-kit/`, `docs/README.md`, `docs/audit/`, `docs/rust-tui/`. Stop and ask if anything else is modified.
3. Tag the reference: `git tag -a web-reference-v0 -m "Frozen web reference before Phase 0"`.
4. Create the branch: `git checkout -b phase-0/reference-freeze`.
5. Commit the planning material:
   ```bash
   git add AGENTS.md agent-kit docs/README.md docs/audit docs/rust-tui
   git commit -m "docs: add audit, Rust TUI plan, and Hermes agent kit [P0-T01]"
   ```
6. Install the kit's skills for future sessions: `mkdir -p ~/.hermes/skills/algopal && cp -r agent-kit/skills/* ~/.hermes/skills/algopal/`.

**Accept:** the tag exists (`git tag -l web-reference-v0`), you are on the branch, and the planning docs are committed.

## P0-T02: Untrack the runtime DB (lead)

1. `git rm -r --cached .quant-os-data`. This keeps the local files and removes them from the index.
2. Append to `.gitignore`, if missing: `.quant-os-data/`, `__pycache__/`, `*.pyc`, `target/`, `.env*.local`, `fixtures/**/*.tmp`.
3. Commit: `chore(git): stop tracking runtime SQLite data [P0-T02]`.
4. Do **not** rewrite history to purge the DB. That is human action H-01 in PROGRESS.md.

**Accept:** `git ls-files .quant-os-data` prints nothing, and the app still runs locally (`npm run dev` starts; stop it afterwards).

## P0-T03: TypeScript test runner, scripts, package manager (lead)

1. **Package manager decision:** npm is canonical. Run `npm install`, which generates `package-lock.json`. Remove `bun.lock` in the same commit. Record **D-001** ("npm canonical; `bun.lock` removed; reversible via git").
2. `npm install -D tsx`.
3. Add these scripts to `package.json` (keep the existing ones):
   ```json
   "typecheck": "tsc --noEmit",
   "test": "tsx --test \"lib/**/*.test.ts\"",
   "fixtures:record": "tsx scripts/record-datasets.ts",
   "fixtures:export": "tsx scripts/export-golden-fixtures.ts",
   "fixtures:check": "tsx scripts/export-golden-fixtures.ts --check"
   ```
   The `fixtures:*` scripts point at files that later tasks create. That is fine.
4. Run `npm run typecheck` and `npm test`. For each failure:
   - **Harness or import problem:** fix it.
   - **Type-only error:** fix it without changing runtime behavior.
   - **Real behavior mismatch in `lib/`:** do **not** change library behavior (the reference is frozen). Mark the test `{ skip: 'reference behavior differs; see PROGRESS backlog B-NN' }` and add a backlog row.
5. Commit: `build(web): add tsx test runner, typecheck and fixture scripts; npm canonical [P0-T03]`.

**Accept:** `npm run typecheck` passes. `npm test` passes, with any skips listed in PROGRESS.

## P0-T04: Web CI and lint configuration (subagent: implementer)

**Owns:** `.github/workflows/web-ci.yml`, `next.config.ts`, `eslint.config.mjs`, `.eslintrc.json` (delete), and source files only for mechanical lint fixes.

1. Delete `.eslintrc.json`. Keep the flat config `eslint.config.mjs` (ESLint 9).
2. In `next.config.ts`, remove the `eslint.ignoreDuringBuilds` block and the leftover `picsum.photos` `remotePatterns`.
3. Run `npm run lint`. Fix mechanical issues (unused imports, `prefer-const`, and similar). If the fixes would change runtime behavior, or there are more than about 40 non-mechanical errors, set those specific rules to `"warn"` in `eslint.config.mjs` with a comment `// TODO(P0-T04): re-enable after Rust port`, and list them in the report.
4. Create `.github/workflows/web-ci.yml`:
   ```yaml
   name: web-ci
   on: { push: { branches: [main, "phase-*/**"] }, pull_request: {} }
   jobs:
     web:
       runs-on: ubuntu-latest
       steps:
         - uses: actions/checkout@v4
         - uses: actions/setup-node@v4
           with: { node-version: 22, cache: npm }
         - run: npm ci
         - run: npm run typecheck
         - run: npm run lint
         - run: npm test
         - run: npm run fixtures:check
         - run: npm run build
   ```
   `fixtures:check` only works after T06. If T06 is not merged yet when you finish, leave that step in place; the lead verifies it after T06.
5. Note in the report that `eslint-config-next` (16.x) does not match `next` (15.x). Do not upgrade either.

**Accept:** `npm run lint` and `npm run build` pass locally. The workflow YAML is valid (`npx --yes yaml-lint .github/workflows/web-ci.yml`, or parse it with node).

## P0-T05: Record frozen datasets (subagent: implementer)

**Owns:** `scripts/record-datasets.ts`, `fixtures/datasets/**`. **Read first:** `lib/market/providers.ts`, `lib/market/instruments.ts`, `lib/types.ts` (`Candle`).

Record **closed bars only**: drop any bar whose period has not ended. Check whether `Candle.time` is in seconds or milliseconds before computing period ends.

| Dataset id | Symbol (registry) | Source | Timeframe | Target bars |
| --- | --- | --- | --- | --- |
| `btc_1h` | `BTC/USD` | Hyperliquid `candleSnapshot` | 1h | 3,000 |
| `eth_15m` | `ETH/USD` | Hyperliquid `candleSnapshot` | 15m | 3,000 |
| `spy_1h` | `SPY` | Yahoo chart v8 (`range=730d`, `interval=1h`) | 1h | 2,000 |
| `eurusd_1h` | `EUR/USD` | Yahoo `EURUSD=X` (Kraken caps OHLC at 720) | 1h | 3,000 |
| `paxg_1d` | `PAXG/USD` | Kraken OHLC | 1d | max available (Kraken returns up to 720) |

Use the exact symbol strings found in `instruments.ts`; the table's symbols are indicative. Prefer the providers' fetch functions. If they cap below the target, call the venue REST endpoints directly from the script, with paging where supported. Targets are goals, not requirements: record what you get and note the actual count.

Each file is `fixtures/datasets/<id>.json`:

```json
{ "schema": 1, "id": "btc_1h", "symbol": "BTC/USD", "provider": "HYPERLIQUID", "timeframe": "1h",
  "recorded_at": "<ISO-8601>", "source": "<endpoint description>", "count": 3000,
  "candles": [ { "time": 0, "open": 0, "high": 0, "low": 0, "close": 0, "volume": 0 } ] }
```

Write `fixtures/datasets/MANIFEST.json` listing every dataset with `count`, first and last timestamps, and a SHA-256 of the file. Validate each dataset: times strictly increasing, no duplicates, `high ≥ max(open, close)`, `low ≤ min(open, close)`, no NaN. Report gaps; do not fill them.

**Accept:** `npm run fixtures:record` produces all five files plus the manifest, and the validation passes. Running it again is **not** required to produce identical data (markets move). Datasets are recorded once, committed, and then frozen.

## P0-T06: Golden fixture exporter (lead)

**Owns:** `scripts/export-golden-fixtures.ts`, `fixtures/golden/**`. **Read first:** `agent-kit/skills/algopal-parity-testing/SKILL.md`, ROADMAP §6.

1. **Determinism harness**, at the top of the script, before any library call:
   - `Date.now = () => 1767225600000` (2026-01-01T00:00:00Z)
   - `performance.now = () => 0`
   - No network access. Inputs are only `fixtures/datasets/*.json` and synthetic cases defined in the script.
   - Library code stamps `Date.now()` into IDs and `generatedAt` fields (`backtest.ts`, `research.ts`, `yaml-strategy.ts`, `algo-predictor.ts`), so the frozen clock is required. Build any synthetic quote timestamps relative to that frozen time, or the data-freshness risk check will misfire.
2. **Exports**: implement every row of ROADMAP §6.1. Read each function's real signature in `lib/` before calling it; do not assume parameter shapes.

   | Area | Calls |
   | --- | --- |
   | Indicators | each `calc*` in `lib/quant/indicators.ts` over each dataset, at default length and two alternates |
   | Indicator snapshot | `computeIndicatorSnapshot` at 50 evenly spaced indices per dataset (pass `candles.slice(0, i+1)`) |
   | Strategies | `evaluateStrategyAtBar` for all 14 `StrategyId`s at every index ≥ 35 per dataset |
   | DSL | 20 YAML specs in `fixtures/golden/dsl/inputs/`, including 6 invalid ones covering each error class: `parseAndValidateYamlStrategy`, `evaluateYamlStrategyAtBar` per bar, `backtestYamlStrategy` |
   | Backtest | `runHistoricalBacktest` for 14 strategies × 5 datasets with fixed request params (write them into the fixture) |
   | Research | `runParameterGridOptimization`, `runWalkForwardValidation`, `runBlockBootstrapMonteCarlo` on `btc_1h` and `spy_1h` |
   | Risk | `evaluatePreTradeRisk` over about 200 synthetic cases, generated so every check id in `lib/engine/risk.ts` appears in a pass, a warn (if applicable), and a block outcome |
   | CLI | `parseQuantCommand` over about 100 command strings, including unknown strategies and malformed input |
   | Render | outputs of the `lib/terminal/ascii-*.ts` renderers over fixed inputs (string snapshots) |
3. **File format:** `fixtures/golden/<area>/<name>.json` = `{ "schema": 1, "source_tag": "web-reference-v0", "source_commit": "<sha of the tag>", "function": "<name>", "input": {…} or { "dataset": "<id>" }, "output": … }`. Serialize with stable key order (recursively sorted keys) and 2-space indent. `NaN`, `Infinity`, and `undefined` become `null`. Record that rule in `fixtures/golden/README.md`.
4. **Size:** if `fixtures/golden` exceeds 25 MB, write indicator and strategy series as `.json.gz` (gzip level 9, no timestamp in the header) and record **D-002**.
5. **`--check` mode:** export into a temporary directory and byte-compare with `fixtures/golden/`. Exit non-zero and list the differing files on mismatch.
6. Write `fixtures/golden/README.md` covering: what each area contains, the comparison rules (copied from ROADMAP §6.2), and the known divergences (ROADMAP §6.3).

**Accept:** `npm run fixtures:export` runs, and running `npm run fixtures:check` twice exits 0 both times. Spot-check: 3 random strategy signals and one backtest total-return value match a manual call.

## P0-T07: Interim web fixes (subagent: implementer, then reviewer pass)

**Owns:** `lib/engine/store.ts`, `app/api/v1/**/route.ts`, `.env.example`, and new test files under `lib/engine/`. **Must not touch:** `lib/quant/**`, `lib/terminal/**`, `fixtures/**`. Fixtures must stay byte-identical: run `npm run fixtures:check` at the end.

1. **H2 day roll:** add a pure helper `shouldRollTradingDay(lastRollMs: number, nowMs: number): boolean` (UTC calendar day) with unit tests. Persist `dailyStartAt` in engine state. On snapshot and before every risk evaluation, if a roll is due, set `dailyStartEquityUsd` to current equity, set `dailyStartAt = now`, and append audit `DAY_ROLLED`.
2. **H3 closed bars for bots:** in `tick_bots` (`app/api/v1/engine/route.ts`), drop candles whose period has not ended. Evaluate indicators and strategy on closed candles only, at the last closed index. Store `lastEvaluatedBarTime` on each bot and skip evaluation if the latest closed bar was already evaluated, so the bot cannot act twice on one bar.
3. **S2 auth and throttling:**
   - Add `authorizeRequest`: `VIEWER` for GET routes (`engine` GET, `backtests` GET, `bots/metrics`, `quant/portfolio-intelligence`); `TRADER` for `ai/*`, `backtests` POST, `bots/analyze`.
   - Add a simple in-process token bucket for `/api/v1/ai/*`: 20 requests per minute per client IP, returning 429 when exceeded.
4. **S4 webhook redaction:** `GET /api/v1/alerts` returns `webhookUrl` masked as `<origin>/…redacted`. Verify the UI does not need the full URL.
5. Add `QUANT_OS_SESSION_SECRET=""` with a comment to `.env.example`.

**Accept:** `npm run typecheck && npm run lint && npm test` pass, new tests cover the day-roll helper, and `npm run fixtures:check` passes. The lead then runs a `reviewer` subagent on the diff with `algopal-code-review` and resolves its findings.

## P0-T08: Correct implementation status doc (subagent: docs-writer)

**Owns:** `docs/IMPLEMENTATION_STATUS.md`. Update each feature row to ✅/🟡/🔴 using `docs/audit/AUDIT_REPORT.md` §3 and §7, each with a one-line reason and a link to the audit. Keep the original rows recognizable. Add a header note pointing to the audit.

**Accept:** every claim in the doc that the audit marks partial or broken is updated. No other files change.

## P0-T09: ADR stubs (subagent: docs-writer)

**Owns:** `docs/adr/**`. Create `docs/adr/README.md` (an index) and `ADR-001` to `ADR-012`, following the list in TARGET_ARCHITECTURE §15 and using `agent-kit/templates/ADR.md`. Status `Accepted`; context and consequences summarized from the referenced TARGET_ARCHITECTURE sections, with links.

**Accept:** 12 ADR files plus the index, with all links resolving.

## P0-T10: Rust toolchain (lead, during the parallel wave)

1. If `rustc` is missing, install via the official rustup installer (https://rustup.rs). Use the stable toolchain.
2. Run `rustup component add clippy rustfmt`.
3. Run `cargo install --locked cargo-nextest cargo-deny cargo-insta cargo-audit`.
4. Persist `export CARGO_TARGET_DIR="$HOME/.cargo-target/algopal"` in the shell profile, if the repo lives under OneDrive or `/mnt/c`.
5. Record the tool versions in the Phase 0 report.

**Accept:** `cargo --version`, `cargo nextest --version`, `cargo deny --version`, and `cargo insta --version` all succeed.

## P0-T11: Exit gate (lead)

1. Fresh-clone check: `git clone . /tmp/algopal-p0-check && cd /tmp/algopal-p0-check && npm ci && npm run typecheck && npm run lint && npm test && npm run fixtures:check && npm run build`.
2. Confirm every ROADMAP Phase 0 exit criterion:
   - CI workflow present and passing locally
   - fixtures deterministic
   - DB untracked
   - ADRs present
   - status doc corrected
   - toolchain ready
3. Write `docs/rust-tui/reports/PHASE-0.md` from the template. Include the dataset counts, fixture inventory and size, skipped tests, lint rules downgraded, decisions D-001 and D-002, and tool versions.
4. Update `PROGRESS.md`: P0 `review`, P1 `todo`. Write the **P1 task board draft** (do not start it).
5. Commit. Stop, and ask the human to approve merging `phase-0/reference-freeze` into `main` and starting Phase 1.
