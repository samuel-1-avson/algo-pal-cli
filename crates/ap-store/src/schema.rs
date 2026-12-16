//! Schema v3 of the event store, the connection pragmas, and the
//! `PRAGMA user_version` migration runner.
//!
//! | `user_version` | Action on open |
//! | --- | --- |
//! | `0` | a new file: apply schemas v1, v2 and v3, then set it to `3` |
//! | `1` or `2` | refuse with [`StoreError::MigrationRequired`]; run `algopal store migrate` |
//! | `3` | open as is |
//! | anything else | [`StoreError::UnsupportedSchema`] |
//!
//! A v2 build opening a v3 file fails with [`StoreError::UnsupportedSchema`]
//! instead of reporting a hash mismatch, and a v3 build refuses an unmigrated
//! v2 file until the explicit migration runs after its backup (DEC-05).

use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior};

use crate::error::StoreError;

/// The schema version this build writes and reads.
pub const SCHEMA_VERSION: i64 = 3;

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

/// Schema v3: the caller client column, signed into each entry's payload
/// (T-04, B-72). Old rows keep `NULL`; their payloads stay byte-identical.
const SCHEMA_V3: &str = "ALTER TABLE events ADD COLUMN caller_client TEXT;";

/// Reads `PRAGMA user_version`.
pub(crate) fn user_version(conn: &Connection) -> Result<i64, StoreError> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

/// Fails unless `version` is a new file (`0`) or [`SCHEMA_VERSION`]. Older
/// non-empty schemas require the explicit migration command.
pub(crate) fn ensure_supported(version: i64) -> Result<(), StoreError> {
    if version == 0 || version == SCHEMA_VERSION {
        Ok(())
    } else if (1..SCHEMA_VERSION).contains(&version) {
        Err(StoreError::MigrationRequired {
            found: version,
            wanted: SCHEMA_VERSION,
        })
    } else {
        ensure_supported_by(version, SCHEMA_VERSION)
    }
}

/// Checks a store version against a reader that supports `supported`, as an
/// older binary does when it opens a file written by a newer build.
///
/// # Errors
///
/// Returns [`StoreError::UnsupportedSchema`] when `version` is newer than
/// `supported` or otherwise outside the readable range.
pub fn ensure_supported_by(version: i64, supported: i64) -> Result<(), StoreError> {
    if version == 0 || (1..=supported).contains(&version) {
        Ok(())
    } else {
        Err(StoreError::UnsupportedSchema {
            found: version,
            supported,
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
/// Used only by the explicit `algopal store migrate` path (and for a brand-new
/// empty file). The version is read again inside a `BEGIN IMMEDIATE`
/// transaction, so two handles cannot both migrate the same file. Existing
/// `events` rows are never rewritten: v3 only adds the nullable
/// `caller_client` column; old payloads stay byte-identical.
pub(crate) fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = user_version(&tx)?;
    if !(0..=SCHEMA_VERSION).contains(&version) {
        return Err(StoreError::UnsupportedSchema {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version == 0 {
        tx.execute_batch(SCHEMA_V1)?;
    }
    if version < 2 {
        tx.execute_batch(SCHEMA_V2)?;
    }
    if version < 3 {
        let mut statement = tx.prepare("PRAGMA table_info(events)")?;
        let mut rows = statement.query([])?;
        let mut has_caller_client = false;
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            if name == "caller_client" {
                has_caller_client = true;
                break;
            }
        }
        drop(rows);
        drop(statement);
        if !has_caller_client {
            tx.execute_batch(SCHEMA_V3)?;
        }
    }
    if version < SCHEMA_VERSION {
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    tx.commit()?;
    Ok(())
}
