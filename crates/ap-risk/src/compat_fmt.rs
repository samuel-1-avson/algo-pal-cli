//! JavaScript-compatible text for the compat evaluator's detail strings.
//!
//! The reference builds every risk detail with template literals, so numbers
//! reach the text through two JavaScript conversions:
//!
//! - `Number.prototype.toFixed(n)`, ported by [`to_fixed`]: an exact half
//!   rounds to the larger magnitude, the sign is decided before rounding (so
//!   `(-0.001).toFixed(2)` is `-0.00` but `(-0).toFixed(2)` is `0.00`), and a
//!   magnitude of `1e21` or more falls back to `Number::toString`.
//! - default `Number` to string conversion (`${x}`), ported by
//!   [`number_to_string`]: the shortest round-trip digits, no trailing `.0`,
//!   `-0` printed as `0`, and exponent notation below `1e-6` or from `1e21`.
//!
//! Both operate on the exact IEEE-754 value, because JavaScript rounds the
//! binary double, not its decimal spelling: `(1.005).toFixed(2)` is `1.00`.
//!
//! # Decimals
//!
//! [`decimal_to_fixed`] and [`decimal_to_string`] render a [`Decimal`] the way
//! JavaScript renders the double nearest to it. The conversion to `f64`
//! happens here, only to print: every amount the evaluator compares or returns
//! is computed in `Decimal` before it reaches this module. The decimal's scale
//! therefore never shows (`60000.0` prints as `60000`).
//!
//! # Enum names
//!
//! The reference interpolates string-union values directly, so enums render
//! with their wire spelling (`PERPETUAL`, `FX_PAIR`, `YAHOO_FINANCE`).
//!
//! This module is private on purpose. Consolidating it with the formatters in
//! `ap-tui` and `ap-strategy` into one `ap-core` module is backlog item B-24.

use std::num::FpCategory;

use ap_core::enums::{FeedStatus, InstrumentType, ProviderId};
use rust_decimal::Decimal;

/// Magnitude from which `toFixed` returns `Number::toString` instead.
const TO_FIXED_TEXT_LIMIT: f64 = 1e21;

/// Largest fraction-digit count rendered with exact integer arithmetic.
///
/// Below [`TO_FIXED_TEXT_LIMIT`] a double is under `2^70`, so
/// `mantissa * 10^17` stays inside `u128`. The evaluator uses at most four.
///
/// Above this count [`to_fixed`] falls back to Rust's formatter, which rounds
/// exact halves to even instead of away from zero and so can differ from
/// JavaScript. Callers must stay at or below this count; only the evaluator's
/// 0/1/2/4 are reachable today.
const MAX_EXACT_DIGITS: usize = 17;

/// Largest decimal exponent printed without exponent notation.
const MAX_PLAIN_EXPONENT: i64 = 21;

/// Smallest decimal exponent printed without exponent notation.
const MIN_PLAIN_EXPONENT: i64 = -6;

/// Ports `Number.prototype.toFixed(digits)`.
#[must_use]
pub(crate) fn to_fixed(value: f64, digits: usize) -> String {
    if !value.is_finite() {
        return number_to_string(value);
    }
    // The sign is taken before rounding, and `-0 < 0` is false.
    let negative = value < 0.0;
    let magnitude = value.abs();
    let body = if magnitude >= TO_FIXED_TEXT_LIMIT {
        number_to_string(magnitude)
    } else {
        match fixed_units(magnitude, digits) {
            Some(units) => place_point(units, digits),
            // Unreachable for `digits <= MAX_EXACT_DIGITS`; Rust's formatter
            // differs from JavaScript only on exact binary ties.
            None => format!("{magnitude:.digits$}"),
        }
    };
    if negative { format!("-{body}") } else { body }
}

/// Ports JavaScript's default `Number` to string conversion (`String(x)`).
#[must_use]
pub(crate) fn number_to_string(value: f64) -> String {
    match value.classify() {
        FpCategory::Nan => return "NaN".to_owned(),
        FpCategory::Zero => return "0".to_owned(),
        FpCategory::Infinite => {
            return if value.is_sign_negative() {
                "-Infinity"
            } else {
                "Infinity"
            }
            .to_owned();
        }
        FpCategory::Normal | FpCategory::Subnormal => {}
    }
    if value < 0.0 {
        return format!("-{}", number_to_string(-value));
    }

    // Rust's `{:e}` prints the shortest round-trip digits, the same digit
    // string ECMAScript's Number::toString selects.
    let scientific = format!("{value:e}");
    let Some((mantissa, exponent)) = scientific.split_once('e') else {
        return format!("{value}");
    };
    let Ok(exponent) = exponent.parse::<i64>() else {
        return format!("{value}");
    };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let Ok(count) = i64::try_from(digits.len()) else {
        return format!("{value}");
    };
    // `value = 0.digits * 10^point`, in the specification's terms `n`.
    let point = exponent + 1;

    if count <= point && point <= MAX_PLAIN_EXPONENT {
        let zeros = usize::try_from(point - count).unwrap_or(0);
        format!("{digits}{}", "0".repeat(zeros))
    } else if 0 < point && point <= MAX_PLAIN_EXPONENT {
        let split = usize::try_from(point).unwrap_or(0);
        format!("{}.{}", &digits[..split], &digits[split..])
    } else if MIN_PLAIN_EXPONENT < point && point <= 0 {
        let zeros = usize::try_from(-point).unwrap_or(0);
        format!("0.{}{digits}", "0".repeat(zeros))
    } else {
        let power = point - 1;
        let sign = if power < 0 { '-' } else { '+' };
        let magnitude = power.abs();
        match digits.split_at_checked(1) {
            Some((lead, "")) => format!("{lead}e{sign}{magnitude}"),
            Some((lead, rest)) => format!("{lead}.{rest}e{sign}{magnitude}"),
            None => format!("{value:e}"),
        }
    }
}

/// Converts a decimal to the nearest double, the value JavaScript would hold.
///
/// Rust's float parser rounds correctly, and a decimal's text is always a
/// plain decimal literal, so the fallback is unreachable.
#[must_use]
pub(crate) fn decimal_to_f64(value: Decimal) -> f64 {
    value.to_string().parse::<f64>().unwrap_or(f64::NAN)
}

/// `toFixed(digits)` applied to the double nearest to `value`.
#[must_use]
pub(crate) fn decimal_to_fixed(value: Decimal, digits: usize) -> String {
    to_fixed(decimal_to_f64(value), digits)
}

/// `String(x)` applied to the double nearest to `value`.
#[must_use]
pub(crate) fn decimal_to_string(value: Decimal) -> String {
    number_to_string(decimal_to_f64(value))
}

/// Wire spelling of an instrument type, as the reference interpolates it.
#[must_use]
pub(crate) fn instrument_type_name(value: InstrumentType) -> String {
    let name = match value {
        InstrumentType::Perpetual => "PERPETUAL",
        InstrumentType::Spot => "SPOT",
        InstrumentType::FxPair => "FX_PAIR",
        InstrumentType::Futures => "FUTURES",
        InstrumentType::Equity => "EQUITY",
        InstrumentType::Etf => "ETF",
        InstrumentType::Index => "INDEX",
        other => return variant_wire_name(&other),
    };
    name.to_owned()
}

/// Wire spelling of a feed status, as the reference interpolates it.
#[must_use]
pub(crate) fn feed_status_name(value: FeedStatus) -> String {
    let name = match value {
        FeedStatus::Live => "LIVE",
        FeedStatus::Delayed => "DELAYED",
        FeedStatus::Historical => "HISTORICAL",
        FeedStatus::Testnet => "TESTNET",
        FeedStatus::Stale => "STALE",
        FeedStatus::Disconnected => "DISCONNECTED",
        FeedStatus::Unavailable => "UNAVAILABLE",
        other => return variant_wire_name(&other),
    };
    name.to_owned()
}

/// Wire spelling of a provider id, as the reference interpolates it.
#[must_use]
pub(crate) fn provider_name(value: ProviderId) -> String {
    let name = match value {
        ProviderId::Hyperliquid => "HYPERLIQUID",
        ProviderId::Kraken => "KRAKEN",
        ProviderId::YahooFinance => "YAHOO_FINANCE",
        ProviderId::EcbFrankfurter => "ECB_FRANKFURTER",
        ProviderId::OpenErApi => "OPEN_ER_API",
        ProviderId::FxReference => "FX_REFERENCE",
        ProviderId::Coinbase => "COINBASE",
        other => return variant_wire_name(&other),
    };
    name.to_owned()
}

/// Fallback for variants added to `ap-core` after this port: serde's
/// `SCREAMING_SNAKE_CASE` rule applied to the derived `Debug` name.
fn variant_wire_name(value: &impl std::fmt::Debug) -> String {
    let name = format!("{value:?}");
    let mut wire = String::with_capacity(name.len() + 4);
    for (index, character) in name.char_indices() {
        if index > 0 && character.is_uppercase() {
            wire.push('_');
        }
        wire.push(character.to_ascii_uppercase());
    }
    wire
}

/// Returns `round(magnitude * 10^digits)` with `toFixed`'s tie rule (an exact
/// half picks the larger integer), or `None` when the exact integer math
/// would overflow.
///
/// `magnitude` must be finite, non-negative and below `1e21`. The double is
/// decomposed into `mantissa * 2^exponent`, so the midpoint test is exact.
fn fixed_units(magnitude: f64, digits: usize) -> Option<u128> {
    if digits > MAX_EXACT_DIGITS {
        return None;
    }
    let bits = magnitude.to_bits();
    let biased_exponent = i64::try_from((bits >> 52) & 0x7ff).ok()?;
    let fraction = bits & ((1_u64 << 52) - 1);
    let (mantissa, exponent) = if biased_exponent == 0 {
        (u128::from(fraction), -1074_i64)
    } else {
        (u128::from(fraction | (1_u64 << 52)), biased_exponent - 1075)
    };

    let mut five_power = 1_u128;
    for _ in 0..digits {
        five_power = five_power.checked_mul(5)?;
    }
    // magnitude * 10^digits = mantissa * 5^digits * 2^(exponent + digits)
    let numerator = mantissa.checked_mul(five_power)?;
    let shift = exponent.checked_add(i64::try_from(digits).ok()?)?;

    if shift >= 0 {
        let factor = 1_u128.checked_shl(u32::try_from(shift).ok()?)?;
        return numerator.checked_mul(factor);
    }
    let down = u32::try_from(shift.checked_neg()?).ok()?;
    if down >= 127 {
        // `numerator < 2^93`, so the scaled value is far below one half.
        return Some(0);
    }
    let divisor = 1_u128 << down;
    let quotient = numerator >> down;
    let remainder = numerator & (divisor - 1);
    if remainder >= divisor - remainder {
        quotient.checked_add(1)
    } else {
        Some(quotient)
    }
}

/// Places a decimal point `digits` places from the right of `units`,
/// left-padding with zeros so at least one integer digit remains.
fn place_point(units: u128, digits: usize) -> String {
    let mut text = units.to_string();
    if digits == 0 {
        return text;
    }
    if text.len() <= digits {
        text.insert_str(0, &"0".repeat(digits + 1 - text.len()));
    }
    let split = text.len() - digits;
    text.insert(split, '.');
    text
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::str::FromStr;

    use ap_core::enums::{FeedStatus, InstrumentType, ProviderId};
    use rust_decimal::Decimal;

    use super::{
        decimal_to_fixed, decimal_to_string, feed_status_name, instrument_type_name,
        number_to_string, provider_name, to_fixed, variant_wire_name,
    };

    fn dec(text: &str) -> Decimal {
        Decimal::from_str(text).unwrap()
    }

    #[test]
    fn to_fixed_matches_node_on_ties_signs_and_limits() {
        // Every expected string was produced by Node 22's `toFixed`.
        let cases: [(f64, usize, &str); 28] = [
            (1.25, 1, "1.3"),
            (-1.25, 1, "-1.3"),
            (1.005, 2, "1.00"),
            (0.125, 2, "0.13"),
            (-0.125, 2, "-0.13"),
            (0.0, 1, "0.0"),
            (-0.0, 2, "0.00"),
            (-0.001, 2, "-0.00"),
            (1e21, 2, "1e+21"),
            (-1e21, 2, "-1e+21"),
            (600.0, 0, "600"),
            (0.15, 1, "0.1"),
            (0.05, 1, "0.1"),
            (2.5, 0, "3"),
            (-2.5, 0, "-3"),
            (0.5, 0, "1"),
            (1.799_999_999_999_999_8, 2, "1.80"),
            (6002.4, 2, "6002.40"),
            (5e-324, 2, "0.00"),
            (123.456, 4, "123.4560"),
            (1.45, 1, "1.4"),
            (8.345, 2, "8.35"),
            (999_999_999_999_999_900_000.0, 2, "999999999999999868928.00"),
            (0.000_001, 4, "0.0000"),
            (-0.000_05, 4, "-0.0001"),
            (35.0007, 1, "35.0"),
            (60_000.0, 2, "60000.00"),
            (0.0, 0, "0"),
        ];
        for (value, digits, expected) in cases {
            assert_eq!(
                to_fixed(value, digits),
                expected,
                "({value}).toFixed({digits})"
            );
        }
    }

    #[test]
    fn to_fixed_prints_non_finite_values_like_javascript() {
        assert_eq!(to_fixed(f64::NAN, 2), "NaN");
        assert_eq!(to_fixed(f64::INFINITY, 1), "Infinity");
        assert_eq!(to_fixed(f64::NEG_INFINITY, 1), "-Infinity");
    }

    #[test]
    fn number_to_string_matches_node() {
        // Every expected string was produced by Node 22's `String(x)`.
        let cases: [(f64, &str); 24] = [
            (0.0, "0"),
            (-0.0, "0"),
            (60_000.0, "60000"),
            (0.1, "0.1"),
            (1.08, "1.08"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (1.5e-7, "1.5e-7"),
            (0.000_001, "0.000001"),
            (1e-7, "1e-7"),
            (123_456_789.123, "123456789.123"),
            (-42.5, "-42.5"),
            (0.1 + 0.2, "0.30000000000000004"),
            (5e-324, "5e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
            (9_007_199_254_740_992.0, "9007199254740992"),
            (123e-20, "1.23e-18"),
            (35.0, "35"),
            (120.0, "120"),
            (-1e-7, "-1e-7"),
            (100.5, "100.5"),
            (1_234_567_890_123_456_800.0, "1234567890123456800"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (value, expected) in cases {
            assert_eq!(number_to_string(value), expected, "String({value})");
        }
        assert_eq!(number_to_string(f64::NAN), "NaN");
    }

    #[test]
    fn decimals_render_like_the_nearest_javascript_double() {
        assert_eq!(decimal_to_string(dec("60000.0")), "60000");
        assert_eq!(decimal_to_string(dec("0.10")), "0.1");
        assert_eq!(decimal_to_string(dec("-0")), "0");
        assert_eq!(decimal_to_string(dec("1.08")), "1.08");
        assert_eq!(decimal_to_string(dec("0.0000001")), "1e-7");
        assert_eq!(decimal_to_fixed(dec("6002.400"), 2), "6002.40");
        // The double nearest to 1.005 lies below the midpoint.
        assert_eq!(decimal_to_fixed(dec("1.005"), 2), "1.00");
        assert_eq!(decimal_to_fixed(dec("-0.00001"), 4), "-0.0000");
        assert_eq!(decimal_to_fixed(dec("-0.0"), 4), "0.0000");
        assert_eq!(decimal_to_fixed(dec("0.054"), 2), "0.05");
    }

    #[test]
    fn enum_names_match_the_serde_wire_spelling() {
        let types = [
            InstrumentType::Perpetual,
            InstrumentType::Spot,
            InstrumentType::FxPair,
            InstrumentType::Futures,
            InstrumentType::Equity,
            InstrumentType::Etf,
            InstrumentType::Index,
        ];
        for value in types {
            let wire = serde_json::to_value(value).unwrap();
            assert_eq!(instrument_type_name(value), wire.as_str().unwrap());
            assert_eq!(variant_wire_name(&value), wire.as_str().unwrap());
        }
        let statuses = [
            FeedStatus::Live,
            FeedStatus::Delayed,
            FeedStatus::Historical,
            FeedStatus::Testnet,
            FeedStatus::Stale,
            FeedStatus::Disconnected,
            FeedStatus::Unavailable,
        ];
        for value in statuses {
            let wire = serde_json::to_value(value).unwrap();
            assert_eq!(feed_status_name(value), wire.as_str().unwrap());
            assert_eq!(variant_wire_name(&value), wire.as_str().unwrap());
        }
        let providers = [
            ProviderId::Hyperliquid,
            ProviderId::Kraken,
            ProviderId::YahooFinance,
            ProviderId::EcbFrankfurter,
            ProviderId::OpenErApi,
            ProviderId::FxReference,
            ProviderId::Coinbase,
        ];
        for value in providers {
            let wire = serde_json::to_value(value).unwrap();
            assert_eq!(provider_name(value), wire.as_str().unwrap());
            assert_eq!(variant_wire_name(&value), wire.as_str().unwrap());
        }
    }
}
