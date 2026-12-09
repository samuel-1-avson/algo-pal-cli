---
name: algopal-remediation-orchestrator
description: Orchestrate audit fixes W0-W6 across parallel subagents.
version: 1.0.0
platforms: [linux, macos, windows]
metadata:
  hermes:
    tags: [algopal, remediation, orchestration, verification]
    related_skills: [algopal-orchestrator, algopal-safety, algopal-code-review, algopal-rust-engineering, algopal-oms-risk-hardening, algopal-data-dsl-tui-hardening]
---

# Algo Pal Remediation Orchestrator

Operational playbook for the lead agent orchestrating the 7-wave audit remediation (`W0`–`W6`, `REM-T01`–`REM-T22`) documented in `docs/rust-tui/REMEDIATION_ROADMAP.md` and `docs/rust-tui/REMEDIATION_IMPLEMENTATION_PLAN.md`.

## When to Use

- Driving any wave (`W0`–`W6`) of the `AUDIT_REPORT.md` remediation plan.
- Delegating `REM-T03` through `REM-T21` to parallel subagents and verifying their diffs.
- Running wave exit gates, live isolated CLI/daemon smoke tests, or final sign-off (`REM-T22`).
- **Don't use for:** Implementing leaf crate edits yourself when a wave delegates them — load the domain skill (`algopal-oms-risk-hardening` or `algopal-data-dsl-tui-hardening`) instead.

## Prerequisites

- Read `AGENTS.md`, `AUDIT_REPORT.md`, `docs/rust-tui/REMEDIATION_ROADMAP.md`, `docs/rust-tui/REMEDIATION_IMPLEMENTATION_PLAN.md`, and `docs/rust-tui/PROGRESS.md` (§Local Rust build environment).
- Confirm `git status` and note any pre-existing dirty user files so you NEVER overwrite, revert, or sweep them into commits (`git add` explicit paths only).
- On Windows hosts, export `CARGO_TARGET_DIR` outside OneDrive and export MSVC + Windows SDK paths directly (never call `vcvars64.bat`). Prepend Git for Windows `cmd` dir to `PATH` before `cargo deny` / `cargo audit`.
- Never kill a running `soak.exe` watchdog process or modify its state directory.

## Procedure

1. **Execute W0 yourself before spawning any subagent.**
   - Run `REM-T01` (`cargo update -p serde -p serde_core -p serde_derive -p serde_json`) and `REM-T02` (dev/test debuginfo profile caps in root `Cargo.toml`).
   - Completion criterion: `cargo deny check`, `cargo audit`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo nextest run --workspace --no-fail-fast` ALL exit `0`.

2. **Dispatch each wave strictly in dependency order (`W1` -> `W2` -> `W3` -> `W4` -> `W5` -> `W6`).**
   - Fill `agent-kit/templates/DELEGATION_BRIEF.md` verbatim from `REMEDIATION_IMPLEMENTATION_PLAN.md` for each task.
   - Check disjoint file ownership before spawning parallel subagents; never run more than 3 subagents concurrently.
   - Always include the required domain skill path in `CONTEXT TO READ FIRST`:
     - W1, W2, `REM-T14`, `REM-T19` -> `agent-kit/skills/algopal-oms-risk-hardening/SKILL.md`
     - W3, W4 (`REM-T12`/`REM-T13`), W5 (`REM-T15`/`REM-T17`), `REM-T20` -> `agent-kit/skills/algopal-data-dsl-tui-hardening/SKILL.md`
   - Completion criterion: Every dispatched subagent returns the required `SUMMARY / FILES CHANGED / COMMANDS RUN / DEVIATIONS / OPEN ISSUES` report.

3. **Verify every subagent result yourself before committing.**
   - Inspect `git diff --stat` to confirm the subagent touched ONLY files in its `YOU OWN` list and left `Cargo.toml`, `Cargo.lock`, `PROGRESS.md`, and unrelated user files untouched.
   - Re-run the task's acceptance commands yourself via `terminal` and read the actual exit code and output tail. Never trust a subagent's self-report.
   - Completion criterion: Zero out-of-scope edits and every acceptance command exits `0`.

4. **Enforce mandatory `reviewer` gates on high-risk waves.**
   - After **W1** (IPC auth, kill switch, daemon stop, stub exits), **W2** (OMS, Risk, Store financial invariants), and **W6** (final full diff), spawn a read-only `reviewer` subagent with `agent-kit/skills/algopal-code-review/SKILL.md` and `agent-kit/skills/algopal-safety/SKILL.md`.
   - Resolve every P0/P1 reviewer finding before advancing to the next wave.
   - Completion criterion: Reviewer returns zero unresolved P0/P1 findings.

5. **Run live isolated `algopal.exe` smoke verification after W1 and W6.**
   - Use a fresh scratch directory for config/data/cache/logs/store (never the user's live config dir).
   - Verify live: `daemon run` -> `kill halt --book ...` (exit 0) -> `order preview` rejected -> `kill resume` (exit 0) -> offline order rehydrates and fills -> `daemon stop` (exit 0, daemon exits) -> `audit verify` intact -> stub command (`bots stop`) exits non-zero with `"ok": false`.
   - Completion criterion: Every assertion passes against the compiled binary and no background daemon process is left running.

6. **Commit atomically and record progress.**
   - Stage explicit file paths per task (`git add <files>`) and commit with Conventional Commits + `[REM-Tnn]`.
   - Update `docs/rust-tui/PROGRESS.md` after each wave with commit SHAs and any `D-NNN` decisions.
   - Do NOT push or merge into `main` unless the user explicitly instructs you to in chat.
   - Completion criterion: Clean commit history (`1 task = 1 commit`) and up-to-date `PROGRESS.md`.

## Pitfalls

- **Starting W1 while `LNK1140` is still broken:** Subagents in `ap-cli` and `ap-tui` will waste turns debugging linker failures. W0 MUST land first.
- **Letting subagents edit `Cargo.toml` or `Cargo.lock`:** Causes merge conflicts and silent dep bloat. If a subagent needs a new crate (e.g., Windows ACL helper in `REM-T03`), have it stop and report; Lead evaluates `deny.toml` compliance and applies root manifest changes.
- **Forgetting parity checks after quant edits:** Always run `cargo nextest run -p ap-testkit --features parity` (505 golden files) after `W2`, `W3` (`REM-T10`), `W5` (`REM-T15`, `REM-T16`), and `W6`.
- **Sweeping dirty user files with `git add -A`:** Pre-existing TUI redesign docs/skills may sit modified in the working tree. Stage only task-owned paths.

## Verification

- Every wave's exit gate table row in `docs/rust-tui/REMEDIATION_ROADMAP.md §3` passes with real command output.
- Final `REM-T22` report written to `docs/rust-tui/reports/REMEDIATION-P5.md` with verbatim verification outputs and zero remaining P0/P1 items from `AUDIT_REPORT.md`.
