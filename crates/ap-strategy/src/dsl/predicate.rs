//! The DSL v1 condition allowlist and the numeric comparison form.
//!
//! The reference refuses to evaluate strategy text: a condition is either one
//! of the 39 named predicates below or a single numeric comparison over a
//! fixed metric list. Anything else is a validation error. This module is the
//! single source of truth for that grammar.

use super::value::is_js_whitespace;

/// Predicates the DSL v1 allowlist accepts, in the reference's order.
///
/// The list is frozen: adding an entry is a DSL version change, not a bug fix.
pub const SUPPORTED_YAML_PREDICATES: &[&str] = &[
    "ema_20 > ema_50",
    "ema_20 < ema_50",
    "close > ema_20",
    "close < ema_20",
    "close > ema_50",
    "close < ema_50",
    "close > vwap",
    "close < vwap",
    "close > hma_20",
    "close < hma_20",
    "supertrend_up",
    "supertrend_down",
    "ichimoku_bullish",
    "ichimoku_bearish",
    "macd_hist > 0",
    "macd_hist < 0",
    "rsi_14 < 35",
    "rsi_14 < 40",
    "rsi_14 > 50",
    "rsi_14 > 65",
    "rsi_14 > 70",
    "stoch_k < 25",
    "stoch_k > 75",
    "adx_14 > 20",
    "adx_14 > 25",
    "adx_14 < 20",
    "cci_20 < -100",
    "cci_20 > 100",
    "cmf_20 > 0",
    "cmf_20 < 0",
    "mfi_14 < 30",
    "mfi_14 > 70",
    "roc_12 > 0",
    "roc_12 < 0",
    "volume_above_avg",
    "close < bb_lower",
    "close > bb_upper",
    "close > keltner_upper",
    "close < keltner_lower",
];

/// Metrics the numeric comparison form accepts as its left-hand side.
pub(super) const NUMERIC_METRICS: &[&str] = &[
    "rsi_14",
    "adx_14",
    "stoch_k",
    "cci_20",
    "mfi_14",
    "roc_12",
    "macd_hist",
    "cmf_20",
];

/// Comparison operator in a numeric condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ComparisonOp {
    /// `>`
    Greater,
    /// `<`
    Less,
    /// `>=`
    GreaterOrEqual,
    /// `<=`
    LessOrEqual,
}

impl ComparisonOp {
    /// Applies the operator to an observed value and a constant target.
    pub(super) fn apply(self, observed: f64, target: f64) -> bool {
        match self {
            Self::Greater => observed > target,
            Self::Less => observed < target,
            Self::GreaterOrEqual => observed >= target,
            Self::LessOrEqual => observed <= target,
        }
    }
}

/// A parsed `metric op number` condition, for example `rsi_14 < 35`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct NumericComparison<'a> {
    /// Metric name, one of [`NUMERIC_METRICS`].
    pub(super) metric: &'a str,
    /// Comparison operator.
    pub(super) op: ComparisonOp,
    /// Right-hand constant.
    pub(super) target: f64,
}

/// Trims, lowercases, and collapses internal whitespace, exactly as
/// `parseAndValidateYamlStrategy` normalizes every condition.
#[must_use]
pub fn normalize_condition(raw: &str) -> String {
    let trimmed = raw.trim_matches(is_js_whitespace);
    let mut collapsed = String::with_capacity(trimmed.len());
    let mut pending_space = false;
    for ch in trimmed.chars() {
        if is_js_whitespace(ch) {
            pending_space = true;
        } else {
            if pending_space {
                collapsed.push(' ');
                pending_space = false;
            }
            collapsed.push(ch);
        }
    }
    collapsed.to_lowercase()
}

/// Whether a condition is in the DSL v1 allowlist, after normalization.
#[must_use]
pub fn is_valid_condition(condition: &str) -> bool {
    let normalized = normalize_condition(condition);
    SUPPORTED_YAML_PREDICATES.contains(&normalized.as_str())
        || parse_numeric_comparison(&normalized).is_some()
}

/// Parses the numeric comparison form, or returns `None`.
///
/// The grammar matches the reference's `NUMERIC_EXPR`: a known metric, then
/// optional whitespace, one of `>`, `<`, `>=`, `<=`, optional whitespace, and
/// a decimal number that may be negative. No other characters are accepted,
/// so `rsi_14 = 50`, `rsi_14 > 5.5.5`, and `rsi_14 > ` are all rejected.
pub(super) fn parse_numeric_comparison(expression: &str) -> Option<NumericComparison<'_>> {
    let metric = NUMERIC_METRICS
        .iter()
        .copied()
        .find(|metric| expression.starts_with(metric))?;
    let mut rest = &expression[metric.len()..];
    rest = rest.trim_start_matches(is_js_whitespace);
    let (op, after_op) = [
        (">=", ComparisonOp::GreaterOrEqual),
        ("<=", ComparisonOp::LessOrEqual),
        (">", ComparisonOp::Greater),
        ("<", ComparisonOp::Less),
    ]
    .into_iter()
    .find_map(|(token, op)| rest.strip_prefix(token).map(|tail| (op, tail)))?;
    let number = after_op.trim_start_matches(is_js_whitespace);
    let target = parse_signed_decimal(number)?;
    Some(NumericComparison { metric, op, target })
}

/// Parses `-?\d+(\.\d+)?` and nothing else, returning the value.
fn parse_signed_decimal(text: &str) -> Option<f64> {
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let bytes = digits.as_bytes();
    let integer_digits = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if integer_digits == 0 {
        return None;
    }
    let mut consumed = integer_digits;
    if bytes.get(consumed) == Some(&b'.') {
        let fraction_digits = bytes[consumed + 1..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if fraction_digits == 0 {
            return None;
        }
        consumed += 1 + fraction_digits;
    }
    if consumed != bytes.len() {
        return None;
    }
    format!("{sign}{digits}").parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::float_cmp, clippy::unwrap_used)]

    use super::*;

    #[test]
    fn every_allowlisted_predicate_normalizes_to_itself() {
        assert_eq!(SUPPORTED_YAML_PREDICATES.len(), 39);
        for predicate in SUPPORTED_YAML_PREDICATES {
            assert_eq!(normalize_condition(predicate), *predicate);
            assert!(is_valid_condition(predicate), "{predicate}");
        }
    }

    #[test]
    fn conditions_are_trimmed_lowercased_and_collapsed() {
        assert_eq!(normalize_condition("  RSI_14\t>\n 50  "), "rsi_14 > 50");
        assert_eq!(normalize_condition("Supertrend_UP"), "supertrend_up");
        assert_eq!(normalize_condition(""), "");
        assert!(is_valid_condition("  RSI_14  >  50 "));
    }

    #[test]
    fn numeric_comparisons_accept_all_metrics_and_operators() {
        for metric in NUMERIC_METRICS {
            for (suffix, op) in [
                ("> 1", ComparisonOp::Greater),
                ("< 1", ComparisonOp::Less),
                (">= 1", ComparisonOp::GreaterOrEqual),
                ("<= 1", ComparisonOp::LessOrEqual),
            ] {
                let expression = format!("{metric} {suffix}");
                let parsed = parse_numeric_comparison(&expression).expect("parses");
                assert_eq!(parsed.metric, *metric);
                assert_eq!(parsed.op, op);
                assert_eq!(parsed.target, 1.0);
                assert!(is_valid_condition(&expression));
            }
        }
    }

    #[test]
    fn numeric_comparisons_accept_negative_and_fractional_targets() {
        let parsed = parse_numeric_comparison("cci_20 < -100.5").expect("parses");
        assert_eq!(parsed.metric, "cci_20");
        assert_eq!(parsed.op, ComparisonOp::Less);
        assert_eq!(parsed.target, -100.5);
        assert_eq!(
            parse_numeric_comparison("rsi_14>-0").map(|value| value.target),
            Some(-0.0)
        );
    }

    #[test]
    fn malformed_numeric_comparisons_are_rejected() {
        for expression in [
            "rsi_14 = 50",
            "rsi_14 > ",
            "rsi_14 > 5.5.5",
            "rsi_14 > 5.",
            "rsi_14 > .5",
            "rsi_14 > 5 ",
            " rsi_14 > 5",
            "rsi_14 >= ",
            "rsi_140 > 5",
            "ema_20 > 5",
            "close > 5",
            "rsi_14 > 5e3",
        ] {
            assert!(
                parse_numeric_comparison(expression).is_none(),
                "{expression} should not parse"
            );
        }
    }
}
