//! Validation, clamping, and coercion tests for the DSL v1 parser.
//!
//! The golden fixtures cover one example per rule; this file covers the edges
//! the fixtures do not: every clamp bound, every coercion branch, and the
//! exact order the reference collects errors in.

#![allow(clippy::expect_used, clippy::float_cmp, clippy::panic)]

use ap_strategy::dsl::{
    MAX_YAML_SOURCE_LEN, ParsedYamlStrategy, SUPPORTED_YAML_PREDICATES,
    parse_and_validate_yaml_strategy,
};
use ap_strategy::{YamlStrategyParse, parse_and_validate_yaml_strategy as parse};

/// Wraps entry/exit conditions and an optional risk block in a minimal spec.
fn spec(name: &str, entry: &str, exit: &str, risk: &str) -> String {
    format!("name: {name}\nentry:\n  conditions:\n{entry}\nexit:\n  conditions:\n{exit}\n{risk}")
}

/// A spec with one condition per side and no risk block.
fn minimal(name: &str) -> String {
    spec(name, "    - supertrend_up", "    - supertrend_down", "")
}

/// Parses and unwraps, panicking with the errors on failure.
fn parse_ok(source: &str) -> ParsedYamlStrategy {
    let outcome = parse_and_validate_yaml_strategy(source);
    assert!(
        outcome.valid,
        "expected valid, errors: {:?}",
        outcome.errors
    );
    outcome.strategy.expect("valid outcome carries a strategy")
}

/// Parses and returns the errors, asserting the outcome is invalid.
fn errors(source: &str) -> Vec<String> {
    let outcome = parse_and_validate_yaml_strategy(source);
    assert!(!outcome.valid, "expected invalid, got {outcome:?}");
    assert!(
        outcome.strategy.is_none(),
        "invalid outcome has no strategy"
    );
    outcome.errors
}

#[test]
fn empty_whitespace_and_short_sources_are_empty_errors() {
    for source in ["", " ", "\n\t ", "a: 1\n", "name: a\n"] {
        assert_eq!(errors(source), vec!["YAML strategy definition is empty."]);
    }
}

#[test]
fn source_length_boundary_is_exact() {
    let base = minimal("demo");
    let at_limit = format!(
        "{base}#{}",
        "x".repeat(MAX_YAML_SOURCE_LEN - base.len() - 1)
    );
    assert_eq!(at_limit.len(), MAX_YAML_SOURCE_LEN);
    assert!(parse(&at_limit).valid);

    let over_limit = format!("{at_limit}x");
    assert_eq!(
        errors(&over_limit),
        vec!["YAML strategy exceeds maximum allowed size (6KB)."]
    );
}

#[test]
fn oversize_is_reported_before_a_syntax_error() {
    let source = format!("name: [unclosed\n#{}", "x".repeat(MAX_YAML_SOURCE_LEN));
    assert_eq!(
        errors(&source),
        vec!["YAML strategy exceeds maximum allowed size (6KB)."]
    );
}

#[test]
fn non_mapping_roots_are_rejected() {
    for source in [
        "- name: a\n- name: b\n",
        "just a plain scalar here\n",
        "42 is not a mapping\n",
        "true is not a mapping\n",
        "# only a comment here\n",
    ] {
        assert_eq!(
            errors(source),
            vec!["Top-level YAML must be a mapping object."],
            "{source:?}"
        );
    }
}

#[test]
fn syntax_errors_are_reported_with_the_reference_prefix() {
    for source in [
        "name: [unclosed\n",
        "name: {unclosed: 1\n",
        "name: \"unclosed\n",
    ] {
        let errors = errors(source);
        assert_eq!(errors.len(), 1, "{source:?}");
        assert!(errors[0].starts_with("YAML syntax error: "), "{errors:?}");
    }
}

#[test]
fn multiple_documents_are_rejected() {
    let source = "name: a\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\n---\nname: b\n";
    let errors = errors(source);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].starts_with("YAML syntax error: "), "{errors:?}");
    assert!(errors[0].contains("multiple documents"), "{errors:?}");
}

#[test]
fn missing_name_is_reported() {
    assert_eq!(
        errors(&spec(
            "''",
            "    - supertrend_up",
            "    - supertrend_down",
            ""
        )),
        vec!["Missing required \"name\" field."]
    );
    // A name made only of rejected characters sanitizes to nothing.
    assert_eq!(
        errors(&spec(
            "'///'",
            "    - supertrend_up",
            "    - supertrend_down",
            ""
        )),
        vec!["Missing required \"name\" field."]
    );
    // `name:` with no value is null, which the reference reads as "".
    assert_eq!(
        errors(&spec(
            "",
            "    - supertrend_up",
            "    - supertrend_down",
            ""
        )),
        vec!["Missing required \"name\" field."]
    );
}

#[test]
fn missing_conditions_are_reported_in_order() {
    assert_eq!(
        errors("name: demo\nentry:\n  conditions: []\nexit:\n  conditions: []\n"),
        vec![
            "At least one entry condition is required under entry.conditions.",
            "At least one exit condition is required under exit.conditions.",
        ]
    );
    assert_eq!(
        errors("name: demo\nexit:\n  conditions:\n    - supertrend_down\n"),
        vec!["At least one entry condition is required under entry.conditions."]
    );
    assert_eq!(
        errors("name: demo\nentry:\n  conditions:\n    - supertrend_up\n"),
        vec!["At least one exit condition is required under exit.conditions."]
    );
    // Non-mapping blocks and non-array `conditions` behave like empty lists.
    for source in [
        "name: demo\nentry: nope\nexit: nope\n",
        "name: demo\nentry:\n  conditions: supertrend_up\nexit:\n  conditions: supertrend_down\n",
        "name: demo\nentry:\n  - supertrend_up\nexit:\n  - supertrend_down\n",
    ] {
        assert_eq!(errors(source).len(), 2, "{source:?}");
    }
}

#[test]
fn null_and_blank_conditions_are_filtered_out() {
    assert_eq!(
        errors(
            "name: demo\nentry:\n  conditions:\n    - ''\n    - null\n    - '   '\nexit:\n  conditions:\n    - supertrend_down\n"
        ),
        vec!["At least one entry condition is required under entry.conditions."]
    );
}

#[test]
fn errors_accumulate_name_then_entry_then_exit_then_conditions() {
    let source = "description: nothing useful\nentry:\n  conditions:\n    - rm -rf everything\n    - close > banana\nexit:\n  conditions: []\n";
    assert_eq!(
        errors(source),
        vec![
            "Missing required \"name\" field.",
            "At least one exit condition is required under exit.conditions.",
            "Unsupported condition \"rm -rf everything\". Allowed examples: ema_20 > ema_50, supertrend_up, rsi_14 < 35, close > vwap.",
            "Unsupported condition \"close > banana\". Allowed examples: ema_20 > ema_50, supertrend_up, rsi_14 < 35, close > vwap.",
        ]
    );
}

#[test]
fn every_allowlisted_predicate_is_accepted() {
    for predicate in SUPPORTED_YAML_PREDICATES {
        let source = spec(
            "demo",
            &format!("    - {predicate}"),
            &format!("    - {predicate}"),
            "",
        );
        assert!(parse(&source).valid, "{predicate}");
    }
}

#[test]
fn every_numeric_metric_and_operator_is_accepted() {
    for metric in [
        "rsi_14",
        "adx_14",
        "stoch_k",
        "cci_20",
        "mfi_14",
        "roc_12",
        "macd_hist",
        "cmf_20",
    ] {
        for operator in [">", "<", ">=", "<="] {
            let condition = format!("{metric} {operator} 12.5");
            let source = spec(
                "demo",
                &format!("    - {condition}"),
                "    - supertrend_down",
                "",
            );
            assert!(parse(&source).valid, "{condition}");
        }
    }
}

#[test]
fn non_numeric_predicates_are_rejected() {
    for condition in [
        "ema_20 > 5",
        "close > 100",
        "rsi_14 = 50",
        "rsi_14 > abc",
        "rsi_15 > 50",
        "rsi_14 > 50 and close > vwap",
        "true",
    ] {
        let source = spec(
            "demo",
            &format!("    - {condition}"),
            "    - supertrend_down",
            "",
        );
        let errors = errors(&source);
        assert_eq!(errors.len(), 1, "{condition}");
        assert!(
            errors[0].starts_with(&format!("Unsupported condition \"{condition}\".")),
            "{condition}: {errors:?}"
        );
    }
}

#[test]
fn conditions_are_normalized() {
    let source = "name: demo\nentry:\n  conditions:\n    - \"  RSI_14\\t>\\t50  \"\n    - Close   >   VWAP\nexit:\n  conditions:\n    - Supertrend_Down\n";
    let strategy = parse_ok(source);
    assert_eq!(
        strategy.entry_conditions,
        vec!["rsi_14 > 50", "close > vwap"]
    );
    assert_eq!(strategy.exit_conditions, vec!["supertrend_down"]);
}

#[test]
fn name_is_sanitized_to_ascii_word_characters() {
    let strategy = parse_ok(&minimal("'  My Strat/egy! (v2)  '"));
    assert_eq!(strategy.name, "My Strategy v2");

    let strategy = parse_ok(&minimal("abc_def-123"));
    assert_eq!(strategy.name, "abc_def-123");

    let strategy = parse_ok(&minimal(&"x".repeat(60)));
    assert_eq!(strategy.name.len(), 48);
}

#[test]
fn name_accepts_non_string_scalars_through_js_string() {
    assert_eq!(parse_ok(&minimal("1234")).name, "1234");
    assert_eq!(parse_ok(&minimal("1.0")).name, "1");
    assert_eq!(parse_ok(&minimal("true")).name, "true");
}

#[test]
fn description_defaults_trims_and_truncates() {
    let strategy = parse_ok(&minimal("demo"));
    assert_eq!(
        strategy.description,
        "Custom YAML declarative research strategy"
    );

    let strategy = parse_ok(
        "name: demo\ndescription: '  spaced out  '\nentry:\n  conditions:\n    - supertrend_up\nexit:\n  conditions:\n    - supertrend_down\n",
    );
    assert_eq!(strategy.description, "spaced out");

    let strategy = parse_ok(&format!(
        "name: demo\ndescription: {}\nentry:\n  conditions:\n    - supertrend_up\nexit:\n  conditions:\n    - supertrend_down\n",
        "d".repeat(240)
    ));
    assert_eq!(strategy.description.len(), 200);
}

#[test]
fn risk_defaults_are_the_reference_defaults() {
    let strategy = parse_ok(&minimal("demo"));
    assert_eq!(strategy.risk_per_trade_pct, 1.0);
    assert_eq!(strategy.stop_loss_atr_mult, 2.0);
    assert_eq!(strategy.take_profit_rr, None);
    assert_eq!(strategy.trailing_stop_atr_mult, None);
    assert_eq!(strategy.cooldown_bars, 0);
    assert!(strategy.warnings.is_empty());
}

#[test]
fn risk_per_trade_clamps_at_both_bounds() {
    for (raw, expected) in [
        ("0.01", 0.1),
        ("-5", 0.1),
        ("0.1", 0.1),
        ("1.25", 1.25),
        ("3", 3.0),
        ("9", 3.0),
    ] {
        let strategy = parse_ok(&format!(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  risk_per_trade_percent: {raw}\n"
        ));
        assert_eq!(strategy.risk_per_trade_pct, expected, "risk {raw}");
    }
}

#[test]
fn stop_loss_multiplier_clamps_at_both_bounds() {
    for (raw, expected) in [
        ("0.01", 0.5),
        ("-1", 0.5),
        ("0.5", 0.5),
        ("3", 3.0),
        ("5", 5.0),
        ("9", 5.0),
    ] {
        let strategy = parse_ok(&format!(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  stop_loss_atr_multiplier: {raw}\n"
        ));
        assert_eq!(strategy.stop_loss_atr_mult, expected, "stop {raw}");
    }
}

#[test]
fn take_profit_clamps_at_both_bounds() {
    for (raw, expected) in [
        ("0.1", 0.8),
        ("0.8", 0.8),
        ("2.5", 2.5),
        ("8", 8.0),
        ("20", 8.0),
    ] {
        let strategy = parse_ok(&format!(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  take_profit_rr: {raw}\n"
        ));
        assert_eq!(strategy.take_profit_rr, Some(expected), "tp {raw}");
    }
}

#[test]
fn trailing_stop_clamps_at_both_bounds() {
    for (raw, expected) in [
        ("0.1", 0.8),
        ("0.8", 0.8),
        ("1.8", 1.8),
        ("5", 5.0),
        ("9", 5.0),
    ] {
        let strategy = parse_ok(&format!(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  trailing_stop_atr_multiplier: {raw}\n"
        ));
        assert_eq!(
            strategy.trailing_stop_atr_mult,
            Some(expected),
            "trailing {raw}"
        );
    }
}

#[test]
fn take_profit_and_trailing_round_to_two_decimals() {
    let strategy = parse_ok(
        "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  take_profit_rr: 2.345\n  trailing_stop_atr_multiplier: 1.005\n",
    );
    assert_eq!(strategy.take_profit_rr, Some(2.35));
    assert_eq!(strategy.trailing_stop_atr_mult, Some(1.0));

    // `toFixed(2)` reads the exact binary value: 2.675 is really 2.674999...,
    // so it rounds down, while 1.125 is an exact tie and rounds away from zero.
    let strategy = parse_ok(
        "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  take_profit_rr: 2.675\n  trailing_stop_atr_multiplier: 1.125\n",
    );
    assert_eq!(strategy.take_profit_rr, Some(2.67));
    assert_eq!(strategy.trailing_stop_atr_mult, Some(1.13));
}

#[test]
fn non_positive_take_profit_and_trailing_are_dropped() {
    for value in ["0", "-1", "-0.25", ".nan"] {
        let strategy = parse_ok(&format!(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  take_profit_rr: {value}\n  trailing_stop_atr_multiplier: {value}\n"
        ));
        assert_eq!(strategy.take_profit_rr, None, "{value}");
        assert_eq!(strategy.trailing_stop_atr_mult, None, "{value}");
    }
}

#[test]
fn cooldown_rounds_and_clamps() {
    let cases = [
        ("-3", 0),
        ("-0.4", 0),
        ("0", 0),
        ("0.4", 0),
        ("0.5", 1),
        ("5.5", 6),
        ("12", 12),
        ("99", 12),
        ("abc", 0),
    ];
    for (raw, expected) in cases {
        let strategy = parse_ok(&format!(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  cooldown_bars: {raw}\n"
        ));
        assert_eq!(strategy.cooldown_bars, expected, "{raw}");
    }
}

#[test]
fn non_finite_risk_values_fall_back_to_defaults() {
    let strategy = parse_ok(
        "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  risk_per_trade_percent: abc\n  stop_loss_atr_multiplier: nope\n  take_profit_rr: ~\n  trailing_stop_atr_multiplier: ~\n  cooldown_bars: later\n  leverage: soon\n",
    );
    assert_eq!(strategy.risk_per_trade_pct, 1.0);
    assert_eq!(strategy.stop_loss_atr_mult, 2.0);
    assert_eq!(strategy.take_profit_rr, None);
    assert_eq!(strategy.trailing_stop_atr_mult, None);
    assert_eq!(strategy.cooldown_bars, 0);
    assert!(strategy.warnings.is_empty(), "NaN leverage is not > 1");
}

#[test]
fn quoted_numbers_are_coerced_like_javascript() {
    let strategy = parse_ok(
        "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  risk_per_trade_percent: '2.5'\n  stop_loss_atr_multiplier: '3'\n  cooldown_bars: '4'\n",
    );
    assert_eq!(strategy.risk_per_trade_pct, 2.5);
    assert_eq!(strategy.stop_loss_atr_mult, 3.0);
    assert_eq!(strategy.cooldown_bars, 4);
}

#[test]
fn leverage_above_one_warns_exactly_once() {
    let warning = "Requested leverage > 1x was clamped to 1x by conservative risk policy.";
    for (raw, expected) in [
        ("3", vec![warning]),
        ("1.0001", vec![warning]),
        ("1", vec![]),
        ("0.5", vec![]),
        ("-2", vec![]),
        ("abc", vec![]),
        ("~", vec![]),
    ] {
        let strategy = parse_ok(&format!(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\nrisk:\n  leverage: {raw}\n"
        ));
        assert_eq!(strategy.warnings, expected, "leverage {raw}");
    }
}

#[test]
fn risk_block_must_be_a_mapping_to_take_effect() {
    for risk in ["risk: nope\n", "risk:\n  - 1\n", "risk: 3\n"] {
        let strategy = parse_ok(&format!(
            "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\n{risk}"
        ));
        assert_eq!(strategy.risk_per_trade_pct, 1.0, "{risk}");
        assert_eq!(strategy.stop_loss_atr_mult, 2.0, "{risk}");
    }
}

#[test]
fn parse_outcome_serializes_to_the_reference_shape() {
    let valid: YamlStrategyParse = parse(
        "name: demo\nentry:\n  conditions: [supertrend_up]\nexit:\n  conditions: [supertrend_down]\n",
    );
    let json = serde_json::to_value(&valid).expect("serializes");
    assert_eq!(json["valid"], true);
    assert_eq!(json["errors"], serde_json::json!([]));
    assert_eq!(json["strategy"]["name"], "demo");
    assert_eq!(json["strategy"]["takeProfitRR"], serde_json::Value::Null);
    assert_eq!(json["strategy"]["stopLossAtrMult"], 2.0);

    let invalid = parse("");
    let json = serde_json::to_value(&invalid).expect("serializes");
    assert_eq!(json["valid"], false);
    assert!(
        json.get("strategy").is_none(),
        "invalid outcomes omit the strategy key"
    );
}
