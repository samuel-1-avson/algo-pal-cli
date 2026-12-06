//! Parameter schema and validation tests.
//!
//! Validation is typed: every rejection returns a [`ParamError`] variant that
//! names the strategy and parameter, so a CLI or TUI caller can show the exact
//! mistake instead of a generic failure.

#![allow(clippy::expect_used, clippy::float_cmp, clippy::panic)]

use ap_strategy::{ParamError, ParamSet, Strategy, StrategyId, StrategyRegistry, validate};

#[test]
fn defaults_validate_for_every_strategy() {
    for definition in StrategyRegistry::definitions() {
        let defaults = definition.default_params();
        assert_eq!(defaults.len(), definition.params.len());
        validate(definition.id, &defaults)
            .unwrap_or_else(|error| panic!("{}: {error}", definition.id));
        definition
            .validate(&ParamSet::new())
            .unwrap_or_else(|error| panic!("{}: empty override: {error}", definition.id));
    }
}

#[test]
fn explicit_default_overrides_validate() {
    for definition in StrategyRegistry::definitions() {
        let defaults = definition.default_params();
        definition
            .validate(&defaults)
            .unwrap_or_else(|error| panic!("{}: {error}", definition.id));
    }
}

#[test]
fn zero_and_negative_periods_are_rejected() {
    for value in [0.0, -1.0, -20.0] {
        let params = ParamSet::from_pairs([("channelPeriod", value)]);
        let error = validate(StrategyId::DonchianBreakout, &params)
            .expect_err("non-positive periods must be rejected");
        assert!(
            matches!(
                error,
                ParamError::OutOfRange {
                    strategy: StrategyId::DonchianBreakout,
                    name: "channelPeriod",
                    ..
                }
            ),
            "unexpected error for {value}: {error:?}"
        );
    }
}

#[test]
fn fractional_periods_are_rejected() {
    let params = ParamSet::from_pairs([("period", 20.5)]);
    let error = validate(StrategyId::BollingerReversion, &params)
        .expect_err("fractional periods must be rejected");
    assert!(
        matches!(
            error,
            ParamError::NonInteger {
                strategy: StrategyId::BollingerReversion,
                name: "period",
                value,
            } if value == 20.5
        ),
        "unexpected error: {error:?}"
    );
}

#[test]
fn out_of_range_thresholds_are_rejected() {
    let cases: [(StrategyId, &str, f64); 4] = [
        (StrategyId::RsiMeanReversion, "oversold", 60.0),
        (StrategyId::BollingerReversion, "stdDev", 0.1),
        (StrategyId::RegimeAdaptive, "adxThreshold", 100.0),
        (StrategyId::SmartMoneyFlow, "mfiMin", 101.0),
    ];
    for (id, name, value) in cases {
        let params = ParamSet::from_pairs([(name, value)]);
        let error = validate(id, &params).expect_err("out-of-range values must be rejected");
        match error {
            ParamError::OutOfRange {
                strategy,
                name: rejected,
                value: got,
                min,
                max,
            } => {
                assert_eq!(strategy, id);
                assert_eq!(rejected, name);
                assert_eq!(got, value);
                assert!(min < max);
            }
            other => panic!("{id}/{name}: expected OutOfRange, got {other:?}"),
        }
    }
}

#[test]
fn unknown_parameter_is_rejected() {
    let params = ParamSet::from_pairs([("fastPeriod", 10.0)]);
    let error = validate(StrategyId::RsiMeanReversion, &params)
        .expect_err("parameters of another strategy must be rejected");
    assert!(
        matches!(
            error,
            ParamError::UnknownParameter {
                strategy: StrategyId::RsiMeanReversion,
                ref name,
            } if name == "fastPeriod"
        ),
        "unexpected error: {error:?}"
    );
    assert!(error.to_string().contains("fastPeriod"));
    assert!(error.to_string().contains("rsi_mean_reversion"));
}

#[test]
fn every_strategy_rejects_an_unknown_key() {
    for definition in StrategyRegistry::definitions() {
        let params = ParamSet::from_pairs([("definitelyNotAParameter", 1.0)]);
        let error = definition
            .validate(&params)
            .expect_err("unknown keys must be rejected");
        assert!(matches!(error, ParamError::UnknownParameter { .. }));
    }
}

#[test]
fn non_finite_values_are_rejected() {
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let params = ParamSet::from_pairs([("adxFloor", value)]);
        let error = validate(StrategyId::MultiFactorConfluence, &params)
            .expect_err("non-finite values must be rejected");
        assert!(
            matches!(
                error,
                ParamError::NotFinite {
                    strategy: StrategyId::MultiFactorConfluence,
                    name: "adxFloor",
                    ..
                }
            ),
            "unexpected error for {value}: {error:?}"
        );
    }
}

#[test]
fn fast_period_must_be_shorter_than_the_slow_period() {
    let params = ParamSet::from_pairs([("fastPeriod", 60.0), ("slowPeriod", 50.0)]);
    let error = validate(StrategyId::EmaCrossover, &params)
        .expect_err("an inverted EMA pair must be rejected");
    assert!(
        matches!(
            error,
            ParamError::NotIncreasing {
                strategy: StrategyId::EmaCrossover,
                first: "fastPeriod",
                second: "slowPeriod",
                first_value,
                second_value,
            } if first_value == 60.0 && second_value == 50.0
        ),
        "unexpected error: {error:?}"
    );

    // Equal periods are also rejected.
    let params = ParamSet::from_pairs([("fast", 26.0), ("slow", 26.0)]);
    assert!(matches!(
        validate(StrategyId::MacdMomentum, &params),
        Err(ParamError::NotIncreasing { .. })
    ));

    // A partial override that keeps the pair increasing stays valid.
    let params = ParamSet::from_pairs([("fastPeriod", 10.0)]);
    validate(StrategyId::EmaCrossover, &params).expect("10 < the default slow period");
}

#[test]
fn partial_overrides_fall_back_to_defaults() {
    let params = ParamSet::from_pairs([("oversold", 25.0)]);
    validate(StrategyId::RsiMeanReversion, &params).expect("25 is in range");
}

#[test]
fn confluence_count_is_bounded_by_the_six_factors() {
    for value in [0.0, 7.0] {
        let params = ParamSet::from_pairs([("minConfluence", value)]);
        assert!(matches!(
            validate(StrategyId::MultiFactorConfluence, &params),
            Err(ParamError::OutOfRange { .. })
        ));
    }
    for value in [1.0, 4.0, 6.0] {
        let params = ParamSet::from_pairs([("minConfluence", value)]);
        validate(StrategyId::MultiFactorConfluence, &params).expect("1..=6 is valid");
    }
}

#[test]
fn param_sets_iterate_in_name_order() {
    let params = ParamSet::from_pairs([("slow", 26.0), ("fast", 12.0), ("signal", 9.0)]);
    assert_eq!(params.len(), 3);
    assert!(!params.is_empty());
    let names: Vec<&str> = params.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, vec!["fast", "signal", "slow"]);
    assert_eq!(params.get("fast"), Some(12.0));
    assert_eq!(params.get("missing"), None);
}

#[test]
fn built_in_strategies_expose_their_definition() {
    for strategy in StrategyRegistry::all() {
        assert_eq!(strategy.definition().id, strategy.id());
        assert_eq!(strategy.definition().id, strategy.id());
    }
}
