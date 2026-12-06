//! Public DSL v2 data model: parameters, risk metadata, condition groups, and
//! the compiled strategy value.
//!
//! These types are the stable shape a UI, CLI, or agent reads. The compiled
//! bytecode itself stays private to the crate; a caller can inspect the AST
//! ([`ConditionGroup`]) and the metadata but cannot mutate a program after
//! compilation. That is deliberate: a strategy only changes by recompiling its
//! source, so an approved strategy cannot be silently edited in memory.

use std::collections::BTreeMap;

use ap_core::enums::Timeframe;

use super::ast::Expr;
use super::compile::Program;

/// How a condition group combines its members.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupKind {
    /// Every condition must hold.
    All,
    /// At least one condition must hold.
    Any,
}

impl GroupKind {
    /// The stable lowercase spelling used in YAML and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Any => "any",
        }
    }
}

/// One entry or exit group.
#[derive(Debug, Clone, PartialEq)]
pub struct ConditionGroup {
    /// Combination rule.
    pub kind: GroupKind,
    /// Conditions in source order; each is a boolean expression.
    pub conditions: Vec<Expr>,
}

/// Declared parameter type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DslV2ParamKind {
    /// Whole number, usable as an indicator period.
    Int,
    /// Real number.
    Number,
}

impl DslV2ParamKind {
    /// The stable lowercase spelling used in YAML.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Number => "number",
        }
    }

    /// Resolves the YAML spelling.
    #[must_use]
    pub fn from_ident(name: &str) -> Option<Self> {
        match name {
            "int" => Some(Self::Int),
            "number" => Some(Self::Number),
            _ => None,
        }
    }
}

/// One declared parameter with its default and optional bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct DslV2ParamDef {
    /// Declared type.
    pub kind: DslV2ParamKind,
    /// Default value, used when no override is applied.
    pub default: f64,
    /// Inclusive lower bound, when declared.
    pub min: Option<f64>,
    /// Inclusive upper bound, when declared.
    pub max: Option<f64>,
}

impl DslV2ParamDef {
    /// Validates a candidate value against the type and bounds.
    ///
    /// # Errors
    ///
    /// Returns `wrong_type` for a non-finite value or a fractional `int`, and
    /// `param_out_of_range` when a bound is violated.
    pub fn validate(
        &self,
        value: f64,
        span: Option<super::error::Span>,
    ) -> Result<(), super::error::DslV2Error> {
        use super::error::{DslV2Error, DslV2ErrorCode};

        let error = |code, message: String| {
            let error = DslV2Error::new(code, message);
            if let Some(span) = span {
                error.at(span)
            } else {
                error
            }
        };
        if !value.is_finite() {
            return Err(error(
                DslV2ErrorCode::WrongType,
                "parameter value must be finite".to_owned(),
            ));
        }
        if self.kind == DslV2ParamKind::Int {
            #[allow(clippy::float_cmp)] // an exact integer check is the point
            let integral = value.fract() == 0.0;
            if !integral {
                return Err(error(
                    DslV2ErrorCode::WrongType,
                    "parameter is declared `int` but the value is fractional".to_owned(),
                ));
            }
        }
        if let Some(min) = self.min
            && value < min
        {
            return Err(error(
                DslV2ErrorCode::ParamOutOfRange,
                format!("parameter value {value} is below the minimum {min}"),
            ));
        }
        if let Some(max) = self.max
            && value > max
        {
            return Err(error(
                DslV2ErrorCode::ParamOutOfRange,
                format!("parameter value {value} is above the maximum {max}"),
            ));
        }
        Ok(())
    }
}

/// Sizing method carried from the YAML `risk.size` block.
///
/// The evaluator never sizes an order; this metadata belongs to the backtest
/// and portfolio layers. It is typed here so an invalid document fails at
/// parse time instead of silently losing a risk instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DslV2Sizing {
    /// Volatility-target sizing with an annualized percentage target.
    VolTarget {
        /// Target annualized volatility, in percent.
        annual_vol_pct: u32,
    },
    /// Fixed fraction of equity.
    FixedFraction,
    /// Fixed notional.
    FixedNotional,
}

/// Typed risk metadata.
///
/// Values are clamped to the same conservative paper-trading envelope as DSL
/// v1, and `leverage` can only ever be `1`. The evaluator does not place
/// orders, so these fields are informational for the backtest layer, but they
/// are parsed and bounded here so a malformed document cannot smuggle an
/// aggressive setting past the DSL.
#[derive(Debug, Clone, PartialEq)]
pub struct DslV2Risk {
    /// Percent of equity risked per trade, clamped to `0.1..=3.0`.
    pub risk_per_trade_pct: f64,
    /// Stop distance in ATR multiples, clamped to `0.5..=5.0`.
    pub stop_loss_atr_mult: f64,
    /// ATR period used by the stop, `1..=200`.
    pub stop_loss_atr_len: u32,
    /// Take-profit distance in stop multiples, clamped to `0.8..=8.0`.
    pub take_profit_rr: Option<f64>,
    /// Trailing-stop distance in ATR multiples, clamped to `0.8..=5.0`.
    pub trailing_stop_atr_mult: Option<f64>,
    /// Bars to wait after a stop-out, `0..=12`.
    pub cooldown_bars: u32,
    /// Always `1`; any other requested value is rejected.
    pub leverage: u32,
    /// Optional sizing instruction.
    pub sizing: Option<DslV2Sizing>,
}

impl Default for DslV2Risk {
    fn default() -> Self {
        Self {
            risk_per_trade_pct: 1.0,
            stop_loss_atr_mult: 2.0,
            stop_loss_atr_len: 14,
            take_profit_rr: None,
            trailing_stop_atr_mult: None,
            cooldown_bars: 0,
            leverage: 1,
            sizing: None,
        }
    }
}

/// A validated and compiled DSL v2 strategy.
///
/// `entry` and `exit` hold the parsed AST for introspection; `program` holds
/// the bytecode built by the type checker. Both describe the same expressions.
#[derive(Debug, Clone, PartialEq)]
pub struct DslV2Strategy {
    /// Sanitized strategy name.
    pub name: String,
    /// Human description.
    pub description: String,
    /// Always `2` for a document parsed from YAML; `2` for a v1 conversion.
    pub version: u32,
    /// Base timeframe declared by the document, when any.
    pub timeframe: Option<Timeframe>,
    /// Instruments the strategy is intended for; metadata only.
    pub universe: Vec<String>,
    /// Declared parameters in name order.
    pub params: BTreeMap<String, DslV2ParamDef>,
    /// Typed risk metadata.
    pub risk: DslV2Risk,
    /// Entry group; all conditions (or any, if declared `any`) must hold.
    pub entry: ConditionGroup,
    /// Exit group; evaluated before entry.
    pub exit: ConditionGroup,
    /// Compiled bytecode and series plan.
    pub(crate) program: Program,
}

impl DslV2Strategy {
    /// Number of conditions in both groups.
    #[must_use]
    pub fn condition_count(&self) -> usize {
        self.entry.conditions.len() + self.exit.conditions.len()
    }

    /// Timeframes referenced by `htf(...)`, in first-use order.
    #[must_use]
    pub fn referenced_timeframes(&self) -> Vec<Timeframe> {
        self.program
            .frames
            .iter()
            .map(|frame| frame.timeframe)
            .collect()
    }
}
