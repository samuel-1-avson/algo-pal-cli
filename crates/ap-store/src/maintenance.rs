//! Offline and scheduled database governance for the event store (`T-03a`).
//!
//! Three jobs keep the SQLite file bounded without ever erasing ledger events:
//! trimming old snapshots to a retention count, checkpointing the WAL so its
//! frames are folded back into the database, and `VACUUM` to give free pages
//! back to the filesystem. The append-only event log itself is never deleted
//! or rewritten; every operation here is safe to run on a verified store.

use rusqlite::{OptionalExtension, params};

use crate::error::StoreError;
use crate::log::EventStore;
use crate::snapshot::SNAPSHOT_KEEP;

/// Result of `PRAGMA wal_checkpoint(TRUNCATE)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalCheckpointReport {
    /// True when another reader or writer kept the checkpoint from finishing.
    pub busy: bool,
    /// Frames in the WAL before the checkpoint.
    pub log_frames: u64,
    /// Frames actually written back to the database.
    pub checkpointed_frames: u64,
}

/// Result of trimming old snapshot rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionReport {
    /// Snapshot rows deleted by the job.
    pub removed: usize,
    /// Snapshot rows kept (the newest rows).
    pub kept: usize,
}

/// Result of `VACUUM`, with file-size accounting in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VacuumReport {
    /// SQLite page size.
    pub page_size: u64,
    /// Pages before `VACUUM`.
    pub pages_before: u64,
    /// Pages after `VACUUM`.
    pub pages_after: u64,
    /// Free-list pages before `VACUUM`.
    pub free_pages_before: u64,
    /// Free-list pages after `VACUUM`.
    pub free_pages_after: u64,
    /// Logical database bytes before the rebuild.
    pub bytes_before: u64,
    /// Logical database bytes after the rebuild.
    pub bytes_after: u64,
    /// Bytes reclaimed (`bytes_before - bytes_after`).
    pub reclaimed_bytes: u64,
    /// WAL checkpoint status after the rebuild.
    pub checkpoint: WalCheckpointReport,
}

impl EventStore {
    /// Fold the WAL back into the main database and truncate it.
    ///
    /// `busy` reports another connection that prevented the checkpoint; that
    /// is not an error and callers should retry later rather than delete the
    /// WAL file.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sqlite`] when SQLite refuses the pragma.
    pub fn checkpoint_wal(&self) -> Result<WalCheckpointReport, StoreError> {
        let row: (i64, i64, i64) =
            self.connection()
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?;
        Ok(WalCheckpointReport {
            busy: row.0 != 0,
            log_frames: u64::try_from(row.1.max(0)).unwrap_or(0),
            checkpointed_frames: u64::try_from(row.2.max(0)).unwrap_or(0),
        })
    }

    /// Trim snapshot rows to the newest `keep` by `seq`, then checkpoint the
    /// WAL. A `keep` of zero is refused: deleting every snapshot would force a
    /// full replay on the next start for no operational gain.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidRetention`] when `keep` is zero, or SQLite errors.
    pub fn compact_retention(&mut self, keep: usize) -> Result<RetentionReport, StoreError> {
        if keep == 0 {
            return Err(StoreError::InvalidRetention { keep });
        }
        let keep = i64::try_from(keep).unwrap_or(i64::MAX);
        let tx = self.connection_mut().transaction()?;
        let before: i64 = tx.query_row("SELECT count(*) FROM snapshots", [], |row| row.get(0))?;
        tx.execute(
            "DELETE FROM snapshots WHERE seq NOT IN \
             (SELECT seq FROM snapshots ORDER BY seq DESC LIMIT ?1)",
            params![keep],
        )?;
        let removed: i64 = i64::try_from(tx.changes()).unwrap_or(0).max(0);
        tx.commit()?;
        let after = before.saturating_sub(removed).max(0);
        Ok(RetentionReport {
            removed: usize::try_from(removed).unwrap_or(0),
            kept: usize::try_from(after).unwrap_or(0),
        })
    }

    /// Rebuild the database with `VACUUM` and checkpoint the WAL.
    ///
    /// The append-only event rows, their chain hashes and the schema triggers
    /// are preserved; `VACUUM` only repacks pages into the smallest file.
    /// Operators should stop or pause writers before running this offline.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sqlite`] when SQLite refuses `VACUUM` (for example while
    /// another connection holds a write transaction), or when a pragma query
    /// fails.
    pub fn vacuum(&mut self) -> Result<VacuumReport, StoreError> {
        let (page_size, pages_before, free_before) = self.page_stats()?;
        self.connection().execute_batch("VACUUM")?;
        let (_, pages_after, free_after) = self.page_stats()?;
        let checkpoint = self.checkpoint_wal()?;
        let bytes_before = page_size.saturating_mul(pages_before);
        let bytes_after = page_size.saturating_mul(pages_after);
        Ok(VacuumReport {
            page_size,
            pages_before,
            pages_after,
            free_pages_before: free_before,
            free_pages_after: free_after,
            bytes_before,
            bytes_after,
            reclaimed_bytes: bytes_before.saturating_sub(bytes_after),
            checkpoint,
        })
    }

    /// Whether SQLite's integrity check reports the file as healthy.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sqlite`] when the check cannot run.
    pub fn quick_check(&self) -> Result<bool, StoreError> {
        let result: Option<String> = self
            .connection()
            .query_row("PRAGMA quick_check", [], |row| row.get(0))
            .optional()?;
        Ok(result.as_deref() == Some("ok"))
    }

    fn page_stats(&self) -> Result<(u64, u64, u64), StoreError> {
        let page_size: i64 = self
            .connection()
            .query_row("PRAGMA page_size", [], |row| row.get(0))?;
        let pages: i64 = self
            .connection()
            .query_row("PRAGMA page_count", [], |row| row.get(0))?;
        let free: i64 = self
            .connection()
            .query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
        Ok((
            u64::try_from(page_size.max(0)).unwrap_or(0),
            u64::try_from(pages.max(0)).unwrap_or(0),
            u64::try_from(free.max(0)).unwrap_or(0),
        ))
    }
}

/// Default snapshot retention used by scheduled jobs.
#[must_use]
pub const fn default_snapshot_keep() -> usize {
    SNAPSHOT_KEEP
}
