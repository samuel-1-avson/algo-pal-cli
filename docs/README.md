# Algo Pal / QUANT//OS documentation

## Using the program

| Document | What it covers |
| --- | --- |
| [../README.md](../README.md) | What works today, installation, first steps, limits |
| [COMMANDS.md](COMMANDS.md) | Every command, as supported, experimental or planned. Generated from the program |
| [PRIVACY.md](PRIVACY.md) | Servers and switches, files on your computer, what a backup leaves out |
| [rust-tui/OPERATIONS.md](rust-tui/OPERATIONS.md) | Monitoring, alert thresholds, runbooks R1 to R8 |
| [DATA_LICENSING.md](DATA_LICENSING.md) | Where the test data comes from, and the terms of live prices |
| [../SECURITY.md](../SECURITY.md) | How to report a vulnerability, and what is in scope |
| [rust-tui/RELEASING.md](rust-tui/RELEASING.md) | How a release is made, and what is missing before a public delivery |

## Where the work stands

[rust-tui/PLAN_V2_STATUS.md](rust-tui/PLAN_V2_STATUS.md) is the dated live board. When another document here says something else about progress, runs or test results, the board is right. The files in `rust-tui/reports/` and `audit/` are dated records and stay as they were written.

## Audit of the old web app (TypeScript reference)

| Document | What it covers |
| --- | --- |
| [audit/AUDIT_REPORT.md](audit/AUDIT_REPORT.md) | Executive summary, rating and scorecard, feature inventory (claimed vs. actual), strengths, findings with file and line references, immediate actions, and verification commands |
| [audit/ARCHITECTURE_CURRENT.md](audit/ARCHITECTURE_CURRENT.md) | System context, stack, repository structure, module layers, domain model, runtime workflows (polling, orders, bots, research, AI, auth), SQLite schema, engine API, UI composition, Python sidecar |

## Rust TUI rebuild

| Document | What it covers |
| --- | --- |
| [rust-tui/TARGET_ARCHITECTURE.md](rust-tui/TARGET_ARCHITECTURE.md) | Daemon + clients design, Cargo workspace, event-sourced ledger, market data, strategies and DSL v2, risk, OMS, research, agentic AI with permission tiers, MCP server and client, Hermes / Claude Code / Codex integration, WASM plugins, TUI design, security, SLOs, ADR list |
| [rust-tui/FEATURES_AND_TECH_STACK.md](rust-tui/FEATURES_AND_TECH_STACK.md) | Feature parity matrix, prioritized new features, data sources, crate-by-crate technology stack, anti-recommendations, sources |
| [rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md](rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md) | Phased roadmap (Gantt), milestones, per-phase deliverables and exit criteria, TypeScript → Rust port map, golden-fixture parity contract, first sprints, Definition of Done, testing strategy, risk register, AGENTS.md template |

## Building it (Hermes Agent orchestration)

| Document | What it covers |
| --- | --- |
| [../AGENTS.md](../AGENTS.md) | Project rules auto-loaded by Hermes and its subagents |
| [rust-tui/PLAN_V2_STATUS.md](rust-tui/PLAN_V2_STATUS.md) | The dated live board: state, next step, guardrails, build memory |
| [rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md](rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md) | The active plan: 45 core and 2 optional packages |
| [rust-tui/PROGRESS.md](rust-tui/PROGRESS.md) | Decisions, backlog, blockers, human action items, history of the task boards |
| [../agent-kit/README.md](../agent-kit/README.md) | Setup guide for the agent kit: skills, templates, how the orchestration works |
| [../agent-kit/KICKOFF_PROMPT.md](../agent-kit/KICKOFF_PROMPT.md) | The prompt that starts Phase 0 |
| [../agent-kit/PHASE_PROMPTS.md](../agent-kit/PHASE_PROMPTS.md) | Approve, resume, status, review, and autonomy prompts, plus per-phase notes |

## Earlier documents

- [ARCHITECTURE_AND_SECURITY.md](ARCHITECTURE_AND_SECURITY.md) and [IMPLEMENTATION_STATUS.md](IMPLEMENTATION_STATUS.md) describe the web app as originally designed. Several "IMPLEMENTED" claims there are partial or inaccurate; see [AUDIT_REPORT §7](audit/AUDIT_REPORT.md#7-documentation-vs-reality).

## Suggested reading order

To use the program: the README, then `COMMANDS.md`, then `OPERATIONS.md`.

To work on it:

1. The live board §1 (current state) and `AGENTS.md`
2. Target architecture §1–§5
3. The active plan §6 (work breakdown)
