//! DSL v2 parsing, AST, type-checker, and robustness tests.
//!
//! These tests are hermetic: no network, no clock, no file writes. The only
//! repository reads are the frozen v1 fixture inputs used to prove that every
//! validated v1 document converts into a v2 strategy.

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::unwrap_used
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use ap_core::enums::Timeframe;
use ap_strategy::dsl::predicate::SUPPORTED_YAML_PREDICATES;
use ap_strategy::dsl::v2::{
    DslV2ErrorCode, DslV2ParamDef, DslV2ParamKind, DslV2Strategy, MAX_EXPR_DEPTH,
    MAX_EXPRESSION_BYTES, MAX_SOURCE_BYTES, check_expression, parse_dsl_v2, parse_expression,
    v1_predicate_ast,
};
use ap_strategy::parse_and_validate_yaml_strategy;
use ap_testkit::GoldenFixtures;

/// Parameter environment used by the type-checker tests.
fn params() -> BTreeMap<String, DslV2ParamDef> {
    let mut params = BTreeMap::new();
    params.insert(
        "fast".to_owned(),
        DslV2ParamDef {
            kind: DslV2ParamKind::Int,
            default: 20.0,
            min: Some(5.0),
            max: Some(100.0),
        },
    );
    params
}

/// A minimal valid v2 document.
const VALID: &str = "version: 2\nname: demo\nparams:\n  fast: {type: int, default: 20, min: 5, max: 100}\ntimeframe: 1h\nentry:\n  long:\n    all:\n      - close > ema(close, $fast)\nexit:\n  any:\n    - close < ema(close, $fast)\n";

#[test]
fn all_39_v1_predicates_map_to_the_parsed_ast() {
    assert_eq!(SUPPORTED_YAML_PREDICATES.len(), 39);
    for predicate in SUPPORTED_YAML_PREDICATES {
        let explicit = v1_predicate_ast(predicate).unwrap_or_else(|error| {
            panic!("{predicate}: {error}");
        });
        let parsed = parse_expression(predicate).unwrap_or_else(|error| {
            panic!("{predicate}: {error}");
        });
        assert_eq!(
            explicit.canonical(),
            parsed.canonical(),
            "{predicate}: explicit v1 AST differs from the v2 parser"
        );
    }
}

#[test]
fn v1_predicate_mapping_rejects_unknown_text() {
    for text in ["", "rm -rf everything", "close > 5", "rsi_14 = 50"] {
        let error = v1_predicate_ast(text).unwrap_err();
        assert_eq!(error.code, DslV2ErrorCode::UnknownIdentifier, "{text}");
    }
}

#[test]
fn precedence_and_associativity_are_explicit() {
    let cases = [
        (
            "close > open or rsi_14 > 50 and close < high",
            "(or (> col:close col:open) (and (> (rsi col:close num:14) num:50) (< col:close col:high)))",
        ),
        ("not close > open", "(not (> col:close col:open))"),
        (
            "1 + 2 * 3 > 7 - -1",
            "(> (+ num:1 (* num:2 num:3)) (- num:7 num:-1))",
        ),
        ("(1 + 2) * 3 == 9", "(== (* (+ num:1 num:2) num:3) num:9)"),
        (
            "crosses_above(ema(close, 20), ema(close, 50))",
            "(crosses_above (ema col:close num:20) (ema col:close num:50))",
        ),
    ];
    for (source, expected) in cases {
        let parsed = parse_expression(source).unwrap();
        assert_eq!(parsed.canonical(), expected, "{source}");
    }
}

#[test]
fn parameter_spellings_are_equivalent() {
    let dollar = parse_expression("ema(close, $fast)").unwrap();
    let dotted = parse_expression("ema(close, param.fast)").unwrap();
    assert_eq!(dollar.canonical(), dotted.canonical());
    assert_eq!(dollar.canonical(), "(ema col:close param:fast)");
}

#[test]
fn expressions_report_useful_spans() {
    let error = check_expression("bogus > 1", &params(), None).unwrap_err();
    let span = error.span.expect("expression errors carry a span");
    assert_eq!(span.start, 0);
    assert_eq!(span.end, 5);
    assert_eq!(span.line, 1);
    assert_eq!(span.column, 1);
    assert!(error.to_string().contains("unknown identifier"));

    let error = check_expression("close > rsi(close, $missing)", &params(), None).unwrap_err();
    let span = error.span.expect("span");
    assert_eq!(span.start, 19);
}

#[test]
fn every_expression_error_class_is_typed() {
    let cases: [(&str, DslV2ErrorCode); 15] = [
        ("", DslV2ErrorCode::SourceEmpty),
        ("rsi_14 @ 5", DslV2ErrorCode::LexUnexpectedCharacter),
        ("\"4h", DslV2ErrorCode::LexUnterminatedString),
        ("\"4\\q\"", DslV2ErrorCode::LexUnsupportedEscape),
        ("5abc", DslV2ErrorCode::InvalidNumber),
        ("(1 + 2", DslV2ErrorCode::ParseUnclosedDelimiter),
        ("1 2", DslV2ErrorCode::ParseTrailingTokens),
        ("bogus > 1", DslV2ErrorCode::UnknownIdentifier),
        ("frobnicate(close)", DslV2ErrorCode::UnknownFunction),
        ("not 5", DslV2ErrorCode::WrongType),
        ("ema(close)", DslV2ErrorCode::ArityMismatch),
        ("ema(close, $nope)", DslV2ErrorCode::MissingParam),
        ("ema(close, 0)", DslV2ErrorCode::InvalidArgument),
        ("1 / 0 > 1", DslV2ErrorCode::DivisionByZero),
        (
            "htf(\"2h\", adx(14)) > 20",
            DslV2ErrorCode::UnsupportedTimeframe,
        ),
    ];
    for (source, expected) in cases {
        let actual = check_expression(source, &params(), Some(Timeframe::H1))
            .expect_err(source)
            .code;
        assert_eq!(actual, expected, "{source}");
    }

    let nested = check_expression(
        "htf(\"4h\", htf(\"1d\", close))",
        &params(),
        Some(Timeframe::H1),
    )
    .unwrap_err();
    assert_eq!(nested.code, DslV2ErrorCode::NestedHtf);

    let missing_timeframe =
        check_expression("htf(\"4h\", adx(14)) > 20", &params(), None).unwrap_err();
    assert_eq!(missing_timeframe.code, DslV2ErrorCode::MissingTimeframe);

    let frame =
        check_expression("htf(\"4h\", close) > 0", &params(), Some(Timeframe::H4)).unwrap_err();
    assert_eq!(frame.code, DslV2ErrorCode::InvalidArgument);
}

#[test]
fn parser_limits_are_typed_and_do_not_panic() {
    let token_tower = format!("{}1", "1 + ".repeat(300));
    assert_eq!(
        parse_expression(&token_tower).unwrap_err().code,
        DslV2ErrorCode::TokenLimitExceeded
    );

    let depth_tower = format!(
        "{}1{}",
        "(".repeat(usize::try_from(MAX_EXPR_DEPTH).unwrap() + 5),
        ")".repeat(usize::try_from(MAX_EXPR_DEPTH).unwrap() + 5)
    );
    assert_eq!(
        parse_expression(&depth_tower).unwrap_err().code,
        DslV2ErrorCode::NestingTooDeep
    );

    let oversized = "1".repeat(MAX_EXPRESSION_BYTES + 1);
    assert_eq!(
        parse_expression(&oversized).unwrap_err().code,
        DslV2ErrorCode::SourceTooLarge
    );

    let long_ident = "a".repeat(65);
    assert_eq!(
        parse_expression(&long_ident).unwrap_err().code,
        DslV2ErrorCode::IdentifierTooLong
    );

    let long_string = format!("\"{}\"", "a".repeat(65));
    assert_eq!(
        parse_expression(&long_string).unwrap_err().code,
        DslV2ErrorCode::StringTooLong
    );
}

#[test]
fn truncated_documents_and_expressions_never_panic() {
    let bytes = VALID.as_bytes();
    for end in 0..=bytes.len() {
        let _ = parse_dsl_v2(&VALID[..end]);
    }
    for source in [
        "close > ema(close, $fast)",
        "crosses_above(ema(close, 20), ema(close, 50))",
        "htf(\"4h\", adx(14)) > 20 and rsi(close, 14) < 70",
    ] {
        let bytes = source.as_bytes();
        for end in 0..=bytes.len() {
            let _ = parse_expression(&source[..end]);
        }
    }
}

#[test]
fn malformed_expression_corpus_never_panics() {
    for source in [
        "",
        " ",
        "(",
        ")",
        "1 +",
        "ema(close,",
        "1 2",
        "rsi_14 @ 5",
        "1..2",
        "$",
        "param.",
        "ema(,)",
        "not",
        "not not",
        "close >",
        "close > > open",
        "== 1",
        "close = 1",
        "close & open",
        "close | open",
        "\"unterminated",
        "((((",
        "))))",
        "htf(\"4h\")",
        "crosses_above(close)",
        "0x10 > 1",
        "1e3 > 1",
    ] {
        let _ = parse_expression(source);
    }
}

#[test]
fn every_yaml_schema_error_class_is_typed() {
    let empty = parse_dsl_v2("").unwrap_err();
    assert_eq!(empty[0].code, DslV2ErrorCode::SourceEmpty);

    let huge = format!("{VALID}\n#{}", "x".repeat(MAX_SOURCE_BYTES));
    assert_eq!(
        parse_dsl_v2(&huge).unwrap_err()[0].code,
        DslV2ErrorCode::SourceTooLarge
    );

    let deep = format!("{}x{}", "[".repeat(100), "]".repeat(100));
    assert_eq!(
        parse_dsl_v2(&deep).unwrap_err()[0].code,
        DslV2ErrorCode::SourceTooDeep
    );

    let syntax = parse_dsl_v2("version: [unclosed\n").unwrap_err();
    assert_eq!(syntax[0].code, DslV2ErrorCode::YamlSyntax);

    let unknown = parse_dsl_v2(&format!("{VALID}extra: 1\n")).unwrap_err();
    assert_eq!(unknown[0].code, DslV2ErrorCode::Schema);

    let version = parse_dsl_v2(&VALID.replace("version: 2", "version: 1")).unwrap_err();
    assert_eq!(version[0].code, DslV2ErrorCode::UnsupportedVersion);

    let missing =
        parse_dsl_v2("version: 2\nentry: {all: [close > open]}\nexit: {any: [close < open]}\n")
            .unwrap_err();
    assert_eq!(missing[0].code, DslV2ErrorCode::MissingField);

    let bounds = parse_dsl_v2(&VALID.replace("max: 100", "max: 10")).unwrap_err();
    assert_eq!(bounds[0].code, DslV2ErrorCode::ParamOutOfRange);

    let min_max =
        parse_dsl_v2(&VALID.replace("min: 5, max: 100", "min: 200, max: 100")).unwrap_err();
    assert_eq!(min_max[0].code, DslV2ErrorCode::InvalidField);

    let leverage = parse_dsl_v2(&format!("{VALID}risk:\n  leverage: 2\n")).unwrap_err();
    assert_eq!(leverage[0].code, DslV2ErrorCode::UnsupportedLeverage);
}

#[test]
fn oversized_condition_and_parameter_lists_are_typed() {
    let mut many_conditions = String::from("version: 2\nname: many\nentry:\n  all:\n");
    for _ in 0..129 {
        many_conditions.push_str("    - close > 0\n");
    }
    many_conditions.push_str("exit:\n  any:\n    - close < 0\n");
    assert_eq!(
        parse_dsl_v2(&many_conditions).unwrap_err()[0].code,
        DslV2ErrorCode::TooManyConditions
    );

    let mut many_params = String::from("version: 2\nname: many_params\nparams:\n");
    for index in 0..33 {
        let _ = writeln!(many_params, "  p{index}: {{type: number, default: 1}}");
    }
    many_params.push_str("entry:\n  all:\n    - close > 0\nexit:\n  any:\n    - close < 0\n");
    assert_eq!(
        parse_dsl_v2(&many_params).unwrap_err()[0].code,
        DslV2ErrorCode::TooManyParams
    );

    let many_frames = "version: 2\nname: frames\ntimeframe: 1m\nentry:\n  all:\n    - htf(\"5m\", close) > 0\n    - htf(\"15m\", close) > 0\n    - htf(\"1h\", close) > 0\n    - htf(\"4h\", close) > 0\n    - htf(\"1d\", close) > 0\nexit:\n  any:\n    - \"false\"\n";
    assert_eq!(
        parse_dsl_v2(many_frames).unwrap_err()[0].code,
        DslV2ErrorCode::TooManyTimeframes
    );
}

#[test]
fn every_valid_v1_fixture_converts_to_v2() {
    let fixtures = GoldenFixtures::new();
    let cases = [
        "case_01_supertrend_rsi.yaml",
        "case_02_ema_trend.yaml",
        "case_03_ema_pullback.yaml",
        "case_04_macd_flow.yaml",
        "case_05_bb_reversion.yaml",
        "case_06_keltner_breakout.yaml",
        "case_07_ichimoku_trend.yaml",
        "case_08_stoch_reversion.yaml",
        "case_09_cci_momentum.yaml",
        "case_10_mfi_flow.yaml",
        "case_11_roc_trend.yaml",
        "case_12_upper_breakout.yaml",
        "case_13_leverage_clamp.yaml",
    ];
    for case in cases {
        let path = Path::new("dsl/inputs").join(case);
        let bytes = fixtures
            .read_bytes(&path)
            .unwrap_or_else(|error| panic!("{case}: {error}"));
        let source = String::from_utf8(bytes).unwrap_or_else(|error| panic!("{case}: {error}"));
        let parsed = parse_and_validate_yaml_strategy(&source);
        let v1 = parsed
            .strategy
            .unwrap_or_else(|| panic!("{case}: expected a valid v1 strategy: {:?}", parsed.errors));
        let v2 = DslV2Strategy::from_v1(&v1).unwrap_or_else(|errors| panic!("{case}: {errors:?}"));
        assert_eq!(
            v2.condition_count(),
            v1.entry_conditions.len() + v1.exit_conditions.len()
        );
        assert_eq!(v2.name, v1.name);
        assert_eq!(v2.risk.risk_per_trade_pct, v1.risk_per_trade_pct);
        assert_eq!(v2.risk.take_profit_rr, v1.take_profit_rr);
    }
}

/// The `TARGET_ARCHITECTURE` §6.5 DSL v2 example, kept verbatim.
const ARCH_EXAMPLE: &str = "version: 2\nname: ema_trend_pullback\nparams:\n  fast: { type: int, default: 20, min: 5, max: 100 }\n  slow: { type: int, default: 50, min: 20, max: 300 }\nuniverse: [BTC, ETH]\ntimeframe: 1h\nentry:\n  long:\n    all:\n      - crosses_above(ema(close, $fast), ema(close, $slow))\n      - rsi(close, 14) < 70\n      - htf(\"4h\", adx(14)) > 20\nexit:\n  any:\n    - crosses_below(ema(close, $fast), ema(close, $slow))\nrisk:\n  stop: { atr_mult: 2.0, atr_len: 14 }\n  take_profit: { r_multiple: 3.0 }\n  size: { method: vol_target, annual_vol_pct: 15 }\n";

#[test]
fn the_target_architecture_example_compiles() {
    let strategy = parse_dsl_v2(ARCH_EXAMPLE).unwrap();
    assert_eq!(strategy.name, "ema_trend_pullback");
    assert_eq!(strategy.timeframe, Some(Timeframe::H1));
    assert_eq!(strategy.universe, vec!["BTC", "ETH"]);
    assert_eq!(strategy.referenced_timeframes(), vec![Timeframe::H4]);
    assert_eq!(strategy.risk.stop_loss_atr_mult, 2.0);
    assert_eq!(strategy.risk.stop_loss_atr_len, 14);
    assert_eq!(strategy.risk.take_profit_rr, Some(3.0));
    assert!(strategy.risk.sizing.is_some());
}

#[test]
fn check_expression_reports_the_result_type() {
    assert_eq!(
        check_expression("close > ema(close, $fast)", &params(), None).unwrap(),
        ap_strategy::dsl::v2::ValueType::Bool
    );
    assert_eq!(
        check_expression("ema(close, $fast)", &params(), None).unwrap(),
        ap_strategy::dsl::v2::ValueType::Number
    );
}

#[test]
fn a_full_v2_document_compiles_and_preserves_metadata() {
    let strategy = parse_dsl_v2(VALID).unwrap();
    assert_eq!(strategy.version, 2);
    assert_eq!(strategy.timeframe, Some(Timeframe::H1));
    assert_eq!(strategy.condition_count(), 2);
    assert_eq!(strategy.entry.kind.as_str(), "all");
    assert_eq!(strategy.exit.kind.as_str(), "any");
    assert_eq!(strategy.params.len(), 1);
    assert!(strategy.universe.is_empty());
    assert!(strategy.referenced_timeframes().is_empty());
}
