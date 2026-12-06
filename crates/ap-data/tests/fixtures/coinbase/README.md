# Coinbase Exchange public-candle fixtures

Recorded **public** market data from Coinbase Exchange's unauthenticated
`GET https://api.exchange.coinbase.com/products/{product_id}/candles` endpoint.
No account, order, or private endpoint was called: every request below is
market data that anyone can fetch without credentials, and no API key, token,
or cookie appears in these files.

- **Auth:** none. No `CB-ACCESS-KEY`, no signature, no session cookie.
- **Headers sent:** the capture used `curl` with no custom headers; the adapter
  itself sends only `User-Agent: algopal/0.1`.
- **HTTP status:** `200 OK`, `Content-Type: application/json; charset=utf-8`
  for every capture. No redirect, no rate-limit response.
- **Stored verbatim:** each `candles_*.json` file is the raw response body,
  byte for byte. Nothing was reformatted, re-ordered, or trimmed.
- **`products_usd_online.json` is the one exception:** it is a filtered,
  pretty-printed excerpt of the `GET /products` response, keeping only the
  seven USD products the adapter maps. The entries are otherwise unchanged.
- **Use:** `crates/ap-data/tests/coinbase.rs` serves these bodies from
  `wiremock`; no default test opens a socket to the venue.
- **Approval:** D-016 in `docs/rust-tui/PROGRESS.md` approves Coinbase public
  candles as a **history seeder only**, never a quote source, trading venue, or
  order path.

## Response shape and row order

`GET /products/BTC-USD/candles?granularity={60|300|900|3600|21600|86400}&start=...&end=...`

- The body is a bare JSON array of rows: no envelope, no `error` field.
- Each row is exactly `[time, low, high, open, close, volume]`.
  `time` is epoch **seconds**; `low`, `high`, `open`, `close`, and `volume` are
  JSON **numbers** (not strings). There is no trade count: `trades` stays
  `None` in the normalized [`Bar`].
- Rows are **newest first** (descending `time`). Both files below confirm it.
  The adapter sorts ascending before returning.
- `start` and `end` are ISO 8601 / RFC 3339 and **both endpoints are
  inclusive** of a bar that opens exactly on them: a request with
  `start=00:00&end=06:00&granularity=3600` returns **seven** rows, `00:00`
  through `06:00`. The adapter therefore filters half-open `[start, end)`
  locally and treats the row opening at `end` as outside the request.
- The venue rejects a request whose span exceeds 300 aggregations:
  `start=2026-01-01T00:00Z&end=2026-01-13T13:00Z&granularity=3600` (301 h)
  returns `400` with
  `{"message":"granularity too small for the requested time range. Count of aggregations requested exceeds 300"}`.
  A 300 h span is accepted but returns 301 rows (both endpoints inclusive), so
  the adapter pages with `299 × granularity` windows to stay at or below 300
  rows per request.
- `granularity` must be one of `60, 300, 900, 3600, 21600, 86400`; there is no
  `14400` (4 h), which is why the adapter rejects `H4`.

## `candles_btc_usd_1h.json`

Request:
`GET /products/BTC-USD/candles?granularity=3600&start=2026-01-01T00:00:00Z&end=2026-01-01T06:00:00Z`

- Captured **2026-12-06T05:41:21Z** (UTC).
- 7 rows, descending: `06:00` first, `00:00` last. All seven bars were long
  closed at capture.
- Oldest row (`2026-01-01T00:00:00Z`, epoch `1767225600`):
  low `87456.1`, high `87699.01`, open `87497.95`, close `87650.01`,
  volume `266.25995143`.
- Newest row (`2026-01-01T06:00:00Z`, epoch `1767247200`):
  low `87460.25`, high `87536.03`, open `87534.02`, close `87493.28`,
  volume `115.26687976`.
- The tests freeze the clock at `2026-01-01T05:30:00Z`, so the `05:00` row is
  still forming and must be dropped, and the `06:00` row sits outside the
  half-open request.

## `candles_btc_usd_1m.json`

Request:
`GET /products/BTC-USD/candles?granularity=60&start=2026-12-05T23:00:00Z&end=2026-12-05T23:20:00Z`

- Captured **2026-12-06T05:40:38Z** (UTC).
- 21 rows, descending: `23:20` first, `23:00` last; the 60-second granularity
  reproduces the inclusive-end behaviour (20-minute span, 21 rows).
- Oldest row (`2026-12-05T23:00:00Z`, epoch `1796511600`):
  low `42659.39`, high `42898.29`, open `42833.53`, close `42829.63`,
  volume `63.13650123`.
- Newest row (`2026-12-05T23:20:00Z`, epoch `1796512800`):
  low `42707.43`, high `42814.39`, open `42752.44`, close `42738.94`,
  volume `31.07645222`.

## `products_usd_online.json`

Request: `GET /products` (full response is ~349 KiB; filtered here).

- Captured **2026-12-06, 05:39–05:41 UTC** in the same session as the candle
  captures; HTTP `200 OK`.
- Seven entries, sorted by `id`: `BNB-USD`, `BTC-USD`, `DOGE-USD`, `ETH-USD`,
  `PAXG-USD`, `SOL-USD`, `XRP-USD`. Each has `status: "online"`,
  `quote_currency: "USD"`, and `trading_disabled: false`.
- This is the evidence for `COINBASE_PRODUCTS` in `src/coinbase.rs`. Every
  internal crypto symbol the P2 registry serves from Kraken/Hyperliquid has a
  live Coinbase USD product; `EUR/USD` and `GBP/USD` do not, and are not in the
  map.
