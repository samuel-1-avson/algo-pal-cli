# Algo Pal agent kit (for Hermes Agent)

This folder turns the Algo Pal plan into something Hermes Agent can execute. Hermes acts as **lead engineer and orchestrator**, delegates bounded tasks to **subagents**, and builds the Rust TUI phase by phase, starting with Phase 0. You stay in control at each phase gate.

## What's in the kit

```text
AGENTS.md                         (repo root) auto-loaded project rules for Hermes and its subagents
docs/rust-tui/PLAN_V2_STATUS.md   the dated live board: state, next step, guardrails, build memory
docs/rust-tui/PROGRESS.md         decisions, backlog, blockers, history of the task boards
agent-kit/
├── README.md                     this guide
├── KICKOFF_PROMPT.md             paste this to start Phase 0
├── PHASE_PROMPTS.md              approve/continue, resume, status, review, autonomy, push prompts + per-phase notes
├── TUI_REDESIGN_PROMPT.md        paste this to start the TUI Web Parity Plus upgrade
├── skills/                       Hermes skills (copied to ~/.hermes/skills/algopal/ by P0-T01)
│   ├── algopal-orchestrator/     how the lead plans, delegates, verifies, commits, gates
│   ├── algopal-phase0-reference-freeze/  exact Phase 0 runbook
│   ├── algopal-rust-engineering/ Rust standards, lints, testing, CI
│   ├── algopal-parity-testing/   golden-fixture contract between TypeScript and Rust
│   ├── algopal-quant-domain/     trading and quant correctness rules
│   ├── algopal-safety/           non-negotiable safety and security rules
│   ├── algopal-code-review/      review checklist and report format
│   ├── algopal-tui/              ratatui architecture and testing
│   ├── algopal-tui-design-system/  QUANT//OS visual design system, tokens & anatomy
│   ├── algopal-tui-web-parity/   Web UI → Ratatui porting playbook & port map
│   └── algopal-agents-mcp/       agents, tiers, MCP, plugins, Hermes dogfooding
└── templates/
    ├── DELEGATION_BRIEF.md       the brief every subagent receives
    ├── PHASE_REPORT.md           the report written at every phase gate
    └── ADR.md                    architecture decision record template
```

## How the orchestration works

```mermaid
flowchart TB
    H(["You"]) -->|"kickoff / approve prompts"| L["Hermes lead (orchestrator)"]
    L -->|"reads"| S["AGENTS.md + PROGRESS.md + skills + roadmap"]
    L -->|"delegate_task with full brief"| W1["implementer"]
    L --> W2["test-engineer"]
    L --> W3["reviewer (read-only)"]
    L --> W4["researcher / docs-writer"]
    W1 -->|"report"| L
    W2 -->|"report"| L
    W3 -->|"findings"| L
    W4 -->|"report"| L
    L -->|"verify → commit → update"| P[("PROGRESS.md + git")]
    L -->|"phase report, then stop"| H
```

- **Subagents see only their brief plus `AGENTS.md`**, so the lead must send complete briefs (template provided). Subagents never commit; the lead verifies and commits.
- **State lives in the repo** (`PROGRESS.md`, phase reports, ADRs), not in chat or agent memory, so any new session can resume.
- **Gates:** with `AUTONOMY: gated`, Hermes stops after every phase with a report and waits for your approval.

## One-time setup

1. **Use WSL2 (Ubuntu).** Hermes supports Linux, macOS, and WSL2; native Windows is beta. Install Hermes Agent inside WSL by following its official installation docs, and configure a strong coding model.
2. **Repository location** (choose one):
   - *Recommended:* move the project out of OneDrive (for example `C:\dev\algo-pal-cli`, which is `/mnt/c/dev/algo-pal-cli` in WSL). OneDrive syncing build folders slows everything down and can lock files.
   - *Or keep it where it is* and make sure Rust build output goes outside OneDrive. Phase 0 sets `CARGO_TARGET_DIR` for you.
3. **Git in WSL**, run once inside the repo:
   ```bash
   git config user.name "Your Name"
   git config user.email "you@example.com"
   git config core.fileMode false
   ```
   If `git status` in WSL shows every file as modified, the cause is Windows line endings. Run `git config core.autocrlf true` in the repo, then check `git status` again.
4. **Update `REPO`** in `KICKOFF_PROMPT.md` if your path differs from `/mnt/c/Users/samue/OneDrive/Desktop/projects/algo-pal-cli`.

## Start building

```bash
cd /mnt/c/Users/samue/OneDrive/Desktop/projects/algo-pal-cli   # or your new path
hermes
```

Paste the prompt from [KICKOFF_PROMPT.md](KICKOFF_PROMPT.md). Hermes will:

1. Read the docs and skills.
2. Post an environment summary and a Phase 0 plan.
3. Run Phase 0:
   - tag the reference, create the branch, commit these docs
   - stop tracking the DB
   - add a test runner and CI
   - record the datasets
   - export the golden fixtures
   - apply the interim web fixes
   - write ADRs
   - install the Rust toolchain
4. Stop with `docs/rust-tui/reports/PHASE-0.md` and ask for approval.

## At each gate

1. Read the report. Optionally run the independent-review prompt (`PHASE_PROMPTS.md` §6), or bring it to Claude (§9).
2. Approve with `PHASE_PROMPTS.md` §1, or request changes with §5.
3. When you trust the flow, you can switch to `continuous` autonomy (§7). It still stops on any failure or anything that needs you.

## Things only you can do

Listed in `PROGRESS.md` under "Human action items":
- **H-01:** rotate the old admin passcode, and decide whether to purge the DB from git history.
- **H-02:** testnet/practice API keys into the OS keyring, at Phase 8.
- **H-03:** LLM API keys, at Phase 6.

The agent is instructed never to ask you to paste secrets into chat.

## Saving usage

- Let subagents do research and documentation. If your Hermes setup lets you choose models per task, use a cheaper model for the `researcher` and `docs-writer` roles and keep the strongest model for the lead and implementers.
- Use the status prompt (`PHASE_PROMPTS.md` §4) instead of long conversations.
- Sessions can end at any time. The resume prompt (§3) rebuilds context from `PROGRESS.md`.

## Updating the kit

Edit the files in `agent-kit/` (they are versioned with the code), then copy them again:

```bash
cp -r agent-kit/skills/* ~/.hermes/skills/algopal/
```

Record significant process changes as a decision in `PROGRESS.md`.

## Hermes references

- [Skills system](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills)
- [Subagent delegation](https://hermes-agent.nousresearch.com/docs/user-guide/features/delegation)
- [MCP](https://hermes-agent.nousresearch.com/docs/user-guide/features/mcp)
