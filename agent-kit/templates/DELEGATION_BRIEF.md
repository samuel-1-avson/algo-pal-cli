# Delegation brief template

Copy, fill in every field, and pass it as the `delegate_task` goal and context. A subagent sees only this brief and `AGENTS.md`, so anything you leave out, it will guess.

```text
TASK: <P<n>-T<nn>> — <one-line goal>
ROLE: implementer | test-engineer | reviewer | researcher | docs-writer
REPO: <absolute path to repo root>   BRANCH: <phase branch> (do not change it)

CONTEXT TO READ FIRST (in order):
  - AGENTS.md
  - agent-kit/skills/<skill>/SKILL.md            (list each relevant skill)
  - <doc path + section>, e.g. docs/rust-tui/TARGET_ARCHITECTURE.md §6.4
  - <reference code paths>, e.g. lib/quant/indicators.ts (port source)
  - <fixture paths>, e.g. fixtures/golden/indicators/

BACKGROUND (2–6 sentences): why this task exists, what was done before it, what comes after.

YOU OWN (may create or modify):
  - <paths / globs>
YOU MUST NOT TOUCH:
  - <paths / globs>  (always include: PROGRESS.md, root Cargo.toml, Cargo.lock, package.json, .github/**, unless owned above)

REQUIREMENTS:
  1. <specific, testable requirement>
  2. ...
CONSTRAINTS:
  - Follow the golden rules in AGENTS.md §3.
  - No new dependencies beyond: <list, or "none">.
  - No git commit, push, checkout, reset, or stash.
  - Format only your files (cargo fmt -p <crate> / prettier on your files).

ACCEPTANCE (all must pass; paste the command output tails in your report):
  - <command 1>  → expected: <result>
  - <command 2>  → expected: <result>

REPORT FORMAT (your final answer):
  SUMMARY: what you did, in 3–6 bullets
  FILES CHANGED: list with one-line purpose each
  COMMANDS RUN: each acceptance command with PASS/FAIL and the last ~15 lines of output
  DEVIATIONS: anything you did differently from this brief, and why
  OPEN ISSUES: unresolved problems, risks, follow-ups (or "none")
```

## Role notes

- **implementer:** writes production code and its unit tests.
- **test-engineer:** writes tests, property tests, parity tests, and fixtures. Changes production code only to add test hooks the brief allows.
- **reviewer:** read-only. Reviews `git diff <base>..` with `algopal-code-review` and returns findings by severity. Never edits files.
- **researcher:** read-only. Answers specific questions from official docs or source. Every fact comes with a link. No code changes.
- **docs-writer:** writes docs, ADRs, and mdBook pages only.
