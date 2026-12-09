//! Typed DSL v2 errors and source spans.
//!
//! Every diagnostic carries a stable machine-readable [`DslV2ErrorCode`], a
//! human message, an optional [`Span`] into the expression source, and an
//! optional YAML path such as `entry.long.all[2]`. Callers can therefore
//! branch on the error class without parsing prose while a UI can point at the
//! exact character offset.
//!
//! No error message ever contains strategy data beyond the offending token or
//! identifier; there is no I/O, so a diagnostic can never leak a secret from
//! the environment.

use std::fmt;

use crate::dsl::limits::ResourceLimitExceeded;

/// A half-open byte range in an expression source, with a 1-based line and
/// column for display.
///
/// `start`/`end` are byte offsets into the string passed to
/// [`crate::dsl::v2::parse_expression`]; `line` and `column` are counted in
/// characters, both 1-based. The synthetic span `0..0` at line 1, column 1 is
/// used for AST nodes built without a parser, such as the v1 predicate map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    /// Inclusive start byte offset.
    pub start: u32,
    /// Exclusive end byte offset.
    pub end: u32,
    /// 1-based line of `start`.
    pub line: u32,
    /// 1-based character column of `start`.
    pub column: u32,
}

impl Span {
    /// The span used by programmatically constructed nodes.
    #[must_use]
    pub const fn synthetic() -> Self {
        Self {
            start: 0,
            end: 0,
            line: 1,
            column: 1,
        }
    }

    /// Builds a span from byte offsets and a 1-based line/column.
    ///
    /// Expression sources are capped at 4 KiB, so the `u32` cast cannot
    /// truncate in practice; the cap is enforced before any span is built.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)] // sources are capped at 4 KiB
    pub(crate) const fn new(start: usize, end: usize, line: u32, column: u32) -> Self {
        Self {
            start: start as u32,
            end: end as u32,
            line,
            column,
        }
    }

    /// The smallest span covering both inputs.
    #[must_use]
    pub const fn joined(self, other: Self) -> Self {
        Self {
            start: if self.start < other.start {
                self.start
            } else {
                other.start
            },
            end: if self.end > other.end {
                self.end
            } else {
                other.end
            },
            line: self.line,
            column: self.column,
        }
    }

    /// Number of bytes covered.
    #[must_use]
    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// Whether the span covers no bytes.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.end <= self.start
    }
}

impl Default for Span {
    fn default() -> Self {
        Self::synthetic()
    }
}

/// Stable machine-readable error classes.
///
/// The string form is part of the public contract: it is used in CLI JSON and
/// in tests, so a variant is renamed only with a documented decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DslV2ErrorCode {
    /// The YAML document exceeds [`super::MAX_SOURCE_BYTES`].
    SourceTooLarge,
    /// The raw document nests brackets more deeply than the parser tolerates.
    SourceTooDeep,
    /// The document exceeds a hard resource cap: input bytes, structural
    /// nesting depth, alias expansions, or expanded nodes.
    ///
    /// The structured payload is in [`DslV2Error::limit`].
    ResourceLimitExceeded,
    /// The YAML document or an expression is empty.
    SourceEmpty,
    /// The YAML parser rejected the document.
    YamlSyntax,
    /// The document shape or a field type is wrong.
    Schema,
    /// The document declares a version this parser does not implement.
    UnsupportedVersion,
    /// A required field is missing.
    MissingField,
    /// A field value is out of its documented range.
    InvalidField,
    /// A parameter definition is duplicated or malformed.
    DuplicateParam,
    /// A parameter override names a parameter the document does not declare.
    UnknownParam,
    /// A parameter value is outside its declared `min`/`max`.
    ParamOutOfRange,
    /// The strategy asks for leverage above 1x.
    UnsupportedLeverage,
    /// More conditions than the evaluator will compile.
    TooManyConditions,
    /// More parameters than the evaluator will compile.
    TooManyParams,
    /// More timeframes than the evaluator will compile.
    TooManyTimeframes,
    /// More distinct indicator series than the evaluator will build.
    TooManySeries,
    /// A character that cannot start a token.
    LexUnexpectedCharacter,
    /// A quoted string is missing its closing quote.
    LexUnterminatedString,
    /// A string escape is not supported.
    LexUnsupportedEscape,
    /// A numeric literal is malformed or not finite.
    InvalidNumber,
    /// An identifier exceeds the lexer's byte limit.
    IdentifierTooLong,
    /// A quoted string exceeds the lexer's byte limit.
    StringTooLong,
    /// The token stream is longer than [`super::MAX_EXPR_TOKENS`].
    TokenLimitExceeded,
    /// The expression nests deeper than [`super::MAX_EXPR_DEPTH`].
    NestingTooDeep,
    /// The parser found a token it did not expect.
    ParseUnexpectedToken,
    /// A delimiter was left open at end of input.
    ParseUnclosedDelimiter,
    /// An expression left unconsumed tokens after a complete parse.
    ParseTrailingTokens,
    /// An identifier is not a known column, alias, or function.
    UnknownIdentifier,
    /// A call names a function that is not allowlisted.
    UnknownFunction,
    /// An operand or argument has the wrong type.
    WrongType,
    /// A function call has the wrong number of arguments.
    ArityMismatch,
    /// An expression references a parameter the document does not declare.
    MissingParam,
    /// A timeframe is not one of the supported reference timeframes.
    UnsupportedTimeframe,
    /// A function argument is constant but outside its valid range.
    InvalidArgument,
    /// A constant expression divides by zero.
    DivisionByZero,
    /// `htf(...)` was nested inside another `htf(...)`.
    NestedHtf,
    /// A strategy references a timeframe but does not declare its own.
    MissingTimeframe,
    /// HTF data was supplied for a timeframe the strategy does not reference.
    UnexpectedTimeframe,
}

impl DslV2ErrorCode {
    /// The stable lowercase code used in diagnostics and tests.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SourceTooLarge => "source_too_large",
            Self::SourceTooDeep => "source_too_deep",
            Self::ResourceLimitExceeded => "resource_limit_exceeded",
            Self::SourceEmpty => "source_empty",
            Self::YamlSyntax => "yaml_syntax",
            Self::Schema => "schema",
            Self::UnsupportedVersion => "unsupported_version",
            Self::MissingField => "missing_field",
            Self::InvalidField => "invalid_field",
            Self::DuplicateParam => "duplicate_param",
            Self::UnknownParam => "unknown_param",
            Self::ParamOutOfRange => "param_out_of_range",
            Self::UnsupportedLeverage => "unsupported_leverage",
            Self::TooManyConditions => "too_many_conditions",
            Self::TooManyParams => "too_many_params",
            Self::TooManyTimeframes => "too_many_timeframes",
            Self::TooManySeries => "too_many_series",
            Self::LexUnexpectedCharacter => "lex_unexpected_character",
            Self::LexUnterminatedString => "lex_unterminated_string",
            Self::LexUnsupportedEscape => "lex_unsupported_escape",
            Self::InvalidNumber => "invalid_number",
            Self::IdentifierTooLong => "identifier_too_long",
            Self::StringTooLong => "string_too_long",
            Self::TokenLimitExceeded => "token_limit_exceeded",
            Self::NestingTooDeep => "nesting_too_deep",
            Self::ParseUnexpectedToken => "parse_unexpected_token",
            Self::ParseUnclosedDelimiter => "parse_unclosed_delimiter",
            Self::ParseTrailingTokens => "parse_trailing_tokens",
            Self::UnknownIdentifier => "unknown_identifier",
            Self::UnknownFunction => "unknown_function",
            Self::WrongType => "wrong_type",
            Self::ArityMismatch => "arity_mismatch",
            Self::MissingParam => "missing_param",
            Self::UnsupportedTimeframe => "unsupported_timeframe",
            Self::InvalidArgument => "invalid_argument",
            Self::DivisionByZero => "division_by_zero",
            Self::NestedHtf => "nested_htf",
            Self::MissingTimeframe => "missing_timeframe",
            Self::UnexpectedTimeframe => "unexpected_timeframe",
        }
    }
}

impl fmt::Display for DslV2ErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One DSL v2 diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslV2Error {
    /// Stable error class.
    pub code: DslV2ErrorCode,
    /// Human-readable explanation.
    pub message: String,
    /// Location in the expression source, when the error is expression-local.
    pub span: Option<Span>,
    /// YAML path, when the error is document-local.
    pub path: Option<String>,
    /// Structured payload when [`DslV2Error::code`] is
    /// [`DslV2ErrorCode::ResourceLimitExceeded`].
    pub limit: Option<ResourceLimitExceeded>,
}

impl DslV2Error {
    /// Builds an error with no location.
    #[must_use]
    pub(crate) fn new(code: DslV2ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            span: None,
            path: None,
            limit: None,
        }
    }

    /// Builds a [`DslV2ErrorCode::ResourceLimitExceeded`] diagnostic from the
    /// structured refusal of the bounded YAML loader.
    #[must_use]
    pub(crate) fn resource_limit(exceeded: ResourceLimitExceeded) -> Self {
        Self {
            code: DslV2ErrorCode::ResourceLimitExceeded,
            message: format!("YAML document {exceeded}"),
            span: None,
            path: None,
            limit: Some(exceeded),
        }
    }

    /// Attaches an expression span.
    #[must_use]
    pub(crate) fn at(mut self, span: Span) -> Self {
        self.span = Some(span);
        self
    }

    /// Attaches a YAML path.
    #[must_use]
    pub(crate) fn at_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Attaches a YAML path only when one is not already present.
    #[must_use]
    pub(crate) fn or_path(mut self, path: impl Into<String>) -> Self {
        if self.path.is_none() {
            self.path = Some(path.into());
        }
        self
    }
}

impl fmt::Display for DslV2Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code.as_str(), self.message)?;
        if let Some(span) = self.span {
            write!(
                formatter,
                " at line {}, column {} (bytes {}..{})",
                span.line, span.column, span.start, span.end
            )?;
        }
        if let Some(path) = &self.path {
            write!(formatter, " at {path}")?;
        }
        Ok(())
    }
}

impl std::error::Error for DslV2Error {}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use super::*;

    #[test]
    fn codes_are_stable_and_unique() {
        let codes = [
            DslV2ErrorCode::SourceTooLarge,
            DslV2ErrorCode::SourceTooDeep,
            DslV2ErrorCode::ResourceLimitExceeded,
            DslV2ErrorCode::SourceEmpty,
            DslV2ErrorCode::YamlSyntax,
            DslV2ErrorCode::Schema,
            DslV2ErrorCode::UnsupportedVersion,
            DslV2ErrorCode::MissingField,
            DslV2ErrorCode::InvalidField,
            DslV2ErrorCode::DuplicateParam,
            DslV2ErrorCode::UnknownParam,
            DslV2ErrorCode::ParamOutOfRange,
            DslV2ErrorCode::UnsupportedLeverage,
            DslV2ErrorCode::TooManyConditions,
            DslV2ErrorCode::TooManyParams,
            DslV2ErrorCode::TooManyTimeframes,
            DslV2ErrorCode::TooManySeries,
            DslV2ErrorCode::LexUnexpectedCharacter,
            DslV2ErrorCode::LexUnterminatedString,
            DslV2ErrorCode::LexUnsupportedEscape,
            DslV2ErrorCode::InvalidNumber,
            DslV2ErrorCode::IdentifierTooLong,
            DslV2ErrorCode::StringTooLong,
            DslV2ErrorCode::TokenLimitExceeded,
            DslV2ErrorCode::NestingTooDeep,
            DslV2ErrorCode::ParseUnexpectedToken,
            DslV2ErrorCode::ParseUnclosedDelimiter,
            DslV2ErrorCode::ParseTrailingTokens,
            DslV2ErrorCode::UnknownIdentifier,
            DslV2ErrorCode::UnknownFunction,
            DslV2ErrorCode::WrongType,
            DslV2ErrorCode::ArityMismatch,
            DslV2ErrorCode::MissingParam,
            DslV2ErrorCode::UnsupportedTimeframe,
            DslV2ErrorCode::InvalidArgument,
            DslV2ErrorCode::DivisionByZero,
            DslV2ErrorCode::NestedHtf,
            DslV2ErrorCode::MissingTimeframe,
            DslV2ErrorCode::UnexpectedTimeframe,
        ];
        let mut strings: Vec<&str> = codes.iter().map(|code| code.as_str()).collect();
        strings.sort_unstable();
        strings.dedup();
        assert_eq!(strings.len(), codes.len());
    }

    #[test]
    fn display_includes_location() {
        let span = Span::new(4, 9, 2, 3);
        let error = DslV2Error::new(DslV2ErrorCode::WrongType, "expected a number")
            .at(span)
            .at_path("entry.all[0]");
        let text = error.to_string();
        assert!(text.contains("wrong_type: expected a number"));
        assert!(text.contains("line 2, column 3"));
        assert!(text.contains("entry.all[0]"));
    }

    #[test]
    fn joined_span_covers_both_inputs() {
        let left = Span::new(2, 4, 1, 3);
        let right = Span::new(7, 9, 1, 8);
        let joined = left.joined(right);
        assert_eq!(joined.start, 2);
        assert_eq!(joined.end, 9);
        assert_eq!(joined.len(), 7);
    }
}
