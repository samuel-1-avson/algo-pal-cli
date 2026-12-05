//! Typed CLI failures.
//!
//! Human output is a single `error: ...` line; machine output carries a stable
//! `kind` (and, for validation failures, the offending `field`) inside the JSON
//! envelope. Messages never contain a secret value: configuration errors only
//! ever echo a secret *reference* such as `keyring:anthropic`.

use std::fmt;

use ap_config::{ConfigError, PathError};
use serde_json::{Map, Value};

/// Stable category of a CLI failure, surfaced as `error.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Configuration could not be read or parsed.
    Config,
    /// A configuration value violated a validation rule.
    Validation,
    /// Platform directories could not be resolved.
    Paths,
    /// Output could not be written.
    Output,
}

impl ErrorKind {
    /// Wire name used in the JSON envelope.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Validation => "validation",
            Self::Paths => "paths",
            Self::Output => "output",
        }
    }
}

/// A command failure with a machine-readable kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    kind: ErrorKind,
    message: String,
    field: Option<String>,
}

impl CliError {
    /// Create an error that is not tied to a single setting.
    #[must_use]
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            field: None,
        }
    }

    /// Create a validation error naming the offending setting.
    #[must_use]
    pub fn validation(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Validation,
            message: message.into(),
            field: Some(field.into()),
        }
    }

    /// Stable category, surfaced as `error.kind`.
    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Dotted setting path for validation errors.
    #[must_use]
    pub fn field(&self) -> Option<&str> {
        self.field.as_deref()
    }

    /// Machine representation placed under `error` in the JSON envelope.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert(
            "kind".to_owned(),
            Value::String(self.kind().as_str().to_owned()),
        );
        map.insert("message".to_owned(), Value::String(self.message.clone()));
        if let Some(field) = self.field() {
            map.insert("field".to_owned(), Value::String(field.to_owned()));
        }
        Value::Object(map)
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.field {
            Some(field) => write!(formatter, "`{field}`: {}", self.message),
            None => formatter.write_str(&self.message),
        }
    }
}

impl std::error::Error for CliError {}

impl From<ConfigError> for CliError {
    fn from(error: ConfigError) -> Self {
        match &error {
            ConfigError::Validation(issue) => Self::validation(issue.field(), issue.message()),
            ConfigError::Paths(_) => Self::new(ErrorKind::Paths, error.to_string()),
            _ => Self::new(ErrorKind::Config, error.to_string()),
        }
    }
}

impl From<PathError> for CliError {
    fn from(error: PathError) -> Self {
        Self::new(ErrorKind::Paths, error.to_string())
    }
}

impl From<std::io::Error> for CliError {
    fn from(error: std::io::Error) -> Self {
        Self::new(ErrorKind::Output, error.to_string())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{CliError, ErrorKind};

    #[test]
    fn validation_errors_carry_their_field() {
        let error = CliError::validation("risk.max_daily_loss_pct", "must be positive");

        assert_eq!(error.kind(), ErrorKind::Validation);
        assert_eq!(error.field(), Some("risk.max_daily_loss_pct"));
        assert_eq!(
            error.to_string(),
            "`risk.max_daily_loss_pct`: must be positive"
        );
    }

    #[test]
    fn json_shape_is_kind_message_and_optional_field() {
        let error = CliError::new(ErrorKind::Config, "could not read config.toml");
        let json = error.to_json();

        assert_eq!(json["kind"], "config");
        assert_eq!(json["message"], "could not read config.toml");
        assert!(json.get("field").is_none());
    }
}
