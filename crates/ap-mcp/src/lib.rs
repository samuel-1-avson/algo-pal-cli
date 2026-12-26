//! The MCP server of Algo Pal, which `algopal mcp serve` runs.
//!
//! MCP, the Model Context Protocol, is how a program with a language model, the host,
//! uses the tools of another program. The host starts `algopal mcp serve` and talks to
//! it over the standard input and output, in lines of JSON-RPC (`rmcp`).
//!
//! ```text
//! host  --stdio-->  Server  --IPC v1, key of the client-->  daemon
//! ```
//!
//! # What it may do
//!
//! Nothing by itself. A tool asks the running daemon with the key of its client
//! (D-197), and the daemon, not this crate, decides what that client may do: it reads.
//! The code that opens the ledger or sends an order is not built into this crate, and
//! `tests/boundary.rs` fails when it is. There is no tool that approves anything, and
//! none may be added (`docs/rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md` §9.1).
//!
//! Without a daemon, without access, or without an answer, a tool fails and says why.
//! It never makes something up, and it never tries the key of another program.
//!
//! # The log
//!
//! Every call of a tool is one line with the client, the tool, its tier, the names of
//! its arguments, the time it took, the size of the answer and how it ended. When a call
//! failed there is also the reason as the daemon or the system gave it. The host gets a
//! fixed sentence instead, because a reason can name files and it can send on what it
//! gets. The caller installs the subscriber, and must not let it write to the standard
//! output.
//!
//! Architecture: `docs/rust-tui/TARGET_ARCHITECTURE.md` §8.1. The fifteen reading tools
//! and the `algopal://` resources are `M-02`; still planned are limits and the common
//! envelope (`M-03`), drafts (`M-04`) and the MCP client for external servers.

mod arguments;
mod envelope;
mod failure;
mod history;
mod market;
mod page;
mod research;
mod resources;
mod server;
mod strategy_text;
mod tools;

pub use server::{ServeError, Server};

/// What the documents of the program say about one tool.
#[derive(Debug)]
pub struct CatalogEntry {
    /// How a host calls it.
    pub name: &'static str,
    /// What it gives, in a few words.
    pub title: &'static str,
    /// The names of its arguments.
    pub arguments: Vec<String>,
}

/// The tools of the server, in the order in which a host sees them.
#[must_use]
pub fn catalog() -> Vec<CatalogEntry> {
    let entry = |tool: tools::Tool| CatalogEntry {
        name: tool.name(),
        title: tool.title(),
        arguments: tool.arguments(),
    };
    tools::Tool::ALL.into_iter().map(entry).collect()
}
