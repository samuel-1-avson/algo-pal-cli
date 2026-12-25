# AGENTS.md: Algo Pal (QUANT//OS)

This file is loaded automatically by Hermes Agent and its subagents, and by most other coding agents. Read it fully before doing anything.

## 1. What this project is

Two codebases live in this repository during the transition:

| Part | Path | Status |
| --- | --- | --- |
| **Web reference** (Next.js 15 + TypeScript, built in Google AI Studio) | `app/`, `components/`, `lib/`, `quant_os/` (Python) | **Frozen executable specification.** Bug fixes only, and only when a task says so |
| **Algo Pal** (Rust TUI + daemon + CLI + MCP server) | `Cargo.toml`, `crates/ap-*` | **What we are building** |

Algo Pal is a terminal-first quantitative research and paper-trading platform. An MCP server with fifteen reading tools exists (`algopal mcp serve`); embedded AI agents and WASM plugins are planned and not built yet (`docs/COMMANDS.md` lists what works). It is paper and testnet only, and this build sends no order to a testnet either. Live trading is a compile-time feature that stays off.

## 2. Source of truth (read in this order)

1. `docs/rust-tui/PLAN_V2_STATUS.md`: **live Path to 9 v2 execution board, active micro-slice, state of the paper runs, and step-by-step build memory log. Read FIRST on every builder turn and update after every slice.**
2. `docs/rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md`: **active v2 implementation plan (45 core + 2 optional packages, Gates G1–G7, Appendix H working rules). Load the `algopal-path-to-9-builder` Hermes skill before editing code.**
3. `docs/rust-tui/PROGRESS.md`: current phase, historical task board, decisions and backlog (next free IDs live in `PLAN_V2_STATUS.md` §1), blockers. Keep updated alongside `PLAN_V2_STATUS.md`.
4. `docs/rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md`: phases, deliverables, exit criteria, port map, parity contract, Definition of Done.
5. `docs/rust-tui/TARGET_ARCHITECTURE.md`: the design to implement.
6. `docs/rust-tui/FEATURES_AND_TECH_STACK.md`: features by priority, chosen crates.
7. `docs/audit/AUDIT_REPORT.md` and `docs/audit/ARCHITECTURE_CURRENT.md`: what the web reference does, including its known bugs (do not port the bugs).
8. `agent-kit/skills/*/SKILL.md`: working procedures. These are also installed into `~/.hermes/skills/algopal/`.

If documents disagree: `PLAN_V2_STATUS.md` / `PROGRESS.md` decisions > `PATH_TO_9_IMPLEMENTATION_PLAN_V2.md` > `ROADMAP` > `TARGET_ARCHITECTURE` > `FEATURES`. Record any deviation from the plan as a decision in `PROGRESS.md` (`D-NNN`) with a reason.

**Active Owner Guardrails (always in force):**
- No long paper run is active (2026-12-23). Runs 4 and 5 are over and are evidence: never start, stop, restart, restore over, or write to `C:\Users\samue\.algopal\soak-e07c` or `soak-run5-20261215`, their programs, logs, or scheduled tasks. A new run (`B-79`) needs the owner's yes. `PLAN_V2_STATUS.md` §1 has the current state. Test on isolated practice ledgers only (`scripts/dev/plan-gate.sh` isolates `ALGOPAL_*` automatically).
- One small change at a time: failing test first (seen failing for the right reason) -> smallest fix -> targeted tests -> full gate once (`bash scripts/dev/plan-gate.sh full`) -> try real `algopal.exe` -> update `PLAN_V2_STATUS.md` + `PATH_TO_9_IMPLEMENTATION_PLAN_V2.md` §0 + `PROGRESS.md` -> review diff -> **ask owner before every commit, push, merge, or delete**.
- Use `bash scripts/dev/plan-gate.sh cleanup --auto` (or `--dry-run`) to keep Rust build caches clean without deleting warm `libduckdb-sys` artifacts.

## 3. Golden rules (never break these)

1. **No live trading.** Never write code that places real-money orders outside the `live` Cargo feature, and never enable that feature. Never ask for, store, or use real exchange credentials.
2. **No secrets in the repo, logs, or chat.** Secrets come from the OS keyring or environment variables at runtime. `.env*` files (except `.env.example`) are never committed.
3. **Money is exact.** `rust_decimal`-based `Price`/`Qty`/`Money` in Rust. Never `f64` for money or quantities.
4. **No lookahead.** Strategies see closed bars only. Fills happen at the next bar's open in backtests.
5. **Parity first.** Ported quant code must match `fixtures/golden/` (see the `algopal-parity-testing` skill). Intentional differences are listed in ROADMAP §6.3.
6. **One writer.** In the Rust engine, only the OMS/ledger actor mutates trading state, and every mutation is an event carrying an `Actor`.
7. **Destructive git operations need the human.** No force-push, history rewrite, tag deletion, branch deletion, or `git reset --hard` on shared branches without explicit approval in chat.
8. **Stay in scope.** Do the current task. New ideas go to the Backlog section of PROGRESS.md.
9. **Verify, then claim.** Never mark a task done without running its acceptance commands and seeing them pass. Report failures honestly.

## 4. Repository map

```text
AGENTS.md                      this file
agent-kit/                     orchestration kit: skills, prompts, templates (for Hermes)
docs/audit/                    audit of the web reference (historical record, do not rewrite)
docs/rust-tui/                 architecture, features, roadmap, PROGRESS.md, reports/
docs/adr/                      architecture decision records (created in Phase 0)
app/ components/ lib/          web reference (TypeScript)
quant_os/ tests/               Python sidecar (reference only)
scripts/                       fixture recording and export scripts (Phase 0)
fixtures/datasets/             frozen candle datasets (never re-record without a decision)
fixtures/golden/               golden outputs from the web reference (parity contract)
Cargo.toml                     Rust workspace manifest (17 crates)
crates/ap-*                    Rust crates: core, config, data, store, indicators, strategy,
                               backtest, risk, oms, engine, ai, mcp, plugin, api, tui, cli, testkit
rust-toolchain.toml            pinned stable toolchain (clippy + rustfmt)
deny.toml, rustfmt.toml        dependency policy and formatting
.github/workflows/             CI
```

## 5. Commands

**Web reference (TypeScript)**

| Purpose | Command |
| --- | --- |
| Install | `npm ci` |
| Typecheck | `npm run typecheck` |
| Lint | `npm run lint` |
| Unit tests | `npm test` |
| Export golden fixtures | `npm run fixtures:export` |
| Verify fixtures are reproducible | `npm run fixtures:check` |

The web reference commands remain available for fixture regeneration and parity investigations; npm is canonical and `package-lock.json` is committed.

**Rust (Phase 1+)**

| Purpose | Command |
| --- | --- |
| Build | `cargo build --workspace` |
| Test | `cargo nextest run --workspace` |
| Parity tests | `cargo nextest run -p ap-testkit --features parity` |
| CLI help | `cargo run -p ap-cli -- --help` |
| Public documents against the program | `cargo nextest run -p ap-cli public_docs` |
| Config | `cargo run -p ap-cli -- config path` · `cargo run -p ap-cli -- config validate` |
| Lint | `cargo clippy --workspace --all-targets -- -D warnings` |
| Format check | `cargo fmt --all --check` |
| Does it compile and lint for Linux and macOS (runs nothing there) | `bash scripts/dev/plan-gate.sh cross` |
| Dependency policy | `cargo deny check` |
| Security advisories | `cargo audit` |
| TUI snapshots | `cargo insta review` |

## 6. Workflow (lead agent)

Follow the `algopal-orchestrator` skill. In short:

1. Read `PLAN_V2_STATUS.md` §1.
2. Pick the next ready task.
3. Do it yourself, or delegate it with a complete brief (`agent-kit/templates/DELEGATION_BRIEF.md`).
4. Run its acceptance commands yourself.
5. Commit.
6. Update `PROGRESS.md`.
7. At a phase end, run the exit criteria, write `docs/rust-tui/reports/PHASE-N.md`, and stop for approval if autonomy is `gated`.

**Branches and commits**

- Branches: one per phase, `phase-N/<slug>` (for example `phase-0/reference-freeze`), created from `main`.
- Commit messages: Conventional Commits with the task id, for example `feat(ap-core): add Money newtype [P1-T04]`. One logical change per commit.
- Do not push and do not merge into `main` unless the human has said so in chat.

## 7. If you are a subagent

- You received a brief with a **task id, files you own, files you must not touch, and acceptance commands**. Stay inside it.
- Read the skill files your brief lists before writing code.
- **Do not** run `git commit`, `git push`, `git checkout`, `git reset`, `git stash`, or any branch operation. The lead agent commits.
- Format only your own crate or files (`cargo fmt -p <crate>`, `npx prettier --write <files>`), never the whole repo.
- Do not add dependencies outside your brief. If you need one, stop and report it.
- If something is ambiguous or blocked, stop and report. Do not guess at architecture.
- End with the report format in your brief: summary, files changed, commands run with results, open issues.

## 8. Environment notes

- Recommended runtime: **WSL2 (Ubuntu)** on Windows. Native Windows is verified for the Rust workspace; `cargo` needs the MSVC environment exported directly because `vcvars64.bat` trips the CipherVault guard. See `docs/rust-tui/PROGRESS.md` §Local Rust build environment.
- The repo may sit inside OneDrive. Keep build output out of it: `export CARGO_TARGET_DIR="C:/Users/samue/.cargo-target/algopal"`. Never commit `target/` or `node_modules/`.
- `cargo deny` and `cargo audit` need Git for Windows on PATH on this host: `PATH="/c/Program Files/Git/cmd:$PATH" cargo deny check`.
- Toolchains: Node 22 LTS (22.13 or newer, required by `node:sqlite`) or Node 24, Rust stable via rustup, Python 3.11+ (reference only), git.
- The CI matrix covers Linux, macOS, and Windows for Rust. Write path and IPC code that works on all three.
