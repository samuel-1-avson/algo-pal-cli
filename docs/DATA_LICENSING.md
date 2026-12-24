# Data Licensing and Market-Data Notes

This document describes what data is in this repository, where it came from, and what the project does and does not claim about third-party market data. It is a factual description of the tree as of 2026-12-23, not legal advice.

## Code license

Algo Pal's source code is dual-licensed under `MIT OR Apache-2.0`, Copyright (c) 2026 The Algo Pal Authors. See the root `LICENSE`, `LICENSE-MIT`, and `LICENSE-APACHE` files. The code license covers the repository's original source code and documentation. It does not grant rights in third-party market data, venue APIs, or trademarks.

Third-party Rust dependencies remain under their own licenses; `deny.toml` lists the SPDX licenses allowed in the dependency graph. The frozen Next.js reference and Python sidecar are part of this repository and covered by the same project license, but are historical reference code and are not part of the shipped binary.

## Recorded fixtures in this repository

### `fixtures/datasets/` — recorded candle snapshots

Five frozen JSON candle files plus `MANIFEST.json`, about 2.0 MB in total. They were recorded on 2026-12-05 by `scripts/record-datasets.ts` from public market-data endpoints, with no API key or vendor subscription:

| Dataset | Symbol | Provider | Timeframe | Bars | Source |
| --- | --- | --- | --- | --- | --- |
| `btc_1h.json` | BTC/USD | Hyperliquid | 1h | 3000 | `POST /info` `candleSnapshot` |
| `eth_15m.json` | ETH/USD | Hyperliquid | 15m | 3000 | `POST /info` `candleSnapshot` |
| `spy_1h.json` | SPY | Yahoo Finance | 1h | 2000 | chart v8 `/v8/finance/chart/SPY` |
| `eurusd_1h.json` | EUR/USD | Yahoo Finance | 1h | 3000 | chart v8 `/v8/finance/chart/EURUSD=X` |
| `paxg_1d.json` | PAXG/USD | Kraken | 1d | 720 | `GET /0/public/OHLC` |

Only closed bars are stored. SPY and EUR/USD session and weekend gaps are recorded as gaps, not filled. `MANIFEST.json` records each dataset's count, first and last timestamp, gap count, SHA-256, and provider. The datasets are frozen after recording; re-recording them is a decision recorded in `docs/rust-tui/PROGRESS.md`, not a routine operation.

These are small recorded market-data snapshots used for deterministic tests and parity in this repository. They are not a redistribution of a licensed vendor feed. Note that `spy_1h` and `eurusd_1h` were recorded from Yahoo Finance, whose runtime adapter is feature-gated behind `unofficial-sources` and off in default builds.

### `fixtures/golden/` — derived parity outputs

Exported from the frozen TypeScript reference at tag `web-reference-v0` (commit `1689d0f49b4ade94708b9fce824d31ac45e7e38c`) by `scripts/export-golden-fixtures.ts`. The exporter makes no network calls: inputs are `fixtures/datasets/*.json` plus synthetic cases in the script. The directory holds 506 files, about 17 MB, mostly deterministic gzip JSON (`.json.gz`) and small plain JSON files covering indicator outputs, indicator snapshots, strategy signals, YAML strategy DSL parse results, backtests, research studies, risk checks, CLI parser cases, and render snapshots. See `fixtures/golden/README.md` for layout and comparison rules.

These are derived test outputs, not a separate market-data feed. Where they are computed from the candle datasets they carry the same provenance and caveats as those datasets. They are the parity contract for the Rust port and are never edited by hand.

### `crates/ap-data/tests/fixtures/symbol_universe/` — recorded venue metadata

Four recorded metadata snapshots, about 1.3 MB in total, used offline by `scripts/gen_symbols.py` to generate the symbol tables in `crates/ap-data/src/tables.rs`:

- `hyperliquid_meta_and_asset_ctxs.json`
- `kraken_asset_pairs.json`
- `kraken_ticker.json`
- `coinbase_products_usd_online.json`

They were fetched from the venues' public endpoints; `scripts/gen_symbols.py --refresh` fetches them again. They are public venue metadata snapshots with the same caveats as the candle fixtures.

## Live market data fetched by connectors

The `algopal` binary contacts public market-data providers only when you run a command that requests data: `quote`, `candles`, `book`, `tape`, `live`, `data backfill`, `data warm`, `bots compare`, `tour` without `--offline`, a default streaming `tui` start, or a daemon started with `--live`. `doctor --online` asks Coinbase for the time, not for market data. [PRIVACY.md](PRIVACY.md#where-algo-pal-connects) names the servers. The providers in the source tree are:

- Hyperliquid mainnet and testnet (REST and WebSocket);
- Kraken public REST and WebSocket;
- Coinbase Exchange candles (REST), and live prices of symbols that only Coinbase has (WebSocket);
- Frankfurter (ECB) and open.er-api for FX reference rates; no command uses them yet;
- Yahoo Finance only when built with the `unofficial-sources` Cargo feature, which is off in default builds.

Macro calendar data comes from official ICS files supplied by the user; the repository ships no ICS files and never fetches the BLS feed.

Access to these endpoints is governed by each venue's own API terms and policies, and the person running an installation must comply with them. Those terms are not reproduced here and can change; check the venue's current terms before relying on or redistributing data. Venue terms may restrict redistribution, display, commercial use, or automated access of their market data.

`algopal mcp serve` gives recorded prices and stored price bars to a program that you let in with `algopal mcp clients grant`. Such a program usually sends what it reads to the company behind its language model. Whether the terms of a venue allow that is for you to check before you let a program in.

## What you must not do

- Do not describe the fixtures as a licensed vendor feed, and do not assume the `MIT OR Apache-2.0` code license grants any right to redistribute third-party market data.
- Do not ship licensed vendor data in this repository or in a fork or release. If you add data from a vendor under a subscription or license, keep it out of the tree, document its terms, and load it locally instead.
- Do not add new fixtures without recording their provenance the way `fixtures/datasets/MANIFEST.json` does (source provider, endpoint, symbol, timeframe, count, range, gaps, SHA-256).
- Do not use the fixtures or the binary in a way that violates a venue's terms.

## Exchange data rights

Algo Pal claims no ownership of, or sublicensable right to, third-party market data. The recorded public market-data snapshots in this repository are kept only as small frozen test inputs for deterministic tests and parity checks. No representation is made that these snapshots may be redistributed or reused for any purpose beyond running this repository's tests and parity checks, or that the project's dual license covers them. Market-data rights remain with the venues and their licensors, and terms differ between venues and over time.

If you plan to redistribute a fork, publish data derived from these snapshots, or use Algo Pal commercially, review the applicable venue terms yourself and take legal advice where needed. Data in this repository and data fetched at runtime are provided as-is, with no warranty of accuracy or completeness, and nothing in this project is investment advice.

## Trademarks

Hyperliquid, Kraken, Coinbase, Yahoo Finance, and other venue or provider names are trademarks of their respective owners. They are used only to identify data sources and are not granted by the project's license.
