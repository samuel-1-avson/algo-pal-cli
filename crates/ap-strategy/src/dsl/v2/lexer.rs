//! The DSL v2 expression lexer.
//!
//! The lexer is a pure byte/char scanner over one expression string. It has no
//! access to files, the environment, the clock, or the YAML document, and it
//! stops with [`DslV2ErrorCode::TokenLimitExceeded`] once
//! [`super::MAX_EXPR_TOKENS`] tokens have been produced, so hostile input is
//! bounded before the parser allocates an AST.

use super::error::{DslV2Error, DslV2ErrorCode, Span};

/// Longest single expression, in bytes.
pub const MAX_EXPRESSION_BYTES: usize = 4_096;

/// Maximum tokens in one expression, including the terminating `End` token.
pub const MAX_EXPR_TOKENS: usize = 512;

/// Maximum expression nesting depth (parentheses, unary operators, calls).
pub const MAX_EXPR_DEPTH: u32 = 32;

/// Longest identifier accepted, in bytes.
const MAX_IDENT_BYTES: usize = 64;

/// Longest quoted string accepted, in bytes.
const MAX_STRING_BYTES: usize = 64;

/// One lexical token.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    /// Decimal number literal.
    Number(f64),
    /// Identifier or keyword spelling, lowercased keywords included.
    Ident(String),
    /// Double-quoted string literal.
    Text(String),
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `,`
    Comma,
    /// `.`
    Dot,
    /// `$`
    Dollar,
    /// `+`
    Plus,
    /// `-`
    Minus,
    /// `*`
    Star,
    /// `/`
    Slash,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `==`
    EqEq,
    /// `!=`
    NotEq,
    /// `&&`
    AndAnd,
    /// `||`
    OrOr,
    /// `!`
    Bang,
    /// `and`
    And,
    /// `or`
    Or,
    /// `not`
    Not,
    /// `true`
    True,
    /// `false`
    False,
    /// End of input.
    End,
}

impl TokenKind {
    /// A short human description used in parser errors.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Number(value) => format!("number `{value}`"),
            Self::Ident(name) => format!("identifier `{name}`"),
            Self::Text(value) => format!("string \"{value}\""),
            Self::LParen => "`(`".to_owned(),
            Self::RParen => "`)`".to_owned(),
            Self::Comma => "`,`".to_owned(),
            Self::Dot => "`.`".to_owned(),
            Self::Dollar => "`$`".to_owned(),
            Self::Plus => "`+`".to_owned(),
            Self::Minus => "`-`".to_owned(),
            Self::Star => "`*`".to_owned(),
            Self::Slash => "`/`".to_owned(),
            Self::Gt => "`>`".to_owned(),
            Self::Ge => "`>=`".to_owned(),
            Self::Lt => "`<`".to_owned(),
            Self::Le => "`<=`".to_owned(),
            Self::EqEq => "`==`".to_owned(),
            Self::NotEq => "`!=`".to_owned(),
            Self::AndAnd => "`&&`".to_owned(),
            Self::OrOr => "`||`".to_owned(),
            Self::Bang => "`!`".to_owned(),
            Self::And => "`and`".to_owned(),
            Self::Or => "`or`".to_owned(),
            Self::Not => "`not`".to_owned(),
            Self::True => "`true`".to_owned(),
            Self::False => "`false`".to_owned(),
            Self::End => "end of expression".to_owned(),
        }
    }
}

/// One token with its source span.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    /// Token payload.
    pub kind: TokenKind,
    /// Source location.
    pub span: Span,
}

/// Tokenizes one expression, enforcing source and token limits.
///
/// # Errors
///
/// Returns `source_empty`, `source_too_large`, `lex_unexpected_character`,
/// `lex_unterminated_string`, `lex_unsupported_escape`, `invalid_number`, or
/// `token_limit_exceeded`; no input panics.
pub fn tokenize(source: &str) -> Result<Vec<Token>, DslV2Error> {
    if source.trim().is_empty() {
        return Err(DslV2Error::new(
            DslV2ErrorCode::SourceEmpty,
            "expression is empty",
        ));
    }
    if source.len() > MAX_EXPRESSION_BYTES {
        return Err(DslV2Error::new(
            DslV2ErrorCode::SourceTooLarge,
            format!(
                "expression is {} bytes; the maximum is {MAX_EXPRESSION_BYTES}",
                source.len()
            ),
        ));
    }
    let mut lexer = Lexer::new(source);
    let mut tokens = Vec::new();
    loop {
        let token = lexer.next_token()?;
        let done = matches!(token.kind, TokenKind::End);
        if tokens.len() >= MAX_EXPR_TOKENS {
            return Err(DslV2Error::new(
                DslV2ErrorCode::TokenLimitExceeded,
                format!("expression exceeds the {MAX_EXPR_TOKENS}-token limit"),
            )
            .at(token.span));
        }
        tokens.push(token);
        if done {
            return Ok(tokens);
        }
    }
}

/// Stateful scanner.
struct Lexer<'a> {
    source: &'a str,
    pos: usize,
    line: u32,
    column: u32,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            pos: 0,
            line: 1,
            column: 1,
        }
    }

    fn peek(&self) -> Option<char> {
        self.source.get(self.pos..)?.chars().next()
    }

    fn peek_second(&self) -> Option<char> {
        let mut chars = self.source.get(self.pos..)?.chars();
        chars.next()?;
        chars.next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(ch)
    }

    fn span(&self, start: usize, line: u32, column: u32) -> Span {
        Span::new(start, self.pos, line, column)
    }

    fn error(code: DslV2ErrorCode, message: impl Into<String>, span: Span) -> DslV2Error {
        DslV2Error::new(code, message).at(span)
    }

    fn skip_whitespace(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
    }

    #[allow(clippy::too_many_lines)] // a single scanner loop keeps spans consistent
    fn next_token(&mut self) -> Result<Token, DslV2Error> {
        self.skip_whitespace();
        let start = self.pos;
        let line = self.line;
        let column = self.column;
        let Some(ch) = self.peek() else {
            return Ok(Token {
                kind: TokenKind::End,
                span: self.span(start, line, column),
            });
        };
        let kind = match ch {
            '(' => {
                self.bump();
                TokenKind::LParen
            }
            ')' => {
                self.bump();
                TokenKind::RParen
            }
            ',' => {
                self.bump();
                TokenKind::Comma
            }
            '.' => {
                self.bump();
                TokenKind::Dot
            }
            '$' => {
                self.bump();
                TokenKind::Dollar
            }
            '+' => {
                self.bump();
                TokenKind::Plus
            }
            '-' => {
                self.bump();
                TokenKind::Minus
            }
            '*' => {
                self.bump();
                TokenKind::Star
            }
            '/' => {
                self.bump();
                TokenKind::Slash
            }
            '>' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    TokenKind::Ge
                } else {
                    TokenKind::Gt
                }
            }
            '<' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    TokenKind::Le
                } else {
                    TokenKind::Lt
                }
            }
            '=' => {
                if self.peek_second() == Some('=') {
                    self.bump();
                    self.bump();
                    TokenKind::EqEq
                } else {
                    let span = self.span(start, line, column);
                    return Err(Self::error(
                        DslV2ErrorCode::LexUnexpectedCharacter,
                        "`=` is not an operator; use `==` for equality",
                        span,
                    ));
                }
            }
            '!' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    TokenKind::NotEq
                } else {
                    TokenKind::Bang
                }
            }
            '&' => {
                if self.peek_second() == Some('&') {
                    self.bump();
                    self.bump();
                    TokenKind::AndAnd
                } else {
                    let span = self.span(start, line, column);
                    return Err(Self::error(
                        DslV2ErrorCode::LexUnexpectedCharacter,
                        "single `&` is not an operator; use `and` or `&&`",
                        span,
                    ));
                }
            }
            '|' => {
                if self.peek_second() == Some('|') {
                    self.bump();
                    self.bump();
                    TokenKind::OrOr
                } else {
                    let span = self.span(start, line, column);
                    return Err(Self::error(
                        DslV2ErrorCode::LexUnexpectedCharacter,
                        "single `|` is not an operator; use `or` or `||`",
                        span,
                    ));
                }
            }
            '"' => self.string(start, line, column)?,
            _ if ch.is_ascii_digit() => self.number(start, line, column)?,
            _ if ch.is_ascii_alphabetic() || ch == '_' => self.ident(start, line, column)?,
            other => {
                let span = self.span(start, line, column);
                return Err(Self::error(
                    DslV2ErrorCode::LexUnexpectedCharacter,
                    format!("unexpected character `{other}`"),
                    span,
                ));
            }
        };
        Ok(Token {
            kind,
            span: self.span(start, line, column),
        })
    }

    fn ident(&mut self, start: usize, line: u32, column: u32) -> Result<TokenKind, DslV2Error> {
        let mut end = self.pos;
        while self
            .peek()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            self.bump();
            end = self.pos;
        }
        let text = self.source.get(start..end).unwrap_or_default();
        if text.len() > MAX_IDENT_BYTES {
            let span = self.span(start, line, column);
            return Err(Self::error(
                DslV2ErrorCode::IdentifierTooLong,
                format!("identifier exceeds {MAX_IDENT_BYTES} bytes"),
                span,
            ));
        }
        Ok(match text {
            "and" => TokenKind::And,
            "or" => TokenKind::Or,
            "not" => TokenKind::Not,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            _ => TokenKind::Ident(text.to_owned()),
        })
    }

    fn number(&mut self, start: usize, line: u32, column: u32) -> Result<TokenKind, DslV2Error> {
        while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
            self.bump();
        }
        if self.peek() == Some('.') {
            self.bump();
            let fraction_start = self.pos;
            while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                self.bump();
            }
            if self.pos == fraction_start {
                let span = self.span(start, line, column);
                return Err(Self::error(
                    DslV2ErrorCode::InvalidNumber,
                    "a decimal point must be followed by at least one digit",
                    span,
                ));
            }
        }
        if self
            .peek()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            let span = self.span(start, line, column);
            return Err(Self::error(
                DslV2ErrorCode::InvalidNumber,
                "number is followed by an identifier character",
                span,
            ));
        }
        let text = self.source.get(start..self.pos).unwrap_or_default();
        let Ok(value) = text.parse::<f64>() else {
            let span = self.span(start, line, column);
            return Err(Self::error(
                DslV2ErrorCode::InvalidNumber,
                format!("`{text}` is not a finite decimal number"),
                span,
            ));
        };
        if !value.is_finite() {
            let span = self.span(start, line, column);
            return Err(Self::error(
                DslV2ErrorCode::InvalidNumber,
                format!("`{text}` is not a finite decimal number"),
                span,
            ));
        }
        Ok(TokenKind::Number(value))
    }

    fn string(&mut self, start: usize, line: u32, column: u32) -> Result<TokenKind, DslV2Error> {
        self.bump();
        let mut value = String::new();
        loop {
            let Some(ch) = self.bump() else {
                let span = self.span(start, line, column);
                return Err(Self::error(
                    DslV2ErrorCode::LexUnterminatedString,
                    "string literal is missing its closing quote",
                    span,
                ));
            };
            match ch {
                '"' => break,
                '\\' => {
                    let escape_start = self.pos;
                    let Some(escaped) = self.bump() else {
                        let span = self.span(start, line, column);
                        return Err(Self::error(
                            DslV2ErrorCode::LexUnterminatedString,
                            "string literal is missing its closing quote",
                            span,
                        ));
                    };
                    match escaped {
                        '\\' => value.push('\\'),
                        '"' => value.push('"'),
                        'n' => value.push('\n'),
                        't' => value.push('\t'),
                        'r' => value.push('\r'),
                        other => {
                            let span =
                                Span::new(escape_start.saturating_sub(1), self.pos, line, column);
                            return Err(Self::error(
                                DslV2ErrorCode::LexUnsupportedEscape,
                                format!("unsupported escape `\\{other}`"),
                                span,
                            ));
                        }
                    }
                }
                '\n' => {
                    let span = self.span(start, line, column);
                    return Err(Self::error(
                        DslV2ErrorCode::LexUnterminatedString,
                        "string literal cannot span lines",
                        span,
                    ));
                }
                other => value.push(other),
            }
            if value.len() > MAX_STRING_BYTES {
                let span = self.span(start, line, column);
                return Err(Self::error(
                    DslV2ErrorCode::StringTooLong,
                    format!("string exceeds {MAX_STRING_BYTES} bytes"),
                    span,
                ));
            }
        }
        Ok(TokenKind::Text(value))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn kinds(source: &str) -> Vec<TokenKind> {
        tokenize(source)
            .unwrap()
            .into_iter()
            .map(|token| token.kind)
            .collect()
    }

    #[test]
    fn lexes_all_operators() {
        let tokens = kinds("a >= 1 and b <= 2 or not c == 3 && d != 4 || !e");
        assert!(tokens.contains(&TokenKind::Ge));
        assert!(tokens.contains(&TokenKind::Le));
        assert!(tokens.contains(&TokenKind::EqEq));
        assert!(tokens.contains(&TokenKind::NotEq));
        assert!(tokens.contains(&TokenKind::AndAnd));
        assert!(tokens.contains(&TokenKind::OrOr));
        assert!(tokens.contains(&TokenKind::Bang));
        assert!(tokens.contains(&TokenKind::And));
        assert!(tokens.contains(&TokenKind::Or));
        assert!(tokens.contains(&TokenKind::Not));
    }

    #[test]
    fn lexes_numbers_and_strings() {
        assert_eq!(
            kinds("12.5 \"4h\""),
            vec![
                TokenKind::Number(12.5),
                TokenKind::Text("4h".to_owned()),
                TokenKind::End
            ]
        );
    }

    #[test]
    fn rejects_unterminated_string() {
        let error = tokenize("\"4h").unwrap_err();
        assert_eq!(error.code, DslV2ErrorCode::LexUnterminatedString);
    }

    #[test]
    fn rejects_unknown_escape() {
        let error = tokenize("\"4\\q\"").unwrap_err();
        assert_eq!(error.code, DslV2ErrorCode::LexUnsupportedEscape);
    }

    #[test]
    fn rejects_oversize_and_empty() {
        assert_eq!(tokenize(" ").unwrap_err().code, DslV2ErrorCode::SourceEmpty);
        let huge = "1".repeat(MAX_EXPRESSION_BYTES + 1);
        assert_eq!(
            tokenize(&huge).unwrap_err().code,
            DslV2ErrorCode::SourceTooLarge
        );
    }

    #[test]
    fn span_tracks_line_and_column() {
        let tokens = tokenize("1 +\n  close").unwrap();
        let close = tokens
            .iter()
            .find(|token| matches!(&token.kind, TokenKind::Ident(name) if name == "close"))
            .unwrap();
        assert_eq!(close.span.line, 2);
        assert_eq!(close.span.column, 3);
    }
}
