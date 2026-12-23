# Phase and control prompts for Hermes

Copy the prompt you need. Replace `<N>` with the phase number. The kickoff prompt for Phase 0 is in [KICKOFF_PROMPT.md](KICKOFF_PROMPT.md).

---

## 1. Approve and continue (use at every phase gate)

```text
Phase <N> is approved.
1. Merge it: git checkout main && git merge --no-ff phase-<N>/<slug> -m "Merge phase <N>". Confirm the merge is clean and the full check suite passes on main. If anything fails, stop and tell me.
2. Re-read AGENTS.md, docs/rust-tui/PROGRESS.md, the Phase <N+1> section of docs/rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md, the TARGET_ARCHITECTURE sections it references, and the skills listed for Phase <N+1> in the algopal-orchestrator skill (section 8).
3. Finalize the Phase <N+1> task board in PROGRESS.md: tasks of half a day or less, each with dependencies, owner, owned files and acceptance commands. Create branch phase-<N+1>/<slug> and commit the board as [P<N+1>-T00].
4. Apply the Phase <N+1> notes from agent-kit/PHASE_PROMPTS.md section 2.
5. Post the plan in chat (waves, what you delegate), then execute with the orchestrator loop. Stop at the phase gate with the report, exactly as in Phase 0.
Settings unchanged: AUTONOMY gated, no push, max 3 parallel subagents, retry limit 3.
```

---

## 2. Phase-specific notes

The orchestrator reads these when starting each phase. You can also paste one section after the approve prompt.

### Phase 1: Workspace, core types, CLI skeleton

- Create all 16 crates from TARGET_ARCHITECTURE §5, plus `ap-testkit` (dev-only; record it as decision D-003).
- Root `Cargo.toml` uses the manifest and lints from `algopal-rust-engineering` §2. Add `rust-toolchain.toml`, `deny.toml`, `rustfmt.toml`, and `.gitattributes`.
- `ap-core`: port `lib/types.ts`. Add serde **wire-compatibility tests**: deserialize the golden fixtures' typed outputs (orders, risk results, backtest results) into Rust types and re-serialize them equivalently.
- `instruments.toml` with all 33 instruments, plus a loader and validation.
- `ap-config`:
  - layered config with `figment`
  - `algopal config path|validate`
  - `algopal secrets set|delete|list` using `keyring`; `list` shows names only, never values
- `ap-cli`: the full command tree from TARGET_ARCHITECTURE §10.2 as stubs that print "available in Phase N", a global `--json`, and shell completions.
- `tracing` setup with the secret-redaction layer and rolling file logs.
- `.github/workflows/rust-ci.yml` on Ubuntu, macOS, and Windows (`algopal-rust-engineering` §11).
- Exit: ROADMAP Phase 1 criteria.

### Phase 2: Market data and history store

- Use `researcher` subagents first, to pin down exact venue API details (Hyperliquid info and WS endpoints and limits, Kraken WS v2 channels, Yahoo chart parameters, official macro calendar sources) with links. Record the findings in `docs/rust-tui/research/P2-venues.md`.
- Adapters are tested only against **recorded** responses in `crates/ap-data/tests/fixtures/`. Live smoke tests are `#[ignore]`.
- Yahoo stays behind the `unofficial-sources` feature, off by default.
- Start the 24-hour soak test in the background as soon as streaming works. Collect results before the gate.
- Exit: ROADMAP Phase 2 criteria (live quotes with provenance, soak stable, history backfilled).

### Phase 3: Quant core with golden parity

- Parity first: write each parity test before the implementation (`algopal-parity-testing` §5).
- Implement `RefCompat::{Compat, Corrected}` for DV-01 to DV-09.
- Freeze the DSL v2 grammar by the end of the second week and record it in an ADR. Run the DSL fuzzer for 1 hour before the gate.
- Add the parity CI job and the benchmark job (1M-bar backtest under 3 s).
- Good delegation split: indicators (2 subagents by indicator family), strategies, DSL, backtest/research. Each one owns its own crate or module.

### Phase 4: TUI v1

- Build against an `ApiClient` trait with an `InProcessClient`; the daemon arrives in Phase 5 (`algopal-tui` §1).
- Port `lib/terminal/*` renderers with golden `render/` parity, and add `insta` snapshots for every pane at 80×24 and 200×60.
- Measure render p99 and cold start, and include the numbers in the report.

### Phase 5: Engine, OMS, risk, bots, daemon

- Plan it as **P5a** (store, OMS, risk, paper venue) and **P5b** (bots, governance, alerts, IPC, daemon, TUI Execution/Intelligence/Governance panes), with a mini-gate between them (report only, no stop needed).
- A `reviewer` subagent reviews **every** change to `ap-store`, `ap-oms`, and `ap-risk` before commit.
- Property tests are required for the ledger invariants and state machines. Day-roll tests cover midnight and both DST changes.
- Start the 7-day paper soak (5 bots) in the background as soon as P5b is feature-complete. The gate requires its results. Prepare P6 planning while it runs, but do not start P6 code before approval.
- Implement `algopal import web-sqlite <path>` (strategies and alert rules; webhook URLs go to the keyring).

### Phase 6: AI and agents

- At phase start, check human action **H-03**: LLM API keys must be in the keyring or environment. If none are available, build and test against a local Ollama model and mock providers, and record that.
- The tool registry is shared with MCP from day one (`algopal-agents-mcp` §1).
- Write the evals suite (at least 30 tasks, including the adversarial cases) **before** tuning prompts. The gate requires ≥ 90% pass and 0 out-of-tier side effects.

### Phase 7: MCP, plugins, coding agents

- stdio first, then Streamable HTTP (loopback only).
- Dogfood: connect yourself (Hermes) to `algopal mcp serve --stdio --client hermes --profile agent-test` in paper mode (`algopal-agents-mcp` §8). Include the transcript in the report.
- Build the example plugins (Rust indicator, Go strategy, JS notifier) in CI, and test WASM strategy determinism.

### Phase 8: Testnet and broker paper venues

- At phase start, check human action **H-02**: testnet/practice keys must be in the keyring. Never ask for them in chat. If they are missing, build against venue simulators and mark live-testnet tasks blocked.
- Add unit tests that assert every venue base URL is a testnet or practice endpoint.
- The 14-day testnet run with reconciliation runs in the background. The gate requires zero unexplained breaks.

### Phase 9: Hardening and v1.0

- Do not publish releases, create signing keys, or push tags without my explicit approval. Prepare the `dist` pipeline and dry-run it.
- Fuzz every target for at least 24 CPU-hours, run chaos tests, verify SLOs, write the threat model and the mdBook docs.
- The gate report doubles as the v1.0 release checklist.

---

## 3. Resume after a break or a new session

```text
Resume Algo Pal work. Re-read AGENTS.md, docs/rust-tui/PLAN_V2_STATUS.md (the live board), docs/rust-tui/PROGRESS.md, and the algopal-orchestrator skill. Check git status and the current branch. If any task is marked in-progress, verify its actual state from the working tree and commits before continuing (finish it, or reset it to todo with a note). Post a 5-line status and the next tasks, then continue with the orchestrator loop. Settings unchanged.
```

## 4. Status report (no work)

```text
Do not change anything. Report: current phase and branch, task board summary (done/in-progress/blocked/todo), the last 5 commits, failing checks if any, open blockers and needs-human items, and the estimated remaining work for this phase.
```

## 5. Request changes after reviewing a phase report

```text
Phase <N> needs changes before approval:
1. <change>
2. <change>
Add these as tasks P<N>-T<next…> on the board, execute them with the orchestrator loop, update the phase report, and stop at the gate again.
```

## 6. Independent review of a phase (before approving)

```text
Before I approve Phase <N>: delegate a reviewer subagent with the algopal-code-review skill to review git diff main...phase-<N>/<slug> (read-only). Its brief must include the Phase <N> ROADMAP exit criteria and the relevant skills. Post its verdict and findings unchanged, then propose fixes for blocker and major findings as new tasks. Do not implement them until I reply.
```

## 7. Switch autonomy

```text
Set AUTONOMY to continuous from now on: at each phase gate, if every exit criterion passes, merge locally into main and start the next phase without waiting. If any criterion fails, or something needs me, fall back to gated and stop. Record this as a decision in PROGRESS.md. Still never push.
```

```text
Set AUTONOMY back to gated. Record the change in PROGRESS.md.
```

## 8. Allow pushing to GitHub (optional)

```text
You may push phase branches to origin (git push -u origin phase-<N>/<slug>) after each verified commit, and push main after an approved merge. Never force-push. Record this permission in PROGRESS.md.
```

## 9. Bring a phase back to Claude for an architecture review

In a Claude session opened on this repository, paste:

```text
Act as the Algo Pal architect. Review the work Hermes completed for Phase <N>: read docs/rust-tui/PROGRESS.md, docs/rust-tui/reports/PHASE-<N>.md, and the diff main...phase-<N>/<slug> against docs/rust-tui/TARGET_ARCHITECTURE.md and the agent-kit skills. Report architecture drift, correctness risks in money/risk/OMS code, and anything the next phase should change. Update the agent-kit skills or the roadmap only if a correction is needed, and list what you changed.
```
