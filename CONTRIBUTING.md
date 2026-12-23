# Contributing to Algo Pal

Algo Pal (QUANT//OS) is a terminal-first quantitative research and paper-trading platform written in Rust. It is for paper trading only; nothing in this repository sends an order to an exchange.

Read `AGENTS.md` and `docs/rust-tui/PLAN_V2_STATUS.md` before changing anything. Their rules are binding for contributors, including the owner's active guardrails.

## Prerequisites

- **Rust stable via rustup.** `rust-toolchain.toml` pins the toolchain; the workspace uses edition 2024 and `rust-version = "1.98"`.
- **git**, and a terminal of at least 80x24 for TUI work.
- **Node and Python only for the frozen web reference.** Node 22 LTS (22.13 or newer, which provides `node:sqlite`) or Node 24 is needed to run the TypeScript reference and fixture scripts, and Python 3.11 or newer for the reference sidecar and `scripts/gen_symbols.py`. Neither is needed to build or test the Rust workspace.
- **Windows.** WSL2 (Ubuntu) is the recommended runtime; native Windows is verified for the Rust workspace. In Git Bash run `source scripts/dev/cargo-env.sh`; in PowerShell run `. .\scripts\dev\cargo-env.ps1`. Both helpers contain development-host Visual Studio and Windows SDK paths, so adjust them for your machine. Keep `CARGO_TARGET_DIR` outside OneDrive (for example `C:/Users/<you>/.cargo-target/algopal`); never commit `target/` or `node_modules/`.
- **cargo-deny and cargo-audit on Windows** need Git for Windows on `PATH`: `PATH="/c/Program Files/Git/cmd:$PATH" cargo deny check`.

## Build and test

From the repository root:

```bash
cargo build --workspace
cargo nextest run --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check
cargo audit
```

Additional checks:

```bash
cargo nextest run -p ap-testkit --features parity   # parity contract against fixtures/golden/
cargo run -p ap-cli -- --help                       # binary smoke check
bash scripts/dev/plan-gate.sh full                  # full gate with isolated ALGOPAL_* dirs
```

On PowerShell, `scripts/dev/preflight.ps1` is the equivalent full gate. Format only the crate or files you changed (`cargo fmt -p <crate>`, or `npx prettier --write <files>` for the frozen TypeScript reference), never the whole repository. Do not add dependencies outside the task's brief; `deny.toml` governs allowed licenses and sources.

## Golden rules (never break)

1. **No live trading.** Never write code that places real-money orders outside the `live` Cargo feature, and never enable that feature. Never ask for, store, or use real exchange credentials. Paper and testnet only.
2. **No secrets.** Secrets come from the OS keyring or environment variables at runtime. `.env*` files other than `.env.example` are never committed. Do not commit secrets, real user paths, or credentials in docs, tests, fixtures, or logs.
3. **Money is exact.** Use `rust_decimal`-based `Price`, `Qty`, and `Money`. Never use `f64` for money or quantities.
4. **No lookahead.** Strategies see closed bars only; backtest fills happen at the next bar's open.
5. **Parity first.** Ported quant code must match `fixtures/golden/`. Intentional differences are listed in `ROADMAP_AND_IMPLEMENTATION_PLAN.md` section 6.3.
6. **One writer.** Only the OMS/ledger actor mutates trading state, and every mutation is an event carrying an `Actor`.
7. **Stay in scope.** Do the current task. New ideas go to the Backlog section of `docs/rust-tui/PROGRESS.md`.
8. **Verify, then claim.** Run the acceptance commands and see them pass before marking anything done. Report failures honestly.

## One change at a time (TDD)

1. Write a failing test first and confirm it fails for the right reason.
2. Make the smallest fix.
3. Run targeted tests.
4. Run the full gate once: `bash scripts/dev/plan-gate.sh full`.
5. Try the real `algopal.exe` for the changed path.
6. Update the tracking docs listed below.
7. Review the diff.
8. Ask the owner before any commit, push, merge, branch operation, delete, or history rewrite, unless the owner has approved that action for your task. Since 2026-12-22 every commit needs a new yes; an earlier one does not cover it. Subagents never run git write commands; the lead commits.

## Commits and branches

- One logical change per commit. Use Conventional Commits with the task id in brackets, for example: `feat(ap-core): add Money newtype [P1-T04]` or `fix(ap-cli): ... [T-00a]`.
- Branches are one per phase, named `phase-N/<slug>` and created from `main`. Do not push or merge into `main` unless the owner has said so in chat.
- Do not add generated build output, `target/`, `node_modules/`, `.env*`, or live-run artifacts.

## Documentation to update

- `docs/rust-tui/PLAN_V2_STATUS.md`: read first on every builder turn; update after every slice (active micro-slice, guardrails, build memory, next free IDs).
- `docs/rust-tui/PROGRESS.md`: phase status, decisions (`D-NNN`), backlog (`B-NN`), blockers. Record any deviation from the plan as a new `D-NNN` decision with a reason.
- `docs/rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md` section 0: keep the progress summary current when a slice lands.
- `docs/COMMANDS.md`: generated, so do not edit it. After a new or changed command, review it in `crates/ap-cli/src/public_docs.rs` and write the file again: `UPDATE_PUBLIC_DOCS=1 cargo nextest run -p ap-cli the_command_matrix_is_up_to_date`. In PowerShell set `$env:UPDATE_PUBLIC_DOCS = '1'` first and remove it afterwards.
- Every public document: `cargo nextest run -p ap-cli public_docs` fails when one names a command, an option, a variable or a server that the program does not have.
- `docs/PRIVACY.md` and `README.md`: update when a change affects locally stored files or network behaviour; any future network feature must be documented in both.
- `docs/DATA_LICENSING.md`: update when a change touches market-data sources, connectors, or fixtures.

## Do not touch live runs

Never start, stop, restart, or write to a long paper run or its ledger, active or archived; the guardrails and the state of the runs are in `AGENTS.md` and `PLAN_V2_STATUS.md`. None is active on 2026-12-23. Test on isolated practice ledgers only: `scripts/dev/plan-gate.sh` isolates `ALGOPAL_*` automatically, and `--store <path>` isolates manual checks.

## License

Algo Pal is dual-licensed under `MIT OR Apache-2.0`; see `LICENSE`, `LICENSE-MIT`, and `LICENSE-APACHE`. Unless you explicitly state otherwise, contributions you submit for inclusion in the project are accepted under the same dual license, as stated in the Apache-2.0 terms.
