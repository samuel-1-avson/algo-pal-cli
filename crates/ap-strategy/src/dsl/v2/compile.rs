//! The DSL v2 type checker and bytecode compiler.
//!
//! Compilation is the only place where an AST becomes executable. It resolves
//! parameters to constants, checks every operand and argument type, rejects
//! unknown identifiers and unsupported timeframes, deduplicates indicator
//! series, and emits a stack program whose evaluation never recurses and never
//! calls outside this crate.
//!
//! Limits enforced here, in addition to the lexer/parser bounds:
//!
//! - at most `MAX_SERIES` distinct indicator series per timeframe;
//! - at most `MAX_HTF_FRAMES` distinct higher timeframes;
//! - at most `MAX_NESTED_PROGRAMS` cross/HTF subprograms;
//! - indicator periods `1..=1000` and multipliers `0.1..=10.0`;
//! - `htf(...)` may not nest and only accepts a numeric expression.

use std::collections::BTreeMap;

use ap_core::enums::Timeframe;

use super::ast::{BinaryOp, Column, Expr, ExprKind, Function, UnaryOp};
use super::error::{DslV2Error, DslV2ErrorCode, Span};
use super::model::{ConditionGroup, DslV2ParamDef, GroupKind};
use super::parser::parse_expression;
use super::series::SeriesSpec;
use super::timeframe::{parse_timeframe, timeframe_millis};

/// Maximum distinct indicator series per timeframe.
pub(crate) const MAX_SERIES: usize = 256;

/// Maximum distinct higher timeframes in one strategy.
pub(crate) const MAX_HTF_FRAMES: usize = 4;

/// Maximum cross/HTF subprograms in one strategy.
pub(crate) const MAX_NESTED_PROGRAMS: usize = 64;

/// Lower bound for an indicator period.
const MIN_PERIOD: u16 = 1;

/// Upper bound for an indicator period.
const MAX_PERIOD: u16 = 1_000;

/// Lower bound for a band multiplier.
const MIN_MULTIPLIER: f64 = 0.1;

/// Upper bound for a band multiplier.
const MAX_MULTIPLIER: f64 = 10.0;

/// The type of an expression, as determined by the checker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValueType {
    /// A number, perhaps `None` during warm-up.
    Number,
    /// A boolean, perhaps `None` during warm-up.
    Bool,
    /// A timeframe string; only valid as the first `htf` argument.
    Text,
}

impl ValueType {
    /// Stable lowercase spelling used in diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::Bool => "bool",
            Self::Text => "text",
        }
    }
}

/// A cross direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum CrossKind {
    /// Left operand moved from `<=` to `>`.
    Above,
    /// Left operand moved from `>=` to `<`.
    Below,
}

/// One stack-machine instruction.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Instr {
    /// Push a numeric constant.
    Push(f64),
    /// Push a boolean constant.
    PushBool(bool),
    /// Push the current value of a series slot.
    Load(u16),
    /// Evaluate an HTF subprogram at the causal higher-timeframe index.
    Htf {
        /// Frame index in [`Program::frames`].
        frame: u16,
        /// Program index in [`Program::htf_programs`].
        program: u16,
    },
    /// Apply a binary operator.
    Binary(BinaryOp),
    /// Apply a unary operator.
    Unary(UnaryOp),
    /// Evaluate a cross between two numeric subprograms.
    Cross {
        /// Cross direction.
        kind: CrossKind,
        /// Program index in [`Program::cross_programs`].
        lhs: u16,
        /// Program index in [`Program::cross_programs`].
        rhs: u16,
    },
}

/// The conditions of one group, compiled.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GroupProgram {
    /// Combination rule.
    pub(crate) kind: GroupKind,
    /// One stack program per condition, each leaving a boolean.
    pub(crate) conditions: Vec<Vec<Instr>>,
}

/// One higher timeframe and its own series plan.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FrameProgram {
    /// Higher timeframe.
    pub(crate) timeframe: Timeframe,
    /// Series computed on that timeframe's candles.
    pub(crate) series: Vec<SeriesSpec>,
}

/// One `htf(...)` subprogram.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HtfProgram {
    /// Frame index in [`Program::frames`].
    pub(crate) frame: u16,
    /// Numeric program evaluated against the frame's series.
    pub(crate) code: Vec<Instr>,
}

/// A compiled strategy program.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Program {
    /// Base-timeframe series plan.
    pub(crate) series: Vec<SeriesSpec>,
    /// Higher timeframe plans in first-use order.
    pub(crate) frames: Vec<FrameProgram>,
    /// `htf(...)` subprograms.
    pub(crate) htf_programs: Vec<HtfProgram>,
    /// Cross operand subprograms.
    pub(crate) cross_programs: Vec<Vec<Instr>>,
    /// Entry group.
    pub(crate) entry: GroupProgram,
    /// Exit group.
    pub(crate) exit: GroupProgram,
}

/// Compilation scope: the base timeframe or one HTF frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Base,
    Frame(u16),
}

/// Stateful compiler.
pub(crate) struct Compiler<'a> {
    params: &'a BTreeMap<String, DslV2ParamDef>,
    base_timeframe: Option<Timeframe>,
    series: Vec<SeriesSpec>,
    frames: Vec<FrameProgram>,
    htf_programs: Vec<HtfProgram>,
    cross_programs: Vec<Vec<Instr>>,
}

impl<'a> Compiler<'a> {
    /// Creates a compiler with no series allocated yet.
    pub(crate) fn new(
        params: &'a BTreeMap<String, DslV2ParamDef>,
        base_timeframe: Option<Timeframe>,
    ) -> Self {
        Self {
            params,
            base_timeframe,
            series: Vec::new(),
            frames: Vec::new(),
            htf_programs: Vec::new(),
            cross_programs: Vec::new(),
        }
    }

    /// Compiles one condition group, collecting every condition's error.
    pub(crate) fn compile_group(
        &mut self,
        group: &ConditionGroup,
        path: &str,
    ) -> Result<GroupProgram, Vec<DslV2Error>> {
        let mut conditions = Vec::with_capacity(group.conditions.len());
        let mut errors = Vec::new();
        for (index, expr) in group.conditions.iter().enumerate() {
            let condition_path = format!("{path}.{}[{index}]", group.kind.as_str());
            let mut code = Vec::new();
            match self.compile_expr(expr, Scope::Base, &mut code) {
                Ok(ValueType::Bool) => conditions.push(code),
                Ok(other) => errors.push(
                    DslV2Error::new(
                        DslV2ErrorCode::WrongType,
                        format!("condition must be boolean, found {}", other.as_str()),
                    )
                    .at(expr.span)
                    .or_path(condition_path),
                ),
                Err(error) => errors.push(error.or_path(condition_path)),
            }
        }
        if errors.is_empty() {
            Ok(GroupProgram {
                kind: group.kind,
                conditions,
            })
        } else {
            Err(errors)
        }
    }

    /// Finishes a program from two compiled groups.
    pub(crate) fn finish(self, entry: GroupProgram, exit: GroupProgram) -> Program {
        Program {
            series: self.series,
            frames: self.frames,
            htf_programs: self.htf_programs,
            cross_programs: self.cross_programs,
            entry,
            exit,
        }
    }

    fn compile_expr(
        &mut self,
        expr: &Expr,
        scope: Scope,
        code: &mut Vec<Instr>,
    ) -> Result<ValueType, DslV2Error> {
        match &expr.kind {
            ExprKind::Number(value) => {
                code.push(Instr::Push(*value));
                Ok(ValueType::Number)
            }
            ExprKind::Bool(value) => {
                code.push(Instr::PushBool(*value));
                Ok(ValueType::Bool)
            }
            ExprKind::Text(_) => Ok(ValueType::Text),
            ExprKind::Column(column) => {
                let slot = self.slot(SeriesSpec::Column(*column), scope, expr.span)?;
                code.push(Instr::Load(slot));
                Ok(ValueType::Number)
            }
            ExprKind::Param(name) => {
                let value = self.param_value(name, expr.span)?;
                code.push(Instr::Push(value));
                Ok(ValueType::Number)
            }
            ExprKind::Unary { op, operand } => {
                let expected = match op {
                    UnaryOp::Neg => ValueType::Number,
                    UnaryOp::Not => ValueType::Bool,
                };
                self.expect(operand, expected, scope, code)?;
                code.push(Instr::Unary(*op));
                Ok(expected)
            }
            ExprKind::Binary { op, lhs, rhs } => {
                self.compile_binary(*op, lhs, rhs, scope, code)?;
                Ok(binary_result_type(*op))
            }
            ExprKind::Call { function, args } => {
                self.compile_call(*function, args, expr.span, scope, code)
            }
        }
    }

    fn compile_binary(
        &mut self,
        op: BinaryOp,
        lhs: &Expr,
        rhs: &Expr,
        scope: Scope,
        code: &mut Vec<Instr>,
    ) -> Result<(), DslV2Error> {
        match op {
            BinaryOp::And | BinaryOp::Or => {
                self.expect(lhs, ValueType::Bool, scope, code)?;
                self.expect(rhs, ValueType::Bool, scope, code)?;
            }
            BinaryOp::Gt | BinaryOp::Ge | BinaryOp::Lt | BinaryOp::Le => {
                self.expect(lhs, ValueType::Number, scope, code)?;
                self.expect(rhs, ValueType::Number, scope, code)?;
            }
            BinaryOp::Eq | BinaryOp::Ne => {
                let left_type = self.compile_expr(lhs, scope, code)?;
                let right_type = self.compile_expr(rhs, scope, code)?;
                let compatible = left_type == right_type
                    && matches!(left_type, ValueType::Number | ValueType::Bool);
                if !compatible {
                    return Err(DslV2Error::new(
                        DslV2ErrorCode::WrongType,
                        format!(
                            "`==`/`!=` require two numbers or two booleans, found {} and {}",
                            left_type.as_str(),
                            right_type.as_str()
                        ),
                    )
                    .at(lhs.span.joined(rhs.span)));
                }
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                self.expect(lhs, ValueType::Number, scope, code)?;
                self.expect(rhs, ValueType::Number, scope, code)?;
                if op == BinaryOp::Div && self.constant(rhs)?.is_some_and(is_zero) {
                    return Err(DslV2Error::new(
                        DslV2ErrorCode::DivisionByZero,
                        "division by a constant zero",
                    )
                    .at(rhs.span));
                }
            }
        }
        code.push(Instr::Binary(op));
        Ok(())
    }

    fn compile_call(
        &mut self,
        function: Function,
        args: &[Expr],
        span: Span,
        scope: Scope,
        code: &mut Vec<Instr>,
    ) -> Result<ValueType, DslV2Error> {
        match function {
            Function::Htf => return self.compile_htf(args, span, scope, code),
            Function::CrossesAbove | Function::CrossesBelow => {
                return self.compile_cross(function, args, span, scope, code);
            }
            _ => {}
        }
        Self::check_arity(function, args, span)?;
        let spec = self.series_spec(function, args, span)?;
        let slot = self.slot(spec, scope, span)?;
        code.push(Instr::Load(slot));
        Ok(ValueType::Number)
    }

    #[allow(clippy::too_many_lines)] // validation, frame creation, and codegen in one place
    fn compile_htf(
        &mut self,
        args: &[Expr],
        span: Span,
        scope: Scope,
        code: &mut Vec<Instr>,
    ) -> Result<ValueType, DslV2Error> {
        if scope != Scope::Base {
            return Err(DslV2Error::new(
                DslV2ErrorCode::NestedHtf,
                "`htf(...)` cannot be nested inside another `htf(...)`",
            )
            .at(span));
        }
        Self::check_arity(Function::Htf, args, span)?;
        let Some(first) = args.first() else {
            return Err(Self::arity_error(Function::Htf, 0, span));
        };
        let ExprKind::Text(label) = &first.kind else {
            return Err(DslV2Error::new(
                DslV2ErrorCode::WrongType,
                "the first `htf` argument must be a quoted timeframe such as \"4h\"",
            )
            .at(first.span));
        };
        let Some(timeframe) = parse_timeframe(label) else {
            return Err(DslV2Error::new(
                DslV2ErrorCode::UnsupportedTimeframe,
                format!("unsupported timeframe \"{label}\"; use 1m, 5m, 15m, 1h, 4h, or 1d"),
            )
            .at(first.span));
        };
        let Some(base) = self.base_timeframe else {
            return Err(DslV2Error::new(
                DslV2ErrorCode::MissingTimeframe,
                "a strategy that uses `htf(...)` must declare its base `timeframe`",
            )
            .at(span));
        };
        let Some(base_millis) = timeframe_millis(base) else {
            return Err(DslV2Error::new(
                DslV2ErrorCode::UnsupportedTimeframe,
                "the base timeframe has no known duration",
            )
            .at(span));
        };
        let Some(htf_millis) = timeframe_millis(timeframe) else {
            return Err(DslV2Error::new(
                DslV2ErrorCode::UnsupportedTimeframe,
                "the referenced timeframe has no known duration",
            )
            .at(span));
        };
        if htf_millis <= base_millis {
            return Err(DslV2Error::new(
                DslV2ErrorCode::InvalidArgument,
                "an `htf(...)` timeframe must be longer than the base timeframe",
            )
            .at(first.span));
        }
        let frame_index = if let Some(index) = self
            .frames
            .iter()
            .position(|frame| frame.timeframe == timeframe)
        {
            index
        } else {
            if self.frames.len() >= MAX_HTF_FRAMES {
                return Err(DslV2Error::new(
                    DslV2ErrorCode::TooManyTimeframes,
                    format!("a strategy may reference at most {MAX_HTF_FRAMES} timeframes"),
                )
                .at(span));
            }
            self.frames.push(FrameProgram {
                timeframe,
                series: Vec::new(),
            });
            self.frames.len() - 1
        };
        #[allow(clippy::cast_possible_truncation)] // bounded by MAX_HTF_FRAMES
        let frame = frame_index as u16;
        let Some(inner) = args.get(1) else {
            return Err(Self::arity_error(Function::Htf, 1, span));
        };
        let mut frame_code = Vec::new();
        let inner_type = self.compile_expr(inner, Scope::Frame(frame), &mut frame_code)?;
        if inner_type != ValueType::Number {
            return Err(DslV2Error::new(
                DslV2ErrorCode::WrongType,
                format!(
                    "the second `htf` argument must be numeric, found {}",
                    inner_type.as_str()
                ),
            )
            .at(inner.span));
        }
        if self.htf_programs.len() >= MAX_NESTED_PROGRAMS {
            return Err(DslV2Error::new(
                DslV2ErrorCode::TooManyConditions,
                format!("a strategy may contain at most {MAX_NESTED_PROGRAMS} nested programs"),
            )
            .at(span));
        }
        self.htf_programs.push(HtfProgram {
            frame,
            code: frame_code,
        });
        #[allow(clippy::cast_possible_truncation)] // bounded by MAX_NESTED_PROGRAMS
        let program = (self.htf_programs.len() - 1) as u16;
        code.push(Instr::Htf { frame, program });
        Ok(ValueType::Number)
    }

    fn compile_cross(
        &mut self,
        function: Function,
        args: &[Expr],
        span: Span,
        scope: Scope,
        code: &mut Vec<Instr>,
    ) -> Result<ValueType, DslV2Error> {
        if scope != Scope::Base {
            return Err(DslV2Error::new(
                DslV2ErrorCode::InvalidArgument,
                "crosses are only supported at the base timeframe",
            )
            .at(span));
        }
        Self::check_arity(function, args, span)?;
        let (Some(lhs), Some(rhs)) = (args.first(), args.get(1)) else {
            return Err(Self::arity_error(function, args.len(), span));
        };
        let lhs_program = self.numeric_subprogram(lhs)?;
        let rhs_program = self.numeric_subprogram(rhs)?;
        let kind = if function == Function::CrossesAbove {
            CrossKind::Above
        } else {
            CrossKind::Below
        };
        code.push(Instr::Cross {
            kind,
            lhs: lhs_program,
            rhs: rhs_program,
        });
        Ok(ValueType::Bool)
    }

    fn numeric_subprogram(&mut self, expr: &Expr) -> Result<u16, DslV2Error> {
        let mut sub_code = Vec::new();
        let value_type = self.compile_expr(expr, Scope::Base, &mut sub_code)?;
        if value_type != ValueType::Number {
            return Err(DslV2Error::new(
                DslV2ErrorCode::WrongType,
                format!(
                    "a cross operand must be numeric, found {}",
                    value_type.as_str()
                ),
            )
            .at(expr.span));
        }
        if self.cross_programs.len() >= MAX_NESTED_PROGRAMS {
            return Err(DslV2Error::new(
                DslV2ErrorCode::TooManyConditions,
                format!("a strategy may contain at most {MAX_NESTED_PROGRAMS} nested programs"),
            )
            .at(expr.span));
        }
        self.cross_programs.push(sub_code);
        #[allow(clippy::cast_possible_truncation)] // bounded by MAX_NESTED_PROGRAMS
        Ok((self.cross_programs.len() - 1) as u16)
    }

    fn expect(
        &mut self,
        expr: &Expr,
        expected: ValueType,
        scope: Scope,
        code: &mut Vec<Instr>,
    ) -> Result<(), DslV2Error> {
        let actual = self.compile_expr(expr, scope, code)?;
        if actual != expected {
            return Err(DslV2Error::new(
                DslV2ErrorCode::WrongType,
                format!("expected {}, found {}", expected.as_str(), actual.as_str()),
            )
            .at(expr.span));
        }
        Ok(())
    }

    fn check_arity(function: Function, args: &[Expr], span: Span) -> Result<(), DslV2Error> {
        let (minimum, maximum) = function.arity();
        if args.len() < minimum || args.len() > maximum {
            return Err(Self::arity_error(function, args.len(), span));
        }
        Ok(())
    }

    fn arity_error(function: Function, found: usize, span: Span) -> DslV2Error {
        let (minimum, maximum) = function.arity();
        let expected = if minimum == maximum {
            format!("{minimum}")
        } else {
            format!("{minimum}..={maximum}")
        };
        DslV2Error::new(
            DslV2ErrorCode::ArityMismatch,
            format!(
                "`{}` expects {expected} argument(s), found {found}",
                function.as_str()
            ),
        )
        .at(span)
    }

    #[allow(clippy::too_many_lines)] // one arm per allowlisted function is clearer
    fn series_spec(
        &self,
        function: Function,
        args: &[Expr],
        span: Span,
    ) -> Result<SeriesSpec, DslV2Error> {
        let arg = |index: usize| -> Result<&Expr, DslV2Error> {
            args.get(index)
                .ok_or_else(|| Self::arity_error(function, args.len(), span))
        };
        let spec = match function {
            Function::Sma => {
                SeriesSpec::Sma(price_source(arg(0)?)?, self.period(arg(1)?, function)?)
            }
            Function::Ema => {
                SeriesSpec::Ema(price_source(arg(0)?)?, self.period(arg(1)?, function)?)
            }
            Function::Wma => {
                SeriesSpec::Wma(price_source(arg(0)?)?, self.period(arg(1)?, function)?)
            }
            Function::Hma => {
                SeriesSpec::Hma(price_source(arg(0)?)?, self.period(arg(1)?, function)?)
            }
            Function::Rsi => {
                SeriesSpec::Rsi(price_source(arg(0)?)?, self.period(arg(1)?, function)?)
            }
            Function::Roc => {
                SeriesSpec::Roc(price_source(arg(0)?)?, self.period(arg(1)?, function)?)
            }
            Function::MacdLine | Function::MacdSignal | Function::MacdHist => {
                let fast = self.period(arg(0)?, function)?;
                let slow = self.period(arg(1)?, function)?;
                let signal = self.period(arg(2)?, function)?;
                if fast >= slow {
                    return Err(DslV2Error::new(
                        DslV2ErrorCode::InvalidArgument,
                        "MACD fast period must be shorter than the slow period",
                    )
                    .at(span));
                }
                match function {
                    Function::MacdLine => SeriesSpec::MacdLine(fast, slow, signal),
                    Function::MacdSignal => SeriesSpec::MacdSignal(fast, slow, signal),
                    _ => SeriesSpec::MacdHist(fast, slow, signal),
                }
            }
            Function::BollingerUpper | Function::BollingerMiddle | Function::BollingerLower => {
                let period = self.period(arg(0)?, function)?;
                let multiplier = self.multiplier(arg(1)?, function)?;
                match function {
                    Function::BollingerUpper => SeriesSpec::bollinger_upper(period, multiplier),
                    Function::BollingerMiddle => SeriesSpec::bollinger_middle(period, multiplier),
                    _ => SeriesSpec::bollinger_lower(period, multiplier),
                }
            }
            Function::Atr => SeriesSpec::Atr(self.period(arg(0)?, function)?),
            Function::Adx => SeriesSpec::Adx(self.period(arg(0)?, function)?),
            Function::DonchianUpper => SeriesSpec::DonchianUpper(self.period(arg(0)?, function)?),
            Function::DonchianLower => SeriesSpec::DonchianLower(self.period(arg(0)?, function)?),
            Function::KeltnerUpper | Function::KeltnerLower => {
                let period = self.period(arg(0)?, function)?;
                let multiplier = self.multiplier(arg(1)?, function)?;
                if function == Function::KeltnerUpper {
                    SeriesSpec::keltner_upper(period, multiplier)
                } else {
                    SeriesSpec::keltner_lower(period, multiplier)
                }
            }
            Function::Cmf => SeriesSpec::Cmf(self.period(arg(0)?, function)?),
            Function::Mfi => SeriesSpec::Mfi(self.period(arg(0)?, function)?),
            Function::Cci => SeriesSpec::Cci(self.period(arg(0)?, function)?),
            Function::StochK => SeriesSpec::StochK(
                self.period(arg(0)?, function)?,
                self.period(arg(1)?, function)?,
            ),
            Function::Vwap => SeriesSpec::Vwap,
            Function::Obv => SeriesSpec::Obv,
            Function::SupertrendDir => SeriesSpec::SupertrendDir,
            Function::IchimokuTenkan => SeriesSpec::IchimokuTenkan,
            Function::IchimokuKijun => SeriesSpec::IchimokuKijun,
            Function::CrossesAbove | Function::CrossesBelow | Function::Htf => {
                return Err(DslV2Error::new(
                    DslV2ErrorCode::InvalidArgument,
                    format!("`{}` is not a series function", function.as_str()),
                )
                .at(span));
            }
        };
        Ok(spec)
    }

    fn slot(&mut self, spec: SeriesSpec, scope: Scope, span: Span) -> Result<u16, DslV2Error> {
        let slots = match scope {
            Scope::Base => &mut self.series,
            Scope::Frame(frame) => {
                let Some(program) = self.frames.get_mut(usize::from(frame)) else {
                    return Err(DslV2Error::new(
                        DslV2ErrorCode::InvalidArgument,
                        "internal frame reference is out of range",
                    )
                    .at(span));
                };
                &mut program.series
            }
        };
        if let Some(position) = slots.iter().position(|candidate| *candidate == spec) {
            #[allow(clippy::cast_possible_truncation)] // bounded by MAX_SERIES
            return Ok(position as u16);
        }
        if slots.len() >= MAX_SERIES {
            return Err(DslV2Error::new(
                DslV2ErrorCode::TooManySeries,
                format!("a timeframe may use at most {MAX_SERIES} distinct series"),
            )
            .at(span));
        }
        slots.push(spec);
        #[allow(clippy::cast_possible_truncation)] // bounded by MAX_SERIES
        Ok((slots.len() - 1) as u16)
    }

    fn param_value(&self, name: &str, span: Span) -> Result<f64, DslV2Error> {
        self.params
            .get(name)
            .map(|param| param.default)
            .ok_or_else(|| {
                DslV2Error::new(
                    DslV2ErrorCode::MissingParam,
                    format!("parameter `${name}` is not declared under `params`"),
                )
                .at(span)
            })
    }

    fn constant(&self, expr: &Expr) -> Result<Option<f64>, DslV2Error> {
        match &expr.kind {
            ExprKind::Number(value) => Ok(Some(*value)),
            ExprKind::Param(name) => self.param_value(name, expr.span).map(Some),
            ExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => Ok(self.constant(operand)?.map(|value| -value)),
            _ => Ok(None),
        }
    }

    fn period(&self, expr: &Expr, function: Function) -> Result<u16, DslV2Error> {
        let Some(value) = self.constant(expr)? else {
            return Err(DslV2Error::new(
                DslV2ErrorCode::InvalidArgument,
                format!(
                    "`{}` needs a constant period (a number or a declared parameter)",
                    function.as_str()
                ),
            )
            .at(expr.span));
        };
        if !value.is_finite() {
            return Err(
                DslV2Error::new(DslV2ErrorCode::InvalidArgument, "period must be finite")
                    .at(expr.span),
            );
        }
        #[allow(clippy::float_cmp)] // an exact integer check is the point
        let integral = value.fract() == 0.0;
        if !integral {
            return Err(DslV2Error::new(
                DslV2ErrorCode::InvalidArgument,
                "period must be a whole number",
            )
            .at(expr.span));
        }
        if value < f64::from(MIN_PERIOD) || value > f64::from(MAX_PERIOD) {
            return Err(DslV2Error::new(
                DslV2ErrorCode::InvalidArgument,
                format!("period must be between {MIN_PERIOD} and {MAX_PERIOD}"),
            )
            .at(expr.span));
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        // value is a whole number in 1..=1000
        let period = value as u16;
        Ok(period)
    }

    fn multiplier(&self, expr: &Expr, function: Function) -> Result<f64, DslV2Error> {
        let Some(value) = self.constant(expr)? else {
            return Err(DslV2Error::new(
                DslV2ErrorCode::InvalidArgument,
                format!(
                    "`{}` needs a constant multiplier (a number or a declared parameter)",
                    function.as_str()
                ),
            )
            .at(expr.span));
        };
        if !value.is_finite() || value < MIN_MULTIPLIER || value > MAX_MULTIPLIER {
            return Err(DslV2Error::new(
                DslV2ErrorCode::InvalidArgument,
                format!("multiplier must be between {MIN_MULTIPLIER} and {MAX_MULTIPLIER}"),
            )
            .at(expr.span));
        }
        Ok(value)
    }
}

/// Returns the result type of a binary operator.
fn binary_result_type(op: BinaryOp) -> ValueType {
    match op {
        BinaryOp::And
        | BinaryOp::Or
        | BinaryOp::Gt
        | BinaryOp::Ge
        | BinaryOp::Lt
        | BinaryOp::Le
        | BinaryOp::Eq
        | BinaryOp::Ne => ValueType::Bool,
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => ValueType::Number,
    }
}

/// Requires a price column, the only allowed moving-average source.
fn price_source(expr: &Expr) -> Result<Column, DslV2Error> {
    match &expr.kind {
        ExprKind::Column(column) => Ok(*column),
        _ => Err(DslV2Error::new(
            DslV2ErrorCode::WrongType,
            "the first argument must be a price column (`open`, `high`, `low`, `close`, or `volume`)",
        )
        .at(expr.span)),
    }
}

fn is_zero(value: f64) -> bool {
    #[allow(clippy::float_cmp)] // a literal zero divisor is exactly zero
    let zero = value == 0.0;
    zero
}

/// Type-checks one expression without building a strategy.
///
/// Parameters are supplied as declared definitions; their defaults are the
/// values used. `timeframe` is required only when the expression uses
/// `htf(...)`.
///
/// # Errors
///
/// Returns the lexer's and parser's errors plus every typed-compilation error:
/// `unknown_identifier`, `unknown_function`, `wrong_type`, `arity_mismatch`,
/// `missing_param`, `unsupported_timeframe`, `invalid_argument`,
/// `division_by_zero`, `nested_htf`, or `missing_timeframe`.
pub fn check_expression(
    source: &str,
    params: &BTreeMap<String, DslV2ParamDef>,
    timeframe: Option<Timeframe>,
) -> Result<ValueType, DslV2Error> {
    let expr = parse_expression(source)?;
    let mut compiler = Compiler::new(params, timeframe);
    let mut code = Vec::new();
    compiler.compile_expr(&expr, Scope::Base, &mut code)
}
