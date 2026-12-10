//! MCP server and client for Algo Pal.
//!
//! Architecture: `docs/rust-tui/TARGET_ARCHITECTURE.md` section 8.1, "MCP server (`ap-mcp`,
//! built on `rmcp`)"; the client is section 8.2 and the coding-agent configuration is
//! section 8.3.
//!
//! Target: Phase 7, "MCP, plugins, coding-agent integration (4 weeks)", in
//! `docs/rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md`: the `rmcp` server over stdio and
//! Streamable HTTP, tools, resources, prompts and elicitation, client identity and grants,
//! and the MCP client for configured external servers.
//!
//! Status: **placeholder**. The crate was created in Phase 1 so the workspace shape is real
//! and exposes no items today. No MCP tool is served and no external MCP server is consumed;
//! `algopal mcp serve` is an unimplemented stub, and the daemon does not link this crate's
//! behaviour.
