# UI-M2 report: Markets & charting craft

Milestone `UI-M2` of `docs/rust-tui/TUI_WEB_PARITY_PLUS_PLAN.md` (UI-T05 … UI-T08).
Decision **D-044**.: UI-T05 is done; UI-T06 … UI-T08 are open.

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

Still open for UI-T06: nothing. The desk half of the task (watchlist `[ALL|CRYPTO|FX|CMD|EQ]`
pills on `g`, ★ toggle on `n`, stars-only on `d`, and the chart's MTF grid on `f` / `:mtf`) was
already shipped with D-037; an earlier draft of this report listed it as missing, which was a
reading error rather than a gap. The only new work in UI-T06 was the depth model above.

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

## Open in UI-M2

- **UI-T06** — Markets 3-column desk: watchlist `[ALL|CRYPTO|FX|CMD|EQ]` filter pills and ★
  toggle; `widgets/orderbook.rs` with cumulative depth bars, spread in bps, `%B/%S` imbalance;
  chart hotkey cycling across Matrix/Ribbon/HD/Braille/MTF.
- **UI-T07** — `Shift+T`/`:theme` display modal: 8 themes with live preview and swatches,
  ASCII/telemetry/header toggles, `Esc` revert / `Enter` keep, plus the NYSE/LSE/TSE venue
  switcher with session countdown.
- **UI-T08** — OSC-52 copy: `widgets/clipboard.rs` payload formatter, `[y]` in the matrix,
  telemetry card, research report and exec log, with the confirmation toast.
