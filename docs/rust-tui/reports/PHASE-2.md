# Phase 2 report: market data and history store

| Field | Value |
| --- | --- |
| Branch | `phase-2/market-data` |
| Commits | `510450c..9694635` (52 commits) |
| Dates | 2026-12-05 → 2026-12-06 |
| Result | **BLOCKED — implementation complete, two gate criteria blocked on human decisions** |

## 1. Exit criteria

| Criterion (ROADMAP §4) | Evidence (command + result) | Pass |
| --- | --- | --- |
| `algopal quote BTC ETH EURUSD --json` live with provenance | Real run at 2026-12-06T04:58Z returned Kraken bid/ask/last for `BTC/USD`, `ETH/USD`, `EUR/USD`, each with `provider: KRAKEN`, endpoint `/0/public`, `unofficial: false`, and `receivedAt`; JSON envelope `algopal.cli.v1` | ✅ |
| 24-hour soak on a live feed | Not run. H-06 asks whether to start a 24 h run and gate after it, accept a shorter documented soak, or skip it. No shorter soak was silently substituted | ❌ (H-06) |
| ≥2 years BTC/ETH 1h and 6 months BTC/ETH 1m stored | Blocked by source retention. A 2-year BTC 1h request returned 4,998 bars (Hyperliquid's recent window); direct Hyperliquid API for 2025-06 returned 0 bars; Kraken returned 0 for 2025-06 and 420 one-minute bars for one recent day. No data was fabricated or padded | ❌ (H-05) |
| Market-data adapters + normalized types + quality | `ap-data`: Hyperliquid REST/WS, Kraken REST/WS, FX, Yahoo (feature-gated), session calendars, bar builder, quality monitor, Parquet/DuckDB history, macro calendar. 268 tests passed | ✅ |
| CLI market commands | `quote`, `candles`, `book`, `data backfill`, and the new `calendar` command; 62 `ap-cli` tests passed; help lists all nouns | ✅ |
| Workspace checks | `cargo fmt --all --check`, `cargo clippy -p ap-data -p ap-cli --all-targets -- -D warnings` clean; full workspace re-run is pending at report time (serialized DuckDB build, B-10); last completed workspace run before T12/T13 was 402/402 | ⚠️ pending final run |

## 2. What was built

### `ap-data`

- Normalized `Tick`, `Trade`, `BookSnapshot`, `BookDelta`, `Bar`, `FeedHealth`, `MarketEvent`, `Capabilities`, and the object-safe `MarketDataSource` trait (`types.rs`, `source.rs`). Money and quantities are exact `Price`/`Qty`; instants are Unix-ms.
- Hyperliquid REST (`hyperliquid/rest.rs`): `candleSnapshot`, `l2Book`, `metaAndAssetCtxs`, funding/open interest, explicit coin map, closed-bar filtering, recorded public fixtures.
- Hyperliquid WebSocket (`hyperliquid/ws.rs`): `allMids`, `trades`, `l2Book`, `candle`; subscribe/unsubscribe frames, reconnect with capped jitter, REST book resync, recorded frames, local-server tests, live smoke.
- Kraken REST (`kraken/rest.rs`): Ticker, Depth, OHLC; explicit XBT/XDG/XXBTZUSD pair map fixing audit L3; recorded fixtures.
- Kraken WS v2 (`kraken/ws.rs`): ticker/book/trade; CRC32 checksum over top-10 levels (D-011), qty-removal, heartbeat deadline, resubscribe, local-server tests.
- FX reference rates (`fx.rs`): Frankfurter v2 primary, one-provider open.er-api fallback, GHS, stale last-known-good, exact `Money` conversion.
- Yahoo chart v8 (`yahoo.rs`, `unofficial-sources` feature off by default): explicit symbols, null/forming-row filtering, session-anchored aggregation, D-012 H4 policy, pacing/circuit breaker.
- Session calendars (`session.rs`): 12 canonical ids, IANA-zone half-open windows, DST/mismatch tests, separate NYSE/Fed 2026-27 tables, LSE/Xetra/JPX tables, early closes.
- Bar builder (`bar_builder.rs`): session-anchored OHLCV, closed-bar-only emission, no synthetic empty bars, streaming≡batch property over 12k deterministic trades.
- Quality monitor (`quality.rs`): staleness, expected closures, sequence gaps/resets, MAD outliers, cross-venue divergence, latency, documented score (D-013).
- History (`history.rs`): atomic partitioned Parquet writes, percent-encoded symbols, exact string decimals, DuckDB reads with `DISTINCT` and half-open ranges, paged backfill with rate spacing (D-014).
- Macro calendar (`macro_calendar.rs`, `calendar_overrides.toml`): real BEA ICS, local-only BLS parser, overrides, impact mapping, blackout windows (D-015).

### `ap-cli`

- Added the `calendar` noun and `--provider`/`--to` flags without changing unrelated commands.
- `quote` (explicit provider resolution, Kraken pacing, provenance), `candles` (limit/CSV/JSON), `book` (depth validation), `data backfill` (paged, Parquet append), `calendar` (BEA/BLS ICS + overrides).
- `main.rs` is `PHASE = 2` and builds a current-thread Tokio runtime only after parsing, so `--help`/`--version` start no runtime.

## 3. Quality metrics

- Tests: `ap-data` 268 passed, 4 ignored live smokes; `ap-cli` 62 passed, 1 ignored live quote smoke. Full workspace re-run was still building at report time; the last completed run before T12/T13 was 402/402.
- Fmt: `cargo fmt --all --check` clean.
- Clippy: `-D warnings` clean for `ap-data` and `ap-cli`.
- Live quote: actual Kraken response at 2026-12-06T04:58Z; no mocked output.
- History probe: 1,440 one-minute Hyperliquid bars for 2026-12-05; a 2-year 1h request returned only 4,998 recent bars. These are evidence of the retention limit, not substitutes for the gate.
- Parity fixtures: not applicable to Phase 2 adapters; golden quant parity remains Phase 3.

## 4. Decisions made (D-NNN)

| ID | Decision | Reason |
| --- | --- | --- |
| D-010 | `ap-data` is the normalization boundary; internally tagged `MarketEvent`; bars only when closed | Keeps venue schemas out of strategies and prevents forming bars from leaking |
| D-011 | Kraken v2 checksum: asks then bids, digits without decimal point, leading zeros stripped, trailing zeros preserved | The venue's own checksum/3,999 live frames; the brief variant failed |
| D-012 | Yahoo H4 only for 24/7 crypto and FX week; reject for session-bound instruments | A 2.5 h/3 h tail is not a 4 h bar; matches P2-venues §3.5 |
| D-013 | Quality score penalties: stale ≤50, gap 5 each ≤30, outlier 10 each ≤30, divergence 20, latency ≤10 | Computed, capped, comparable, testable |
| D-014 | History is append-only partitioned Parquet, exact decimals as UTF-8 strings, DuckDB reads with `hive_partitioning=false` + `DISTINCT` | Exactness without Decimal128 scale plumbing; safe duplicate appends |
| D-015 | Overrides are `[[event]]` rows by stable id; BEA auto, BLS local-only, FOMC/ECB/BoE manual | Simple, auditable; H-04 remains open for automated BLS |

## 5. Deviations from the plan

- **History retention (H-05).** The required 2 y/6 mo history cannot be produced by the implemented sources. Hyperliquid retains only its recent ~5,000 hourly bars (direct API returned 0 for 2025-06); Kraken's public OHLC does not serve old `since` windows and caps one-minute history; Yahoo 1m is 7 days. No fifth venue was added without approval.
- **24 h soak (H-06).** Not run in this turn; a wall-clock gate.
- **BLS (H-04).** BLS returns 403 to non-browser clients; the implementation supports a locally supplied official BLS ICS and overrides, with no bypass.
- **Yahoo** remains behind `unofficial-sources`, off by default; `ap-cli` does not yet forward the feature (B-11).
- **DuckDB host quirk (B-10).** Serialized linking is required for workspace tests on this Windows host.
- **D-015 schema** is simpler than the research proposal; documented as a decision.

## 6. Known issues and risks

| Issue | Impact | Proposed handling |
| --- | --- | --- |
| H-05 source retention | Phase 2 history criterion unsatisfied | Approve Coinbase public candles / Binance Vision CSV seeder, reduce scope, or provide files |
| H-06 soak | Phase 2 stability criterion unsatisfied | Start 24 h run and gate after it, or accept a shorter documented soak |
| H-04 BLS 403 | Automated BLS ingestion absent; FOMC/ECB/BoE need overrides | Decide browser/manual/alternative path |
| Yahoo only 1m/7d, 1h/730d; unofficial | Limited history; ToS restrictions | Keep feature off; use only where approved |
| B-08 8 Yahoo instruments unmapped | FTSE/DAX/etc. fail closed | Add after T08 calendars/holiday completion |
| B-09 LSE/Xetra 2026 holidays incomplete | Wrong windows for those markets | Complete before enabling those instruments |
| B-10 DuckDB parallel linking | Windows workspace test flakiness | `CARGO_BUILD_JOBS=1`; CI Linux unaffected |
| B-11 Yahoo CLI feature | Yahoo unavailable from CLI even when enabled | Add feature passthrough |

## 7. Needs from the human

1. **H-05:** approve a historical source/seeder (recommended: Coinbase Exchange public candles for seeding only), accept a reduced history scope, or provide files.
2. **H-06:** decide whether to start the 24-hour soak and gate after it, accept a shorter documented soak, or skip it.
3. **H-04:** decide the BLS access path; the current implementation is local-file-only.
4. Do **not** merge `phase-2/market-data` into `main` and do not start Phase 3 until the gate decisions are made.

## 8. Next phase

Phase 3 (quant core with golden parity) remains `todo`. Its draft board should be finalized only after the Phase 2 gate is closed; the data layer is otherwise ready for indicator and strategy work.

## Appendix: archived task board

See `docs/rust-tui/PROGRESS.md` §Phase 2 task board for the final P2-T00…T14 rows. T14 is `blocked` on H-05/H-06; all other P2 tasks are `done`.

## Gate evidence

- Live quote command and output are quoted in §1.
- Hyperliquid 2025-06 direct API: `{"type":"candleSnapshot","req":{"coin":"BTC","interval":"1h","startTime":1748736000000,"endTime":1751328000000}}` returned `bars 0`.
- Kraken 2025-06 1h backfill returned `count: 0`; Kraken one recent day 1m returned `count: 420`.
- Hyperliquid one day 1m returned `count: 1440`; a 2-year 1h request returned `count: 4998`.
- No data was synthesized, padded, or imported from an unapproved source.

