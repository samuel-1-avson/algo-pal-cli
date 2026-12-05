# Hyperliquid REST fixtures

Recorded **public** market data from Hyperliquid's unauthenticated `POST /info`
endpoint. No account, user, order, or vault endpoint was called: every request
below is market data that anyone can fetch without credentials, and no API key,
signature, or wallet address appears in these files.

- **Endpoint:** `POST https://api.hyperliquid.xyz/info`
- **Headers sent:** `Content-Type: application/json` only (no auth, no cookies)
- **Captured:** 2026-12-05, 22:43 UTC
- **HTTP status:** `200 OK`, `Content-Type: application/json` for all three
- **Stored verbatim:** each file is the raw response body, byte for byte. Nothing
  was reformatted, re-ordered, or trimmed, so the files are evidence of the wire
  shape as much as test input.
- **Use:** `crates/ap-data/tests/hyperliquid_rest.rs` serves these bodies from
  `wiremock`; no test opens a socket to the venue.

## `candle_snapshot_btc_1h.json`

Request body:

```json
{"type":"candleSnapshot","req":{"coin":"BTC","interval":"1h","startTime":1795905686000,"endTime":1796510486000}}
```

`2026-11-28T22:41:26Z` (inclusive start) to `2026-12-05T22:41:26Z` (end), epoch
milliseconds.

- 169 elements. Keys: `t`, `T`, `s`, `i`, `o`, `c`, `h`, `l`, `v`, `n`.
- Prices and volume are strings, `t`/`T`/`n` are integers, timestamps are epoch
  milliseconds.
- The last element (`t = 1796508000000`) was **still forming** when captured
  (`t + 1h > endTime`), which is why the adapter must drop it; 168 bars are
  closed at the recorded `endTime`.

## `l2_book_btc.json`

Request body:

```json
{"type":"l2Book","coin":"BTC"}
```

- `{coin, time, levels}` with `levels = [bids, asks]`, 20 levels per side.
- Each level is `{px, sz, n}`: price and size as strings, `n` an integer.
- `time = 1796510597049` (epoch milliseconds), ~1.2 s after the candle capture.

## `meta_and_asset_ctxs.json`

Request body:

```json
{"type":"metaAndAssetCtxs"}
```

- A two-element array: `[meta, ctxs]`.
- `meta.universe` has 235 entries (`name`, `szDecimals`, `maxLeverage`, …) and
  `ctxs` has 235 entries, paired positionally: `ctxs[i]` belongs to
  `universe[i]`.
- Context keys: `funding`, `openInterest`, `prevDayPx`, `dayNtlVlm`, `premium`,
  `oraclePx`, `markPx`, `midPx`, `impactPxs`, `dayBaseVlm`.
- 56 contexts carry `null` for `premium`, `midPx`, and `impactPxs` (flat or
  delisted markets such as `MATIC`). Those nulls are the fixture's proof that a
  missing venue field must become `None`, never zero.
