//! Strategy parameters: the reference defaults and typed validation.
//!
//! Every built-in strategy declares its parameters once, in
//! [`StrategyDefinition::params`](crate::StrategyDefinition::params), with the
//! exact default the TypeScript `STRATEGY_REGISTRY` uses. The evaluator is
//! parity-locked to those defaults: `evaluateStrategyAtBar` ignores caller
//! params in the reference (DV-06), so Phase 3 validation rejects values that
//! cannot be evaluated rather than silently ignoring them.
//!
//! A [`ParamSet`] is a partial override map. Keys that are absent fall back to
//! the declared default, so `ParamSet::from_pairs([("oversold", 25.0)])` is a
//! valid override for `rsi_mean_reversion`.

use std::collections::BTreeMap;
use std::collections::btree_map;

use thiserror::Error;

use crate::definition::StrategyDefinition;
use crate::id::StrategyId;
use crate::registry::StrategyRegistry;

/// How a parameter value is validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParamKind {
    /// A whole-number count (bar period or factor count); fractions are rejected.
    Whole,
    /// A continuous threshold, ratio, or multiplier.
    Continuous,
}

/// One declared strategy parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamSpec {
    /// Reference name, in the TypeScript's camelCase spelling.
    pub name: &'static str,
    /// Default value from `STRATEGY_REGISTRY[].defaultParams`.
    pub default: f64,
    /// Validation kind.
    pub kind: ParamKind,
    /// Smallest accepted value, inclusive.
    pub min: f64,
    /// Largest accepted value, inclusive.
    pub max: f64,
    /// One-line explanation shown by `strategy show`.
    pub summary: &'static str,
}

impl ParamSpec {
    /// A whole-number parameter.
    #[must_use]
    pub const fn whole(
        name: &'static str,
        default: f64,
        min: f64,
        max: f64,
        summary: &'static str,
    ) -> Self {
        Self {
            name,
            default,
            kind: ParamKind::Whole,
            min,
            max,
            summary,
        }
    }

    /// A continuous parameter.
    #[must_use]
    pub const fn continuous(
        name: &'static str,
        default: f64,
        min: f64,
        max: f64,
        summary: &'static str,
    ) -> Self {
        Self {
            name,
            default,
            kind: ParamKind::Continuous,
            min,
            max,
            summary,
        }
    }
}

/// A partial set of strategy parameter values, keyed by the reference name.
///
/// The map is ordered, so iteration and error reporting are deterministic.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParamSet(BTreeMap<String, f64>);

impl ParamSet {
    /// An empty set; every lookup falls back to the declared default.
    #[must_use]
    pub fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Builds a set from `(name, value)` pairs.
    #[must_use]
    pub fn from_pairs<const N: usize>(pairs: [(&str, f64); N]) -> Self {
        let mut set = Self::new();
        for (name, value) in pairs {
            set.insert(name, value);
        }
        set
    }

    /// Inserts or replaces one value, returning the previous value.
    pub fn insert(&mut self, name: impl Into<String>, value: f64) -> Option<f64> {
        self.0.insert(name.into(), value)
    }

    /// Reads one value, `None` when the key is absent.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<f64> {
        self.0.get(name).copied()
    }

    /// Number of explicit overrides.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the set has no explicit overrides.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterates the overrides in name order.
    pub fn iter(&self) -> btree_map::Iter<'_, String, f64> {
        self.0.iter()
    }
}

impl FromIterator<(String, f64)> for ParamSet {
    fn from_iter<I: IntoIterator<Item = (String, f64)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl<'a> IntoIterator for &'a ParamSet {
    type Item = (&'a String, &'a f64);
    type IntoIter = btree_map::Iter<'a, String, f64>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// Failure returned when a parameter override cannot be evaluated.
#[derive(Debug, Clone, PartialEq, Error)]
#[non_exhaustive]
pub enum ParamError {
    /// The strategy has no parameter with that name.
    #[error("strategy `{strategy}` has no parameter `{name}`")]
    UnknownParameter {
        /// Strategy whose schema rejected the key.
        strategy: StrategyId,
        /// Rejected key.
        name: String,
    },
    /// A whole-number parameter received a fraction.
    #[error("parameter `{name}` of `{strategy}` must be a whole number, got {value}")]
    NonInteger {
        /// Strategy whose schema rejected the value.
        strategy: StrategyId,
        /// Parameter name.
        name: &'static str,
        /// Rejected value.
        value: f64,
    },
    /// The value is `NaN` or infinite.
    #[error("parameter `{name}` of `{strategy}` must be finite, got {value}")]
    NotFinite {
        /// Strategy whose schema rejected the value.
        strategy: StrategyId,
        /// Parameter name.
        name: &'static str,
        /// Rejected value.
        value: f64,
    },
    /// The value is outside the parameter's inclusive range.
    #[error("parameter `{name}` of `{strategy}` must be within [{min}, {max}], got {value}")]
    OutOfRange {
        /// Strategy whose schema rejected the value.
        strategy: StrategyId,
        /// Parameter name.
        name: &'static str,
        /// Rejected value.
        value: f64,
        /// Inclusive lower bound.
        min: f64,
        /// Inclusive upper bound.
        max: f64,
    },
    /// A pair of parameters must be strictly increasing.
    #[error(
        "parameters `{first}` and `{second}` of `{strategy}` must be strictly increasing, \
         got {first_value} and {second_value}"
    )]
    NotIncreasing {
        /// Strategy whose schema rejected the pair.
        strategy: StrategyId,
        /// Faster (smaller) parameter name.
        first: &'static str,
        /// Slower (larger) parameter name.
        second: &'static str,
        /// Resolved value of `first`.
        first_value: f64,
        /// Resolved value of `second`.
        second_value: f64,
    },
}

impl StrategyDefinition {
    /// The declared defaults as a [`ParamSet`].
    #[must_use]
    pub fn default_params(&self) -> ParamSet {
        self.params
            .iter()
            .map(|spec| (spec.name.to_owned(), spec.default))
            .collect()
    }

    /// Looks up one declared parameter.
    #[must_use]
    pub fn param(&self, name: &str) -> Option<&'static ParamSpec> {
        self.params.iter().find(|spec| spec.name == name)
    }

    /// Validates a partial override, falling back to defaults for absent keys.
    ///
    /// # Errors
    ///
    /// Returns [`ParamError::UnknownParameter`] for a key this strategy does
    /// not declare, [`ParamError::NotFinite`] for `NaN`/infinity,
    /// [`ParamError::NonInteger`] for a fractional whole-number parameter,
    /// [`ParamError::OutOfRange`] outside the declared bounds, and
    /// [`ParamError::NotIncreasing`] when a fast period is not shorter than its
    /// slow period.
    pub fn validate(&self, params: &ParamSet) -> Result<(), ParamError> {
        for (name, &value) in params {
            let Some(spec) = self.param(name) else {
                return Err(ParamError::UnknownParameter {
                    strategy: self.id,
                    name: name.clone(),
                });
            };
            if !value.is_finite() {
                return Err(ParamError::NotFinite {
                    strategy: self.id,
                    name: spec.name,
                    value,
                });
            }
            if spec.kind == ParamKind::Whole && !is_whole(value) {
                return Err(ParamError::NonInteger {
                    strategy: self.id,
                    name: spec.name,
                    value,
                });
            }
            if value < spec.min || value > spec.max {
                return Err(ParamError::OutOfRange {
                    strategy: self.id,
                    name: spec.name,
                    value,
                    min: spec.min,
                    max: spec.max,
                });
            }
        }

        self.validate_ordering(params)
    }

    /// Rejects inverted period pairs after the per-value checks pass.
    fn validate_ordering(&self, params: &ParamSet) -> Result<(), ParamError> {
        let pairs: &[(&str, &str)] = match self.id {
            StrategyId::EmaCrossover => &[("fastPeriod", "slowPeriod")],
            StrategyId::MacdMomentum => &[("fast", "slow")],
            _ => &[],
        };
        for &(first, second) in pairs {
            let Some(first_spec) = self.param(first) else {
                continue;
            };
            let Some(second_spec) = self.param(second) else {
                continue;
            };
            let first_value = params.get(first).unwrap_or(first_spec.default);
            let second_value = params.get(second).unwrap_or(second_spec.default);
            if first_value >= second_value {
                return Err(ParamError::NotIncreasing {
                    strategy: self.id,
                    first: first_spec.name,
                    second: second_spec.name,
                    first_value,
                    second_value,
                });
            }
        }
        Ok(())
    }
}

/// Validates overrides against one strategy's declared schema.
///
/// # Errors
///
/// Returns the same [`ParamError`] variants as
/// [`StrategyDefinition::validate`].
pub fn validate(id: StrategyId, params: &ParamSet) -> Result<(), ParamError> {
    StrategyRegistry::definition(id).validate(params)
}

/// Whether a value is an exact whole number.
///
/// Uses an epsilon floor instead of `== 0.0` so the workspace's
/// `clippy::float_cmp` lint stays clean; any real period is many orders of
/// magnitude larger than `f64::EPSILON`.
fn is_whole(value: f64) -> bool {
    value.is_finite() && value.fract().abs() < f64::EPSILON
}
