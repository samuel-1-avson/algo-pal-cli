# UI-M2 report: Markets & charting craft

Milestone `UI-M2` of `docs/rust-tui/TUI_WEB_PARITY_PLUS_PLAN.md` (UI-T05 … UI-T08).
Decision **D-044** (renumbered to D-049 in PROGRESS when the other session claimed D-044..D-048).

Status at the end of the 2026-12-08 UI-T06/UI-T07/UI-T08 session:

- UI-T05: done and committed.
- UI-T06: depth model committed (`8824047`). The watchlist desk (filter pills, ★, stars-only) is
  committed (`ba2f9aa`, header alignment `6fe21e4`) and now gated: see "Round 3" below.
- UI-T07: committed (`ba2f9aa`, `e6efd6a`) and gated in round 3. `:theme save` and the palette
  entries are added in the working tree, not committed.
- UI-T08: partly done in the working tree and gated. `y` copies the matrix chart, the research
  report and the exec log. The telemetry card is not copyable yet.

Uncommitted at the time of writing: the `ap-tui` changes for `y`, `:theme save`, the palette, the
help overlay, the two keymap guards, and the snapshot updates. See "UI-T08" and "Round 3" below.

## UI-T05 — block price matrix and ribbon (done)

`crates/ap-tui/src/widgets/price_matrix.rs` ports
`lib/terminal/ascii-price-visualizer.ts`:

| Reference symbol | Rust |
| --- | --- |
| `UNICODE_BLOCKS` / `STRICT_ASCII_BLOCKS` | same ramps, same order |
| `valueToBlockChar` | `value_to_block_char` (round(clamped·(n−1)), NaN → 0.5) |
| `buildColumnBlockStack` | `build_column_block_stack` (full blocks under a fractional crest, guaranteed bottom sliver, 1..12 rows) |
| `mergeLiveQuoteIntoCandles` | `merge_live_quote` (immutable fold into the trailing bar; high/low expand) |
| `buildAsciiPriceVisualizerModel` | `build_price_matrix_model` (window 8..120 bars, rows 2..8, Y labels, mean/mid/range, box-aligned export) |

The five reference test cases are ported one for one (`block_char_maps_extremes_and_clamps`,
`block_stack_matches_the_reference_vectors`, `live_quote_updates_only_the_trailing_candle`,
`model_builds_matrix_sparkline_and_aligned_export`, `empty_and_flat_series_are_handled`), plus
`window_and_rows_are_clamped`.

Wiring:

- `ChartStyle::PriceMatrix` and `ChartStyle::PriceRibbon` join the `c` cycle between
  `BrailleArea` and `ClassicAscii`; the default stays `HdCandle`, so no existing golden moved.
- `w` cycles the window 24B → 48B → 72B (`CycleMatrixWindow`), `u` toggles the volume strip
  (`ToggleMatrixVolume`), and `,`/`.` step the matrix inspector while a matrix style is active
  (`StepCrosshair` is contextual, so the HD charts keep their crosshair).
- `markets::matrix_chart_lines` renders the charts pane through the matrix, reusing
  `chart_header_text` and the existing `[MATRIX] [48B] [VOL]` badge row.
- `hd_chart` falls back to its half-block renderer for the two new variants (unreachable from
  Markets, but the match must stay exhaustive).

Deliberate divergence: the TypeScript formatter uses `toLocaleString('en-US')` above 1000
(grouped, 1–2 decimals); `format_matrix_price` always prints one decimal there. No ported test
asserts formatted text and `matrix_markets_120x36.snap` is the authority for what is drawn.

Verification (real runs, worktree, shared target dir):

- `cargo fmt -p ap-tui -- --check` → rc 0
- `cargo clippy --no-deps -p ap-tui --all-targets -- -D warnings` → rc 0
- `cargo nextest run -p ap-tui` → **336 run: 336 passed, 1 skipped**
  (331 before this task; +5: four integration tests and the 120×36 golden)
- Two failures found on the way and fixed at the source: `keymap_config` caught that `V`
  folds onto the existing `v` (venue) binding — the volume toggle moved to `u`; and the
  Markets cycle test hard-coded the old style order, now extended with the two matrix styles.

## UI-T06 — cumulative L2 depth, spread bps and imbalance (core landed)

`crates/ap-tui/src/widgets/orderbook.rs`:

- `DepthModel` over already-validated levels: cumulative bid/ask size per level,
  visible-book totals, `max_cum`, spread (best ask − best bid) and spread in basis points of
  the mid, plus the bid share of the visible book.
- `cumulative_bar(fill, width)` — exact-width `█`/`░` bar, clamped, NaN-safe.
- `summary_text` — `SPREAD 0.1000 · 8.7 bps · IMB B 62% / A 38%`, or `SPREAD -- · -- bps · IMB --`
  for an empty book.
- Five unit tests: cumulative monotonicity and totals, 50/50 and 90/10 imbalance, spread bps
  arithmetic (`0.5 / 100.25 × 10⁴ = 49.875`), empty and crossed books (crossed reports no
  spread), bar width and clamping.

Markets' live L2 pane builds the model from `LiveOrderBook` and draws cumulative depth bars
(per-level size bars are gone), with the spread/bps/imbalance summary and its proportional
gauge replacing the plain spread line. Display-only doubles; nothing reaches an order or
ledger path.

Verified: fmt clean, clippy clean, `nextest -p ap-tui` **341/341 passed, 1 skipped**
(+5 over UI-T05). Committed as `8824047`.

**Correction (2026-12-08).** The text that stood here said the desk half of UI-T06 (watchlist
pills, ★, stars-only, and the MTF grid) was shipped with D-037. That was wrong. D-037
(`d9a0de0`) includes the MTF grid (`f` / `:mtf`) and nothing else on this list. The watchlist
filter pills, the ★ toggle, and stars-only were uncommitted work in the tree, and the filter was
bound to `g` as well as the Governance workspace, so `g` opened the filter and the Governance
shortcut never fired. The depth model was the only UI-T06 change committed.

## Incident: UI-T05 landed inside a P5-T12 commit

Both agent sessions share one working tree **and one git index**. UI-T05 was staged with
`git add crates/ap-tui`; before the commit ran, the other session committed with a tree-wide
add, so its commit `969987a` (`feat(ap-oms): bracket, OCO and TWAP planners [P5-T12]`)
contains all eleven UI-T05 files alongside its OMS work.

- Content is correct: `git diff HEAD -- crates/ap-tui` is empty, and the gated tree equals HEAD.
- The commit is impure (two tasks in one commit), which the repository convention forbids.
- No history rewrite was attempted: that needs explicit human approval (AGENTS golden rule 7).
- Prevention for later tasks: commit with `git commit -o -- <paths>` so the shared index
  cannot pick up foreign entries.

## UI-T06 desk: watchlist filter, ★ and stars-only (committed in `ba2f9aa`, gated in round 3)

- Filter pills `[ALL] [CRYPTO] [FX] [CMD] [EQ]` on the Watchlist pane. The cycle key moved from
  `g` to **`Alt+g`** (D-051), so plain `g` opens Governance again.
- `n` stars the selected row; `d` shows starred rows only.
- Test: `tests/markets.rs::the_watch_filter_is_on_alt_g_so_plain_g_still_opens_governance`.
- Snapshot impact, not checked: the pill row is drawn at 20+ columns and 6+ rows, so the Markets
  and chrome snapshots that show the Watchlist pane will likely change. Review them with
  `cargo insta review`; do not accept them blind.

## UI-T07 display modal on `F4` (committed in `ba2f9aa` and `e6efd6a`, gated in round 3)

- `AppState.theme_modal: Option<ThemeModalState { original, cursor, .. }>`. Opening captures the
  effective theme and the runtime override. Each cursor move writes the runtime override, so the
  whole UI previews live. `Esc` restores the captured override exactly, so an override that was
  unset stays unset. `Enter` keeps the cursor theme. Neither writes configuration.
- While open, the modal owns the keys: `←`/`↑` previous theme, `→`/`↓`/`Tab` next, `a` strict
  ASCII, `g` telemetry strip, `h` header clock, `v` cycle venue, `1`/`2`/`3` NYSE/LSE/TSE, `Esc`
  revert, `Enter` keep, `Ctrl+C` quit. Every other key is swallowed, so workspace keys cannot fire
  behind it. `Dismiss` (Esc) cancels the modal before it touches help or the palette.
- `F4` opens it. The plan's `Shift+T` is not used: `t` already cycles themes and the keymap folds
  case, so `T` would clash.
- Rendering: `widgets/display_modal.rs`, 76×22 at 80×24, drawn last. It lists the eight themes
  with accent swatches, three display toggles, and three venues with local time, status, regular
  hours, and session detail. Session text comes from `chrome().instant` through
  `MarketClockReading::evaluate`; with no instant the venues read `SYNC`. Render reads no clock.
- `--plain` output adds one line while the modal is open.
- Tests: `tests/theme_modal.rs` (open, preview, cancel, commit, Esc with no modal, Dismiss order,
  key ownership, the 80×24 render of all eight labels, venue times from an injected instant) and
  an inline geometry test in `widgets/display_modal.rs`.
- `:theme` with no argument opens the modal. `:theme next` still cycles and `:theme <name>` still
  sets. Before this change, bare `:theme` cycled.
- The help overlay lists `F4 or :theme`, `Alt+g`, `n`, and `d`. The overlay cap went from 42 to 47
  rows. The `r / m / e / i / g` key was shortened to `r/m/e/i/g`, because the key column is 16
  wide and the old text ran into `research`.
- `:theme save` is done in the working tree (round 3). It writes `tui.toml` and is recorded in
  D-053; the saved theme is read at startup. The palette has "Display modal" and "Save theme"
  entries. `Enter` and `Esc` still write nothing.

## UI-T08 copy and save (working tree, not committed)

- `y` (`Action::CopyFocused`) copies the focused view as plain ASCII over OSC 52:
  `ESC ] 52 ; c ; <base64> BEL`. The base64 is written in-house (RFC 4648, tested), so there is no
  new dependency. The event loop writes the escape to stdout directly (`widgets/clipboard.rs`).
- What copies:
  - the Markets **Chart** pane in a matrix style (`copyable_matrix`: six rows, strict ASCII);
  - the Research **Report** pane (`copyable_report`: the headline metrics, one per line);
  - the exec log when `^O` is open (one line per entry, with its severity).
  Any other focus warns "Nothing to copy here" and emits no escape.
- The payload goes through `plain_ascii`: glyphs map through `ascii_fallback`, control characters
  are dropped, and `\n` and `\t` are kept. It is capped at 64 KiB, on a whole-line boundary.
- The confirmation toast names what was copied, for example the matrix label with its bar count.
- Terminals can ignore OSC 52. The toast says "Copied" when the escape was written, not when the
  terminal accepted it.
- `:theme save` and the palette's "Save theme" write `tui.toml` (D-053). The routing is tested in
  `tests/clipboard_and_save.rs`. The file round trip is tested by the `saved_theme` unit tests. The
  real write is not exercised by the suite.
- The help overlay lists `y` in the Markets section. Its cap is now 49 rows.
- **Not done:** the telemetry card. `TelemetryCard` exists in `widgets/telemetry.rs`, but no pane
  renders it, so there is nothing to copy. Telemetry copy waits until a pane shows the card.

## Verification status

**Committed before the gate passed.** The work landed as `ba2f9aa` (one commit, both tasks).
The gate ran only partly afterwards, in a plain PowerShell:

- `cargo fmt --all --check`: failed on one line in `widgets/display_modal.rs`
  (`header_fits` should be a single line). Fixed in `f29510e`.
- `cargo clippy -p ap-tui --all-targets -- -D warnings`: **passed**, with the MSVC environment
  loaded by `.git/algopal-gate.cmd`.
- `cargo nextest run -p ap-tui --no-fail-fast`: **350 passed, 8 failed, 1 skipped** of 358.
  - Seven come from the watchlist pill row. The row takes one line of the Watchlist pane, which
    pushes `PAXG/USD` out at 80×24 and clips `[CMD] [EQ]` on the pill line. The 20×11 test fails
    on the same missing symbol; its render was not read. Affected: `chrome_renders_at_the_three_acceptance_sizes`,
    `the_strict_ascii_frame_is_seven_bit_everywhere`, `the_block_clock_header_renders_at_160x48`,
    `snapshot_test::markets_empty_renders_at_both_reference_sizes`,
    `snapshot_test::markets_loaded_renders_at_both_reference_sizes`,
    `markets::the_watchlist_lists_all_five_symbols_at_both_terminal_sizes`,
    `markets::the_watchlist_keeps_symbols_change_and_both_signs_in_a_twenty_column_pane`.
  - One is a real bug. `watch_row_line` returns early at widths of 40 and up, and that return
    leaves out the ★ span. Affected: `markets::the_watchlist_filter_pills_and_stars_work`.
- The 80×24 snapshot diffs remove a symbol from the Watchlist. They are a regression, not just
  churn, so do not accept them as they stand.

Fixes after that run:

- The pill row is hidden when the Watchlist body is under 12 rows (`WATCH_PILLS_MIN_HEIGHT`).
  At 80×24 all five symbols fit again.
- The ★ shows in the wide row again. The early return had left it out. The wide row gives up
  one sparkline column for the star slot.
- Nine snapshots were accepted after review. Each diff is the pill row where the body is 12 rows
  or taller, plus the star slot shifting each symbol row one column right. The 80×24 snapshots
  changed only by the star slot. Chart and Order Book columns did not change.
- Final gate, `INSTA_UPDATE=no`: fmt clean, clippy `-D warnings` clean, nextest **358 passed,
  1 skipped**.

Fixed in the next round:

- The pill line falls back to plain labels when brackets do not fit, so `[EQ]` shows at 120×36.
- The change column is 7 cells in the narrow, change-only, and medium tiers. Each row keeps a
  trailing cell, so symbols no longer touch the right border.
- The table headers start with four cells, matching a row's marker, star, glyph, and space.
  `LAST` and `CHG` line up with their values in the wide and medium tiers. The header change
  alone touched every watchlist snapshot.
- The same nine snapshot files as the last commit were re-accepted. The header-only changes were
  checked by comparing the `SYMBOL` lines; the watchlist rows were read at 80×24, 120×36, and
  160×48.

Final gate, `INSTA_UPDATE=no`: fmt clean, clippy clean, nextest **358 passed, 1 skipped**.

Open from this round: nothing in the watchlist layout. The snapshot review for the watchlist pill
row is also still to do. The MSVC setup is in PROGRESS.md under "Local Rust build environment"
(bash only), so it needs a PowerShell equivalent before the gate can run.

Gate to run before the follow-up commit, with a private target directory:

```powershell
cargo fmt --all --check
cargo clippy -p ap-tui --all-targets -- -D warnings
$env:INSTA_UPDATE = "no"; cargo nextest run -p ap-tui
```

## Round 3: gate on the working tree (2026-12-08)

The UI-T06, UI-T07 and UI-T08 changes in the working tree are gated. Earlier "not gated" notes are
superseded by this round.

- `cargo fmt -p ap-tui`, then `cargo fmt --all --check` clean.
- `clippy -p ap-tui --all-targets -- -D warnings`: clean after three fixes to the new code: a
  redundant closure (`copy_focused`), `format_push_string` in the report text (now `writeln!`), and
  `match_same_arms` for the new clipboard arm in `execute_effect`. The `fmt::Write` import moved to
  module level, which clears `items_after_statements`.
- Keymap guards: `tests/keymap.rs` and `tests/layout_presets.rs` asserted `y` unbound. They now assert
  `CopyFocused`, and the unknown-key check uses `Insert` (D-053).
- Snapshots, each diff read before acceptance: `palette_80x24` and `palette_200x60` gained three
  Actions rows (`50/50` → `53/53`) and nothing else. `help_200x60` gained the `:theme save` and `y`
  rows and moved up one row with the cap change (47 → 49 rows). `help_80x24` did not change: its new
  rows sit below the first screen.
- **Final gate, `INSTA_UPDATE=no`: fmt clean, clippy `-D warnings` clean, nextest 374 run, 374
  passed, 1 skipped.** The one skip is pre-existing. New tests in this round, all passing:
  `tests/clipboard_and_save.rs` (7), `tests/theme_modal.rs` (16, the existing suite), and unit tests
  in `saved_theme` (2) and `widgets::clipboard` (4).
- Not run: `ap-cli` clippy and the workspace gate. `ap-cli` depends on `ap-tui`, so run it before a
  commit.

## Open in UI-M2

- **UI-T06** — Markets 3-column desk: depth model (`8824047`) and watchlist desk (`ba2f9aa`,
  `6fe21e4`), gated in round 3. Chart hotkeys: the `c` cycle through Matrix and Ribbon is covered by
  `tests/markets.rs` and `tests/price_matrix.rs`. Nothing in `tests/` covers the `f` MTF toggle, and
  it was not re-checked by hand.
- **UI-T07** — committed (`ba2f9aa`, `e6efd6a`) and gated in round 3. `:theme save` and the palette
  entries are in the working tree.
- **UI-T08** — partly done in the working tree: `y` copies the matrix chart, the research report and
  the exec log, with a confirmation toast. Not done: the telemetry card (see the UI-T08 section).
