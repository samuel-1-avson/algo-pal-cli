//! REM-T10: the YAML front ends must refuse alias bombs and oversized or
//! over-deep documents with a typed resource-limit error, never by expanding
//! the document in memory until the process dies.
//!
//! The tests generate their inputs so the source stays far under the 1 MiB
//! byte cap: an alias bomb has to be stopped by the alias or node cap, not by
//! its own size.

#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::time::{Duration, Instant};

use ap_strategy::dsl::v2::{DslV2ErrorCode, DslV2Strategy, parse_dsl_v2};
use ap_strategy::dsl::{
    DslYamlError, DslYamlLimit, MAX_ALIAS_EXPANSIONS, MAX_YAML_BYTES, MAX_YAML_DEPTH,
    MAX_YAML_NODES, load_yaml_document, parse_and_validate_yaml_strategy,
};

/// Builds a classic exponential alias document with `levels` anchors, each
/// repeating the previous one `fan_out` times.
fn alias_bomb(levels: usize, fan_out: usize) -> String {
    let mut source = String::from("a0: &a0 [");
    for index in 0..fan_out {
        if index > 0 {
            source.push_str(", ");
        }
        source.push('x');
    }
    source.push_str("]\n");
    for level in 1..levels {
        source.push('a');
        source.push_str(&level.to_string());
        source.push_str(": &a");
        source.push_str(&level.to_string());
        source.push_str(" [");
        let previous = (level - 1).to_string();
        for index in 0..fan_out {
            if index > 0 {
                source.push_str(", ");
            }
            source.push_str("*a");
            source.push_str(&previous);
        }
        source.push_str("]\n");
    }
    source
}

/// `[[[...x...]]]` with `depth` nested flow sequences.
fn nested_sequences(depth: usize) -> String {
    let mut source = "[".repeat(depth);
    source.push('x');
    source.push_str(&"]".repeat(depth));
    source
}

/// `{a: {a: ... 1 ...}}` with `depth` nested flow mappings.
fn nested_mappings(depth: usize) -> String {
    let mut source = "{a: ".repeat(depth);
    source.push('1');
    source.push_str(&"}".repeat(depth));
    source
}

/// A flow sequence holding `items` scalar nodes.
fn flat_sequence(items: usize) -> String {
    let mut source = String::from("[");
    for index in 0..items {
        if index > 0 {
            source.push(',');
        }
        source.push('x');
    }
    source.push(']');
    source
}

fn expect_limit(error: DslYamlError) -> ap_strategy::dsl::ResourceLimitExceeded {
    match error {
        DslYamlError::ResourceLimitExceeded(exceeded) => exceeded,
        other => panic!("expected a resource-limit refusal, got {other:?}"),
    }
}

#[test]
fn exponential_alias_bomb_is_refused_quickly() {
    let source = alias_bomb(10, 10);
    assert!(
        source.len() < MAX_YAML_BYTES,
        "the bomb must be small: {} bytes",
        source.len()
    );

    let started = Instant::now();
    let errors = parse_dsl_v2(&source).expect_err("the alias bomb must be refused");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(50),
        "refusing the bomb took {elapsed:?}; it must stop at the cap, not expand"
    );

    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, DslV2ErrorCode::ResourceLimitExceeded);
    let exceeded = errors[0]
        .limit
        .expect("a resource-limit error carries the structured payload");
    assert!(
        matches!(
            exceeded.limit,
            DslYamlLimit::ExpandedNodes | DslYamlLimit::AliasExpansions
        ),
        "unexpected limit: {exceeded}"
    );
    assert!(exceeded.value > exceeded.max, "{exceeded}");

    // DSL v1 shares the same bounded loader.
    let parsed = parse_and_validate_yaml_strategy(&source);
    assert!(!parsed.valid, "{parsed:?}");
    assert!(
        parsed.errors[0].contains("resource limit exceeded"),
        "{:?}",
        parsed.errors
    );
}

#[test]
fn more_than_256_alias_expansions_are_refused() {
    let mut source = String::from("anchor: &a [1, 2]\nuses: [");
    for index in 0..=MAX_ALIAS_EXPANSIONS {
        if index > 0 {
            source.push_str(", ");
        }
        source.push_str("*a");
    }
    source.push_str("]\n");

    let exceeded = expect_limit(load_yaml_document(&source).unwrap_err());
    assert_eq!(exceeded.limit, DslYamlLimit::AliasExpansions);
    assert_eq!(exceeded.max, u64::try_from(MAX_ALIAS_EXPANSIONS).unwrap());
    assert_eq!(
        exceeded.value,
        u64::try_from(MAX_ALIAS_EXPANSIONS).unwrap() + 1
    );
}

#[test]
fn nesting_cap_is_32_levels() {
    assert_eq!(MAX_YAML_DEPTH, 32);

    for document in [
        nested_sequences(MAX_YAML_DEPTH),
        nested_mappings(MAX_YAML_DEPTH),
    ] {
        assert!(
            load_yaml_document(&document).is_ok(),
            "depth {MAX_YAML_DEPTH} must load"
        );
    }

    for document in [
        nested_sequences(MAX_YAML_DEPTH + 1),
        nested_mappings(MAX_YAML_DEPTH + 1),
    ] {
        let exceeded = expect_limit(load_yaml_document(&document).unwrap_err());
        assert_eq!(exceeded.limit, DslYamlLimit::NestingDepth);
        assert_eq!(exceeded.value, u64::try_from(MAX_YAML_DEPTH).unwrap() + 1);
        assert_eq!(exceeded.max, u64::try_from(MAX_YAML_DEPTH).unwrap());

        // The public DSL v2 front end reports the same typed refusal.
        let errors = parse_dsl_v2(&document).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, DslV2ErrorCode::ResourceLimitExceeded);
        assert_eq!(
            errors[0].limit.expect("structured payload").limit,
            DslYamlLimit::NestingDepth
        );
    }
}

#[test]
fn input_cap_is_one_mebibyte() {
    assert_eq!(MAX_YAML_BYTES, 1_048_576);

    let mut source = String::with_capacity(2 * 1024 * 1024 + 3);
    source.push_str("# ");
    source.push_str(&"x".repeat(2 * 1024 * 1024));
    source.push('\n');

    let exceeded = expect_limit(load_yaml_document(&source).unwrap_err());
    assert_eq!(exceeded.limit, DslYamlLimit::InputBytes);
    assert_eq!(exceeded.max, u64::try_from(MAX_YAML_BYTES).unwrap());
    assert!(exceeded.value > 2_000_000, "{exceeded}");

    let errors = parse_dsl_v2(&source).unwrap_err();
    assert_eq!(errors[0].code, DslV2ErrorCode::ResourceLimitExceeded);
    assert_eq!(
        errors[0].limit.expect("structured payload").limit,
        DslYamlLimit::InputBytes
    );

    let parsed = parse_and_validate_yaml_strategy(&source);
    assert!(!parsed.valid);
    assert!(
        parsed.errors[0].contains("resource limit exceeded"),
        "{:?}",
        parsed.errors
    );
    assert!(
        parsed.errors[0].contains("1048576"),
        "the v1 message must name the cap: {:?}",
        parsed.errors
    );
}

#[test]
fn node_cap_is_ten_thousand() {
    assert_eq!(MAX_YAML_NODES, 10_000);

    // One sequence node plus 9,999 scalars is exactly the cap.
    assert!(load_yaml_document(&flat_sequence(MAX_YAML_NODES - 1)).is_ok());

    // One more scalar crosses it.
    let exceeded = expect_limit(load_yaml_document(&flat_sequence(MAX_YAML_NODES)).unwrap_err());
    assert_eq!(exceeded.limit, DslYamlLimit::ExpandedNodes);
    assert_eq!(exceeded.value, u64::try_from(MAX_YAML_NODES).unwrap() + 1);
    assert_eq!(exceeded.max, u64::try_from(MAX_YAML_NODES).unwrap());
}

#[test]
fn valid_dsl_fixtures_still_parse_and_compile() {
    let fixtures = ap_testkit::GoldenFixtures::new();
    let inputs = fixtures.root().join("dsl/inputs");
    let mut checked = 0_usize;

    for entry in fs::read_dir(&inputs).expect("dsl fixture directory") {
        let path = entry.expect("fixture entry").path();
        let name = path
            .file_name()
            .expect("fixture file name")
            .to_string_lossy()
            .into_owned();
        if !path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("yaml"))
            || name.contains("_invalid_")
        {
            continue;
        }
        let source = fs::read_to_string(&path).expect("fixture source");
        let parsed = parse_and_validate_yaml_strategy(&source);
        assert!(parsed.valid, "{name}: {:?}", parsed.errors);
        let strategy = parsed
            .strategy
            .as_ref()
            .unwrap_or_else(|| panic!("{name}: valid without a strategy"));
        DslV2Strategy::from_v1(strategy)
            .unwrap_or_else(|errors| panic!("{name}: v1 -> v2 failed: {errors:?}"));
        assert!(
            load_yaml_document(&source).is_ok(),
            "{name}: the bounded loader refused a valid fixture"
        );
        checked += 1;
    }

    assert_eq!(checked, 13, "expected the 13 valid DSL v1 fixtures");
}

#[test]
fn canonical_dsl_v2_document_still_parses() {
    let source = "version: 2\nname: demo\nparams:\n  fast: {type: int, default: 20, min: 5, max: 100}\ntimeframe: 1h\nentry:\n  long:\n    all:\n      - close > ema(close, $fast)\nexit:\n  any:\n    - close < ema(close, $fast)\n";
    let strategy = parse_dsl_v2(source).expect("canonical v2 document");
    assert_eq!(strategy.name, "demo");
}
