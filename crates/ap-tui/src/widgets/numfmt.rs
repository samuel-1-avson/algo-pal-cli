//! JavaScript-compatible number text for the ASCII renderers.
//!
//! The frozen reference formats labels with `Number.prototype.toFixed` and
//! monetary values with `Intl.NumberFormat('en-US')`. Rust's own formatter
//! agrees with both for every non-tied value, but it rounds exact decimal
//! midpoints to even, does not group thousands, and keeps the sign of `-0`.
//! These helpers reproduce the reference's text from the exact IEEE-754 value
//! instead of from a decimal approximation, so labels stay byte-identical even
//! when a computed row price lands exactly on a rounding midpoint.
//!
//! Both formatters are total: non-finite values render with the JavaScript
//! spellings (`NaN`, `Infinity`, `-Infinity`) and absurd magnitudes fall back
//! to Rust's formatter rather than overflowing the integer math.

/// Rounds `value` the way `Math.round` does: to the nearest integer, with an
/// exact half rounded toward positive infinity.
///
/// The comparison is done on the exact fractional part instead of the classic
/// `(value + 0.5).floor()`: the addition itself rounds in IEEE-754, so
/// `0.49999999999999994 + 0.5` becomes exactly `1.0` and the old formula
/// returned `1` instead of `0`. For a finite `f64`, `value - value.floor()` is
/// exact, so this is a single rounding step.
#[must_use]
pub(crate) fn round(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// Rounds a non-negative computed index the way `Math.round` does.
// Every caller derives its index from a non-negative ratio, so the saturating
// cast only ever clamps NaN (to zero) and absurd sizes.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn round_index(value: f64) -> usize {
    round(value) as usize
}

/// Truncates a non-negative computed index the way `Math.floor` does.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn floor_index(value: f64) -> usize {
    value.floor() as usize
}

/// Rounds a non-negative computed index up the way `Math.ceil` does.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn ceil_index(value: f64) -> usize {
    value.ceil() as usize
}

/// Formats `value` with exactly `digits` fraction digits, rounding an exact
/// midpoint away from zero like `Number.prototype.toFixed`.
#[must_use]
pub(crate) fn to_fixed(value: f64, digits: usize) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-Infinity".to_owned()
        } else {
            "Infinity".to_owned()
        };
    }
    match scaled_units(value, digits) {
        Some((negative, units)) => {
            let mut text = String::new();
            if negative {
                text.push('-');
            }
            text.push_str(&fixed_digits(units, digits));
            text
        }
        // Only reachable for exponents Rust's integer math cannot hold; no
        // rendered price or size in the reference approaches them.
        None => format!("{value:.digits$}"),
    }
}

/// Formats `value` with grouped thousands and between `min_digits` and
/// `max_digits` fraction digits, the way `Intl.NumberFormat('en-US')` does.
#[must_use]
pub(crate) fn to_locale_string(value: f64, min_digits: usize, max_digits: usize) -> String {
    let min_digits = min_digits.min(max_digits);
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-Infinity".to_owned()
        } else {
            "Infinity".to_owned()
        };
    }
    let Some((negative, units)) = scaled_units(value, max_digits) else {
        let fallback = to_fixed(value, max_digits);
        let (negative, body) = match fallback.strip_prefix('-') {
            Some(body) => (true, body),
            None => (false, fallback.as_str()),
        };
        let (integer, fraction) = match body.split_once('.') {
            Some((integer, fraction)) => (integer, fraction),
            None => (body, ""),
        };
        let mut fraction = fraction.to_owned();
        while fraction.len() > min_digits && fraction.ends_with('0') {
            fraction.pop();
        }
        let mut text = String::new();
        if negative {
            text.push('-');
        }
        text.push_str(&group_thousands(integer));
        if !fraction.is_empty() {
            text.push('.');
            text.push_str(&fraction);
        }
        return text;
    };

    let fixed = fixed_digits(units, max_digits);
    let (integer, mut fraction) = match fixed.split_once('.') {
        Some((integer, fraction)) => (integer.to_owned(), fraction.to_owned()),
        None => (fixed, String::new()),
    };
    while fraction.len() > min_digits && fraction.ends_with('0') {
        fraction.pop();
    }

    let mut text = String::new();
    if negative {
        text.push('-');
    }
    text.push_str(&group_thousands(&integer));
    if !fraction.is_empty() {
        text.push('.');
        text.push_str(&fraction);
    }
    text
}

/// Pads `text` on the left with `fill` to `width` terminal cells, never cutting.
#[must_use]
pub(crate) fn pad_start(text: &str, width: usize, fill: char) -> String {
    let length = crate::widgets::text_width(text);
    if length >= width {
        return text.to_owned();
    }
    let mut padded = String::with_capacity(text.len() + (width - length) * fill.len_utf8());
    for _ in 0..width - length {
        padded.push(fill);
    }
    padded.push_str(text);
    padded
}

/// Pads `text` on the right with `fill` to `width` terminal cells, never cutting.
#[must_use]
pub(crate) fn pad_end(text: &str, width: usize, fill: char) -> String {
    let length = crate::widgets::text_width(text);
    if length >= width {
        return text.to_owned();
    }
    let mut padded = String::with_capacity(text.len() + (width - length) * fill.len_utf8());
    padded.push_str(text);
    for _ in 0..width - length {
        padded.push(fill);
    }
    padded
}

/// Returns the exact decimal digits of `value * 10^digits`, rounded to an
/// integer.
///
/// An exact midpoint rounds away from zero, which is `Number.prototype.toFixed`
/// (the specification takes the sign first, then picks the larger `n`) and also
/// `Intl.NumberFormat`'s default `halfExpand`. The value is decomposed into its
/// IEEE-754 mantissa and exponent, so the comparison against the midpoint is
/// exact.
fn scaled_units(value: f64, digits: usize) -> Option<(bool, u128)> {
    if !value.is_finite() || digits > 18 {
        return None;
    }
    let magnitude = value.abs();
    let negative = value.is_sign_negative() && magnitude.to_bits() != 0;
    let bits = magnitude.to_bits();
    let stored_exponent = i32::try_from((bits >> 52) & 0x7ff).ok()?;
    let fraction = bits & ((1_u64 << 52) - 1);
    let (mantissa, exponent) = if stored_exponent == 0 {
        (u128::from(fraction), -1074_i32)
    } else {
        (u128::from(fraction | (1_u64 << 52)), stored_exponent - 1075)
    };

    let mut power_of_five = 1_u128;
    for _ in 0..digits {
        power_of_five = power_of_five.checked_mul(5)?;
    }
    let numerator = mantissa.checked_mul(power_of_five)?;
    let shift = exponent.checked_add(i32::try_from(digits).ok()?)?;

    if shift >= 0 {
        let factor = 1_u128.checked_shl(u32::try_from(shift).ok()?)?;
        return numerator.checked_mul(factor).map(|units| (negative, units));
    }

    let amount = u32::try_from(-shift).ok()?;
    if amount >= 128 {
        return Some((negative, 0));
    }
    let divisor = 1_u128 << amount;
    let quotient = numerator / divisor;
    let remainder = numerator % divisor;
    let doubled = remainder * 2;
    let round_up = doubled >= divisor;
    Some((negative, if round_up { quotient + 1 } else { quotient }))
}

/// Places a decimal point `digits` places from the right of `units`.
fn fixed_digits(units: u128, digits: usize) -> String {
    let mut digits_text = units.to_string();
    if digits == 0 {
        return digits_text;
    }
    if digits_text.len() <= digits {
        digits_text.insert_str(0, &"0".repeat(digits + 1 - digits_text.len()));
    }
    let split = digits_text.len() - digits;
    format!("{}.{}", &digits_text[..split], &digits_text[split..])
}

/// Inserts `,` between each group of three integer digits.
pub(crate) fn group_thousands(digits: &str) -> String {
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    let length = digits.len();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (length - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    #![allow(clippy::float_cmp)] // exact hand-computed rounding values

    use super::{pad_end, pad_start, round, round_index, to_fixed, to_locale_string};

    #[test]
    fn to_fixed_matches_javascript_rounding() {
        // Values asserted against Node's `Number.prototype.toFixed`.
        assert_eq!(to_fixed(1.25, 1), "1.3");
        assert_eq!(to_fixed(-1.25, 1), "-1.3");
        assert_eq!(to_fixed(1.005, 2), "1.00");
        // `2.675` is stored just below the decimal midpoint, so a single
        // rounding step at the final precision keeps the reference's "2.67".
        assert_eq!(to_fixed(2.675, 2), "2.67");
        assert_eq!(to_fixed(-2.675, 2), "-2.67");
        assert_eq!(to_fixed(0.125, 2), "0.13");
        assert_eq!(to_fixed(-0.125, 2), "-0.13");
        // Negative exact midpoints also round away from zero (Node 22).
        assert_eq!(to_fixed(-2.5, 0), "-3");
        assert_eq!(to_fixed(-1.5, 0), "-2");
        assert_eq!(to_fixed(-0.5, 0), "-1");
        assert_eq!(to_fixed(110_740.5, 0), "110741");
        assert_eq!(to_fixed(110_740.4, 0), "110740");
        assert_eq!(to_fixed(44_412.0, 1), "44412.0");
        assert_eq!(to_fixed(0.0, 5), "0.00000");
        assert_eq!(to_fixed(-0.0, 5), "0.00000");
        assert_eq!(to_fixed(0.000_001, 5), "0.00000");
        assert_eq!(to_fixed(f64::NAN, 2), "NaN");
        assert_eq!(to_fixed(f64::INFINITY, 2), "Infinity");
        assert_eq!(to_fixed(f64::NEG_INFINITY, 2), "-Infinity");
    }

    #[test]
    fn to_locale_string_groups_and_keeps_one_to_two_fraction_digits() {
        assert_eq!(to_locale_string(44_412.0, 1, 2), "44,412.0");
        assert_eq!(to_locale_string(50_632.5, 1, 2), "50,632.5");
        assert_eq!(to_locale_string(48_251.666, 1, 2), "48,251.67");
        assert_eq!(to_locale_string(104_250.0, 2, 2), "104,250.00");
        assert_eq!(to_locale_string(0.0, 2, 2), "0.00");
        assert_eq!(to_locale_string(-1_234.5, 1, 2), "-1,234.5");
        assert_eq!(to_locale_string(999.0, 1, 2), "999.0");
        // `Intl.NumberFormat` rounds exact midpoints away from zero.
        assert_eq!(to_locale_string(-0.125, 2, 2), "-0.13");
        assert_eq!(to_locale_string(0.125, 2, 2), "0.13");
    }

    #[test]
    fn rounding_and_padding_follow_javascript() {
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -2.0);
        assert_eq!(round_index(2.5), 3);
        assert_eq!(pad_start("44", 5, ' '), "   44");
        assert_eq!(pad_end("44", 5, ' '), "44   ");
        assert_eq!(pad_start("toolong", 3, ' '), "toolong");
    }

    #[test]
    fn padding_uses_terminal_cells_for_wide_characters() {
        // Each CJK glyph occupies two terminal cells; padding must count
        // cells rather than scalar values so table columns line up.
        assert_eq!(pad_start("日本", 5, ' '), " 日本");
        assert_eq!(pad_end("日本", 5, ' '), "日本 ");
        assert_eq!(pad_start("日", 4, '0'), "00日");
        assert_eq!(pad_end("日", 4, '.'), "日..");
    }

    #[test]
    fn rounding_happens_once_at_the_final_integer() {
        // `(x + 0.5).floor()` rounds twice: the addition itself rounds in
        // IEEE-754, and 0.49999999999999994 + 0.5 is exactly 1.0.
        assert_eq!(round(0.499_999_999_999_999_94), 0.0);
        assert_eq!(round(-0.499_999_999_999_999_94), 0.0);
        // Exact ties still round toward positive infinity.
        assert_eq!(round(0.5), 1.0);
        assert_eq!(round(-0.5), 0.0);
        assert_eq!(round(1.5), 2.0);
        // Large values stay integral and do not gain a spurious unit.
        assert_eq!(round(4_503_599_627_370_495.5), 4_503_599_627_370_496.0);
        assert!(round(f64::NAN).is_nan());
        assert_eq!(round(f64::INFINITY), f64::INFINITY);
        assert_eq!(round(f64::NEG_INFINITY), f64::NEG_INFINITY);
    }
}
