//! The DSL v2 causal evaluator.
//!
//! [`DslV2Context`] computes every referenced series once, then evaluates the
//! compiled stack program for one bar at a time. It reads only
//! `candles[index]` and series values already aligned to `index`, so the
//! evaluator cannot see the future.
//!
//! Contract, matching DSL v1 where the semantics overlap:
//!
//! - bars before [`EVALUATION_WARMUP_BARS`] (25) and bars past the end are
//!   `HOLD`;
//! - the exit group is evaluated first: a hit is `SELL` even when entry
//!   conditions also hold; then a full entry hit is `BUY`; otherwise `HOLD`;
//! - a warm-up `None` propagates through comparisons and arithmetic as
//!   `None`, and a condition whose result is `None` counts as `false`
//!   (Kleene logic for `and`/`or`/`not`);
//! - `crosses_above`/`crosses_below` compare the value at `index` with the
//!   value at `index - 1`, so a cross needs two bars and is never true on the
//!   first evaluable bar unless the previous bar existed;
//! - `htf("4h", expr)` reads the latest higher-timeframe bar whose **close**
//!   (`open + duration`) is at or before the base bar's close. A higher bar
//!   still forming at the base bar's close is invisible.
//!
//! Multi-timeframe lookup is a binary search over the supplied higher-timeframe
//! candles, so evaluation is `O(log n)` per reference and bounded by the four
//! frames the compiler allows.

use std::collections::BTreeMap;

use ap_core::enums::Timeframe;
use ap_core::types::Candle;

use crate::dsl::eval::EVALUATION_WARMUP_BARS;
use crate::signal::StrategySignal;
use crate::snapshot::IndicatorSnapshot;

use super::ast::BinaryOp;
use super::compile::{GroupProgram, Instr, Program};
use super::error::{DslV2Error, DslV2ErrorCode};
use super::model::{DslV2Strategy, GroupKind};
use super::series::build_series;
use super::timeframe::{parse_timeframe, timeframe_label, timeframe_millis};

/// Higher-timeframe candles supplied by the caller.
///
/// The timeframe spelling must be one of `1m`, `5m`, `15m`, `1h`, `4h`, `1d`
/// and must be longer than the strategy's base timeframe. Candles must be in
/// ascending open-time order; the evaluator rejects an unordered slice rather
/// than silently producing a meaningless lookup.
#[derive(Debug, Clone, Copy)]
pub struct HtfCandles<'a> {
    /// Reference timeframe spelling.
    pub timeframe: &'a str,
    /// Closed higher-timeframe candles.
    pub candles: &'a [Candle],
}

/// A prepared evaluation context.
///
/// Build it once per (strategy, dataset) pair and call [`Self::signal`] for
/// each bar. The context owns the computed series, so per-bar evaluation does
/// no indicator work.
#[derive(Debug)]
pub struct DslV2Context<'a> {
    program: &'a Program,
    candles: &'a [Candle],
    base_timeframe: Option<Timeframe>,
    series: Vec<Vec<Option<f64>>>,
    frames: Vec<FrameData<'a>>,
}

/// One prepared higher-timeframe input.
#[derive(Debug)]
struct FrameData<'a> {
    timeframe: Timeframe,
    candles: &'a [Candle],
    series: Vec<Vec<Option<f64>>>,
}

impl<'a> DslV2Context<'a> {
    /// Builds the series plan for `strategy` over `candles`.
    ///
    /// `htf` must contain exactly the higher timeframes the strategy
    /// references, and nothing else. A strategy without `htf(...)` accepts an
    /// empty slice only.
    ///
    /// # Errors
    ///
    /// Returns `unsupported_timeframe` for an unknown spelling,
    /// `missing_timeframe` for a referenced frame with no data,
    /// `unexpected_timeframe` for data the strategy does not reference, and
    /// `invalid_argument` when higher-timeframe candles are not time-ordered.
    pub fn new(
        strategy: &'a DslV2Strategy,
        candles: &'a [Candle],
        snapshot: &IndicatorSnapshot,
        htf: &[HtfCandles<'a>],
    ) -> Result<Self, Vec<DslV2Error>> {
        let program = &strategy.program;
        let mut errors = Vec::new();
        let mut available: BTreeMap<Timeframe, &'a [Candle]> = BTreeMap::new();
        for input in htf {
            match parse_timeframe(input.timeframe) {
                Some(timeframe) => {
                    if available.insert(timeframe, input.candles).is_some() {
                        errors.push(DslV2Error::new(
                            DslV2ErrorCode::UnexpectedTimeframe,
                            format!(
                                "timeframe \"{}\" was supplied more than once",
                                input.timeframe
                            ),
                        ));
                    }
                }
                None => errors.push(DslV2Error::new(
                    DslV2ErrorCode::UnsupportedTimeframe,
                    format!(
                        "unsupported timeframe \"{}\"; use 1m, 5m, 15m, 1h, 4h, or 1d",
                        input.timeframe
                    ),
                )),
            }
        }

        let mut frames = Vec::with_capacity(program.frames.len());
        for frame in &program.frames {
            let Some(frame_candles) = available.remove(&frame.timeframe) else {
                errors.push(DslV2Error::new(
                    DslV2ErrorCode::MissingTimeframe,
                    format!(
                        "the strategy references timeframe \"{}\" but no candles were supplied",
                        timeframe_label(frame.timeframe)
                    ),
                ));
                continue;
            };
            if !ordered(frame_candles) {
                errors.push(DslV2Error::new(
                    DslV2ErrorCode::InvalidArgument,
                    format!(
                        "timeframe \"{}\" candles must be in ascending time order",
                        timeframe_label(frame.timeframe)
                    ),
                ));
                continue;
            }
            let frame_snapshot = IndicatorSnapshot::from_candles(frame_candles);
            let series = build_series(&frame.series, frame_candles, &frame_snapshot);
            frames.push(FrameData {
                timeframe: frame.timeframe,
                candles: frame_candles,
                series,
            });
        }
        for timeframe in available.keys() {
            errors.push(DslV2Error::new(
                DslV2ErrorCode::UnexpectedTimeframe,
                format!(
                    "timeframe \"{}\" was supplied but the strategy does not reference it",
                    timeframe_label(*timeframe)
                ),
            ));
        }
        if !errors.is_empty() {
            return Err(errors);
        }

        let series = build_series(&program.series, candles, snapshot);
        Ok(Self {
            program,
            candles,
            base_timeframe: strategy.timeframe,
            series,
            frames,
        })
    }

    /// Evaluates the strategy at one bar.
    ///
    /// An out-of-range index is `HOLD`, never a panic. The 25-bar warm-up is
    /// the same window DSL v1 uses, so a converted v1 strategy produces the
    /// same signal stream.
    #[must_use]
    pub fn signal(&self, index: usize) -> StrategySignal {
        if index < EVALUATION_WARMUP_BARS || index >= self.candles.len() {
            return StrategySignal::Hold;
        }
        if self.group_true(&self.program.exit, index) {
            return StrategySignal::Sell;
        }
        if self.group_true(&self.program.entry, index) {
            return StrategySignal::Buy;
        }
        StrategySignal::Hold
    }

    /// Number of bars the context covers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.candles.len()
    }

    /// Whether the context was built from an empty candle slice.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.candles.is_empty()
    }

    fn group_true(&self, group: &GroupProgram, index: usize) -> bool {
        match group.kind {
            GroupKind::All => group
                .conditions
                .iter()
                .all(|code| self.condition_true(code, index)),
            GroupKind::Any => group
                .conditions
                .iter()
                .any(|code| self.condition_true(code, index)),
        }
    }

    fn condition_true(&self, code: &[Instr], index: usize) -> bool {
        matches!(self.run(code, index, None), Value::Bool(Some(true)))
    }

    fn run(&self, code: &[Instr], index: usize, frame: Option<usize>) -> Value {
        let mut stack: Vec<Value> = Vec::with_capacity(code.len());
        for instruction in code {
            match instruction {
                Instr::Push(value) => stack.push(Value::Number(Some(*value))),
                Instr::PushBool(value) => stack.push(Value::Bool(Some(*value))),
                Instr::Load(slot) => {
                    let value = self.series_value(frame, usize::from(*slot), index);
                    stack.push(Value::Number(value));
                }
                Instr::Htf {
                    frame: frame_index,
                    program,
                } => {
                    let value =
                        self.htf_value(usize::from(*frame_index), usize::from(*program), index);
                    stack.push(Value::Number(value));
                }
                Instr::Binary(op) => {
                    let rhs = stack.pop().unwrap_or(Value::Bool(None));
                    let lhs = stack.pop().unwrap_or(Value::Bool(None));
                    stack.push(eval_binary(*op, lhs, rhs));
                }
                Instr::Unary(op) => {
                    let operand = stack.pop().unwrap_or(Value::Bool(None));
                    stack.push(match (op, operand) {
                        (super::ast::UnaryOp::Neg, Value::Number(value)) => {
                            Value::Number(value.map(|value| -value))
                        }
                        (super::ast::UnaryOp::Not, Value::Bool(value)) => {
                            Value::Bool(value.map(|value| !value))
                        }
                        _ => Value::Bool(None),
                    });
                }
                Instr::Cross { kind, lhs, rhs } => {
                    let value =
                        self.cross_value(*kind, usize::from(*lhs), usize::from(*rhs), index);
                    stack.push(Value::Bool(value));
                }
            }
        }
        stack.pop().unwrap_or(Value::Bool(None))
    }

    fn series_value(&self, frame: Option<usize>, slot: usize, index: usize) -> Option<f64> {
        let series = match frame {
            None => self.series.get(slot),
            Some(frame) => self
                .frames
                .get(frame)
                .and_then(|data| data.series.get(slot)),
        };
        series?.get(index).copied().flatten()
    }

    fn htf_value(&self, frame: usize, program: usize, index: usize) -> Option<f64> {
        let htf_index = self.htf_index(frame, index)?;
        let code = self.program.htf_programs.get(program)?;
        match self.run(&code.code, htf_index, Some(frame)) {
            Value::Number(value) => value,
            Value::Bool(_) => None,
        }
    }

    fn cross_value(
        &self,
        kind: super::compile::CrossKind,
        lhs: usize,
        rhs: usize,
        index: usize,
    ) -> Option<bool> {
        if index == 0 {
            return None;
        }
        let lhs_code = self.program.cross_programs.get(lhs)?;
        let rhs_code = self.program.cross_programs.get(rhs)?;
        let lhs_now = number_value(self.run(lhs_code, index, None))?;
        let rhs_now = number_value(self.run(rhs_code, index, None))?;
        let lhs_previous = number_value(self.run(lhs_code, index - 1, None))?;
        let rhs_previous = number_value(self.run(rhs_code, index - 1, None))?;
        match kind {
            super::compile::CrossKind::Above => {
                Some(lhs_now > rhs_now && lhs_previous <= rhs_previous)
            }
            super::compile::CrossKind::Below => {
                Some(lhs_now < rhs_now && lhs_previous >= rhs_previous)
            }
        }
    }

    /// Resolves the latest higher-timeframe bar that closed at or before the
    /// base bar's close.
    fn htf_index(&self, frame: usize, base_index: usize) -> Option<usize> {
        let base_timeframe = self.base_timeframe?;
        let base_duration = timeframe_millis(base_timeframe)?;
        let base_open = self.candles.get(base_index)?.time.as_millisecond();
        let base_close = base_open.checked_add(base_duration)?;
        let data = self.frames.get(frame)?;
        let duration = timeframe_millis(data.timeframe)?;
        let candles = data.candles;
        let mut low = 0_usize;
        let mut high = candles.len();
        while low < high {
            let middle = low + (high - low) / 2;
            let Some(candle) = candles.get(middle) else {
                break;
            };
            let close = candle.time.as_millisecond().checked_add(duration)?;
            if close <= base_close {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        if low == 0 { None } else { Some(low - 1) }
    }
}

/// Evaluates one strategy at one bar with no higher-timeframe data.
///
/// This convenience builds a fresh [`DslV2Context`] on every call, which
/// recomputes the indicator series. For a per-bar loop, build one context and
/// call [`DslV2Context::signal`] instead.
///
/// # Errors
///
/// Returns `missing_timeframe` when the strategy uses `htf(...)`; use
/// [`DslV2Context::new`] with [`HtfCandles`] in that case.
pub fn evaluate_dsl_v2_at_bar<'a>(
    strategy: &'a DslV2Strategy,
    candles: &'a [Candle],
    snapshot: &IndicatorSnapshot,
    index: usize,
) -> Result<StrategySignal, Vec<DslV2Error>> {
    let context = DslV2Context::new(strategy, candles, snapshot, &[])?;
    Ok(context.signal(index))
}

/// Runtime value on the evaluator stack.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Value {
    /// A number, or `None` during warm-up.
    Number(Option<f64>),
    /// A boolean, or `None` when an operand is unavailable.
    Bool(Option<bool>),
}

impl Value {
    fn number(self) -> Option<f64> {
        match self {
            Self::Number(value) => value,
            Self::Bool(_) => None,
        }
    }

    fn boolean(self) -> Option<bool> {
        match self {
            Self::Bool(value) => value,
            Self::Number(_) => None,
        }
    }
}

/// Extracts a number from a value, used by cross operands.
fn number_value(value: Value) -> Option<f64> {
    value.number()
}

/// Applies a binary operator with Kleene null propagation.
#[allow(clippy::float_cmp)] // exact comparisons are the language's semantics
fn eval_binary(op: BinaryOp, lhs: Value, rhs: Value) -> Value {
    match op {
        BinaryOp::And => Value::Bool(kleene_and(lhs.boolean(), rhs.boolean())),
        BinaryOp::Or => Value::Bool(kleene_or(lhs.boolean(), rhs.boolean())),
        BinaryOp::Gt | BinaryOp::Ge | BinaryOp::Lt | BinaryOp::Le => {
            let left = lhs.number();
            let right = rhs.number();
            let result = match (left, right) {
                (Some(left), Some(right)) => Some(match op {
                    BinaryOp::Gt => left > right,
                    BinaryOp::Ge => left >= right,
                    BinaryOp::Lt => left < right,
                    _ => left <= right,
                }),
                _ => None,
            };
            Value::Bool(result)
        }
        BinaryOp::Eq | BinaryOp::Ne => match (lhs, rhs) {
            (Value::Number(Some(left)), Value::Number(Some(right))) => {
                let equal = left == right;
                Value::Bool(Some(if op == BinaryOp::Eq { equal } else { !equal }))
            }
            (Value::Bool(Some(left)), Value::Bool(Some(right))) => {
                let equal = left == right;
                Value::Bool(Some(if op == BinaryOp::Eq { equal } else { !equal }))
            }
            _ => Value::Bool(None),
        },
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
            let left = lhs.number();
            let right = rhs.number();
            let result = match (left, right) {
                (Some(left), Some(right)) => {
                    if op == BinaryOp::Div && right == 0.0 {
                        None
                    } else {
                        Some(match op {
                            BinaryOp::Add => left + right,
                            BinaryOp::Sub => left - right,
                            BinaryOp::Mul => left * right,
                            _ => left / right,
                        })
                    }
                }
                _ => None,
            };
            Value::Number(result)
        }
    }
}

fn kleene_and(lhs: Option<bool>, rhs: Option<bool>) -> Option<bool> {
    match (lhs, rhs) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn kleene_or(lhs: Option<bool>, rhs: Option<bool>) -> Option<bool> {
    match (lhs, rhs) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

/// Whether candles are in ascending open-time order.
fn ordered(candles: &[Candle]) -> bool {
    candles
        .windows(2)
        .all(|pair| match (pair.first(), pair.get(1)) {
            (Some(first), Some(second)) => first.time <= second.time,
            _ => true,
        })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp)]

    use super::*;

    #[test]
    fn kleene_logic_keeps_known_values() {
        assert_eq!(kleene_and(Some(false), None), Some(false));
        assert_eq!(kleene_and(Some(true), None), None);
        assert_eq!(kleene_or(Some(true), None), Some(true));
        assert_eq!(kleene_or(Some(false), None), None);
    }

    #[test]
    fn binary_arithmetic_propagates_none() {
        assert_eq!(
            eval_binary(BinaryOp::Add, Value::Number(Some(1.0)), Value::Number(None)),
            Value::Number(None)
        );
        assert_eq!(
            eval_binary(
                BinaryOp::Div,
                Value::Number(Some(1.0)),
                Value::Number(Some(0.0))
            ),
            Value::Number(None)
        );
    }
}
