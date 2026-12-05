# Algo Pal / QUANT//OS documentation

## Audit of the current web app (TypeScript reference)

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
| [rust-tui/PROGRESS.md](rust-tui/PROGRESS.md) | Live task board, decisions, blockers, human action items |
| [../agent-kit/README.md](../agent-kit/README.md) | Setup guide for the agent kit: skills, templates, how the orchestration works |
| [../agent-kit/KICKOFF_PROMPT.md](../agent-kit/KICKOFF_PROMPT.md) | The prompt that starts Phase 0 |
| [../agent-kit/PHASE_PROMPTS.md](../agent-kit/PHASE_PROMPTS.md) | Approve, resume, status, review, and autonomy prompts, plus per-phase notes |

## Earlier documents

- [ARCHITECTURE_AND_SECURITY.md](ARCHITECTURE_AND_SECURITY.md) and [IMPLEMENTATION_STATUS.md](IMPLEMENTATION_STATUS.md) describe the web app as originally designed. Several "IMPLEMENTED" claims there are partial or inaccurate; see [AUDIT_REPORT §7](audit/AUDIT_REPORT.md#7-documentation-vs-reality).

## Suggested reading order

1. Audit report §1 (executive summary) and §9 (immediate actions)
2. Target architecture §1–§5
3. Roadmap §2 (timeline) and §4 (Phase 0 and Phase 1)
