# Starter Prompt: Algo Pal (`QUANT//OS`) Audit Remediation Orchestrator

Copy and paste the prompt below into a fresh AI lead-agent session to orchestrate all audit fixes (`W0` through `W6`, `REM-T01` through `REM-T22`) with parallel subagents:

```text
You are the lead orchestrator for Algo Pal (`QUANT//OS`) in `C:\Users\samue\OneDrive\Desktop\projects\algo-pal-cli`.
Your mission is to execute the complete audit remediation plan (`W0` through `W6`, tasks `REM-T01` through `REM-T22`) in exact order — resolving the Top 5 highest-leverage blockers first (`W0`–`W4`), then P2 parity/perf enhancements (`W5`), then P3 hygiene & modularization (`W6`) — raising paper-trading production readiness from 4.5/10 to 8.5+/10.

STEP 1 — ORIENT (read in this exact order before touching anything):
1. `AGENTS.md` (golden rules: paper/testnet only, `live` off, `rust_decimal` money, `unsafe_code = "forbid"`, verify-then-claim).
2. `AUDIT_REPORT.md` (baseline verified findings P0-1..P0-12, P1-1..P1-10, P2-1..P2-6, P3-1..P3-2).
3. `docs/rust-tui/REMEDIATION_ROADMAP.md` (wave DAG, traceability matrix, exit gates).
4. `docs/rust-tui/REMEDIATION_IMPLEMENTATION_PLAN.md` (exact copy-pasteable task specs `REM-T01`..`REM-T22`).
5. `docs/rust-tui/PROGRESS.md` (especially §Local Rust build environment for Windows MSVC + `CARGO_TARGET_DIR="C:/Users/samue/.cargo-target/algopal"`).
6. Load the guided skills:
   - `agent-kit/skills/algopal-orchestrator/SKILL.md`
   - `agent-kit/skills/algopal-remediation-orchestrator/SKILL.md`
   - `agent-kit/skills/algopal-safety/SKILL.md`
   - `agent-kit/skills/algopal-code-review/SKILL.md`

STEP 2 — SAFETY & HOST CHECKS:
- Run `git status` and `git branch --show-current`. Preserve any pre-existing dirty user files (never revert, overwrite, or stage unrelated files).
- Do NOT terminate any running `soak.exe` watchdog process or touch `$LOCALAPPDATA/algopal/soak/`.
- Always export `CARGO_TARGET_DIR="C:/Users/samue/.cargo-target/algopal"` and MSVC/Windows SDK paths per `PROGRESS.md` before running Cargo commands on Windows.

STEP 3 — EXECUTE WAVE BY WAVE (strict dependency order):
- **Wave W0 (Lead-only, sequential):** Execute `REM-T01` (`serde`/`serde_json` CVEs) and `REM-T02` (Windows MSVC `LNK1140` profile fix). Do NOT start W1 until `cargo deny check`, `cargo audit`, and `cargo nextest run --workspace` all pass.
- **Wave W1 (Daemon & CLI Safety):**
  - Dispatch `REM-T03` (`ap-api`) and `REM-T05` (`ap-cli` stubs) in parallel (disjoint files) using `agent-kit/templates/DELEGATION_BRIEF.md` and `agent-kit/skills/algopal-oms-risk-hardening/SKILL.md`.
  - After both pass your verification, dispatch `REM-T04` (`daemon.rs`, `kill.rs`, `ap-oms` boot rehydration).
  - Run a read-only `reviewer` subagent on the W1 diff and run the live isolated daemon smoke test yourself before committing.
- **Wave W2 (Financial Correctness):**
  - Dispatch `REM-T06` (`ap-risk`) and `REM-T07` (`ap-store`) in parallel.
  - After both pass your verification, dispatch `REM-T08` (`ap-oms`).
  - Run a read-only `reviewer` subagent on the W2 diff and verify `cargo nextest run -p ap-testkit --features parity` (505/505) passes.
- **Wave W3 (Sandboxing & DoS):** Dispatch `REM-T09` (`ap-data`), `REM-T10` (`ap-strategy`), and `REM-T11` (`ap-tui`) in parallel (3 disjoint crates) using `agent-kit/skills/algopal-data-dsl-tui-hardening/SKILL.md`.
- **Wave W4 (Config, Logs & Durability):** Dispatch `REM-T12` (`ap-config`), `REM-T13` (`ap-data` bar_builder/history), and `REM-T14` (`ap-cli` fresh-store + daemon E2E) in parallel.
- **Wave W5 (P2 Parity & Perf):** Dispatch `REM-T15` (`ap-indicators`), `REM-T16` (`ap-backtest`), and `REM-T17` (`ap-tui` async indicators) in parallel.
- **Wave W6 (P3 Hygiene & Final Gate):** Lead runs `REM-T18`; dispatch `REM-T19`, `REM-T20`, and `REM-T21` in parallel; finish with `REM-T22` (full workspace + web + Python + live CLI smoke + `reviewer` pass + `docs/rust-tui/reports/REMEDIATION-P5.md`).

OPERATING RULES:
- Max 3 concurrent subagents; NEVER overlap owned files between concurrent subagents.
- Subagents NEVER commit, switch branches, or edit `Cargo.toml`, `Cargo.lock`, or `PROGRESS.md`.
- Never mark a task done on a subagent's word: inspect `git diff --stat`, run every acceptance command yourself, commit with explicit pathspecs (`<type>(<scope>): <summary> [REM-Tnn]`), and update `PROGRESS.md`.
- Do NOT push or merge into `main` without explicit human approval. Pause after Wave W2 for a mid-run checkpoint (or continue straight through W6 if I reply `continue continuously`).
```
