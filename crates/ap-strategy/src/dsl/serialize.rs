//! `serializeYamlStrategy`: the DSL v1 YAML emitter.
//!
//! The output is the canonical text the TUI's strategy editor shows, so it is
//! written by hand rather than by a generic YAML emitter: the order of keys,
//! the four-space condition lists, the optional risk lines, and the trailing
//! newline are all part of the reference's output.
//!
//! Two normalizations happen on the way out: the name is reduced to ASCII
//! word characters (or `custom_quant_strategy` when nothing survives), and the
//! description is flattened to one line and cut to 180 characters so it can be
//! quoted safely.

use std::fmt::Write as _;

use super::parse::ParsedYamlStrategy;
use super::value::{js_number_to_string, number_to_fixed_2, truncate_utf16};

/// Longest emitted name.
const MAX_NAME_LEN: usize = 48;

/// Longest emitted description.
const MAX_DESCRIPTION_LEN: usize = 180;

/// Fallback name when sanitization leaves nothing.
const FALLBACK_NAME: &str = "custom_quant_strategy";

/// Serializes a parsed strategy back to DSL v1 YAML.
///
/// The result always parses back to an equivalent strategy, and serializing
/// that strategy again produces byte-identical text.
///
/// # Examples
///
/// ```
/// use ap_strategy::dsl::{ParsedYamlStrategy, serialize_yaml_strategy};
///
/// let strategy = ParsedYamlStrategy {
///     name: "demo".to_owned(),
///     description: "demo strategy".to_owned(),
///     entry_conditions: vec!["supertrend_up".to_owned()],
///     exit_conditions: vec!["supertrend_down".to_owned()],
///     risk_per_trade_pct: 1.0,
///     stop_loss_atr_mult: 2.0,
///     take_profit_rr: None,
///     trailing_stop_atr_mult: None,
///     cooldown_bars: 0,
///     warnings: Vec::new(),
/// };
/// let text = serialize_yaml_strategy(&strategy);
/// assert!(text.starts_with("name: demo\n"));
/// assert!(text.ends_with("  leverage: 1\n"));
/// ```
#[must_use]
pub fn serialize_yaml_strategy(strategy: &ParsedYamlStrategy) -> String {
    let mut lines: Vec<String> =
        Vec::with_capacity(12 + strategy.entry_conditions.len() + strategy.exit_conditions.len());
    lines.push(format!("name: {}", safe_name(&strategy.name)));
    lines.push(format!(
        "description: {}",
        quote_json(&safe_description(&strategy.description))
    ));
    lines.push("entry:".to_owned());
    lines.push("  conditions:".to_owned());
    for condition in &strategy.entry_conditions {
        lines.push(format!("    - {condition}"));
    }
    lines.push("exit:".to_owned());
    lines.push("  conditions:".to_owned());
    for condition in &strategy.exit_conditions {
        lines.push(format!("    - {condition}"));
    }
    lines.push("risk:".to_owned());
    lines.push(format!(
        "  risk_per_trade_percent: {}",
        js_number_to_string(number_to_fixed_2(strategy.risk_per_trade_pct))
    ));
    lines.push(format!(
        "  stop_loss_atr_multiplier: {}",
        js_number_to_string(number_to_fixed_2(strategy.stop_loss_atr_mult))
    ));
    if let Some(take_profit_rr) = strategy.take_profit_rr.filter(|value| *value > 0.0) {
        lines.push(format!(
            "  take_profit_rr: {}",
            js_number_to_string(number_to_fixed_2(take_profit_rr))
        ));
    }
    if let Some(trailing) = strategy.trailing_stop_atr_mult.filter(|value| *value > 0.0) {
        lines.push(format!(
            "  trailing_stop_atr_multiplier: {}",
            js_number_to_string(number_to_fixed_2(trailing))
        ));
    }
    if strategy.cooldown_bars > 0 {
        lines.push(format!("  cooldown_bars: {}", strategy.cooldown_bars));
    }
    lines.push("  leverage: 1".to_owned());
    lines.join("\n") + "\n"
}

/// Reproduces `name.replace(/[^a-zA-Z0-9_\-]/g, '_').slice(0, 48) || fallback`.
fn safe_name(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let truncated = truncate_utf16(&replaced, MAX_NAME_LEN);
    if truncated.is_empty() {
        FALLBACK_NAME.to_owned()
    } else {
        truncated
    }
}

/// Reproduces `description.replace(/[\r\n]+/g, ' ').trim().slice(0, 180)`.
fn safe_description(description: &str) -> String {
    let mut flattened = String::with_capacity(description.len());
    let mut in_break = false;
    for ch in description.chars() {
        if ch == '\r' || ch == '\n' {
            if !in_break {
                flattened.push(' ');
                in_break = true;
            }
        } else {
            flattened.push(ch);
            in_break = false;
        }
    }
    truncate_utf16(flattened.trim(), MAX_DESCRIPTION_LEN)
}

/// Quotes a string the way `JSON.stringify` does for a YAML double-quoted
/// scalar: escape `"` and `\`, use the short escapes for the common control
/// characters, and `\u00XX` for the rest of C0. Non-ASCII text is emitted
/// as-is, which is valid in a YAML double-quoted scalar and in JSON.
fn quote_json(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for ch in value.chars() {
        match ch {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\u{0008}' => quoted.push_str("\\b"),
            '\u{000C}' => quoted.push_str("\\f"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            ch if u32::from(ch) < 0x20 => {
                // Writing to a `String` cannot fail.
                let _ = write!(quoted, "\\u{:04x}", u32::from(ch));
            }
            ch => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::float_cmp, clippy::unwrap_used)]

    use super::*;

    fn strategy() -> ParsedYamlStrategy {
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

    #[test]
    fn minimal_strategy_serializes_in_reference_order() {
        assert_eq!(
            serialize_yaml_strategy(&strategy()),
            "name: demo\n\
             description: \"demo strategy\"\n\
             entry:\n  conditions:\n    - supertrend_up\n    - rsi_14 > 50\n\
             exit:\n  conditions:\n    - supertrend_down\n\
             risk:\n  risk_per_trade_percent: 1\n  stop_loss_atr_multiplier: 2\n  leverage: 1\n"
        );
    }

    #[test]
    fn optional_risk_lines_appear_only_when_positive() {
        let mut value = strategy();
        value.take_profit_rr = Some(2.5);
        value.trailing_stop_atr_mult = Some(1.8);
        value.cooldown_bars = 3;
        let text = serialize_yaml_strategy(&value);
        assert!(text.contains("  take_profit_rr: 2.5\n"), "{text}");
        assert!(
            text.contains("  trailing_stop_atr_multiplier: 1.8\n"),
            "{text}"
        );
        assert!(text.contains("  cooldown_bars: 3\n"), "{text}");
        assert!(
            text.ends_with("  cooldown_bars: 3\n  leverage: 1\n"),
            "{text}"
        );

        value.take_profit_rr = Some(0.0);
        value.trailing_stop_atr_mult = Some(0.0);
        value.cooldown_bars = 0;
        let text = serialize_yaml_strategy(&value);
        assert!(!text.contains("take_profit_rr"), "{text}");
        assert!(!text.contains("trailing_stop_atr_multiplier"), "{text}");
        assert!(!text.contains("cooldown_bars"), "{text}");
    }

    #[test]
    fn risk_numbers_are_rounded_to_two_decimals() {
        let mut value = strategy();
        value.risk_per_trade_pct = 0.125;
        value.stop_loss_atr_mult = 1.005;
        let text = serialize_yaml_strategy(&value);
        assert!(text.contains("  risk_per_trade_percent: 0.13\n"), "{text}");
        assert!(text.contains("  stop_loss_atr_multiplier: 1\n"), "{text}");
    }

    #[test]
    fn name_is_sanitized_and_falls_back() {
        let mut value = strategy();
        value.name = "My Strat/egy!".to_owned();
        assert!(serialize_yaml_strategy(&value).starts_with("name: My_Strat_egy_\n"));

        value.name = String::new();
        assert!(serialize_yaml_strategy(&value).starts_with("name: custom_quant_strategy\n"));

        value.name = "a".repeat(60);
        let text = serialize_yaml_strategy(&value);
        assert!(text.starts_with(&format!("name: {}\n", "a".repeat(MAX_NAME_LEN))));
    }

    #[test]
    fn description_is_flattened_quoted_and_truncated() {
        let mut value = strategy();
        value.description = "line one\r\nline two\n\nline three".to_owned();
        assert!(
            serialize_yaml_strategy(&value)
                .contains("description: \"line one line two line three\"\n")
        );

        value.description = "quote \" and \\ backslash".to_owned();
        assert!(
            serialize_yaml_strategy(&value)
                .contains("description: \"quote \\\" and \\\\ backslash\"\n")
        );

        value.description = "d".repeat(300);
        let text = serialize_yaml_strategy(&value);
        let line = text.lines().nth(1).expect("description line");
        assert_eq!(line.len(), "description: ".len() + 2 + MAX_DESCRIPTION_LEN);
    }

    #[test]
    fn to_fixed_2_matches_javascript_to_fixed() {
        assert_eq!(number_to_fixed_2(1.0), 1.0);
        assert_eq!(number_to_fixed_2(0.125), 0.13);
        assert_eq!(number_to_fixed_2(2.675), 2.67);
        assert_eq!(number_to_fixed_2(1.005), 1.0);
        assert_eq!(number_to_fixed_2(-1.005), -1.0);
        assert_eq!(number_to_fixed_2(-0.125), -0.13);
        assert_eq!(number_to_fixed_2(3.999), 4.0);
        assert_eq!(number_to_fixed_2(0.0), 0.0);
    }
}
