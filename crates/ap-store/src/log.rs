//! The append-only event log and its BLAKE3 hash chain (D-032).
//!
//! # Rows
//!
//! Each [`LedgerEntry`] becomes one row of the `events` table. `seq` starts at
//! 1 and grows by exactly 1 per row. `payload` is the canonical JSON of the
//! whole entry ([`crate::to_canonical_json`]). The other columns (`ts_ms`,
//! `kind`, `actor`, `caller_client`, `account`, `epoch`, `correlation_id`,
//! `causation_seq`)
//! are denormalized copies for indexing and queries. `verify` checks them
//! against the payload.
//!
//! # Hash chain
//!
//! ```text
//! hash = BLAKE3(prev_hash (32 bytes) || seq as u64 big-endian (8 bytes) || payload bytes)
//! ```
//!
//! The genesis `prev_hash` for seq 1 is 32 zero bytes ([`GENESIS_HASH`]).
//! Every other row's `prev_hash` is the previous row's `hash`. Binding `seq`
//! into the hash means a swapped or renumbered row breaks at its exact `seq`.
//!
//! # Durability
//!
//! The file runs in WAL mode with `synchronous=FULL`. An append returns only
//! after its `COMMIT` succeeds, and that is the acknowledgement point: once
//! [`EventStore::append`] or [`EventStore::append_batch`] returns `Ok`, the
//! events survive a process crash or power loss.

use std::path::Path;
use std::time::Instant;

use ap_core::LedgerEntry;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::canonical::to_canonical_json;
use crate::error::{StoreError, describe_json_error};
use crate::metrics;
use crate::schema;

/// The `prev_hash` of the first event: 32 zero bytes.
pub const GENESIS_HASH: [u8; 32] = [0; 32];

/// Computes a row's chain hash.
///
/// ```text
/// hash = BLAKE3(prev_hash (32 bytes) || seq as u64 big-endian (8 bytes) || payload bytes)
/// ```
#[must_use]
pub fn chain_hash(prev_hash: &[u8; 32], seq: u64, payload: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(prev_hash);
    hasher.update(&seq.to_be_bytes());
    hasher.update(payload);
    *hasher.finalize().as_bytes()
}

/// The last event of the log: its `seq` and `hash`.
///
/// An empty log has the head [`ChainHead::GENESIS`]: `seq` 0 and the genesis
/// hash. Keep a head from an earlier run to detect tail truncation with
/// [`EventStore::verify_against`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChainHead {
    /// Sequence number of the last event, or 0 for an empty log.
    pub seq: u64,
    /// Hash of the last event, or [`GENESIS_HASH`] for an empty log.
    pub hash: [u8; 32],
}

impl ChainHead {
    /// The head of an empty log.
    pub const GENESIS: Self = Self {
        seq: 0,
        hash: GENESIS_HASH,
    };

    /// The hash as 64 lowercase hex characters.
    #[must_use]
    pub fn hash_hex(&self) -> String {
        blake3::Hash::from(self.hash).to_hex().to_string()
    }
}

/// One stored event: the entry with its position in the chain.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    /// Sequence number, starting at 1.
    pub seq: u64,
    /// The entry, decoded from the stored payload.
    pub entry: LedgerEntry,
    /// Hash of the previous event, or [`GENESIS_HASH`] for `seq` 1.
    pub prev_hash: [u8; 32],
    /// This event's chain hash.
    pub hash: [u8; 32],
}

/// The denormalized columns of one row, derived from its entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Columns {
    ts_ms: i64,
    kind: &'static str,
    actor: String,
    caller_client: Option<String>,
    account: String,
    epoch: i64,
    correlation_id: Option<String>,
    causation_seq: Option<i64>,
}

impl Columns {
    /// Column names in table order, matching [`Columns::values`].
    pub(crate) const NAMES: [&'static str; 8] = [
        "ts_ms",
        "kind",
        "actor",
        "caller_client",
        "account",
        "epoch",
        "correlation_id",
        "causation_seq",
    ];

    /// Derives the columns from an entry.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::OutOfRange`] when `causation_seq` does not fit in
    /// a SQLite integer.
    pub(crate) fn derive(entry: &LedgerEntry) -> Result<Self, StoreError> {
        Ok(Self {
            ts_ms: entry.at.as_millisecond(),
            kind: entry.event.kind(),
            actor: entry.actor.to_string(),
            caller_client: entry.caller_client.clone(),
            account: entry.account.to_string(),
            epoch: i64::from(entry.epoch.get()),
            correlation_id: entry.correlation.map(|id| id.to_string()),
            causation_seq: entry
                .causation_seq
                .map(|seq| to_sql_int("causation_seq", seq))
                .transpose()?,
        })
    }

    /// The SQL values in table order, matching [`Columns::NAMES`].
    pub(crate) fn values(&self) -> [SqlValue; 8] {
        [
            SqlValue::Integer(self.ts_ms),
            SqlValue::Text(self.kind.to_owned()),
            SqlValue::Text(self.actor.clone()),
            self.caller_client
                .clone()
                .map_or(SqlValue::Null, SqlValue::Text),
            SqlValue::Text(self.account.clone()),
            SqlValue::Integer(self.epoch),
            self.correlation_id
                .clone()
                .map_or(SqlValue::Null, SqlValue::Text),
            self.causation_seq.map_or(SqlValue::Null, SqlValue::Integer),
        ]
    }
}

/// Converts a `u64` to a SQLite integer without wrapping.
pub(crate) fn to_sql_int(what: &'static str, value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| StoreError::OutOfRange { what, value })
}

/// Returns the bytes of a 32-byte blob, or `None` for any other value.
pub(crate) fn blob32(value: &SqlValue) -> Option<[u8; 32]> {
    match value {
        SqlValue::Blob(bytes) => <[u8; 32]>::try_from(bytes.as_slice()).ok(),
        _ => None,
    }
}

const INSERT_SQL: &str = "INSERT INTO events \
    (seq, ts_ms, kind, actor, caller_client, account, epoch, correlation_id, causation_seq, payload, prev_hash, hash) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)";

const HEAD_SQL: &str = "SELECT seq, hash FROM events ORDER BY seq DESC LIMIT 1";

pub(crate) const SELECT_EVENT: &str = "SELECT seq, payload, prev_hash, hash FROM events";

/// What [`EventStore::migrate_file`] changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrationReport {
    /// Schema version found before migration.
    pub from: i64,
    /// Schema version after migration.
    pub to: i64,
    /// Whether the file was rewritten.
    pub migrated: bool,
}

/// The append-only, hash-chained event log in one SQLite file.
///
/// # Single writer
///
/// An `EventStore` owns one [`rusqlite::Connection`]. It is `Send` but not
/// `Sync`: move it to the writer thread, and do not share it. Every write takes
/// `&mut self`. In the engine, only the OMS/ledger actor holds the writing
/// handle (`AGENTS.md` rule 6).
///
/// Two handles on the same file are still safe. Each append reads the head
/// inside a `BEGIN IMMEDIATE` transaction, which holds the file's write lock,
/// so a second writer waits (up to [`schema::BUSY_TIMEOUT`]) and then extends
/// the chain instead of forking it. An unforked chain can still hold an event
/// that makes no sense after the one before it, so a writer that validates
/// against its own copy of the state uses [`EventStore::append_after`], which
/// refuses when that copy is no longer current.
///
/// # Durability
///
/// [`EventStore::append`] and [`EventStore::append_batch`] return only after
/// `COMMIT` succeeds. That is the acknowledgement point, and with WAL plus
/// `synchronous=FULL` the acknowledged events are durable.
#[derive(Debug)]
pub struct EventStore {
    conn: Connection,
}

impl EventStore {
    /// Creates or opens the event store at `path`.
    ///
    /// The parent directory must exist. The connection uses WAL with
    /// `synchronous=FULL`, foreign keys, and a 5 s busy timeout. A new file
    /// receives schema v2, and a schema v1 file is migrated to v2 (see
    /// [`crate::schema`]).
    ///
    /// # Errors
    ///
    /// - [`StoreError::UnsupportedSchema`] when `PRAGMA user_version` is not 0,
    ///   1 or 2. The file is not modified.
    /// - [`StoreError::Pragma`] when WAL cannot be enabled (for example on an
    ///   in-memory database) or another pragma does not stick.
    /// - [`StoreError::Sqlite`] when SQLite fails.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, StoreError> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(schema::BUSY_TIMEOUT)?;
        let version = schema::user_version(&conn)?;
        schema::ensure_supported(version)?;
        schema::configure(&conn)?;
        if version == 0 {
            schema::migrate(&mut conn)?;
        }
        Ok(Self { conn })
    }

    /// Opens an existing store to read it beside its writer.
    ///
    /// SQLite refuses every write through this handle, and in WAL mode a reader
    /// and a writer do not wait for each other. A file that is not there is not
    /// created.
    ///
    /// # Errors
    ///
    /// - [`StoreError::MigrationRequired`] or [`StoreError::UnsupportedSchema`]
    ///   when the file has the schema of another build.
    /// - [`StoreError::Sqlite`] when the file cannot be opened.
    pub fn open_read_only<P: AsRef<Path>>(path: P) -> Result<Self, StoreError> {
        let conn = open_for_reading(path.as_ref())?;
        conn.busy_timeout(schema::BUSY_TIMEOUT)?;
        schema::ensure_supported(schema::user_version(&conn)?)?;
        Ok(Self { conn })
    }

    /// Migrates an existing older store to [`SCHEMA_VERSION`] explicitly.
    ///
    /// Opening an older store with [`EventStore::open`] refuses with
    /// [`StoreError::MigrationRequired`]; this is the only path that rewrites
    /// it. Back the file up first (`algopal store migrate` does).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnsupportedSchema`] for a newer schema and
    /// [`StoreError::Sqlite`] when SQLite fails.
    pub fn migrate_file(path: &Path) -> Result<MigrationReport, StoreError> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(schema::BUSY_TIMEOUT)?;
        let from = schema::user_version(&conn)?;
        if from == schema::SCHEMA_VERSION {
            return Ok(MigrationReport {
                from,
                to: schema::SCHEMA_VERSION,
                migrated: false,
            });
        }
        if !(0..=schema::SCHEMA_VERSION).contains(&from) {
            return Err(StoreError::UnsupportedSchema {
                found: from,
                supported: schema::SCHEMA_VERSION,
            });
        }
        if from != 0 {
            schema::configure(&conn)?;
        }
        schema::migrate(&mut conn)?;
        Ok(MigrationReport {
            from,
            to: schema::SCHEMA_VERSION,
            migrated: true,
        })
    }

    /// Appends one entry and returns it as stored.
    ///
    /// The entry receives `seq = head + 1`, where the head is read inside the
    /// write transaction. Returns after `COMMIT`; see the type docs.
    ///
    /// # Errors
    ///
    /// - [`StoreError::NonCanonical`] when the entry does not survive a
    ///   canonical JSON round trip: for example a `NaN` in a risk policy, or
    ///   an `at` with sub-millisecond precision (the wire form is whole
    ///   milliseconds, so the writer must truncate it first).
    /// - [`StoreError::InvalidCausation`] when `causation_seq` is 0 or not
    ///   below the new `seq`.
    /// - [`StoreError::Sqlite`] when SQLite fails, including a busy timeout.
    ///
    /// Nothing is written when an error is returned.
    pub fn append(&mut self, entry: &LedgerEntry) -> Result<StoredEvent, StoreError> {
        let started = Instant::now();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let head = read_head(&tx)?;
        let stored = append_one(&tx, head, entry)?;
        tx.commit()?;
        metrics::record_append(started.elapsed());
        Ok(stored)
    }

    /// Appends several entries in one transaction: all of them or none.
    ///
    /// Entries receive consecutive `seq` values, in slice order, and an entry
    /// may name an earlier entry of the same batch as its `causation_seq`.
    /// Returns after `COMMIT`; see the type docs. An empty slice writes
    /// nothing.
    ///
    /// # Errors
    ///
    /// The same as [`EventStore::append`], for the first failing entry. The
    /// whole batch is rolled back, so the log is unchanged.
    pub fn append_batch(
        &mut self,
        entries: &[LedgerEntry],
    ) -> Result<Vec<StoredEvent>, StoreError> {
        self.append_checked(None, entries)
    }

    /// [`append_batch`](Self::append_batch), refused when the log's head is not
    /// `expected_seq` (0 for an empty log).
    ///
    /// The head is read inside the write transaction, so no other writer can
    /// move it between the check and the append.
    ///
    /// # Errors
    ///
    /// [`StoreError::HeadMoved`] when another writer appended since the caller
    /// read `expected_seq`, or the errors of
    /// [`append_batch`](Self::append_batch). Nothing is written either way.
    pub fn append_after(
        &mut self,
        expected_seq: u64,
        entries: &[LedgerEntry],
    ) -> Result<Vec<StoredEvent>, StoreError> {
        self.append_checked(Some(expected_seq), entries)
    }

    /// Appends `entries` in one transaction, after checking the head when the
    /// caller expects one.
    fn append_checked(
        &mut self,
        expected_seq: Option<u64>,
        entries: &[LedgerEntry],
    ) -> Result<Vec<StoredEvent>, StoreError> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let started = Instant::now();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut head = read_head(&tx)?;
        if let Some(expected) = expected_seq
            && head.seq != expected
        {
            return Err(StoreError::HeadMoved {
                expected,
                found: head.seq,
            });
        }
        let mut stored = Vec::with_capacity(entries.len());
        for entry in entries {
            let event = append_one(&tx, head, entry)?;
            head = ChainHead {
                seq: event.seq,
                hash: event.hash,
            };
            stored.push(event);
        }
        tx.commit()?;
        metrics::record_append(started.elapsed());
        Ok(stored)
    }

    /// The last event's `seq` and `hash`, or [`ChainHead::GENESIS`] when the
    /// log is empty.
    ///
    /// # Errors
    ///
    /// [`StoreError::Corrupt`] when the last row's `seq` or `hash` is
    /// malformed, or [`StoreError::Sqlite`].
    pub fn head(&self) -> Result<ChainHead, StoreError> {
        read_head(&self.conn)
    }

    /// The number of stored events.
    ///
    /// This counts rows, which takes time proportional to the log. In an
    /// intact log it equals `head()?.seq`, which is a single index lookup.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sqlite`] when SQLite fails.
    pub fn len(&self) -> Result<u64, StoreError> {
        let count: i64 = self
            .conn
            .query_row("SELECT count(*) FROM events", [], |row| row.get(0))?;
        u64::try_from(count).map_err(|_| StoreError::Corrupt {
            seq: 0,
            reason: "negative row count".to_owned(),
        })
    }

    /// Whether the log has no events.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sqlite`] when SQLite fails.
    pub fn is_empty(&self) -> Result<bool, StoreError> {
        let any: Option<i64> = self
            .conn
            .query_row("SELECT seq FROM events LIMIT 1", [], |row| row.get(0))
            .optional()?;
        Ok(any.is_none())
    }

    /// The event at `seq`, or `None` when there is none.
    ///
    /// # Errors
    ///
    /// [`StoreError::Corrupt`] when the row cannot be decoded, or
    /// [`StoreError::Sqlite`].
    pub fn get(&self, seq: u64) -> Result<Option<StoredEvent>, StoreError> {
        let Ok(seq) = i64::try_from(seq) else {
            return Ok(None);
        };
        let mut stmt = self
            .conn
            .prepare_cached(&format!("{SELECT_EVENT} WHERE seq = ?1"))?;
        let mut rows = stmt.query([seq])?;
        rows.next()?.map(decode_event).transpose()
    }

    /// Up to `limit` events starting at `from_seq` (inclusive), in ascending
    /// `seq` order.
    ///
    /// # Errors
    ///
    /// [`StoreError::Corrupt`] when a row cannot be decoded, or
    /// [`StoreError::Sqlite`].
    pub fn read_range(&self, from_seq: u64, limit: usize) -> Result<Vec<StoredEvent>, StoreError> {
        let Ok(from_seq) = i64::try_from(from_seq) else {
            return Ok(Vec::new());
        };
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare_cached(&format!(
            "{SELECT_EVENT} WHERE seq >= ?1 ORDER BY seq ASC LIMIT ?2"
        ))?;
        let rows = stmt.query(params![from_seq, limit])?;
        collect_events(rows)
    }

    /// The last `n` events, in ascending `seq` order.
    ///
    /// # Errors
    ///
    /// [`StoreError::Corrupt`] when a row cannot be decoded, or
    /// [`StoreError::Sqlite`].
    pub fn tail(&self, n: usize) -> Result<Vec<StoredEvent>, StoreError> {
        let limit = i64::try_from(n).unwrap_or(i64::MAX);
        let mut stmt = self
            .conn
            .prepare_cached(&format!("{SELECT_EVENT} ORDER BY seq DESC LIMIT ?1"))?;
        let rows = stmt.query([limit])?;
        let mut events = collect_events(rows)?;
        events.reverse();
        Ok(events)
    }

    /// The underlying connection, for the audit module.
    pub(crate) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub(crate) const fn connection(&self) -> &Connection {
        &self.conn
    }
}

/// Reads the head with `conn`, which may be inside a transaction.
fn read_head(conn: &Connection) -> Result<ChainHead, StoreError> {
    let row: Option<(i64, SqlValue)> = conn
        .query_row(HEAD_SQL, [], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let Some((seq, hash)) = row else {
        return Ok(ChainHead::GENESIS);
    };
    let seq = stored_seq(seq)?;
    let hash = blob32(&hash).ok_or_else(|| StoreError::Corrupt {
        seq,
        reason: "hash is not a 32-byte blob".to_owned(),
    })?;
    Ok(ChainHead { seq, hash })
}

/// Reads the SQLite schema version of an existing store file without
/// migrating it. Opens read-only so a missing file is not created.
///
/// # Errors
///
/// Returns [`StoreError::Sqlite`] when the file cannot be opened or read.
pub fn schema_version(path: &Path) -> Result<i64, StoreError> {
    schema::user_version(&open_for_reading(path)?)
}

/// A connection that cannot write. A missing file is an error.
fn open_for_reading(path: &Path) -> Result<Connection, StoreError> {
    Ok(Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?)
}

/// Writes a consistent standalone copy of `path` to `dest` with SQLite's
/// `VACUUM INTO`. The destination must not exist.
///
/// # Errors
///
/// Returns [`StoreError::Sqlite`] when the database cannot be read or the
/// destination already exists.
pub fn backup_database(path: &Path, dest: &Path) -> Result<(), StoreError> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(schema::BUSY_TIMEOUT)?;
    let dest = dest.to_str().ok_or_else(|| StoreError::Corrupt {
        seq: 0,
        reason: "backup path is not valid UTF-8".to_owned(),
    })?;
    conn.execute("VACUUM INTO ?1", params![dest])?;
    Ok(())
}

/// Validates, hashes and inserts one entry after `head`, inside `tx`.
fn append_one(
    tx: &Transaction<'_>,
    head: ChainHead,
    entry: &LedgerEntry,
) -> Result<StoredEvent, StoreError> {
    let kind = entry.event.kind();
    let seq = head.seq.checked_add(1).ok_or(StoreError::OutOfRange {
        what: "seq",
        value: head.seq,
    })?;
    let seq_sql = to_sql_int("seq", seq)?;

    let payload =
        to_canonical_json(entry).map_err(|source| StoreError::Serialize { seq, kind, source })?;
    // Round-trip guard: the stored bytes must decode to exactly this entry.
    let decoded: LedgerEntry =
        serde_json::from_str(&payload).map_err(|_| StoreError::NonCanonical { seq, kind })?;
    if decoded != *entry {
        return Err(StoreError::NonCanonical { seq, kind });
    }

    if let Some(causation_seq) = entry.causation_seq
        && (causation_seq == 0 || causation_seq >= seq)
    {
        return Err(StoreError::InvalidCausation {
            seq,
            kind,
            causation_seq,
        });
    }

    let columns = Columns::derive(entry)?;
    let hash = chain_hash(&head.hash, seq, payload.as_bytes());
    let [
        ts_ms,
        kind_col,
        actor,
        caller_client,
        account,
        epoch,
        correlation_id,
        causation_seq,
    ] = columns.values();
    tx.prepare_cached(INSERT_SQL)?.execute(params![
        seq_sql,
        ts_ms,
        kind_col,
        actor,
        caller_client,
        account,
        epoch,
        correlation_id,
        causation_seq,
        payload,
        head.hash,
        hash,
    ])?;

    Ok(StoredEvent {
        seq,
        entry: decoded,
        prev_hash: head.hash,
        hash,
    })
}

/// Converts a stored `seq` to `u64`.
pub(crate) fn stored_seq(seq: i64) -> Result<u64, StoreError> {
    u64::try_from(seq).map_err(|_| StoreError::Corrupt {
        seq: 0,
        reason: format!("negative seq {seq}"),
    })
}

/// Decodes every row of a `SELECT_EVENT` query.
fn collect_events(mut rows: rusqlite::Rows<'_>) -> Result<Vec<StoredEvent>, StoreError> {
    let mut events = Vec::new();
    while let Some(row) = rows.next()? {
        events.push(decode_event(row)?);
    }
    Ok(events)
}

/// Decodes one `SELECT_EVENT` row.
pub(crate) fn decode_event(row: &Row<'_>) -> Result<StoredEvent, StoreError> {
    let seq = stored_seq(row.get(0)?)?;
    let corrupt = |reason: String| StoreError::Corrupt { seq, reason };

    let entry = match row.get::<_, SqlValue>(1)? {
        SqlValue::Text(payload) => {
            serde_json::from_str::<LedgerEntry>(&payload).map_err(|error| {
                corrupt(format!(
                    "payload is not a ledger entry ({})",
                    describe_json_error(&error)
                ))
            })?
        }
        _ => return Err(corrupt("payload is not TEXT".to_owned())),
    };
    let prev_hash = blob32(&row.get(2)?)
        .ok_or_else(|| corrupt("prev_hash is not a 32-byte blob".to_owned()))?;
    let hash =
        blob32(&row.get(3)?).ok_or_else(|| corrupt("hash is not a 32-byte blob".to_owned()))?;

    Ok(StoredEvent {
        seq,
        entry,
        prev_hash,
        hash,
    })
}
