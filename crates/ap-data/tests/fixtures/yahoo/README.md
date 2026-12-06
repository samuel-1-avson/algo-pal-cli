# Yahoo chart v8 fixtures

Recorded **public** responses from `GET /v8/finance/chart/{symbol}` on
`query1.finance.yahoo.com`. These are wire-shape evidence for
`crates/ap-data/src/yahoo.rs`; they are not tradable quotes and must not be
redistributed.

## Provenance

- **Auth:** none. No `Authorization` header, API key, cookie, crumb, or query
  token. The chart endpoint needs no authentication; the cookie/crumb dance
  belongs to the quote endpoints the adapter does not call.
- **User-Agent used for capture:** `algopal/0.1 (fixture-capture)`. The adapter
  itself sends the neutral `algopal/0.1`.
- **Captured:** 2026-12-06, 01:00:55–01:00:59 UTC (from each response's `date`
  header).
- **HTTP status:** `200 OK`, `Content-Type: application/json;charset=utf-8`.
- **Stored verbatim:** each `.json` file is the raw response body, byte for
  byte. The sibling `.headers` files are the recorded response headers
  (informational only; no credentials).
- **Use:** `crates/ap-data/tests/yahoo.rs` serves these bodies from `wiremock`;
  no test opens a socket to Yahoo. The `#[ignore]`d live smoke test is the only
  network path and never runs in the default suite.
- **Redistribution and terms:** Yahoo's terms of service prohibit automated
  collection of its data without permission and prohibit building a competing
  data feed from it. These files exist only as local test evidence for the wire
  shape; nothing outside `crates/ap-data/tests/fixtures/yahoo/` may copy them,
  and the adapter that consumes them stays behind the `unofficial-sources`
  Cargo feature (off by default). They are never a fill price when a licensed
  venue quote exists.

## Files

| File | Request | Status | Bytes | SHA-256 |
| --- | --- | --- | ---: | --- |
| `spy_1h_range_5d.json` | `GET /v8/finance/chart/SPY?interval=1h&range=5d&includePrePost=false&events=div%2Csplit` | 200 | 4820 | `9b495062ffec221145241fb079665f76a5ee3d8649bf1797bc8a8d2c8dbaaf39` |
| `btc_1h_range_5d.json` | `GET /v8/finance/chart/BTC-USD?interval=1h&range=5d&includePrePost=false&events=div%2Csplit` | 200 | 8635 | `ccf6a0b367ed20de6a1e85c692abba0ec09767d8d8984b4823cf17a955febba7` |
| `spy_1h_dst_2026.json` | `GET /v8/finance/chart/SPY?interval=1h&period1=1792972800&period2=1794268800&includePrePost=false&events=div%2Csplit` | 200 | 10266 | `456a7de1235945838320f22339dc812d57f4d2a702cd1aacd461b5b6d82e7049` |
| `spy_1d_range_1mo.json` | `GET /v8/finance/chart/SPY?interval=1d&range=1mo&includePrePost=false&events=div%2Csplit` | 200 | 3469 | `b88bfcdabe5a50f8ac8d2d216eefcb560d8970f8a008268c5029f6a32a0dc205` |

`period1=1792972800` is `2026-10-26T00:00:00Z`; `period2=1794268800` is
`2026-11-10T00:00:00Z`. The request covers the US fall-back on 2026-11-01.

## Recorded shape and quirks

### `spy_1h_range_5d.json`

- 36 timestamps from `2026-11-30T14:30Z` to `2026-12-04T21:00Z`; 7 hourly bars
  per session.
- The last timestamp (`1796418000`, `2026-12-04T21:00Z` = 16:00 ET) is Yahoo's
  **close marker**: OHLC all `728.0800170898438`, volume `0`. It opens exactly at
  the session close, so the adapter drops it instead of inventing a 16:00–17:00
  bar.
- Price values are JSON floats. The adapter converts each through its shortest
  round-trip decimal text (`731.8300170898438`) into `rust_decimal`; no `f64`
  price exists past the parse boundary.

### `btc_1h_range_5d.json`

- 99 timestamp slots from `2026-12-02T00:00Z` to `2026-12-06T01:00:52Z`.
- 4 rows have `null` for all of open/high/low/close/volume:
  `2026-12-05T21:00Z`, `22:00Z`, `23:00Z`, and `2026-12-06T01:00Z`. The adapter
  skips a row when any of the five is null; it never substitutes zero.
- The final row is stamped `2026-12-06T01:00:52Z`, not on a minute boundary,
  with volume `0`: a forming bar. At the recorded clock it fails
  `Bar::is_closed`, so it is dropped. It is also the reason the `00:00–04:00`
  UTC bucket is incomplete in the 4h tests.
- Volume `0` also appears on several closed early-hours bars (for example
  `2026-12-02T01:00Z`). Zero volume is preserved as `Qty::ZERO`; it is not a
  null.

### `spy_1h_dst_2026.json`

- 78 timestamps across 11 sessions plus the same kind of close marker on
  `2026-12-04T21:00Z`.
- **DST evidence:** the first bar of each session is `13:30Z` on 2026-10-26
  through 2026-10-30 (EDT, UTC−4) and `14:30Z` from 2026-11-02 onward (EST,
  UTC−5). The local open is `09:30 America/New_York` throughout.
- One row (`2026-11-05T17:30Z`, 13:30 ET) is `null`. It makes the first
  4h bucket of that session incomplete, which is exactly what
  `aggregate_session_4h` drops rather than emitting a short bar.
- The response contains a `2026-12-04T21:00Z` bar even though `period2` is
  `2026-11-10T00:00:00Z`. Yahoo can append the current bar outside the requested
  period, so the adapter applies the half-open `[start, end)` filter itself.

### `spy_1d_range_1mo.json`

- 21 daily bars from `2026-11-05T14:30Z` to `2026-12-04T14:30Z`; the open is the
  `09:30 America/New_York` session open, which is why daily bars pass the same
  session filter.

## Symbol observations

The adapter sends the explicit registry symbol and checks the echoed
`meta.symbol` against the mapped request symbol or its observed canonical alias.
During capture:

- `JPY=X` echoed `meta.symbol = "JPY=X"` (the research memo expected
  `USDJPY=X`; the recorded response is the authority, so both the request and
  canonical values in the table are `JPY=X`).
- `CHF=X` echoed `meta.symbol = "USDCHF=X"`, while `CAD=X` echoed `CAD=X`.
  The table records `USDCHF=X` as the canonical alias for `USD/CHF`.
- `^GSPC`, `^NDX`, `^VIX`, `GC=F`, `CL=F`, `SI=F`, `AAPL`, `NVDA`, `QQQ`,
  `ETH-USD`, `SOL-USD`, `AUDUSD=X`, `GBPUSD=X`, `EURUSD=X`, `EURGBP=X`, and
  `GBPJPY=X` echoed their request symbol.

A mismatch between `meta.symbol` and the table fails closed with
`DataError::Protocol` rather than accepting a different instrument.
