#!/usr/bin/env python3
"""Generate `crates/ap-data/src/tables.rs` from recorded venue snapshots.

The symbol universe is market data, not source code: Hyperliquid lists and
delists perps, Kraken lists and delists pairs, Coinbase turns products on and
off. Hand-maintained tables drift, and a drifted table fails at request time
with a confusing venue error. This script owns the tables instead.

Modes
-----
* default   generate from the committed snapshots under
            `crates/ap-data/tests/fixtures/` (offline, deterministic).
* --refresh fetch the three public endpoints first, rewrite the snapshots,
            then generate.
* --check   generate in memory and compare with `tables.rs`; exit 1 and print
            the diff summary when the file is stale.

Rules (each one is asserted by a Rust test in `crates/ap-data/tests/`)
----------------------------------------------------------------------
* A Hyperliquid symbol is every live (not delisted) perp: `<COIN>/USD`.
* A Kraken symbol is every online pair whose `wsname` quote is `USD`.
  `XBT` maps to `BTC` and `XDG` to `DOGE` at generation time only; the runtime
  lookup stays exact string equality (audit L3).
* A Coinbase symbol is every online `USD` product whose base is a known
  universe base or a new one: the union is taken, so a Coinbase-only listing
  still becomes chartable.
* Symbols sort by name in the venue tables and by 24 h traded value in
  `UNIVERSE`, so the watchlist opens on the liquid names.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "crates" / "ap-data" / "tests" / "fixtures" / "symbol_universe"
HL_SNAPSHOT = FIXTURES / "hyperliquid_meta_and_asset_ctxs.json"
KRAKEN_PAIRS_SNAPSHOT = FIXTURES / "kraken_asset_pairs.json"
KRAKEN_TICKER_SNAPSHOT = FIXTURES / "kraken_ticker.json"
COINBASE_SNAPSHOT = FIXTURES / "coinbase_products_usd_online.json"
OUTPUT = ROOT / "crates" / "ap-data" / "src" / "tables.rs"

USER_AGENT = "algopal-gen-symbols/1.0"
# Kraken spells two assets differently on the wire and on WebSocket v2.
KRAKEN_ALIASES = {"XBT": "BTC", "XDG": "DOGE"}


def fetch(url: str) -> bytes:
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(request, timeout=60) as response:
        return response.read()


def fetch_info(payload: dict) -> bytes:
    body = json.dumps(payload).encode()
    request = urllib.request.Request(
        "https://api.hyperliquid.xyz/info",
        data=body,
        headers={"User-Agent": USER_AGENT, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=60) as response:
        return response.read()


def refresh() -> None:
    print("fetching hyperliquid metaAndAssetCtxs ...")
    hl = fetch_info({"type": "metaAndAssetCtxs"})
    HL_SNAPSHOT.parent.mkdir(parents=True, exist_ok=True)
    HL_SNAPSHOT.write_bytes(hl)

    print("fetching kraken AssetPairs and Ticker ...")
    pairs = fetch("https://api.kraken.com/0/public/AssetPairs")
    ticker = fetch("https://api.kraken.com/0/public/Ticker")
    KRAKEN_PAIRS_SNAPSHOT.parent.mkdir(parents=True, exist_ok=True)
    KRAKEN_PAIRS_SNAPSHOT.write_bytes(pairs)
    KRAKEN_TICKER_SNAPSHOT.write_bytes(ticker)

    print("fetching coinbase products ...")
    products = json.loads(fetch("https://api.exchange.coinbase.com/products"))
    online_usd = [
        product
        for product in products
        if product.get("status") == "online" and product.get("quote_currency") == "USD"
    ]
    COINBASE_SNAPSHOT.parent.mkdir(parents=True, exist_ok=True)
    COINBASE_SNAPSHOT.write_text(
        json.dumps(online_usd, indent=1) + "\n", encoding="utf-8", newline="\n"
    )
    print(f"  {len(products)} products, {len(online_usd)} online USD")


def load(path: pathlib.Path) -> object:
    if not path.exists():
        sys.exit(f"missing snapshot {path.relative_to(ROOT)}; run with --refresh first")
    return json.loads(path.read_text(encoding="utf-8"))


def canonical_base(base: str) -> str:
    return KRAKEN_ALIASES.get(base, base)


class Entry:
    __slots__ = ("symbol", "base", "quote", "asset_class", "hl", "kraken", "kraken_key",
                 "coinbase", "rank")

    def __init__(self, symbol: str, base: str, quote: str, asset_class: str) -> None:
        self.symbol = symbol
        self.base = base
        self.quote = quote
        self.asset_class = asset_class
        self.hl = None
        self.kraken = None
        self.kraken_key = None
        self.coinbase = None
        self.rank = None

    def note_rank(self, rank: int) -> None:
        self.rank = rank if self.rank is None else min(self.rank, rank)


def build() -> tuple[list[Entry], list[tuple[str, str]], list[tuple[str, str, str]],
                     list[tuple[str, str]]]:
    universe: dict[str, Entry] = {}

    # --- Hyperliquid perps -------------------------------------------------
    hl = load(HL_SNAPSHOT)
    meta, contexts = hl[0], hl[1]
    if len(meta["universe"]) != len(contexts):
        sys.exit("hyperliquid snapshot: universe and ctxs disagree in length")
    perps = []
    for asset, context in zip(meta["universe"], contexts):
        if asset.get("isDelisted"):
            continue
        try:
            notional = float(context.get("dayNtlVlm") or 0.0)
        except (TypeError, ValueError):
            notional = 0.0
        perps.append((asset["name"], notional))
    perps.sort(key=lambda row: (-row[1], row[0]))
    for rank, (coin, _notional) in enumerate(perps):
        symbol = f"{coin}/USD"
        entry = universe.get(symbol)
        if entry is None:
            entry = Entry(symbol, coin, "USD", "CRYPTO")
            universe[symbol] = entry
        entry.hl = coin
        entry.note_rank(rank)

    # --- Kraken spot -------------------------------------------------------
    pairs_payload = load(KRAKEN_PAIRS_SNAPSHOT)
    if pairs_payload["error"]:
        sys.exit(f"kraken snapshot carries an error: {pairs_payload['error']}")
    ticker_payload = load(KRAKEN_TICKER_SNAPSHOT)
    ticker = ticker_payload.get("result", {})
    kraken_rows = []
    for key, pair in pairs_payload["result"].items():
        wsname = pair.get("wsname", "")
        if not wsname.endswith("/USD"):
            continue
        if pair.get("status") != "online":
            continue
        wire_base, _quote = wsname.split("/", 1)
        base = canonical_base(wire_base)
        notional = 0.0
        stats = ticker.get(key)
        if stats:
            try:
                notional = float(stats["v"][1]) * float(stats["p"][1])
            except (KeyError, IndexError, TypeError, ValueError):
                notional = 0.0
        kraken_rows.append((notional, f"{base}/USD", base, pair["altname"], key))
    kraken_rows.sort(key=lambda row: (-row[0], row[1]))
    for rank, (_notional, symbol, base, altname, key) in enumerate(kraken_rows):
        entry = universe.get(symbol)
        if entry is None:
            asset_class = "FOREX" if base in {"EUR", "GBP", "AUD", "CAD", "CHF", "JPY"} else "CRYPTO"
            entry = Entry(symbol, base, "USD", asset_class)
            universe[symbol] = entry
        # Two AssetPairs keys can carry the same wsname (a legacy alias and the
        # current one). Pick the smallest key so the table is independent of
        # response order.
        if entry.kraken_key is None or key < entry.kraken_key:
            entry.kraken = altname
            entry.kraken_key = key
        entry.note_rank(rank)

    # --- Coinbase ----------------------------------------------------------
    products = load(COINBASE_SNAPSHOT)
    coinbase_rows = []
    for product in products:
        base = product["base_currency"]
        symbol = f"{base}/USD"
        coinbase_rows.append((symbol, base, product["id"]))
    coinbase_rows.sort(key=lambda row: row[0])
    for symbol, base, product_id in coinbase_rows:
        entry = universe.get(symbol)
        if entry is None:
            entry = Entry(symbol, base, "USD", "CRYPTO")
            universe[symbol] = entry
        entry.coinbase = product_id

    ordered = sorted(universe.values(), key=lambda e: (e.rank is None, e.rank or 0, e.symbol))
    kraken_table = sorted(
        (e for e in universe.values() if e.kraken),
        key=lambda e: e.symbol,
    )
    coin_table = sorted(
        (e for e in universe.values() if e.coinbase),
        key=lambda e: e.symbol,
    )
    hl_table = sorted(
        ((e.symbol, e.hl) for e in universe.values() if e.hl),
        key=lambda row: row[0],
    )
    return (
        ordered,
        hl_table,
        [(e.symbol, e.kraken, e.kraken_key) for e in kraken_table],
        [(e.symbol, e.coinbase) for e in coin_table],
    )


def rust_str(value: str) -> str:
    if '"' in value or "\\" in value:
        sys.exit(f"venue name {value!r} needs escaping; extend rust_str")
    return f'"{value}"'


def render(ordered: list[Entry], hl_table, kraken_table, coin_table) -> str:
    hl_live = len(hl_table)
    kraken_live = len(kraken_table)
    coin_live = len(coin_table)
    lines: list[str] = []
    lines.append("//! Generated symbol tables. DO NOT EDIT BY HAND.")
    lines.append("//!")
    lines.append("//! Regenerate with `python scripts/gen_symbols.py` (offline, from the")
    lines.append("//! recorded venue snapshots) or `--refresh` to re-read the venues first.")
    lines.append("//!")
    lines.append("//! The Rust tests in `crates/ap-data/tests/symbol_tables.rs` re-derive")
    lines.append("//! every table from the same snapshots and fail when this file drifts.")
    lines.append("//!")
    lines.append(f"//! Hyperliquid perps: {hl_live}")
    lines.append(f"//! Kraken USD pairs:   {kraken_live}")
    lines.append(f"//! Coinbase USD products: {coin_live}")
    lines.append(f"//! Universe symbols:   {len(ordered)}")
    lines.append("")
    lines.append("use ap_core::enums::AssetClass;")
    lines.append("")
    lines.append("use crate::symbols::{KrakenPair, UniverseEntry};")
    lines.append("")
    lines.append("/// Algo Pal symbol to Hyperliquid perp coin, sorted by symbol.")
    lines.append("#[rustfmt::skip]")
    lines.append("pub const SYMBOL_COINS: &[(&str, &str)] = &[")
    for symbol, coin in hl_table:
        lines.append(f"    ({rust_str(symbol)}, {rust_str(coin)}),")
    lines.append("];")
    lines.append("")
    lines.append("/// Algo Pal symbol to its full Kraken REST identity, sorted by symbol.")
    lines.append("#[rustfmt::skip]")
    lines.append("pub const KRAKEN_PAIRS: &[KrakenPair] = &[")
    for symbol, altname, key in kraken_table:
        lines.append(
            f"    KrakenPair {{ symbol: {rust_str(symbol)}, pair: {rust_str(altname)}, "
            f"result_key: {rust_str(key)} }},"
        )
    lines.append("];")
    lines.append("")
    lines.append("/// Algo Pal symbol to Coinbase product id, sorted by symbol.")
    lines.append("#[rustfmt::skip]")
    lines.append("pub const COINBASE_PRODUCTS: &[(&str, &str)] = &[")
    for symbol, product in coin_table:
        lines.append(f"    ({rust_str(symbol)}, {rust_str(product)}),")
    lines.append("];")
    lines.append("")
    lines.append("/// Every symbol the data plane can address, most liquid first.")
    lines.append("///")
    lines.append("/// A row is present when at least one venue lists it. `hyperliquid`,")
    lines.append("/// `kraken` and `coinbase` are the venue-side identifiers, and `None`")
    lines.append("/// means that venue does not list the symbol.")
    lines.append("#[rustfmt::skip]")
    lines.append("pub const UNIVERSE: &[UniverseEntry] = &[")
    for entry in ordered:
        class_name = {"CRYPTO": "Crypto", "FOREX": "Forex"}.get(entry.asset_class)
        if class_name is None:
            sys.exit(f"unexpected asset class {entry.asset_class}")
        hl = f"Some({rust_str(entry.hl)})" if entry.hl else "None"
        kraken = f"Some({rust_str(entry.kraken)})" if entry.kraken else "None"
        coinbase = f"Some({rust_str(entry.coinbase)})" if entry.coinbase else "None"
        lines.append(
            f"    UniverseEntry {{ symbol: {rust_str(entry.symbol)}, "
            f"base: {rust_str(entry.base)}, quote: {rust_str(entry.quote)}, "
            f"asset_class: AssetClass::{class_name}, hyperliquid: {hl}, "
            f"kraken: {kraken}, coinbase: {coinbase} }},"
        )
    lines.append("];")
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--refresh", action="store_true", help="re-read the venues first")
    parser.add_argument("--check", action="store_true", help="fail when tables.rs is stale")
    args = parser.parse_args()

    if args.refresh:
        refresh()
    ordered, hl_table, kraken_table, coin_table = build()
    text = render(ordered, hl_table, kraken_table, coin_table)

    if args.check:
        current = OUTPUT.read_text(encoding="utf-8") if OUTPUT.exists() else ""
        if current != text:
            sys.exit(f"{OUTPUT.relative_to(ROOT)} is stale; run python scripts/gen_symbols.py")
        print(f"tables.rs is current ({len(ordered)} symbols)")
        return 0

    OUTPUT.write_text(text, encoding="utf-8", newline="\n")
    combos: dict[str, int] = {}
    for entry in ordered:
        key = "+".join(
            name
            for name, flag in (("hl", entry.hl), ("kraken", entry.kraken), ("coinbase", entry.coinbase))
            if flag
        )
        combos[key] = combos.get(key, 0) + 1
    breakdown = ", ".join(f"{key} {count}" for key, count in sorted(combos.items()))
    print(
        f"wrote {OUTPUT.relative_to(ROOT)}: {len(ordered)} symbols "
        f"(hyperliquid {len(hl_table)}, kraken {len(kraken_table)}, "
        f"coinbase {len(coin_table)}; {breakdown})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
