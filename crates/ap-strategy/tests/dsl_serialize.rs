//! `serializeYamlStrategy` tests: exact text and round-trip stability.
//!
//! The serializer is the TUI's strategy editor, so its output is part of the
//! user-visible contract. These tests pin the exact text for a known spec,
//! cover every optional line, and require that a serialized strategy parses
//! back to an identical value and serializes again byte for byte.

#![allow(clippy::expect_used, clippy::float_cmp, clippy::panic)]

use std::path::Path;

use ap_strategy::dsl::{
    ParsedYamlStrategy, parse_and_validate_yaml_strategy, serialize_yaml_strategy,
};
use ap_testkit::GoldenFixtures;

/// Every fixture case that parses successfully.
const VALID_CASES: [&str; 13] = [
    "case_01_supertrend_rsi",
    "case_02_ema_trend",
    "case_03_ema_pullback",
    "case_04_macd_flow",
    "case_05_bb_reversion",
    "case_06_keltner_breakout",
    "case_07_ichimoku_trend",
    "case_08_stoch_reversion",
    "case_09_cci_momentum",
    "case_10_mfi_flow",
    "case_11_roc_trend",
    "case_12_upper_breakout",
    "case_13_leverage_clamp",
];

/// A fully specified strategy with no optional risk fields set.
fn base_strategy() -> ParsedYamlStrategy {
    ParsedYamlStrategy {
        name: "demo".to_owned(),
        description: "demo strategy".to_owned(),
        entry_conditions: vec!["supertrend_up".to_owned(), "rsi_14 > 50".to_owned()],
        exit_conditions: vec!["supertrend_down".to_owned()],
        risk_per_trade_pct: 1.0,
        stop_loss_atr_mult: 2.0,
        take_profit_rr: None,
        trailing_stop_atr_mult: None,
        cooldown_bars: 0,
        warnings: Vec::new(),
    }
}

/// Reads and parses one frozen YAML input.
fn parse_case(case: &str) -> ParsedYamlStrategy {
    let fixtures = GoldenFixtures::new();
    let relative = format!("dsl/inputs/{case}.yaml");
    let bytes = fixtures
        .read_bytes(Path::new(&relative))
        .unwrap_or_else(|error| panic!("{relative}: {error}"));
    let source = String::from_utf8(bytes).expect("YAML input is UTF-8");
    parse_and_validate_yaml_strategy(&source)
        .strategy
        .unwrap_or_else(|| panic!("{case}: fixture no longer parses"))
}

#[test]
fn minimal_strategy_serializes_exactly() {
    let expected = "name: demo\n\
                    description: \"demo strategy\"\n\
                    entry:\n\
                    \x20 conditions:\n\
                    \x20   - supertrend_up\n\
                    \x20   - rsi_14 > 50\n\
                    exit:\n\
                    \x20 conditions:\n\
                    \x20   - supertrend_down\n\
                    risk:\n\
                    \x20 risk_per_trade_percent: 1\n\
                    \x20 stop_loss_atr_multiplier: 2\n\
                    \x20 leverage: 1\n";
    assert_eq!(serialize_yaml_strategy(&base_strategy()), expected);
}

#[test]
fn fixture_case_01_serializes_exactly() {
    let strategy = parse_case("case_01_supertrend_rsi");
    let expected = "name: supertrend_rsi_momentum\n\
                    description: \"Declarative causal trend + momentum pullback research strategy\"\n\
                    entry:\n\
                    \x20 conditions:\n\
                    \x20   - supertrend_up\n\
                    \x20   - rsi_14 > 50\n\
                    \x20   - cmf_20 > 0\n\
                    exit:\n\
                    \x20 conditions:\n\
                    \x20   - supertrend_down\n\
                    risk:\n\
                    \x20 risk_per_trade_percent: 1\n\
                    \x20 stop_loss_atr_multiplier: 2\n\
                    \x20 leverage: 1\n";
    assert_eq!(serialize_yaml_strategy(&strategy), expected);
}

#[test]
fn optional_lines_follow_the_reference_order() {
    let mut strategy = base_strategy();
    strategy.take_profit_rr = Some(2.0);
    strategy.trailing_stop_atr_mult = Some(1.8);
    strategy.cooldown_bars = 4;
    let text = serialize_yaml_strategy(&strategy);
    let risk_lines: Vec<&str> = text
        .lines()
        .skip_while(|line| *line != "risk:")
        .skip(1)
        .collect();
    assert_eq!(
        risk_lines,
        vec![
            "  risk_per_trade_percent: 1",
            "  stop_loss_atr_multiplier: 2",
            "  take_profit_rr: 2",
            "  trailing_stop_atr_multiplier: 1.8",
            "  cooldown_bars: 4",
            "  leverage: 1",
        ]
    );
}

#[test]
fn zero_and_negative_optional_values_are_omitted() {
    let mut strategy = base_strategy();
    strategy.take_profit_rr = Some(0.0);
    strategy.trailing_stop_atr_mult = Some(-1.0);
    strategy.cooldown_bars = 0;
    let text = serialize_yaml_strategy(&strategy);
    assert!(!text.contains("take_profit_rr"), "{text}");
    assert!(!text.contains("trailing_stop_atr_multiplier"), "{text}");
    assert!(!text.contains("cooldown_bars"), "{text}");
}

#[test]
fn risk_numbers_are_printed_without_trailing_zeros() {
    let mut strategy = base_strategy();
    strategy.risk_per_trade_pct = 0.75;
    strategy.stop_loss_atr_mult = 3.0;
    let text = serialize_yaml_strategy(&strategy);
    assert!(text.contains("  risk_per_trade_percent: 0.75\n"), "{text}");
    assert!(text.contains("  stop_loss_atr_multiplier: 3\n"), "{text}");
}

#[test]
fn name_is_sanitized_to_ascii_word_characters() {
    let mut strategy = base_strategy();
    strategy.name = "My Strat/egy!".to_owned();
    assert!(serialize_yaml_strategy(&strategy).starts_with("name: My_Strat_egy_\n"));

    strategy.name = "///".to_owned();
    assert!(serialize_yaml_strategy(&strategy).starts_with("name: ___\n"));

    strategy.name = String::new();
    assert!(serialize_yaml_strategy(&strategy).starts_with("name: custom_quant_strategy\n"));

    strategy.name = "n".repeat(60);
    let text = serialize_yaml_strategy(&strategy);
    assert!(
        text.starts_with(&format!("name: {}\n", "n".repeat(48))),
        "{text}"
    );
}

#[test]
fn description_is_flattened_quoted_and_truncated() {
    let mut strategy = base_strategy();

    strategy.description = "line one\r\nline two\n\nline three".to_owned();
    assert!(
        serialize_yaml_strategy(&strategy)
            .contains("description: \"line one line two line three\"\n")
    );

    strategy.description = "quote \" backslash \\ mid\ttab".to_owned();
    let text = serialize_yaml_strategy(&strategy);
    let line = text.lines().nth(1).expect("description line");
    assert_eq!(line, r#"description: "quote \" backslash \\ mid\ttab""#);

    strategy.description = "  padded  ".to_owned();
    assert!(serialize_yaml_strategy(&strategy).contains("description: \"padded\"\n"));

    strategy.description = "d".repeat(300);
    let text = serialize_yaml_strategy(&strategy);
    let line = text.lines().nth(1).expect("description line");
    // Two quotes plus 180 characters.
    assert_eq!(line.len(), "description: ".len() + 2 + 180);
}

#[test]
fn every_valid_fixture_round_trips() {
    for case in VALID_CASES {
        let first = parse_case(case);
        let text = serialize_yaml_strategy(&first);
        let reparsed = parse_and_validate_yaml_strategy(&text);
        assert!(reparsed.valid, "{case}: reserialized spec must parse");
        let second = reparsed.strategy.expect("valid");

        // Warnings are a parse-time note about the input (for example a
        // leverage request above 1x). The serializer always writes
        // `leverage: 1`, so the reparse is warning-free by construction.
        let mut expected = first.clone();
        expected.warnings.clear();
        let mut actual = second.clone();
        actual.warnings.clear();
        assert_eq!(actual, expected, "{case}: round trip changed the strategy");
        assert!(
            second.warnings.is_empty(),
            "{case}: serialized leverage is 1, so no warning may survive"
        );

        assert_eq!(
            serialize_yaml_strategy(&second),
            text,
            "{case}: serialization is not idempotent"
        );
        assert!(text.ends_with("  leverage: 1\n"), "{case}: {text}");
        assert!(!text.contains('\r'), "{case}: CRLF leaked into the output");
    }
}

#[test]
fn serialized_output_keeps_the_risk_envelope() {
    for case in VALID_CASES {
        let strategy = parse_case(case);
        let text = serialize_yaml_strategy(&strategy);
        let reparsed = parse_and_validate_yaml_strategy(&text)
            .strategy
            .expect("valid");
        assert!(
            (0.1..=3.0).contains(&reparsed.risk_per_trade_pct),
            "{case}: risk outside the envelope"
        );
        assert!(
            (0.5..=5.0).contains(&reparsed.stop_loss_atr_mult),
            "{case}: stop outside the envelope"
        );
        assert!(reparsed.warnings.is_empty() || reparsed.warnings.len() == 1);
        assert_eq!(reparsed.cooldown_bars, strategy.cooldown_bars);
    }
}
