# Kraken WebSocket v2 fixtures

Recorded **public** market data from Kraken's unauthenticated WebSocket v2 feed.
Every frame below was received after a `subscribe` to a public market-data
channel (`ticker`, `book`, `trade`). No account, orders, balances, or execution
channel was subscribed, and no API key, token, signature, cookie, or
authorization header was used anywhere in the capture. These files are the wire
evidence the P2-T05 parser and checksum tests run against.

- **Endpoint:** `wss://ws.kraken.com/v2` (production; Kraken Spot has no public
  self-service testnet, so there is no sandbox feed to record instead)
- **Capture window:** 2026-12-05, 23:44:30Z – 23:45:05Z (UTC)
- **Symbol:** `BTC/USD` for every channel
- **Method:** one connection, three `subscribe` frames, frames captured as they
  arrived; Node 24's built-in `WebSocket` in a throwaway script that is not part
  of the repository
- **Stored verbatim:** each file is one complete server frame, byte for byte.
  Nothing was reformatted, re-ordered, trimmed, rounded, or synthesized. JSON
  numbers therefore keep the digits the venue wrote, including trailing zeros
  (`0.00006000`), which the book checksum depends on.
- **Use:** `crates/ap-data/tests/kraken_ws.rs` parses these frames directly; no
  test opens a socket to the venue.

## Subscription payloads sent

```json
{"method":"subscribe","params":{"channel":"ticker","symbol":["BTC/USD"],"event_trigger":"trades","snapshot":true}}
{"method":"subscribe","params":{"channel":"book","symbol":["BTC/USD"],"depth":10,"snapshot":true}}
{"method":"subscribe","params":{"channel":"trade","symbol":["BTC/USD"],"snapshot":false}}
```

Each was acknowledged with a separate `{"method":"subscribe","result":...}`
frame (`subscribe_ack.json`). The adapter sends exactly these three payloads for
one symbol (see `subscribe_frames` in `src/kraken/ws.rs`), one frame per channel
with all requested symbols in the `symbol` array.

## `ticker_snapshot_btc.json` / `ticker_update_btc.json`

- Channel `ticker`, type `snapshot` (23:44:30Z) and `update` (23:44:31Z).
- `data` is an array; each entry is
  `{symbol, bid, bid_qty, ask, ask_qty, last, volume, vwap, low, high, change, change_pct, trades, timestamp}`.
- Prices and quantities are JSON **numbers** here, in contrast to the REST
  `Ticker` endpoint, which sends decimal strings.
- `timestamp` is RFC 3339 with microsecond precision
  (`2026-12-05T23:44:30.977641Z`), not epoch seconds or milliseconds.
- Snapshot: bid `42801.8` × `0.00287225`, ask `42801.9` × `0.69738149`, last
  `42801.9`. Update: ask quantity moves to `0.72886409`.

## `trade_update_btc.json` / `trade_sell_btc.json`

- Channel `trade`, type `update`; `snapshot:false` was requested, so no trade
  snapshot exists.
- Each entry is
  `{symbol, side, price, qty, ord_type, trade_id, timestamp}`.
- `side` is `"buy"` or `"sell"` (lowercase, the aggressor). `trade_id` is a
  per-book **sequence number** (integer) usable for gap detection.
- `trade_update_btc.json` is one print; `trade_sell_btc.json` is **three prints
  in one frame**, which is what the adapter must apply and publish in order.

## `book_snapshot_btc.json`

- Channel `book`, type `snapshot`, depth 10; `data` is an array of per-symbol
  objects `{symbol, bids, asks, checksum, timestamp}`.
- Each level is `{price, qty}`; bids are best (highest) first, asks best
  (lowest) first, ten levels per side.
- Best bid `42801.8` × `0.00287225`, best ask `42801.9` × `0.70909676`,
  `checksum = 1483530285`, `timestamp = 2026-12-05T23:44:31.930065Z`.
- A `book` update replaces quantities at a price, adds a price when it is new,
  and **removes** a price when `qty` is `0`. Every snapshot and update carries a
  CRC32 checksum of the resulting top 10 levels.

## `book_update_btc_1.json` … `book_update_btc_4.json`

- The first four `book` updates after the snapshot, in arrival order, so they
  form a **consecutive chain**: applied one after another on top of
  `book_snapshot_btc.json`, each one's `checksum` validates.
- `_1` changes the best-bid quantity to `0.00297225` (`checksum 3469881475`).
- `_2` **removes** the bid at `42795.2` (`qty 0`) and adds `42792.5` ×
  `0.52196723` (`checksum 1888105319`).
- `_3` adds the bid `42797.6` × `0.53983127` (`checksum 3996047579`).
- `_4` changes the best-ask quantity to `0.70897176`, bids empty
  (`checksum 76126554`).

## `heartbeat.json`, `subscribe_ack.json`, `status_update.json`

- `{"channel":"heartbeat"}`: sent roughly once per second after the first
  successful subscription. It cannot be subscribed to and carries no market
  data; it exists to reset the adapter's ~5 s no-message deadline.
- `subscribe_ack.json`: the documented `{"method":"subscribe","result":...,"success":true,"time_in":...,"time_out":...}` reply.
- `status_update.json`: the connection's opening `status` frame (venue version,
  `system: "online"`, any upcoming maintenance). Ignored by the adapter.

## CRC32 checksum evidence

The checksum is computed over the top **10** levels regardless of subscribed
depth, using the digits of `price` and `qty` **as the venue wrote them**: remove
the decimal point, strip leading zeros, keep trailing zeros (`0.00100000` ->
`000100000` -> `100000`). Concatenate the **asks string (low to high) then the
bids string (high to low)** and CRC32 the result.

Evidence, not assertion:

- `book_snapshot_btc.json`'s levels produce `1483530285`, the frame's checksum.
- Replaying all **3999** recorded `book` frames (1 snapshot + 3998 updates) with
  that algorithm validates every single checksum, including the four files
  above.
- The worked example in Kraken's *Book checksum (WebSocket v2)* guide produces
  its documented `3310070434` with the same implementation
  (`book_checksum_matches_the_documented_example` in `tests/kraken_ws.rs`).
- Normalizing the numbers first (`0.00006000` -> `0.00006`, i.e. dropping
  trailing zeros) makes the checksum fail, which is why the book channel is
  decoded with a number-preserving reader instead of `serde_json`'s `f64`.

## Regenerating

Re-record with a public `subscribe` on the same URL and the payloads above; do
not add account channels, credentials, or headers. Keep the envelope and the
number digits intact, overwrite only frames of the same channel and symbol, and
update the timestamps, checksums, and counts in this README and in the test
constants together. If a book update is not captured in the window, record a
snapshot and document the gap; do not hand-write an update frame.
