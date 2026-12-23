# Hyperliquid WebSocket fixtures

Recorded **public** market data from Hyperliquid's unauthenticated WebSocket.
Every message below was received from a `subscribe` to a public market-data
channel. No account, user, order, or vault channel was subscribed, and no API
key, signature, cookie, or authorization header was used anywhere in the
capture. These files are the wire evidence the P2-T03 parser tests run against.

- **Endpoint:** `wss://api.hyperliquid.xyz/ws` (mainnet)
- **Capture window:** 2026-12-05, 22:56:29Z – 22:56:41Z (UTC)
- **Method:** one connection, four `subscribe` frames, one message captured per
  channel; Node 24's built-in `WebSocket` in a throwaway script that is not part
  of the repository
- **Stored verbatim:** each file is one complete server frame, byte for byte,
  with the `{"channel": ..., "data": ...}` envelope included. Nothing was
  reformatted, re-ordered, trimmed, or synthesized.
- **Use:** `crates/ap-data/tests/hyperliquid_ws.rs` parses these frames
  directly; no test opens a socket to the venue.

## Subscription payloads sent

```json
{"method":"subscribe","subscription":{"type":"allMids"}}
{"method":"subscribe","subscription":{"type":"trades","coin":"BTC"}}
{"method":"subscribe","subscription":{"type":"l2Book","coin":"BTC"}}
{"method":"subscribe","subscription":{"type":"candle","coin":"BTC","interval":"1h"}}
```

Each was acknowledged with a separate
`{"channel":"subscriptionResponse","data":{...}}` frame, which is not stored
here: it carries no market data. The adapter sends exactly these payloads (see
`subscribe_frames` in `src/hyperliquid/ws.rs`); since `B-07` its default mid feed
is `fastAssetCtxs` (below) and `allMids` is an explicit opt-in, and since `B-85`
it also subscribes `l2` (below) with every `l2Book`.

## `all_mids.json`

- Channel `allMids`, captured 22:56:40Z.
- `data = {"mids": {<coin>: "<price string>", ...}}` with **1435 entries**.
- The map mixes perps (`BTC`, `ETH`, …), spot pairs (`PURR/USDC`), index-like
  builder names (`xyz:XYZ100`) and numbered spot aliases (`#114910`). That is
  why the adapter parses only the coins the caller requested: an unrequested
  entry is never inspected.
- `BTC` = `43150.0`, `ETH` = `1325.15`, `SOL` = `56.3685`.
- No timestamps: an `allMids` message carries none, so the adapter leaves
  `venue_time` empty rather than inventing a time.

## `trades_btc.json`

- Channel `trades`, captured 22:56:29Z.
- `data` is an **array of 30 prints**, each
  `{coin, side, px, sz, time, hash, tid, users}`.
- It is the **first** message after the subscription, and so not news: the venue
  answers with the last 30 prints of the coin. Measured on 2026-12-23 for 8
  coins on 2 connections each, those reached back 4 seconds (`BTC`) to 1 hour 53
  minutes (`GMT`), and after a reconnect 26 to 30 of the 30 had been sent
  before. The parser reads them; a session leaves them out.
- `side` is `"B"` or `"A"` (buy / sell aggressor). `px` and `sz` are strings;
  `time` is epoch **milliseconds**; `tid` is a 50-bit integer.
- All 30 items share only three distinct `hash` values: one block's fills share
  a transaction hash, so `tid` alone is not globally unique. The adapter keeps
  `hash:tid` as the trade id and `tid` as the sequence.
- `users` holds the two public on-chain addresses of the counterparties. It is
  part of the venue's public tape (the same field appears in the public
  `recentTrades` REST response), not a credential; the adapter ignores it.

## `l2_book_btc.json`

- Channel `l2Book`, captured 22:56:30Z.
- `data = {coin, time, levels}` with `levels = [bids, asks]`, **20 levels per
  side**, best level first.
- Each level is `{px, sz, n}`: price and size as strings, `n` the number of
  resting orders.
- `time = 1796511390275` (epoch milliseconds), best bid `43199.0` × `0.18335`,
  best ask `43200.0` × `28.42926`.
- The venue pushes a **full image** on this channel, not deltas: one message
  replaces the book. Measured on 2026-12-23 it does so only every 18 seconds,
  for every coin, which is why the adapter also follows `l2` (below).

## `l2_session_atom.jsonl` (`B-85`)

- Channels `l2` and `l2Book` for `ATOM`, recorded on 2026-12-23 from 07:44:19Z
  to 07:44:58Z (UTC) on one connection of the mainnet endpoint, with
  `{"method":"subscribe","subscription":{"type":"l2","c":"ATOM"}}` and
  `{"method":"subscribe","subscription":{"type":"l2Book","coin":"ATOM"}}`. One
  server frame a line, each exactly as received, in the order of arrival. Frames
  of other coins on the same connection were left out.
- **38 frames:** one `l2` image, 33 `l2` changes (13 compressed, 20 plain) and
  4 full `l2Book` books.
- `l2` data is one of three objects:
  - `{"s": book}`: the first message, a full image like `l2Book`;
  - `{"u": change}`: a change;
  - `{"c": "<text>"}`: the same change as base64 of raw deflate, like
    `fastAssetCtxs`.
- A change is `{c, t, l, r}`: coin, venue time in milliseconds, levels to set
  (`l`, bids then asks, each `{p, s}` with text values and no order count) and
  levels to remove (`r`, bids then asks). **`r` holds positions in the book before
  the change, not prices.** Remove first, then set.
- A change has **no sequence number and no checksum**. The full books take their
  place: the last frame, a change of `1798011901221`, leads to exactly the
  `l2Book` book of that time in the frame before it. In a recording of three
  minutes and five coins, 308 of 308 full books (`l2Book` and REST) were the kept
  book of the same time, and every side had 20 levels after each of 1,195 changes.
- When nothing changes, `l2` is silent: up to 14 seconds for `ATOM` and 27 for
  `MINA`. The full book that comes every 18 seconds then says that the book still
  stands, as the second and third do here.
- `fuzz/corpus/fuzz_hyperliquid/ws_l2_session_btc.jsonl` is the start of the same
  recording for `BTC`, the only coin that the fuzz target asks for.
- The channel `bbo` (best bid and ask, about every 0.2 seconds) was recorded too
  and is not used: the best price kept from `l2` was the same 84 to 98 % of the
  time and otherwise about one basis point away (`D-188`).

## `candle_btc_1h.json`

- Channel `candle`, captured 22:56:30Z.
- `data` is a **single object** here: `{t, T, s, i, o, c, h, l, v, n}`. The
  documented shape is `Candle[]`, so the adapter accepts either a one-element
  array or a bare object and rejects anything else.
- `t = 1796508000000` (open, epoch ms), `T = 1796511599999` (close, epoch ms),
  `i = "1h"`, `o = 43678.0`, `h = 44049.0`, `l = 43199.0`, `c = 43199.0`,
  `v = 2680.4184`, `n = 28570`.
- This bar was **still forming** when captured (`t + 1h` is `1796511600000`,
  later than the capture instant), which is exactly the case the adapter must
  drop. `tests/hyperliquid_ws.rs` proves it is dropped at `T` and published at
  `t + 1h`.

## `fast_asset_ctxs_snapshot.json` and `fast_asset_ctxs_diff.json` (`B-07`)

- Channel `fastAssetCtxs`, recorded 2026-12-16 around 06:09Z on the same
  mainnet endpoint, in a separate connection that sent only
  `{"method":"subscribe","subscription":{"type":"fastAssetCtxs"}}`. The
  snapshot is the first push after that subscribe; the diff is the very next
  push. Each file is the frame text exactly as received (Node 24's built-in
  `WebSocket`, a throwaway script outside the repository).
- `data` is a **string**: standard padded base64 (RFC 4648) of **raw deflate**
  (no zlib or gzip header) of a JSON object `{<coin>: {"midPx"?, "markPx"?}}`.
  Price values are strings. Nothing else appears in the recorded payloads.
- **Snapshot:** 20,861 compressed bytes inflate to 98,062 (4.7x); **2206
  coins**, the same mix of perps, spot aliases and builder names as `allMids`.
  919 entries have no `midPx` (no quotes on that market). `BTC` =
  `{markPx: 44701.0, midPx: 44694.5}`, `ETH` = `{markPx: 1403.9, midPx:
  1403.85}`.
- **Diff:** 1,548 compressed bytes inflate to 4,829; **150 coins**, only those
  that changed. `BTC` and `ETH` are absent (unchanged); `DOGE` =
  `{midPx: 0.04447}` (its mark did not move). An absent coin or field means
  "unchanged", so the adapter publishes nothing for it rather than repeating an
  old price with a new receipt time.
- No timestamps, as with `allMids`: `venue_time` stays empty.
- Only `midPx` becomes a price. `markPx` is the venue's funding and liquidation
  reference, not a quote, and is not substituted for a missing mid.
- A 30 s mainnet probe on the same day saw 87 `fastAssetCtxs` pushes against 30
  `allMids` pushes, which is why the adapter's default mid feed moved to it.
- `fuzz/corpus/fuzz_hyperliquid/ws_fast_asset_ctxs_diff.json` is a byte-for-byte
  copy of the diff.

## Regenerating

Re-record with a public `subscribe` on the same URL and the payloads above; do
not add account channels, credentials, or headers. Keep the envelope intact and
overwrite these files only with messages of the same channel and coin, then
update the timestamps and counts in this README and in the test constants
(`BOOK_TIME_MS`, `CANDLE_OPEN_MS`, …) together.
