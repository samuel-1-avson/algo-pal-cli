//! Instrument families: what a symbol *is* on a given venue (ADR-014).
//!
//! `BTC/USD` is two different instruments depending on where you look. On
//! Kraken and Coinbase it is the cash pair; on Hyperliquid it is the
//! perpetual, priced off the same underlying but with funding, a different
//! book, and a different last-traded print. A provider chain that mixes the two
//! would stream one tape and then, after a failover, a different one, so the
//! chain builder asks this module first and refuses the mix.
//!
//! The mapping is intentionally derived from the adapters' own symbol tables
//! rather than restated here: if a venue gains a pair, the family follows.

use ap_core::enums::ProviderId;

use crate::coinbase::CoinbaseRest;
use crate::hyperliquid::HyperliquidRest;
use crate::symbols::kraken_pair_for_symbol;

/// What kind of instrument a venue's mapping of a symbol refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum InstrumentFamily {
    /// Cash market: you own the thing, there is no funding and no expiry.
    Spot,
    /// Perpetual swap: no expiry, periodic funding, venue-specific book.
    Perp,
    /// Listed equity or fund, delayed and unofficial.
    Equity,
    /// A reference exchange rate, not a tradable instrument.
    Fx,
}

impl InstrumentFamily {
    /// The wire name, as used in config errors and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Spot => "spot",
            Self::Perp => "perp",
            Self::Equity => "equity",
            Self::Fx => "fx",
        }
    }
}

impl std::fmt::Display for InstrumentFamily {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The family `provider` would trade `symbol` as, or `None` when that venue
/// cannot serve the symbol at all.
#[must_use]
pub fn family_for(provider: ProviderId, symbol: &str) -> Option<InstrumentFamily> {
    match provider {
        ProviderId::Kraken => kraken_pair_for_symbol(symbol)
            .ok()
            .map(|_| InstrumentFamily::Spot),
        ProviderId::Coinbase => CoinbaseRest::product_for_symbol(symbol)
            .ok()
            .map(|_| InstrumentFamily::Spot),
        ProviderId::Hyperliquid => HyperliquidRest::coin_for_symbol(symbol)
            .ok()
            .map(|_| InstrumentFamily::Perp),
        ProviderId::YahooFinance => Some(InstrumentFamily::Equity),
        ProviderId::EcbFrankfurter | ProviderId::OpenErApi | ProviderId::FxReference => {
            Some(InstrumentFamily::Fx)
        }
        // `ProviderId` is non-exhaustive: a provider added later has no symbol
        // table here yet, so it cannot serve anything rather than guessing.
        _ => None,
    }
}

/// Why a chain cannot serve the symbols it was configured for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FamilyError {
    /// The chain is empty; there is nothing to ask.
    Empty,
    /// No symbols were given, so there is no instrument to classify.
    NoSymbols,
    /// A member cannot serve a subscribed symbol, so it could never stream it.
    Unsupported {
        /// The member that cannot serve the symbol.
        provider: ProviderId,
        /// The symbol it cannot serve.
        symbol: String,
    },
    /// Two members would stream different instruments under one internal symbol.
    Mixed {
        /// The internal symbol they disagree about.
        symbol: String,
        /// The first member and the family it would stream.
        first: (ProviderId, InstrumentFamily),
        /// The member that disagrees.
        second: (ProviderId, InstrumentFamily),
    },
    /// The symbols themselves span families, so one session cannot hold them.
    Ambiguous {
        /// The first symbol and its family.
        first: (String, InstrumentFamily),
        /// The symbol that belongs elsewhere.
        second: (String, InstrumentFamily),
    },
}

impl std::fmt::Display for FamilyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("the provider chain is empty"),
            Self::NoSymbols => f.write_str("no symbols were given to classify"),
            Self::Unsupported { provider, symbol } => write!(
                f,
                "{provider:?} cannot serve `{symbol}`; drop it from the chain or drop the symbol"
            ),
            Self::Mixed {
                symbol,
                first,
                second,
            } => write!(
                f,
                "`{symbol}` is {} on {:?} but {} on {:?}; one chain cannot stream both",
                first.1, first.0, second.1, second.0
            ),
            Self::Ambiguous { first, second } => write!(
                f,
                "`{}` is {} but `{}` is {}; one session cannot span two instrument families",
                first.0, first.1, second.0, second.1
            ),
        }
    }
}

impl std::error::Error for FamilyError {}

/// Checks that every member of `chain` serves every symbol in `symbols` as the
/// same instrument family, and returns that family.
///
/// # Errors
///
/// - [`FamilyError::Empty`] when the chain has no members.
/// - [`FamilyError::Unsupported`] when a member cannot serve a symbol.
/// - [`FamilyError::Mixed`] when two members disagree about what a symbol is.
/// - [`FamilyError::Ambiguous`] when the symbols themselves span families.
pub fn resolve_chain_family(
    chain: &[ProviderId],
    symbols: &[String],
) -> Result<InstrumentFamily, FamilyError> {
    if chain.is_empty() {
        return Err(FamilyError::Empty);
    }
    if symbols.is_empty() {
        return Err(FamilyError::NoSymbols);
    }

    let mut session: Option<(String, InstrumentFamily)> = None;

    for symbol in symbols {
        let mut agreed: Option<(ProviderId, InstrumentFamily)> = None;
        for &provider in chain {
            let Some(family) = family_for(provider, symbol) else {
                return Err(FamilyError::Unsupported {
                    provider,
                    symbol: symbol.clone(),
                });
            };
            match agreed {
                None => agreed = Some((provider, family)),
                Some((first_provider, first_family)) if first_family != family => {
                    return Err(FamilyError::Mixed {
                        symbol: symbol.clone(),
                        first: (first_provider, first_family),
                        second: (provider, family),
                    });
                }
                Some(_) => {}
            }
        }
        let Some((_, family)) = agreed else {
            // `symbols` is not empty here and `chain` is not empty, so this is
            // unreachable; keep it total rather than panicking.
            return Err(FamilyError::Empty);
        };
        match &session {
            None => session = Some((symbol.clone(), family)),
            Some((first_symbol, first_family)) if *first_family != family => {
                return Err(FamilyError::Ambiguous {
                    first: (first_symbol.clone(), *first_family),
                    second: (symbol.clone(), family),
                });
            }
            Some(_) => {}
        }
    }

    // Every symbol resolved and they agree; `symbols` is non-empty, so the
    // session was set on the first iteration.
    match session {
        Some((_, family)) => Ok(family),
        None => Err(FamilyError::NoSymbols),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn symbols(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn kraken_and_coinbase_agree_that_btc_is_spot() {
        let family = resolve_chain_family(
            &[ProviderId::Kraken, ProviderId::Coinbase],
            &symbols(&["BTC/USD"]),
        )
        .unwrap();
        assert_eq!(family, InstrumentFamily::Spot);
    }

    #[test]
    fn hyperliquid_alone_streams_the_perp() {
        let family =
            resolve_chain_family(&[ProviderId::Hyperliquid], &symbols(&["BTC/USD"])).unwrap();
        assert_eq!(family, InstrumentFamily::Perp);
    }

    #[test]
    fn a_spot_perp_chain_is_refused_and_names_both() {
        let error = resolve_chain_family(
            &[ProviderId::Kraken, ProviderId::Hyperliquid],
            &symbols(&["BTC/USD"]),
        )
        .unwrap_err();
        assert_eq!(
            error,
            FamilyError::Mixed {
                symbol: "BTC/USD".to_owned(),
                first: (ProviderId::Kraken, InstrumentFamily::Spot),
                second: (ProviderId::Hyperliquid, InstrumentFamily::Perp),
            }
        );
        let text = error.to_string();
        assert!(text.contains("spot") && text.contains("perp"), "{text}");
    }

    #[test]
    fn a_member_that_cannot_serve_the_symbol_is_refused() {
        let error = resolve_chain_family(
            &[ProviderId::Kraken, ProviderId::Hyperliquid],
            &symbols(&["SPY"]),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            FamilyError::Unsupported {
                provider: ProviderId::Kraken,
                ..
            }
        ));
    }

    #[test]
    fn an_unknown_symbol_is_unsupported_everywhere() {
        let error =
            resolve_chain_family(&[ProviderId::Kraken], &symbols(&["NOT/A_SYMBOL"])).unwrap_err();
        assert!(matches!(error, FamilyError::Unsupported { .. }));
    }

    #[test]
    fn two_spot_symbols_share_a_family() {
        let error =
            resolve_chain_family(&[ProviderId::Kraken], &symbols(&["BTC/USD", "EUR/USD"])).unwrap();
        // Both are spot on Kraken, so this pair is legal.
        assert_eq!(error, InstrumentFamily::Spot);

        let error =
            resolve_chain_family(&[ProviderId::Hyperliquid], &symbols(&["SPY"])).unwrap_err();
        assert!(matches!(error, FamilyError::Unsupported { .. }));
    }

    #[test]
    fn an_empty_chain_is_refused() {
        assert_eq!(
            resolve_chain_family(&[], &symbols(&["BTC/USD"])),
            Err(FamilyError::Empty)
        );
    }

    #[test]
    fn no_symbols_is_refused() {
        assert_eq!(
            resolve_chain_family(&[ProviderId::Kraken], &[]),
            Err(FamilyError::NoSymbols)
        );
    }

    #[test]
    fn an_equity_chain_is_equity() {
        let family = resolve_chain_family(&[ProviderId::YahooFinance], &symbols(&["SPY"])).unwrap();
        assert_eq!(family, InstrumentFamily::Equity);
    }
}
