//! Snapshots: a cached projection bound to one exact log head (P5-T08, D-040).
//!
//! A snapshot is the whole [`Projection`] stored in the `snapshots` table of
//! the same SQLite file as the log. The row carries the chain hash of the last
//! event it covers (`head_hash`), so a snapshot can only ever be applied to
//! the exact log it was taken from: another account set or a forked chain has
//! a different hash at that `seq`. The log, not the snapshot, stays the truth.
//!
//! # What is stored
//!
//! `body` is [`to_canonical_json`] of a private
//! `{ format, seq, head_hash, projection }` struct and `hash` is
//! `BLAKE3(body)`. Reading a snapshot recomputes the hash, so a single changed
//! byte is detected. The body's `head_hash` is a lowercase hex string; the
//! column holds the same 32 bytes, denormalized so `restore` can compare it
//! with the log without parsing the body.
//!
//! # Restore
//!
//! [`EventStore::restore`] checks the newest snapshot in this order: the body
//! hash, the format, `head_hash` against the stored event at `seq`, the body's
//! internal agreement (`seq` and the projection's `last_seq`), the projection's
//! specs ([`Projection::validate`]), and that those specs equal the caller's.
//! It then folds the tail from `seq + 1`. Any defect in the snapshot falls
//! back to a full replay and says why through [`RestorePath::Replay`]: a cache
//! never blocks startup, but it is never hidden either (D-040 (3)).
//!
//! # Cadence
//!
//! [`EventStore::maybe_snapshot`] writes at most one snapshot per call, only
//! when the projection's `last_seq` is a non-zero multiple of `every`, and the
//! table keeps the newest [`SNAPSHOT_KEEP`] rows. The OMS (T13) calls it after
//! each append.

use rusqlite::types::Value as SqlValue;
use rusqlite::{OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::canonical::to_canonical_json;
use crate::error::StoreError;
use crate::log::{EventStore, blob32, to_sql_int};
use crate::projection::{InstrumentSpec, Projection, ProjectionError};

/// The snapshot body format this build writes and reads.
pub const SNAPSHOT_FORMAT: u32 = 1;

/// How many of the newest snapshots the store keeps.
pub const SNAPSHOT_KEEP: usize = 2;

const NEWEST_SQL: &str = "SELECT seq, format, head_hash, body, hash, created_ms \
    FROM snapshots ORDER BY seq DESC LIMIT 1";

const ROWS_SQL: &str = "SELECT seq, hash, head_hash, created_ms FROM snapshots ORDER BY seq ASC";

const INSERT_SQL: &str = "INSERT OR REPLACE INTO snapshots \
    (seq, format, head_hash, body, hash, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";

/// Deletes every row outside the newest `?1` by `seq`.
const TRIM_SQL: &str = "DELETE FROM snapshots WHERE seq NOT IN \
    (SELECT seq FROM snapshots ORDER BY seq DESC LIMIT ?1)";

/// One row of the `snapshots` table, without its body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotMeta {
    /// The last event the snapshot covers.
    pub seq: u64,
    /// `BLAKE3(body)`.
    pub hash: [u8; 32],
    /// The chain hash of the stored event at `seq`.
    pub head_hash: [u8; 32],
    /// When the snapshot row was written, in Unix milliseconds.
    pub created_ms: i64,
}

/// How [`EventStore::restore`] built its projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestorePath {
    /// The newest snapshot was used, plus the events after it.
    Snapshot {
        /// The last event the snapshot covers.
        seq: u64,
        /// How many stored events were applied after the snapshot.
        tail_events: u64,
    },
    /// The snapshot was not used; the whole log was replayed.
    Replay {
        /// How many stored events were replayed.
        events: u64,
        /// Why the newest snapshot was not used.
        reason: FallbackReason,
    },
}

/// Why [`EventStore::restore`] replayed the whole log instead of using the
/// newest snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackReason {
    /// The store has no snapshot.
    NoSnapshot,
    /// The newest snapshot's body does not match its hash, its body is not a
    /// well-formed snapshot body, or a metadata column is malformed.
    CorruptSnapshot,
    /// The snapshot's `head_hash` is not the chain hash of the stored event at
    /// its `seq`: the log it belongs to is gone.
    HeadMismatch,
    /// The snapshot's format is not [`SNAPSHOT_FORMAT`].
    UnknownFormat,
    /// The snapshot carries different instrument specs than the caller's.
    SpecsChanged,
    /// The snapshot's projection fails [`Projection::validate`].
    InvalidProjection,
}

/// The projection a restore produced, and how it was produced.
#[derive(Debug, Clone, PartialEq)]
pub struct Restored {
    /// The restored projection; equal to a full replay of the same log.
    pub projection: Projection,
    /// Whether the snapshot was used, and how much tail was replayed.
    pub path: RestorePath,
}

/// The hashed body of a snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotBody {
    format: u32,
    seq: u64,
    head_hash: String,
    projection: Projection,
}

/// A decoded snapshot row: metadata plus the canonical body bytes.
#[derive(Debug)]
struct SnapshotRecord {
    meta: SnapshotMeta,
    body: String,
}

/// The raw columns of one row of [`NEWEST_SQL`], before any decoding.
struct RawSnapshot {
    seq: SqlValue,
    format: SqlValue,
    head_hash: SqlValue,
    body: SqlValue,
    hash: SqlValue,
    created_ms: SqlValue,
}

impl RawSnapshot {
    /// Validates the row, checks the body hash and format, and returns the
    /// record.
    fn decode(self) -> Result<SnapshotRecord, StoreError> {
        let meta = decode_meta(&self.seq, &self.hash, &self.head_hash, &self.created_ms)?;
        let seq = meta.seq;
        let corrupt = || StoreError::CorruptSnapshot { seq };

        let SqlValue::Integer(format_sql) = self.format else {
            return Err(corrupt());
        };
        let Ok(format) = u32::try_from(format_sql) else {
            return Err(corrupt());
        };
        if format != SNAPSHOT_FORMAT {
            return Err(StoreError::SnapshotFormat {
                seq,
                format,
                supported: SNAPSHOT_FORMAT,
            });
        }

        let SqlValue::Text(body) = self.body else {
            return Err(corrupt());
        };
        if *blake3::hash(body.as_bytes()).as_bytes() != meta.hash {
            return Err(corrupt());
        }
        Ok(SnapshotRecord { meta, body })
    }
}

/// Reads the raw columns of [`NEWEST_SQL`].
fn decode_raw(row: &Row<'_>) -> rusqlite::Result<RawSnapshot> {
    Ok(RawSnapshot {
        seq: row.get(0)?,
        format: row.get(1)?,
        head_hash: row.get(2)?,
        body: row.get(3)?,
        hash: row.get(4)?,
        created_ms: row.get(5)?,
    })
}

/// Decodes the metadata columns shared by all snapshot queries.
fn decode_meta(
    seq: &SqlValue,
    hash: &SqlValue,
    head_hash: &SqlValue,
    created_ms: &SqlValue,
) -> Result<SnapshotMeta, StoreError> {
    let seq = match seq {
        SqlValue::Integer(seq) => {
            u64::try_from(*seq).map_err(|_| StoreError::CorruptSnapshot { seq: 0 })?
        }
        _ => return Err(StoreError::CorruptSnapshot { seq: 0 }),
    };
    let hash = blob32(hash).ok_or(StoreError::CorruptSnapshot { seq })?;
    let head_hash = blob32(head_hash).ok_or(StoreError::CorruptSnapshot { seq })?;
    let SqlValue::Integer(created_ms) = created_ms else {
        return Err(StoreError::CorruptSnapshot { seq });
    };
    Ok(SnapshotMeta {
        seq,
        hash,
        head_hash,
        created_ms: *created_ms,
    })
}

impl EventStore {
    /// Saves `projection` as a snapshot and returns its row metadata.
    ///
    /// The snapshot covers [`Projection::last_seq`], which must be at least 1
    /// and present in the log; its `head_hash` is that event's chain hash. The
    /// body is canonical JSON hashed with `BLAKE3`. The row is written, and
    /// every row older than the newest [`SNAPSHOT_KEEP`] is deleted, in one
    /// `BEGIN IMMEDIATE` transaction.
    ///
    /// Saving the same `seq` again replaces the row. The projection at one
    /// `seq` is deterministic (D-038 (6)), so the bytes are the same.
    ///
    /// # Errors
    ///
    /// - [`StoreError::NothingToSnapshot`] when the projection has applied no
    ///   event.
    /// - [`StoreError::SnapshotAhead`] when the projection's `last_seq` is
    ///   beyond the log head.
    /// - [`StoreError::Corrupt`] when the log has a gap at the projection's
    ///   `last_seq`.
    /// - [`StoreError::Serialize`] when the projection cannot be represented
    ///   as canonical JSON.
    /// - [`StoreError::Sqlite`] when SQLite fails.
    pub fn save_snapshot(&mut self, projection: &Projection) -> Result<SnapshotMeta, StoreError> {
        let seq = projection.last_seq();
        if seq == 0 {
            return Err(StoreError::NothingToSnapshot);
        }
        let head = self.head()?;
        if seq > head.seq {
            return Err(StoreError::SnapshotAhead {
                seq,
                head: head.seq,
            });
        }
        let event = self.get(seq)?.ok_or_else(|| StoreError::Corrupt {
            seq,
            reason: "the projection's last seq has no stored event".to_owned(),
        })?;

        let body = SnapshotBody {
            format: SNAPSHOT_FORMAT,
            seq,
            head_hash: blake3::Hash::from(event.hash).to_hex().to_string(),
            projection: projection.clone(),
        };
        let body = to_canonical_json(&body).map_err(|source| StoreError::Serialize {
            seq,
            kind: "SNAPSHOT",
            source,
        })?;
        let hash = *blake3::hash(body.as_bytes()).as_bytes();
        let created_ms = jiff::Timestamp::now().as_millisecond();
        let seq_sql = to_sql_int("seq", seq)?;
        let keep = i64::try_from(SNAPSHOT_KEEP).map_err(|_| StoreError::OutOfRange {
            what: "SNAPSHOT_KEEP",
            value: u64::MAX,
        })?;

        let tx = Transaction::new_unchecked(self.connection(), TransactionBehavior::Immediate)?;
        tx.prepare_cached(INSERT_SQL)?.execute(params![
            seq_sql,
            i64::from(SNAPSHOT_FORMAT),
            event.hash,
            body,
            hash,
            created_ms,
        ])?;
        tx.prepare_cached(TRIM_SQL)?.execute([keep])?;
        tx.commit()?;

        Ok(SnapshotMeta {
            seq,
            hash,
            head_hash: event.hash,
            created_ms,
        })
    }

    /// The newest snapshot's metadata, or `None` when the store has none.
    ///
    /// The body hash and the format are verified, so a tampered body is
    /// [`StoreError::CorruptSnapshot`] and an unknown format is
    /// [`StoreError::SnapshotFormat`]. `head_hash` is not compared with the
    /// log here; [`EventStore::restore`] does that, because it decides whether
    /// to fall back.
    ///
    /// # Errors
    ///
    /// [`StoreError::CorruptSnapshot`] when the row or its body is invalid,
    /// [`StoreError::SnapshotFormat`] when the format is unknown, or
    /// [`StoreError::Sqlite`] when SQLite fails.
    pub fn load_snapshot(&self) -> Result<Option<SnapshotMeta>, StoreError> {
        Ok(self.newest_snapshot()?.map(|snapshot| snapshot.meta))
    }

    /// Restores the newest snapshot and folds the tail, falling back to a
    /// full replay on any snapshot defect.
    ///
    /// The snapshot is used only when its body hash, format, `head_hash`
    /// (against the stored event at its `seq`), internal `seq` agreement,
    /// [`Projection::validate`] and specs all pass, and its specs equal
    /// `specs`. The stored events after `seq` are then applied. On any defect
    /// the whole log is replayed from an empty projection and the reason is
    /// returned in [`RestorePath::Replay`].
    ///
    /// # Errors
    ///
    /// - [`ProjectionError::InvalidSpec`] when `specs` are invalid or name the
    ///   same symbol twice.
    /// - [`ProjectionError::Store`] when the snapshot table or the log cannot
    ///   be read.
    ///
    /// A defective snapshot never fails here. An event in the log that the
    /// projection rejects does, exactly as a full replay would.
    pub fn restore<I>(&self, specs: I) -> Result<Restored, ProjectionError>
    where
        I: IntoIterator<Item = InstrumentSpec>,
    {
        let replay = Projection::new(specs)
            .map_err(|source| ProjectionError::InvalidSpec { seq: 0, source })?;

        let snapshot = match self.newest_snapshot() {
            Ok(Some(snapshot)) => snapshot,
            Ok(None) => return replay_restore(replay, self, FallbackReason::NoSnapshot),
            Err(StoreError::CorruptSnapshot { .. }) => {
                return replay_restore(replay, self, FallbackReason::CorruptSnapshot);
            }
            Err(StoreError::SnapshotFormat { .. }) => {
                return replay_restore(replay, self, FallbackReason::UnknownFormat);
            }
            Err(error) => {
                return Err(ProjectionError::Store {
                    seq: 0,
                    source: Box::new(error),
                });
            }
        };

        let SnapshotRecord { meta, body } = snapshot;

        // The snapshot must cover an event that is still in this exact log.
        let event = match self.get(meta.seq) {
            Ok(Some(event)) => event,
            Ok(None) => return replay_restore(replay, self, FallbackReason::HeadMismatch),
            Err(error) => {
                return Err(ProjectionError::Store {
                    seq: meta.seq,
                    source: Box::new(error),
                });
            }
        };
        if event.hash != meta.head_hash {
            return replay_restore(replay, self, FallbackReason::HeadMismatch);
        }

        let Ok(body) = serde_json::from_str::<SnapshotBody>(&body) else {
            return replay_restore(replay, self, FallbackReason::CorruptSnapshot);
        };
        if body.format != SNAPSHOT_FORMAT {
            return replay_restore(replay, self, FallbackReason::UnknownFormat);
        }
        if body.seq != meta.seq || body.projection.last_seq() != meta.seq {
            return replay_restore(replay, self, FallbackReason::CorruptSnapshot);
        }
        let Ok(head) = blake3::Hash::from_hex(&body.head_hash) else {
            return replay_restore(replay, self, FallbackReason::HeadMismatch);
        };
        if *head.as_bytes() != event.hash {
            return replay_restore(replay, self, FallbackReason::HeadMismatch);
        }
        if body.projection.validate().is_err() {
            return replay_restore(replay, self, FallbackReason::InvalidProjection);
        }
        if body.projection.specs() != replay.specs() {
            return replay_restore(replay, self, FallbackReason::SpecsChanged);
        }

        let seq = body.seq;
        let mut projection = body.projection;
        let tail_events = projection.catch_up(self)?;
        Ok(Restored {
            projection,
            path: RestorePath::Snapshot { seq, tail_events },
        })
    }

    /// Saves a snapshot when `projection.last_seq` is a non-zero multiple of
    /// `every` and is newer than the newest stored snapshot.
    ///
    /// Calling it again at the same `seq` writes nothing: the cadence check
    /// and the newest row's `seq` make it idempotent. A zero cadence is
    /// refused. The OMS (T13) calls this after each append.
    ///
    /// # Errors
    ///
    /// - [`StoreError::InvalidCadence`] when `every` is 0.
    /// - The errors of [`EventStore::save_snapshot`] when a snapshot is due.
    /// - [`StoreError::Sqlite`] when the snapshot table cannot be read.
    pub fn maybe_snapshot(
        &mut self,
        projection: &Projection,
        every: u64,
    ) -> Result<Option<SnapshotMeta>, StoreError> {
        if every == 0 {
            return Err(StoreError::InvalidCadence);
        }
        let seq = projection.last_seq();
        if seq == 0 || !seq.is_multiple_of(every) {
            return Ok(None);
        }
        if self
            .newest_snapshot_seq()?
            .is_some_and(|newest| newest >= seq)
        {
            return Ok(None);
        }
        self.save_snapshot(projection).map(Some)
    }

    /// Every snapshot row's metadata, oldest first.
    ///
    /// This reads the columns only; bodies are not verified. It exists so
    /// tests and operators can see which rows the cadence keeps.
    ///
    /// # Errors
    ///
    /// [`StoreError::CorruptSnapshot`] when a metadata column is malformed, or
    /// [`StoreError::Sqlite`] when SQLite fails.
    pub fn snapshot_rows(&self) -> Result<Vec<SnapshotMeta>, StoreError> {
        let mut stmt = self.connection().prepare_cached(ROWS_SQL)?;
        let mut rows = stmt.query([])?;
        let mut snapshots = Vec::new();
        while let Some(row) = rows.next()? {
            snapshots.push(decode_meta(
                &row.get::<_, SqlValue>(0)?,
                &row.get::<_, SqlValue>(1)?,
                &row.get::<_, SqlValue>(2)?,
                &row.get::<_, SqlValue>(3)?,
            )?);
        }
        Ok(snapshots)
    }

    /// The newest snapshot row, body included, or `None` when there is none.
    fn newest_snapshot(&self) -> Result<Option<SnapshotRecord>, StoreError> {
        let raw = self
            .connection()
            .query_row(NEWEST_SQL, [], decode_raw)
            .optional()?;
        raw.map(RawSnapshot::decode).transpose()
    }

    /// The newest snapshot's `seq`, without verifying it.
    fn newest_snapshot_seq(&self) -> Result<Option<u64>, StoreError> {
        let seq: Option<i64> =
            self.connection()
                .query_row("SELECT max(seq) FROM snapshots", [], |row| row.get(0))?;
        seq.map(|seq| u64::try_from(seq).map_err(|_| StoreError::CorruptSnapshot { seq: 0 }))
            .transpose()
    }
}

/// Replays the whole log from `projection`, which must be empty and carry the
/// caller's validated specs.
fn replay_restore(
    mut projection: Projection,
    store: &EventStore,
    reason: FallbackReason,
) -> Result<Restored, ProjectionError> {
    let events = projection.catch_up(store)?;
    Ok(Restored {
        projection,
        path: RestorePath::Replay { events, reason },
    })
}
