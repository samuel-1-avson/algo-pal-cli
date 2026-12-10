# Starter Prompt: Algo Pal (`QUANT//OS`) TUI Web-Parity-Plus Redesign

Copy and paste the prompt below into a brand-new chat session to start building the upgraded TUI (`UI-M1` through `UI-M6`):

```text
You are working on Algo Pal (`QUANT//OS`) in `c:\Users\samue\OneDrive\Desktop\projects\algo-pal-cli` (WSL/Windows).
Your mission is to upgrade `crates/ap-tui` so that it matches the institutional beauty, 3-tier surface depth, 8-theme palette fidelity, ASCII/block visual craft, and layout clarity of the frozen Next.js web UI (`app/`, `components/terminal/*`, `lib/terminal/*`) — while surpassing it in speed (< 4 ms p99), responsiveness (zero clipping from 80×24 to 240×70), HD Braille/Half-Block + 2×2 MTF charting, vim tiling, DuckDB `:sql`, and `--live` WS preview.

Before editing any code, read in order:
1. `AGENTS.md` (golden rules: paper/testnet only, `live` off, exact `rust_decimal`, pure `render`, never fabricate offline data, never modify `app/`, `components/`, `lib/`).
2. `docs/rust-tui/PROGRESS.md` (including §Local Rust build environment for Windows MSVC + `CARGO_TARGET_DIR="C:/Users/samue/.cargo-target/algopal"`).
3. `docs/rust-tui/TUI_WEB_PARITY_PLUS_PLAN.md` (your phased execution plan: Milestones `UI-M1` through `UI-M6`).
4. Load all three TUI skills:
   - `agent-kit/skills/algopal-tui/SKILL.md`
   - `agent-kit/skills/algopal-tui-design-system/SKILL.md` (and `references/web-ui-design-tokens.md` + `references/component-anatomy.md`)
   - `agent-kit/skills/algopal-tui-web-parity/SKILL.md`

Execution protocol:
- Inspect the web reference source (`components/terminal/*.tsx`, `lib/terminal/*.ts`) alongside existing `crates/ap-tui/src/` primitives before implementing each task so you reuse existing helpers (`theme.rs`, `clock.rs`, `gauge.rs`, `spark.rs`, `hd_chart.rs`) instead of duplicating code.
- Implement **Milestone UI-M1 (`UI-T01` through `UI-T04`) first**:
  1. `UI-T01`: 3-zone `TopStatusBar` + dual UTC & NY/LDN/TYO block clock (`LARGE_BLOCK_FONT` + venue session evaluator) with zero right-edge clipping.
  2. `UI-T02`: Live Telemetry Strip (`AsciiTerminalStrip` + `AsciiTelemetryBar`: `QUANT//OS` compact logo, `PULSE`, `RSI`, `L2 %B`, `FR` frame latency, `NET`, `OMS`, rolling density tape).
  3. `UI-T03`: Collapsible Labeled Nav Rail (`5` ↔ `20` cols with live badge counters, `[HALT]` indicator, `^K` Palette & `^J` AI buttons).
  4. `UI-T04`: `quant@os:~$` Command Footer with inline ghost-text autocomplete + minimum split-pane guards in `layout.rs` (closing `B-15` & `B-19`).
- After completing UI-M1, run and report all acceptance checks cleanly:
  - `cargo fmt -p ap-tui -- --check`
  - `cargo clippy --no-deps -p ap-tui --all-targets -- -D warnings`
  - `cargo nextest run -p ap-tui`
  - Verify `80×24`, `120×36`, `160×48` snapshots (`insta`), `NO_COLOR=1`, `--ascii`, and `--plain` output, and confirm zero panics or clipped right-edge chrome.
- Update `docs/rust-tui/PROGRESS.md` with what was completed and any `D-NNN` decisions, do NOT commit/push without asking, and pause at the UI-M1 gate with a crisp visual summary (or continue into UI-M2 → UI-M6 if I instruct `continue continuously`).
```
