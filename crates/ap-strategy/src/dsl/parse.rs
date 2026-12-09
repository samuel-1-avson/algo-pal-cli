//! `parseAndValidateYamlStrategy`: the DSL v1 YAML parser and validator.
//!
//! The port keeps the reference's order of operations and its exact error
//! strings, because both are part of the frozen output:
//!
//! 1. reject an empty or near-empty source, then an over-long one;
//! 2. parse exactly one YAML 1.2 document and require a top-level mapping;
//! 3. sanitize `name`, default and slice `description`;
//! 4. normalize and validate `entry.conditions` and `exit.conditions`;
//! 5. clamp `risk` into the conservative paper-trading envelope.
//!
//! YAML parsing is bounded by [`super::limits`]: 1 MiB of input, 32 levels of
//! nesting, 256 alias expansions, and 10,000 expanded nodes. A document over a
//! cap is refused with a resource-limit error instead of being expanded in
//! memory (an alias bomb would otherwise exhaust it before validation runs).
//!
//! Validation collects every error instead of stopping at the first, so a user
//! sees all the problems in one pass. A strategy is only returned when the
//! error list is empty; warnings are carried on the strategy.

use serde::{Deserialize, Serialize};
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::limits::{DslYamlError, check_yaml_bytes, load_yaml_document};
use super::predicate::{is_valid_condition, normalize_condition};
use super::value::{
    as_hash, js_string, map_get, number_or, number_to_fixed_2, optional_number, truncate_utf16,
    utf16_len,
};

/// Longest accepted source, measured in UTF-16 code units like
/// `String.prototype.length`.
pub const MAX_YAML_SOURCE_LEN: usize = 6_000;

/// Shortest accepted source after trimming.
const MIN_TRIMMED_LEN: usize = 10;

/// Longest accepted strategy name.
const MAX_NAME_LEN: usize = 48;

/// Longest accepted description.
const MAX_DESCRIPTION_LEN: usize = 200;

/// Prefix every YAML syntax diagnostic carries.
pub const SYNTAX_ERROR_PREFIX: &str = "YAML syntax error: ";

/// Error for an empty or blank source.
const EMPTY_SOURCE: &str = "YAML strategy definition is empty.";

/// Error for a source above [`MAX_YAML_SOURCE_LEN`].
const OVERSIZE_SOURCE: &str = "YAML strategy exceeds maximum allowed size (6KB).";

/// Error for a document whose root is not a mapping.
const TOP_LEVEL_NOT_MAPPING: &str = "Top-level YAML must be a mapping object.";

/// Error for a missing or fully sanitized-away name.
const MISSING_NAME: &str = "Missing required \"name\" field.";

/// Error for an empty entry condition list.
const MISSING_ENTRY: &str = "At least one entry condition is required under entry.conditions.";

/// Error for an empty exit condition list.
const MISSING_EXIT: &str = "At least one exit condition is required under exit.conditions.";

/// Warning added when the spec asks for leverage above 1x.
const LEVERAGE_WARNING: &str =
    "Requested leverage > 1x was clamped to 1x by conservative risk policy.";

/// Default description when the document omits one.
const DEFAULT_DESCRIPTION: &str = "Custom YAML declarative research strategy";

/// Default `risk.risk_per_trade_percent`.
const DEFAULT_RISK_PER_TRADE_PCT: f64 = 1.0;

/// Default `risk.stop_loss_atr_multiplier`.
const DEFAULT_STOP_LOSS_ATR_MULT: f64 = 2.0;

/// Lower clamp for `risk.risk_per_trade_percent`.
const MIN_RISK_PER_TRADE_PCT: f64 = 0.1;

/// Upper clamp for `risk.risk_per_trade_percent`.
const MAX_RISK_PER_TRADE_PCT: f64 = 3.0;

/// Lower clamp for `risk.stop_loss_atr_multiplier`.
const MIN_STOP_LOSS_ATR_MULT: f64 = 0.5;

/// Upper clamp for `risk.stop_loss_atr_multiplier`.
const MAX_STOP_LOSS_ATR_MULT: f64 = 5.0;

/// Lower clamp for `risk.take_profit_rr`.
const MIN_TAKE_PROFIT_RR: f64 = 0.8;

/// Upper clamp for `risk.take_profit_rr`.
const MAX_TAKE_PROFIT_RR: f64 = 8.0;

/// Lower clamp for `risk.trailing_stop_atr_multiplier`.
const MIN_TRAILING_STOP_ATR_MULT: f64 = 0.8;

/// Upper clamp for `risk.trailing_stop_atr_multiplier`.
const MAX_TRAILING_STOP_ATR_MULT: f64 = 5.0;

/// Upper clamp for `risk.cooldown_bars`.
const MAX_COOLDOWN_BARS: f64 = 12.0;

/// A strategy that passed validation.
///
/// Field names serialize to the reference's `ParsedYamlStrategy` shape
/// (`camelCase`, `takeProfitRR`/`trailingStopAtrMult` nullable), so a parsed
/// strategy round-trips through the golden fixtures unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedYamlStrategy {
    /// Sanitized name: ASCII letters, digits, `_`, `-`, and whitespace, at most
    /// 48 characters.
    pub name: String,
    /// Human description, trimmed and at most 200 characters.
    pub description: String,
    /// Normalized entry conditions; all must hold for a `BUY`.
    pub entry_conditions: Vec<String>,
    /// Normalized exit conditions; any one triggers a `SELL`.
    pub exit_conditions: Vec<String>,
    /// Percent of equity risked per trade, clamped to `0.1..=3.0`.
    pub risk_per_trade_pct: f64,
    /// Stop distance in ATR multiples, clamped to `0.5..=5.0`.
    pub stop_loss_atr_mult: f64,
    /// Take-profit distance in stop multiples, clamped to `0.8..=8.0` and
    /// rounded to two decimals, or `None` when absent or non-positive.
    #[serde(rename = "takeProfitRR")]
    pub take_profit_rr: Option<f64>,
    /// Trailing-stop distance in ATR multiples, clamped to `0.8..=5.0` and
    /// rounded to two decimals, or `None` when absent or non-positive.
    pub trailing_stop_atr_mult: Option<f64>,
    /// Bars to wait after a stop-out, clamped to `0..=12`.
    pub cooldown_bars: u32,
    /// Non-fatal notes raised while parsing, for example the leverage clamp.
    pub warnings: Vec<String>,
}

/// Outcome of [`parse_and_validate_yaml_strategy`].
///
/// Mirrors the reference's `{ valid, strategy?, errors }` object. Serializing
/// an invalid outcome omits `strategy` rather than emitting `null`, so the
/// JSON matches the reference byte for byte in shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct YamlStrategyParse {
    /// Whether the document passed every check.
    pub valid: bool,
    /// The parsed strategy; present only when `valid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<ParsedYamlStrategy>,
    /// Every validation error, in the reference's order.
    pub errors: Vec<String>,
}

impl YamlStrategyParse {
    /// Builds a failed outcome with no strategy attached.
    fn invalid(errors: Vec<String>) -> Self {
        Self {
            valid: false,
            strategy: None,
            errors,
        }
    }

    /// Builds a successful outcome.
    fn valid(strategy: ParsedYamlStrategy) -> Self {
        Self {
            valid: true,
            strategy: Some(strategy),
            errors: Vec::new(),
        }
    }
}

/// Parses and validates one DSL v1 YAML document.
///
/// This is a pure function: no filesystem, no clock, no network, no code
/// execution. Conditions are only ever compared against the allowlist, so a
/// hostile document cannot run anything.
///
/// # Examples
///
/// ```
/// use ap_strategy::dsl::parse_and_validate_yaml_strategy;
///
/// let outcome = parse_and_validate_yaml_strategy(
///     "name: demo\nentry:\n  conditions:\n    - supertrend_up\nexit:\n  conditions:\n    - supertrend_down\n",
/// );
/// assert!(outcome.valid);
/// assert_eq!(outcome.strategy.expect("strategy").risk_per_trade_pct, 1.0);
/// ```
#[must_use]
pub fn parse_and_validate_yaml_strategy(source: &str) -> YamlStrategyParse {
    if source.is_empty() || utf16_len(source.trim()) < MIN_TRIMMED_LEN {
        return YamlStrategyParse::invalid(vec![EMPTY_SOURCE.to_owned()]);
    }
    // Hard byte cap first: a multi-megabyte source is refused before its
    // characters are counted or the YAML scanner sees it.
    if let Err(error) = check_yaml_bytes(source) {
        return YamlStrategyParse::invalid(vec![format!("YAML strategy {error}")]);
    }
    if utf16_len(source) > MAX_YAML_SOURCE_LEN {
        return YamlStrategyParse::invalid(vec![OVERSIZE_SOURCE.to_owned()]);
    }

    let document = match load_document(source) {
        Ok(document) => document,
        Err(message) => return YamlStrategyParse::invalid(vec![message]),
    };
    let Yaml::Hash(mapping) = &document else {
        return YamlStrategyParse::invalid(vec![TOP_LEVEL_NOT_MAPPING.to_owned()]);
    };

    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    let name = match map_get(mapping, "name") {
        Some(node) => sanitize_name(&js_string(node)),
        None => String::new(),
    };
    if name.is_empty() {
        errors.push(MISSING_NAME.to_owned());
    }

    let description = match map_get(mapping, "description") {
        Some(node) => truncate_utf16(js_string(node).trim(), MAX_DESCRIPTION_LEN),
        None => DEFAULT_DESCRIPTION.to_owned(),
    };

    let entry_conditions = conditions_of(mapping, "entry");
    let exit_conditions = conditions_of(mapping, "exit");
    if entry_conditions.is_empty() {
        errors.push(MISSING_ENTRY.to_owned());
    }
    if exit_conditions.is_empty() {
        errors.push(MISSING_EXIT.to_owned());
    }
    for condition in entry_conditions.iter().chain(exit_conditions.iter()) {
        if !is_valid_condition(condition) {
            errors.push(format!(
                "Unsupported condition \"{condition}\". Allowed examples: ema_20 > ema_50, supertrend_up, rsi_14 < 35, close > vwap."
            ));
        }
    }

    let risk = map_get(mapping, "risk").and_then(as_hash);
    let raw_risk = number_or(risk, "risk_per_trade_percent", DEFAULT_RISK_PER_TRADE_PCT);
    let raw_stop = number_or(risk, "stop_loss_atr_multiplier", DEFAULT_STOP_LOSS_ATR_MULT);
    let raw_take_profit = optional_number(risk, "take_profit_rr");
    let raw_trailing = optional_number(risk, "trailing_stop_atr_multiplier");
    let raw_cooldown = number_or(risk, "cooldown_bars", 0.0);
    let raw_leverage = number_or(risk, "leverage", 1.0);

    if raw_leverage > 1.0 {
        warnings.push(LEVERAGE_WARNING.to_owned());
    }

    let risk_per_trade_pct = if raw_risk.is_finite() {
        raw_risk.clamp(MIN_RISK_PER_TRADE_PCT, MAX_RISK_PER_TRADE_PCT)
    } else {
        DEFAULT_RISK_PER_TRADE_PCT
    };
    let stop_loss_atr_mult = if raw_stop.is_finite() {
        raw_stop.clamp(MIN_STOP_LOSS_ATR_MULT, MAX_STOP_LOSS_ATR_MULT)
    } else {
        DEFAULT_STOP_LOSS_ATR_MULT
    };
    let take_profit_rr = raw_take_profit
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| number_to_fixed_2(value.clamp(MIN_TAKE_PROFIT_RR, MAX_TAKE_PROFIT_RR)));
    let trailing_stop_atr_mult = raw_trailing
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| {
            number_to_fixed_2(value.clamp(MIN_TRAILING_STOP_ATR_MULT, MAX_TRAILING_STOP_ATR_MULT))
        });
    let cooldown_bars = clamp_cooldown(raw_cooldown);

    if !errors.is_empty() {
        return YamlStrategyParse::invalid(errors);
    }

    YamlStrategyParse::valid(ParsedYamlStrategy {
        name,
        description,
        entry_conditions,
        exit_conditions,
        risk_per_trade_pct,
        stop_loss_atr_mult,
        take_profit_rr,
        trailing_stop_atr_mult,
        cooldown_bars,
        warnings,
    })
}

/// Loads exactly one YAML document under the crate-wide hard resource caps.
///
/// The reference strings are preserved: an empty source still yields
/// `Yaml::Null` (and therefore the top-level-mapping error), a multi-document
/// source still reports the frozen multiple-document message, and a scanner
/// failure keeps the [`SYNTAX_ERROR_PREFIX`]. A resource-limit refusal is a
/// strategy error rather than a syntax error, and carries the measured value
/// and cap so the caller can tell what was too large.
fn load_document(source: &str) -> Result<Yaml, String> {
    match load_yaml_document(source) {
        Ok(document) => Ok(document),
        Err(DslYamlError::Empty) => Ok(Yaml::Null),
        Err(DslYamlError::MultipleDocuments) => Err(format!(
            "{SYNTAX_ERROR_PREFIX}Source contains multiple documents; please use YAML.parseAllDocuments()."
        )),
        Err(DslYamlError::Syntax(message)) => Err(format!("{SYNTAX_ERROR_PREFIX}{message}")),
        Err(DslYamlError::ResourceLimitExceeded(exceeded)) => {
            Err(format!("YAML strategy {exceeded}"))
        }
    }
}

/// Reads and normalizes `conditions` from an `entry` or `exit` block.
///
/// A missing block, a non-mapping block, a missing `conditions` key, and a
/// non-array `conditions` value all yield an empty list, exactly like the
/// reference's `Array.isArray(...) ? ... : []` guard.
fn conditions_of(mapping: &Hash, key: &str) -> Vec<String> {
    let Some(block) = map_get(mapping, key).and_then(as_hash) else {
        return Vec::new();
    };
    let Some(Yaml::Array(items)) = map_get(block, "conditions") else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| normalize_condition(&js_string(item)))
        .filter(|condition| !condition.is_empty())
        .collect()
}

/// Trims, strips every character outside `[A-Za-z0-9_-]` and whitespace, and
/// truncates to [`MAX_NAME_LEN`].
fn sanitize_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut filtered = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric()
            || ch == '_'
            || ch == '-'
            || super::value::is_js_whitespace(ch)
        {
            filtered.push(ch);
        }
    }
    truncate_utf16(&filtered, MAX_NAME_LEN)
}

/// Reproduces `Number(Math.max(0, Math.min(12, Math.round(value))))`.
fn clamp_cooldown(value: f64) -> u32 {
    if !value.is_finite() {
        return 0;
    }
    let clamped = value.round().clamp(0.0, MAX_COOLDOWN_BARS);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    // `clamped` is an exact integer in `0..=12`.
    let bars = clamped as u32;
    bars
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::float_cmp, clippy::unwrap_used)]

    use super::*;

    fn valid_strategy(source: &str) -> ParsedYamlStrategy {
        let outcome = parse_and_validate_yaml_strategy(source);
        assert!(outcome.valid, "errors: {:?}", outcome.errors);
        outcome.strategy.expect("valid outcome carries a strategy")
    }

    #[test]
    fn empty_and_short_sources_are_rejected_first() {
        for source in ["", "   ", "a: 1\n", "name: x\n"] {
            let outcome = parse_and_validate_yaml_strategy(source);
            assert_eq!(outcome.errors, vec![EMPTY_SOURCE.to_owned()], "{source:?}");
            assert!(outcome.strategy.is_none());
        }
    }

    #[test]
    fn oversize_source_is_rejected_before_parsing() {
        let source = format!("name: aaaa\n#{}", "x".repeat(MAX_YAML_SOURCE_LEN));
        let outcome = parse_and_validate_yaml_strategy(&source);
        assert_eq!(outcome.errors, vec![OVERSIZE_SOURCE.to_owned()]);
    }

    #[test]
    fn non_mapping_roots_are_rejected() {
        for source in [
            "- a: 1\n- b: 2\n",
            "just a scalar value here\n",
            "# comment only here\n",
        ] {
            let outcome = parse_and_validate_yaml_strategy(source);
            assert_eq!(
                outcome.errors,
                vec![TOP_LEVEL_NOT_MAPPING.to_owned()],
                "{source:?}"
            );
        }
    }

    #[test]
    fn syntax_errors_use_the_reference_prefix() {
        let outcome = parse_and_validate_yaml_strategy("name: [unclosed\n");
        assert!(!outcome.valid);
        assert_eq!(outcome.errors.len(), 1);
        assert!(
            outcome.errors[0].starts_with(SYNTAX_ERROR_PREFIX),
            "{:?}",
            outcome.errors
        );
        assert!(outcome.errors[0].len() > SYNTAX_ERROR_PREFIX.len());
    }

    #[test]
    fn multiple_documents_are_rejected() {
        let outcome = parse_and_validate_yaml_strategy("name: a\n---\nname: b\n");
        assert!(!outcome.valid);
        assert!(outcome.errors[0].contains("multiple documents"));
    }

    #[test]
    fn name_is_sanitized_and_truncated() {
        let strategy = valid_strategy(
            "name: \"  My Strat/egy! (v2)  \"\nentry:\n  conditions:\n    - supertrend_up\nexit:\n  conditions:\n    - supertrend_down\n",
        );
        assert_eq!(strategy.name, "My Strategy v2");

        let long = "a".repeat(60);
        let strategy = valid_strategy(&format!(
            "name: {long}\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\n"
        ));
        assert_eq!(strategy.name.len(), MAX_NAME_LEN);
    }

    #[test]
    fn description_defaults_and_truncates() {
        let strategy = valid_strategy(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\n",
        );
        assert_eq!(strategy.description, DEFAULT_DESCRIPTION);

        let long = "d".repeat(240);
        let strategy = valid_strategy(&format!(
            "name: demo\ndescription: {long}\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\n"
        ));
        assert_eq!(strategy.description.chars().count(), MAX_DESCRIPTION_LEN);
    }

    #[test]
    fn risk_defaults_apply_when_the_block_is_absent() {
        let strategy = valid_strategy(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\n",
        );
        assert_eq!(strategy.risk_per_trade_pct, 1.0);
        assert_eq!(strategy.stop_loss_atr_mult, 2.0);
        assert_eq!(strategy.take_profit_rr, None);
        assert_eq!(strategy.trailing_stop_atr_mult, None);
        assert_eq!(strategy.cooldown_bars, 0);
        assert!(strategy.warnings.is_empty());
    }

    #[test]
    fn risk_values_are_clamped_and_rounded() {
        let strategy = valid_strategy(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  risk_per_trade_percent: 9\n  stop_loss_atr_multiplier: 0\n  take_profit_rr: 0.5\n  trailing_stop_atr_multiplier: 9\n  cooldown_bars: 5.6\n",
        );
        assert_eq!(strategy.risk_per_trade_pct, 3.0);
        assert_eq!(strategy.stop_loss_atr_mult, 0.5);
        assert_eq!(strategy.take_profit_rr, Some(0.8));
        assert_eq!(strategy.trailing_stop_atr_mult, Some(5.0));
        assert_eq!(strategy.cooldown_bars, 6);
    }

    #[test]
    fn non_finite_risk_values_fall_back_to_defaults() {
        let strategy = valid_strategy(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  risk_per_trade_percent: abc\n  stop_loss_atr_multiplier: abc\n  take_profit_rr: abc\n  trailing_stop_atr_multiplier: abc\n  cooldown_bars: abc\n",
        );
        assert_eq!(strategy.risk_per_trade_pct, 1.0);
        assert_eq!(strategy.stop_loss_atr_mult, 2.0);
        assert_eq!(strategy.take_profit_rr, None);
        assert_eq!(strategy.trailing_stop_atr_mult, None);
        assert_eq!(strategy.cooldown_bars, 0);
    }

    #[test]
    fn non_positive_take_profit_is_dropped() {
        for value in ["0", "-1", "-0.5"] {
            let strategy = valid_strategy(&format!(
                "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  take_profit_rr: {value}\n"
            ));
            assert_eq!(strategy.take_profit_rr, None, "{value}");
        }
    }

    #[test]
    fn leverage_above_one_warns_and_clamps_to_one() {
        let strategy = valid_strategy(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  leverage: 3\n",
        );
        assert_eq!(strategy.warnings, vec![LEVERAGE_WARNING.to_owned()]);

        let strategy = valid_strategy(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  leverage: 1\n",
        );
        assert!(strategy.warnings.is_empty());
    }

    #[test]
    fn errors_are_collected_in_the_reference_order() {
        let outcome = parse_and_validate_yaml_strategy(
            "description: no name, no conditions\nrisk:\n  leverage: 1\n",
        );
        assert_eq!(
            outcome.errors,
            vec![
                MISSING_NAME.to_owned(),
                MISSING_ENTRY.to_owned(),
                MISSING_EXIT.to_owned(),
            ]
        );
    }

    #[test]
    fn unsupported_conditions_name_the_offender() {
        let outcome = parse_and_validate_yaml_strategy(
            "name: demo\nentry:\n  conditions: [rm -rf everything]\nexit:\n  conditions: [supertrend_down]\n",
        );
        assert_eq!(
            outcome.errors,
            vec![
                "Unsupported condition \"rm -rf everything\". Allowed examples: ema_20 > ema_50, supertrend_up, rsi_14 < 35, close > vwap.".to_owned()
            ]
        );
    }
}
