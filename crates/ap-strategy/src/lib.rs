//! Strategy trait, the 14 built-in strategies, and their parameter schema.
//!
//! This crate is the Rust port of `lib/quant/strategies.ts`. It is pure: no
//! clocks, no filesystem, no network, and no order path. A strategy only
//! reports a [`StrategySignal`] for one closed bar; the backtest engine, paper
//! bot, and TUI decide what to do with it.
//!
//! The parity contract is `fixtures/golden/strategies/**`: 14 strategies on
//! 5 frozen datasets, one exact `BUY`/`SELL`/`HOLD` string per bar from index
//! 35 onward. [`evaluate_strategy_at_bar`] reproduces the reference's
//! `evaluateStrategyAtBar` switch statement branch for branch, including its
//! null-coalescing rules and its causal lookbacks.
//!
//! Layout:
//! - [`snapshot`]: one [`IndicatorSnapshot`] built once per candle series;
//! - [`traits`]: the [`Strategy`] trait;
//! - [`registry`]: id-to-definition lookup and the built-in strategy values;
//! - [`params`]: the reference's default parameters plus typed validation;
//! - family modules (`trend`, `momentum`, ...): one function per strategy.

pub mod definition;
pub mod dispatcher;
pub mod dsl;
pub mod id;
pub mod params;
pub mod registry;
pub mod signal;
pub mod snapshot;
pub mod traits;

mod breakout;
mod ensemble;
mod mean_reversion;
mod momentum;
mod trend;
mod volume;

pub use definition::{RulesSummary, StrategyCategory, StrategyDefinition};
pub use dispatcher::evaluate_strategy_at_bar;
pub use dsl::v2::{
    DslV2Context, DslV2Error, DslV2ErrorCode, DslV2Strategy, HtfCandles, evaluate_dsl_v2_at_bar,
    parse_dsl_v2, parse_dsl_v2_with_options,
};
pub use dsl::{
    ParsedYamlStrategy, YamlStrategyParse, evaluate_yaml_strategy_at_bar,
    parse_and_validate_yaml_strategy, serialize_yaml_strategy,
};
pub use id::{ParseStrategyIdError, StrategyId};
pub use params::{ParamError, ParamKind, ParamSet, ParamSpec, validate};
pub use registry::{BuiltInStrategy, StrategyRegistry};
pub use signal::{ParseStrategySignalError, StrategySignal};
pub use snapshot::IndicatorSnapshot;
pub use traits::Strategy;
