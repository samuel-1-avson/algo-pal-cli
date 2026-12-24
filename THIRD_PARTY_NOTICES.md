# Third-party notices

Algo Pal is distributed under `MIT OR Apache-2.0` (see `LICENSE`, `LICENSE-MIT`, `LICENSE-APACHE`).
This file records the third-party components the Rust workspace links against. It is generated from
`cargo metadata --locked`; copyright and full license texts for each crate ship inside its source
package and are enforced at gate time by `cargo deny check licenses` (`deny.toml`: allow-list
MIT, Apache-2.0, Apache-2.0 WITH LLVM-exception, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, Unicode-3.0, Unicode-DFS-2016, CDLA-Permissive-2.0, MPL-2.0, Unlicense, 0BSD, plus `deny.toml` exceptions).

## Direct Rust dependencies

| Crate | Version | License | Repository |
| --- | --- | --- | --- |
| `anyhow` | 1.0.105 | MIT OR Apache-2.0 | https://github.com/dtolnay/anyhow |
| `arrow` | 60.2.0 | Apache-2.0 | https://github.com/apache/arrow-rs |
| `async-trait` | 0.1.92 | MIT OR Apache-2.0 | https://github.com/dtolnay/async-trait |
| `backon` | 1.7.0 | Apache-2.0 | https://github.com/Xuanwo/backon |
| `blake3` | 1.8.9 | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | https://github.com/BLAKE3-team/BLAKE3 |
| `clap` | 4.6.10 | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `clap_complete` | 4.6.12 | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `crc32fast` | 1.5.6 | MIT OR Apache-2.0 | https://github.com/srijs/rust-crc32fast |
| `criterion` | 0.5.1 | Apache-2.0 OR MIT | https://github.com/bheisler/criterion.rs |
| `crossterm` | 0.29.0 | MIT | https://github.com/crossterm-rs/crossterm |
| `directories` | 6.0.0 | MIT OR Apache-2.0 | https://github.com/soc/directories-rs |
| `duckdb` | 1.20001.0 | MIT | https://github.com/duckdb/duckdb-rs |
| `figment` | 0.10.19 | MIT OR Apache-2.0 | https://github.com/SergioBenitez/Figment |
| `filedescriptor` | 0.8.3 | MIT | https://github.com/wezterm/wezterm |
| `flate2` | 1.1.11 | MIT OR Apache-2.0 | https://github.com/rust-lang/flate2-rs |
| `futures` | 0.3.34 | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `insta` | 1.49.0 | Apache-2.0 | https://github.com/mitsuhiko/insta |
| `jiff` | 0.2.46 | Unlicense OR MIT | https://github.com/BurntSushi/jiff |
| `notify-rust` | 4.19.0 | MIT OR Apache-2.0 | https://github.com/hoodie/notify-rust |
| `nucleo-matcher` | 0.3.1 | MPL-2.0 | https://github.com/helix-editor/nucleo |
| `num-traits` | 0.2.19 | MIT OR Apache-2.0 | https://github.com/rust-num/num-traits |
| `parquet` | 60.2.0 | Apache-2.0 | https://github.com/apache/arrow-rs |
| `proptest` | 1.12.0 | MIT OR Apache-2.0 | https://github.com/proptest-rs/proptest |
| `ratatui` | 0.30.2 | MIT | https://github.com/ratatui/ratatui |
| `rayon` | 1.12.0 | MIT OR Apache-2.0 | https://github.com/rayon-rs/rayon |
| `reqwest` | 0.12.28 | MIT OR Apache-2.0 | https://github.com/seanmonstar/reqwest |
| `rmcp` | 3.17.0 | Apache-2.0 | https://github.com/modelcontextprotocol/rust-sdk/ |
| `rusqlite` | 0.43.0 | MIT | https://github.com/rusqlite/rusqlite |
| `rust_decimal` | 1.43.0 | MIT | https://github.com/paupino/rust-decimal |
| `secrecy` | 0.10.3 | Apache-2.0 OR MIT | https://github.com/iqlusioninc/crates/tree/main/secrecy |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | https://github.com/serde-rs/serde |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 | https://github.com/serde-rs/json |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 | https://github.com/dtolnay/thiserror |
| `tokio` | 1.54.1 | MIT | https://github.com/tokio-rs/tokio |
| `tokio-tungstenite` | 0.30.0 | MIT | https://github.com/snapview/tokio-tungstenite |
| `toml` | 0.9.12+spec-1.1.0 | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `tracing` | 0.1.44 | MIT | https://github.com/tokio-rs/tracing |
| `tracing-appender` | 0.2.5 | MIT | https://github.com/tokio-rs/tracing |
| `tracing-subscriber` | 0.3.23 | MIT | https://github.com/tokio-rs/tracing |
| `ulid` | 1.2.1 | MIT | https://github.com/dylanhart/ulid-rs |
| `wiremock` | 0.6.5 | MIT/Apache-2.0 | https://github.com/LukeMathWalker/wiremock-rs |
| `yaml-rust2` | 0.8.1 | MIT OR Apache-2.0 | https://github.com/Ethiraric/yaml-rust2 |
| `zeroize` | 1.9.2 | Apache-2.0 OR MIT | https://github.com/RustCrypto/utils |

## Frozen market data

See `docs/DATA_LICENSING.md`: the frozen candle datasets under `fixtures/` carry their own provenance
and are not relicensed by Algo Pal's code license.

## Non-Rust reference code

`quant_os/` and the TypeScript reference tree remain in the repository as the frozen executable
specification; their dependencies are recorded in `pyproject.toml` and `package.json` and are not
shipped in the Algo Pal binary.
