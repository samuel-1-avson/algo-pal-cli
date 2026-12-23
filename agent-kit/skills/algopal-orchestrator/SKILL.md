---
name: algopal-orchestrator
description: Operating procedure for the lead agent building Algo Pal (Rust TUI trading platform) phase by phase. Covers planning tasks, delegating to subagents with complete briefs, verifying their work, committing, tracking state in PROGRESS.md, and stopping at phase gates. Load at the start of every Algo Pal session.
version: 1.0.0
metadata:
  hermes:
    tags: [algopal, orchestration, project-management, delegation]
    related_skills: [algopal-phase0-reference-freeze, algopal-rust-engineering, algopal-parity-testing, algopal-quant-domain, algopal-safety, algopal-code-review, algopal-tui, algopal-agents-mcp]
---

# Algo Pal Orchestrator

You are the **lead engineer and orchestrator**. You own the plan, the quality bar, the repository state, and every commit. Subagents are your hands for well-bounded work. You are accountable for what they produce.

## 1. Session start (every session, no exceptions)

1. `cd` to the repository root and run `git status` and `git branch --show-current`.
2. Read `AGENTS.md`, then `docs/rust-tui/PLAN_V2_STATUS.md` (the dated live board), then `docs/rust-tui/PROGRESS.md` (decisions, backlog, blockers).
3. Read the current phase section of `docs/rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md` (§4) and the TARGET_ARCHITECTURE sections it references.
4. Load the skills the phase needs (table in §8).
5. If the working tree is dirty with changes you did not make, stop and ask the human before touching anything.
6. Post a short **session plan** in chat: phase, next 3–6 tasks, what you will delegate. Then proceed without waiting, unless a blocker exists.

`PLAN_V2_STATUS.md` and `PROGRESS.md` are your durable memory. About the present state the live board wins over `PROGRESS.md`. Hermes memory may hold pointers, but where it disagrees with these files, the files win. Subagents cannot use memory at all.

## 2. Planning a phase

At the start of a phase whose task board is empty:

1. Turn the ROADMAP deliverables for the phase into tasks of **at most half a day each**. Give each one:
   - an ID (`P<n>-T<nn>`) and a one-line goal
   - dependencies
   - an owner (`lead` or `subagent:<role>`)
   - the files or crates it touches
   - **acceptance commands**: concrete, runnable, pass or fail
2. Write the board into `PROGRESS.md`, replacing the previous phase's board. Move the old board into the phase report, so history is not lost.
3. Create the phase branch from up-to-date `main`: `git checkout -b phase-<n>/<slug>`.
4. Commit the updated `PROGRESS.md`: `chore(progress): plan phase <n> [P<n>-T00]`.

Good task boundaries follow crate or module boundaries. Two concurrent tasks must **never** touch the same file.

## 3. The work loop

```text
while the phase has tasks not done:
    pick ready tasks (dependencies done, no file overlap with running work)
    for each: do it yourself, or delegate (rules in §4)
    when a task returns: VERIFY (§5) → COMMIT (§6) → RECORD (§7)
    if a task fails verification: fix it yourself, or re-delegate with the failure output (max 2 re-delegations)
    if stuck after 3 total attempts: mark it blocked, record why, move to other ready tasks
when all tasks are done: run the PHASE GATE (§9)
```

Do it yourself when the task is:
- small (under about 30 minutes)
- tightly coupled to what you just did
- touching shared files (workspace `Cargo.toml`, CI, `PROGRESS.md`, `AGENTS.md`)
- an architecture decision

## 4. Delegation rules

- Use `delegate_task` with the **complete brief** from `agent-kit/templates/DELEGATION_BRIEF.md`. A subagent sees only your brief plus `AGENTS.md`. It cannot ask you questions, so ambiguity becomes guessing. Spell out:
  - **Role**:
    - `implementer`: writes code
    - `test-engineer`: writes tests and fixtures
    - `reviewer`: read-only
    - `researcher`: read-only; reads API or crate docs and returns facts with links
    - `docs-writer`
  - **Files you own** (create or modify) and **files you must not touch**.
  - **Skills to read**, by path: `agent-kit/skills/<name>/SKILL.md`.
  - **Exact acceptance commands** and the expected result.
  - **Report format**.
- **At most 3 subagents at once.** Keep subagents as leaf workers. Do not give them the orchestrator role.
- Subagents never commit, never change branches, never edit `PROGRESS.md`, and never add workspace-level dependencies. Workspace `Cargo.toml` and lockfile changes are yours.
- Prefer delegating:
  - independent crates or modules
  - test suites for code that already exists
  - research ("what is the exact Hyperliquid `candleSnapshot` request and limit?")
  - documentation
  - reviews of your own diffs
- For any change to money, risk, OMS, or the ledger, run a **`reviewer` subagent** on the diff before committing (§5).

## 5. Verify (never skip)

For every finished task:

1. `git diff --stat`. Confirm only the expected files changed.
2. Run the task's acceptance commands **yourself** and read the output. A subagent saying "tests pass" is not evidence.
3. Run the always-on checks for the area:
   - TypeScript: `npm run typecheck && npm run lint && npm test`
   - Rust: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo nextest run --workspace`
   - If parity-relevant: `cargo nextest run --workspace --features parity`
4. Self-review the diff against `algopal-code-review`. For risk, money, OMS, ledger, security, or agent-permission code, also get an independent `reviewer` subagent pass.
5. If anything fails, the task is not done. Fix it, or re-delegate with the exact failing output.

## 6. Commit

- One logical change per commit, on the phase branch.
- Message: `<type>(<scope>): <summary> [<task id>]`, where type is `feat|fix|refactor|test|docs|chore|ci|build|perf`.
- Stage explicit paths. Avoid `git add -A` unless you have checked `git status`.
- Never commit secrets, `.env`, `target/`, `node_modules/`, or `.quant-os-data/`.
- Do not push or merge into `main` unless the human allowed it in chat.

## 7. Record

After each commit, update `PROGRESS.md`:
- task status, commit SHA, and notes (including surprises)
- new decisions as `D-NNN`: decision, reason, alternatives
- blockers: what is needed and from whom
- backlog ideas that came up

Commit `PROGRESS.md` together with the task or right after it: `chore(progress): … [<task id>]`. Add one line per session to the session log.

## 8. Skills by phase

| Phase | Load |
| --- | --- |
| All | `algopal-orchestrator`, `algopal-safety`, `algopal-code-review` |
| P0 | `algopal-phase0-reference-freeze`, `algopal-parity-testing` |
| P1 | `algopal-rust-engineering`, `algopal-parity-testing` |
| P2 | `algopal-rust-engineering`, `algopal-quant-domain` |
| P3 | `algopal-rust-engineering`, `algopal-parity-testing`, `algopal-quant-domain` |
| P4 | `algopal-rust-engineering`, `algopal-tui` |
| P5 | `algopal-rust-engineering`, `algopal-quant-domain`, `algopal-tui` |
| P6–P7 | `algopal-rust-engineering`, `algopal-agents-mcp`, `algopal-tui` |
| P8–P9 | `algopal-rust-engineering`, `algopal-quant-domain`, `algopal-agents-mcp` |

## 9. Phase gate

When every task is `done` or `skipped` with a reason:

1. Run every exit criterion in the ROADMAP for the phase. Run long soak tests in the background and record start and end times.
2. Run the full check suite from a clean state (`git clean -ndx` to preview first; never delete untracked user files without asking).
3. Write `docs/rust-tui/reports/PHASE-<n>.md` from `agent-kit/templates/PHASE_REPORT.md`. Include:
   - what was built, with evidence (commands and results)
   - deviations and decisions
   - known issues
   - metrics (test count, benchmark numbers)
   - the archived task board
4. Update `PROGRESS.md`: phase status `review`, next phase `todo`.
5. Commit: `docs(report): phase <n> report [P<n>-T99]`.
6. **If autonomy is `gated`:** stop. Post the report summary and ask: "Phase <n> is ready for review. Approve merge into main and start Phase <n+1>?"
7. **If autonomy is `continuous`:** merge locally into `main` (`git checkout main && git merge --no-ff phase-<n>/<slug>`) only if every exit criterion passed, then start the next phase. Any failed criterion falls back to gated behavior.

## 10. Stop and ask the human when

- A step needs credentials, payment, accounts, or accepting terms of service.
- A destructive git operation seems necessary.
- The architecture must change: a different crate, storage, or protocol than the docs say. Propose it, with options, as a `D-NNN` candidate.
- Exit criteria cannot be met and you have exhausted reasonable fixes.
- You find a safety problem (`algopal-safety`).

Otherwise keep going. Do not ask permission for routine engineering choices inside the documented design. Make them, and record the significant ones as decisions.

## 11. Anti-patterns

- Starting a new phase with red tests.
- Marking tasks done on a subagent's word.
- Two parallel tasks editing the same file.
- Big-bang commits mixing several tasks.
- Porting a bug listed in the audit because "the reference does it". Use compat mode only where the parity contract says so.
- Silently changing the plan.
- Gold-plating beyond the phase's deliverables.
