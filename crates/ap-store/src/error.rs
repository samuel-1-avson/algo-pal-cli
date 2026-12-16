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

    /// The file uses an older schema that must be migrated explicitly with
    /// `algopal store migrate` before this build opens it.
    #[error(
        "event-store schema version {found} needs migration to {wanted}; run `algopal store migrate`"
    )]
    MigrationRequired {
        /// The `user_version` found in the file.
        found: i64,
        /// The schema version this build writes.
        wanted: i64,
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

    /// A stored snapshot's body does not match its stored hash, or a column
    /// has a type or length the schema does not allow.
    #[error("snapshot at seq {seq} is corrupt: its body or metadata is invalid")]
    CorruptSnapshot {
        /// The snapshot's `seq`, or 0 when the row's own `seq` is unreadable.
        seq: u64,
    },

    /// A stored snapshot uses a format this build does not know.
    #[error("snapshot at seq {seq} has format {format}; this build supports {supported}")]
    SnapshotFormat {
        /// The snapshot's `seq`.
        seq: u64,
        /// The format found in the row.
        format: u32,
        /// The newest snapshot format this build writes and reads.
        supported: u32,
    },

    /// There is nothing to snapshot because the projection has applied no
    /// event.
    #[error("nothing to snapshot: the projection has not applied any event")]
    NothingToSnapshot,

    /// The projection is ahead of the log, so a snapshot would cover an event
    /// that does not exist.
    #[error("cannot snapshot seq {seq}: the log head is seq {head}")]
    SnapshotAhead {
        /// The projection's `last_seq`.
        seq: u64,
        /// The log's head `seq`.
        head: u64,
    },

    /// A snapshot cadence of zero is meaningless: every event would match.
    #[error("snapshot cadence must be at least 1, got 0")]
    InvalidCadence,

    /// Snapshot retention must keep at least one row.
    #[error("snapshot retention must keep at least 1 row, got {keep}")]
    InvalidRetention {
        /// The rejected retention count.
        keep: usize,
    },

    /// The log is not at the head the writer validated against, so another
    /// writer appended in between (AP-007). Nothing was written.
    #[error(
        "the ledger is at seq {found}, not at {expected} where this process left it: another process wrote to it. \
         Nothing was written; run the command again, or restart the daemon if it reports this"
    )]
    HeadMoved {
        /// The head the writer validated its entries against.
        expected: u64,
        /// The head the log has.
        found: u64,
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
