# Golden fixtures (parity contract)

505 of these files are exported from the frozen TypeScript reference at tag
`web-reference-v0` (commit `1689d0f49b4ade94708b9fce824d31ac45e7e38c`) by
`scripts/export-golden-fixtures.ts`. They are the parity contract for the Rust port. The
other four are Rust v2 studies that the reference does not have.

**Never edit these files by hand.** They change only by re-running their producer, which
requires a `D-NNN` decision in `docs/rust-tui/PROGRESS.md`.

## Ownership

`MANIFEST.json` lists every file under exactly one producer (D-179). A producer checks and
rewrites its own files only. This README and the manifest belong to neither.

| Producer | Files | Written by | Content checked by |
| --- | --- | --- | --- |
| `web-reference-v0` | 505 | `npm run fixtures:export` | `npm run fixtures:check` |
| `algopal-v2-rust` | 4 | the ignored `bless_*` tests in `crates/ap-backtest/tests/research_cpcv.rs` and `research_reality_check.rs` | the other tests in those two files |

Both `npm run fixtures:check` and `cargo nextest run -p ap-testkit` fail when a file is
unknown, missing or listed twice. An export deletes nothing. It stops before writing when
its files are not exactly the listed ones, so list a new file, or remove a retired one, by
hand first.

## Determinism

The exporter freezes `Date.now()` to `1767225600000` (2026-01-01T00:00:00Z) and
`performance.now()` to `0` before calling any library function. Library code stamps
`Date.now()` into IDs and `generatedAt` fields, so this is required. The exporter makes no
network calls; inputs are `fixtures/datasets/*.json` plus the synthetic cases in the script.

Serialization rules:

- Object keys are recursively sorted.
- `NaN`, `Infinity`, and `undefined` become `null`.
- Two-space indentation.
- Files whose serialized content exceeds 64 KiB are written as deterministic gzip
  (`.json.gz`, level 9, no filename or timestamp in the header). This keeps the tree under
  the 25 MB budget.
- `npm run fixtures:check` re-exports into `fixtures/.golden-check/` and compares content.
  Plain `.json` files are compared byte-for-byte; `.json.gz` files are gunzipped and then
  compared byte-for-byte, so a different zlib build cannot cause a false mismatch.

## Layout

| Area | Contents |
| --- | --- |
| `indicators/` | Every `calc*` function in `lib/quant/indicators.ts` over every dataset, at the default/registry length and two alternates. File name: `<dataset>__<function>__<params>.json[.gz]`. |
| `snapshot/` | `computeIndicatorSnapshot(candles.slice(0, index + 1))` at 50 evenly spaced indices per dataset. Stores `latest`, `structure`, and `regime` for each sampled index (see note below). |
| `strategies/` | `evaluateStrategyAtBar` for all 14 `StrategyId`s at every index >= 35 of every dataset. Output is the signal array starting at index 35. |
| `dsl/inputs/` | 20 YAML strategy specs: 13 valid and 7 invalid, covering the parser's error classes (empty, oversize, non-mapping, YAML syntax, missing name, missing conditions, unsupported predicate). |
| `dsl/` | For valid specs: parse result, per-bar `evaluateYamlStrategyAtBar` signals on `btc_1h`, and `backtestYamlStrategy` result. For invalid specs: the parse result only. |
| `backtest/` | `runHistoricalBacktest` for 14 strategies x 5 datasets with the request recorded in `input.request` (initial capital 100,000; fee 4 bps; slippage 3 bps; risk 1%; ATR stop 2.0x). |
| `research/` | `runParameterGridOptimization`, `runWalkForwardValidation`, and `runBlockBootstrapMonteCarlo` (400 iterations, block 5, seeded) on `btc_1h` and `spy_1h`, all on `ema_crossover`. The `*__cpcv.json` and `*__reality_check.json` files are the four Rust v2 studies. |
| `risk/` | 200 `evaluatePreTradeRisk` cases covering every check id in a pass and a block outcome. The reference engine has no warn tier; checks are boolean. One blackout case is evaluated at a frozen high-impact event timestamp (US NFP, 2026-01-02 13:30 UTC) to exercise the block path. |
| `cli/` | 100 `parseQuantCommand` inputs, including unknown commands, malformed flags, quotes, and case variations. |
| `render/` | String/JSON snapshots from `lib/terminal/ascii-*.ts`: market chart (candle and Heikin-Ashi), sparklines, equity/drawdown curves, density gauge and spark tape, telemetry card, price visualizer model, and block clock. |

Every web-reference JSON file has the shape below. The Rust studies use `sourceTag` and have
no `source_commit`.

```json
{
  "schema": 1,
  "source_tag": "web-reference-v0",
  "source_commit": "1689d0f49b4ade94708b9fce824d31ac45e7e38c",
  "function": "<exported function name>",
  "input": { "...": "..." },
  "output": "..."
}
```

### Snapshot compaction (D-003)

`computeIndicatorSnapshot` returns full series for every indicator. Serializing all prefix
arrays at 50 sampled bars per dataset produced well over 100 MB, so the snapshot fixtures
store the scalar `latest`, `structure`, and `regime` values at each sampled index. The
individual indicator series are already covered exhaustively by `indicators/`. The Rust
port should compute the snapshot on the same prefix and compare these scalars.

## Comparison rules (ROADMAP §6.2)

- Signals, statuses, enums, and strings: **exact match**.
- Indicator and metric floats: **relative tolerance 1e-9**, absolute 1e-12 near zero.
- `NaN` equals `NaN` where the reference produces `NaN`; `null` must be `None` on the Rust side.
- Money in backtests: round both sides to the reference's display precision, then compare exactly.
- Arrays: equal length, compared element by element.
- Generated IDs and timestamps are frozen by the exporter; compare them only if the Rust
  port reproduces the same scheme, otherwise exclude the field explicitly with a comment.

## Known intentional divergences (ROADMAP §6.3)

Run these in `compat` mode for parity; the default `Corrected` mode asserts the fixed behavior.

| Behavior | Reference (compat) | Corrected (default) |
| --- | --- | --- |
| Annualization | 24/7 periods for every asset | Periods from the instrument's session calendar |
| YAML backtest `cagrPct` | Equals total return | Time-based CAGR |
| VWAP | Anchored at series start; volume 0 treated as 1 | Session-anchored; zero-volume bars skipped |
| Correlation | Tail-aligned arrays | Timestamp-aligned |
| Walk-forward windows | Fixed fractions of the sample | >= k x warmup |
| Strategy params | Ignored | Applied |
| Bot evaluation bar | Last (forming) bar | Last closed bar |
| YAML backtest `strategyId` | Always `regime_adaptive` | The actual strategy id |
| CLI `backtest` strategies | 8 of 14 accepted; unknown names fall back to `ema_crossover` | All 14 accepted; unknown names are an error |

## Datasets

`fixtures/datasets/` holds closed bars only. `MANIFEST.json` records counts, time ranges,
gaps, and SHA-256. SPY and EUR/USD gaps are session/weekend gaps and are reported, not
filled. The datasets are frozen after recording; re-recording is a decision, not a routine
operation.
