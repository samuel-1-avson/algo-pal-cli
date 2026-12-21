---
name: algopal-path-to-9-builder
description: Continue an Algo Pal Path to 9 v2 implementation slice using the live execution board, test-first workflow, isolated practice checks, and documented gate evidence. Use for building or resuming v2 packages in the Algo Pal workspace.
---

# Algo Pal Path to 9 v2 Builder

## Establish the baseline

1. Read `AGENTS.md` and `docs/rust-tui/PLAN_V2_STATUS.md` before choosing a slice. Read section 0, the package row, and Appendix H in `docs/rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md`, then check the relevant decisions in `docs/rust-tui/PROGRESS.md`. Follow any additional reading required by the owner's handoff.
2. Check `git status --short --branch` and `git log -2 --oneline`. Compare them with the handoff and preserve unrelated changes. Resolve differences by checking the live board and commit history. Run any baseline checks the owner requested before editing implementation files.
3. Identify the package dependencies, acceptance command, required evidence, and current run guardrails. The live board and recorded owner decisions govern current state and permissions. Use the plan for package scope and acceptance. Pause for an owner decision if a material architecture choice is unresolved.
4. Read `agent-kit/skills/algopal-orchestrator/SKILL.md` for coordination and `agent-kit/skills/algopal-parity-testing/SKILL.md` when the slice affects parity fixtures or ported quant behavior.

## Build one slice

1. Add a regression test for the requested behavior. Run it against the baseline and capture the failure showing the missing behavior. Fix a broken baseline before beginning a new slice, subject to the owner's instructions.
2. Make the smallest scoped change that passes the test. Keep the web reference frozen unless the task explicitly authorizes a reference bug fix.
3. Run the package's targeted acceptance command, then run `bash scripts/dev/plan-gate.sh full` once for the integrated slice. Pass `--no-cleanup` when the handoff requires it. If a check fails, diagnose it and record the actual outcome before claiming completion.
4. Exercise the built `algopal` binary through the relevant entry point on an isolated practice ledger. Isolate configuration, data, history, cache, logs, and IPC runtime paths when starting a daemon. Use synthetic or bundled offline data when the acceptance path permits it. Capture the command, result, and any requested evidence artifact.

## Protect trading state and build output

- Follow the run guardrails in `AGENTS.md` and the live board. Treat archived soak directories as read-only. Keep smoke tests and their temporary daemons separate from user ledgers, active processes, and scheduled tasks.
- Keep the Cargo `live` feature off. External orders, including testnet orders, require explicit owner approval. Preserve risk checks, kill-switch behavior, audit attribution, and the OMS single-writer boundary. Use exact decimal money and quantities. Strategies observe closed bars only.
- Keep credentials and runtime tokens out of source, logs, and evidence. When checking for leaked IPC files, compare directory entries before and after the test without opening or deleting existing tokens.
- Keep Cargo build output outside the checkout. On native Windows, use the checked-in `scripts/dev/cargo-env.sh` or `scripts/dev/cargo-env.ps1` to set up MSVC. Use `bash scripts/dev/plan-gate.sh cleanup --dry-run` or authorized `--auto` cleanup to preserve warm `libduckdb-sys` artifacts.

## Record and close the slice

1. Update the package row and snapshot in `docs/rust-tui/PLAN_V2_STATUS.md`, section 0 of `docs/rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md`, and `docs/rust-tui/PROGRESS.md`. Take decision and backlog IDs from the live board and advance the counters for any IDs used.
2. Append build memory to the live board after a slice or when pausing mid-task. Include the RED test result, changed files, targeted and full gate evidence, real-binary result, limitations, commit state, and the next exact step. Distinguish prior results from checks run in this session.
3. Review the diff and stage explicit paths. Use a Conventional Commit with the task ID when authorized. Check the current handoff and the recorded owner protocol for commit and push authority. Obtain fresh authorization for merges, tags, branch operations, deletes, history rewrites, and stopping live services.
