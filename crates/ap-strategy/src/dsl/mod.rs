//! DSL v1: the declarative YAML strategy language.
//!
//! This is the port of `lib/quant/yaml-strategy.ts`. A strategy is a YAML
//! document naming a set of **entry** and **exit** conditions, drawn from a
//! frozen allowlist of 39 named predicates plus numeric comparisons over eight
//! indicators. There is no expression language and no code execution: the text
//! is only ever compared against that list, so an uploaded strategy cannot run
//! anything and cannot read the future.
//!
//! ```yaml
//! name: supertrend_rsi_momentum
//! description: Declarative causal trend + momentum pullback research strategy
//! entry:
//!   conditions:
//!     - supertrend_up
//!     - rsi_14 > 50
//!     - cmf_20 > 0
//! exit:
//!   conditions:
//!     - supertrend_down
//! risk:
//!   risk_per_trade_percent: 1.0
//!   stop_loss_atr_multiplier: 2.0
//!   leverage: 1
//! ```
//!
//! Layout:
//!
//! - [`parse`]: `parseAndValidateYamlStrategy`, including the risk clamps;
//! - [`serialize`]: `serializeYamlStrategy`, the canonical YAML emitter;
//! - [`predicate`]: the allowlist and the numeric comparison grammar;
//! - [`eval`]: `evalSingleCondition` and `evaluateYamlStrategyAtBar`;
//! - [`explain`]: what a condition asks, in words (not in the reference);
//! - `value`: the JavaScript `String()`/`Number()` coercions the parser relies
//!   on, kept in one place because YAML scalar types decide how a value reads.
//!
//! The parity contract is `fixtures/golden/dsl/**`: 13 valid specs with their
//! per-bar signals on `btc_1h` and 7 invalid specs with their exact errors.
//!
//! **Not ported here:** `backtestYamlStrategy` (the YAML backtester). The
//! fixtures also carry an `output.backtest` block; it is deliberately left
//! uncompared until the backtest crate grows a DSL entry point, because that
//! port needs the fee, slippage, stop, take-profit, and cooldown semantics of
//! `ap-backtest`, not of this crate.
//!
//! Risk is clamped by policy rather than by validation: an out-of-range value
//! is silently reduced to the conservative envelope, and any requested
//! leverage above 1x is ignored with a warning. Nothing in this module can
//! enable leverage or reach a live venue.

pub mod eval;
pub mod explain;
pub mod limits;
pub mod parse;
pub mod predicate;
pub mod serialize;
pub mod v2;

mod value;

pub use self::eval::{
    EVALUATION_WARMUP_BARS, eval_single_condition, evaluate_yaml_strategy_at_bar,
};
pub use self::explain::explain_condition;
pub use self::limits::{
    DslYamlError, DslYamlLimit, MAX_ALIAS_EXPANSIONS, MAX_YAML_BYTES, MAX_YAML_DEPTH,
    MAX_YAML_NODES, ResourceLimitExceeded, check_yaml_bytes, load_yaml_document,
};
pub use self::parse::{
    MAX_YAML_SOURCE_LEN, ParsedYamlStrategy, SYNTAX_ERROR_PREFIX, YamlStrategyParse,
    parse_and_validate_yaml_strategy,
};
pub use self::predicate::{
    NUMERIC_METRICS, SUPPORTED_YAML_PREDICATES, is_valid_condition, normalize_condition,
};
pub use self::serialize::serialize_yaml_strategy;
