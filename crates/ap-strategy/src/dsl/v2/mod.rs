//! DSL v2: a typed, bounded, causal expression language for YAML strategies.
//!
//! DSL v2 keeps the v1 safety philosophy and file format while adding typed
//! expressions, comparison and logical operators, crosses, parameters, and
//! multi-timeframe references. There is still **no I/O, no reflection, no
//! `eval`, and no arbitrary code**: the YAML text is tokenized, parsed into a
//! small AST, type-checked, compiled to a private stack program, and evaluated
//! only against the current bar and already-computed indicator series.
//!
//! ```yaml
//! version: 2
//! name: ema_trend_pullback
//! params:
//!   fast: { type: int, default: 20, min: 5, max: 100 }
//!   slow: { type: int, default: 50, min: 20, max: 300 }
//! universe: [BTC, ETH]
//! timeframe: 1h
//! entry:
//!   long:
//!     all:
//!       - crosses_above(ema(close, $fast), ema(close, $slow))
//!       - rsi(close, 14) < 70
//!       - htf("4h", adx(14)) > 20
//! exit:
//!   any:
//!     - crosses_below(ema(close, $fast), ema(close, $slow))
//! risk:
//!   stop: { atr_mult: 2.0, atr_len: 14 }
//!   take_profit: { r_multiple: 3.0 }
//! ```
//!
//! # Language
//!
//! - **Columns:** `open`, `high`, `low`, `close`, `volume`.
//! - **Indicator aliases:** the v1 names (`ema_20`, `rsi_14`, `macd_hist`,
//!   `bb_upper`, `keltner_lower`, `ichimoku_tenkan`, ...) and the boolean v1
//!   predicates (`supertrend_up`, `ichimoku_bullish`, `volume_above_avg`).
//! - **Functions:** `sma/ema/wma/hma/rsi/roc(column, period)`,
//!   `macd_line/macd_signal/macd_hist(fast, slow, signal)`,
//!   `bb_upper/bb_middle/bb_lower(period, multiplier)`,
//!   `atr/adx/donchian_upper/donchian_lower/cci/cmf/mfi(period)`,
//!   `keltner_upper/keltner_lower(period, multiplier)`,
//!   `stoch_k(k_period, d_period)`, `vwap()`, `obv()`,
//!   `supertrend_dir()`, `ichimoku_tenkan()`, `ichimoku_kijun()`,
//!   plus `crosses_above(a, b)`, `crosses_below(a, b)`, and
//!   `htf("4h", numeric_expression)`.
//! - **Parameters:** `$fast` and `param.fast` are equivalent; a parameter is
//!   a compile-time numeric constant declared under `params`.
//! - **Operators, low to high precedence:** `or`/`||`, `and`/`&&`,
//!   `not`/`!`, comparisons (`>`, `>=`, `<`, `<=`, `==`, `!=`), `+`/`-`,
//!   `*`/`/`, unary `-`. Comparisons do not chain.
//! - **Groups:** `entry.long.all`, `entry.all`, `entry.any`, `exit.all`,
//!   `exit.any`. A group's list holds boolean expression strings.
//!
//! # Evaluation contract
//!
//! [`DslV2Context`] precomputes every referenced series once. [`DslV2Context::signal`]
//! then applies the same contract as DSL v1 where the semantics overlap:
//!
//! - bars before 25 and past the end are `HOLD`;
//! - exit is evaluated first (`SELL` wins over `BUY`), then entry;
//! - warm-up `None` values propagate and a `None` condition counts as `false`;
//! - `crosses_*` compares this bar with the previous one, so it always needs
//!   `index >= 1`;
//! - `htf(...)` reads the latest higher-timeframe bar that has **closed** at
//!   or before the base bar's close. A forming higher bar is never visible.
//!
//! # Compatibility with DSL v1
//!
//! [`v1_predicate_ast`] maps all 39 frozen v1 predicates and the v1 numeric
//! comparison form onto AST nodes, and [`DslV2Strategy::from_v1`] compiles a
//! parsed v1 strategy into a v2 strategy. The compiler then deduplicates the
//! same snapshot-backed series v1 reads, so the signal stream is identical.
//! The test suite checks every v1 predicate against the v1 evaluator on all
//! five frozen datasets, and replays the 13 valid v1 golden YAML specs through
//! v2 against their recorded signal streams.
//!
//! **Parity scope:** there is no reference fixture for v2-native constructs
//! (general expressions, crosses, parameters, multi-timeframe). This module
//! does not claim full DSL v2 golden parity. It claims v1 signal equivalence
//! where the languages overlap, and the v2-native constructs are covered by
//! deterministic behavioral tests. Any future golden v2 fixtures become a new
//! parity task.
//!
//! # Bounds
//!
//! - document: 16 KiB, 128 conditions, 32 parameters, 4 higher timeframes,
//!   64 nested programs, 64 brackets of YAML nesting;
//! - YAML resource caps shared with DSL v1: 1 MiB of input, 32 levels of
//!   structural nesting, 256 alias expansions, 10,000 expanded nodes;
//! - expression: 4 KiB, 512 tokens, 32 levels of nesting;
//! - 256 distinct series per timeframe, periods `1..=1000`, multipliers
//!   `0.1..=10.0`.
//!
//! Every limit and every invalid construct returns a [`DslV2Error`] with a
//! stable [`DslV2ErrorCode`]; no input panics.

pub mod ast;
pub(crate) mod compile;
pub mod error;
pub mod eval;
pub mod lexer;
pub mod model;
pub mod parser;
pub(crate) mod series;
pub(crate) mod timeframe;
pub mod yaml;

mod v1;

pub use self::ast::{
    BinaryOp, Column, Expr, ExprKind, Function, UnaryOp, bare_expr, v1_predicate_ast,
};
pub use self::compile::{ValueType, check_expression};
pub use self::error::{DslV2Error, DslV2ErrorCode, Span};
pub use self::eval::{DslV2Context, HtfCandles, evaluate_dsl_v2_at_bar};
pub use self::lexer::{
    MAX_EXPR_DEPTH, MAX_EXPR_TOKENS, MAX_EXPRESSION_BYTES, Token, TokenKind, tokenize,
};
pub use self::model::{
    ConditionGroup, DslV2ParamDef, DslV2ParamKind, DslV2Risk, DslV2Sizing, DslV2Strategy, GroupKind,
};
pub use self::parser::parse_expression;
pub use self::yaml::{
    MAX_ALIAS_EXPANSIONS, MAX_CONDITIONS, MAX_PARAMS, MAX_SOURCE_BYTES, MAX_UNIVERSE,
    MAX_YAML_BYTES, MAX_YAML_DEPTH, MAX_YAML_NESTING, MAX_YAML_NODES, parse_dsl_v2,
    parse_dsl_v2_with_options,
};

use crate::dsl::parse::ParsedYamlStrategy;

impl DslV2Strategy {
    /// Compiles a validated DSL v1 strategy into the v2 engine.
    ///
    /// Entry conditions become an `all` group, exit conditions an `any` group,
    /// and each condition is converted by [`v1_predicate_ast`]. The parsed risk
    /// values are carried into the v2 risk block with the same conservative
    /// clamps; the 25-bar evaluation warm-up is identical, so
    /// [`DslV2Context::signal`] reproduces
    /// [`crate::dsl::evaluate_yaml_strategy_at_bar`] for the same candles and
    /// snapshot.
    ///
    /// # Errors
    ///
    /// A v1 strategy is already validated, so an error here means a condition
    /// fell outside the frozen allowlist. Every failure is returned together.
    pub fn from_v1(strategy: &ParsedYamlStrategy) -> Result<Self, Vec<DslV2Error>> {
        let entry = v1::group(&strategy.entry_conditions, GroupKind::All)?;
        let exit = v1::group(&strategy.exit_conditions, GroupKind::Any)?;
        let params = std::collections::BTreeMap::new();
        let mut compiler = compile::Compiler::new(&params, None);
        let entry_program = compiler.compile_group(&entry, "entry");
        let exit_program = compiler.compile_group(&exit, "exit");
        let (entry_program, exit_program) = match (entry_program, exit_program) {
            (Ok(entry_program), Ok(exit_program)) => (entry_program, exit_program),
            (Err(mut first), Err(mut second)) => {
                first.append(&mut second);
                return Err(first);
            }
            (Err(errors), Ok(_)) | (Ok(_), Err(errors)) => return Err(errors),
        };
        let program = compiler.finish(entry_program, exit_program);
        Ok(Self {
            name: strategy.name.clone(),
            description: strategy.description.clone(),
            version: 2,
            timeframe: None,
            universe: Vec::new(),
            params,
            risk: v1::risk(strategy),
            entry,
            exit,
            program,
        })
    }
}
