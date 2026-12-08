//! Schema v2 of the event store, the connection pragmas, and the
//! `PRAGMA user_version` migration runner.
//!
//! | `user_version` | Action on open |
//! | --- | --- |
//! | `0` | a new file: apply schema v1 then v2 in one transaction, then set it to `2` |
//! | `1` | apply schema v2 (the `snapshots` table) and set it to `2` |
//! | `2` | open as is |
//! | anything else | [`StoreError::UnsupportedSchema`] |
//!
//! A file written by this build therefore fails to open in a build that only
//! knows schema v1, instead of being read as if snapshots did not exist
//! (D-040 (1)).

use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior};

use crate::error::StoreError;

/// The schema version this build writes and reads.
pub const SCHEMA_VERSION: i64 = 2;

/// How long a connection waits for another handle's lock before failing.
pub const BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);

/// Schema v1. `seq` is the rowid, assigned explicitly by the writer.
const SCHEMA_V1: &str = "
CREATE TABLE events (
    seq            INTEGER PRIMARY KEY CHECK (seq >= 1),
    ts_ms          INTEGER NOT NULL,
    kind           TEXT    NOT NULL,
    actor          TEXT    NOT NULL,
    account        TEXT    NOT NULL,
    epoch          INTEGER NOT NULL,
    correlation_id TEXT,
    causation_seq  INTEGER,
    payload        TEXT    NOT NULL,
    prev_hash      BLOB    NOT NULL CHECK (length(prev_hash) = 32),
    hash           BLOB    NOT NULL CHECK (length(hash) = 32)
);

CREATE INDEX events_account_epoch_seq ON events (account, epoch, seq);

CREATE TRIGGER events_no_update BEFORE UPDATE ON events
BEGIN
    SELECT RAISE(ABORT, 'events are append-only');
END;

CREATE TRIGGER events_no_delete BEFORE DELETE ON events
BEGIN
    SELECT RAISE(ABORT, 'events are append-only');
END;
";

/// Schema v2: the snapshot cache (P5-T08, D-040).
///
/// `body` is canonical JSON of `{ format, seq, head_hash, projection }` and
/// `hash` is `BLAKE3(body)`. `head_hash` is the chain hash of the stored event
/// at `seq`, which binds the snapshot to one exact log. Snapshot rows are a
/// disposable cache, so they have no append-only triggers: replacing and
/// trimming them is the point.
const SCHEMA_V2: &str = "
CREATE TABLE snapshots (
    seq        INTEGER PRIMARY KEY CHECK (seq >= 1),
    format     INTEGER NOT NULL,
    head_hash  BLOB    NOT NULL CHECK (length(head_hash) = 32),
    body       TEXT    NOT NULL,
    hash       BLOB    NOT NULL CHECK (length(hash) = 32),
    created_ms INTEGER NOT NULL
);
";

/// Reads `PRAGMA user_version`.
pub(crate) fn user_version(conn: &Connection) -> Result<i64, StoreError> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

/// Fails unless `version` is a new file (`0`) or a schema this build can read
/// (`1` or [`SCHEMA_VERSION`]).
pub(crate) fn ensure_supported(version: i64) -> Result<(), StoreError> {
    if (0..=SCHEMA_VERSION).contains(&version) {
        Ok(())
    } else {
        Err(StoreError::UnsupportedSchema {
            found: version,
            supported: SCHEMA_VERSION,
        })
    }
}

/// Sets WAL, `synchronous=FULL` and foreign keys, and reads each value back.
///
/// The caller sets the busy timeout first, so the journal-mode switch waits
/// for another handle's lock instead of failing.
pub(crate) fn configure(conn: &Connection) -> Result<(), StoreError> {
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::Pragma {
            pragma: "journal_mode",
            expected: "wal",
            found: mode,
        });
    }

    conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")?;
    // `synchronous` reads back as a number: 2 is FULL.
    expect_int(conn, "synchronous", 2, "2 (FULL)")?;
    expect_int(conn, "foreign_keys", 1, "1 (ON)")?;
    Ok(())
}

/// Fails unless `PRAGMA <pragma>` reads back as `wanted`.
fn expect_int(
    conn: &Connection,
    pragma: &'static str,
    wanted: i64,
    expected: &'static str,
) -> Result<(), StoreError> {
    let found: i64 = conn.query_row(&format!("PRAGMA {pragma}"), [], |row| row.get(0))?;
    if found == wanted {
        Ok(())
    } else {
        Err(StoreError::Pragma {
            pragma,
            expected,
            found: found.to_string(),
        })
    }
}

/// Applies every schema step the file is missing, in one transaction.
///
/// The version is read again inside a `BEGIN IMMEDIATE` transaction, so two
/// handles opening the same new file cannot both create the schema. Existing
/// `events` rows are never rewritten: schema v2 only adds the `snapshots`
/// table.
pub(crate) fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = user_version(&tx)?;
    ensure_supported(version)?;
    if version == 0 {
        tx.execute_batch(SCHEMA_V1)?;
    }
    if version < SCHEMA_VERSION {
        tx.execute_batch(SCHEMA_V2)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    tx.commit()?;
    Ok(())
}
