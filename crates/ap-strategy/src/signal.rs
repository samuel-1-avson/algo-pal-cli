//! The signal a strategy reports for one closed bar.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Directional intent reported for one bar.
///
/// Mirrors the reference's `'BUY' | 'SELL' | 'HOLD'` union and keeps its exact
/// wire spelling. Signals are not orders: nothing in this crate can place,
/// size, or route an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum StrategySignal {
    /// The strategy wants to be long (or to close a short).
    Buy,
    /// The strategy wants to be flat or short.
    Sell,
    /// No action; the strategy has no opinion on this bar.
    Hold,
}

impl StrategySignal {
    /// The wire spelling used by the reference and the golden fixtures.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Buy => "BUY",
            Self::Sell => "SELL",
            Self::Hold => "HOLD",
        }
    }

    /// Parses a wire spelling, returning `None` for anything else.
    #[must_use]
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "BUY" => Some(Self::Buy),
            "SELL" => Some(Self::Sell),
            "HOLD" => Some(Self::Hold),
            _ => None,
        }
    }

    /// Numeric vote used by the meta-ensemble: `1`, `-1`, or `0`.
    #[must_use]
    pub const fn as_vote(self) -> f64 {
        match self {
            Self::Buy => 1.0,
            Self::Sell => -1.0,
            Self::Hold => 0.0,
        }
    }
}

impl fmt::Display for StrategySignal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for StrategySignal {
    type Err = ParseStrategySignalError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::from_wire(value).ok_or_else(|| ParseStrategySignalError::new(value))
    }
}

/// Failure returned when a string is not a `BUY`/`SELL`/`HOLD` spelling.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown strategy signal `{value}`")]
pub struct ParseStrategySignalError {
    /// The rejected spelling.
    value: String,
}

impl ParseStrategySignalError {
    fn new(value: &str) -> Self {
        Self {
            value: value.to_owned(),
        }
    }

    /// The rejected spelling.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp)]

    use super::*;

    #[test]
    fn wire_spellings_round_trip() {
        for signal in [
            StrategySignal::Buy,
            StrategySignal::Sell,
            StrategySignal::Hold,
        ] {
            assert_eq!(StrategySignal::from_wire(signal.as_str()), Some(signal));
            assert_eq!(signal.to_string(), signal.as_str());
        }
    }

    #[test]
    fn unknown_spelling_is_rejected() {
        assert_eq!(StrategySignal::from_wire("buy"), None);
        assert_eq!(StrategySignal::from_wire(""), None);
        assert!("LONG".parse::<StrategySignal>().is_err());
    }

    #[test]
    fn votes_match_the_reference() {
        assert_eq!(StrategySignal::Buy.as_vote(), 1.0);
        assert_eq!(StrategySignal::Sell.as_vote(), -1.0);
        assert_eq!(StrategySignal::Hold.as_vote(), 0.0);
    }
}
