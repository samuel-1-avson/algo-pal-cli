//! REST adapter construction is fallible: a builder or TLS failure surfaces as a
//! typed error instead of a silent fallback to a client with no timeout.

#![allow(clippy::expect_used)]

use ap_data::{
    COINBASE_EXCHANGE, CoinbaseRest, FxClient, HYPERLIQUID_MAINNET, HyperliquidRest, KRAKEN_PUBLIC,
    KrakenRest,
};

#[test]
fn constructors_return_results_and_build_working_adapters() {
    let coinbase = CoinbaseRest::new().expect("Coinbase client builds");
    assert_eq!(coinbase.base_url(), COINBASE_EXCHANGE);

    let kraken = KrakenRest::new().expect("Kraken client builds");
    assert_eq!(kraken.base_url(), KRAKEN_PUBLIC);

    let hyperliquid = HyperliquidRest::new().expect("Hyperliquid client builds");
    assert_eq!(hyperliquid.base_url(), HYPERLIQUID_MAINNET);

    let testnet = HyperliquidRest::testnet().expect("Hyperliquid testnet client builds");
    assert!(testnet.base_url().contains("-testnet"));
    assert_ne!(hyperliquid.base_url(), testnet.base_url());

    FxClient::new().expect("FX client builds");
}

#[cfg(feature = "unofficial-sources")]
#[test]
fn yahoo_constructor_returns_a_result() {
    ap_data::yahoo::YahooChart::new().expect("Yahoo client builds");
}
