//! Exact decimal price, quantity, and money types.
//!
//! Every monetary value in Algo Pal is an exact [`rust_decimal::Decimal`] wrapped in
//! a newtype. Floating point is never used, and arithmetic is only available through
//! checked methods that return [`CoreError`] instead of panicking or wrapping.
//!
//! No operator implementations (`Add`, `Sub`, ...) are provided on purpose: callers
//! must choose the checked form explicitly.
//!
//! # Wire format
//!
//! [`Price`] and [`Qty`] serialize as decimal strings (for example `"123.45"`),
//! because `rust_decimal`'s `serde` support emits exact base-10 text. [`Money`]
//! serializes as `{"amount": "-12.34", "currency": "USD"}`, with the amount encoded
//! the same way.
//!
//! Deserialization accepts decimal strings, integers, and JSON numbers. Integers are
//! exact. A JSON number reaches `serde_json` as an `f64` before `rust_decimal`
//! converts its shortest decimal form, so values with more than 15 significant
//! digits must travel as strings.
//!
//! # Scale
//!
//! Prices, quantities, and money amounts are limited to
//! [`MAX_PRICE_SCALE`]/[`MAX_QTY_SCALE`]/[`MAX_MONEY_SCALE`] fractional digits
//! (18). Anything more is rejected rather than rounded, so values stay exact and
//! fit the fixed scale used by the event store and projections.

use std::{fmt, str::FromStr};

use rust_decimal::Decimal;
use serde::de::Visitor;
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::CoreError;

/// Maximum number of fractional digits accepted for a [`Price`].
pub const MAX_PRICE_SCALE: u32 = 18;

/// Maximum number of fractional digits accepted for a [`Qty`].
pub const MAX_QTY_SCALE: u32 = 18;

/// Maximum number of fractional digits accepted for a [`Money`] amount.
pub const MAX_MONEY_SCALE: u32 = 18;

/// Currencies supported for reporting and settlement.
///
/// Mirrors `ReportingCurrency` in the TypeScript reference (`lib/types.ts`): `USD`,
/// `EUR`, `GBP`, and `GHS`. The serde representation is `SCREAMING_SNAKE_CASE`,
/// matching the JSON wire format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum Currency {
    /// United States dollar.
    Usd,
    /// Euro.
    Eur,
    /// Pound sterling.
    Gbp,
    /// Ghanaian cedi.
    Ghs,
}

impl Currency {
    /// The ISO 4217-style code as used on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Usd => "USD",
            Self::Eur => "EUR",
            Self::Gbp => "GBP",
            Self::Ghs => "GHS",
        }
    }

    /// Every supported currency, in declaration order.
    pub const ALL: [Self; 4] = [Self::Usd, Self::Eur, Self::Gbp, Self::Ghs];
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Currency {
    type Err = CoreError;

    /// Parses a currency code, case-insensitively (`"usd"` and `"USD"` are equal).
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidCurrency`] for any code outside [`Currency::ALL`].
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|currency| raw.eq_ignore_ascii_case(currency.as_str()))
            .ok_or_else(|| CoreError::InvalidCurrency {
                value: raw.to_owned(),
            })
    }
}

/// Parses an exact decimal, accepting plain and scientific notation.
///
/// Returns `None` when the text is not a decimal or cannot be represented without
/// rounding at 28 fractional digits (the `rust_decimal` maximum).
fn parse_decimal(raw: &str) -> Option<Decimal> {
    Decimal::from_str_exact(raw)
        .or_else(|_| Decimal::from_scientific(raw))
        .ok()
}

/// Deserializes a decimal from an exact string/integer or from a JSON float.
///
/// JSON numbers reach `serde` as an `f64`; Rust's shortest round-trip `Display`
/// spelling is parsed exactly, so a value written as `63031.95` becomes
/// `63031.95` rather than the binary-float expansion. This keeps the decimal
/// representation aligned with the reference's `JSON.parse` values and the
/// parity fixtures, while strings and integers remain exact.
fn deserialize_decimal<'de, D>(deserializer: D) -> Result<Decimal, D::Error>
where
    D: Deserializer<'de>,
{
    struct DecimalVisitor;

    impl Visitor<'_> for DecimalVisitor {
        type Value = Decimal;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an exact decimal string, integer, or finite JSON number")
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Decimal::from(value))
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Decimal::from(value))
        }

        fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            if !value.is_finite() {
                return Err(E::custom("non-finite JSON number"));
            }
            parse_decimal(&value.to_string())
                .ok_or_else(|| E::custom("JSON number is not representable as a decimal"))
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            parse_decimal(value).ok_or_else(|| E::custom("invalid decimal string"))
        }
    }

    deserializer.deserialize_any(DecimalVisitor)
}

/// An exact instrument price.
///
/// Prices may be negative or zero: some derived series (spreads, `PnL` marks) use the
/// same type. Validation that a tradable price is strictly positive belongs to the
/// order and risk layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct Price(Decimal);

impl Price {
    /// A price of zero.
    pub const ZERO: Self = Self(Decimal::ZERO);

    /// Creates a price from an exact decimal.
    ///
    /// `rust_decimal` cannot represent `NaN` or infinity, so every `Decimal` input
    /// is finite; the check performed here is the scale limit.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidPrice`] when `amount` has more than
    /// [`MAX_PRICE_SCALE`] fractional digits.
    pub fn new(amount: Decimal) -> Result<Self, CoreError> {
        if amount.scale() > MAX_PRICE_SCALE {
            return Err(CoreError::InvalidPrice {
                value: amount.to_string(),
                reason: "scale exceeds the maximum of 18 fractional digits",
            });
        }
        Ok(Self(amount))
    }

    /// The underlying exact decimal.
    #[must_use]
    pub const fn amount(self) -> Decimal {
        self.0
    }

    /// Returns `true` when the price is exactly zero.
    #[must_use]
    pub const fn is_zero(&self) -> bool {
        self.0.is_zero()
    }

    /// Returns `true` when the price is below zero.
    #[must_use]
    pub const fn is_negative(&self) -> bool {
        self.0.is_sign_negative() && !self.0.is_zero()
    }

    /// Returns `true` when the price is above zero.
    #[must_use]
    pub const fn is_positive(&self) -> bool {
        !self.0.is_sign_negative() && !self.0.is_zero()
    }

    /// Checked addition of two prices.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::PriceOverflow`] when the result is outside the decimal
    /// range.
    pub fn checked_add(self, rhs: Self) -> Result<Self, CoreError> {
        self.0
            .checked_add(rhs.0)
            .map(Self)
            .ok_or(CoreError::PriceOverflow {
                operation: "addition",
            })
    }

    /// Checked subtraction of two prices.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::PriceOverflow`] when the result is outside the decimal
    /// range.
    pub fn checked_sub(self, rhs: Self) -> Result<Self, CoreError> {
        self.0
            .checked_sub(rhs.0)
            .map(Self)
            .ok_or(CoreError::PriceOverflow {
                operation: "subtraction",
            })
    }

    /// Checked negation.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::PriceOverflow`] when the result is outside the decimal
    /// range. No value representable by `rust_decimal` currently triggers this.
    pub fn checked_neg(self) -> Result<Self, CoreError> {
        Decimal::ZERO
            .checked_sub(self.0)
            .map(Self)
            .ok_or(CoreError::PriceOverflow {
                operation: "negation",
            })
    }

    /// Checked absolute value.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::PriceOverflow`] when the result is outside the decimal
    /// range. No value representable by `rust_decimal` currently triggers this.
    pub fn checked_abs(self) -> Result<Self, CoreError> {
        if self.0.is_sign_negative() {
            self.checked_neg()
        } else {
            Ok(self)
        }
    }

    /// Multiplies by a dimensionless scalar, for example a slippage multiplier.
    ///
    /// For price times quantity (a notional), use [`Money::notional`] so the result
    /// carries a currency.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::PriceOverflow`] when the product is outside the decimal
    /// range, and [`CoreError::InvalidPrice`] when the product has too many
    /// fractional digits.
    pub fn checked_mul(self, factor: Decimal) -> Result<Self, CoreError> {
        let product = self.0.checked_mul(factor).ok_or(CoreError::PriceOverflow {
            operation: "multiplication",
        })?;
        Self::new(product)
    }
}

impl TryFrom<Decimal> for Price {
    type Error = CoreError;

    fn try_from(value: Decimal) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<&str> for Price {
    type Error = CoreError;

    /// Parses a price, rejecting values that are not exactly representable at
    /// [`MAX_PRICE_SCALE`] or fewer fractional digits.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidPrice`] for malformed text or excessive scale.
    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        let amount = parse_decimal(raw).ok_or_else(|| CoreError::InvalidPrice {
            value: raw.to_owned(),
            reason: "not an exactly representable decimal",
        })?;
        Self::new(amount)
    }
}

impl FromStr for Price {
    type Err = CoreError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::try_from(raw)
    }
}

impl From<Price> for Decimal {
    fn from(price: Price) -> Self {
        price.0
    }
}

impl fmt::Display for Price {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl<'de> Deserialize<'de> for Price {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = deserialize_decimal(deserializer)?;
        Self::try_from(raw).map_err(serde::de::Error::custom)
    }
}

/// A signed quantity of an instrument.
///
/// Quantities are signed: negative values represent short positions. Zero is valid
/// (a flat position) and is preserved for arithmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct Qty(Decimal);

impl Qty {
    /// A quantity of zero.
    pub const ZERO: Self = Self(Decimal::ZERO);

    /// Creates a quantity from an exact decimal.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidQty`] when `amount` has more than
    /// [`MAX_QTY_SCALE`] fractional digits.
    pub fn new(amount: Decimal) -> Result<Self, CoreError> {
        if amount.scale() > MAX_QTY_SCALE {
            return Err(CoreError::InvalidQty {
                value: amount.to_string(),
                reason: "scale exceeds the maximum of 18 fractional digits",
            });
        }
        Ok(Self(amount))
    }

    /// The underlying exact decimal.
    #[must_use]
    pub const fn amount(self) -> Decimal {
        self.0
    }

    /// Returns `true` when the quantity is exactly zero.
    #[must_use]
    pub const fn is_zero(&self) -> bool {
        self.0.is_zero()
    }

    /// Returns `true` when the quantity is negative (a short position).
    #[must_use]
    pub const fn is_negative(&self) -> bool {
        self.0.is_sign_negative() && !self.0.is_zero()
    }

    /// Returns `true` when the quantity is positive (a long position).
    #[must_use]
    pub const fn is_positive(&self) -> bool {
        !self.0.is_sign_negative() && !self.0.is_zero()
    }

    /// Checked addition of two quantities.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::QtyOverflow`] when the result is outside the decimal
    /// range.
    pub fn checked_add(self, rhs: Self) -> Result<Self, CoreError> {
        self.0
            .checked_add(rhs.0)
            .map(Self)
            .ok_or(CoreError::QtyOverflow {
                operation: "addition",
            })
    }

    /// Checked subtraction of two quantities.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::QtyOverflow`] when the result is outside the decimal
    /// range.
    pub fn checked_sub(self, rhs: Self) -> Result<Self, CoreError> {
        self.0
            .checked_sub(rhs.0)
            .map(Self)
            .ok_or(CoreError::QtyOverflow {
                operation: "subtraction",
            })
    }

    /// Checked negation, used to flip a long position into a short one.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::QtyOverflow`] when the result is outside the decimal
    /// range. No value representable by `rust_decimal` currently triggers this.
    pub fn checked_neg(self) -> Result<Self, CoreError> {
        Decimal::ZERO
            .checked_sub(self.0)
            .map(Self)
            .ok_or(CoreError::QtyOverflow {
                operation: "negation",
            })
    }

    /// Checked absolute value, used for position magnitude.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::QtyOverflow`] when the result is outside the decimal
    /// range. No value representable by `rust_decimal` currently triggers this.
    pub fn checked_abs(self) -> Result<Self, CoreError> {
        if self.0.is_sign_negative() {
            self.checked_neg()
        } else {
            Ok(self)
        }
    }

    /// Multiplies by a dimensionless scalar, for example a partial-fill ratio.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::QtyOverflow`] when the product is outside the decimal
    /// range, and [`CoreError::InvalidQty`] when the product has too many fractional
    /// digits.
    pub fn checked_mul(self, factor: Decimal) -> Result<Self, CoreError> {
        let product = self.0.checked_mul(factor).ok_or(CoreError::QtyOverflow {
            operation: "multiplication",
        })?;
        Self::new(product)
    }
}

impl TryFrom<Decimal> for Qty {
    type Error = CoreError;

    fn try_from(value: Decimal) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<&str> for Qty {
    type Error = CoreError;

    /// Parses a quantity. A leading `-` produces a short quantity.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidQty`] for malformed text or excessive scale.
    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        let amount = parse_decimal(raw).ok_or_else(|| CoreError::InvalidQty {
            value: raw.to_owned(),
            reason: "not an exactly representable decimal",
        })?;
        Self::new(amount)
    }
}

impl FromStr for Qty {
    type Err = CoreError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::try_from(raw)
    }
}

impl From<Qty> for Decimal {
    fn from(qty: Qty) -> Self {
        qty.0
    }
}

impl fmt::Display for Qty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl<'de> Deserialize<'de> for Qty {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = deserialize_decimal(deserializer)?;
        Self::try_from(raw).map_err(serde::de::Error::custom)
    }
}

/// An exact amount of money in a specific [`Currency`].
///
/// Addition and subtraction require both operands to share a currency; mixing
/// currencies returns [`CoreError::CurrencyMismatch`]. Cross-currency conversion is
/// a separate, explicit operation in a later phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct Money {
    amount: Decimal,
    currency: Currency,
}

/// Deserialization mirror of [`Money`] used to route through [`Money::new`].
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoneyRepr {
    amount: Decimal,
    currency: Currency,
}

impl Money {
    /// Creates a money value from an exact decimal and a currency.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidMoney`] when `amount` has more than
    /// [`MAX_MONEY_SCALE`] fractional digits.
    pub fn new(amount: Decimal, currency: Currency) -> Result<Self, CoreError> {
        if amount.scale() > MAX_MONEY_SCALE {
            return Err(CoreError::InvalidMoney {
                value: amount.to_string(),
                reason: "scale exceeds the maximum of 18 fractional digits",
            });
        }
        Ok(Self { amount, currency })
    }

    /// Creates a money value by parsing an exact decimal string.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidMoney`] for malformed text or excessive scale.
    pub fn parse(amount: &str, currency: Currency) -> Result<Self, CoreError> {
        let value = parse_decimal(amount).ok_or_else(|| CoreError::InvalidMoney {
            value: amount.to_owned(),
            reason: "not an exactly representable decimal",
        })?;
        Self::new(value, currency)
    }

    /// Zero in the given currency.
    #[must_use]
    pub const fn zero(currency: Currency) -> Self {
        Self {
            amount: Decimal::ZERO,
            currency,
        }
    }

    /// The exact amount.
    #[must_use]
    pub const fn amount(self) -> Decimal {
        self.amount
    }

    /// The currency of the amount.
    #[must_use]
    pub const fn currency(self) -> Currency {
        self.currency
    }

    /// Returns `true` when the amount is exactly zero.
    #[must_use]
    pub const fn is_zero(&self) -> bool {
        self.amount.is_zero()
    }

    /// Returns `true` when the amount is below zero (cash owed, a debit).
    #[must_use]
    pub const fn is_negative(&self) -> bool {
        self.amount.is_sign_negative() && !self.amount.is_zero()
    }

    /// Returns `true` when the amount is above zero.
    #[must_use]
    pub const fn is_positive(&self) -> bool {
        !self.amount.is_sign_negative() && !self.amount.is_zero()
    }

    /// Checked addition. Both operands must share a currency.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::CurrencyMismatch`] when the currencies differ, and
    /// [`CoreError::MoneyOverflow`] when the result is outside the decimal range.
    pub fn checked_add(self, rhs: Self) -> Result<Self, CoreError> {
        self.ensure_same_currency(rhs)?;
        self.amount
            .checked_add(rhs.amount)
            .map(|amount| Self {
                amount,
                currency: self.currency,
            })
            .ok_or(CoreError::MoneyOverflow {
                operation: "addition",
            })
    }

    /// Checked subtraction. Both operands must share a currency.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::CurrencyMismatch`] when the currencies differ, and
    /// [`CoreError::MoneyOverflow`] when the result is outside the decimal range.
    pub fn checked_sub(self, rhs: Self) -> Result<Self, CoreError> {
        self.ensure_same_currency(rhs)?;
        self.amount
            .checked_sub(rhs.amount)
            .map(|amount| Self {
                amount,
                currency: self.currency,
            })
            .ok_or(CoreError::MoneyOverflow {
                operation: "subtraction",
            })
    }

    /// Checked negation: flips a credit into a debit and vice versa.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::MoneyOverflow`] when the result is outside the decimal
    /// range. No value representable by `rust_decimal` currently triggers this.
    pub fn checked_neg(self) -> Result<Self, CoreError> {
        Decimal::ZERO
            .checked_sub(self.amount)
            .map(|amount| Self {
                amount,
                currency: self.currency,
            })
            .ok_or(CoreError::MoneyOverflow {
                operation: "negation",
            })
    }

    /// Checked absolute value.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::MoneyOverflow`] when the result is outside the decimal
    /// range. No value representable by `rust_decimal` currently triggers this.
    pub fn checked_abs(self) -> Result<Self, CoreError> {
        if self.amount.is_sign_negative() {
            self.checked_neg()
        } else {
            Ok(self)
        }
    }

    /// Multiplies the amount by a dimensionless scalar, for example a fee rate.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::MoneyOverflow`] when the product is outside the decimal
    /// range, and [`CoreError::InvalidMoney`] when the product has too many
    /// fractional digits.
    pub fn checked_mul(self, factor: Decimal) -> Result<Self, CoreError> {
        let amount = self
            .amount
            .checked_mul(factor)
            .ok_or(CoreError::MoneyOverflow {
                operation: "multiplication",
            })?;
        Self::new(amount, self.currency)
    }

    /// Price times quantity, in the given currency.
    ///
    /// The sign follows the quantity: a negative (short) quantity yields negative
    /// money.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::MoneyOverflow`] when the product is outside the decimal
    /// range, and [`CoreError::InvalidMoney`] when the product has too many
    /// fractional digits.
    pub fn notional(price: Price, qty: Qty, currency: Currency) -> Result<Self, CoreError> {
        let amount = price
            .amount()
            .checked_mul(qty.amount())
            .ok_or(CoreError::MoneyOverflow {
                operation: "notional multiplication",
            })?;
        Self::new(amount, currency)
    }

    fn ensure_same_currency(self, rhs: Self) -> Result<(), CoreError> {
        if self.currency == rhs.currency {
            Ok(())
        } else {
            Err(CoreError::CurrencyMismatch {
                left: self.currency,
                right: rhs.currency,
            })
        }
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.amount, self.currency)
    }
}

impl<'de> Deserialize<'de> for Money {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let repr = MoneyRepr::deserialize(deserializer)?;
        Self::new(repr.amount, repr.currency).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::float_cmp
    )]

    use super::*;

    fn dec(text: &str) -> Decimal {
        Decimal::from_str_exact(text).expect("test literal is a valid decimal")
    }

    #[test]
    fn price_accepts_exact_decimal_and_round_trips_display() {
        let price = Price::try_from("123.4500").expect("valid price");

        assert_eq!(price.amount(), dec("123.4500"));
        assert_eq!(price.to_string(), "123.4500");
    }

    #[test]
    fn price_rejects_excess_scale() {
        let error = Price::new(Decimal::new(1, 19)).expect_err("19 fractional digits");

        assert!(matches!(error, CoreError::InvalidPrice { .. }));
    }

    #[test]
    fn price_rejects_malformed_text() {
        assert!(Price::try_from("not-a-price").is_err());
        assert!(Price::try_from("NaN").is_err());
    }

    #[test]
    fn price_accepts_scientific_notation_exactly() {
        let price = Price::try_from("1e-8").expect("scientific notation");

        assert_eq!(price.amount(), dec("0.00000001"));
    }

    #[test]
    fn price_checked_add_reports_overflow() {
        let max = Price::new(Decimal::MAX).expect("max fits");
        let one = Price::new(Decimal::ONE).expect("one fits");

        assert!(matches!(
            max.checked_add(one),
            Err(CoreError::PriceOverflow {
                operation: "addition"
            })
        ));
    }

    #[test]
    fn price_checked_sub_reports_overflow() {
        let min = Price::new(Decimal::MIN).expect("min fits");
        let one = Price::new(Decimal::ONE).expect("one fits");

        assert!(matches!(
            min.checked_sub(one),
            Err(CoreError::PriceOverflow {
                operation: "subtraction"
            })
        ));
    }

    #[test]
    fn price_negation_and_abs_keep_sign_correct() {
        let price = Price::try_from("-12.5").expect("negative price");

        assert!(price.is_negative());
        assert_eq!(price.checked_neg().expect("negatable").to_string(), "12.5");
        assert_eq!(price.checked_abs().expect("abs").to_string(), "12.5");
    }

    #[test]
    fn qty_allows_negative_values_for_shorts() {
        let qty = Qty::try_from("-2.75").expect("signed qty");

        assert_eq!(qty.amount(), dec("-2.75"));
        assert!(qty.is_negative());
        assert_eq!(qty.checked_abs().expect("abs").amount(), dec("2.75"));
        assert!(qty.checked_neg().expect("negatable").is_positive());
    }

    #[test]
    fn qty_checked_add_reports_overflow() {
        let max = Qty::new(Decimal::MAX).expect("max fits");
        let one = Qty::new(Decimal::ONE).expect("one fits");

        assert!(matches!(
            max.checked_add(one),
            Err(CoreError::QtyOverflow {
                operation: "addition"
            })
        ));
    }

    #[test]
    fn qty_checked_mul_rejects_excess_scale() {
        let qty = Qty::new(Decimal::new(1, 18)).expect("18 dp fits");
        let factor = dec("0.000000000000000001");

        assert!(matches!(
            qty.checked_mul(factor),
            Err(CoreError::InvalidQty { .. })
        ));
    }

    #[test]
    fn money_adds_and_subtracts_within_one_currency() {
        let start = Money::new(dec("100.00"), Currency::Usd).expect("valid money");
        let deposit = Money::new(dec("25.50"), Currency::Usd).expect("valid money");

        let total = start.checked_add(deposit).expect("same currency");
        assert_eq!(total.amount(), dec("125.50"));
        assert_eq!(total.currency(), Currency::Usd);

        let back = total.checked_sub(deposit).expect("same currency");
        assert_eq!(back, start);
    }

    #[test]
    fn money_rejects_currency_mismatch() {
        let usd = Money::new(dec("10"), Currency::Usd).expect("valid money");
        let eur = Money::new(dec("10"), Currency::Eur).expect("valid money");

        match usd.checked_add(eur) {
            Err(CoreError::CurrencyMismatch { left, right }) => {
                assert_eq!(left, Currency::Usd);
                assert_eq!(right, Currency::Eur);
            }
            other => panic!("expected currency mismatch, got {other:?}"),
        }
    }

    #[test]
    fn money_notional_follows_signed_quantity() {
        let price = Price::try_from("50.00").expect("valid price");
        let long = Qty::try_from("2").expect("valid qty");
        let short = Qty::try_from("-2").expect("valid qty");

        let long_value = Money::notional(price, long, Currency::Ghs).expect("notional");
        let short_value = Money::notional(price, short, Currency::Ghs).expect("notional");

        assert_eq!(long_value.amount(), dec("100.00"));
        assert_eq!(short_value.amount(), dec("-100.00"));
        assert_eq!(short_value.currency(), Currency::Ghs);
    }

    #[test]
    fn money_checked_mul_reports_overflow() {
        let max = Money::new(Decimal::MAX, Currency::Usd).expect("max fits");

        assert!(matches!(
            max.checked_mul(Decimal::TWO),
            Err(CoreError::MoneyOverflow {
                operation: "multiplication"
            })
        ));
    }

    #[test]
    fn currency_wire_names_are_screaming_snake_case() {
        assert_eq!(
            serde_json::to_string(&Currency::Usd).expect("serde"),
            "\"USD\""
        );
        assert_eq!(
            serde_json::to_string(&Currency::Eur).expect("serde"),
            "\"EUR\""
        );
        assert_eq!(
            serde_json::to_string(&Currency::Gbp).expect("serde"),
            "\"GBP\""
        );
        assert_eq!(
            serde_json::to_string(&Currency::Ghs).expect("serde"),
            "\"GHS\""
        );
    }

    #[test]
    fn currency_parses_case_insensitively() {
        assert_eq!(
            "usd".parse::<Currency>().expect("known code"),
            Currency::Usd
        );
        assert!(matches!(
            "XYZ".parse::<Currency>(),
            Err(CoreError::InvalidCurrency { .. })
        ));
    }

    #[test]
    fn price_serde_round_trips_as_a_string() {
        let price = Price::try_from("123.4500").expect("valid price");
        let json = serde_json::to_string(&price).expect("serializes");

        assert!(json.starts_with('"'), "expected a JSON string, got {json}");
        let back: Price = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, price);
    }

    #[test]
    fn price_deserializes_from_json_numbers_and_strings() {
        let from_number: Price = serde_json::from_str("123.45").expect("JSON number");
        let from_string: Price = serde_json::from_str("\"123.45\"").expect("JSON string");
        let from_integer: Price = serde_json::from_str("42").expect("JSON integer");

        assert_eq!(from_number, from_string);
        assert_eq!(from_integer.amount(), dec("42"));
    }

    #[test]
    fn price_json_number_uses_the_shortest_round_trip_spelling() {
        let parity_edge: Price =
            serde_json::from_str("1.1401208639144897").expect("17-digit JSON number");

        assert_eq!(parity_edge.to_string(), "1.1401208639144897");
    }

    #[test]
    fn money_serde_round_trips_exactly() {
        let money = Money::new(dec("-12.34"), Currency::Ghs).expect("valid money");
        let json = serde_json::to_string(&money).expect("serializes");

        assert!(
            json.contains("\"currency\":\"GHS\""),
            "unexpected wire form: {json}"
        );
        let back: Money = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, money);
        assert_eq!(back.amount(), dec("-12.34"));
    }

    #[test]
    fn money_deserialization_rejects_excess_scale() {
        let json = r#"{"amount":"0.0000000000000000001","currency":"USD"}"#;

        assert!(serde_json::from_str::<Money>(json).is_err());
    }

    #[test]
    fn money_serializes_amount_as_a_string() {
        let money = Money::new(dec("10.50"), Currency::Usd).expect("valid money");
        let json = serde_json::to_string(&money).expect("serializes");

        assert!(
            json.contains("\"amount\":\"10.50\""),
            "unexpected wire form: {json}"
        );
    }
}
