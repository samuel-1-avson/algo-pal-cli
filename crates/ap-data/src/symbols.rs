//! Explicit Algo Pal symbol to Kraken REST pair map (audit L3).
//!
//! Kraken names one market three ways, and none of the names is derivable from
//! another:
//!
//! | Layer | `BTC/USD` | `EUR/USD` | `PAXG/USD` |
//! | --- | --- | --- | --- |
//! | REST request `pair=` (`altname`) | `XBTUSD` | `EURUSD` | `PAXGUSD` |
//! | REST response key (`AssetPairs` key) | `XXBTZUSD` | `ZEURZUSD` | `PAXGUSD` |
//! | WebSocket v2 `symbol` | `BTC/USD` | `EUR/USD` | `PAXG/USD` |
//!
//! Bitcoin is `XBT` on REST but `BTC` on WebSocket v2; fiat is `Z`-prefixed in
//! the canonical key but not in the request name; `PAXGUSD` has no prefix at
//! all. A leading-`X`/`Z` strip plus `includes()` — what the reference did — can
//! bind the wrong pair and cannot explain itself (audit finding L3). This table
//! is the only translation, and every lookup is exact string equality.
//!
//! The entries are every Kraken-listed instrument in the P2 cross-venue symbol
//! map (`docs/rust-tui/research/P2-calendars.md` §3) and were verified against a
//! recorded `GET /0/public/AssetPairs` response in
//! `crates/ap-data/tests/fixtures/kraken_rest/asset_pairs.json`.
//!
//! Adding an instrument is a table edit plus a fixture check. There is no
//! normalization, no case folding, no slash stripping, and no cross-venue
//! fallback: an unlisted symbol is [`DataError::InvalidRequest`] before any
//! request leaves the process.

use crate::source::DataError;

/// One internal symbol's full Kraken REST identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KrakenPair {
    /// Internal Algo Pal symbol, for example `BTC/USD`.
    pub symbol: &'static str,
    /// Kraken REST `pair` query value (the `altname` of the `AssetPairs` key),
    /// for example `XBTUSD`.
    pub pair: &'static str,
    /// Kraken REST response key (the canonical `AssetPairs` key), for example
    /// `XXBTZUSD`. Treated as opaque: it is stored, never derived.
    pub result_key: &'static str,
}

/// Every Kraken-listed instrument in the P2 registry/research map.
///
/// Ordered by internal symbol so the table can be checked line by line against
/// `docs/rust-tui/research/P2-calendars.md` §3.3.
pub const KRAKEN_PAIRS: &[KrakenPair] = &[
    KrakenPair {
        symbol: "BNB/USD",
        pair: "BNBUSD",
        result_key: "BNBUSD",
    },
    KrakenPair {
        symbol: "BTC/USD",
        pair: "XBTUSD",
        result_key: "XXBTZUSD",
    },
    KrakenPair {
        symbol: "DOGE/USD",
        pair: "XDGUSD",
        result_key: "XDGUSD",
    },
    KrakenPair {
        symbol: "ETH/USD",
        pair: "ETHUSD",
        result_key: "XETHZUSD",
    },
    KrakenPair {
        symbol: "EUR/USD",
        pair: "EURUSD",
        result_key: "ZEURZUSD",
    },
    KrakenPair {
        symbol: "GBP/USD",
        pair: "GBPUSD",
        result_key: "ZGBPZUSD",
    },
    KrakenPair {
        symbol: "PAXG/USD",
        pair: "PAXGUSD",
        result_key: "PAXGUSD",
    },
    KrakenPair {
        symbol: "SOL/USD",
        pair: "SOLUSD",
        result_key: "SOLUSD",
    },
    KrakenPair {
        symbol: "XRP/USD",
        pair: "XRPUSD",
        result_key: "XXRPZUSD",
    },
];

/// Resolves an internal symbol to its Kraken REST identity.
///
/// # Errors
///
/// Returns [`DataError::InvalidRequest`] naming `symbol` when the symbol is not
/// an exact entry in [`KRAKEN_PAIRS`]. The lookup never normalizes case or
/// separators, so `btc/usd`, `BTCUSD`, and `XBT/USD` are all rejected rather
/// than guessed.
pub fn kraken_pair_for_symbol(symbol: &str) -> Result<&'static KrakenPair, DataError> {
    KRAKEN_PAIRS
        .iter()
        .find(|entry| entry.symbol == symbol)
        .ok_or_else(|| DataError::InvalidRequest {
            field: "symbol",
            reason: format!("{symbol:?} is not mapped to a Kraken pair"),
        })
}

/// Resolves a Kraken REST identity back to its internal symbol.
///
/// Accepts both the request name (`XBTUSD`) and the response key (`XXBTZUSD`),
/// which is what a response map or an `AssetPairs` snapshot contains. Matching
/// is exact and case-sensitive; an unknown value returns `None`.
#[must_use]
pub fn symbol_for_kraken_pair(pair: &str) -> Option<&'static str> {
    KRAKEN_PAIRS
        .iter()
        .find(|entry| entry.pair == pair || entry.result_key == pair)
        .map(|entry| entry.symbol)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_internal_symbol_is_unique() {
        let mut seen = HashSet::new();
        for entry in KRAKEN_PAIRS {
            let symbol = entry.symbol;
            assert!(
                seen.insert(symbol),
                "internal symbol {symbol} appears more than once"
            );
        }
        assert_eq!(seen.len(), KRAKEN_PAIRS.len());
    }

    #[test]
    fn every_request_pair_is_unique() {
        let mut seen = HashSet::new();
        for entry in KRAKEN_PAIRS {
            let pair = entry.pair;
            assert!(seen.insert(pair), "pair {pair} appears more than once");
        }
        assert_eq!(seen.len(), KRAKEN_PAIRS.len());
    }

    #[test]
    fn every_result_key_is_unique() {
        let mut seen = HashSet::new();
        for entry in KRAKEN_PAIRS {
            let key = entry.result_key;
            assert!(seen.insert(key), "result key {key} appears more than once");
        }
        assert_eq!(seen.len(), KRAKEN_PAIRS.len());
    }

    #[test]
    fn request_pairs_and_result_keys_never_collide() {
        // A reverse lookup must be unambiguous even when one entry's response
        // key is another entry's request name. Within one entry the two names
        // may legitimately be identical (`BNBUSD` has no `X`/`Z` prefix).
        let mut owners = std::collections::HashMap::new();
        for entry in KRAKEN_PAIRS {
            for name in [entry.pair, entry.result_key] {
                if let Some(previous) = owners.insert(name, entry.symbol) {
                    assert_eq!(
                        previous, entry.symbol,
                        "{name} would resolve to both {previous} and {}",
                        entry.symbol
                    );
                }
            }
        }
    }

    #[test]
    fn maps_every_documented_kraken_instrument() {
        let expected = [
            ("BNB/USD", "BNBUSD", "BNBUSD"),
            ("BTC/USD", "XBTUSD", "XXBTZUSD"),
            ("DOGE/USD", "XDGUSD", "XDGUSD"),
            ("ETH/USD", "ETHUSD", "XETHZUSD"),
            ("EUR/USD", "EURUSD", "ZEURZUSD"),
            ("GBP/USD", "GBPUSD", "ZGBPZUSD"),
            ("PAXG/USD", "PAXGUSD", "PAXGUSD"),
            ("SOL/USD", "SOLUSD", "SOLUSD"),
            ("XRP/USD", "XRPUSD", "XXRPZUSD"),
        ];
        assert_eq!(KRAKEN_PAIRS.len(), expected.len());
        for (symbol, pair, result_key) in expected {
            let entry = kraken_pair_for_symbol(symbol).expect("documented symbol resolves");
            assert_eq!(entry.symbol, symbol);
            assert_eq!(entry.pair, pair);
            assert_eq!(entry.result_key, result_key);
        }
    }

    #[test]
    fn reverse_lookup_accepts_request_names_and_response_aliases() {
        assert_eq!(symbol_for_kraken_pair("XBTUSD"), Some("BTC/USD"));
        assert_eq!(symbol_for_kraken_pair("XXBTZUSD"), Some("BTC/USD"));
        assert_eq!(symbol_for_kraken_pair("EURUSD"), Some("EUR/USD"));
        assert_eq!(symbol_for_kraken_pair("ZEURZUSD"), Some("EUR/USD"));
        assert_eq!(symbol_for_kraken_pair("PAXGUSD"), Some("PAXG/USD"));
        assert_eq!(symbol_for_kraken_pair("XDGUSD"), Some("DOGE/USD"));
        assert_eq!(symbol_for_kraken_pair("NOTAPAIR"), None);
    }

    #[test]
    fn lookup_is_exact_and_never_normalizes() {
        for symbol in [
            "btc/usd", "BTCUSD", "BTC", "XBT/USD", " BTC/USD", "BTC/USD ", "BTC-USD",
        ] {
            let error =
                kraken_pair_for_symbol(symbol).expect_err("only the exact table entry is accepted");
            assert!(
                matches!(
                    error,
                    DataError::InvalidRequest {
                        field: "symbol",
                        ..
                    }
                ),
                "{symbol:?} must be rejected"
            );
        }
        for pair in ["xbtusd", "XXBTZUSD ", "BTC/USD", "XBT/USD"] {
            assert_eq!(
                symbol_for_kraken_pair(pair),
                None,
                "{pair:?} must be unknown"
            );
        }
    }
}
