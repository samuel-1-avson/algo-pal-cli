//! LLM providers, agent runtime, tools, approvals, and memory for Algo Pal.
//!
//! Architecture: `docs/rust-tui/TARGET_ARCHITECTURE.md` section 7, "AI and agentic layer
//! (`ap-ai`)" (components in 7.1, agents in 7.2, permission tiers in 7.3, run lifecycle in
//! 7.4, guardrails in 7.5, memory in 7.6).
//!
//! Target: Phase 6, "AI and agents (4 weeks)", in
//! `docs/rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md`: the provider layer behind
//! `LlmProvider`, the tool registry shared with MCP, the agent runtime, the T0-T4 permission
//! manager and approval queue, the eight agents, memory, routines, and the evals harness.
//!
//! Status: **placeholder**. The crate was created in Phase 1 so the workspace shape is real
//! and exposes no items today. No LLM provider is called, no agent turn runs, and no agent
//! approval can be requested; `algopal ask` and `algopal agent` are unimplemented stubs, and
//! no crate in the workspace depends on this one.
