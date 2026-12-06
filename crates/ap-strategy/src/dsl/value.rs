//! JavaScript coercions used by the reference parser.
//!
//! `parseAndValidateYamlStrategy` reads its input through JavaScript's
//! `String()` and `Number()` casts, so a YAML scalar's *type* decides how the
//! value is read: `name: 1.0` is a number, `name: "1.0"` is text, `name:` is
//! null. This module isolates those casts so `parse` stays readable and every
//! quirk has one home.
//!
//! The functions are deliberately permissive where JavaScript is permissive:
//! `Number("")` is `0`, `Number("abc")` is `NaN`, and `String([1, 2])` is
//! `"1,2"`. Callers that need a fallback for a non-finite number check
//! [`js_number`] for `f64::is_finite` themselves, exactly as the reference
//! uses `Number.isFinite`.

use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

/// The whitespace set matched by a JavaScript regular-expression `\s`.
///
/// It is wider than [`char::is_whitespace`]: JavaScript also treats the byte
/// order mark as whitespace and does not treat `U+0085` (NEL) as one.
#[must_use]
pub(super) fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// Number of UTF-16 code units in `text`, which is what JavaScript's
/// `String.prototype.length` reports.
#[must_use]
pub(super) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Truncates `text` to at most `limit` UTF-16 code units.
///
/// JavaScript's `slice` can cut a surrogate pair in half and keep the lone
/// half. Rust strings cannot hold a lone surrogate, so a pair that would be
/// split is dropped instead. Only non-BMP text is affected.
#[must_use]
pub(super) fn truncate_utf16(text: &str, limit: usize) -> String {
    let mut used = 0_usize;
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let width = ch.len_utf16();
        if used + width > limit {
            break;
        }
        used += width;
        out.push(ch);
    }
    out
}

/// The hash view of a YAML node, or `None` for every other kind.
#[must_use]
pub(super) fn as_hash(node: &Yaml) -> Option<&Hash> {
    match node {
        Yaml::Hash(map) => Some(map),
        _ => None,
    }
}

/// Looks up a string key in a YAML mapping.
#[must_use]
pub(super) fn map_get<'a>(map: &'a Hash, key: &str) -> Option<&'a Yaml> {
    map.get(&Yaml::String(key.to_owned()))
}

/// Reproduces the reference's `obj[key] ?? fallback` followed by `Number(...)`.
///
/// A missing key and an explicit YAML `null` both take the fallback, because
/// `??` treats `null` and `undefined` alike.
#[must_use]
pub(super) fn number_or(map: Option<&Hash>, key: &str, fallback: f64) -> f64 {
    match map.and_then(|map| map_get(map, key)) {
        None | Some(Yaml::Null) => fallback,
        Some(node) => js_number(node),
    }
}

/// Reproduces `key in obj && obj[key] !== null ? Number(obj[key]) : null`.
#[must_use]
pub(super) fn optional_number(map: Option<&Hash>, key: &str) -> Option<f64> {
    match map.and_then(|map| map_get(map, key)) {
        None | Some(Yaml::Null) => None,
        Some(node) => Some(js_number(node)),
    }
}

/// Reproduces JavaScript's `String(value)`.
#[must_use]
pub(super) fn js_string(node: &Yaml) -> String {
    match node {
        Yaml::Null | Yaml::BadValue | Yaml::Alias(_) => String::new(),
        Yaml::Boolean(value) => value.to_string(),
        Yaml::Integer(value) => value.to_string(),
        Yaml::Real(text) => js_number_to_string(parse_yaml_real(text)),
        Yaml::String(text) => text.clone(),
        Yaml::Array(items) => items
            .iter()
            .map(js_string)
            .collect::<Vec<String>>()
            .join(","),
        Yaml::Hash(_) => "[object Object]".to_owned(),
    }
}

/// Reproduces JavaScript's `Number(value)`.
#[must_use]
pub(super) fn js_number(node: &Yaml) -> f64 {
    match node {
        // `Number(null)` and `Number(false)` are both 0.
        Yaml::Null | Yaml::Boolean(false) => 0.0,
        Yaml::Boolean(true) => 1.0,
        #[allow(clippy::cast_precision_loss)] // YAML integers are well inside 2^53.
        Yaml::Integer(value) => *value as f64,
        Yaml::Real(text) => parse_yaml_real(text),
        Yaml::String(text) => parse_js_number(text),
        Yaml::Array(items) => match items.as_slice() {
            [] => 0.0,
            [only] => js_number(only),
            _ => f64::NAN,
        },
        Yaml::Hash(_) | Yaml::Alias(_) | Yaml::BadValue => f64::NAN,
    }
}

/// Reproduces JavaScript's `String(number)`, used for serialization.
///
/// Integer-valued numbers below `1e21` print without a fractional part and
/// without an exponent, matching the reference's `toFixed(2)` round-trip. Very
/// small or very large values fall back to Rust's shortest round-trip form,
/// which differs from JavaScript only in exponent formatting.
#[must_use]
pub(super) fn js_number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value.abs() < f64::MIN_POSITIVE {
        return "0".to_owned();
    }
    if value.fract().abs() < f64::EPSILON && value.abs() < 1e21 {
        return format!("{value:.0}");
    }
    format!("{value}")
}

/// Parses the text of a YAML `!!float` scalar the way the reference's YAML
/// reader does, including the `.inf`/`.nan` spellings.
fn parse_yaml_real(text: &str) -> f64 {
    match text {
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => f64::INFINITY,
        "-.inf" | "-.Inf" | "-.INF" => f64::NEG_INFINITY,
        ".nan" | ".NaN" | ".NAN" => f64::NAN,
        _ => text.parse::<f64>().unwrap_or(f64::NAN),
    }
}

/// Reproduces JavaScript's `Number(string)`.
///
/// Returns `NaN` for anything that is not a `StringNumericLiteral`: empty and
/// blank strings are `0`, `Infinity` is accepted with an optional sign, radix
/// prefixes `0x`/`0o`/`0b` are accepted, and `Rust`-only spellings such as
/// `inf` or `nan` are rejected.
#[must_use]
pub(super) fn parse_js_number(text: &str) -> f64 {
    let trimmed = text.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return 0.0;
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    for (prefix, radix) in [
        ("0x", 16_u32),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            return match u128::from_str_radix(digits, radix) {
                Ok(value) => radix_to_f64(value),
                Err(_) => f64::NAN,
            };
        }
    }
    if !is_decimal_literal(trimmed) {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

/// Converts a radix-literal integer to `f64` without a lossy cast warning.
#[allow(clippy::cast_precision_loss)] // Radix literals above 2^53 lose precision, as in JavaScript.
fn radix_to_f64(value: u128) -> f64 {
    value as f64
}

/// Whether `text` matches JavaScript's decimal `StringNumericLiteral` grammar:
/// an optional sign, digits with an optional fraction (or just a fraction),
/// and an optional exponent.
fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0_usize;
    if matches!(bytes.first().copied(), Some(b'+' | b'-')) {
        index += 1;
    }
    let mut integer_digits = 0_usize;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
        integer_digits += 1;
    }
    let mut fraction_digits = 0_usize;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
            fraction_digits += 1;
        }
    }
    if integer_digits == 0 && fraction_digits == 0 {
        return false;
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        let mut exponent_digits = 0_usize;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
            exponent_digits += 1;
        }
        if exponent_digits == 0 {
            return false;
        }
    }
    index == bytes.len()
}

/// Reproduces `Number(value.toFixed(2))` for the magnitudes the DSL allows.
///
/// JavaScript rounds the *exact* binary value, half away from zero. Two
/// cheaper spellings get this wrong: `{value:.2}` rounds ties to even
/// (`0.125` becomes `0.12`), and `value * 100.0` rounds a near-tie up to an
/// exact tie (`2.675 * 100.0` is exactly `267.5`, while the real product is
/// `267.4999...`). Reading the exact decimal expansion and rounding on its
/// third fractional digit reproduces the reference rule for every value.
///
/// Both the parser's risk clamps and the serializer's `toFixed(2)` call sites
/// use this, so a value cannot round one way on the way in and another on the
/// way out.
#[must_use]
pub(super) fn number_to_fixed_2(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    // An `f64` in the DSL's range has fewer than 60 fractional digits, so this
    // is the exact expansion; the third digit alone decides the rounding.
    let expanded = format!("{value:.60}");
    let Some((integer, fraction)) = expanded.split_once('.') else {
        return value;
    };
    let negative = integer.starts_with('-');
    let Ok(whole) = integer.trim_start_matches('-').parse::<i64>() else {
        return value;
    };
    let Ok(decimals) = fraction.get(..2).unwrap_or("00").parse::<i64>() else {
        return value;
    };
    let round_up = fraction
        .as_bytes()
        .get(2)
        .is_some_and(|digit| *digit >= b'5');
    let hundredths = whole * 100 + decimals + i64::from(round_up);
    #[allow(clippy::cast_precision_loss)] // `hundredths` is far inside 2^53.
    let rounded = hundredths as f64 / 100.0;
    if negative { -rounded } else { rounded }
}
