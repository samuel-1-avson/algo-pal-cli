# Phase 3 gate report: quant core with golden parity

| Field | Value |
| --- | --- |
| Phase | P3 — Quant core with golden parity |
| Branch | `phase-3/quant-parity` (stacked on `phase-2/market-data`) |
| Dates | 2026-12-06 |
| Result | **PASSED — 461/461 quant fixtures, 986-test workspace, 1M-bar backtest 1.398 s, one-hour DSL fuzz clean; deferred items documented** |

## 1. Exit criteria

| Criterion (ROADMAP §4) | Evidence | Pass |
| --- | --- | --- |
| 100% of parity fixtures pass | 295 indicator, 70 strategy, 70 backtest, 20 DSL and 6 research fixtures all pass: **461/461**. Indicator/backtest/research values compare at 1e-9 (backtest floats were bit-identical in a zero-tolerance probe); signals are exact strings; DSL parse and 13 signal streams are exact (one parser-specific YAML diagnostic uses the documented prefix rule). The 22 snapshot/render fixtures belong to the Phase 4 TUI; the 200 risk cases were closed in Phase 1; the web CLI parser fixture is not the Rust CLI | ✅ |
| 1M-bar single-strategy backtest under 3 s | `cargo run --release -p ap-backtest --example perf_1m`: **1,000,000 bars, 1,398 ms**, 8,997 trades, Coinbase provenance. First measurement was 4,557 ms; the fix is D-023 (parallel snapshot + scale-aware decimal conversion), not a loosened test | ✅ |
| DSL fuzzer runs for 1 hour without panics | `cargo run --release -p ap-strategy --example fuzz_dsl`: completed **3,600 s, 146,883,615 iterations, exit 0, no panic** over mutated v1/v2 YAML inputs | ✅ |

## 2. What was built

- `ap-indicators`: all 23 reference indicators as batch functions and bounded-state streaming types; 295 golden fixtures and batch≡streaming tests over all five datasets.
- `ap-strategy`: `IndicatorSnapshot`, 14 strategy ids/definitions/reference defaults, typed parameter validation, `Strategy` trait, and exact `evaluateStrategyAtBar` ports; 70/70 golden strategy fixtures.
- DSL v1: YAML parse/validate/serialize and causal predicate evaluator with the reference's allowlist, clamps, and warm-up; 20/20 fixtures and 38,675 signal comparisons.
- DSL v2: typed AST, bounded lexer/parser, type checker, stack bytecode evaluator, crosses, parameters, multi-timeframe references, and v1 predicate compatibility. No v2 golden fixtures exist; v2-native behavior is covered by tests, not claimed as golden parity.
- `ap-backtest`: exact `runHistoricalBacktest` port (next-bar-open fills, stop precedence, fees/slippage, 1x long-only sizing, equity curve, trade list, full metrics) and deterministic grid, block-bootstrap Monte Carlo, and walk-forward research.
- `ap-cli`: local-history `backtest`, `strategy list|show|validate|new|explain|promote`, and research-only `scan`, with `algopal.cli.v1` JSON envelopes.
- Criterion benches and a quant-parity/benchmark CI step; workspace license allow for `CDLA-Permissive-2.0`.

## 3. Quality metrics

- `ap-core` 82 tests; `ap-indicators` 79; `ap-strategy` 276; `ap-backtest` 110; `ap-cli` 101 (one ignored live Kraken smoke). Full workspace: **986 passed, 6 ignored live smokes**, including the final performance changes.
- Quant golden coverage: 295 indicators, 70 strategies, 70 backtests, 20 DSL cases, 6 research studies.
- DSL fuzz: 146,883,615 mutated v1/v2 inputs over 3,600 s, exit 0, no panic.
- Criterion smoke: SMA/EMA 20 over 3,000 bars ≈4.5 µs; RSI 14 ≈14 µs; 3,000-bar EMA backtest ≈22 ms; 1M bars ≈1.40 s release (D-023).
- `cargo deny check`: advisories ok, bans ok, licenses ok, sources ok after allowing `CDLA-Permissive-2.0` for `webpki-roots`; `cargo audit` reports only the allowed unmaintained `chrono` warning.
- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` are clean after the final changes.

## 4. Decisions made (D-NNN)

- **D-017:** correctly-rounded JSON float parsing (`serde_json` `float_roundtrip`, shortest-decimal Price/Qty, decimal text back to f64) fixed the eurusd ADX one-ULP tie.
- **D-018:** streaming ADX is causal from `2*period-1`; the batch keeps the reference's length-dependent short-series guard.
- **D-019:** strategy evaluation runs on reference defaults; unknown ids fail closed; T05 merged into T04.
- **D-020:** backtest/research math is f64 for bit-exact fixture parity and is RESEARCH_ONLY with no order/OMS path; execution money stays exact.
- **D-021:** DSL v1 uses `yaml-rust2`; one parser-specific YAML diagnostic compares by stable prefix.
- **D-022:** CLI `scan` is local-history strategy consensus, not the live quote-alert scanner.
- **D-023:** indicator snapshot uses Rayon for independent series and a scale-aware decimal fast path (≤12 fractional digits native, higher precision shortest-string); 1M backtest 1.35 s with all parity tests green.

## 5. Deviations from the plan

1. **Tick backtest** (`tick-backtest.ts`) is not ported. No tick-parity fixture exists in the frozen quant set; it is deferred.
2. **Research CLI `research wf|cpcv|optimize`** is not a separate noun. Walk-forward is available as `backtest --wf`; CPCV, PSR/DSR and random search remain deferred; the core grid/Monte Carlo/walk-forward functions exist.
3. **Event-driven `SimClock` / calendar-aware annualization** is not implemented; the backtester is the exact deterministic reference loop with timestamp CAGR. This is a fixed-mode Phase 4/5 item.
4. **Parameters are validated but not wired into signal evaluation** (reference behavior); corrected-mode parameter application remains future work.
5. **DSL v2 has no reference golden fixtures**; only v1 signal equivalence is parity-tested.
6. **22 snapshot/render fixtures** are Phase 4 TUI artifacts and are not claimed here.

## 6. Known issues and risks

- Phase 2's 24-hour soak is still running; Phase 2 remains unmerged and its gate is separate.
- Windows parallel link quirks (B-10) still require `CARGO_BUILD_JOBS=1` for full DuckDB-linked workspace tests.
- DSL v2 native constructs are behaviorally tested but not golden-parity tested.
- The deferred tick backtest, research CLI/CPCV/PSR/DSR, event-driven SimClock/calendar annualization, and parameter-wired corrected mode are real Phase 3 deliverables not implemented here; they are listed in §5 and should be scheduled or explicitly waived.

## 7. Needs from the human

1. Approve or reject the Phase 3 gate. All three ROADMAP exit criteria pass; the deferred deliverables in §5 need a decision.
2. The Phase 2 soak gate still needs approval after its 24 hours.
3. Do not merge `phase-3/quant-parity` or start Phase 4 until you approve the gate.

## 8. Next phase

Phase 4 (TUI v1) is the next planned phase. It should start only after the Phase 3 gate and the Phase 2 soak gate are approved.
