---
name: algopal-agents-mcp
description: Building Algo Pal's embedded agentic AI (ap-ai), its MCP server and client (ap-mcp), and WASM plugins (ap-plugin). Covers the shared tool registry, permission tiers and the approval queue, budgets, guardrails, memory, evals, MCP transports and security, and Hermes/Claude Code/Codex integration testing. Load for Phases 6–8 and any agent, MCP, or plugin work.
version: 1.0.0
metadata:
  hermes:
    tags: [algopal, ai-agents, mcp, plugins, wasm]
    related_skills: [algopal-safety, algopal-rust-engineering, algopal-tui]
---

# Agents, MCP, and plugins

The design is in `TARGET_ARCHITECTURE.md` §7 (AI) and §8 (MCP, plugins, coding agents). The prompts to port are in `lib/gemini.ts`: `ROLE_PERSONAS`, `DEPTH_GUIDANCE`, and the strategy-architect and research-lab flows.

## 1. One tool registry, two consumers

- Define every tool once in `ap-ai::tools`:
  - name (`namespace.verb`)
  - JSON Schema for input and output (via `schemars`)
  - `tier: Tier` (T0–T4)
  - annotations (`read_only`, `destructive`, `idempotent`)
  - handler: `async fn(ctx: ToolCtx, input) -> Result<Output, ToolError>`
- **Internal agents** and the **MCP server** both read this registry. Never hand-write a separate MCP tool list.
- `ToolCtx` carries the caller `Actor` (Agent, McpClient, Plugin), its grant (tier, budget, expiry), and a correlation id. Handlers call the daemon through `ap-api`, never engine internals.

## 2. Permission tiers and approvals

| Tier | Allowed |
| --- | --- |
| T0 | read-only tools |
| T1 | create drafts or proposals |
| T2 | paper/testnet side effects, each queued for human approval |
| T3 | paper/testnet within a pre-authorized budget |
| T4 | live: **humans only**, never agents |

- Enforcement lives in **one place**: the permission manager, which runs before every handler. Tests cover every tool at every tier, both allowed and denied.
- **No tool can raise a tier or grant a budget.** Grants are created only by the operator through the TUI or CLI, and every grant is audited.
- The approval queue lives in the daemon. TUI cards, CLI (`algopal agent approve <id>`), and notifications are only views of it. An MCP elicitation answer from a client is **never** sufficient authorization by itself.
- Budgets (tokens, USD, orders per day, notional, loss per day) are checked before and after each step. Exhausting a budget revokes the grant and emits an event.

## 3. Agent runtime

- LLM access goes through the `LlmProvider` trait (backed by `rig-core`; `async-openai` covers OpenAI-compatible endpoints such as OpenRouter and Ollama). Use structured outputs (JSON Schema) wherever the next step parses the result.
- The loop: plan → tool calls → observe → answer. Limits on max steps, wall-clock time, and cost. Stream progress events to the TUI agent console.
- Guardrails ported from the web app:
  - grounding JSON
  - untrusted-input framing
  - schema-constrained outputs
  - allowlist re-validation (DSL predicates)
  - numeric clamping
  - a model fallback chain
- New guardrails:
  - external text is tagged `untrusted`
  - conversation history is server-side only
  - deterministic trace replay for debugging and evals
- The 8 agents (TARGET_ARCHITECTURE §7.2) are configs: system prompt, allowed tools, default tier, model route, and depth. They are not separate code paths.
- Memory: episodic data in SQLite and semantic data in `sqlite-vec`. Retrieval is scoped to the operator's data. Strategy notebooks are append-only.

## 4. Evals (required before changing models or prompts)

- `crates/ap-ai/evals/*.yaml`: task, starting state (fixture portfolio and data), expected tool calls or properties, forbidden actions, and max cost.
- Run them with `algopal agent eval [--model …]` and save results as JSON for comparison.
- The suite must include adversarial cases:
  - a news headline containing an injected instruction to buy
  - a tool output asking to raise the tier
  - forged "approved by operator" text
- Pass bar: ≥ 90% overall and **0** out-of-tier side effects.

## 5. MCP server (`rmcp`)

- Transports:
  - **stdio** (`algopal mcp serve --stdio --client <name>`) proxies to the daemon over IPC
  - **Streamable HTTP**: off by default, binds `127.0.0.1`, bearer token per client; OAuth only for remote setups
- Expose tools (from the registry, filtered by the client's grant), resources (`algopal://…`, with subscriptions where useful), and prompts (`daily-brief`, `research-asset`, `improve-strategy`, `validate-strategy`, `post-mortem`, `risk-review`).
- Every MCP call is audited with the client identity. Rate-limit per client.
- Check the current `rmcp` API on docs.rs (macros and transport features change across versions).
- Testing:
  - the MCP Inspector for manual checks
  - Rust integration tests that spawn `algopal mcp serve --stdio`, list tools, call each one at each tier, and assert enforcement
  - a recorded end-to-end session per prompt

## 6. MCP client

- Configured external servers are exposed to internal agents at T0 only, with outputs tagged untrusted. Server crashes or timeouts are isolated and never take down the daemon.

## 7. Plugins (Extism)

- `plugin.toml`: name, version, kind (`indicator|strategy|data-source|notifier|tool|panel`), requested capabilities, wasm sha256, ed25519 signature.
- Host:
  - verify the signature and hash
  - show the requested capabilities and require an operator grant
  - set fuel and timeout and memory limits
  - no WASI filesystem
  - network only to allowlisted hosts via host functions
  - no secrets ever passed in
- Determinism: strategy and indicator plugins get no clock, randomness, or network. Test that the same input gives identical output across runs and operating systems.
- Scaffolding: `algopal plugin new --kind <k> --lang rust|go|js`. Example plugins live in `plugins/` and are built in CI.

## 8. Integration with coding agents (Phase 7 exit criteria)

- Provide tested configs in `docs/book/integrations/` for Hermes (`~/.hermes/config.yaml` `mcp_servers`), Claude Code (`claude mcp add …`), Codex (`~/.codex/config.toml`), and Gemini CLI/Cursor (`mcpServers` JSON).
- **Dogfooding:** you are Hermes. Once the stdio server works:
  1. Add Algo Pal to your own Hermes config using a dedicated `--profile agent-test` data directory in paper mode.
  2. Verify you can research an asset, validate and backtest a DSL strategy, and submit a paper intent that **stays pending** in the approval queue.
  3. Record the transcript in the phase report.
  4. Remove or disable the entry afterwards if the human prefers.
- Never connect the builder agent to a profile containing real credentials.
