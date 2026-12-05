//! Tracing setup, secret redaction, and rolling file logs.
//!
//! [`init_logging`] installs one process-wide subscriber built from three
//! pieces:
//!
//! - a human-readable `fmt` layer on stderr,
//! - optional daily rolling file logs under [`LoggingConfig::log_dir`],
//! - an [`EnvFilter`] built from [`LoggingConfig::level`].
//!
//! Every rendered line, on both sinks, passes through [`redact_text`] before it
//! is written, so values for sensitive keys (`api_key`, `token`, `password`,
//! `authorization`, `webhook_url`, ...) are replaced with `[REDACTED]` before
//! they can reach a terminal, a log file, or a pasted bug report. Redaction is
//! applied to the final formatted line rather than to individual fields, so it
//! also catches secrets embedded in free-text messages.
//!
//! ANSI styling is deliberately disabled on the stderr layer: escape sequences
//! are written between a field name and its value, which would hide
//! `key=value` pairs from the redactor. Plain text keeps the guarantee intact.
//!
//! [`init_logging`] returns a [`LoggingGuard`]; hold it for as long as logging
//! should work. Dropping it stops the file writer thread after flushing every
//! queued line.

use std::fmt;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::ParseError;
use tracing_subscriber::fmt as subscriber_fmt;
use tracing_subscriber::fmt::FmtContext;
use tracing_subscriber::fmt::format::{DefaultFields, Format, FormatEvent, FormatFields, Writer};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;

/// Placeholder written in place of a sensitive value.
const REDACTED: &str = "[REDACTED]";

/// Field names whose values must never reach a log sink.
const SENSITIVE_KEYS: [&str; 16] = [
    "api_key",
    "apikey",
    "secret",
    "client_secret",
    "token",
    "access_token",
    "refresh_token",
    "password",
    "passphrase",
    "authorization",
    "webhook_url",
    "webhookurl",
    "private_key",
    "privatekey",
    "mnemonic",
    "seed",
];

/// Prefix of the rolling daily log files (`algopal.<date>.log`).
const LOG_FILE_PREFIX: &str = "algopal";

/// Suffix of the rolling daily log files.
const LOG_FILE_SUFFIX: &str = "log";

/// Runtime logging configuration.
///
/// `level` is a `tracing` filter directive such as `info` or
/// `info,ap_engine=debug`; it is parsed with [`EnvFilter`] when logging starts.
#[allow(clippy::module_name_repetitions)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggingConfig {
    /// Filter directive for the global subscriber (default `info`).
    pub level: String,
    /// Emit one JSON object per line in file logs instead of human-readable text.
    pub json: bool,
    /// Write logs to [`Self::log_dir`] when it is set.
    pub file_enabled: bool,
    /// Directory for daily rolling log files.
    ///
    /// `None` (the default) keeps file logging off even when
    /// [`Self::file_enabled`] is true. Callers resolve `AppPaths::log_dir` and
    /// set it explicitly before calling [`init_logging`], so linking this crate
    /// never writes to a user's home directory on its own.
    pub log_dir: Option<PathBuf>,
    /// Maximum number of daily log files to keep; the oldest are deleted.
    ///
    /// `None` keeps every file the appender has written, which is only
    /// appropriate for short-lived processes.
    pub max_files: Option<usize>,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".to_owned(),
            json: false,
            file_enabled: true,
            log_dir: None,
            max_files: None,
        }
    }
}

/// Errors raised while installing the global tracing subscriber.
#[allow(clippy::module_name_repetitions)]
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LoggingError {
    /// A global subscriber was already installed; logging was left unchanged.
    #[error("a global tracing subscriber is already installed")]
    AlreadyInitialized(#[source] tracing::subscriber::SetGlobalDefaultError),
    /// The configured level is empty.
    #[error("log level must not be empty")]
    EmptyLevel,
    /// The configured level is not a valid filter directive.
    #[error("invalid log filter `{level}`")]
    InvalidFilter {
        /// The rejected filter directive.
        level: String,
        /// Parse error reported by `tracing-subscriber`.
        #[source]
        source: ParseError,
    },
    /// `max_files` was zero.
    #[error("`max_files` must be at least 1")]
    InvalidMaxFiles,
    /// The log directory could not be created.
    #[error("could not create log directory `{path}`")]
    CreateLogDir {
        /// Directory that failed to be created.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The rolling log file could not be opened.
    #[error("could not open rolling log file in `{path}`")]
    OpenLogFile {
        /// Directory that failed to accept the log file.
        path: PathBuf,
        /// Underlying appender error.
        #[source]
        source: tracing_appender::rolling::InitError,
    },
}

/// Keeps the non-blocking file writer alive.
///
/// Hold this guard for as long as logging should work. Dropping it stops the
/// writer thread after flushing every queued line.
#[allow(clippy::module_name_repetitions)]
#[derive(Debug)]
#[must_use = "dropping the guard stops file logging and flushes buffered lines"]
pub struct LoggingGuard {
    worker: Option<WorkerGuard>,
}

impl Drop for LoggingGuard {
    fn drop(&mut self) {
        // Taking the worker out of the guard drops it here, which signals the
        // writer thread and waits for it to flush the queue.
        if let Some(worker) = self.worker.take() {
            drop(worker);
        }
    }
}

/// Install the process-wide tracing subscriber described by `config`.
///
/// # Errors
///
/// Returns [`LoggingError::AlreadyInitialized`] when a global subscriber is
/// already installed (for example because another library called
/// `tracing::subscriber::set_global_default`), so a second call fails instead
/// of panicking. Invalid levels, an uncreatable log directory, and a rolling
/// appender that cannot open its file are reported as their own variants.
pub fn init_logging(config: &LoggingConfig) -> Result<LoggingGuard, LoggingError> {
    let (subscriber, worker) = build_subscriber(config)?;

    tracing::subscriber::set_global_default(subscriber)
        .map_err(LoggingError::AlreadyInitialized)?;

    Ok(LoggingGuard { worker })
}

/// Build the [`EnvFilter`] from a directive string.
fn build_filter(level: &str) -> Result<EnvFilter, LoggingError> {
    if level.trim().is_empty() {
        return Err(LoggingError::EmptyLevel);
    }

    EnvFilter::try_new(level).map_err(|source| LoggingError::InvalidFilter {
        level: level.to_owned(),
        source,
    })
}

/// The human-readable stderr layer, kept concrete so [`build_subscriber`] can
/// name the subscriber type it produces.
type ConsoleLayer<S> =
    subscriber_fmt::Layer<S, DefaultFields, RedactingFormat<Format>, fn() -> std::io::Stderr>;

/// Build the stderr layer. ANSI is off so `key=value` pairs stay adjacent and
/// the redactor can see them.
fn console_layer<S>() -> ConsoleLayer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    subscriber_fmt::layer::<S>()
        .with_writer(std::io::stderr as fn() -> std::io::Stderr)
        .with_ansi(false)
        .event_format(RedactingFormat::new(Format::default()))
}

/// A subscriber with only the console layer.
fn console_only(filter: EnvFilter) -> impl Subscriber + Send + Sync + 'static {
    tracing_subscriber::registry()
        .with(filter)
        .with(console_layer())
}

/// Build the subscriber and the guard that keeps its file writer alive.
fn build_subscriber(
    config: &LoggingConfig,
) -> Result<(Box<dyn Subscriber + Send + Sync>, Option<WorkerGuard>), LoggingError> {
    let filter = build_filter(&config.level)?;

    if !config.file_enabled {
        return Ok((Box::new(console_only(filter)), None));
    }
    let Some(dir) = config.log_dir.as_deref() else {
        return Ok((Box::new(console_only(filter)), None));
    };

    std::fs::create_dir_all(dir).map_err(|source| LoggingError::CreateLogDir {
        path: dir.to_path_buf(),
        source,
    })?;

    let appender = build_appender(dir, config.max_files)?;
    let (writer, worker) = tracing_appender::non_blocking(appender);

    let subscriber: Box<dyn Subscriber + Send + Sync> = if config.json {
        Box::new(
            tracing_subscriber::registry()
                .with(filter)
                .with(console_layer())
                .with(
                    subscriber_fmt::layer()
                        .with_writer(writer)
                        .with_ansi(false)
                        .event_format(JsonLineFormat),
                ),
        )
    } else {
        Box::new(
            tracing_subscriber::registry()
                .with(filter)
                .with(console_layer())
                .with(
                    subscriber_fmt::layer()
                        .with_writer(writer)
                        .with_ansi(false)
                        .event_format(RedactingFormat::new(Format::default())),
                ),
        )
    };

    Ok((subscriber, Some(worker)))
}

/// Build a daily rotating appender, optionally capping the retained files.
fn build_appender(
    directory: &Path,
    max_files: Option<usize>,
) -> Result<RollingFileAppender, LoggingError> {
    let mut builder = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(LOG_FILE_PREFIX)
        .filename_suffix(LOG_FILE_SUFFIX);

    if let Some(max_files) = max_files {
        if max_files == 0 {
            return Err(LoggingError::InvalidMaxFiles);
        }
        builder = builder.max_log_files(max_files);
    }

    builder
        .build(directory)
        .map_err(|source| LoggingError::OpenLogFile {
            path: directory.to_path_buf(),
            source,
        })
}

/// A [`FormatEvent`] that redacts secrets from the line produced by `inner`.
///
/// Wrapping a formatter (rather than filtering fields) means free-text messages
/// such as `info!("retrying with api_key={key}")` are covered as well.
#[derive(Debug, Clone, Copy)]
pub struct RedactingFormat<F = Format> {
    inner: F,
}

impl<F> RedactingFormat<F> {
    /// Wrap `inner`, redacting the rendered event before it is written.
    #[must_use]
    pub const fn new(inner: F) -> Self {
        Self { inner }
    }
}

impl Default for RedactingFormat<Format> {
    fn default() -> Self {
        Self::new(Format::default())
    }
}

impl<S, N, F> FormatEvent<S, N> for RedactingFormat<F>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
    F: FormatEvent<S, N>,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut line = String::new();
        self.inner
            .format_event(ctx, Writer::new(&mut line), event)?;
        writer.write_str(&redact_text(&line))
    }
}

/// One-line JSON event formatter used for file logs when `json` is enabled.
///
/// Only the event's own fields are recorded; span context is omitted so the
/// output stays one object per line. The rendered line is passed through
/// [`redact_text`] before it is written.
#[derive(Debug, Clone, Copy, Default)]
struct JsonLineFormat;

impl<S, N> FormatEvent<S, N> for JsonLineFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let metadata = event.metadata();
        let mut fields = JsonFields::default();
        event.record(&mut fields);

        let mut line = String::new();
        let _ = write!(
            line,
            "{{\"timestamp_ms\":{},\"level\":\"{}\",\"target\":\"{}\"",
            unix_millis(),
            metadata.level(),
            escape_json(metadata.target())
        );
        if let Some(message) = fields.message.as_deref() {
            let _ = write!(line, ",\"message\":\"{}\"", escape_json(message));
        }
        if !fields.others.is_empty() {
            line.push_str(",\"fields\":{");
            for (index, (key, value)) in fields.others.iter().enumerate() {
                if index > 0 {
                    line.push(',');
                }
                let _ = write!(line, "\"{}\":\"{}\"", escape_json(key), escape_json(value));
            }
            line.push('}');
        }
        line.push_str("}\n");

        writer.write_str(&redact_text(&line))
    }
}

/// Event fields collected for [`JsonLineFormat`].
#[derive(Debug, Default)]
struct JsonFields {
    /// The event message, when it has one.
    message: Option<String>,
    /// Every other field, in record order.
    others: Vec<(String, String)>,
}

impl JsonFields {
    /// Store one field, routing `message` to its own slot.
    fn push(&mut self, name: &str, value: String) {
        if name == "message" {
            self.message = Some(value);
        } else {
            self.others.push((name.to_owned(), value));
        }
    }
}

impl Visit for JsonFields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.push(field.name(), value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.push(field.name(), format!("{value:?}"));
    }
}

/// Milliseconds since the Unix epoch, or `0` if the clock is before it.
fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
}

/// Escape `input` for use inside a JSON string literal.
fn escape_json(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            other if other < ' ' => {
                let _ = write!(output, "\\u{:04x}", u32::from(other));
            }
            other => output.push(other),
        }
    }
    output
}

/// Replace the values of every sensitive key found in `input` with
/// `[REDACTED]`.
///
/// Recognised shapes are `key=value`, `key: value`, `"key":"value"`, and a bare
/// `Bearer <credential>`. Matching is case-insensitive and only whole field
/// names match, so ordinary words such as `secretary` or `tokens` are left
/// untouched. Key names, separators, and quoting are preserved; a quoted key
/// with an unquoted value (`"token":null`) gets a quoted placeholder so the
/// JSON stays valid.
#[must_use]
pub fn redact_text(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    let mut cursor = 0;

    while cursor < input.len() {
        if let Some(found) = secret_at(input, cursor) {
            let (value_start, value_quote, key_quote) = match found {
                SecretMatch::Assignment {
                    value_start,
                    quote,
                    key_quote,
                } => (value_start, quote, key_quote),
                SecretMatch::Bearer { value_start } => (value_start, None, None),
            };

            output.push_str(&input[copied..value_start]);
            // Prefer the value's own quoting; for a quoted key with a bare
            // value (JSON `null`, numbers, booleans) re-quote the placeholder
            // so the document stays valid.
            match value_quote.or(key_quote) {
                Some(quote) => {
                    output.push(quote);
                    output.push_str(REDACTED);
                    output.push(quote);
                }
                None => output.push_str(REDACTED),
            }

            let end = value_end(input, value_start, value_quote);
            cursor = end;
            copied = end;
        } else {
            cursor += next_char_len(input, cursor);
        }
    }

    output.push_str(&input[copied..]);
    output
}

/// A secret occurrence found at a byte offset.
enum SecretMatch {
    /// `key=value`, `key: value`, or `"key": "value"`.
    Assignment {
        /// Offset of the first byte of the value.
        value_start: usize,
        /// Quote character around the value, when present.
        quote: Option<char>,
        /// Quote character around the key, when present.
        key_quote: Option<char>,
    },
    /// A bare `Bearer <credential>` credential in free text.
    Bearer {
        /// Offset of the first byte of the credential.
        value_start: usize,
    },
}

/// Look for a secret starting at `start`.
fn secret_at(input: &str, start: usize) -> Option<SecretMatch> {
    assignment_at(input, start).or_else(|| bearer_at(input, start))
}

/// Match a sensitive key/separator/value sequence at `start`.
fn assignment_at(input: &str, start: usize) -> Option<SecretMatch> {
    if !at_key_boundary(input, start) {
        return None;
    }

    let mut index = start;
    let key_quote = match input[start..].chars().next() {
        Some('"') => Some('"'),
        Some('\'') => Some('\''),
        _ => None,
    };
    if let Some(quote) = key_quote {
        index += quote.len_utf8();
    }

    let name_start = index;
    while index < input.len() && is_key_byte(input.as_bytes()[index]) {
        index += 1;
    }
    if index == name_start || !is_sensitive_key(&input[name_start..index]) {
        return None;
    }

    if let Some(quote) = key_quote {
        if !input[index..].starts_with(quote) {
            return None;
        }
        index += quote.len_utf8();
    }

    index = skip_horizontal_whitespace(input, index);
    match input.as_bytes().get(index) {
        Some(b'=' | b':') => index += 1,
        _ => return None,
    }

    let value_start = skip_horizontal_whitespace(input, index);
    Some(SecretMatch::Assignment {
        value_start,
        quote: value_quote(input, value_start),
        key_quote,
    })
}

/// Match a bare `Bearer <credential>` sequence at `start`.
fn bearer_at(input: &str, start: usize) -> Option<SecretMatch> {
    const SCHEME: &str = "Bearer";

    if !at_key_boundary(input, start) {
        return None;
    }
    let scheme = input.get(start..start + SCHEME.len())?;
    if !scheme.eq_ignore_ascii_case(SCHEME) {
        return None;
    }

    let after = input[start + SCHEME.len()..].chars().next()?;
    if !after.is_whitespace() {
        return None;
    }

    let value_start = skip_whitespace(input, start + SCHEME.len());
    if value_start >= input.len() {
        return None;
    }

    Some(SecretMatch::Bearer { value_start })
}

/// Offsets of the first byte after the value that starts at `start`.
fn value_end(input: &str, start: usize, quote: Option<char>) -> usize {
    if let Some(quote) = quote {
        return quoted_end(input, start, quote);
    }

    let token_end = take_token(input, start);
    if token_end > start && is_auth_scheme(&input[start..token_end]) {
        let credential_start = skip_whitespace(input, token_end);
        let credential_end = take_token(input, credential_start);
        if credential_end > credential_start {
            return credential_end;
        }
    }
    token_end
}

/// Offset just past the closing `quote`, or the end of input if unterminated.
fn quoted_end(input: &str, start: usize, quote: char) -> usize {
    let mut escaped = false;
    for (offset, ch) in input[start + quote.len_utf8()..].char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            return start + quote.len_utf8() + offset + ch.len_utf8();
        }
    }
    input.len()
}

/// End of the run of value characters starting at `start`.
fn take_token(input: &str, start: usize) -> usize {
    for (offset, ch) in input[start..].char_indices() {
        if is_value_end(ch) {
            return start + offset;
        }
    }
    input.len()
}

/// First non-whitespace byte offset at or after `start`.
fn skip_whitespace(input: &str, start: usize) -> usize {
    for (offset, ch) in input[start..].char_indices() {
        if !ch.is_whitespace() {
            return start + offset;
        }
    }
    input.len()
}

/// First non-blank byte offset at or after `start`; stops at newlines so a
/// separator never reaches into the next log line.
fn skip_horizontal_whitespace(input: &str, start: usize) -> usize {
    for (offset, ch) in input[start..].char_indices() {
        if !matches!(ch, ' ' | '\t') {
            return start + offset;
        }
    }
    input.len()
}

/// Length in bytes of the character starting at `index`.
fn next_char_len(input: &str, index: usize) -> usize {
    input[index..].chars().next().map_or(1, char::len_utf8)
}

/// Whether `ch` ends an unquoted value.
fn is_value_end(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, ',' | ';' | '}' | ']' | ')' | '&' | '"' | '\'')
}

/// Whether a byte can appear in a field name.
fn is_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// Whether a character can appear in a field name.
fn is_key_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'
}

/// Whether `start` begins a field name rather than sitting inside one.
fn at_key_boundary(input: &str, start: usize) -> bool {
    input[..start]
        .chars()
        .next_back()
        .is_none_or(|previous| !is_key_char(previous))
}

/// Whether `name` is one of the field names that must be redacted.
fn is_sensitive_key(name: &str) -> bool {
    SENSITIVE_KEYS
        .iter()
        .any(|key| name.eq_ignore_ascii_case(key))
}

/// Whether the character at `start` opens a quoted value.
fn value_quote(input: &str, start: usize) -> Option<char> {
    match input[start..].chars().next() {
        Some('"') => Some('"'),
        Some('\'') => Some('\''),
        _ => None,
    }
}

/// Whether `token` introduces a separate credential (`Bearer <value>`).
fn is_auth_scheme(token: &str) -> bool {
    token.eq_ignore_ascii_case("bearer") || token.eq_ignore_ascii_case("basic")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    /// Obvious fake credential; never a real secret.
    const FAKE_CREDENTIAL: &str = "fake-credential-value";

    /// A sensitive key used by several cases.
    const FAKE_KEY: &str = "api_key";

    /// `key=value`, built at runtime so this test file itself contains no
    /// secret-shaped literals for secret scanners to flag.
    fn assignment(key: &str, value: &str) -> String {
        format!("{key}={value}")
    }

    /// `key: value`, built at runtime for the same reason.
    fn colon_pair(key: &str, value: &str) -> String {
        format!("{key}: {value}")
    }

    /// A unique directory under the system temp directory; `init_logging`
    /// creates it, so it must not exist yet.
    fn unique_temp_dir(name: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "algopal-logging-{name}-{}-{sequence}",
            std::process::id()
        ));
        path
    }

    /// Concatenate every regular file in `dir`.
    fn read_log_files(dir: &Path) -> String {
        let mut contents = String::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.path().is_file() {
                contents.push_str(&std::fs::read_to_string(entry.path()).unwrap());
            }
        }
        contents
    }

    #[test]
    fn redacts_equals_and_colon_shapes() {
        let fake = FAKE_CREDENTIAL;

        assert_eq!(
            redact_text(&assignment(FAKE_KEY, fake)),
            assignment(FAKE_KEY, REDACTED)
        );
        assert_eq!(
            redact_text(&colon_pair(FAKE_KEY, fake)),
            colon_pair(FAKE_KEY, REDACTED)
        );
        assert_eq!(
            redact_text(&format!("{FAKE_KEY} = {fake}")),
            format!("{FAKE_KEY} = {REDACTED}")
        );
        assert_eq!(
            redact_text(&assignment("client_secret", fake)),
            assignment("client_secret", REDACTED)
        );
        assert_eq!(
            redact_text(&format!("failed {} then retry=3", assignment("seed", fake))),
            format!("failed {} then retry=3", assignment("seed", REDACTED))
        );
    }

    #[test]
    fn redacts_json_values_and_keeps_valid_json() {
        let input = format!(
            r#"{{"{key}":"{fake}","user":"sam","{refresh}": "{fake}"}}"#,
            key = FAKE_KEY,
            refresh = "refresh_token",
            fake = FAKE_CREDENTIAL,
        );
        let expected = format!(
            r#"{{"{key}":"{REDACTED}","user":"sam","{refresh}": "{REDACTED}"}}"#,
            key = FAKE_KEY,
            refresh = "refresh_token",
        );

        assert_eq!(redact_text(&input), expected);

        let bare = format!(r#"{{"{key}":null}}"#, key = "token");
        assert_eq!(
            redact_text(&bare),
            format!(r#"{{"{key}":"{REDACTED}"}}"#, key = "token")
        );
    }

    #[test]
    fn redacts_bearer_credentials() {
        let scheme = "Bearer";
        let fake = FAKE_CREDENTIAL;

        assert_eq!(
            redact_text(&format!("Authorization: {scheme} {fake}")),
            format!("Authorization: {REDACTED}")
        );
        assert_eq!(
            redact_text(&format!("sent {scheme} {fake} upstream")),
            format!("sent {scheme} {REDACTED} upstream")
        );
    }

    #[test]
    fn redaction_is_case_insensitive() {
        let fake = FAKE_CREDENTIAL;

        assert_eq!(
            redact_text(&assignment("API_KEY", fake)),
            assignment("API_KEY", REDACTED)
        );
        assert_eq!(
            redact_text(&colon_pair("ToKeN", fake)),
            colon_pair("ToKeN", REDACTED)
        );
        assert_eq!(
            redact_text(&format!("{} {fake}", "BEARER")),
            format!("{} {REDACTED}", "BEARER")
        );
        assert_eq!(
            redact_text(&assignment("PrivateKey", fake)),
            assignment("PrivateKey", REDACTED)
        );
    }

    #[test]
    fn redacts_every_sensitive_key() {
        for key in SENSITIVE_KEYS {
            assert_eq!(
                redact_text(&assignment(key, FAKE_CREDENTIAL)),
                assignment(key, REDACTED),
                "key `{key}` was not redacted"
            );
        }
    }

    #[test]
    fn leaves_ordinary_words_and_text_unchanged() {
        let text = "secretary=alice tokens=5 monkey=banana passwordless=true; \
                    token bucket, seed drill";

        assert_eq!(redact_text(text), text);
        assert_eq!(
            redact_text("plain message with no secrets"),
            "plain message with no secrets"
        );
    }

    #[test]
    fn default_logging_config_is_info_and_files_without_a_directory() {
        let config = LoggingConfig::default();

        assert_eq!(config.level, "info");
        assert!(!config.json);
        assert!(config.file_enabled);
        assert!(config.log_dir.is_none());
        assert!(config.max_files.is_none());
    }

    #[test]
    fn init_logging_writes_redacted_line_and_rejects_second_init() {
        let dir = unique_temp_dir("init");
        let config = LoggingConfig {
            level: "info".to_owned(),
            json: false,
            file_enabled: true,
            log_dir: Some(dir.clone()),
            max_files: Some(3),
        };

        let guard = init_logging(&config).unwrap();
        assert!(dir.is_dir(), "log directory was not created");

        let secret_line = assignment(FAKE_KEY, FAKE_CREDENTIAL);
        tracing::info!(payload = %secret_line, "fake credential smoke");
        drop(guard);

        let contents = read_log_files(&dir);
        assert!(
            contents.contains("fake credential smoke"),
            "log line missing from file: {contents}"
        );
        assert!(
            contents.contains(&assignment(FAKE_KEY, REDACTED)),
            "value was not redacted: {contents}"
        );
        assert!(
            !contents.contains(FAKE_CREDENTIAL),
            "raw fake credential leaked into the log file: {contents}"
        );

        let second = init_logging(&config);
        assert!(
            matches!(second, Err(LoggingError::AlreadyInitialized(_))),
            "second global init must return an error"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_file_logging_does_not_create_the_directory() {
        let dir = unique_temp_dir("disabled");
        let config = LoggingConfig {
            level: "info".to_owned(),
            json: false,
            file_enabled: false,
            log_dir: Some(dir.clone()),
            max_files: None,
        };

        let (_subscriber, guard) = build_subscriber(&config).unwrap();

        assert!(
            guard.is_none(),
            "a disabled file sink must not spawn a writer"
        );
        assert!(
            !dir.exists(),
            "a disabled file sink must not create the directory"
        );
    }

    #[test]
    fn json_file_logs_are_one_object_per_line_and_redacted() {
        let dir = unique_temp_dir("json");
        let config = LoggingConfig {
            level: "info".to_owned(),
            json: true,
            file_enabled: true,
            log_dir: Some(dir.clone()),
            max_files: None,
        };

        let (subscriber, guard) = build_subscriber(&config).unwrap();
        let secret_line = assignment(FAKE_KEY, FAKE_CREDENTIAL);
        let dispatch = tracing::dispatcher::Dispatch::new(subscriber);
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::info!(payload = %secret_line, "json smoke");
        });
        drop(guard);

        let contents = read_log_files(&dir);
        assert_eq!(
            contents.lines().count(),
            1,
            "expected exactly one JSON line: {contents}"
        );
        assert!(
            contents.contains("\"level\":\"INFO\""),
            "missing level: {contents}"
        );
        assert!(
            contents.contains("\"message\":\"json smoke\""),
            "missing message: {contents}"
        );
        assert!(
            contents.contains(&assignment(FAKE_KEY, REDACTED)),
            "value was not redacted: {contents}"
        );
        assert!(
            !contents.contains(FAKE_CREDENTIAL),
            "raw fake credential leaked into the JSON log: {contents}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
