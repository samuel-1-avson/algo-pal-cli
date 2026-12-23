# Algo Pal parser fuzzing (V-03)

Workspace-excluded `cargo-fuzz` crate for the data-parser, config, strategy
DSL, and IPC JSON-RPC envelope surfaces. Targets are deterministic, offline,
and never touch `$ALGOPAL_*` directories.

## Targets

| Target | Entry points (under `ap_data::fuzz_parsers` unless noted) | Seeded from |
| --- | --- | --- |
| `fuzz_hyperliquid` | `parse_hyperliquid_ws_frames` (single frame or newline-separated sequence), `parse_hyperliquid_meta_and_asset_ctxs_body`, `parse_hyperliquid_candles_body`, `parse_hyperliquid_l2_book_body` | `crates/ap-data/tests/fixtures/hyperliquid_ws/*.json` plus a two-frame candle sequence and the first seconds of an `l2` book; `hyperliquid_rest/*.json` (meta/candles trimmed to 3 entries) |
| `fuzz_kraken` | `parse_kraken_ws_frames` (single frame or newline-separated sequence), `parse_kraken_ticker_body`, `parse_kraken_depth_body`, `parse_kraken_ohlc_body` | `crates/ap-data/tests/fixtures/kraken_ws/*.json` including a snapshot+4-update book chain; `kraken_rest/*.json` (OHLC trimmed to 3 rows) |
| `fuzz_coinbase` | `parse_coinbase_ws_frame`, `parse_coinbase_candles_body` | `crates/ap-data/tests/fixtures/coinbase/candles_*.json`; the recorded ticker frame from `coinbase_ws.rs` tests |
| `fuzz_yahoo` | `parse_yahoo_chart_body` | `crates/ap-data/tests/fixtures/yahoo/*.json` |
| `fuzz_config_toml` | `ap_config::config::load_from(&AppPaths, Some(input), &BTreeMap::new())` | `TARGET_ARCHITECTURE.md` config excerpt plus valid/invalid TOML snippets from `ap-config` tests |
| `fuzz_strategy_dsl` | `ap_strategy::parse_and_validate_yaml_strategy(input)` | `fixtures/golden/dsl/inputs/*.yaml` (20 valid/invalid cases) |
| `fuzz_ipc_jsonrpc` | `ap_api::ipc::fuzz_parse_request_line(input)` | `crates/ap-api/tests/golden/*.request.json` plus versionless, bad-schema, and unknown-field frames |

Multi-line WebSocket inputs are split on `\n` and fed line-by-line through a
single parser instance so book/candle state machines see sequences; single-frame
inputs propagate parse errors. Byte inputs that are not UTF-8 are skipped.

## Running on this Windows host

```bash
source scripts/dev/cargo-env.sh >/dev/null 2>&1
export PATH=/c/Users/samue/.cargo/bin:$PATH
export RUSTUP_TOOLCHAIN=nightly
export CARGO_TARGET_DIR="$PWD/fuzz/target"
export CARGO_BUILD_JOBS=4   # reduce to 2 if cl.exe exits 0xc0000142
cargo +nightly fuzz run fuzz_hyperliquid -- -runs=100000
```

The `fuzz-parsers` feature on `ap-data` (implies `unofficial-sources`) and
`ap-api` enables the wrappers in `crates/ap-data/src/fuzz_parsers.rs` and
`ap_api::ipc::fuzz_parse_request_line`; normal workspace builds never enable
it. `cargo-fuzz` requires nightly; the first build compiles the DuckDB C++
library, so keep `fuzz/target` cached and never run `cargo clean`.
