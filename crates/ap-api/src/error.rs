//! Typed failures returned by [`crate::ApiClient`] methods.
//!
//! The enum is `#[non_exhaustive]`, so an implementation outside this crate
//! builds values through the constructors below rather than variant literals.
//! Messages never carry credentials; they name a symbol, a field, or a local
//! failure, exactly like the underlying crate errors.

use ap_core::enums::Timeframe;
use thiserror::Error;

/// A failed API call.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ApiError {
    /// The history store rejected the read or failed to decode a row.
    #[error("history query failed: {message}")]
    History {
        /// Sanitized description of the underlying failure.
        message: String,
    },
    /// The requested range holds no closed bars.
    #[error("no candles for {symbol} ({timeframe:?}) in the requested range")]
    NoData {
        /// Symbol that was queried.
        symbol: String,
        /// Bar interval that was queried.
        timeframe: Timeframe,
    },
    /// The request cannot be served as written.
    #[error("invalid request: {field}: {reason}")]
    InvalidRequest {
        /// Offending field, in the API's `camelCase` spelling.
        field: String,
        /// Why the value is rejected.
        reason: String,
    },
    /// The range holds more bars than the client will load.
    #[error("history range exceeds the {limit}-candle cap")]
    TooManyCandles {
        /// The cap that was exceeded.
        limit: usize,
    },
    /// The simulator rejected the run.
    #[error("backtest failed: {message}")]
    Backtest {
        /// Sanitized description, typically a minimum-candle error.
        message: String,
    },
}

impl ApiError {
    /// Wraps a history failure.
    #[must_use]
    pub fn history(message: impl Into<String>) -> Self {
        Self::History {
            message: message.into(),
        }
    }

    /// Reports an empty candle range.
    #[must_use]
    pub fn no_data(symbol: impl Into<String>, timeframe: Timeframe) -> Self {
        Self::NoData {
            symbol: symbol.into(),
            timeframe,
        }
    }

    /// Reports a malformed request.
    #[must_use]
    pub fn invalid_request(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::InvalidRequest {
            field: field.into(),
            reason: reason.into(),
        }
    }

    /// Reports a history range above the client's candle cap.
    #[must_use]
    pub const fn too_many_candles(limit: usize) -> Self {
        Self::TooManyCandles { limit }
    }

    /// Wraps a simulator failure.
    #[must_use]
    pub fn backtest(message: impl Into<String>) -> Self {
        Self::Backtest {
            message: message.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use ap_core::enums::Timeframe;

    use super::*;

    #[test]
    fn messages_name_the_problem_without_secrets() {
        let no_data = ApiError::no_data("BTC/USD", Timeframe::H1);
        assert_eq!(
            no_data.to_string(),
            "no candles for BTC/USD (H1) in the requested range"
        );

        let invalid = ApiError::invalid_request("range", "start must be before end");
        assert_eq!(
            invalid.to_string(),
            "invalid request: range: start must be before end"
        );

        let capped = ApiError::too_many_candles(250_000);
        assert_eq!(
            capped.to_string(),
            "history range exceeds the 250000-candle cap"
        );
    }
}
