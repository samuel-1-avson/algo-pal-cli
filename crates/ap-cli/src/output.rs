//! Rendering of command results.
//!
//! Human output is plain text: results on stdout, failures on stderr. Machine
//! output, selected with the global `--json` flag, is exactly one JSON object
//! per invocation with `schema` `algopal.cli.v1`:
//!
//! ```json
//! {"schema":"algopal.cli.v1","command":"config path","status":"ok","ok":true,"data":{...}}
//! {"schema":"algopal.cli.v1","command":"order preview","status":"blocked","ok":false,"data":{...}}
//! {"schema":"algopal.cli.v1","command":"plugin list","status":"unimplemented","ok":false,"availableIn":"Phase 7","error":{...}}
//! {"schema":"algopal.cli.v1","command":"config validate","status":"error","ok":false,"error":{"kind":"validation","field":"mode","message":"..."}}
//! ```
//!
//! `status` is one of `ok`, `blocked`, `unimplemented`, or `error`, and `ok` is
//! `true` only for `ok`. Implemented commands carry `data`; planned ones
//! carry `availableIn`; refusals and failures carry the evidence or the typed
//! error. The envelope is versioned so scripts, tests, and coding agents can
//! rely on it.

#![allow(clippy::print_stdout)]

use std::io::Write;

use serde_json::{Map, Value};

use crate::error::CliError;

/// Value of the `schema` field in every machine-readable response.
pub const SCHEMA: &str = "algopal.cli.v1";

/// What a dispatched command produced.
#[derive(Debug)]
pub enum Outcome {
    /// The command ran to completion; `data` is its machine payload.
    Done {
        /// Object placed under `data` in the JSON envelope.
        data: Value,
    },
    /// The command completed but refused the request, for example a risk
    /// block or a broken audit chain; `data` carries the evidence.
    Blocked {
        /// Object placed under `data` in the JSON envelope.
        data: Value,
    },
    /// The command failed with a typed error after dispatch, so the caller
    /// still chooses the process exit status.
    Failure {
        /// The failure to render.
        error: CliError,
    },
    /// The command is only planned, and did nothing.
    Stub {
        /// Phase from `ROADMAP_AND_IMPLEMENTATION_PLAN` section 4 that brings it, if
        /// one is decided.
        phase: Option<u8>,
    },
}

/// Sink for human and machine output.
pub struct Output {
    json: bool,
    writer: Box<dyn Write>,
    closed: bool,
}

impl std::fmt::Debug for Output {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Output")
            .field("json", &self.json)
            .field("writer", &"<writer>")
            .field("closed", &self.closed)
            .finish()
    }
}

impl Output {
    /// Create a sink; `json` selects the machine envelope.
    #[must_use]
    pub fn new(json: bool, writer: Box<dyn Write>) -> Self {
        Self {
            json,
            writer,
            closed: false,
        }
    }

    /// Whether the reader of the human output is gone, as after `| head`. A
    /// command that prints for as long as somebody reads ends then.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// Returns `true` when machine-readable JSON output is enabled.
    #[must_use]
    pub const fn is_json(&self) -> bool {
        self.json
    }

    /// Print one human line. Does nothing in JSON mode.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error when stdout cannot be written.
    pub fn text(&mut self, line: &str) -> std::io::Result<()> {
        if self.json {
            Ok(())
        } else {
            let written = writeln!(self.writer, "{line}");
            self.closed |=
                matches!(&written, Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe);
            closed_pipe_is_ok(written)
        }
    }

    /// Write raw bytes, such as a completion script. Does nothing in JSON mode.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error when stdout cannot be written.
    pub fn raw(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if self.json {
            Ok(())
        } else {
            closed_pipe_is_ok(self.writer.write_all(bytes))
        }
    }

    /// Render the final result.
    ///
    /// In human mode a completed command has already written its output, so
    /// only stubs print here. In JSON mode this always emits the envelope.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error when stdout cannot be written.
    pub fn finish(&mut self, command: &str, outcome: Outcome) -> std::io::Result<()> {
        match outcome {
            Outcome::Done { data } => {
                if self.json {
                    let mut envelope = envelope(command, "ok", true);
                    envelope.insert("data".to_owned(), data);
                    self.emit(&Value::Object(envelope))
                } else {
                    Ok(())
                }
            }
            Outcome::Blocked { data } => {
                if self.json {
                    let mut envelope = envelope(command, "blocked", false);
                    envelope.insert("data".to_owned(), data);
                    self.emit(&Value::Object(envelope))
                } else {
                    Ok(())
                }
            }
            Outcome::Failure { error } => self.fail(command, &error),
            Outcome::Stub { phase } => {
                let phase = phase.map(|phase| format!("Phase {phase}"));
                let when = phase
                    .as_ref()
                    .map_or_else(String::new, |phase| format!(" for {phase}"));
                let message = format!("{command} is planned{when}. It does nothing in this build.");
                if self.json {
                    let mut error = Map::new();
                    error.insert("kind".to_owned(), Value::String("unimplemented".to_owned()));
                    error.insert("message".to_owned(), Value::String(message));
                    let mut envelope = envelope(command, "unimplemented", false);
                    envelope.insert(
                        "availableIn".to_owned(),
                        Value::String(phase.unwrap_or_else(|| "not scheduled".to_owned())),
                    );
                    envelope.insert("error".to_owned(), Value::Object(error));
                    self.emit(&Value::Object(envelope))
                } else {
                    closed_pipe_is_ok(writeln!(self.writer, "{message}"))
                }
            }
        }
    }

    /// Render a typed failure.
    ///
    /// In JSON mode this is an error envelope on stdout; in human mode it is a
    /// single stderr line.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error when stdout cannot be written.
    pub fn fail(&mut self, command: &str, error: &CliError) -> std::io::Result<()> {
        if self.json {
            let mut envelope = envelope(command, "error", false);
            envelope.insert("error".to_owned(), error.to_json());
            self.emit(&Value::Object(envelope))
        } else {
            write_stderr(&format!("error: {error}"))
        }
    }

    /// Write one compact JSON object followed by a newline.
    fn emit(&mut self, value: &Value) -> std::io::Result<()> {
        closed_pipe_is_ok(writeln!(self.writer, "{value}"))
    }
}

/// Write one line to stdout.
///
/// # Errors
///
/// Returns the underlying I/O error when stdout cannot be written; a closed
/// downstream pipe is treated as success.
pub fn write_stdout(line: &str) -> std::io::Result<()> {
    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    closed_pipe_is_ok(writeln!(handle, "{line}"))
}

/// Write one line to stderr, the human channel for failures.
///
/// # Errors
///
/// Returns the underlying I/O error when stderr cannot be written.
pub fn write_stderr(line: &str) -> std::io::Result<()> {
    let stderr = std::io::stderr();
    let mut handle = stderr.lock();
    closed_pipe_is_ok(writeln!(handle, "{line}"))
}

/// Treat a closed downstream pipe as success: `algopal ... | head` is normal.
fn closed_pipe_is_ok(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

/// Start an envelope with the invariant fields.
fn envelope(command: &str, status: &str, ok: bool) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("schema".to_owned(), Value::String(SCHEMA.to_owned()));
    map.insert("command".to_owned(), Value::String(command.to_owned()));
    map.insert("status".to_owned(), Value::String(status.to_owned()));
    map.insert("ok".to_owned(), Value::Bool(ok));
    map
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::cell::RefCell;
    use std::io::Write;
    use std::rc::Rc;

    use serde_json::{Value, json};

    use super::{Outcome, Output, SCHEMA};

    /// In-memory sink that the test keeps a handle to.
    #[derive(Debug, Clone, Default)]
    struct SharedBuffer(Rc<RefCell<Vec<u8>>>);

    impl SharedBuffer {
        fn text(&self) -> String {
            String::from_utf8(self.0.borrow().clone()).unwrap()
        }
    }

    impl Write for SharedBuffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn render(json_mode: bool, command: &str, outcome: Outcome) -> String {
        let buffer = SharedBuffer::default();
        let mut out = Output::new(json_mode, Box::new(buffer.clone()));
        out.finish(command, outcome).unwrap();
        buffer.text()
    }

    #[test]
    fn a_planned_command_says_that_it_does_nothing() {
        let text = render(false, "plugin list", Outcome::Stub { phase: Some(7) });
        assert_eq!(
            text,
            "plugin list is planned for Phase 7. It does nothing in this build.\n"
        );

        let text = render(false, "config edit", Outcome::Stub { phase: None });
        assert_eq!(
            text,
            "config edit is planned. It does nothing in this build.\n"
        );
    }

    #[test]
    fn stub_reports_unimplemented_and_not_ok_in_json_mode() {
        let text = render(true, "plugin list", Outcome::Stub { phase: Some(7) });
        let value: Value = serde_json::from_str(text.trim()).unwrap();

        assert_eq!(value["schema"], SCHEMA);
        assert_eq!(value["command"], "plugin list");
        assert_eq!(value["status"], "unimplemented");
        assert_eq!(value["availableIn"], "Phase 7");
        assert_eq!(value["ok"], false, "a stub must never report success");
        assert_eq!(value["error"]["kind"], "unimplemented");
        assert_eq!(
            value["error"]["message"],
            "plugin list is planned for Phase 7. It does nothing in this build."
        );
        assert!(value.get("data").is_none());

        let text = render(true, "config edit", Outcome::Stub { phase: None });
        let value: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(value["availableIn"], "not scheduled");
    }

    #[test]
    fn done_reports_ok_with_data_in_json_mode() {
        let text = render(
            true,
            "config path",
            Outcome::Done {
                data: json!({"configDir": "/tmp/algopal"}),
            },
        );
        let value: Value = serde_json::from_str(text.trim()).unwrap();

        assert_eq!(value["status"], "ok");
        assert_eq!(value["data"]["configDir"], "/tmp/algopal");
    }

    #[test]
    fn done_prints_nothing_extra_in_human_mode() {
        let text = render(false, "config path", Outcome::Done { data: json!({}) });

        assert!(text.is_empty());
    }

    #[derive(Debug)]
    struct ClosedPipe;

    impl Write for ClosedPipe {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "closed pipe",
            ))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_broken_pipe_marks_the_output_closed_without_failing_the_write() {
        let mut out = Output::new(false, Box::new(ClosedPipe));
        assert!(!out.is_closed());

        out.text("event one").unwrap();

        assert!(
            out.is_closed(),
            "a follow loop must see that its reader left"
        );
    }
}
