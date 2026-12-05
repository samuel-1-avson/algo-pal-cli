# Kraken REST fixtures

Recorded **public** market data from Kraken Spot's unauthenticated
`GET https://api.kraken.com/0/public/{Ticker,Depth,OHLC,AssetPairs}`
endpoints. No account, order, ledger, or private endpoint was called: every
request below is market data that anyone can fetch without credentials, and no
API key, OTP, or signature appears in these files.

- **Auth:** none. No API key, no nonce, no `API-Sign` header, no cookies.
- **Headers sent:** `User-Agent: algopal/0.1` only.
- **Captured:** 2026-12-05, 23:28:38–23:28:40 UTC (epoch second `1796513318`).
- **HTTP status:** `200 OK`, `Content-Type: application/json` for all four.
- **Stored verbatim:** each file is the raw response body, byte for byte.
  Nothing was reformatted, re-ordered, or trimmed, so the files are evidence of
  the wire shape as much as test input.
- **Use:** `crates/ap-data/tests/kraken_rest.rs` serves these bodies from
  `wiremock`; no test opens a socket to the venue.
- **Source of the symbol table:** `crates/ap-data/src/symbols.rs` is checked
  against `asset_pairs.json`; it is never derived from a ticker string.

## `ticker_xbtusd.json`

Request: `GET /0/public/Ticker?pair=XBTUSD`

- `result` has one key, `XXBTZUSD` (the canonical `AssetPairs` key, **not** the
  request name `XBTUSD`).
- `a`/`b` are `[price, whole lot volume, lot volume]`; `c` is
  `[last price, lot volume]`. All values are JSON **strings**.
- Recorded values: ask `42560.10000`, bid `42560.00000`, last `42559.40000`,
  bid/ask lot volume `1.000`.
- `Ticker` carries **no timestamp field**; the adapter sets `venue_time: None`.

## `depth_xbtusd_count10.json`

Request: `GET /0/public/Depth?pair=XBTUSD&count=10`

- `result` key `XXBTZUSD` with `asks` and `bids`, 10 levels per side.
- Each row is `[price, volume, timestamp]`; price and volume are JSON strings
  and the timestamp is **epoch seconds** (`1796513318` on the best bid,
  `1796513319` on the best ask), the second-scale proof the adapter needs.
- Best bid `42557.80000` / `0.159`, best ask `42558.20000` / `0.367`.

## `ohlc_xbtusd_1h.json`

Request: `GET /0/public/OHLC?pair=XBTUSD&interval=60&since=1795303718`

`since` is epoch **seconds** (`2026-11-21T23:28:38Z`); the 1h interval is `60`.

- 336 rows. Each row is
  `[time, open, high, low, close, vwap, volume, count]`, `time` in epoch
  **seconds**, prices/volume JSON strings, `count` an integer.
- The `result` object also carries the scalar `last: 1796508000`; it is not a
  row and the adapter must skip it.
- First row opens `1795305600` (`2026-11-22T00:00:00Z`), open `60089.9`.
- Last row opens `1796511600` (`2026-12-05T23:00:00Z`) and was **still forming**
  at capture (`1796511600 + 3600 > 1796513318`), which is why the adapter must
  drop it. 335 rows are closed at the recorded instant.
- The newest closed row opens `1796508000` (`2026-12-05T22:00:00Z`), open
  `43619.3`, close `42842.0`, volume `305.19825019`, count `7371`.

## `asset_pairs.json`

Request:
`GET /0/public/AssetPairs?pair=XBTUSD,ETHUSD,EURUSD,GBPUSD,PAXGUSD,SOLUSD,BNBUSD,XRPUSD,XDGUSD`

- Nine result keys, one per requested pair. This is the evidence for the
  explicit map in `src/symbols.rs`:
  `XXBTZUSD` (`altname=XBTUSD`), `XETHZUSD` (`ETHUSD`), `SOLUSD`, `BNBUSD`,
  `XXRPZUSD` (`XRPUSD`), `XDGUSD` (Kraken's Dogecoin code is `XDG`, not `DOGE`),
  `ZEURZUSD` (`EURUSD`), `ZGBPZUSD` (`GBPUSD`), and `PAXGUSD` (no prefix at all).
- Every entry has `status=online`, a `wsname` slash pair (`XBT/USD`, `XDG/USD`,
  `PAXG/USD`, …), and pair/lot decimals the adapter does not guess at.
- `PAXGUSD` is the proof that `result_key` cannot be constructed from the
  request pair: it is not `ZPAXGZUSD`.
