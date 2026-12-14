//! Tracing setup, secret redaction, and rolling file logs.
//!
//! [`init_logging`] installs one process-wide subscriber built from three
//! pieces:
//!
//! - a human-readable `fmt` layer on stderr, unless [`LoggingConfig::console`] is
//!   off,
//! - optional daily rolling file logs under [`LoggingConfig::log_dir`],
//! - an [`EnvFilter`] built from [`LoggingConfig::level`].
//!
//! Every rendered line, on both sinks, passes through [`redact_text`] before it
//! is written, so values for sensitive keys (`api_key`, `token`, `password`,
//! `authorization`, `webhook_url`, ...), request-URL query parameters, and
//! header-like values are replaced with `[REDACTED]` before they can reach a
//! terminal, a log file, or a pasted bug report. Redaction is applied to the
//! final formatted line rather than to individual fields, so it also catches
//! secrets embedded in free-text messages.
//!
//! On Unix, log files are created with owner-only permissions (`0o600`), so a
//! file that slipped past the redactor is still unreadable by other local
//! users.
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
///
/// This is the structured-credential half of the audit's P1-10 list. Names are
/// compared case-insensitively and in full, or on the last segment of a dotted
/// path, so `api_key`, `API_KEY`, and `config.api_key` all match. URL query
/// names and header names are covered by [`is_query_value_key`] and
/// [`is_line_value_key`] instead.
const SENSITIVE_KEYS: [&str; 34] = [
    "api_key",
    "apikey",
    "access_token",
    "auth",
    "authorization",
    "bearer",
    "client_secret",
    "cookie",
    "credential",
    "credentials",
    "dsn",
    "key",
    "mnemonic",
    "passphrase",
    "passwd",
    "password",
    "private_key",
    "privatekey",
    "pwd",
    "refresh_token",
    "sas",
    "secret",
    "seed",
    "session",
    "session_id",
    "set_cookie",
    "signature",
    "token",
    "webhook_url",
    "webhookurl",
    "access-token",
    "api-key",
    "auth-token",
    "secret-key",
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
    /// Write to stderr beside the file (default). Without a file the log always
    /// goes to stderr.
    pub console: bool,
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
            console: true,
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
    /// The log file could not be created with owner-only permissions.
    #[error("could not create log file `{path}`")]
    CreateLogFile {
        /// File that failed to be created.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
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
                .with(config.console.then(console_layer))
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
                .with(config.console.then(console_layer))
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
///
/// The day's file is created owner-only (Unix) before the inner appender opens
/// it; [`SecureAppender`] repeats that on every rotation.
fn build_appender(
    directory: &Path,
    max_files: Option<usize>,
) -> Result<SecureAppender, LoggingError> {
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

    let day = utc_day_number(SystemTime::now());
    let path = directory.join(log_file_name(day));
    create_log_file(&path).map_err(|source| LoggingError::CreateLogFile { path, source })?;

    let inner = builder
        .build(directory)
        .map_err(|source| LoggingError::OpenLogFile {
            path: directory.to_path_buf(),
            source,
        })?;

    Ok(SecureAppender::new(inner, directory, day))
}

/// A daily rolling appender that creates every file owner-only on Unix.
///
/// `tracing-appender` opens log files with `OpenOptions::default()`, which
/// yields mode `0o644` under the usual umask and exposes no hook to change it.
/// This wrapper creates the day's file first with `OpenOptionsExt::mode(0o600)`
/// and repeats that whenever the UTC date changes, so the midnight rotation
/// cannot produce a world-readable file either.
struct SecureAppender {
    inner: RollingFileAppender,
    directory: PathBuf,
    /// UTC day number of the file the inner appender currently has open.
    day: i64,
}

impl SecureAppender {
    fn new(inner: RollingFileAppender, directory: &Path, day: i64) -> Self {
        Self {
            inner,
            directory: directory.to_path_buf(),
            day,
        }
    }

    /// Create the current day's file if the open one is stale.
    fn ensure_current_file(&mut self) -> std::io::Result<()> {
        let today = utc_day_number(SystemTime::now());
        if today != self.day {
            create_log_file(&self.directory.join(log_file_name(today)))?;
            self.day = today;
        }
        Ok(())
    }
}

impl std::io::Write for SecureAppender {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.ensure_current_file()?;
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Create `path` if it does not exist, owner-only on Unix.
///
/// `append(true)` keeps an existing file untouched, and `mode` only applies at
/// creation, so this never widens permissions a user set deliberately. On
/// non-Unix targets the mode call compiles out and behaviour is unchanged.
fn create_log_file(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path).map(drop)
}

/// Days since the Unix epoch in UTC; `0` if the clock is before the epoch.
fn utc_day_number(now: SystemTime) -> i64 {
    now.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs() / 86_400).ok())
        .unwrap_or_default()
}

/// The name the rolling appender uses for `day`: `algopal.YYYY-MM-DD.log`.
///
/// `Rotation::DAILY` formats the UTC date between the prefix and the suffix as
/// `{prefix}.{YYYY-MM-DD}.{suffix}`; this helper must keep matching that shape
/// or the pre-created file would not be the one the appender opens.
fn log_file_name(day: i64) -> String {
    let (year, month, day_of_month) = civil_date(day);
    format!("{LOG_FILE_PREFIX}.{year:04}-{month:02}-{day_of_month:02}.{LOG_FILE_SUFFIX}")
}

/// The daily log files in `directory`, oldest first. A directory that does not
/// exist has none.
///
/// # Errors
///
/// Returns the I/O error when the directory exists and cannot be read.
pub fn log_files(directory: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(directory) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(is_log_file_name)
        {
            files.push(path);
        }
    }
    // The date is in the name, so the order of names is the order of days.
    files.sort();
    Ok(files)
}

/// Whether `name` is one that [`log_file_name`] gives.
fn is_log_file_name(name: &str) -> bool {
    name.strip_prefix(LOG_FILE_PREFIX)
        .and_then(|rest| rest.strip_suffix(LOG_FILE_SUFFIX))
        .and_then(|rest| rest.strip_prefix('.')?.strip_suffix('.'))
        .is_some_and(|day| {
            day.len() == 10
                && day.bytes().enumerate().all(|(index, byte)| match index {
                    4 | 7 => byte == b'-',
                    _ => byte.is_ascii_digit(),
                })
        })
}

/// Civil UTC date for a count of days since 1970-01-01.
///
/// Howard Hinnant's `civil_from_days` algorithm: pure integer arithmetic, so
/// this needs no dependency and cannot disagree with the appender's UTC date.
fn civil_date(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch.saturating_add(719_468);
    let era = if z >= 0 { z } else { z.saturating_sub(146_096) } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (
        year,
        u32::try_from(month).unwrap_or_default(),
        u32::try_from(day).unwrap_or_default(),
    )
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

/// Replace sensitive values in `input` with `[REDACTED]`.
///
/// The redactor exists so a credential cannot reach a terminal, a rolling log
/// file, or a pasted bug report. It is a pure function: it never panics, is
/// linear in the length of `input`, and runs no backtracking regex, so a very
/// long line costs one pass rather than a blow-up.
///
/// Recognised shapes:
///
/// - assignments: `key`/`value` pairs separated by `=` or `:`, quoted JSON
///   fields, and dotted paths such as `config.api_key`. The value is masked and
///   quotes are preserved, so a JSON document stays valid;
/// - request URLs: the value of a query parameter whose final name segment is a
///   credential word (`api_key`, `X-Amz-Signature`, `id_token`) is masked up to
///   the next `&`, `#`, quote, or whitespace;
/// - headers: the value of `Authorization`, `Proxy-Authorization`,
///   `Authentication`, `Cookie`, `Set-Cookie`, `X-Api-Key`, `X-Auth-Token`, and
///   similar names — matched whole, hyphenated, or as a dotted path — runs to
///   the end of the line, because an `Authorization` value is one value that
///   contains a space between the scheme and the credential;
/// - authentication schemes: the credential after a bare `Bearer` in free text,
///   and the whole value after an authorization key, which covers `Basic`,
///   `Digest`, and API-key schemes too.
///
/// Matching is case-insensitive and only whole key names match, so ordinary
/// words such as `secretary`, `tokens`, and `passwordless` pass through.
#[must_use]
pub fn redact_text(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    let mut cursor = 0;

    while cursor < input.len() {
        if let Some(found) = secret_at(input, cursor) {
            let (value_start, value_quote, key_quote, kind) = match found {
                SecretMatch::Assignment {
                    value_start,
                    quote,
                    key_quote,
                    kind,
                } => (value_start, quote, key_quote, kind),
                SecretMatch::Bearer { value_start } => (value_start, None, None, MatchKind::Token),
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

            let end = value_end(input, value_start, value_quote, kind);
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
    /// A key/separator/value sequence: a field, a query parameter, or a header.
    Assignment {
        /// Offset of the first byte of the value.
        value_start: usize,
        /// Quote character around the value, when present.
        quote: Option<char>,
        /// Quote character around the key, when present.
        key_quote: Option<char>,
        /// How far the value extends.
        kind: MatchKind,
    },
    /// A bare `Bearer` credential in free text.
    Bearer {
        /// Offset of the first byte of the credential.
        value_start: usize,
    },
}

/// How far a matched value extends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchKind {
    /// One token: ends at whitespace or a structural delimiter.
    Token,
    /// One URL query value: ends at `&`, `#`, a quote, or whitespace.
    Query,
    /// The rest of the line: header values may contain spaces.
    Line,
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
    let name_end = index;
    if name_end == name_start {
        return None;
    }

    if let Some(quote) = key_quote {
        if !input[index..].starts_with(quote) {
            return None;
        }
        index += quote.len_utf8();
    }

    index = skip_horizontal_whitespace(input, index);
    let separator = match input.as_bytes().get(index) {
        Some(b'=') => '=',
        Some(b':') => ':',
        _ => return None,
    };
    index += 1;

    let name = &input[name_start..name_end];
    let last = last_key_segment(name);
    // A dotted config path matches on its credential-looking tail
    // (`config.ai.api_key`), while a plain name matches as a whole.
    let sensitive = is_sensitive_key(name) || is_sensitive_key(last);
    let header = is_line_value_key(last);
    let query = separator == '=' && is_query_value_key(last);
    if !(sensitive || header || query) {
        return None;
    }

    let kind = if header {
        MatchKind::Line
    } else if separator == '=' {
        MatchKind::Query
    } else {
        MatchKind::Token
    };

    let value_start = skip_horizontal_whitespace(input, index);
    Some(SecretMatch::Assignment {
        value_start,
        quote: value_quote(input, value_start),
        key_quote,
        kind,
    })
}

/// Match a bare `Bearer` credential at `start`.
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

/// Offset of the first byte after the value that starts at `start`.
fn value_end(input: &str, start: usize, quote: Option<char>, kind: MatchKind) -> usize {
    if let Some(quote) = quote {
        return quoted_end(input, start, quote);
    }

    match kind {
        MatchKind::Query => query_value_end(input, start),
        MatchKind::Line => line_end(input, start),
        MatchKind::Token => token_end(input, start),
    }
}

/// A token value, extended over a trailing `Bearer`/`Basic` credential.
fn token_end(input: &str, start: usize) -> usize {
    let end = take_token(input, start);
    if end > start && is_auth_scheme(&input[start..end]) {
        let credential_start = skip_horizontal_whitespace(input, end);
        let credential_end = take_token(input, credential_start);
        if credential_end > credential_start {
            return credential_end;
        }
    }
    end
}

/// A query-parameter value: stops at the next parameter, a fragment, a quote,
/// or whitespace, and swallows a following credential when the value is itself
/// an authentication scheme.
fn query_value_end(input: &str, start: usize) -> usize {
    let end = take_query_token(input, start);
    if end > start && is_auth_scheme(&input[start..end]) {
        let credential_start = skip_horizontal_whitespace(input, end);
        let credential_end = take_query_token(input, credential_start);
        if credential_end > credential_start {
            return credential_end;
        }
    }
    end
}

/// End of a query value token: stops at `&`, `#`, a quote, or whitespace.
fn take_query_token(input: &str, start: usize) -> usize {
    for (offset, ch) in input[start..].char_indices() {
        if matches!(ch, '&' | '#' | '"' | '\'') || ch.is_whitespace() {
            return start + offset;
        }
    }
    input.len()
}

/// The rest of the line, without its terminator.
fn line_end(input: &str, start: usize) -> usize {
    for (offset, ch) in input[start..].char_indices() {
        if matches!(ch, '\n' | '\r') {
            return start + offset;
        }
    }
    input.len()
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

/// Whether a byte can appear in a field name. Dots are included so a dotted
/// path such as `config.ai.api_key` is matched as one name.
fn is_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' || byte == b'.'
}

/// Whether a character can appear in a field name.
fn is_key_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.'
}

/// Whether `start` begins a field name rather than sitting inside one.
fn at_key_boundary(input: &str, start: usize) -> bool {
    input[..start]
        .chars()
        .next_back()
        .is_none_or(|previous| !is_key_char(previous))
}

/// The part of a (possibly dotted) key after its last dot.
fn last_key_segment(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// Whether `name` is one of the field names that must be redacted.
fn is_sensitive_key(name: &str) -> bool {
    SENSITIVE_KEYS
        .iter()
        .any(|key| name.eq_ignore_ascii_case(key))
}

/// Query-parameter names whose value is a credential.
///
/// Matched on the final segment, so `id_token`, `X-Amz-Signature`, and
/// `client_secret` are covered without listing every vendor prefix.
fn is_query_value_key(name: &str) -> bool {
    const WORDS: [&str; 7] = [
        "key",
        "token",
        "secret",
        "password",
        "passphrase",
        "signature",
        "credential",
    ];
    let normalized = name.to_ascii_lowercase().replace('-', "_");
    WORDS.iter().any(|word| has_suffix(&normalized, word))
}

/// Header names whose value runs to the end of the line.
fn is_line_value_key(name: &str) -> bool {
    let normalized = name.to_ascii_lowercase().replace('_', "-");
    matches!(
        normalized.as_str(),
        "authorization" | "proxy-authorization" | "authentication" | "cookie" | "set-cookie"
    ) || has_suffix(&normalized, "api-key")
        || has_suffix(&normalized, "auth-token")
        || has_suffix(&normalized, "access-token")
        || has_suffix(&normalized, "secret-key")
}

/// Whether `name` ends with a separator followed by `suffix`.
///
/// A bare `suffix` does not count: `api-key` is a credential field name, while
/// `x-api-key` is the header, and only the latter should mask to end of line.
fn has_suffix(name: &str, suffix: &str) -> bool {
    name.len() > suffix.len()
        && name.ends_with(suffix)
        && matches!(
            name.as_bytes()[name.len() - suffix.len() - 1],
            b'-' | b'_' | b'.'
        )
}

/// Whether the character at `start` opens a quoted value.
fn value_quote(input: &str, start: usize) -> Option<char> {
    match input[start..].chars().next() {
        Some('"') => Some('"'),
        Some('\'') => Some('\''),
        _ => None,
    }
}

/// Whether `token` introduces a separate credential after an auth scheme.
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

    /// A URL query parameter, built at runtime for the same reason.
    fn query(key: &str, value: &str) -> String {
        format!("?{key}={value}")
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
    fn leaves_ordinary_lines_unchanged() {
        let mut lines = vec![
            "GET /v1/bars?symbol=BTC-USD&limit=100 status=200 elapsed_ms=12".to_owned(),
            "secretary=available tokens=remaining monkey=banana passwordless=login".to_owned(),
            "token bucket, seed drill".to_owned(),
            "plain message with no secrets".to_owned(),
        ];
        lines.push(assignment("config.risk.max_daily_loss_pct", "2.0"));
        lines.push(assignment("auth.mode", "quiet"));

        for text in lines {
            assert_eq!(redact_text(&text), text, "{text:?} must pass through");
        }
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
            console: true,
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
            console: true,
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
            console: false,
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

    #[test]
    fn redacts_url_query_parameters() {
        let fake = FAKE_CREDENTIAL;
        let url = format!(
            "GET https://api.example.test/v1/bars{}&symbol=BTC-USD&limit=100",
            query("api_key", fake)
        );

        let redacted = redact_text(&url);

        assert!(!redacted.contains(fake), "credential leaked: {redacted}");
        assert!(
            redacted.contains(&query("api_key", REDACTED)),
            "query value was not masked: {redacted}"
        );
        assert!(
            redacted.contains("symbol=BTC-USD") && redacted.contains("limit=100"),
            "ordinary parameters must survive: {redacted}"
        );

        let signed = format!(
            "GET https://bucket.example.test/object{}",
            query("X-Amz-Signature", fake)
        );
        assert!(
            !redact_text(&signed).contains(fake),
            "signed URL parameter leaked"
        );
    }

    #[test]
    fn redacts_header_values_with_dotted_and_hyphenated_names() {
        let fake = FAKE_CREDENTIAL;

        assert_eq!(
            redact_text(&format!("X-Api-Key: {fake}")),
            format!("X-Api-Key: {REDACTED}")
        );
        assert_eq!(
            redact_text(&format!("request.header.authorization: {fake}")),
            format!("request.header.authorization: {REDACTED}")
        );

        let proxy = format!("Proxy-Authorization: Basic {fake} trailing words");
        let redacted = redact_text(&proxy);
        assert!(!redacted.contains(fake), "scheme value leaked: {redacted}");
        assert_eq!(redacted, format!("Proxy-Authorization: {REDACTED}"));
    }

    #[test]
    fn redacts_authentication_scheme_values() {
        let fake = FAKE_CREDENTIAL;

        let free_text = format!("retrying with Bearer {fake} after 500");
        assert_eq!(
            redact_text(&free_text),
            format!("retrying with Bearer {REDACTED} after 500")
        );

        let structured = assignment("token", &format!("Bearer {fake}"));
        assert_eq!(
            redact_text(&structured),
            assignment("token", REDACTED),
            "a scheme and its credential are one value"
        );
    }

    #[test]
    fn redacts_structured_credential_fields() {
        let fake = FAKE_CREDENTIAL;

        let key = "api_key";
        let nested = "password";
        let json =
            format!(r#"{{"{key}": "{fake}","nested":{{"{nested}": "{fake}"}},"user":"sam"}}"#);

        let redacted = redact_text(&json);

        assert!(
            !redacted.contains(fake),
            "JSON credential leaked: {redacted}"
        );
        assert_eq!(
            redacted.matches(REDACTED).count(),
            2,
            "both credential fields must be masked: {redacted}"
        );
        assert!(
            redacted.contains(r#""user":"sam""#),
            "non-sensitive fields must survive: {redacted}"
        );

        let logfmt = format!("user=sam {}", assignment("refresh_token", fake));
        assert_eq!(
            redact_text(&logfmt),
            format!("user=sam {}", assignment("refresh_token", REDACTED))
        );
    }

    #[test]
    fn redaction_is_linear_and_handles_a_very_long_line() {
        let fake = FAKE_CREDENTIAL;
        let padding = "x".repeat(1_000_000);
        let line = format!("{padding} {}", assignment(FAKE_KEY, fake));

        let redacted = redact_text(&line);

        assert!(redacted.len() < line.len());
        assert!(redacted.ends_with(&assignment(FAKE_KEY, REDACTED)));
        assert!(!redacted.contains(fake));

        let ordinary = "tokenless=true status=ok ".repeat(200_000);
        assert_eq!(redact_text(&ordinary), ordinary);
    }

    #[test]
    fn log_file_name_matches_the_daily_rotation_format() {
        assert_eq!(log_file_name(0), "algopal.1970-01-01.log");
        assert_eq!(log_file_name(19_782), "algopal.2024-02-29.log");
        assert_eq!(log_file_name(20_796), "algopal.2026-12-09.log");
    }

    #[test]
    fn the_log_files_are_found_again_in_the_order_of_their_days() {
        let dir = unique_temp_dir("files");
        assert_eq!(log_files(&dir).unwrap(), Vec::<PathBuf>::new());
        std::fs::create_dir_all(&dir).unwrap();
        let days = [20_796, 0, 19_782].map(|day| dir.join(log_file_name(day)));
        let others = [
            "algopal.log",
            "algopal.2026-12-9.log",
            "algopal.2026-12-09.txt",
        ];
        for path in days
            .iter()
            .cloned()
            .chain(others.map(|name| dir.join(name)))
        {
            std::fs::write(path, "").unwrap();
        }
        let [newest, oldest, middle] = days;
        assert_eq!(log_files(&dir).unwrap(), [oldest, middle, newest]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn log_files_are_owner_only_on_unix() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = unique_temp_dir("perms");
        let config = LoggingConfig {
            level: "info".to_owned(),
            json: false,
            console: true,
            file_enabled: true,
            log_dir: Some(dir.clone()),
            max_files: None,
        };

        let guard = init_logging(&config).unwrap();
        tracing::info!("owner-only smoke");
        drop(guard);

        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "log file {path:?} must be owner-only");
            checked += 1;
        }
        assert_eq!(checked, 1, "expected exactly one log file in {dir:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
