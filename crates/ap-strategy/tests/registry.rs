//! Registry and metadata tests: ids, names, categories, and reference defaults.
//!
//! The expected values are transcribed from `STRATEGY_REGISTRY` in
//! `lib/quant/strategies.ts`. A mismatch means the Rust metadata drifted from
//! the reference, which would break `strategy list` and every DSL export that
//! reads a default.

#![allow(clippy::expect_used, clippy::float_cmp, clippy::panic)]

use ap_strategy::{
    ParamKind, Strategy, StrategyCategory, StrategyDefinition, StrategyId, StrategyRegistry,
};

/// Reference registry order, names, and categories.
const EXPECTED_META: [(StrategyId, &str, StrategyCategory); StrategyId::COUNT] = [
    (
        StrategyId::EmaCrossover,
        "EMA 20/50 Trend Crossover",
        StrategyCategory::Trend,
    ),
    (
        StrategyId::RsiMeanReversion,
        "RSI(14) Mean Reversion",
        StrategyCategory::MeanReversion,
    ),
    (
        StrategyId::MacdMomentum,
        "MACD Histogram Momentum",
        StrategyCategory::Momentum,
    ),
    (
        StrategyId::BollingerReversion,
        "Bollinger Band Reversion",
        StrategyCategory::MeanReversion,
    ),
    (
        StrategyId::DonchianBreakout,
        "Donchian 20-Bar Channel Breakout",
        StrategyCategory::Breakout,
    ),
    (
        StrategyId::VwapReversion,
        "VWAP Institutional Reversion",
        StrategyCategory::MeanReversion,
    ),
    (
        StrategyId::VolatilityBreakout,
        "ATR Volatility Expansion Breakout",
        StrategyCategory::Breakout,
    ),
    (
        StrategyId::RegimeAdaptive,
        "Regime-Adaptive Multi-Factor",
        StrategyCategory::Regime,
    ),
    (
        StrategyId::MultiFactorConfluence,
        "Multi-Factor Alpha Confluence (6-Factor)",
        StrategyCategory::Ensemble,
    ),
    (
        StrategyId::SupertrendIchimokuFusion,
        "Supertrend + Ichimoku Cloud Fusion",
        StrategyCategory::Trend,
    ),
    (
        StrategyId::MeanReversionSniper,
        "Triple-Confluence Mean-Reversion Sniper",
        StrategyCategory::MeanReversion,
    ),
    (
        StrategyId::KeltnerSqueezeBreakout,
        "TTM Keltner/Bollinger Squeeze Breakout",
        StrategyCategory::Breakout,
    ),
    (
        StrategyId::SmartMoneyFlow,
        "Smart Money Flow & HMA Accumulation",
        StrategyCategory::Flow,
    ),
    (
        StrategyId::AiAdaptiveEnsemble,
        "AI-Weighted Adaptive Meta-Ensemble",
        StrategyCategory::Ensemble,
    ),
];

/// Exact `defaultParams` of each reference registry entry, in declaration
/// order.
const EXPECTED_DEFAULTS: [(StrategyId, &[(&str, f64)]); StrategyId::COUNT] = [
    (
        StrategyId::EmaCrossover,
        &[
            ("fastPeriod", 20.0),
            ("slowPeriod", 50.0),
            ("rsiFilter", 50.0),
        ],
    ),
    (
        StrategyId::RsiMeanReversion,
        &[("oversold", 32.0), ("exitRsi", 60.0)],
    ),
    (
        StrategyId::MacdMomentum,
        &[("fast", 12.0), ("slow", 26.0), ("signal", 9.0)],
    ),
    (
        StrategyId::BollingerReversion,
        &[("period", 20.0), ("stdDev", 2.0)],
    ),
    (StrategyId::DonchianBreakout, &[("channelPeriod", 20.0)]),
    (StrategyId::VwapReversion, &[("atrBand", 1.0)]),
    (
        StrategyId::VolatilityBreakout,
        &[("atrMult", 1.5), ("volMult", 1.2)],
    ),
    (StrategyId::RegimeAdaptive, &[("adxThreshold", 22.0)]),
    (
        StrategyId::MultiFactorConfluence,
        &[("minConfluence", 4.0), ("maxRsi", 68.0), ("adxFloor", 18.0)],
    ),
    (
        StrategyId::SupertrendIchimokuFusion,
        &[("atrMult", 3.0), ("cmfMin", 0.0)],
    ),
    (
        StrategyId::MeanReversionSniper,
        &[("rsiMax", 38.0), ("stochMax", 32.0), ("exitRsi", 58.0)],
    ),
    (
        StrategyId::KeltnerSqueezeBreakout,
        &[("volMult", 1.15), ("rocMin", 0.1)],
    ),
    (
        StrategyId::SmartMoneyFlow,
        &[("cmfMin", 0.03), ("mfiMin", 50.0)],
    ),
    (
        StrategyId::AiAdaptiveEnsemble,
        &[("consensusThreshold", 0.42), ("adxTrendLine", 21.0)],
    ),
];

/// Looks up the expected metadata row for an id.
fn expected_meta(id: StrategyId) -> &'static (StrategyId, &'static str, StrategyCategory) {
    EXPECTED_META
        .iter()
        .find(|(candidate, _, _)| *candidate == id)
        .expect("every id has a metadata row")
}

/// Looks up the expected defaults row for an id.
fn expected_defaults(id: StrategyId) -> &'static (StrategyId, &'static [(&'static str, f64)]) {
    EXPECTED_DEFAULTS
        .iter()
        .find(|(candidate, _)| *candidate == id)
        .expect("every id has a defaults row")
}

#[test]
fn registry_exposes_fourteen_definitions() {
    let definitions = StrategyRegistry::definitions();
    assert_eq!(definitions.len(), StrategyId::COUNT);
    assert_eq!(StrategyRegistry::all().len(), StrategyId::COUNT);
    assert_eq!(StrategyId::ALL.len(), StrategyId::COUNT);
}

#[test]
fn definitions_match_the_reference_metadata() {
    for (position, id) in StrategyId::ALL.into_iter().enumerate() {
        let definition = StrategyRegistry::definition(id);
        let (_, name, category) = expected_meta(id);
        assert_eq!(definition.id, id);
        assert_eq!(StrategyRegistry::definitions()[position].id, id);
        assert_eq!(definition.name, *name, "{id}: name");
        assert_eq!(definition.category, *category, "{id}: category");
        assert!(!definition.description.is_empty(), "{id}: description");
        assert!(!definition.rules.entry.is_empty(), "{id}: entry rules");
        assert!(!definition.rules.exit.is_empty(), "{id}: exit rules");
        assert!(!definition.assumptions.is_empty(), "{id}: assumptions");
    }
}

#[test]
fn names_are_unique() {
    let mut names = std::collections::BTreeSet::new();
    for definition in StrategyRegistry::definitions() {
        assert!(
            names.insert(definition.name),
            "duplicate strategy name {}",
            definition.name
        );
    }
    assert_eq!(names.len(), StrategyId::COUNT);
}

#[test]
fn default_params_match_the_reference_exactly() {
    for id in StrategyId::ALL {
        let definition = StrategyRegistry::definition(id);
        let (_, expected) = expected_defaults(id);
        let actual = definition.default_params();
        assert_eq!(actual.len(), expected.len(), "{id}: parameter count");
        for (name, value) in *expected {
            let declared = definition.param(name).unwrap_or_else(|| {
                panic!("{id}: `{name}` is declared in the reference but missing here")
            });
            assert_eq!(declared.default, *value, "{id}: `{name}` default");
            assert_eq!(
                actual.get(name),
                Some(*value),
                "{id}: `{name}` in the default set"
            );
        }
        for spec in definition.params {
            assert!(
                expected.iter().any(|(name, _)| *name == spec.name),
                "{id}: `{}` is not a reference parameter",
                spec.name
            );
        }
    }
}

#[test]
fn whole_number_parameters_are_the_period_like_ones() {
    let whole: Vec<(StrategyId, &str)> = StrategyRegistry::definitions()
        .iter()
        .flat_map(|definition| {
            definition
                .params
                .iter()
                .filter(|spec| spec.kind == ParamKind::Whole)
                .map(|spec| (definition.id, spec.name))
        })
        .collect();
    assert_eq!(
        whole,
        vec![
            (StrategyId::EmaCrossover, "fastPeriod"),
            (StrategyId::EmaCrossover, "slowPeriod"),
            (StrategyId::MacdMomentum, "fast"),
            (StrategyId::MacdMomentum, "slow"),
            (StrategyId::MacdMomentum, "signal"),
            (StrategyId::BollingerReversion, "period"),
            (StrategyId::DonchianBreakout, "channelPeriod"),
            (StrategyId::MultiFactorConfluence, "minConfluence"),
        ]
    );
}

#[test]
fn every_declared_range_contains_its_default() {
    for definition in StrategyRegistry::definitions() {
        for spec in definition.params {
            assert!(
                spec.min <= spec.default && spec.default <= spec.max,
                "{}: `{}` default {} is outside [{}, {}]",
                definition.id,
                spec.name,
                spec.default,
                spec.min,
                spec.max
            );
            assert!(
                spec.min < spec.max,
                "{}: `{}` range is empty",
                definition.id,
                spec.name
            );
            assert!(
                !spec.summary.is_empty(),
                "{}: `{}` summary",
                definition.id,
                spec.name
            );
        }
    }
}

#[test]
fn unknown_id_is_rejected_instead_of_falling_back() {
    let error = "does_not_exist"
        .parse::<StrategyId>()
        .expect_err("unknown ids must not parse");
    assert_eq!(error.value(), "does_not_exist");
    assert!(error.to_string().contains("does_not_exist"));

    let json_error = serde_json::from_str::<StrategyId>("\"does_not_exist\"")
        .expect_err("serde must reject unknown ids");
    assert!(json_error.to_string().contains("does_not_exist"));
}

#[test]
fn get_returns_a_strategy_with_the_requested_id() {
    for id in StrategyId::ALL {
        assert_eq!(StrategyRegistry::get(id).id(), id);
        assert_eq!(StrategyRegistry::get(id).definition().id, id);
    }
}

#[test]
fn definition_params_are_reachable_through_the_param_lookup() {
    let definition: &StrategyDefinition = StrategyRegistry::definition(StrategyId::SmartMoneyFlow);
    assert_eq!(definition.params.len(), 2);
    assert_eq!(definition.param("cmfMin").expect("cmfMin").default, 0.03);
    assert_eq!(definition.param("mfiMin").expect("mfiMin").default, 50.0);
    assert!(definition.param("unknown").is_none());
}
