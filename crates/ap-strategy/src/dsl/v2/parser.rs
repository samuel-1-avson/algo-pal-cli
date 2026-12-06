//! The DSL v2 expression parser.
//!
//! Grammar (lowest to highest precedence):
//!
//! ```text
//! expression := or
//! or         := and ( ("or" | "||") and )*
//! and        := unary_not ( ("and" | "&&") unary_not )*
//! unary_not  := ("not" | "!") unary_not | comparison
//! comparison := additive ( (">" | ">=" | "<" | "<=" | "==" | "!=") additive )?
//! additive   := multiplicative ( ("+" | "-") multiplicative )*
//! multiplicative := unary ( ("*" | "/") unary )*
//! unary      := "-" unary | primary
//! primary    := number | string | "true" | "false"
//!             | "(" expression ")"
//!             | ident "(" arguments? ")"
//!             | ident
//! ```
//!
//! Comparisons do not chain: `a < b < c` is a parse error rather than a
//! surprising `(a < b) < c`. The parser carries an explicit depth counter and
//! fails with [`DslV2ErrorCode::NestingTooDeep`] beyond
//! [`super::MAX_EXPR_DEPTH`], so a pathological parenthesis tower never reaches
//! the stack limit.

use super::ast::{BinaryOp, Expr, ExprKind, Function, UnaryOp, bare_expr};
use super::error::{DslV2Error, DslV2ErrorCode, Span};
use super::lexer::{MAX_EXPR_DEPTH, Token, TokenKind, tokenize};

/// Parses one expression into a span-annotated AST.
///
/// This performs syntax only. Unknown identifiers, arity, and types are
/// rejected by [`super::check_expression`] or by compiling a strategy, which
/// keeps parsing usable for editor diagnostics before parameters are known.
///
/// # Errors
///
/// Returns the lexer's errors plus `nesting_too_deep`,
/// `parse_unexpected_token`, `parse_unclosed_delimiter`, or
/// `parse_trailing_tokens`. No input panics.
pub fn parse_expression(source: &str) -> Result<Expr, DslV2Error> {
    let tokens = tokenize(source)?;
    let mut parser = Parser::new(&tokens);
    let expr = parser.parse_or(0)?;
    if matches!(parser.peek_kind(), Some(TokenKind::End)) {
        Ok(expr)
    } else {
        Err(DslV2Error::new(
            DslV2ErrorCode::ParseTrailingTokens,
            format!(
                "unexpected {} after a complete expression",
                parser.describe_current()
            ),
        )
        .at(parser.current_span()))
    }
}

/// Recursive-descent parser over a token slice.
struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self { tokens, pos: 0 }
    }

    fn peek_kind(&self) -> Option<&TokenKind> {
        self.tokens.get(self.pos).map(|token| &token.kind)
    }

    fn peek_after_kind(&self) -> Option<&TokenKind> {
        self.tokens.get(self.pos + 1).map(|token| &token.kind)
    }

    fn current_span(&self) -> Span {
        self.tokens
            .get(self.pos)
            .map_or_else(Span::synthetic, |token| token.span)
    }

    fn bump(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.pos).cloned();
        if token.is_some() {
            self.pos += 1;
        }
        token
    }

    fn describe_current(&self) -> String {
        self.peek_kind()
            .map_or_else(|| "end of expression".to_owned(), TokenKind::describe)
    }

    fn ensure_depth(&self, depth: u32) -> Result<(), DslV2Error> {
        if depth > MAX_EXPR_DEPTH {
            return Err(DslV2Error::new(
                DslV2ErrorCode::NestingTooDeep,
                format!("expression nests deeper than {MAX_EXPR_DEPTH} levels"),
            )
            .at(self.current_span()));
        }
        Ok(())
    }

    fn unexpected(&self) -> DslV2Error {
        DslV2Error::new(
            DslV2ErrorCode::ParseUnexpectedToken,
            format!("unexpected {}", self.describe_current()),
        )
        .at(self.current_span())
    }

    fn parse_or(&mut self, depth: u32) -> Result<Expr, DslV2Error> {
        self.ensure_depth(depth)?;
        let mut lhs = self.parse_and(depth)?;
        while matches!(self.peek_kind(), Some(TokenKind::Or | TokenKind::OrOr)) {
            self.bump();
            let rhs = self.parse_and(depth)?;
            lhs = join_binary(BinaryOp::Or, lhs, rhs);
        }
        Ok(lhs)
    }

    fn parse_and(&mut self, depth: u32) -> Result<Expr, DslV2Error> {
        let mut lhs = self.parse_not(depth)?;
        while matches!(self.peek_kind(), Some(TokenKind::And | TokenKind::AndAnd)) {
            self.bump();
            let rhs = self.parse_not(depth)?;
            lhs = join_binary(BinaryOp::And, lhs, rhs);
        }
        Ok(lhs)
    }

    fn parse_not(&mut self, depth: u32) -> Result<Expr, DslV2Error> {
        self.ensure_depth(depth)?;
        if matches!(self.peek_kind(), Some(TokenKind::Not | TokenKind::Bang)) {
            let Some(operator) = self.bump() else {
                return Err(self.unexpected());
            };
            let operand = self.parse_not(depth + 1)?;
            let span = operator.span.joined(operand.span);
            return Ok(Expr::new(
                ExprKind::Unary {
                    op: UnaryOp::Not,
                    operand: Box::new(operand),
                },
                span,
            ));
        }
        self.parse_comparison(depth)
    }

    fn parse_comparison(&mut self, depth: u32) -> Result<Expr, DslV2Error> {
        let lhs = self.parse_additive(depth)?;
        let Some(op) = comparison_op(self.peek_kind()) else {
            return Ok(lhs);
        };
        self.bump();
        let rhs = self.parse_additive(depth)?;
        if comparison_op(self.peek_kind()).is_some() {
            return Err(DslV2Error::new(
                DslV2ErrorCode::ParseUnexpectedToken,
                "comparisons cannot be chained; add parentheses",
            )
            .at(self.current_span()));
        }
        Ok(join_binary(op, lhs, rhs))
    }

    fn parse_additive(&mut self, depth: u32) -> Result<Expr, DslV2Error> {
        let mut lhs = self.parse_multiplicative(depth)?;
        while matches!(self.peek_kind(), Some(TokenKind::Plus | TokenKind::Minus)) {
            let op = if matches!(self.peek_kind(), Some(TokenKind::Plus)) {
                BinaryOp::Add
            } else {
                BinaryOp::Sub
            };
            self.bump();
            let rhs = self.parse_multiplicative(depth)?;
            lhs = join_binary(op, lhs, rhs);
        }
        Ok(lhs)
    }

    fn parse_multiplicative(&mut self, depth: u32) -> Result<Expr, DslV2Error> {
        let mut lhs = self.parse_unary(depth)?;
        while matches!(self.peek_kind(), Some(TokenKind::Star | TokenKind::Slash)) {
            let op = if matches!(self.peek_kind(), Some(TokenKind::Star)) {
                BinaryOp::Mul
            } else {
                BinaryOp::Div
            };
            self.bump();
            let rhs = self.parse_unary(depth)?;
            lhs = join_binary(op, lhs, rhs);
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self, depth: u32) -> Result<Expr, DslV2Error> {
        self.ensure_depth(depth)?;
        if matches!(self.peek_kind(), Some(TokenKind::Minus)) {
            let Some(operator) = self.bump() else {
                return Err(self.unexpected());
            };
            // Fold `-<literal>` into a negative literal so the AST is
            // identical to `Expr::number(-n)`; the v1 compatibility map relies
            // on this for `cci_20 < -100`.
            if let Some(TokenKind::Number(value)) = self.peek_kind().cloned() {
                let Some(literal) = self.bump() else {
                    return Err(self.unexpected());
                };
                return Ok(Expr::new(
                    ExprKind::Number(-value),
                    operator.span.joined(literal.span),
                ));
            }
            let operand = self.parse_unary(depth + 1)?;
            let span = operator.span.joined(operand.span);
            return Ok(Expr::new(
                ExprKind::Unary {
                    op: UnaryOp::Neg,
                    operand: Box::new(operand),
                },
                span,
            ));
        }
        self.parse_primary(depth)
    }

    fn parse_primary(&mut self, depth: u32) -> Result<Expr, DslV2Error> {
        self.ensure_depth(depth)?;
        let Some(kind) = self.peek_kind().cloned() else {
            return Err(self.unexpected());
        };
        match kind {
            TokenKind::Number(value) => {
                let Some(token) = self.bump() else {
                    return Err(self.unexpected());
                };
                Ok(Expr::new(ExprKind::Number(value), token.span))
            }
            TokenKind::Text(value) => {
                let Some(token) = self.bump() else {
                    return Err(self.unexpected());
                };
                Ok(Expr::new(ExprKind::Text(value), token.span))
            }
            TokenKind::True => {
                let Some(token) = self.bump() else {
                    return Err(self.unexpected());
                };
                Ok(Expr::new(ExprKind::Bool(true), token.span))
            }
            TokenKind::False => {
                let Some(token) = self.bump() else {
                    return Err(self.unexpected());
                };
                Ok(Expr::new(ExprKind::Bool(false), token.span))
            }
            TokenKind::Ident(name) => {
                if matches!(self.peek_after_kind(), Some(TokenKind::LParen)) {
                    return self.parse_call(&name, depth);
                }
                if name == "param" && matches!(self.peek_after_kind(), Some(TokenKind::Dot)) {
                    return self.parse_param();
                }
                let Some(token) = self.bump() else {
                    return Err(self.unexpected());
                };
                match bare_expr(&name) {
                    Some(kind) => Ok(Expr::new(kind, token.span)),
                    None => Err(DslV2Error::new(
                        DslV2ErrorCode::UnknownIdentifier,
                        format!("unknown identifier `{name}`"),
                    )
                    .at(token.span)),
                }
            }
            TokenKind::Dollar => {
                let Some(dollar) = self.bump() else {
                    return Err(self.unexpected());
                };
                let Some(TokenKind::Ident(name)) = self.peek_kind().cloned() else {
                    return Err(DslV2Error::new(
                        DslV2ErrorCode::ParseUnexpectedToken,
                        "`$` must be followed by a parameter name",
                    )
                    .at(self.current_span()));
                };
                let Some(name_token) = self.bump() else {
                    return Err(self.unexpected());
                };
                Ok(Expr::new(
                    ExprKind::Param(name),
                    dollar.span.joined(name_token.span),
                ))
            }
            TokenKind::LParen => {
                let Some(open) = self.bump() else {
                    return Err(self.unexpected());
                };
                let inner = self.parse_or(depth + 1)?;
                if !matches!(self.peek_kind(), Some(TokenKind::RParen)) {
                    return Err(DslV2Error::new(
                        DslV2ErrorCode::ParseUnclosedDelimiter,
                        "missing `)`",
                    )
                    .at(self.current_span()));
                }
                let Some(close) = self.bump() else {
                    return Err(self.unexpected());
                };
                Ok(Expr::new(inner.kind, open.span.joined(close.span)))
            }
            _ => Err(self.unexpected()),
        }
    }

    fn parse_param(&mut self) -> Result<Expr, DslV2Error> {
        let Some(keyword) = self.bump() else {
            return Err(self.unexpected());
        };
        self.bump();
        let Some(TokenKind::Ident(name)) = self.peek_kind().cloned() else {
            return Err(DslV2Error::new(
                DslV2ErrorCode::ParseUnexpectedToken,
                "`param.` must be followed by a parameter name",
            )
            .at(self.current_span()));
        };
        let Some(name_token) = self.bump() else {
            return Err(self.unexpected());
        };
        Ok(Expr::new(
            ExprKind::Param(name),
            keyword.span.joined(name_token.span),
        ))
    }

    fn parse_call(&mut self, name: &str, depth: u32) -> Result<Expr, DslV2Error> {
        let Some(name_token) = self.bump() else {
            return Err(self.unexpected());
        };
        let Some(function) = Function::from_ident(name) else {
            return Err(DslV2Error::new(
                DslV2ErrorCode::UnknownFunction,
                format!("unknown function `{name}`"),
            )
            .at(name_token.span));
        };
        let Some(open) = self.bump() else {
            return Err(self.unexpected());
        };
        let mut args = Vec::new();
        if !matches!(self.peek_kind(), Some(TokenKind::RParen)) {
            loop {
                args.push(self.parse_or(depth + 1)?);
                if matches!(self.peek_kind(), Some(TokenKind::Comma)) {
                    self.bump();
                    continue;
                }
                break;
            }
        }
        if !matches!(self.peek_kind(), Some(TokenKind::RParen)) {
            return Err(DslV2Error::new(
                DslV2ErrorCode::ParseUnclosedDelimiter,
                format!("missing `)` after arguments to `{name}`"),
            )
            .at(self.current_span()));
        }
        let Some(close) = self.bump() else {
            return Err(self.unexpected());
        };
        let span = name_token.span.joined(close.span).joined(open.span);
        Ok(Expr::new(ExprKind::Call { function, args }, span))
    }
}

/// Builds a binary node whose span covers both operands.
fn join_binary(op: BinaryOp, lhs: Expr, rhs: Expr) -> Expr {
    let span = lhs.span.joined(rhs.span);
    Expr::new(
        ExprKind::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
        span,
    )
}

fn comparison_op(kind: Option<&TokenKind>) -> Option<BinaryOp> {
    Some(match kind? {
        TokenKind::Gt => BinaryOp::Gt,
        TokenKind::Ge => BinaryOp::Ge,
        TokenKind::Lt => BinaryOp::Lt,
        TokenKind::Le => BinaryOp::Le,
        TokenKind::EqEq => BinaryOp::Eq,
        TokenKind::NotEq => BinaryOp::Ne,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn precedence_is_or_then_and_then_not() {
        let expr = parse_expression("close > open or rsi_14 > 50 and not close < low").unwrap();
        assert_eq!(
            expr.canonical(),
            "(or (> col:close col:open) (and (> (rsi col:close num:14) num:50) (not (< col:close col:low))))"
        );
    }

    #[test]
    fn arithmetic_binds_tighter_than_comparison() {
        let expr = parse_expression("1 + 2 * 3 > 5").unwrap();
        assert_eq!(expr.canonical(), "(> (+ num:1 (* num:2 num:3)) num:5)");
    }

    #[test]
    fn parentheses_override_precedence() {
        let expr = parse_expression("(1 + 2) * 3 > 5").unwrap();
        assert_eq!(expr.canonical(), "(> (* (+ num:1 num:2) num:3) num:5)");
    }

    #[test]
    fn negative_literals_fold() {
        let expr = parse_expression("cci_20 < -100").unwrap();
        assert_eq!(expr.canonical(), "(< (cci num:20) num:-100)");
    }

    #[test]
    fn chained_comparisons_are_rejected() {
        let error = parse_expression("1 < 2 < 3").unwrap_err();
        assert_eq!(error.code, DslV2ErrorCode::ParseUnexpectedToken);
    }

    #[test]
    fn deeply_nested_input_is_bounded() {
        let deep = format!("{}1{}", "(".repeat(200), ")".repeat(200));
        let error = parse_expression(&deep).unwrap_err();
        assert!(
            matches!(
                error.code,
                DslV2ErrorCode::NestingTooDeep | DslV2ErrorCode::TokenLimitExceeded
            ),
            "{:?}",
            error.code
        );

        let nots = format!("{}true", "not ".repeat(200));
        let error = parse_expression(&nots).unwrap_err();
        assert!(
            matches!(
                error.code,
                DslV2ErrorCode::NestingTooDeep | DslV2ErrorCode::TokenLimitExceeded
            ),
            "{:?}",
            error.code
        );
    }

    #[test]
    fn token_limit_is_enforced() {
        let long = format!("{}1", "1 + ".repeat(300));
        let error = parse_expression(&long).unwrap_err();
        assert_eq!(error.code, DslV2ErrorCode::TokenLimitExceeded);
    }

    #[test]
    fn malformed_inputs_do_not_panic() {
        for source in [
            "",
            " ",
            "(",
            ")",
            "1 +",
            "ema(close,",
            "1 2",
            "rsi_14 @ 5",
            "1..2",
        ] {
            let _ = parse_expression(source);
        }
    }
}
