---
name: algopal-parity-testing
description: The parity contract between the frozen TypeScript web reference and the Rust port of Algo Pal. Covers fixture layout, determinism rules, how to write Rust parity tests, comparison tolerances, compat versus corrected modes, and the list of intentional divergences. Use when exporting fixtures (Phase 0) or porting indicators, strategies, DSL, backtests, risk, CLI parsing, or renderers (Phases 1–4).
version: 1.0.0
metadata:
  hermes:
    tags: [algopal, testing, parity, fixtures]
    related_skills: [algopal-phase0-reference-freeze, algopal-rust-engineering, algopal-quant-domain]
---

# Parity testing

**Principle:** the TypeScript app at tag `web-reference-v0` is the specification. Every ported pure function must reproduce its outputs on the frozen datasets, **except** for intentional fixes, which must be listed, tested in both modes, and justified.

## 1. Fixture layout

```text
fixtures/
  datasets/<id>.json            frozen closed-bar candles (btc_1h, eth_15m, spy_1h, eurusd_1h, paxg_1d)
  datasets/MANIFEST.json        counts, time ranges, sha256
  golden/README.md              rules (this document's §3 and §4)
  golden/indicators/<dataset>__<fn>__<len>.json[.gz]
  golden/snapshot/<dataset>.json
  golden/strategies/<dataset>__<strategy_id>.json[.gz]
  golden/dsl/inputs/*.yaml  +  golden/dsl/<case>.json
  golden/backtest/<dataset>__<strategy_id>.json
  golden/research/<dataset>__{grid,walk_forward,monte_carlo}.json
  golden/risk/cases.json
  golden/cli/commands.json
  golden/render/<renderer>__<case>.json
```

Every golden file: `{ "schema": 1, "source_tag", "source_commit", "function", "input", "output" }`. The rules: keys are sorted, `NaN`, `Infinity`, and `undefined` are serialized as `null`, and the exporter ran with a frozen clock (2026-01-01T00:00:00Z).

**Never edit golden files by hand.** They change only by re-running the exporter on the reference tag, which is a `D-NNN` decision.

## 2. Rust side

- `crates/ap-testkit` (dev-dependency only) provides:
  - `load_dataset(id) -> Vec<Bar>`
  - `load_golden<T: DeserializeOwned>(path) -> Golden<T>` (handles `.gz`)
  - `assert_series_close(actual: &[Option<f64>], expected: &[Option<f64>], tol: Tolerance)`
  - `assert_json_eq_canonical(a, b)`
- Locate fixtures through `env!("CARGO_MANIFEST_DIR")` joined with `../../fixtures`, or an `ALGOPAL_FIXTURES` override.
- Parity tests live in `crates/<crate>/tests/parity_<area>.rs`, gated with `#![cfg(feature = "parity")]`. Each crate declares `parity = []` in `[features]`.
- One test per (function × dataset). Use a macro or `rstest`-style table to keep the code small. Failure messages must name the dataset, the function, the first mismatching index, and both values.

```rust
#[test]
fn ema_20_matches_reference_on_all_datasets() {
    for ds in ap_testkit::DATASETS {
        let bars = ap_testkit::load_dataset(ds);
        let golden: Golden<Vec<Option<f64>>> =
            ap_testkit::load_golden(&format!("indicators/{ds}__calcEMA__20.json"));
        let actual = ap_indicators::ema::batch(&closes(&bars), 20);
        ap_testkit::assert_series_close(&actual, &golden.output, Tolerance::REL_1E9);
    }
}
```

## 3. Comparison rules

| Value kind | Rule |
| --- | --- |
| Signals (`BUY`/`SELL`/`HOLD`), enums, statuses, strings, booleans | Exact |
| Indicator values and statistics (`f64`) | `abs(a-b) <= max(1e-9 * max(abs(a), abs(b)), 1e-12)` |
| `null` | Must be `None` (or NaN mapped to `None`) on the Rust side |
| Money in backtests | Round both sides to the reference's display precision, then compare exactly |
| Arrays | Equal length, compared element by element |
| Generated IDs and timestamps | Already frozen by the exporter. Compare only if the Rust port reproduces the same scheme; otherwise exclude the field explicitly, with a comment |

Never loosen a tolerance to make a test pass without recording a decision that explains the numeric cause (for example, the summation order in a rolling standard deviation).

## 4. Compat mode and corrected mode

Quant components that intentionally fix reference bugs expose a mode in their settings struct (not a Cargo feature, because tests need both):

```rust
pub enum RefCompat { Compat, Corrected }   // default: Corrected
```

- Parity tests run with `RefCompat::Compat` and must match the golden files.
- Separate tests assert the corrected behavior with `RefCompat::Corrected`.

Intentional divergences (ROADMAP §6.3). Add to this list only with a decision:

| ID | Behavior | Reference (Compat) | Corrected (default) |
| --- | --- | --- | --- |
| DV-01 | Annualization | 24/7 periods for every asset | Periods from the instrument's session calendar |
| DV-02 | YAML backtest `cagrPct` | Equals total return | Time-based CAGR |
| DV-03 | VWAP | Anchored at series start; volume 0 treated as 1 | Session-anchored; zero-volume bars skipped |
| DV-04 | Correlation | Tail-aligned arrays | Timestamp-aligned |
| DV-05 | Walk-forward windows | Fixed fractions of the sample | ≥ k × warmup (see `algopal-quant-domain`) |
| DV-06 | Strategy params | Ignored | Applied |
| DV-07 | Bot evaluation bar | Last (forming) bar | Last closed bar |
| DV-08 | YAML backtest `strategyId` | Always `regime_adaptive` | The actual strategy id |
| DV-09 | CLI `backtest` strategies | 8 of 14 accepted; unknown names fall back to `ema_crossover` | All 14 accepted; unknown names are an error |

## 5. Workflow when porting a function

1. Read the TypeScript source and its golden files. Note edge cases: warm-up `null`s, divide-by-zero handling, rounding.
2. Write the Rust parity test first. It should fail to compile or fail its assertions.
3. Implement until it passes in `Compat`.
4. If the function has a DV entry, add `Corrected` tests that assert the fixed behavior.
5. For indicators, also add the property test `streaming ≡ batch`.
6. Record the result in the phase report: function, datasets, pass/fail, and DV ids.
