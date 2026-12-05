//! Typed errors for the domain core.
//!
//! Every fallible operation in [`crate::money`], [`crate::ids`], and [`crate::clock`]
//! returns [`CoreError`]. Messages describe the offending value and a short reason;
//! they never contain credentials, account numbers, or other secret material.

use thiserror::Error;

use crate::money::Currency;

/// Result alias used throughout the domain core.
pub type Result<T> = std::result::Result<T, CoreError>;

/// Errors raised while constructing or combining domain values.
///
/// The enum is `#[non_exhaustive]`: new variants may be added as the domain grows,
/// so downstream crates must include a wildcard arm when matching.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum CoreError {
    /// A price was rejected because its scale was too large.
    #[error("invalid price {value:?}: {reason}")]
    InvalidPrice {
        /// The rejected input, rendered exactly as received.
        value: String,
        /// Why the input is not a valid price.
        reason: &'static str,
    },

    /// A checked price operation overflowed the decimal range.
    #[error("price overflow during {operation}")]
    PriceOverflow {
        /// The arithmetic operation that overflowed (`"addition"`, `"subtraction"`, ...).
        operation: &'static str,
    },

    /// A quantity was rejected because its scale was too large.
    #[error("invalid quantity {value:?}: {reason}")]
    InvalidQty {
        /// The rejected input, rendered exactly as received.
        value: String,
        /// Why the input is not a valid quantity.
        reason: &'static str,
    },

    /// A checked quantity operation overflowed the decimal range.
    #[error("quantity overflow during {operation}")]
    QtyOverflow {
        /// The arithmetic operation that overflowed.
        operation: &'static str,
    },

    /// A money amount was rejected because its scale was too large.
    #[error("invalid money amount {value:?}: {reason}")]
    InvalidMoney {
        /// The rejected input, rendered exactly as received.
        value: String,
        /// Why the input is not a valid money amount.
        reason: &'static str,
    },

    /// A checked money operation overflowed the decimal range.
    #[error("money overflow during {operation}")]
    MoneyOverflow {
        /// The arithmetic operation that overflowed.
        operation: &'static str,
    },

    /// Two money values in different currencies were combined.
    #[error("currency mismatch: {left} vs {right}")]
    CurrencyMismatch {
        /// Currency of the left-hand operand.
        left: Currency,
        /// Currency of the right-hand operand.
        right: Currency,
    },

    /// A string was not one of the supported currency codes.
    #[error("unknown currency code {value:?}")]
    InvalidCurrency {
        /// The rejected input.
        value: String,
    },

    /// An identifier could not be built from the supplied value.
    #[error("invalid {kind} id {value:?}: {reason}")]
    InvalidId {
        /// Entity kind, for example `"order"` or `"bot"`.
        kind: &'static str,
        /// The rejected input, rendered exactly as received.
        value: String,
        /// Why the input is not a valid identifier.
        reason: &'static str,
    },

    /// A clock operation could not be performed.
    #[error("invalid clock operation: {reason}")]
    InvalidClock {
        /// Why the operation failed.
        reason: &'static str,
    },
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn renders_currency_mismatch_with_both_codes() {
        let error = CoreError::CurrencyMismatch {
            left: Currency::Usd,
            right: Currency::Ghs,
        };

        assert_eq!(error.to_string(), "currency mismatch: USD vs GHS");
    }

    #[test]
    fn result_alias_defaults_to_core_error() {
        let value: Result<u8> = Err(CoreError::InvalidClock {
            reason: "simulated clock ran past the representable range",
        });

        assert!(value.is_err());
    }

    #[test]
    fn error_is_a_std_error() {
        fn assert_std_error<E: std::error::Error>(_: &E) {}

        assert_std_error(&CoreError::PriceOverflow {
            operation: "addition",
        });
    }
}
