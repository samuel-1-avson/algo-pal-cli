# UI-M1 report: institutional shell chrome

Milestone `UI-M1` of `docs/rust-tui/TUI_WEB_PARITY_PLUS_PLAN.md` (UI-T01 … UI-T04).
Base commit `d9a0de0` (D-037). Decision **D-040** (the scratch notebook used D-039,
which is already taken by the P5-T09 contract).

## What changed

The frame now has the web shell's four zones, top to bottom:

```text
status bar      ◈ QUANT//OS  PAPER │ Markets │ BTC/USD 115.25 ▲+9.09% 24h │ ●HL ◐KR ○FX ◌YF │ api 0.1.0 online │ EQ — │ RISK — │ AGENTS — │ ready [Obsidian] │ NY 09:32 ● OPEN │ 14:32:07 UTC [KILL]
header (opt.)   three-row block wordmark + UTC / venue compact block clocks   (:header clock, ≥ 160×44)
telemetry       PULSE BTC/USD ▁▂▃▄▅▆▇█▂▃▄▅ ▲+9.09% │ RSI █████░░░ 60.2 │ L2 -- │ FR 1.24ms │ p99 1.24ms │ NET 4.20ms │ WS off │ OMS AWAIT │ SYS ● NOMINAL │ ░░░ tape
rail + body     ╭ NAV ─────────────╮  1 Research … 5 Governance, ^K Palette, ^J AI Term, « collapse   (20 cols ≥ 140, 5 cols below)
footer          quant@os:~$  :  cmd   F1 help   ^K palette …                      ^O Exec Log (n)
```

| Task | Delivered |
| --- | --- |
| UI-T01 | `widgets/clock.rs`: `LARGE_BLOCK_FONT`, `MarketVenue` (`NYSE`/`LSE`/`TSE`, `NY`/`LDN`/`TYO`), `evaluate_market_session` over the `ap-data` exchange calendars, `format_ascii_clock_snapshot`. `widgets/status.rs`: three-zone bar with per-field compact forms and a shared drop priority; `[KILL]` pinned to the last six cells at every width ≥ 24. `SetMarketClock` injected once per second by the shell. Optional three-row block-clock header (`widgets/clock_header.rs`). |
| UI-T02 | `widgets/telemetry_strip.rs` + `chrome.rs`: one-row strip (`PULSE`, `RSI`, `L2 %B`, `FR`, `p99`, `NET`, `WS`, `OMS`, `SYS` band + density tape). Frame times come from the shell's post-draw measurement (`FrameRendered`), `NET` is the health probe's round trip, `WS` the live events per second. Absent values read `--`, `off`, `AWAIT`, or `SYNC` — never fabricated. |
| UI-T03 | `widgets/nav_rail.rs`: compact (5) / labelled (20) rail, auto-expanded at ≥ 140 columns, never below 120; `b` toggles. Counters render only from `SetRailCounts`, `HALT` only from an engine kill-switch report. Rail rows and `[KILL]` are mouse targets (`AppState::chrome_hit`). |
| UI-T04 | `widgets/cmdline.rs` + `cmdline.rs`: `quant@os:~$` prompt always visible; ghost completion from history then the command list (`Tab` accepts), `↑/↓` history (50), `:?question` routed to the AI-terminal placeholder; `^O` exec-log drawer drawn over the panes (never resizes them). `layout.rs`: 10×3 pane floors applied by the solver (B-15, B-19). |

New commands: `:venue`, `:rail`, `:telemetry`, `:header`, `:ascii`, `:logs`, `:kill`.
New keys: `b`, `v`, `F2`, `Ctrl+O`, `Ctrl+J`. New CLI flag: `--ascii` (in the scratch
ap-cli only — see "Not done").

Verification evidence (real runs, scratch repo `ui-m1/repo`):

- `cargo fmt -p ap-tui -p ap-cli -- --check` → rc 0.
- `cargo clippy --no-deps -p ap-tui --all-targets -- -D warnings` → rc 0
  (an earlier run exposed one real compile error: an ambiguous-integer
  `saturating_sub` in `telemetry_strip.rs:92`, and one unused import; both fixed).
- `cargo nextest run -p ap-tui` → **325 run: 325 passed, 1 skipped, 0 failed**.
  The first run was 303 passed / 22 failed: 16 stale/missing insta goldens, and
  five tests that encoded the pre-chrome geometry or text. Those were fixed at
  the assertion (chrome intentionally changed), not by weakening coverage:
  `optional_chrome_rows_stack_in_order_and_never_starve_the_body` (telemetry
  appears at 200×10 by design), `the_header_never_overflows_…` (asserted on the
  wrong glyph), `the_overlay_is_centred_and_capped` (capped at 42), the palette
  footer-verb needle, the two 200×60 tiling geometry expectations, and the
  rail-click test (the rail is now a real mouse target).
- 27 insta goldens: 22 updated, 5 new. Content-checked, not blind-accepted: every
  frame carries the `quant@os:~$` footer and `[KILL]`; the header golden carries
  the block wordmark plus UTC and NY block clocks; `chrome_ascii_120x36.snap` is
  pure 7-bit; `chrome_markets_160x48.snap` shows all three zones and the rail.
- `--plain` is covered by five tests (`plain_mode_*`, `plain_output_…`), all green
  inside the 325.
- Layout: `markets_hero_default` 710‰ → 690‰. At 200×60 the chrome had taken 15
  columns, dropping the Order Book below its 40-column price tier (it rendered
  `a2 ████` with no prices). 690‰ restores `119.86` prices at 200×60 and leaves
  the 80×24 split governed by the book's 20-cell minimum.
- Port: the real `crates/ap-tui` is byte-identical to the verified tree
  (`diff -r` clean; 44 modified + 10 new files, no dirty collisions with the
  other session's work).
- Worktree gate (real tree, shared target dir): `cargo fmt --check` rc 0; clippy
  rc 0; **nextest 325 run: 325 passed, 1 skipped**. Two environment failures had
  to be cleared first, neither code-related: the shared target dir held no
  `libduckdb_sys` rlib (its build dirs were stale copies), so it was rebuilt
  (6 m 57 s); then the test build died with Windows `os error 1455` (paging file
  too small) while four jobs mmap'ed the 2.75 GB rlib at once, and passed with
  `CARGO_BUILD_JOBS=1`.

## Not done / open

- **Render budget measured (release).** `cargo run --release --example render_budget` in a
  private `CARGO_TARGET_DIR` (`algopal-perf`, `init_ms=0.090`):

  | frame | panes | p50 | p99 | max |
  | --- | --- | --- | --- | --- |
  | default | 3 | 0.492 ms | **0.781 ms** | 1.786 ms |
  | markets_loaded | 5 | 1.738 ms | **2.076 ms** | 3.245 ms |
  | research_loaded | 3 | 0.998 ms | **1.307 ms** | 2.541 ms |
  | chrome_full | 5 | 1.707 ms | **2.096 ms** | 2.759 ms |

  The `< 4 ms p99` budget holds with ~48% headroom (worst p99 2.096 ms on both five-pane
  frames, including the block-clock header, telemetry strip and expanded rail). Earlier
  attempts failed for environmental reasons only: the shared target dir had no
  `libduckdb_sys` rlib, and four parallel jobs mmap'ing it died on Windows `os error 1455`.
- The ap-cli `--ascii` flag and `quant@os:` identity are implemented in the scratch
  ap-cli only; `crates/ap-cli` was left untouched because the other session is
  actively editing it (`commands/audit.rs`, `kill.rs`, `order.rs` are in flight).
- Nothing committed or pushed (per the brief).
