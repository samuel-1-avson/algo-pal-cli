# FX reference-rate fixtures

Recorded **public** responses from the two unauthenticated FX reference-rate
providers. These are reporting rates, not tradable quotes. No key, token,
account, cookie, or signature was used, and neither request can place an order.

- **Auth:** none. No `Authorization`, API key, cookie, or query token.
- **Headers sent:** `User-Agent: algopal/0.1` only.
- **Captured:** 2026-12-06, 00:05:30–00:05:34 UTC.
- **HTTP status:** `200 OK`, `Content-Type: application/json` for both.
- **Stored verbatim:** each file is the raw response body, byte for byte.
- **Use:** `crates/ap-data/tests/fx.rs` serves these bodies from `wiremock`;
  no test opens a socket to either provider. The `#[ignore]`d live smoke test
  is the only network path and never runs in the default suite.
- **Redistribution:** these files are test evidence for the recorded wire shape
  only. open.er-api's terms do **not** permit redistribution of its rates;
  nothing outside `crates/ap-data/tests/fixtures/fx/` may copy them.

## `frankfurter_v2_usd_eur_gbp_ghs.json`

Request:

```text
GET https://api.frankfurter.dev/v2/rates?base=USD&quotes=EUR,GBP,GHS
```

- `200 OK`; 192 bytes; SHA-256
  `c554bbc53d6e575669e01295ce10e931c4251242055a8146bf86de564077b6a2`.
- v2 response is an **array of per-pair rows**, not a `{date, rates}` object:
  `[{date, base, quote, rate}, ...]`.
- Recorded rows:
  - `EUR`, rate `0.9241`, date `2026-12-06`
  - `GBP`, rate `0.77059`, date `2026-12-06`
  - `GHS`, rate `11.8397`, date `2026-12-04`
- The GHS row is **two days older** than EUR/GBP in the same response. This is
  the evidence for per-pair `as_of` dates: a snapshot with one top-level date
  would misreport GHS.
- v2 covers GHS natively. The deprecated v1 endpoint only covers ECB
  currencies and silently drops `GHS`; that trap is why a missing requested
  quote must fail the primary instead of producing a partial map.
- Attribution: none required (appreciated). Frankfurter's blended rates are its
  own calculation; its upstream providers keep their own terms.

## `open_er_api_v6_latest_usd.json`

Request:

```text
GET https://open.er-api.com/v6/latest/USD
```

- `200 OK`; 2953 bytes; SHA-256
  `11e6432db6c2fb5430d7fa72891e563b63a88b2abd210888fb032460394b3b24`.
- `result` is `"success"`, `base_code` is `"USD"`.
- `time_last_update_unix` is `1796515351` (`2026-12-06T00:02:31Z`), the single
  daily timestamp the provider publishes; the adapter uses its UTC date
  (`2026-12-06`) as the `as_of` of every parsed pair.
- 166 rates are present. This fixture's requested quotes:
  - `EUR` = `0.923851`
  - `GBP` = `0.770806`
  - `GHS` = `11.894784`
- `time_next_update_utc` is `2026-12-07T00:05:01Z`.
- **Attribution required:** any UI or report showing these rates must display
  **"Rates By Exchange Rate API"** with a link to
  <https://www.exchangerate-api.com>. Caching is allowed; redistribution is
  not.
