# Architecture Decision Records

These records capture the architecture decisions already made in
[TARGET_ARCHITECTURE.md](../rust-tui/TARGET_ARCHITECTURE.md), so Phase 1+ can
implement against a fixed contract. They follow the stub format in
[agent-kit/templates/ADR.md](../../agent-kit/templates/ADR.md) and expand the
list in [TARGET_ARCHITECTURE §15](../rust-tui/TARGET_ARCHITECTURE.md#15-architecture-decision-records-to-write-first).

**Status legend:** **Accepted** means binding for the Rust build. A later ADR
may supersede an earlier one; superseded records stay in place and point to
their replacement.

| ADR | Title | Status | Link |
| --- | --- | --- | --- |
| 001 | Daemon + thin clients over local JSON-RPC | Accepted | [ADR-001](ADR-001.md) |
| 002 | Event-sourced ledger with hash-chained audit (SQLite) | Accepted | [ADR-002](ADR-002.md) |
| 003 | rust_decimal for money; f64 only for statistics | Accepted | [ADR-003](ADR-003.md) |
| 004 | Market history in Parquet + DuckDB | Accepted | [ADR-004](ADR-004.md) |
| 005 | ratatui + crossterm, Elm-style state management | Accepted | [ADR-005](ADR-005.md) |
| 006 | Closed-bar strategy semantics; intrabar opt-in | Accepted | [ADR-006](ADR-006.md) |
| 007 | Shared engine for backtest, paper, and live (clock and venue injection) | Accepted | [ADR-007](ADR-007.md) |
| 008 | MCP via rmcp; tool catalog shared with internal agents | Accepted | [ADR-008](ADR-008.md) |
| 009 | Agent permission tiers T0–T4; no autonomous live trading | Accepted | [ADR-009](ADR-009.md) |
| 010 | Extism WASM plugins with capability manifests | Accepted | [ADR-010](ADR-010.md) |
| 011 | `live` trading as a compile-time feature, off by default | Accepted | [ADR-011](ADR-011.md) |
| 012 | Multi-provider LLM via rig-core; local models via Ollama | Accepted | [ADR-012](ADR-012.md) |
| 013 | DuckDB stays a hard dependency of `ap-data`; no `duckdb-sql` feature yet | Proposed | [ADR-013](ADR-013.md) |
| 014 | Provider chains and supervised failover (spot/perp families, closed-bar switches) | Accepted | [ADR-014](ADR-014.md) |
| 015 | Chart view scale vs series timeframe; `S1` as a live-built series | Accepted | [ADR-015](ADR-015.md) |

## Conventions

- One decision per file; keep each stub short and link to the architecture
  section that carries the detail.
- Cite the audit (`../audit/AUDIT_REPORT.md`) only where a finding motivates
  the decision.
- Proposed records use Status `Proposed`; accepted records are not edited
  after Phase 0 except for corrections or to add a superseding link.
