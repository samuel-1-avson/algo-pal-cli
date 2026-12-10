//! Extism WASM plugin host, manifests, and capability grants for Algo Pal.
//!
//! Architecture: `docs/rust-tui/TARGET_ARCHITECTURE.md` section 8.4, "Plugins (`ap-plugin`,
//! Extism WASM)".
//!
//! Target: Phase 7, "MCP, plugins, coding-agent integration (4 weeks)", in
//! `docs/rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md`: the Extism host, the `plugin.toml`
//! manifest, capability grants, signature verification, fuel and memory limits, the plugin
//! kinds, and the `algopal plugin` commands with example plugins.
//!
//! Status: **placeholder**. The crate was created in Phase 1 so the workspace shape is real
//! and exposes no items today. No plugin is loaded, verified or granted a capability;
//! `algopal plugin` is an unimplemented stub, and no crate in the workspace depends on this
//! one.
