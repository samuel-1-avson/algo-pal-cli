//! The DSL v2 typed AST and the v1 predicate compatibility map.
//!
//! The AST is deliberately small: numbers, booleans, timeframe strings,
//! price columns, parameters, allowlisted function calls, one unary operator,
//! and binary operators. There is no variable assignment, no loop, no I/O, and
//! no call into arbitrary code, so an AST can only ever compute a number or a
//! boolean from the current bar and the strategy's declared parameters.
//!
//! [`v1_predicate_ast`] converts any of the 39 frozen DSL v1 predicates (and
//! the v1 numeric-comparison form) into exactly the AST the v2 parser builds,
//! which is what makes `parsed_v1 -> v2` signal-compatible. The explicit alias
//! map below is the single source of truth for that conversion.

use std::fmt::Write as _;

use super::error::{DslV2Error, DslV2ErrorCode, Span};
use crate::dsl::predicate::{is_valid_condition, normalize_condition};

/// One OHLCV price column or volume, read from the current bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Column {
    /// Opening price.
    Open,
    /// Highest price.
    High,
    /// Lowest price.
    Low,
    /// Closing price.
    Close,
    /// Traded volume.
    Volume,
}

impl Column {
    /// The stable lowercase name used in expressions.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::High => "high",
            Self::Low => "low",
            Self::Close => "close",
            Self::Volume => "volume",
        }
    }

    /// Resolves a bare column name.
    #[must_use]
    pub fn from_ident(name: &str) -> Option<Self> {
        match name {
            "open" => Some(Self::Open),
            "high" => Some(Self::High),
            "low" => Some(Self::Low),
            "close" => Some(Self::Close),
            "volume" => Some(Self::Volume),
            _ => None,
        }
    }
}

/// Allowlisted DSL v2 functions.
///
/// Every variant is pure and defined over the causal candle prefix. The
/// compiler maps each one onto a `SeriesSpec` with constant
/// parameters, so evaluation is a table lookup plus arithmetic rather than a
/// dynamic dispatch into user-named code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Function {
    /// Simple moving average over a price source.
    Sma,
    /// Exponential moving average over a price source.
    Ema,
    /// Weighted moving average over a price source.
    Wma,
    /// Hull moving average over a price source.
    Hma,
    /// Relative Strength Index over a price source.
    Rsi,
    /// MACD line (fast EMA minus slow EMA).
    MacdLine,
    /// Signal EMA of the MACD line.
    MacdSignal,
    /// MACD histogram (line minus signal).
    MacdHist,
    /// Upper Bollinger band over closes.
    BollingerUpper,
    /// Middle Bollinger band (the SMA).
    BollingerMiddle,
    /// Lower Bollinger band over closes.
    BollingerLower,
    /// Average True Range.
    Atr,
    /// Average Directional Index.
    Adx,
    /// Series-anchored VWAP.
    Vwap,
    /// Highest high of the trailing window.
    DonchianUpper,
    /// Lowest low of the trailing window.
    DonchianLower,
    /// Upper Keltner channel.
    KeltnerUpper,
    /// Lower Keltner channel.
    KeltnerLower,
    /// Chaikin Money Flow.
    Cmf,
    /// Money Flow Index.
    Mfi,
    /// On-Balance Volume.
    Obv,
    /// Commodity Channel Index.
    Cci,
    /// Stochastic `%K`.
    StochK,
    /// Rate of change over a price source.
    Roc,
    /// Supertrend direction as `1` for up and `-1` for down.
    SupertrendDir,
    /// Ichimoku conversion line.
    IchimokuTenkan,
    /// Ichimoku base line.
    IchimokuKijun,
    /// True when the first argument crossed above the second on this bar.
    CrossesAbove,
    /// True when the first argument crossed below the second on this bar.
    CrossesBelow,
    /// Evaluates a numeric expression on a higher timeframe.
    Htf,
}

impl Function {
    /// The stable lowercase function name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sma => "sma",
            Self::Ema => "ema",
            Self::Wma => "wma",
            Self::Hma => "hma",
            Self::Rsi => "rsi",
            Self::MacdLine => "macd_line",
            Self::MacdSignal => "macd_signal",
            Self::MacdHist => "macd_hist",
            Self::BollingerUpper => "bb_upper",
            Self::BollingerMiddle => "bb_middle",
            Self::BollingerLower => "bb_lower",
            Self::Atr => "atr",
            Self::Adx => "adx",
            Self::Vwap => "vwap",
            Self::DonchianUpper => "donchian_upper",
            Self::DonchianLower => "donchian_lower",
            Self::KeltnerUpper => "keltner_upper",
            Self::KeltnerLower => "keltner_lower",
            Self::Cmf => "cmf",
            Self::Mfi => "mfi",
            Self::Obv => "obv",
            Self::Cci => "cci",
            Self::StochK => "stoch_k",
            Self::Roc => "roc",
            Self::SupertrendDir => "supertrend_dir",
            Self::IchimokuTenkan => "ichimoku_tenkan",
            Self::IchimokuKijun => "ichimoku_kijun",
            Self::CrossesAbove => "crosses_above",
            Self::CrossesBelow => "crosses_below",
            Self::Htf => "htf",
        }
    }

    /// Resolves an allowlisted function name.
    #[must_use]
    pub fn from_ident(name: &str) -> Option<Self> {
        Some(match name {
            "sma" => Self::Sma,
            "ema" => Self::Ema,
            "wma" => Self::Wma,
            "hma" => Self::Hma,
            "rsi" => Self::Rsi,
            "macd_line" => Self::MacdLine,
            "macd_signal" => Self::MacdSignal,
            "macd_hist" => Self::MacdHist,
            "bb_upper" => Self::BollingerUpper,
            "bb_middle" => Self::BollingerMiddle,
            "bb_lower" => Self::BollingerLower,
            "atr" => Self::Atr,
            "adx" => Self::Adx,
            "vwap" => Self::Vwap,
            "donchian_upper" => Self::DonchianUpper,
            "donchian_lower" => Self::DonchianLower,
            "keltner_upper" => Self::KeltnerUpper,
            "keltner_lower" => Self::KeltnerLower,
            "cmf" => Self::Cmf,
            "mfi" => Self::Mfi,
            "obv" => Self::Obv,
            "cci" => Self::Cci,
            "stoch_k" => Self::StochK,
            "roc" => Self::Roc,
            "supertrend_dir" => Self::SupertrendDir,
            "ichimoku_tenkan" => Self::IchimokuTenkan,
            "ichimoku_kijun" => Self::IchimokuKijun,
            "crosses_above" => Self::CrossesAbove,
            "crosses_below" => Self::CrossesBelow,
            "htf" => Self::Htf,
            _ => return None,
        })
    }

    /// Inclusive `(minimum, maximum)` argument count.
    ///
    /// The compiler checks each argument's type separately; this table only
    /// fixes the shape so `ema(close)` reports `arity_mismatch` rather than a
    /// confusing type error.
    #[must_use]
    pub const fn arity(self) -> (usize, usize) {
        match self {
            Self::Sma
            | Self::Ema
            | Self::Wma
            | Self::Hma
            | Self::Rsi
            | Self::Roc
            | Self::BollingerUpper
            | Self::BollingerMiddle
            | Self::BollingerLower
            | Self::KeltnerUpper
            | Self::KeltnerLower
            | Self::StochK
            | Self::CrossesAbove
            | Self::CrossesBelow
            | Self::Htf => (2, 2),
            Self::MacdLine | Self::MacdSignal | Self::MacdHist => (3, 3),
            Self::Atr
            | Self::Adx
            | Self::DonchianUpper
            | Self::DonchianLower
            | Self::Cmf
            | Self::Mfi
            | Self::Cci => (1, 1),
            Self::Vwap
            | Self::Obv
            | Self::SupertrendDir
            | Self::IchimokuTenkan
            | Self::IchimokuKijun => (0, 0),
        }
    }
}

/// Binary operators, lowest precedence first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinaryOp {
    /// `or` / `||`
    Or,
    /// `and` / `&&`
    And,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `==`
    Eq,
    /// `!=`
    Ne,
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
}

impl BinaryOp {
    /// The operator's source spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Or => "or",
            Self::And => "and",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
        }
    }
}

/// Unary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnaryOp {
    /// Arithmetic negation.
    Neg,
    /// Logical negation.
    Not,
}

impl UnaryOp {
    /// The operator's source spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Neg => "-",
            Self::Not => "not",
        }
    }
}

/// The shape of an expression node.
#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    /// Numeric literal.
    Number(f64),
    /// Boolean literal.
    Bool(bool),
    /// Quoted timeframe text, only valid as the first argument of `htf`.
    Text(String),
    /// Price column for the current bar.
    Column(Column),
    /// Reference to a declared parameter, written `$name` or `param.name`.
    Param(String),
    /// Allowlisted function call.
    Call {
        /// Allowlisted function.
        function: Function,
        /// Arguments in source order.
        args: Vec<Expr>,
    },
    /// Unary operator application.
    Unary {
        /// Operator.
        op: UnaryOp,
        /// Operand.
        operand: Box<Expr>,
    },
    /// Binary operator application.
    Binary {
        /// Operator.
        op: BinaryOp,
        /// Left operand.
        lhs: Box<Expr>,
        /// Right operand.
        rhs: Box<Expr>,
    },
}

/// One typed AST node with its source span.
#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    /// Node shape.
    pub kind: ExprKind,
    /// Source location; [`Span::synthetic`] for programmatic nodes.
    pub span: Span,
}

impl Expr {
    /// Builds a node.
    #[must_use]
    pub const fn new(kind: ExprKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// A literal number.
    #[must_use]
    pub const fn number(value: f64) -> Self {
        Self::new(ExprKind::Number(value), Span::synthetic())
    }

    /// A literal boolean.
    #[must_use]
    pub const fn boolean(value: bool) -> Self {
        Self::new(ExprKind::Bool(value), Span::synthetic())
    }

    /// A column read.
    #[must_use]
    pub const fn column(column: Column) -> Self {
        Self::new(ExprKind::Column(column), Span::synthetic())
    }

    /// A function call with no span.
    #[must_use]
    pub fn call(function: Function, args: Vec<Self>) -> Self {
        Self::new(ExprKind::Call { function, args }, Span::synthetic())
    }

    /// A binary application with no span.
    #[must_use]
    pub fn binary(op: BinaryOp, lhs: Self, rhs: Self) -> Self {
        Self::new(
            ExprKind::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            Span::synthetic(),
        )
    }

    /// Wraps the node in logical negation with no span.
    #[must_use]
    pub fn negated(self) -> Self {
        Self::new(
            ExprKind::Unary {
                op: UnaryOp::Not,
                operand: Box::new(self),
            },
            Span::synthetic(),
        )
    }

    /// A compact S-expression that ignores spans.
    ///
    /// Two expressions are structurally equal exactly when their canonical
    /// strings are equal. This is what the compatibility tests compare; it is
    /// also useful in diagnostics.
    #[must_use]
    pub fn canonical(&self) -> String {
        let mut out = String::new();
        self.write_canonical(&mut out);
        out
    }

    fn write_canonical(&self, out: &mut String) {
        match &self.kind {
            ExprKind::Number(value) => {
                out.push_str("num:");
                let _ = write!(out, "{value}");
            }
            ExprKind::Bool(value) => {
                out.push_str(if *value { "bool:true" } else { "bool:false" });
            }
            ExprKind::Text(value) => {
                out.push_str("text:");
                out.push_str(value);
            }
            ExprKind::Column(column) => {
                out.push_str("col:");
                out.push_str(column.as_str());
            }
            ExprKind::Param(name) => {
                out.push_str("param:");
                out.push_str(name);
            }
            ExprKind::Call { function, args } => {
                out.push('(');
                out.push_str(function.as_str());
                for arg in args {
                    out.push(' ');
                    arg.write_canonical(out);
                }
                out.push(')');
            }
            ExprKind::Unary { op, operand } => {
                out.push('(');
                out.push_str(op.as_str());
                out.push(' ');
                operand.write_canonical(out);
                out.push(')');
            }
            ExprKind::Binary { op, lhs, rhs } => {
                out.push('(');
                out.push_str(op.as_str());
                out.push(' ');
                lhs.write_canonical(out);
                out.push(' ');
                rhs.write_canonical(out);
                out.push(')');
            }
        }
    }
}

/// Resolves a bare identifier that is a column, an indicator alias, or a
/// frozen v1 boolean predicate.
#[must_use]
#[allow(clippy::too_many_lines)] // one arm per frozen alias is the clearest form
pub fn bare_expr(name: &str) -> Option<ExprKind> {
    if let Some(column) = Column::from_ident(name) {
        return Some(ExprKind::Column(column));
    }
    let kind = match name {
        "ema_20" => ExprKind::Call {
            function: Function::Ema,
            args: vec![Expr::column(Column::Close), Expr::number(20.0)],
        },
        "ema_50" => ExprKind::Call {
            function: Function::Ema,
            args: vec![Expr::column(Column::Close), Expr::number(50.0)],
        },
        "hma_20" => ExprKind::Call {
            function: Function::Hma,
            args: vec![Expr::column(Column::Close), Expr::number(20.0)],
        },
        "vwap" => ExprKind::Call {
            function: Function::Vwap,
            args: Vec::new(),
        },
        "bb_lower" => ExprKind::Call {
            function: Function::BollingerLower,
            args: vec![Expr::number(20.0), Expr::number(2.0)],
        },
        "bb_upper" => ExprKind::Call {
            function: Function::BollingerUpper,
            args: vec![Expr::number(20.0), Expr::number(2.0)],
        },
        "keltner_lower" => ExprKind::Call {
            function: Function::KeltnerLower,
            args: vec![Expr::number(20.0), Expr::number(2.0)],
        },
        "keltner_upper" => ExprKind::Call {
            function: Function::KeltnerUpper,
            args: vec![Expr::number(20.0), Expr::number(2.0)],
        },
        "macd_hist" => ExprKind::Call {
            function: Function::MacdHist,
            args: vec![Expr::number(12.0), Expr::number(26.0), Expr::number(9.0)],
        },
        "rsi_14" => ExprKind::Call {
            function: Function::Rsi,
            args: vec![Expr::column(Column::Close), Expr::number(14.0)],
        },
        "stoch_k" => ExprKind::Call {
            function: Function::StochK,
            args: vec![Expr::number(14.0), Expr::number(3.0)],
        },
        "adx_14" => ExprKind::Call {
            function: Function::Adx,
            args: vec![Expr::number(14.0)],
        },
        "cci_20" => ExprKind::Call {
            function: Function::Cci,
            args: vec![Expr::number(20.0)],
        },
        "cmf_20" => ExprKind::Call {
            function: Function::Cmf,
            args: vec![Expr::number(20.0)],
        },
        "mfi_14" => ExprKind::Call {
            function: Function::Mfi,
            args: vec![Expr::number(14.0)],
        },
        "roc_12" => ExprKind::Call {
            function: Function::Roc,
            args: vec![Expr::column(Column::Close), Expr::number(12.0)],
        },
        "ichimoku_tenkan" => ExprKind::Call {
            function: Function::IchimokuTenkan,
            args: Vec::new(),
        },
        "ichimoku_kijun" => ExprKind::Call {
            function: Function::IchimokuKijun,
            args: Vec::new(),
        },
        "supertrend_up" => ExprKind::Binary {
            op: BinaryOp::Gt,
            lhs: Box::new(Expr::call(Function::SupertrendDir, Vec::new())),
            rhs: Box::new(Expr::number(0.0)),
        },
        "supertrend_down" => ExprKind::Binary {
            op: BinaryOp::Lt,
            lhs: Box::new(Expr::call(Function::SupertrendDir, Vec::new())),
            rhs: Box::new(Expr::number(0.0)),
        },
        "ichimoku_bullish" => ExprKind::Binary {
            op: BinaryOp::Gt,
            lhs: Box::new(Expr::call(Function::IchimokuTenkan, Vec::new())),
            rhs: Box::new(Expr::call(Function::IchimokuKijun, Vec::new())),
        },
        "ichimoku_bearish" => ExprKind::Binary {
            op: BinaryOp::Lt,
            lhs: Box::new(Expr::call(Function::IchimokuTenkan, Vec::new())),
            rhs: Box::new(Expr::call(Function::IchimokuKijun, Vec::new())),
        },
        "volume_above_avg" => ExprKind::Binary {
            op: BinaryOp::Gt,
            lhs: Box::new(Expr::column(Column::Volume)),
            rhs: Box::new(Expr::call(
                Function::Sma,
                vec![Expr::column(Column::Volume), Expr::number(20.0)],
            )),
        },
        _ => return None,
    };
    Some(kind)
}

/// Converts a DSL v1 condition into its v2 AST.
///
/// The input is normalized exactly as `parseAndValidateYamlStrategy` does
/// (trimmed, lowercased, whitespace collapsed). A condition outside the v1
/// allowlist is rejected with [`DslV2ErrorCode::UnknownIdentifier`], so this
/// function cannot turn arbitrary text into a program.
///
/// # Errors
///
/// Returns `unknown_identifier` for text that is not a v1 predicate or v1
/// numeric comparison, and a parse error if a valid numeric comparison cannot
/// be tokenized (which cannot happen for the frozen grammar).
pub fn v1_predicate_ast(predicate: &str) -> Result<Expr, DslV2Error> {
    let normalized = normalize_condition(predicate);
    if !is_valid_condition(&normalized) {
        return Err(DslV2Error::new(
            DslV2ErrorCode::UnknownIdentifier,
            format!("`{predicate}` is not a DSL v1 predicate or numeric comparison"),
        ));
    }
    if let Some(expr) = named_v1_predicate(&normalized) {
        return Ok(expr);
    }
    super::parser::parse_expression(&normalized)
}

/// Maps a normalized v1 condition through the alias table.
///
/// Every frozen predicate has the form `lhs op rhs` except
/// `volume_above_avg`, which is handled by [`bare_expr`]. The right-hand side
/// is either another alias or a decimal literal.
fn named_v1_predicate(normalized: &str) -> Option<Expr> {
    if let Some(kind) = bare_expr(normalized) {
        return Some(Expr::new(kind, Span::synthetic()));
    }
    let mut parts = normalized.split(' ');
    let lhs_name = parts.next()?;
    let op_name = parts.next()?;
    let rhs_name = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let lhs_kind = bare_expr(lhs_name)?;
    let lhs = Expr::new(lhs_kind, Span::synthetic());
    let rhs = if let Some(kind) = bare_expr(rhs_name) {
        Expr::new(kind, Span::synthetic())
    } else {
        let value = rhs_name.parse::<f64>().ok()?;
        Expr::number(value)
    };
    let op = match op_name {
        ">" => BinaryOp::Gt,
        ">=" => BinaryOp::Ge,
        "<" => BinaryOp::Lt,
        "<=" => BinaryOp::Le,
        _ => return None,
    };
    Some(Expr::binary(op, lhs, rhs))
}

/// Wraps an expression in logical negation, used by tests and adapters.
#[must_use]
pub fn not(expr: Expr) -> Expr {
    expr.negated()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn canonical_is_span_insensitive() {
        let a = Expr::new(ExprKind::Number(20.0), Span::new(1, 3, 1, 2));
        let b = Expr::number(20.0);
        assert_eq!(a.canonical(), b.canonical());
        assert_eq!(a.canonical(), "num:20");
    }

    #[test]
    fn aliases_are_structural() {
        let alias = Expr::new(bare_expr("ema_20").unwrap(), Span::synthetic());
        let explicit = Expr::call(
            Function::Ema,
            vec![Expr::column(Column::Close), Expr::number(20.0)],
        );
        assert_eq!(alias.canonical(), explicit.canonical());
    }
}
