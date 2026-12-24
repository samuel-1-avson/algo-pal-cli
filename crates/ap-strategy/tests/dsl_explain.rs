//! M-02: every condition of the DSL v1 has a meaning in words.

#![allow(clippy::panic, clippy::unwrap_used)]

use std::collections::BTreeSet;

use ap_strategy::dsl::{
    NUMERIC_METRICS, SUPPORTED_YAML_PREDICATES, explain_condition, is_valid_condition,
};

/// All conditions that differ in more than the number.
fn conditions() -> BTreeSet<String> {
    let named = SUPPORTED_YAML_PREDICATES.iter().map(ToString::to_string);
    let compared = NUMERIC_METRICS
        .iter()
        .flat_map(|metric| [">", "<", ">=", "<="].map(|sign| format!("{metric} {sign} 12.5")));
    named.chain(compared).collect()
}

#[test]
fn every_condition_has_a_meaning_of_its_own() {
    let conditions = conditions();
    assert_eq!(conditions.len(), 39 + 8 * 4);
    let mut meanings = BTreeSet::new();
    for condition in &conditions {
        assert!(is_valid_condition(condition), "{condition}");
        let meaning = explain_condition(condition).unwrap_or_else(|| panic!("{condition}"));
        for name in ["_", "<", ">"] {
            assert!(!meaning.contains(name), "{condition}: {meaning}");
        }
        assert!(meanings.insert(meaning.clone()), "twice: {meaning}");
    }
}

#[test]
fn a_meaning_says_which_side_is_larger() {
    for condition in conditions() {
        let meaning = explain_condition(&condition).unwrap();
        let says = |words: &str| meaning.contains(words);
        match condition.split(' ').nth(1) {
            Some(">") => assert!(says(" is above "), "{condition}: {meaning}"),
            Some("<") => assert!(says(" is below "), "{condition}: {meaning}"),
            Some(">=") => assert!(says(" is at least "), "{condition}: {meaning}"),
            Some("<=") => assert!(says(" is at most "), "{condition}: {meaning}"),
            _ => assert!(!condition.contains(' '), "{condition}"),
        }
    }
    let said = |condition: &str| explain_condition(condition).unwrap();
    assert_eq!(
        said("ema_20 > ema_50"),
        "the exponential average of the closes over 20 bars is above the exponential average \
         of the closes over 50 bars"
    );
    assert_eq!(
        said("ichimoku_bearish"),
        "the Ichimoku conversion line (9 bars) is below the base line (26 bars)"
    );
    assert_eq!(
        said("volume_above_avg"),
        "the volume is above its average over 20 bars"
    );
}

/// The number is the text of the author. It is not rounded on the way.
#[test]
fn a_condition_is_read_as_the_parser_reads_it() {
    let meaning = "the change of the close over 12 bars, in percent, is at least -0.10";
    for condition in ["roc_12 >= -0.10", "ROC_12>=-0.10", "  Roc_12  >=   -0.10 "] {
        assert_eq!(explain_condition(condition).as_deref(), Some(meaning));
    }
    for condition in [
        "",
        "go_up",
        "close > 5",
        "ema_20 >= ema_50",
        "rsi_14 = 5",
        "rsi_14 > 5 or close > vwap",
        "vwap",
    ] {
        assert_eq!(explain_condition(condition), None, "{condition}");
    }
}
