//! Instrument specs: how the projection values each symbol (D-038).
//!
//! Specs are an input to [`Projection::new`](super::Projection::new). The
//! projection never loads a registry file and never guesses a spec: an event
//! that names a symbol without one is rejected with
//! [`ProjectionError::UnknownInstrument`](super::ProjectionError::UnknownInstrument).

use ap_core::enums::InstrumentType;
use ap_core::types::Instrument;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::error::SpecError;

/// How a position in an instrument is valued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum ValuationKind {
    /// The notional changes hands: a buy pays cash and a sell receives it.
    ///
    /// Spot, FX pairs, equities, ETFs and cash indices.
    CashSettled,
    /// Only realized `PnL`, fees, funding and borrow move collateral; the
    /// notional never does.
    ///
    /// Perpetuals and dated futures.
    Margined,
}

/// What the projection needs to know about one instrument.
///
/// Build it with [`InstrumentSpec::new`] or [`InstrumentSpec::from_instrument`],
/// which validate it. [`Projection::new`](super::Projection::new) validates
/// every spec again, so a hand-built spec with a zero multiplier is still
/// refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstrumentSpec {
    /// Canonical symbol, for example `BTC/USD`.
    pub symbol: String,
    /// How positions in this instrument are valued.
    pub kind: ValuationKind,
    /// Contract multiplier: the account-currency value of one unit of
    /// quantity per unit of price. Always positive.
    pub multiplier: Decimal,
    /// Largest leverage the instrument allows. Always positive.
    ///
    /// Locked margin assumes every margined position runs at this leverage
    /// (B-31) until per-position leverage exists.
    pub max_leverage: Decimal,
}

impl InstrumentSpec {
    /// Creates a validated spec.
    ///
    /// # Errors
    ///
    /// [`SpecError::EmptySymbol`] for an empty symbol, and
    /// [`SpecError::NotPositive`] when the multiplier or the maximum leverage
    /// is zero or negative.
    pub fn new(
        symbol: impl Into<String>,
        kind: ValuationKind,
        multiplier: Decimal,
        max_leverage: Decimal,
    ) -> Result<Self, SpecError> {
        let spec = Self {
            symbol: symbol.into(),
            kind,
            multiplier,
            max_leverage,
        };
        spec.validate()?;
        Ok(spec)
    }

    /// Builds the spec of a registry instrument.
    ///
    /// Perpetuals and dated futures are [`ValuationKind::Margined`]; spot,
    /// FX pairs, equities, ETFs and indices are [`ValuationKind::CashSettled`].
    /// Any other instrument type is refused. The registry
    /// stores the multiplier and the maximum leverage as `f64`; each is
    /// converted through its shortest round-trip decimal spelling, so `0.1`
    /// becomes exactly `0.1`.
    ///
    /// # Errors
    ///
    /// [`SpecError::UnsupportedInstrumentType`] for an instrument type this
    /// build does not list, [`SpecError::NonFinite`] for a `NaN` or infinite
    /// value,
    /// [`SpecError::NotRepresentable`] for a value with no exact decimal
    /// within 28 digits, and [`SpecError::NotPositive`] or
    /// [`SpecError::EmptySymbol`] as for [`InstrumentSpec::new`].
    pub fn from_instrument(instrument: &Instrument) -> Result<Self, SpecError> {
        let symbol = instrument.symbol.as_str();
        let kind = match instrument.instrument_type {
            InstrumentType::Spot
            | InstrumentType::FxPair
            | InstrumentType::Equity
            | InstrumentType::Etf
            | InstrumentType::Index => ValuationKind::CashSettled,
            InstrumentType::Perpetual | InstrumentType::Futures => ValuationKind::Margined,
            // A type added to the registry later is refused, never assumed to
            // be cash-settled.
            other => {
                return Err(SpecError::UnsupportedInstrumentType {
                    symbol: symbol.to_owned(),
                    instrument_type: other,
                });
            }
        };
        let multiplier = exact_decimal(
            symbol,
            "contract_multiplier",
            instrument.contract_multiplier,
        )?;
        let max_leverage = exact_decimal(symbol, "max_leverage", instrument.max_leverage)?;
        Self::new(symbol, kind, multiplier, max_leverage)
    }

    /// Checks the invariants that [`InstrumentSpec::new`] enforces.
    ///
    /// # Errors
    ///
    /// [`SpecError::EmptySymbol`] or [`SpecError::NotPositive`].
    pub fn validate(&self) -> Result<(), SpecError> {
        if self.symbol.is_empty() {
            return Err(SpecError::EmptySymbol);
        }
        for (field, value) in [
            ("multiplier", self.multiplier),
            ("max_leverage", self.max_leverage),
        ] {
            if value <= Decimal::ZERO {
                return Err(SpecError::NotPositive {
                    symbol: self.symbol.clone(),
                    field,
                    value,
                });
            }
        }
        Ok(())
    }
}

/// Converts a registry `f64` to an exact decimal, refusing `NaN`, infinity
/// and values without an exact spelling.
fn exact_decimal(symbol: &str, field: &'static str, value: f64) -> Result<Decimal, SpecError> {
    if !value.is_finite() {
        return Err(SpecError::NonFinite {
            symbol: symbol.to_owned(),
            field,
            value,
        });
    }
    Decimal::from_str_exact(&value.to_string()).map_err(|_| SpecError::NotRepresentable {
        symbol: symbol.to_owned(),
        field,
        value,
    })
}
