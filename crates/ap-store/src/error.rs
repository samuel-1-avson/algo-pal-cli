//! The error type of the event store.
//!
//! Errors carry context (the `seq` and the event `kind`) but never payload
//! contents, so they are safe to log and to show in `--json` output.

/// Everything that can go wrong while opening, appending to, or reading the
/// event store.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// SQLite reported an error.
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// A connection pragma did not take the value the store requires.
    #[error("PRAGMA {pragma} is {found:?}; the event store requires {expected}")]
    Pragma {
        /// Pragma name, for example `journal_mode`.
        pragma: &'static str,
        /// The value the store requires.
        expected: &'static str,
        /// The value SQLite reported.
        found: String,
    },

    /// The file's `PRAGMA user_version` is a schema this build does not know.
    #[error("unsupported event-store schema version {found}; this build supports {supported}")]
    UnsupportedSchema {
        /// The `user_version` found in the file.
        found: i64,
        /// The newest schema version this build supports.
        supported: i64,
    },

    /// An entry could not be serialized to JSON.
    #[error("{kind} event for seq {seq} could not be serialized: {source}")]
    Serialize {
        /// The `seq` the entry would have received.
        seq: u64,
        /// The event `kind` tag.
        kind: &'static str,
        /// The serializer's error.
        #[source]
        source: serde_json::Error,
    },

    /// An entry does not survive a canonical JSON round trip, so its stored
    /// payload would not describe it exactly (for example a `NaN` float).
    #[error("{kind} event for seq {seq} does not survive a canonical JSON round trip")]
    NonCanonical {
        /// The `seq` the entry would have received.
        seq: u64,
        /// The event `kind` tag.
        kind: &'static str,
    },

    /// An entry's `causation_seq` does not point at an earlier stored event.
    #[error(
        "{kind} event for seq {seq} has causation_seq {causation_seq}; \
         it must be at least 1 and below {seq}"
    )]
    InvalidCausation {
        /// The `seq` the entry would have received.
        seq: u64,
        /// The event `kind` tag.
        kind: &'static str,
        /// The rejected `causation_seq`.
        causation_seq: u64,
    },

    /// A stored row cannot be decoded.
    #[error("stored event at seq {seq} is corrupt: {reason}")]
    Corrupt {
        /// The row's `seq`.
        seq: u64,
        /// What is wrong, without the payload contents.
        reason: String,
    },

    /// A number does not fit in a SQLite `INTEGER` (a signed 64-bit value).
    #[error("{what} {value} does not fit in a SQLite integer")]
    OutOfRange {
        /// Which value overflowed, for example `seq`.
        what: &'static str,
        /// The value.
        value: u64,
    },
}

/// Describes a JSON parse error without quoting the input.
///
/// `serde_json` messages can echo fragments of the payload, so only the error
/// category and position are kept.
pub(crate) fn describe_json_error(error: &serde_json::Error) -> String {
    format!(
        "{:?} error at line {}, column {}",
        error.classify(),
        error.line(),
        error.column()
    )
}
