//! Static instrument registry loaded from `instruments.toml`.
//!
//! The registry is data, not a service: it is compiled into the binary with
//! `include_str!` and validated on load. Live quotes belong in `MarketQuote`.
//!
//! `instruments.toml` is a verbatim port of `lib/market/instruments.ts` (the
//! frozen TypeScript reference): every reference value is preserved. The one
//! added field is `session_calendar`, the venue session that the scheduler and
//! bar builder use (`docs/rust-tui/TARGET_ARCHITECTURE.md`, sections 6.1 and
//! 6.3).
//!
//! # Invariants
//!
//! [`InstrumentRegistry::load`] rejects a document that does not contain exactly
//! [`EXPECTED_INSTRUMENT_COUNT`] instruments, repeats a symbol (compared
//! case-insensitively), names a calendar outside [`SessionCalendar::ALL`],
//! carries a non-positive tick or lot size, uses a display precision above
//! [`MAX_DISPLAY_PRECISION`], or caps leverage at a non-finite or non-positive
//! value. A registry that loads is safe to index by symbol and to size orders
//! against.

use std::{collections::HashSet, fmt};

use serde::{Deserialize, Serialize};

use crate::{
    enums::{AssetClass, InstrumentType, ProviderId},
    error::CoreError,
    money::{Price, Qty},
    types::Instrument,
};

/// Exact number of instruments a valid registry contains.
///
/// The reference registry (`lib/market/instruments.ts`) defines 33 instruments;
/// the count is part of the parity contract.
pub const EXPECTED_INSTRUMENT_COUNT: usize = 33;

/// Maximum display precision accepted for prices and quantities.
///
/// Matches [`crate::money::MAX_PRICE_SCALE`] and [`crate::money::MAX_QTY_SCALE`]:
/// a longer precision can never be represented exactly.
pub const MAX_DISPLAY_PRECISION: u8 = 18;

/// Trading-session calendar that governs when an instrument's venue is open.
///
/// The identifiers are stable strings: they are written in `instruments.toml`
/// and, from Phase 2, read by the scheduler and the bar builder to decide
/// session boundaries and annualization. [`Instrument::session_calendar`] keeps
/// the identifier as a `String` for wire compatibility; parse it with
/// [`SessionCalendar::parse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum SessionCalendar {
    /// Continuous trading, 24 hours a day and 7 days a week (crypto venues).
    #[serde(rename = "CRYPTO_24_7")]
    Crypto24x7,
    /// Global foreign exchange, Sunday 17:00 to Friday 17:00 New York time.
    #[serde(rename = "FX_24_5")]
    Fx24x5,
    /// United States equity regular session, 09:30-16:00 New York time.
    UsEquities,
    /// COMEX futures, Sunday-Friday 18:00-17:00 New York time.
    ComexFutures,
    /// NYMEX futures, Sunday-Friday 18:00-17:00 New York time.
    NymexFutures,
    /// ICE futures, Sunday-Friday 18:00-17:00 New York time.
    IceFutures,
    /// London Stock Exchange, 08:00-16:30 London time.
    LseEquities,
    /// Xetra, 09:00-17:30 Frankfurt time.
    XetraEquities,
    /// Tokyo Stock Exchange, 09:00-15:00 Tokyo time.
    TseEquities,
    /// CBOE index session, 08:30-15:15 Chicago time.
    CboeIndices,
}

impl SessionCalendar {
    /// Every supported calendar, in declaration order.
    pub const ALL: [Self; 10] = [
        Self::Crypto24x7,
        Self::Fx24x5,
        Self::UsEquities,
        Self::ComexFutures,
        Self::NymexFutures,
        Self::IceFutures,
        Self::LseEquities,
        Self::XetraEquities,
        Self::TseEquities,
        Self::CboeIndices,
    ];

    /// The stable identifier written in `instruments.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Crypto24x7 => "CRYPTO_24_7",
            Self::Fx24x5 => "FX_24_5",
            Self::UsEquities => "US_EQUITIES",
            Self::ComexFutures => "COMEX_FUTURES",
            Self::NymexFutures => "NYMEX_FUTURES",
            Self::IceFutures => "ICE_FUTURES",
            Self::LseEquities => "LSE_EQUITIES",
            Self::XetraEquities => "XETRA_EQUITIES",
            Self::TseEquities => "TSE_EQUITIES",
            Self::CboeIndices => "CBOE_INDICES",
        }
    }

    /// Parses a calendar identifier, ignoring case and surrounding whitespace.
    ///
    /// Returns `None` for an identifier outside [`SessionCalendar::ALL`]; the
    /// registry loader turns that into [`InstrumentError::UnknownCalendar`].
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let needle = raw.trim();
        Self::ALL
            .into_iter()
            .find(|calendar| needle.eq_ignore_ascii_case(calendar.as_str()))
    }
}

impl fmt::Display for SessionCalendar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Failure modes of [`InstrumentRegistry::load`] and
/// [`InstrumentRegistry::from_toml_str`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum InstrumentError {
    /// The document is not valid TOML or does not match the registry schema.
    #[error("could not parse instruments.toml: {0}")]
    Parse(#[from] toml::de::Error),

    /// The registry does not contain exactly [`EXPECTED_INSTRUMENT_COUNT`].
    #[error(
        "instrument registry needs exactly {expected} instruments: the header declares {declared} and the file contains {found}"
    )]
    WrongCount {
        /// Required instrument count.
        expected: usize,
        /// Count declared in the document header.
        declared: usize,
        /// Number of `[[instrument]]` tables found.
        found: usize,
    },

    /// Two instruments share a symbol, compared case-insensitively.
    #[error("duplicate instrument symbol {symbol}")]
    DuplicateSymbol {
        /// Symbol that appeared more than once.
        symbol: String,
    },

    /// An instrument names a calendar outside [`SessionCalendar::ALL`].
    #[error("instrument {symbol} names unknown session calendar {calendar}")]
    UnknownCalendar {
        /// Instrument that carries the bad identifier.
        symbol: String,
        /// Identifier as written in the document.
        calendar: String,
    },

    /// A tick size or lot size is zero or negative.
    #[error("instrument {symbol} has non-positive {field} {value}")]
    NonPositiveTickOrLot {
        /// Instrument that carries the bad value.
        symbol: String,
        /// Either `tick_size` or `lot_size`.
        field: &'static str,
        /// Value as written in the document.
        value: String,
    },

    /// A tick size or lot size is not a valid exact decimal.
    #[error("instrument {symbol} has unparseable {field} {value}")]
    InvalidTickOrLot {
        /// Instrument that carries the bad value.
        symbol: String,
        /// Either `tick_size` or `lot_size`.
        field: &'static str,
        /// Value as written in the document.
        value: String,
        /// Underlying money-layer error.
        #[source]
        source: CoreError,
    },

    /// A display precision exceeds [`MAX_DISPLAY_PRECISION`].
    #[error("instrument {symbol} has {field} {value}, above the maximum of {max}")]
    PrecisionOutOfRange {
        /// Instrument that carries the bad value.
        symbol: String,
        /// Either `price_precision` or `qty_precision`.
        field: &'static str,
        /// Value as written in the document.
        value: u8,
        /// Maximum accepted precision.
        max: u8,
    },

    /// `max_leverage` is not a finite positive number.
    #[error("instrument {symbol} has max_leverage {value}, which is not finite and positive")]
    InvalidMaxLeverage {
        /// Instrument that carries the bad value.
        symbol: String,
        /// Value as written in the document.
        value: f64,
    },
}

/// Validated, immutable instrument registry.
///
/// Construct it with [`InstrumentRegistry::load`], which reads the registry
/// compiled into the binary, or with [`InstrumentRegistry::from_toml_str`] for
/// an already loaded document (tests, fixtures). All field values are exact:
/// prices and quantities are [`Price`]/[`Qty`], never binary floats.
#[derive(Debug, Clone)]
pub struct InstrumentRegistry {
    /// Instruments in document order; symbols are unique case-insensitively.
    instruments: Vec<Instrument>,
}

impl InstrumentRegistry {
    /// Loads the registry compiled into the binary.
    ///
    /// # Errors
    ///
    /// Returns [`InstrumentError`] when the embedded `instruments.toml` fails
    /// schema or invariant validation.
    pub fn load() -> Result<Self, InstrumentError> {
        Self::from_toml_str(include_str!("../instruments.toml"))
    }

    /// Parses and validates a registry document.
    ///
    /// # Errors
    ///
    /// Returns [`InstrumentError`] for malformed TOML, a wrong instrument
    /// count, duplicate symbols, an unknown session calendar, a non-positive
    /// or unparseable tick or lot size, an out-of-range display precision, or a
    /// non-finite or non-positive leverage cap.
    pub fn from_toml_str(text: &str) -> Result<Self, InstrumentError> {
        let file = toml::from_str::<RegistryFile>(text)?;
        Self::from_file(file)
    }

    /// Validates a deserialized document and builds the registry.
    fn from_file(file: RegistryFile) -> Result<Self, InstrumentError> {
        let found = file.instruments.len();
        if file.count != EXPECTED_INSTRUMENT_COUNT || found != EXPECTED_INSTRUMENT_COUNT {
            return Err(InstrumentError::WrongCount {
                expected: EXPECTED_INSTRUMENT_COUNT,
                declared: file.count,
                found,
            });
        }

        let mut instruments = Vec::with_capacity(found);
        let mut seen: HashSet<String> = HashSet::with_capacity(found);
        for raw in file.instruments {
            if !seen.insert(raw.symbol.to_ascii_uppercase()) {
                return Err(InstrumentError::DuplicateSymbol { symbol: raw.symbol });
            }
            instruments.push(raw.into_instrument()?);
        }

        Ok(Self { instruments })
    }

    /// Looks up an instrument by symbol, ignoring case and outer whitespace.
    ///
    /// Returns `None` when no instrument has that symbol. The scan is linear:
    /// the registry holds [`EXPECTED_INSTRUMENT_COUNT`] entries, so an index
    /// would cost more state than it saves.
    #[must_use]
    pub fn get(&self, symbol: &str) -> Option<&Instrument> {
        let needle = symbol.trim();
        self.instruments
            .iter()
            .find(|instrument| instrument.symbol.eq_ignore_ascii_case(needle))
    }

    /// Iterates over the instruments of one asset class, in document order.
    pub fn by_asset_class(&self, asset_class: AssetClass) -> impl Iterator<Item = &Instrument> {
        self.instruments
            .iter()
            .filter(move |instrument| instrument.asset_class == asset_class)
    }

    /// Number of instruments in the registry.
    #[must_use]
    pub fn len(&self) -> usize {
        self.instruments.len()
    }

    /// Returns `true` when the registry holds no instruments.
    ///
    /// A loaded registry is never empty; the method exists for the usual
    /// slice-style pairing with [`Self::len`].
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.instruments.is_empty()
    }

    /// Iterates over every instrument in document order.
    pub fn iter(&self) -> std::slice::Iter<'_, Instrument> {
        self.instruments.iter()
    }
}

impl<'a> IntoIterator for &'a InstrumentRegistry {
    type Item = &'a Instrument;
    type IntoIter = std::slice::Iter<'a, Instrument>;

    /// Iterates over every instrument in document order.
    fn into_iter(self) -> Self::IntoIter {
        self.instruments.iter()
    }
}

/// Deserialization mirror of the `instruments.toml` document.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
struct RegistryFile {
    /// Number of `[[instrument]]` tables the document claims to contain.
    count: usize,
    /// Instrument entries, one `[[instrument]]` table each.
    #[serde(rename = "instrument")]
    instruments: Vec<RawInstrument>,
}

/// Deserialization mirror of one `[[instrument]]` table.
///
/// Money and quantity fields stay strings here so the loader can route them
/// through [`Price`] and [`Qty`] instead of a binary float. Validation happens
/// in [`RawInstrument::into_instrument`].
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
struct RawInstrument {
    symbol: String,
    name: String,
    provider: ProviderId,
    provider_symbol: String,
    instrument_type: InstrumentType,
    exchange: String,
    asset_class: AssetClass,
    base_currency: String,
    quote_currency: String,
    tick_size: String,
    lot_size: String,
    contract_multiplier: f64,
    trading_hours: String,
    session_calendar: String,
    max_leverage: f64,
    price_precision: u8,
    qty_precision: u8,
    settlement_currency: String,
    tradable_in_paper: bool,
    #[serde(default)]
    tradable_note: Option<String>,
    has_order_book: bool,
}

impl RawInstrument {
    /// Validates one entry and converts it into an [`Instrument`].
    fn into_instrument(self) -> Result<Instrument, InstrumentError> {
        let tick_size = parse_positive_price(&self.symbol, &self.tick_size)?;
        let lot_size = parse_positive_qty(&self.symbol, &self.lot_size)?;
        let calendar = SessionCalendar::parse(&self.session_calendar).ok_or_else(|| {
            InstrumentError::UnknownCalendar {
                symbol: self.symbol.clone(),
                calendar: self.session_calendar.clone(),
            }
        })?;
        validate_precision(&self.symbol, "price_precision", self.price_precision)?;
        validate_precision(&self.symbol, "qty_precision", self.qty_precision)?;
        if !self.max_leverage.is_finite() || self.max_leverage <= 0.0 {
            return Err(InstrumentError::InvalidMaxLeverage {
                symbol: self.symbol,
                value: self.max_leverage,
            });
        }

        Ok(Instrument {
            symbol: self.symbol,
            name: self.name,
            provider: self.provider,
            provider_symbol: self.provider_symbol,
            instrument_type: self.instrument_type,
            exchange: self.exchange,
            asset_class: self.asset_class,
            base_currency: self.base_currency,
            quote_currency: self.quote_currency,
            tick_size,
            lot_size,
            contract_multiplier: self.contract_multiplier,
            trading_hours: self.trading_hours,
            session_calendar: Some(calendar.as_str().to_owned()),
            max_leverage: self.max_leverage,
            price_precision: self.price_precision,
            qty_precision: self.qty_precision,
            settlement_currency: self.settlement_currency,
            tradable_in_paper: self.tradable_in_paper,
            tradable_note: self.tradable_note,
            has_order_book: self.has_order_book,
        })
    }
}

/// Parses a tick size and rejects a non-positive value.
fn parse_positive_price(symbol: &str, raw: &str) -> Result<Price, InstrumentError> {
    let price = raw
        .parse::<Price>()
        .map_err(|source| InstrumentError::InvalidTickOrLot {
            symbol: symbol.to_owned(),
            field: "tick_size",
            value: raw.to_owned(),
            source,
        })?;
    if !price.is_positive() {
        return Err(InstrumentError::NonPositiveTickOrLot {
            symbol: symbol.to_owned(),
            field: "tick_size",
            value: raw.to_owned(),
        });
    }
    Ok(price)
}

/// Parses a lot size and rejects a non-positive value.
fn parse_positive_qty(symbol: &str, raw: &str) -> Result<Qty, InstrumentError> {
    let qty = raw
        .parse::<Qty>()
        .map_err(|source| InstrumentError::InvalidTickOrLot {
            symbol: symbol.to_owned(),
            field: "lot_size",
            value: raw.to_owned(),
            source,
        })?;
    if !qty.is_positive() {
        return Err(InstrumentError::NonPositiveTickOrLot {
            symbol: symbol.to_owned(),
            field: "lot_size",
            value: raw.to_owned(),
        });
    }
    Ok(qty)
}

/// Rejects a display precision that exceeds [`MAX_DISPLAY_PRECISION`].
fn validate_precision(symbol: &str, field: &'static str, value: u8) -> Result<(), InstrumentError> {
    if value > MAX_DISPLAY_PRECISION {
        return Err(InstrumentError::PrecisionOutOfRange {
            symbol: symbol.to_owned(),
            field,
            value,
            max: MAX_DISPLAY_PRECISION,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::float_cmp
    )]

    use std::collections::HashSet;

    use super::*;

    /// Parses an exact test price.
    fn price(text: &str) -> Price {
        text.parse().expect("test price is valid")
    }

    /// Parses an exact test quantity.
    fn qty(text: &str) -> Qty {
        text.parse().expect("test quantity is valid")
    }

    /// Loads the compiled-in registry, which every full-registry test uses.
    fn registry() -> InstrumentRegistry {
        InstrumentRegistry::load().expect("embedded registry loads")
    }

    /// Test builder for one synthetic `[[instrument]]` table.
    #[derive(Debug, Clone)]
    struct Synthetic {
        symbol: String,
        session_calendar: String,
        tick_size: String,
        lot_size: String,
        price_precision: u8,
        qty_precision: u8,
        max_leverage: f64,
    }

    impl Synthetic {
        /// A valid equity-shaped entry with conservative defaults.
        fn new(symbol: &str) -> Self {
            Self {
                symbol: symbol.to_owned(),
                session_calendar: "US_EQUITIES".to_owned(),
                tick_size: "0.01".to_owned(),
                lot_size: "1".to_owned(),
                price_precision: 2,
                qty_precision: 0,
                max_leverage: 1.0,
            }
        }

        fn with_session_calendar(mut self, calendar: &str) -> Self {
            self.session_calendar = calendar.to_owned();
            self
        }

        fn with_tick_size(mut self, tick_size: &str) -> Self {
            self.tick_size = tick_size.to_owned();
            self
        }

        fn with_lot_size(mut self, lot_size: &str) -> Self {
            self.lot_size = lot_size.to_owned();
            self
        }

        fn with_price_precision(mut self, precision: u8) -> Self {
            self.price_precision = precision;
            self
        }

        fn with_qty_precision(mut self, precision: u8) -> Self {
            self.qty_precision = precision;
            self
        }

        fn with_max_leverage(mut self, leverage: f64) -> Self {
            self.max_leverage = leverage;
            self
        }

        /// Renders the entry as a TOML `[[instrument]]` table.
        fn render(&self) -> String {
            let symbol = self.symbol.as_str();
            let session_calendar = self.session_calendar.as_str();
            let tick_size = self.tick_size.as_str();
            let lot_size = self.lot_size.as_str();
            let price_precision = self.price_precision;
            let qty_precision = self.qty_precision;
            let max_leverage = self.max_leverage;
            format!(
                "[[instrument]]
symbol = \"{symbol}\"
name = \"Synthetic Instrument\"
provider = \"YAHOO_FINANCE\"
provider_symbol = \"{symbol}\"
instrument_type = \"EQUITY\"
exchange = \"Test Exchange\"
asset_class = \"STOCKS\"
base_currency = \"TST\"
quote_currency = \"USD\"
tick_size = \"{tick_size}\"
lot_size = \"{lot_size}\"
contract_multiplier = 1.0
trading_hours = \"Mon-Fri 09:30-16:00 ET\"
session_calendar = \"{session_calendar}\"
max_leverage = {max_leverage:?}
price_precision = {price_precision}
qty_precision = {qty_precision}
settlement_currency = \"USD\"
tradable_in_paper = true
has_order_book = false
"
            )
        }
    }

    /// Builds a document from `entries` with an explicit header count.
    fn document(count: usize, entries: &[String]) -> String {
        format!("count = {count}\n{}", entries.concat())
    }

    /// Builds a document holding one entry under test plus filler entries.
    fn document_with(entry: &Synthetic) -> String {
        let mut entries: Vec<String> = (0..EXPECTED_INSTRUMENT_COUNT)
            .map(|index| Synthetic::new(&format!("TEST/{index:02}")).render())
            .collect();
        entries[0] = entry.render();
        document(EXPECTED_INSTRUMENT_COUNT, &entries)
    }

    #[test]
    fn registry_contains_the_reference_instrument_count() {
        let registry = registry();

        assert_eq!(registry.len(), EXPECTED_INSTRUMENT_COUNT);
        assert_eq!(registry.len(), 33);
        assert!(!registry.is_empty());
        assert_eq!(registry.iter().count(), EXPECTED_INSTRUMENT_COUNT);
    }

    #[test]
    fn registry_symbols_are_unique_case_insensitively() {
        let registry = registry();
        let unique: HashSet<String> = registry
            .iter()
            .map(|instrument| instrument.symbol.to_ascii_uppercase())
            .collect();

        assert_eq!(unique.len(), registry.len());
    }

    #[test]
    fn btc_usd_matches_the_reference_registry() {
        let registry = registry();
        let btc = registry.get("BTC/USD").expect("BTC/USD is registered");

        assert_eq!(btc.name, "Bitcoin Perpetual");
        assert_eq!(btc.provider, ProviderId::Hyperliquid);
        assert_eq!(btc.provider_symbol, "BTC");
        assert_eq!(btc.instrument_type, InstrumentType::Perpetual);
        assert_eq!(btc.exchange, "Hyperliquid");
        assert_eq!(btc.asset_class, AssetClass::Crypto);
        assert_eq!(btc.base_currency, "BTC");
        assert_eq!(btc.quote_currency, "USD");
        assert_eq!(btc.tick_size, price("1"));
        assert_eq!(btc.lot_size, qty("0.0001"));
        assert_eq!(btc.contract_multiplier, 1.0);
        assert_eq!(btc.trading_hours, "24/7 UTC");
        assert_eq!(btc.session_calendar.as_deref(), Some("CRYPTO_24_7"));
        assert_eq!(btc.max_leverage, 1.0);
        assert_eq!(btc.price_precision, 1);
        assert_eq!(btc.qty_precision, 4);
        assert_eq!(btc.settlement_currency, "USDC");
        assert!(btc.tradable_in_paper);
        assert_eq!(btc.tradable_note, None);
        assert!(btc.has_order_book);
    }

    #[test]
    fn eth_usd_matches_the_reference_registry() {
        let registry = registry();
        let eth = registry.get("ETH/USD").expect("ETH/USD is registered");

        assert_eq!(eth.provider, ProviderId::Hyperliquid);
        assert_eq!(eth.instrument_type, InstrumentType::Perpetual);
        assert_eq!(eth.tick_size, price("0.1"));
        assert_eq!(eth.lot_size, qty("0.001"));
        assert_eq!(eth.price_precision, 2);
        assert_eq!(eth.qty_precision, 3);
        assert_eq!(eth.settlement_currency, "USDC");
        assert_eq!(eth.session_calendar.as_deref(), Some("CRYPTO_24_7"));
    }

    #[test]
    fn eur_usd_matches_the_reference_registry() {
        let registry = registry();
        let eur = registry.get("EUR/USD").expect("EUR/USD is registered");

        assert_eq!(eur.name, "Euro / US Dollar");
        assert_eq!(eur.provider, ProviderId::Kraken);
        assert_eq!(eur.provider_symbol, "EURUSD");
        assert_eq!(eur.instrument_type, InstrumentType::FxPair);
        assert_eq!(eur.exchange, "Kraken FX");
        assert_eq!(eur.asset_class, AssetClass::Forex);
        assert_eq!(eur.tick_size, price("0.00001"));
        assert_eq!(eur.lot_size, qty("10"));
        assert_eq!(eur.trading_hours, "24/5 FX (Kraken 24/7)");
        assert_eq!(eur.session_calendar.as_deref(), Some("FX_24_5"));
        assert_eq!(eur.price_precision, 5);
        assert_eq!(eur.qty_precision, 0);
        assert_eq!(eur.settlement_currency, "USD");
        assert_eq!(eur.tradable_note, None);
        assert!(eur.tradable_in_paper);
        assert!(eur.has_order_book);
    }

    #[test]
    fn spy_etf_matches_the_reference_registry() {
        let registry = registry();
        let spy = registry.get("SPY").expect("SPY is registered");

        assert_eq!(spy.name, "SPDR S&P 500 ETF Trust");
        assert_eq!(spy.provider, ProviderId::YahooFinance);
        assert_eq!(spy.instrument_type, InstrumentType::Etf);
        assert_eq!(spy.exchange, "NYSE Arca");
        assert_eq!(spy.asset_class, AssetClass::Stocks);
        assert_eq!(spy.tick_size, price("0.01"));
        assert_eq!(spy.lot_size, qty("1"));
        assert_eq!(spy.trading_hours, "Mon-Fri 09:30-16:00 ET");
        assert_eq!(spy.session_calendar.as_deref(), Some("US_EQUITIES"));
        assert_eq!(
            spy.tradable_note.as_deref(),
            Some("Tradable ETF tracking S&P 500 (delayed feed)")
        );
        assert!(spy.tradable_in_paper);
        assert!(!spy.has_order_book);
    }

    #[test]
    fn paxg_spot_matches_the_reference_registry() {
        let registry = registry();
        let paxg = registry.get("PAXG/USD").expect("PAXG/USD is registered");

        assert_eq!(paxg.name, "PAX Gold (Tokenized Gold Spot)");
        assert_eq!(paxg.provider, ProviderId::Kraken);
        assert_eq!(paxg.provider_symbol, "PAXGUSD");
        assert_eq!(paxg.instrument_type, InstrumentType::Spot);
        assert_eq!(paxg.exchange, "Kraken");
        assert_eq!(paxg.asset_class, AssetClass::Commodities);
        assert_eq!(paxg.tick_size, price("0.1"));
        assert_eq!(paxg.lot_size, qty("0.01"));
        assert_eq!(paxg.price_precision, 2);
        assert_eq!(paxg.qty_precision, 3);
        assert_eq!(paxg.settlement_currency, "USD");
        assert_eq!(paxg.session_calendar.as_deref(), Some("CRYPTO_24_7"));
        assert_eq!(
            paxg.tradable_note.as_deref(),
            Some("1:1 physical gold-backed ERC-20 token on Kraken")
        );
        assert!(paxg.has_order_book);
    }

    #[test]
    fn xau_futures_matches_the_reference_registry() {
        let registry = registry();
        let xau = registry.get("XAU/USD").expect("XAU/USD is registered");

        assert_eq!(xau.name, "Gold Futures (COMEX GC=F)");
        assert_eq!(xau.provider, ProviderId::YahooFinance);
        assert_eq!(xau.provider_symbol, "GC=F");
        assert_eq!(xau.instrument_type, InstrumentType::Futures);
        assert_eq!(xau.exchange, "COMEX");
        assert_eq!(xau.asset_class, AssetClass::Commodities);
        assert_eq!(xau.base_currency, "XAU");
        assert_eq!(xau.tick_size, price("0.1"));
        assert_eq!(xau.lot_size, qty("0.1"));
        assert_eq!(xau.price_precision, 2);
        assert_eq!(xau.qty_precision, 2);
        assert_eq!(xau.session_calendar.as_deref(), Some("COMEX_FUTURES"));
        assert_eq!(
            xau.tradable_note.as_deref(),
            Some("COMEX GC=F continuous futures feed (delayed)")
        );
        assert!(!xau.has_order_book);
    }

    #[test]
    fn session_calendar_ids_are_canonical() {
        assert_eq!(SessionCalendar::ALL.len(), 10);

        for calendar in SessionCalendar::ALL {
            let json = serde_json::to_string(&calendar).expect("calendar serializes");
            assert_eq!(json, format!("\"{}\"", calendar.as_str()));
            let back: SessionCalendar = serde_json::from_str(&json).expect("calendar deserializes");
            assert_eq!(back, calendar);
            assert_eq!(SessionCalendar::parse(calendar.as_str()), Some(calendar));
        }

        assert_eq!(
            SessionCalendar::parse("crypto_24_7"),
            Some(SessionCalendar::Crypto24x7)
        );
        assert_eq!(SessionCalendar::parse("MARS_EQUITIES"), None);
    }

    #[test]
    fn every_instrument_names_a_known_session_calendar() {
        let registry = registry();

        for instrument in &registry {
            let calendar = instrument
                .session_calendar
                .as_deref()
                .expect("every instrument declares a session calendar");
            let parsed =
                SessionCalendar::parse(calendar).expect("session calendar is in the known set");
            assert_eq!(
                parsed.as_str(),
                calendar,
                "{} has a non-canonical calendar id",
                instrument.symbol
            );
        }
    }

    #[test]
    fn session_calendars_follow_each_venue() {
        let registry = registry();
        let cases = [
            ("BTC/USD", SessionCalendar::Crypto24x7),
            ("PAXG/USD", SessionCalendar::Crypto24x7),
            ("EUR/USD", SessionCalendar::Fx24x5),
            ("USD/JPY", SessionCalendar::Fx24x5),
            ("SPY", SessionCalendar::UsEquities),
            ("SPX", SessionCalendar::UsEquities),
            ("VIX", SessionCalendar::CboeIndices),
            ("XAU/USD", SessionCalendar::ComexFutures),
            ("COPPER/USD", SessionCalendar::ComexFutures),
            ("WTI/USD", SessionCalendar::NymexFutures),
            ("NATGAS/USD", SessionCalendar::NymexFutures),
            ("BRENT/USD", SessionCalendar::IceFutures),
            ("FTSE", SessionCalendar::LseEquities),
            ("DAX", SessionCalendar::XetraEquities),
            ("N225", SessionCalendar::TseEquities),
        ];

        for (symbol, expected) in cases {
            let instrument = registry.get(symbol).expect("instrument is registered");
            assert_eq!(
                instrument.session_calendar.as_deref(),
                Some(expected.as_str()),
                "{symbol} session calendar"
            );
        }
    }

    #[test]
    fn every_instrument_has_positive_tick_and_lot_sizes() {
        let registry = registry();

        for instrument in &registry {
            assert!(
                instrument.tick_size.is_positive(),
                "{} tick size is not positive",
                instrument.symbol
            );
            assert!(
                instrument.lot_size.is_positive(),
                "{} lot size is not positive",
                instrument.symbol
            );
        }
    }

    #[test]
    fn asset_class_filter_matches_the_reference_counts() {
        let registry = registry();

        assert_eq!(registry.by_asset_class(AssetClass::Crypto).count(), 6);
        assert_eq!(registry.by_asset_class(AssetClass::Forex).count(), 8);
        assert_eq!(registry.by_asset_class(AssetClass::Commodities).count(), 8);
        assert_eq!(registry.by_asset_class(AssetClass::Stocks).count(), 4);
        assert_eq!(registry.by_asset_class(AssetClass::Indices).count(), 7);
    }

    #[test]
    fn lookup_is_case_insensitive_and_ignores_whitespace() {
        let registry = registry();

        for symbol in ["btc/usd", "Btc/Usd", "  BTC/USD  "] {
            let instrument = registry.get(symbol).expect("case-insensitive lookup");
            assert_eq!(instrument.symbol, "BTC/USD");
        }
        assert!(registry.get("NOPE/USD").is_none());
        assert!(registry.get("").is_none());
    }

    #[test]
    fn rejects_a_registry_with_the_wrong_instrument_count() {
        let entries: Vec<String> = (0..EXPECTED_INSTRUMENT_COUNT)
            .map(|index| Synthetic::new(&format!("TEST/{index:02}")).render())
            .collect();

        let short = document(1, &entries[..1]);
        let lying = document(EXPECTED_INSTRUMENT_COUNT, &entries[..1]);

        for text in [short, lying] {
            match InstrumentRegistry::from_toml_str(&text) {
                Err(InstrumentError::WrongCount { expected, .. }) => {
                    assert_eq!(expected, EXPECTED_INSTRUMENT_COUNT);
                }
                other => panic!("expected WrongCount, got {other:?}"),
            }
        }
    }

    #[test]
    fn rejects_duplicate_symbols_case_insensitively() {
        let mut entries: Vec<String> = (0..EXPECTED_INSTRUMENT_COUNT)
            .map(|index| Synthetic::new(&format!("TEST/{index:02}")).render())
            .collect();
        entries[1] = Synthetic::new("test/00").render();
        let text = document(EXPECTED_INSTRUMENT_COUNT, &entries);

        match InstrumentRegistry::from_toml_str(&text) {
            Err(InstrumentError::DuplicateSymbol { symbol }) => {
                assert_eq!(symbol, "test/00");
            }
            other => panic!("expected DuplicateSymbol, got {other:?}"),
        }
    }

    #[test]
    fn rejects_an_unknown_session_calendar() {
        let text = document_with(&Synthetic::new("TEST/00").with_session_calendar("MARS_EQUITIES"));

        match InstrumentRegistry::from_toml_str(&text) {
            Err(InstrumentError::UnknownCalendar { symbol, calendar }) => {
                assert_eq!(symbol, "TEST/00");
                assert_eq!(calendar, "MARS_EQUITIES");
            }
            other => panic!("expected UnknownCalendar, got {other:?}"),
        }
    }

    #[test]
    fn rejects_a_non_positive_tick_size() {
        let text = document_with(&Synthetic::new("TEST/00").with_tick_size("0"));

        match InstrumentRegistry::from_toml_str(&text) {
            Err(InstrumentError::NonPositiveTickOrLot {
                symbol,
                field,
                value,
            }) => {
                assert_eq!(symbol, "TEST/00");
                assert_eq!(field, "tick_size");
                assert_eq!(value, "0");
            }
            other => panic!("expected NonPositiveTickOrLot, got {other:?}"),
        }
    }

    #[test]
    fn rejects_a_non_positive_lot_size() {
        let text = document_with(&Synthetic::new("TEST/00").with_lot_size("0"));

        match InstrumentRegistry::from_toml_str(&text) {
            Err(InstrumentError::NonPositiveTickOrLot {
                symbol,
                field,
                value,
            }) => {
                assert_eq!(symbol, "TEST/00");
                assert_eq!(field, "lot_size");
                assert_eq!(value, "0");
            }
            other => panic!("expected NonPositiveTickOrLot, got {other:?}"),
        }
    }

    #[test]
    fn rejects_a_display_precision_above_the_maximum() {
        let over = MAX_DISPLAY_PRECISION + 1;
        let entries = [
            (
                "price_precision",
                Synthetic::new("TEST/00").with_price_precision(over),
            ),
            (
                "qty_precision",
                Synthetic::new("TEST/00").with_qty_precision(over),
            ),
        ];

        for (field, entry) in entries {
            let text = document_with(&entry);
            match InstrumentRegistry::from_toml_str(&text) {
                Err(InstrumentError::PrecisionOutOfRange {
                    field: reported,
                    value,
                    max,
                    ..
                }) => {
                    assert_eq!(reported, field);
                    assert_eq!(value, over);
                    assert_eq!(max, MAX_DISPLAY_PRECISION);
                }
                other => panic!("expected PrecisionOutOfRange, got {other:?}"),
            }
        }
    }

    #[test]
    fn rejects_a_non_positive_leverage_cap() {
        let text = document_with(&Synthetic::new("TEST/00").with_max_leverage(0.0));

        match InstrumentRegistry::from_toml_str(&text) {
            Err(InstrumentError::InvalidMaxLeverage { symbol, value }) => {
                assert_eq!(symbol, "TEST/00");
                assert_eq!(value, 0.0);
            }
            other => panic!("expected InvalidMaxLeverage, got {other:?}"),
        }
    }
}
