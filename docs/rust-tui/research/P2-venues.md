# P2 Venue APIs (pinned)

**Task:** P2-T00. Research output for Phase 2 (`phase-2/market-data`).
**Status:** pinned. These are the endpoints, payloads and limits Phase 2 codes against.
**Access date:** 2026-12-05 (UTC). Documentation pages were fetched in full on that date unless marked † in §8;
every live probe in [§7](#7-live-probe-log-2026-12-05) was executed against the public endpoint named.

**Rules this note follows**

- Public documentation and public, unauthenticated endpoints only. No API keys, no accounts, no signed requests.
- Every claim has a source link in [§8 Sources](#8-sources). Where a page could not be fetched, that is stated.
- Nothing here is a licence to redistribute data. See [§3.6](#36-terms-and-why-it-stays-behind-unofficial-sources) and
  [`agent-kit/skills/algopal-safety/SKILL.md`](../../../agent-kit/skills/algopal-safety/SKILL.md) §8.

**Out of scope:** macro-calendar sources (BLS/BEA/Fed/ECB/BoE schedules). `PROGRESS.md` lists them under P2-T00, but
this brief scopes four market-data venues. Recorded as an open issue in [§9](#9-open-issues-and-unverified-items).

---

## 0. Summary

| Venue | Transport | Public endpoints | Auth | Prod / testnet | Pinned limit (per IP unless stated) | Reference impl. |
| --- | --- | --- | --- | --- | --- | --- |
| **Hyperliquid** | REST `POST /info` + WS | `allMids`, `l2Book`, `candleSnapshot`, `metaAndAssetCtxs`, `fundingHistory`, `predictedFundings`, `recentTrades`, `meta` | none | prod `api.hyperliquid.xyz` · testnet `api.hyperliquid-testnet.xyz` | 1200 weight/min; `l2Book`/`allMids` = 2, other `info` = 20; `candleSnapshot` = 20 + per 60 bars returned | REST only, mainnet only, `f64` parsing |
| **Kraken** | REST `/0/public/*` + WS v2 | `Ticker`, `Depth`, `OHLC`, `AssetPairs`; WS `ticker`, `book`, `trade` | none | prod only; **no self-service spot testnet** (Spot UAT on request) | public REST ≈1 req/s safe, IP-based (+ per pair for Trades/OHLC) | REST only, fuzzy symbol match (audit L3) |
| **Yahoo Finance** | REST chart v8 | `GET /v8/finance/chart/{symbol}` | none (cookie/crumb **not** needed on chart) | prod only, no testnet | undocumented; ~2 req/s safe; 429 (and a reported 999) on abuse | REST only; 4h aggregation ignores sessions (audit L2) |
| **Frankfurter** | REST | `GET /v2/rates`, `/v2/rate/{base}/{quote}`, `/v2/currencies` | none | prod only | no quotas; abuse rate-limiting only | uses deprecated v1 host/params |
| **open.er-api** | REST | `GET /v6/latest/{base}` | none | prod only | 429 → 20-minute block; data refreshes once/24 h | merged into the same snapshot as Frankfurter |

Timestamp units differ per venue and are the most common source of silent bugs: Hyperliquid is **epoch ms**,
Kraken REST and Yahoo are **epoch seconds**, Kraken WS v2 is **RFC3339**, FX is **date-only**.
Normalize to `i64` epoch milliseconds at the adapter boundary.

---

## 1. Hyperliquid

Primary crypto venue: USDC-settled perpetuals, 24/7. Market data is fully public; only `exchange` (order placement)
needs signing, and Phase 2 never calls it.

### 1.1 Networks and base URLs

| Environment | REST | WebSocket | Source |
| --- | --- | --- | --- |
| Mainnet | `https://api.hyperliquid.xyz/info` | `wss://api.hyperliquid.xyz/ws` | [H7], [H4] |
| Testnet | `https://api.hyperliquid-testnet.xyz/info` | `wss://api.hyperliquid-testnet.xyz/ws` | [H7], [H4] |

> "All example API calls use the mainnet url (`https://api.hyperliquid.xyz`), but you can make the same requests
> against testnet using the corresponding url (`https://api.hyperliquid-testnet.xyz`)." — [H7]

Base URL must be a config enum, not a string constant, and a unit test must assert that
`Venue::HyperliquidTestnet` resolves to a host containing `-testnet` (safety skill §1.2).

### 1.2 REST `POST /info` — request catalogue

All requests: `POST`, `Content-Type: application/json`, no auth, no query string. The request body's `type` field
selects the response schema.

| ID | `type` | Request body | Response (top level) | Weight | Source |
| --- | --- | --- | --- | --- | --- |
| HL-1 | `allMids` | `{"type":"allMids"}` (optional `"dex"`) | `{"BTC":"43736.5","ETH":"..."}` — coin → mid price as **string** | 2 | [H1], [H3] |
| HL-2 | `l2Book` | `{"type":"l2Book","coin":"BTC"}` + optional `nSigFigs` (2,3,4,5,null), `mantissa` (1,2,5; only with `nSigFigs=5`) | `{coin, time, levels:[[{px,sz,n}...],[{px,sz,n}...]]}` — `levels[0]` bids, `levels[1]` asks, **max 20 levels per side** | 2 | [H1], [H3] |
| HL-3 | `candleSnapshot` | `{"type":"candleSnapshot","req":{"coin":"BTC","interval":"1h","startTime":<ms>,"endTime":<ms>}}` | `[{t,T,s,i,o,c,h,l,v,n}, ...]` | 20 + extra per 60 bars | [H1], [H3] |
| HL-4 | `metaAndAssetCtxs` | `{"type":"metaAndAssetCtxs"}` (optional `"dex"`) | `[meta, ctxs]`: `meta.universe[] = {name, szDecimals, maxLeverage, ...}`, `ctxs[] = {funding, openInterest, prevDayPx, dayNtlVlm, premium, oraclePx, markPx, midPx, impactPxs, dayBaseVlm?}` | 20 | [H2], [H3] |
| HL-5 | `fundingHistory` | `{"type":"fundingHistory","coin":"ETH","startTime":<ms>,"endTime":<ms>}` | `[{coin, fundingRate, premium, time}]` | 20 + extra per 20 items | [H2], [H3] |
| HL-6 | `predictedFundings` | `{"type":"predictedFundings"}` | `[[coin, [[venue, {fundingRate, nextFundingTime}], ...]], ...]`; **first perp dex only** | 20 | [H2], [H3] |
| HL-7 | `recentTrades` | `{"type":"recentTrades","coin":"BTC"}` | `[{coin, side, px, sz, time, hash, tid, users}]` (10 items observed) | 20 + extra per 20 items | [H1], [H3] |
| HL-8 | `meta` | `{"type":"meta"}` | `{universe:[...], marginTables:[...]}` | 20 | [H2], [H3] |

Notes that matter for the adapter:

- **`metaAndAssetCtxs` is positional.** `ctxs[i]` belongs to `universe[i]`. Validate `universe.len() == ctxs.len()`,
  build a `name → index` map, and fail closed if a requested coin is absent. Do not zip blindly.
- **`candleSnapshot` returns at most the most recent 5000 candles** [H1]. Combined with the 500-element pagination
  note for range queries [H1], long backfills must page backwards with `endTime = oldest_returned_t - 1`.
- Supported intervals: `1m, 3m, 5m, 15m, 30m, 1h, 2h, 4h, 8h, 12h, 1d, 3d, 1w, 1M` [H1]. `4h` is native, so no
  aggregation is needed (unlike Yahoo).
- `predictedFundings` is the forward-looking funding signal (next funding time per venue); `fundingHistory` is the
  realised series. Algo Pal only needs `funding` from `metaAndAssetCtxs` for live display and `fundingHistory` for
  backtest cost models. Funding is paid **hourly** at 1/8 of the computed 8-hour rate, capped at 0.5%/hour [H9].
- `openInterest` is base units (coin), not USD. Multiply by `oraclePx` for a funding-consistent notional — the venue
  itself uses the spot oracle price, not the mark price, for funding payments [H9]. Document whichever price the UI
  uses, because the two differ.

### 1.3 Response shapes (verbatim field names)

`allMids` [H1]:

```json
{ "APE": "4.33245", "ARB": "1.21695" }
```

`l2Book` [H1] — `n` is the number of orders resting at that level:

```json
{
  "coin": "BTC",
  "time": 1754450974231,
  "levels": [
    [{ "px": "113377.0", "sz": "7.6699", "n": 17 }, { "px": "113376.0", "sz": "4.13714", "n": 8 }],
    [{ "px": "113397.0", "sz": "0.11543", "n": 3 }]
  ]
}
```

`candleSnapshot` [H1] — `t` = open time ms, `T` = close time ms, `n` = trade count, `v` = base volume:

```json
[{ "t": 1681923600000, "T": 1681924499999, "s": "BTC", "i": "15m",
   "o": "29295.0", "c": "29258.0", "h": "29309.0", "l": "29250.0", "v": "0.98639", "n": 189 }]
```

`metaAndAssetCtxs` [H2] — first element is metadata, second is the context array:

```json
[
  { "universe": [{ "name": "BTC", "szDecimals": 5, "maxLeverage": 50 }], "marginTables": [[50, {...}]] },
  [{ "funding": "0.0000125", "openInterest": "688.11", "prevDayPx": "15.322", "dayNtlVlm": "1169046.29",
     "premium": "0.00031774", "oraclePx": "14.32", "markPx": "14.3161", "midPx": "14.314",
     "impactPxs": ["14.3047", "14.3444"] }]
]
```

### 1.4 WebSocket

URLs: `wss://api.hyperliquid.xyz/ws` (mainnet), `wss://api.hyperliquid-testnet.xyz/ws` (testnet) [H4].

**Envelope.** Every server message is `{"channel": "<name>", "data": <payload>}`. Successful subscriptions are
acknowledged with `{"channel":"subscriptionResponse","data":{"method":"subscribe","subscription":{...}}}` [H4], [H5].

**Subscribe / unsubscribe.** The subscription object is identical in both directions; only `method` changes [H5].

| Feed | Subscribe payload | Server `channel` | `data` shape |
| --- | --- | --- | --- |
| `allMids` | `{"method":"subscribe","subscription":{"type":"allMids"}}` (optional `"dex"`) | `allMids` | `{"mids":{"BTC":"43736.5",...}}` |
| `trades` | `{"method":"subscribe","subscription":{"type":"trades","coin":"BTC"}}` | `trades` | `WsTrade[]` |
| `l2Book` | `{"method":"subscribe","subscription":{"type":"l2Book","coin":"BTC"}}` (+ optional `nSigFigs`, `mantissa`) | `l2Book` | `WsBook` |
| `candle` | `{"method":"subscribe","subscription":{"type":"candle","coin":"BTC","interval":"1h"}}` | `candle` | `Candle[]` |

Unsubscribe: `{"method":"unsubscribe","subscription":{ ...same object... }}` [H5].

Message shapes [H5]:

```ts
interface WsTrade { coin: string; side: string; px: string; sz: string; hash: string;
                    time: number; tid: number; users: [string, string] }

interface WsBook  { coin: string; levels: [WsLevel[], WsLevel[]]; time: number }
interface WsLevel { px: string; sz: string; n: number }

interface Candle  { t: number; T: number; s: string; i: string; o: string; c: string;
                    h: string; l: string; v: string; n: number }
```

`WsBook` is a **snapshot feed pushed on each block that is at least 0.5 s after the previous push** — not a delta
stream [H5]. That is the right trade-off for v1: no sequence-number bookkeeping, one message replaces the book.
`tid` is a 50-bit hash of `(buyer_oid, seller_oid)`; for a globally unique trade id use `(block_time, coin, tid)` [H5].

**Deprecations and newer channels (as of 2026-12-05).** `allMids` is marked *"deprecated, use `fastAssetCtxs`"* and
`allDexsAssetCtxs` is deprecated in favour of `pac` [H5]. A newer `l2` channel streams a `WsBook` snapshot followed by
incremental diffs (`WsL2Diff`, optionally base64 + raw-DEFLATE compressed) [H5]. Decision for P2-T03: implement
`l2Book` + `trades` + `candle` + `allMids` as briefed, isolate the channel names behind one enum, and add
`fastAssetCtxs`/`l2` as a follow-up if the deprecation lands. Do **not** build on `allMids` for anything but mid-price
display, because its replacement changes the payload shape.

**Heartbeats.** The server closes any connection that has not sent a message in 60 seconds; send `{"method":"ping"}`
and expect `{"channel":"pong"}` [H6]. Send a ping every 30 s unconditionally — simpler than reasoning about which
channels are quiet.

### 1.5 Timestamps, precision, symbol naming

- **All timestamps are epoch milliseconds**: `t`, `T`, `time`, `startTime`, `endTime` [H1], [H2]. Verified live:
  `l2Book.time = 1796508811627`, `candleSnapshot.t = 1796400000000`.
- **Prices and sizes are JSON strings**, never floats. Parse with `rust_decimal::Decimal::from_str`. `n`, `tid`,
  `time` are integers.
- **Tick/lot rules** [H8]: prices allow up to 5 significant figures but no more than `MAX_DECIMALS - szDecimals`
  decimals (`MAX_DECIMALS` = 6 for perps, 8 for spot); integer prices are always allowed. Sizes round to
  `szDecimals`. This is a *validation* rule for our own order prices, and a *rounding* rule for display.
- **Coin naming** [H1]: perps use the `meta.universe[].name` (e.g. `BTC`); spot uses `PURR/USDC` or `@<index>`;
  HIP-3 builder perps are prefixed with the dex name (`xyz:XYZ100`). Phase 2 uses perps only, so the registry's
  `providerSymbol` (`BTC`, `ETH`, …) is correct — but assert membership in `meta.universe` at startup and reject
  anything else.

### 1.6 Rate limits

Per IP address [H3]:

- REST requests share an aggregate **1200 weight per minute**.
- `l2Book`, `allMids`, `clearinghouseState`, `orderStatus`, `spotClearinghouseState`, `exchangeStatus`: **weight 2**.
- All other documented `info` requests: **weight 20**.
- `candleSnapshot`: 20 **plus** an additional weight per 60 items returned. `fundingHistory` / `recentTrades`: 20
  plus per 20 items returned. The docs state the *basis* but not the increment.
- WebSocket: max **10 connections**, **30 new connections/minute**, **1000 subscriptions**, **2000 messages sent/minute**
  across all connections, **100 simultaneous in-flight posts**.

Budget implication: **if** the per-60-bar increment is 1 (the docs do not state it), a 3000-bar `candleSnapshot` costs
~70 weight, so ~17 such calls per minute would exhaust the IP budget. Treat that as an upper bound on call rate and
measure the actual `429` point before relying on it. Backfills must be sequential with a token bucket (`governor`) and
at least 20% headroom, because the same IP also serves `l2Book` refreshes. Weight-2 endpoints can be polled at 1 Hz
(120 weight/min) with a wide margin.

### 1.7 Reconnect and REST resync

Official guidance is thin and explicit about the failure mode:

> "all automated users should handle disconnects from the server side and gracefully reconnect. Disconnection from API
> servers may happen periodically and without announcement. Missed data during the reconnect will be present in the
> snapshot ack on reconnect. Users can also manually query any missed data using the corresponding info request." — [H4]

Pinned procedure for P2-T03:

1. Detect death by heartbeat timeout (no `pong` within 10 s) **and** by read error; do not rely on TCP close alone.
2. Reconnect with exponential backoff + full jitter: base 500 ms, factor 2, cap 30 s, unlimited retries, reset on a
   successful `subscriptionResponse`. Log every attempt with the reason.
3. On connect: re-send all subscriptions from a local registry (the server does not restore them), then wait for the
   first message of each stateful channel.
4. Resync state with REST before publishing:
   - book → `POST /info {"type":"l2Book","coin":...}`; replace the local book with the snapshot and **discard any WS
     book message whose `time` is older than the snapshot `time`**. `l2Book` WS carries `time`, so this is decidable.
   - candles → `candleSnapshot` from `last_closed_bar_open + interval` to now; drop the last (forming) element.
   - tape → `recentTrades` (10 trades) to detect a gap; if the last known `tid` is not in the returned window, mark
     the gap in `FeedHealth` rather than fabricating trades.
5. Emit `FeedHealth::Reconnecting` while down and `LIVE` only after step 4 completes; a feed that reconnects but has
   not resynced is `STALE`, not `LIVE`.

### 1.8 What the reference implementation does

| Aspect | Reference (`lib/market/providers.ts`) | Verdict |
| --- | --- | --- |
| REST paths and `type` names | `POST https://api.hyperliquid.xyz/info` with `metaAndAssetCtxs`, `l2Book`, `candleSnapshot` | **matches** |
| `candleSnapshot` request | `req:{coin, interval, startTime, endTime}` with `endTime = Date.now()` | matches shape, but includes the **forming bar** (audit finding #3) |
| `l2Book` | `{type:"l2Book", coin}` then `slice(0,12)` levels | matches; truncation is a display choice, fine |
| Number parsing | `Number(...)` everywhere | **differs** — f64 for prices violates golden rule 3 |
| Transport | REST polling only, 2.5–10 s caches | **differs** — Phase 2 is streaming-first |
| Network | mainnet hardcoded | **differs** — needs a prod/testnet enum |
| Funding / OI | reads `ctx.funding`, `ctx.openInterest` from `metaAndAssetCtxs` | **matches** |
| Error handling | returns `null`/`DISCONNECTED` instead of synthesizing data | **matches** (keep this behaviour) |
| Rate limits | none | **differs** — no weight budget, no backoff |

---

## 2. Kraken

Spot venue used for EUR/USD, GBP/USD and PAXG/USD. Public market data needs no key.

### 2.1 Networks, environments and the paper/testnet limitation

| Environment | REST | WebSocket v2 | Source |
| --- | --- | --- | --- |
| Production | `https://api.kraken.com/0/public/...` (OpenAPI server `https://api.kraken.com/0`) | `wss://ws.kraken.com/v2` public, `wss://ws-auth.kraken.com/v2` private | [K1], [K7] |
| Beta API | — | `wss://beta-ws.kraken.com/v2` | [K7] |
| Spot UAT / sandbox | separate base URL, provisioned on request | — | [K12], [K13] |
| Futures demo | `https://demo-futures.kraken.com` (different product) | `wss://demo-futures.kraken.com/ws/v1` | [K12] |

**The limitation, stated plainly:** Kraken Spot has **no public, self-service testnet**. The exchange overview lists
the Spot sandbox as *"UAT available on request via Account Manager"* [K12], and the quickstart repeats *"Spot UAT is
available on request"* [K13]. The beta WebSocket is **not** a testnet — it runs on the production trading engine with
beta API software [K7]. Only Derivatives (Futures) has a self-service demo, and that is a different product with
different symbols and a different API [K12].

Consequences for Algo Pal:

- Kraken market data is read from **production**. There is no parallel testnet feed to validate against.
- Paper execution for Kraken instruments is **our own simulation** (`ap-oms` paper venue), filled against production
  public quotes. No Kraken credentials exist in Phase 2, and none are needed.
- Do not add a "Kraken testnet" config value. There isn't one. Record this in `PROGRESS.md` as a decision if a reviewer
  asks why Kraken has no sandbox switch.

### 2.2 Symbol conventions — the audit-L3 fix

Kraken is the venue where symbol handling actually bites. Three different names exist for the same market:

| Layer | Example (EUR/USD) | Example (PAXG/USD) | Rule |
| --- | --- | --- | --- |
| REST request `pair=` | `EURUSD` (`altname`) | `PAXGUSD` | case-insensitive; comma-separated list allowed |
| REST response key | `ZEURZUSD` (internal) | `PAXGUSD` | `X`-prefixed assets, `Z`-prefixed fiat, concatenated |
| WS v1 `wsname` | `EUR/USD` | `PAXG/USD` | slash-separated; BTC is `XBT` here (`XBT/USD`) |
| WS v2 `symbol` | `EUR/USD` | `PAXG/USD` | **BTC, not XBT** |

Evidence: `GET /0/public/AssetPairs?pair=EURUSD` returns key `ZEURZUSD` with `altname=EURUSD`, `wsname=EUR/USD`,
`base=ZEUR`, `quote=ZUSD`; `?pair=PAXGUSD` returns key `PAXGUSD` with `altname=PAXGUSD`, `wsname=PAXG/USD`,
`base=PAXG`, `quote=ZUSD`, `pair_decimals=2`, `lot_decimals=8`, `status=online` (probe 2026-12-05, [K4]).
WebSocket v2 switched from `XBT` to `BTC`: *"we are using `BTC` instead of `XBT` for bitcoin in v2"* [K7].

Pinned internal map (explicit, never fuzzy — fixes audit **L3**):

| Registry symbol | Kraken REST `pair` | REST result key | WS v2 `symbol` | Notes |
| --- | --- | --- | --- | --- |
| `EUR/USD` | `EURUSD` | `ZEURZUSD` | `EUR/USD` | FX pair, 24/5 underlying, Kraken quotes 24/7 |
| `GBP/USD` | `GBPUSD` | `ZGBPZUSD` | `GBP/USD` | same |
| `PAXG/USD` | `PAXGUSD` | `PAXGUSD` | `PAXG/USD` | tokenised gold; `pair_decimals=2`, `lot_decimals=8` |

Implementation rules:

1. Resolve the map **once at startup** from `GET /0/public/AssetPairs`, matching `altname` (case-insensitive) exactly,
   then store `(rest_pair, result_key, ws_symbol, pair_decimals, lot_decimals)`.
2. Require exactly one match; zero or multiple matches is a hard error that disables the venue. Never fall back to
   `contains()` or prefix heuristics.
3. Treat the response object key as opaque. Do not derive it from the request pair: `PAXGUSD` is not `ZPAXGZUSD`.
4. Validate returned decimals against the registry's `tickSize`/`lotSize`; a mismatch is a config error, not a
   rounding opportunity.

Optional simplification: Kraken added an `assetVersion=1` query parameter that makes REST return display names —
`BTC/USD`-style pair keys and `BTC`/`USD` asset keys — while `altname`/`wsname` are unchanged [K1], [K2], [K3].
It is currently the only supported value and is documented as a display-name switch. Phase 2 may adopt it to avoid
`Z`/`X` parsing entirely, but the explicit map above is still required for WS v2 and for `AssetPairs` bootstrapping.

### 2.3 REST endpoints

Base: `https://api.kraken.com/0`. All are `GET`, public, no auth. Response envelope is always
`{"error": [], "result": {...}}` — **check `error` first**; HTTP 200 with a non-empty `error` array is a normal
failure mode.

| ID | Endpoint | Query parameters | Response | Limits | Source |
| --- | --- | --- | --- | --- | --- |
| KR-1 | `GET /public/Ticker` | `pair` (optional; comma list; blank = all), `assetVersion`, `asset_class` | `result{pair:{a,b,c,v,p,t,l,h,o}}` | public IP-based | [K1], [K6] |
| KR-2 | `GET /public/Depth` | `pair` (required), `count` 1–500 (default 100), `assetVersion`, `asset_class` | `result{pair:{asks:[[px,vol,ts]], bids:[[px,vol,ts]]}}` | public IP-based | [K2], [K6] |
| KR-3 | `GET /public/OHLC` | `pair` (required), `interval` ∈ {1,5,15,30,60,240,1440,10080,21600}, `since` (unix s), `assetVersion`, `asset_class` | `result{pair:[[time,o,h,l,c,vwap,volume,count]], last}` | public IP **and per pair** | [K3], [K6] |
| KR-4 | `GET /public/AssetPairs` | `pair`, `assetVersion`, `asset_class` | `result{KEY:{altname, wsname, base, quote, pair_decimals, lot_decimals, status, ...}}` | public IP-based | [K4], [K6] |

`Ticker` fields [K1]: `a` ask `[price, whole lot volume, lot volume]`, `b` bid same, `c` last trade
`[price, lot volume]`, `v` volume `[today, 24h]`, `p` VWAP `[today, 24h]`, `t` trade count `[today, 24h]`,
`l`/`h` low/high `[today, 24h]`, `o` **today's opening price (midnight UTC)**. There is no explicit 24 h change field;
the reference computes `c[0] - o`, which is "change since midnight UTC", not 24 h. Label it accordingly.

`Depth` rows are `[price, volume, timestamp]` with **timestamp in unix seconds** [K2]. `count` caps each side.

`OHLC` rows are `[time, open, high, low, close, vwap, volume, count]`, `time` in **unix seconds** [K3]. Two rules are
easy to get wrong and are documented explicitly:

- The **last entry is the current, not-yet-committed interval** and is always present, regardless of `since` [K3].
  Drop it before emitting a closed bar. This is exactly the class of bug audit finding #3 describes.
- Only the **most recent 720 committed entries plus the current one (≤721)** are available; older data cannot be
  retrieved regardless of `since` [K3]. A longer history must be accumulated locally — which is what `ap-store`
  (Parquet) is for. Also: an interval with no trades is returned with `count: 0`, OHLC equal to the previous close,
  and `vwap`/`volume` 0 [K3]; that is a real bar, not a gap.

Polling pattern: pass the previous response's `result.last` unchanged as `since`; the next response repeats that entry
and returns everything newer [K3].

### 2.4 WebSocket v2

URL: `wss://ws.kraken.com/v2` (public). All messages are JSON objects. Request/response use
`{"method": "...", "params": {...}}` / `{"method": "...", "result": {...}, "success": bool, "time_in": RFC3339,
"time_out": RFC3339}`; data messages use `{"channel": "...", "type": "snapshot"|"update", "data": [...]}` [K7].

| Channel | Subscribe payload | Snapshot | Update |
| --- | --- | --- | --- |
| `ticker` | `{"method":"subscribe","params":{"channel":"ticker","symbol":["PAXG/USD"],"event_trigger":"trades","snapshot":true}}` | `data:[{symbol,bid,bid_qty,ask,ask_qty,last,volume,vwap,low,high,change,change_pct,timestamp}]` | same schema |
| `book` | `{"method":"subscribe","params":{"channel":"book","symbol":["PAXG/USD"],"depth":10,"snapshot":true}}` | `data:[{symbol,bids:[{price,qty}],asks:[{price,qty}],checksum,timestamp}]` | `data:[{symbol,bids:[...],asks:[...],checksum,timestamp}]` |
| `trade` | `{"method":"subscribe","params":{"channel":"trade","symbol":["PAXG/USD"],"snapshot":false}}` | most recent 50 trades when `snapshot:true` | `data:[{symbol,side,price,qty,ord_type,trade_id,timestamp}]` |

Sources: ticker [K9], book [K8], trade [K10].

Details that must be implemented:

- `depth` ∈ {10, 25, 100, 500, 1000}, default 10; **only one depth per symbol** may be subscribed [K8].
- Book snapshots and updates both carry a **CRC32 checksum of the top 10 bids and asks**. Validate after every update;
  on mismatch, unsubscribe and resubscribe to force a fresh snapshot [K8], [K14]. Reconnect procedure: **discard the
  local book, wait for the snapshot, rebuild** — never merge deltas across the gap [K11].
- A `qty` of 0 in a book update removes that price level. Multiple updates to the same level can appear in one
  message; apply in order [K8].
- `trade_id` is a per-book sequence number — usable for gap detection, unlike timestamps [K10].
- Timestamps are **RFC3339 strings** (e.g. `2023-09-25T09:04:31.742648Z`), microsecond precision [K9], [K8].
  Parse with `jiff`, convert to epoch ms once at the boundary.
- **Heartbeat**: after the first successful subscription the server sends `{"channel":"heartbeat"}` about once per
  second; it cannot be subscribed to. Use a ~5 s deadline: no message of any kind → close and reconnect [K11].
- **Re-subscription is mandatory**; Kraken does not restore subscriptions after a reconnect [K11].
- **Cloudflare connection limit**: ~150 connection attempts per rolling 10 minutes per IP; exceeding it bans the IP
  for 10 minutes [K7]. Backoff must be jittered and capped well below that rate (e.g. cap 30 s).

### 2.5 Rate limits

Two documented mechanisms:

1. **Public REST is IP-based.** *"The Spot public endpoints are rate limited by IP address and currency pair for calls
   to Trades and OHLC, and by IP address only for calls to all other public endpoints. Calling the public endpoints at
   a frequency of 1 per second (or less) would remain within the rate limits."* [K6] (article updated 2026-10-01).
2. **REST call counter** — starts at 0, `+1` per call (`+2` for ledger/trade-history calls), decaying over time:
   Starter max 15 / −0.33 per s; Intermediate 20 / −0.5 per s; Pro 20 / −1 per s. Exceeding it returns
   `EAPI:Rate limit exceeded`; concurrency throttling returns `EService: Throttled: <unix ts>` [K5].

Pinned policy: **1 request/second per Kraken endpoint class**, with a single-flight cache (Ticker 4 s, Depth 3 s,
OHLC 12 s as in the reference, but enforced centrally rather than per call site). WebSocket is preferred for anything
that needs sub-second freshness; REST is for bootstrap and gap fill only.

### 2.6 What the reference implementation does

| Aspect | Reference | Verdict |
| --- | --- | --- |
| Paths/params | `/Ticker?pair=`, `/Depth?pair=&count=12`, `/OHLC?pair=&interval=` | **matches** |
| Interval map | 1m→1, 5m→5, 15m→15, 1h→60, 4h→240, 1d→1440 | **matches** the venue enum |
| Timestamps | `Number(r[0]) * 1000` seconds→ms | **matches** |
| Symbol matching | `matchKrakenPairKey` fuzzy `includes(upper.slice(0,4))` | **bug** — audit L3; replace with the explicit map in §2.2 |
| Depth key | `Object.keys(result)[0]` | fragile; use the resolved result key |
| Ticker change | `c[0] - o` labelled `change24h` | **semantically wrong** (midnight-UTC open, not 24 h) |
| OHLC `trades` | `Number(r[7] ?? 0)` | matches (`count`) |
| Volume in USD | `v[1] * price` | approximation; venue gives base volume only |
| Open bar | `slice(-limit)` keeps the uncommitted last bar | **differs** — must drop it |
| Transport | REST polling, no WS | **differs** — Phase 2 adds WS v2 |
| Errors | checks `json.error` | **matches** |

---

## 3. Yahoo Finance chart v8 (unofficial, feature-gated)

### 3.1 Endpoint

| Field | Value |
| --- | --- |
| Method / URL | `GET https://query1.finance.yahoo.com/v8/finance/chart/{symbol}?interval={i}&range={r}` |
| Auth | none — **no cookie, no crumb needed on this endpoint** (verified 2026-12-05) |
| Request | path symbol (URL-encoded), `interval`, `range`, optional `includePrePost`, `events` |
| Response | `chart.result[0] = {meta, timestamp[], indicators.quote[0].{open,high,low,close,volume}[]}`; `chart.error` on failure |
| Limits | undocumented; HTTP 429 on abuse (a non-standard 999 is also community-reported); ~2 req/s is the community-safe rate |
| Testnet | none |
| Source | [Y1] (terms), [Y2] (live response), [Y3] (interval enum) |

Observed live response for `SPY?interval=1d&range=5d` (2026-12-05, HTTP 200):
`meta` contains `currency, symbol, exchangeName, instrumentType, regularMarketPrice, chartPreviousClose,
regularMarketTime, dataGranularity, range, validRanges, exchangeTimezoneName, gmtoffset, currentTradingPeriod`;
`timestamp` has 5 entries in **epoch seconds**; `indicators.quote[0]` has parallel arrays
`open/high/low/close/volume`. `meta.validRanges` returned `["1d","5d","1mo","3mo","6mo","1y","2y","5y","10y","ytd","max"]`
— treat that field, not a hardcoded list, as the authority per symbol.

### 3.2 Parameters

`range` ∈ `1d, 5d, 1mo, 3mo, 6mo, 1y, 2y, 5y, 10y, ytd, max` (per `meta.validRanges`; yfinance documents the same
set as `period` [Y3]).

`interval` ∈ `1m, 2m, 5m, 15m, 30m, 60m, 90m, 1h, 1d, 5d, 1wk, 1mo, 3mo` [Y3]. Practical history limits:

| Interval | Lookback | Evidence |
| --- | --- | --- |
| `1m` | ~7 days per request, ~30 days total | yfinance docstring "intraday data cannot extend last 60 days"; community reports 7 d/request for 1m |
| `2m`–`90m` | ~60 days | same |
| `60m` / `1h` | 730 days | **verified**: `SPY?interval=1h&range=730d` → HTTP 200, 5097 bars |
| `1d` and coarser | full history | verified `BTC-USD?interval=1d&range=1y` → 366 bars |

Note: `4h` does **not** exist on Yahoo. The reference fakes it by grouping every 4 consecutive 60m bars
(`aggregateCandles(candles, 4)`), which is audit finding **L2**: the grouping walks across the overnight gap and the
session close, so a "4h bar" can contain 09:30–10:30 of one day and 15:30–16:00 of the previous one. Phase 2 must not
reproduce this; see §3.5.

### 3.3 Symbols

| Asset | Yahoo symbol | Note |
| --- | --- | --- |
| US equity / ETF | `SPY`, `AAPL` | plain ticker |
| Index | `^GSPC`, `^NDX` | caret prefix |
| FX | `EURUSD=X` | `{BASE}{QUOTE}=X` |
| FX (legacy) | `JPY=X` | Yahoo's yen alias means **USD/JPY**, not JPY/USD — do not construct FX symbols, look them up |
| Crypto | `BTC-USD` | dash form, not `BTCUSD=X` |
| Futures | `GC=F` | `=F` suffix |

The instrument registry already stores the Yahoo symbol verbatim (`providerSymbol`), which is the correct design.
Never build a Yahoo symbol from base/quote at runtime.

### 3.4 Cookie / crumb

- `v8/finance/chart` — **no cookie, no crumb**. Verified: a bare `curl` with a custom User-Agent returned 200 and a
  full payload. Multiple community sources agree the chart endpoint "does not demand the authentication dance the quote
  endpoint now does" [Y2].
- `v7/finance/quote`, `v10/finance/quoteSummary`, `v7/finance/options` — require a consent cookie plus a `crumb`
  (`GET https://fc.yahoo.com` for cookies, then `GET /v1/test/getcrumb`). We do not use these.
- Do **not** send a cookie or crumb to the chart endpoint. A widely reported 429 pattern is caused by sending
  crumb-authenticated sessions at chart; removing them fixes it.

### 3.5 Session-correct 4h aggregation (fixes audit L2)

Yahoo has no 4h interval, so any 4h series is derived. The only correct derivation is bucket-by-session, not
group-by-four:

1. Define the session calendar per instrument (24/7 crypto; 09:30–16:00 America/New_York for US equities; FX week
   Sunday 17:00 New York → Friday 17:00 New York).
2. Anchor buckets at the session open in the instrument's timezone, not at the first returned bar.
3. Emit a bucket only when **all** constituent 60m bars are present and the bucket's end is `<= now`. A bucket with a
   missing constituent is a gap, not a shorter bar.
4. Drop the trailing partial bucket (US equities RTH is 390 minutes, so a 240-minute grid leaves a 150-minute tail;
   that tail is not a 4h bar).

For US equities a strict 4h bar does not exist in a 6.5-hour session. Pinned decision: **do not offer `4h` for
session-bound instruments**; offer `1h` and `1d`, and let research aggregate explicitly with a documented anchor. For
24/7 crypto and for FX, `4h` is well-defined and can be built (crypto anchored 00:00 UTC; FX anchored at the week open).
This is a behaviour change from the web reference and must be recorded as a decision.

### 3.6 Terms and why it stays behind `unofficial-sources`

Yahoo's Terms of Service, "Member conduct", item 9 (fetched 2026-12-05) [Y1]:

> "access or collect data, or attempt to access or collect data, from our Services using any automated means, devices,
> programs, algorithms or methodologies, including but not limited to robots, spiders, scrapers, data mining tools, or
> data gathering or extraction tools, for any purpose without our express, prior permission."

The same section forbids using content "to create any database, archive, mobile application, data feed, widget or any
other aggregated data source that competes with or constitutes a material substitute for the Services" [Y1]. There is
also no official Yahoo Finance API: the CSV/YQL APIs were retired in 2017 and nothing documented has replaced them
[Y4]. Rate limits are unpublished; HTTP 429 is the observed throttle, with a non-standard 999 also reported. The
underlying quotes are exchange-licensed and delayed for retail users.

Therefore:

- The adapter is compiled behind the `unofficial-sources` Cargo feature, **off by default** in every build, CI job and
  release artifact. Enabling it prints a one-time ToS warning to the log.
- No Yahoo data is redistributed. Recorded fixtures stay in-repo only (`fixtures/datasets/`), per safety skill §8.
- The adapter never retries aggressively: 1 request at a time, ≥500 ms spacing, honour `Retry-After` if present,
  exponential backoff on 429/999, and a circuit breaker that marks the feed `DISCONNECTED` for the rest of the session
  after repeated 429s.
- Yahoo instruments are research/backtest only. They must never be the price source for a paper fill if a licensed
  venue quote exists — and with the feature off, they are simply absent.

---

## 4. FX reference rates

Purpose: reporting-currency conversion (USD → EUR, GBP, GHS, …), not tradable FX pricing. Rates are daily reference
rates, not quotes; they must never drive a fill or a risk check.

### 4.1 Frankfurter (primary)

| Field | Value |
| --- | --- |
| Method / URL (v2) | `GET https://api.frankfurter.dev/v2/rates?base=USD&quotes=EUR,GBP,JPY,CHF,CAD,AUD,GHS` |
| Single pair | `GET https://api.frankfurter.dev/v2/rate/usd/ghs` |
| Metadata | `GET https://api.frankfurter.dev/v2/currencies`, `/v2/providers` |
| Auth | none |
| Response (v2) | `[{"date":"2026-12-06","base":"USD","quote":"EUR","rate":0.92401}, ...]` — **one row per pair, each with its own date** |
| Response (single) | `{"date":"2026-12-04","base":"USD","quote":"GHS","rate":11.8397}` |
| Limits | "no quotas… requests are rate-limited to prevent abuse"; caching encouraged |
| Testnet | none |
| Source | [F1], [F3] |

Semantics that matter:

- **v2 is the current API**; v1 is deprecated but "will continue to work" indefinitely [F1], [F2]. `api.frankfurter.app`
  now returns **301 → `https://api.frankfurter.dev/v1/...`** (verified 2026-12-05).
- **v2 parameters are `base` and `quotes`.** `from`/`to` in v2 are *date* parameters — passing `from=USD` returns
  HTTP 422 `{"status":422,"message":"invalid date"}` (verified). v1 uses `base` + `symbols`; the very old
  `from`/`to` aliases still work on v1 but are not in the current v1 docs [F2].
- **v2 covers 219 currencies + 39 other assets from 112 providers**, blended; `providers=ecb` narrows to ECB only
  [F1]. **GHS is supported in v2** (verified: `USD→GHS 11.8397`, dated 2026-12-04).
- **v1 is ECB-only (~30 currencies) and silently drops unknown symbols.** `v1/latest?base=USD&symbols=EUR,GBP,GHS`
  returns only EUR and GBP, no error (verified). This is why the reference needs open.er-api for GHS, and it is a trap:
  a missing rate must be detected by comparing requested vs returned keys, never assumed.
- **Dates are per pair.** In one v2 response, EUR/GBP/JPY were dated 2026-12-06 while GHS was dated 2026-12-04,
  because the Bank of Ghana does not publish daily. A snapshot with a single top-level `date` is wrong.
- Cadence: ECB reference rates are published "around 16:00 CET every working day, except on TARGET closing days"
  [F3]; Frankfurter additionally blends other central banks that publish daily, weekly or monthly, and excludes
  non-daily sources from the blend [F1].
- Licence: free for commercial use including paid products; blended rates are Frankfurter's own calculation; provider
  endpoints remain subject to each provider's terms; no attribution required (appreciated) [F1].

### 4.2 open.er-api (fallback)

| Field | Value |
| --- | --- |
| Method / URL | `GET https://open.er-api.com/v6/latest/USD` |
| Auth | none (this is the "Open Access" endpoint, no key) |
| Response | `{result:"success", provider, documentation, terms_of_use, time_last_update_unix, time_last_update_utc, time_next_update_unix, time_next_update_utc, time_eol_unix, base_code, rates:{...}}` |
| Coverage | 166 rates observed, including `GHS` (11.893451 on 2026-12-05) |
| Cadence | once per 24 h; `time_next_update_utc` was `2026-12-06T00:34:21Z` |
| Limits | rate-limited; 429 → **20-minute block**; "once every 24 hours" or "once every hour" is explicitly fine |
| Terms | attribution required ("Rates By Exchange Rate API" link); caching allowed; **redistribution not allowed** |
| Testnet | none |
| Source | [F4] |

### 4.3 Pinned fallback order

1. **Frankfurter v2**, `base=USD`, `quotes` = the reporting set. Primary because it is documented, unversioned-key
   free, has no quotas, and covers GHS natively.
2. **open.er-api v6** if Frankfurter fails (network, 5xx, 429) or omits a requested quote. Mark the snapshot
   `provider = "OPEN_ER_API"`.
3. **Last-known-good local snapshot** (persisted with its `as_of` date and provider) if both fail. Emit
   `FeedHealth::STALE` and surface the age in the UI. Never synthesize a rate and never carry a stale rate silently
   into a report without the age.

Additional rules:

- **One provider per snapshot.** Do not `Object.assign` two providers into one rate map: the dates and sources differ,
  and a merged map cannot be audited. Store `provider`, `as_of` per pair, `fetched_at`, and `status`.
- Cache for 12 h (rates change at most a few times a day). Refresh at startup and on demand; do not poll hourly.
- Validate: positive, finite, `Decimal`-parseable; reject `0`, `null`, and any quote absent from the response.
- Cross-rate only within one snapshot. `EUR/GBP` from a USD-based snapshot is `(USD→GBP)/(USD→EUR)`; doing this across
  snapshots mixes dates.

### 4.4 What the reference implementation does

| Aspect | Reference (`fetchReportingFxRates`) | Verdict |
| --- | --- | --- |
| Frankfurter URL | `https://api.frankfurter.app/latest?from=USD&to=EUR,GBP,JPY,CHF,CAD,AUD` | **deprecated host + params**; works only via 301 to `/v1`, and v1 has no GHS |
| open.er-api URL | `https://open.er-api.com/v6/latest/USD` | **matches** |
| Merge strategy | `Promise.allSettled`, then `Object.assign` both into one `rates` map | **wrong** — mixes providers and dates; a single `date` is kept |
| Provider label | always `ECB_FRANKFURTER`, even when only er-api succeeded | **wrong provenance** |
| GHS | taken from er-api only | works today; v2 removes the need |
| Failure | returns `DISCONNECTED` with `{USD: 1}` | **matches** the no-fabrication rule |
| Cache | 300 s | acceptable; 12 h is better |

---

## 5. Cross-venue normalization contract (input to P2-T01)

| Field | Hyperliquid | Kraken REST | Kraken WS v2 | Yahoo chart | Frankfurter / er-api |
| --- | --- | --- | --- | --- | --- |
| Timestamp unit | epoch **ms** | epoch **s** | RFC3339 string | epoch **s** | date (`YYYY-MM-DD`) |
| Price type | string | string | JSON number | JSON number | JSON number |
| Size type | string | string | JSON number | JSON number (volume) | — |
| Empty book | possible (fallback to last trade for mids) | possible | n/a | n/a | n/a |
| Closed-bar rule | drop last if `t + interval > now` | drop last array entry (always uncommitted) | n/a — v2 adapter builds bars from `trade` | drop if `ts + interval > now` | n/a |

Rules:

1. Convert every timestamp to `i64` epoch milliseconds at the adapter boundary. Reject values below
   `946_684_800_000` (2000-01-01) as "not milliseconds" — this catches seconds-vs-ms mistakes, and is the check
   `scripts/record-datasets.ts` already performs.
2. Convert price/size to `rust_decimal::Decimal` from the **string** where the venue provides one. For WS floats
   (Kraken v2, Yahoo), format with the shortest round-trip representation and parse that; document the precision
   ceiling for those instruments. Money never becomes `f64`.
3. Never emit a bar that is not closed. The three venues disagree on whether they include the forming bar; the
   adapter is responsible, not the bar builder.
4. Symbol resolution is table-driven per venue and fails closed (TARGET_ARCHITECTURE §6.3, audit L3).
5. Every normalized record carries `venue`, `symbol`, `source_ts`, `received_at`, `feed_health` — the provenance
   contract the web reference had and the Rust port must keep.

---

## 6. Decision summary for Phase 2 implementation

| Task | Pinned choice |
| --- | --- |
| P2-T02 (HL REST) | `/info` with `metaAndAssetCtxs`, `l2Book`, `candleSnapshot`, `fundingHistory`; ms timestamps; `Decimal` from strings; weight-aware token bucket |
| P2-T03 (HL WS) | `wss://api.hyperliquid.xyz/ws`; `trades`, `l2Book`, `candle`, `allMids`; 30 s ping; backoff cap 30 s; REST resync per §1.7 |
| P2-T04 (Kraken REST) | `Ticker`/`Depth`/`OHLC`/`AssetPairs`; explicit symbol map bootstrapped from `AssetPairs`; drop the uncommitted OHLC bar |
| P2-T05 (Kraken WS) | `wss://ws.kraken.com/v2`; `ticker`, `book` (depth 10, CRC32 checked), `trade`; 5 s heartbeat deadline; full resubscribe + snapshot rebuild |
| P2-T06 (FX) | Frankfurter **v2** primary (`base`/`quotes`), open.er-api fallback, per-pair dates, one provider per snapshot, 12 h cache |
| P2-T07 (Yahoo) | chart v8 only, no cookie/crumb, `unofficial-sources` feature off by default, session-anchored aggregation, no `4h` for session-bound symbols |

---

## 7. Live probe log (2026-12-05)

All probes were unauthenticated and read-only. They exist to prove the pinned shapes, not to record fixtures.

| # | Request | Result |
| --- | --- | --- |
| 1 | `POST https://api.hyperliquid-testnet.xyz/info {"type":"metaAndAssetCtxs"}` | 200; `[meta, ctxs]`, 213 assets each; ctx keys `funding, openInterest, prevDayPx, dayNtlVlm, premium, oraclePx, markPx, midPx, impactPxs, dayBaseVlm` |
| 2 | `POST https://api.hyperliquid.xyz/info {"type":"l2Book","coin":"BTC"}` | 200; `{coin,time,levels}`; `time=1796508811627` (ms); 20 levels per side |
| 3 | `POST /info {"type":"candleSnapshot","req":{"coin":"BTC","interval":"1h",...}}` | 200; bars with `t,T,s,i,o,c,h,l,v,n`; `t=1796400000000` (ms) |
| 4 | `POST /info {"type":"recentTrades","coin":"BTC"}` | 200; 10 trades with `{coin,side,px,sz,time,hash,tid,users}` |
| 5 | `GET https://api.kraken.com/0/public/AssetPairs?pair=PAXGUSD` | 200; key `PAXGUSD`, `altname=PAXGUSD`, `wsname=PAXG/USD`, `pair_decimals=2`, `lot_decimals=8`, `status=online` |
| 6 | `GET .../AssetPairs?pair=EURUSD` and `?pair=GBPUSD` | 200; keys `ZEURZUSD` / `ZGBPZUSD`; `altname=EURUSD` / `GBPUSD`; `wsname=EUR/USD` / `GBP/USD` |
| 7 | `GET https://query1.finance.yahoo.com/v8/finance/chart/SPY?interval=1d&range=5d` | 200 for a plain UA, no cookie/crumb; 5 bars, `meta.validRanges` present |
| 8 | `GET .../chart/SPY?interval=1h&range=730d` | 200; 5097 bars (1h/730d is allowed) |
| 9 | `GET .../chart/EURUSD=X?interval=1h&range=5d` | 200; 120 bars |
| 10 | `GET https://api.frankfurter.dev/v2/rate/usd/ghs` | 200; `{"date":"2026-12-04","base":"USD","quote":"GHS","rate":11.8397}` |
| 11 | `GET https://api.frankfurter.dev/v2/rates?base=USD&quotes=EUR,GBP,JPY,CHF,CAD,AUD,GHS` | 200; 7 rows, per-pair dates (GHS 2026-12-04, others 2026-12-06) |
| 12 | `GET https://api.frankfurter.dev/v1/latest?base=USD&symbols=EUR,GBP,GHS` | 200; returns EUR and GBP only — GHS silently dropped |
| 13 | `GET https://api.frankfurter.app/latest?from=USD&to=EUR` | 301 → `https://api.frankfurter.dev/v1/latest?...` |
| 14 | `GET https://open.er-api.com/v6/latest/USD` | 200; `result=success`, 166 rates incl. `GHS=11.893451`, `time_next_update_utc=2026-12-06T00:34:21Z` |

---

## 8. Sources

All accessed **2026-12-05**. † = read as a search-result abstract or verified through the live endpoint, not fetched
in full.

### Hyperliquid

- **[H1]** Info endpoint — <https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/info-endpoint>
- **[H2]** Perpetuals info endpoints — <https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/info-endpoint/perpetuals>
- **[H3]** Rate limits and user limits — <https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/rate-limits-and-user-limits>
- **[H4]** Websocket — <https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/websocket>
- **[H5]** Subscriptions — <https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/websocket/subscriptions>
- **[H6]** Timeouts and heartbeats — <https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/websocket/timeouts-and-heartbeats>
- **[H7]** API overview (base URLs) — <https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api>
- **[H8]** Tick and lot size — <https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/tick-and-lot-size>
- **[H9]** Funding — <https://hyperliquid.gitbook.io/hyperliquid-docs/trading/funding>
- **[H10]** Historical data (S3 archive; context only) — <https://hyperliquid.gitbook.io/hyperliquid-docs/historical-data>

### Kraken

- **[K1]** Get Ticker Information — <https://docs.kraken.com/api-reference/market-data/get-ticker-information>
- **[K2]** Get Order Book — <https://docs.kraken.com/api-reference/market-data/get-order-book>
- **[K3]** Get OHLC Data — <https://docs.kraken.com/api-reference/market-data/get-ohlc-data>
- **[K4]** † Get Tradable Asset Pairs — <https://docs.kraken.com/api-reference/market-data/get-tradable-asset-pairs>
- **[K5]** Spot REST rate limits — <https://docs.kraken.com/exchange/guides/rest/ratelimits>
- **[K6]** "What are the API rate limits?" (support, updated 2026-10-01) — <https://support.kraken.com/articles/206548367-what-are-the-api-rate-limits->
- **[K7]** Spot WebSocket introduction — <https://docs.kraken.com/exchange/guides/websockets/introduction>
- **[K8]** Book (Level 2), WS v2 — <https://docs.kraken.com/exchange/api-reference/spot-websocket-v2/book>
- **[K9]** Ticker, WS v2 — <https://docs.kraken.com/exchange/api-reference/spot-websocket-v2/ticker>
- **[K10]** Trades, WS v2 — <https://docs.kraken.com/exchange/api-reference/spot-websocket-v2/trade>
- **[K11]** Reconnection and resilience — <https://docs.kraken.com/exchange/guides/websockets/reconnection>
- **[K12]** Exchange overview (sandbox row) — <https://docs.kraken.com/exchange/guides/overview>
- **[K13]** Quickstart (Spot UAT on request) — <https://docs.kraken.com/home/guides/quickstart>
- **[K14]** † Book checksum, WS v2 — <https://docs.kraken.com/exchange/guides/websockets/book-checksum-v2>

### Yahoo Finance

- **[Y1]** Yahoo Terms of Service, Member conduct §9 — <https://legal.yahoo.com/us/en/yahoo/terms/otos/index.html>
- **[Y2]** Live `v8/finance/chart` response, this session (2026-12-05) — see probe log §7
- **[Y3]** yfinance `history()` docstring, interval/period enums — <https://github.com/ranaroussi/yfinance/blob/main/yfinance/scrapers/history.py>
- **[Y4]** † Yahoo Finance API status (no official API since 2017) — <https://www.tiingo.com/blog/yahoo-finance-api/>

> **[Y2]** is a live observation rather than documentation. Yahoo publishes no chart-v8 specification; the endpoint is
> undocumented and can change without notice. That is the reason for the feature gate, not a gap in this research.

### FX

- **[F1]** Frankfurter API docs (v2) — <https://frankfurter.dev/>
- **[F2]** Frankfurter v1 docs (deprecated, still supported) — <https://frankfurter.dev/v1/>
- **[F3]** ECB euro foreign exchange reference rates — <https://www.ecb.europa.eu/stats/policy_and_exchange_rates/euro_reference_exchange_rates/html/index.en.html>
- **[F4]** ExchangeRate-API Open Access endpoint — <https://www.exchangerate-api.com/docs/free>

### In-repo references

- [`lib/market/providers.ts`](../../../lib/market/providers.ts) — the endpoints being replaced
- [`scripts/record-datasets.ts`](../../../scripts/record-datasets.ts) — Phase 0 recording, seconds→ms conversion
- [`docs/audit/AUDIT_REPORT.md`](../../audit/AUDIT_REPORT.md) — findings L2 (Yahoo 4h aggregation) and L3 (Kraken fuzzy pair match)
- [`docs/rust-tui/TARGET_ARCHITECTURE.md`](../TARGET_ARCHITECTURE.md) §6.3 — market-data design this pins

---

## 9. Open issues and unverified items

1. **Macro-calendar sources are not covered here.** `PROGRESS.md` lists them under P2-T00 (BLS, BEA, Fed FOMC, ECB, BoE
   official schedules). They need their own research note; P2-T08 depends on it.
2. **Hyperliquid deprecated `allMids` on WebSocket** in favour of `fastAssetCtxs`, and added an `l2` diff channel
   (both as of 2026-12-05) [H5]. P2-T03 should still implement the briefed channels, but the channel enum must make the
   migration a one-line change. Whether `allMids` is removed, and when, is not stated.
3. **Hyperliquid testnet is not a data substitute.** The testnet universe (213 assets observed) and its liquidity differ
   from mainnet. Fixtures and parity work must use mainnet data; testnet is only for execution-path tests.
4. **Kraken Spot has no self-service sandbox** [K12], [K13]. UAT requires an Account Manager. Nothing in Phase 2 can
   depend on a Kraken testnet; paper fills are local. If the project later needs venue-side UAT, that is a human action.
5. **Kraken `assetVersion=1`** is documented as the only supported value of a new parameter [K1]–[K3]. It was not
   exercised beyond reading the spec; adoption is optional and the explicit symbol map works without it.
6. **Yahoo intervals and history limits are not officially documented.** The interval enum comes from yfinance [Y3];
   the 1h/730d limit was verified live but is not contractual. `meta.validRanges` is authoritative per symbol and
   should be read at runtime rather than hardcoded.
7. **Yahoo ToS compliance is a judgement call, not a technical one.** The terms forbid automated collection without
   permission [Y1]. The feature gate and default-off posture are the mitigation; they are not a licence. Any decision
   to enable `unofficial-sources` in a distributed build needs the human, per safety skill §9.
8. **Frankfurter v2 is new relative to v1** and its per-pair dates mean "latest" is not a single date. The docs promise
   v1 keeps working indefinitely [F1]; there is no stated v2 stability guarantee beyond that. The adapter should pin
   the path (`/v2/`) and tolerate additive fields.
9. **`open.er-api` requires attribution and forbids redistribution** [F4]. If Algo Pal ever ships reports containing
   FX conversions sourced from it, the attribution line and the "no redistribution" constraint must be reviewed by the
   human.
