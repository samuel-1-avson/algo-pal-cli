//! Audit verification of the hash chain (P5-T03).
//!
//! [`EventStore::verify`] streams every row in `seq` order and stops at the
//! first row that fails. The checks run in this order:
//!
//! 1. `seq` is 1, 2, 3, … with no gap ([`BreakReason::SeqGap`]);
//! 2. `prev_hash` equals the previous row's stored hash, or the genesis hash
//!    for `seq` 1 ([`BreakReason::PrevHashMismatch`]);
//! 3. the recomputed chain hash equals the stored hash
//!    ([`BreakReason::HashMismatch`]);
//! 4. the payload parses as a ledger entry ([`BreakReason::Unparseable`]);
//! 5. re-canonicalizing the parsed entry gives the stored payload bytes
//!    ([`BreakReason::NonCanonicalPayload`]);
//! 6. every denormalized column equals the value derived from the parsed
//!    entry ([`BreakReason::ColumnMismatch`]).
//!
//! # Truncation
//!
//! A log that lost its last rows is still a valid chain, so plain `verify`
//! cannot detect tail truncation. Keep a [`ChainHead`] from an earlier run
//! (for example in a snapshot) and call [`EventStore::verify_against`], which
//! also reports [`BreakReason::Truncated`] and [`BreakReason::AnchorMismatch`].

use std::fmt;

use rusqlite::Row;
use rusqlite::types::Value as SqlValue;

use ap_core::LedgerEntry;

use crate::canonical::to_canonical_json;
use crate::error::{StoreError, describe_json_error};
use crate::log::{ChainHead, Columns, EventStore, GENESIS_HASH, blob32, chain_hash, stored_seq};

/// Column order of [`VERIFY_SQL`]: the denormalized columns sit at 1..=8.
const VERIFY_SQL: &str = "SELECT seq, ts_ms, kind, actor, caller_client, account, epoch, \
    correlation_id, causation_seq, payload, prev_hash, hash FROM events ORDER BY seq ASC";
const COL_PAYLOAD: usize = 9;
const COL_PREV_HASH: usize = 10;
const COL_HASH: usize = 11;

/// Why a row failed verification.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BreakReason {
    /// The row's `seq` is not the next one. A seq below 1 is reported as
    /// `found: 0`.
    SeqGap {
        /// The `seq` that should come next.
        expected: u64,
        /// The `seq` found instead.
        found: u64,
    },
    /// `prev_hash` is not the previous row's hash (or the genesis hash).
    PrevHashMismatch,
    /// The stored hash is not `BLAKE3(prev_hash || seq || payload)`, or the
    /// payload is not text or bytes.
    HashMismatch,
    /// The payload is not a valid ledger entry.
    Unparseable {
        /// The parse error's category and position, without the payload.
        reason: String,
    },
    /// The payload parses, but it is not the canonical form of the entry.
    NonCanonicalPayload,
    /// A denormalized column disagrees with the payload.
    ColumnMismatch {
        /// The column name, for example `actor`.
        column: &'static str,
    },
    /// The anchor's `seq` is missing: the log was truncated after the anchor
    /// was taken.
    Truncated,
    /// The row at the anchor's `seq` has a different hash than the anchor.
    AnchorMismatch,
}

impl fmt::Display for BreakReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SeqGap { expected, found } => {
                write!(f, "expected seq {expected}, found seq {found}")
            }
            Self::PrevHashMismatch => f.write_str("prev_hash does not match the previous hash"),
            Self::HashMismatch => f.write_str("hash does not match the recomputed chain hash"),
            Self::Unparseable { reason } => {
                write!(f, "payload is not a valid ledger entry ({reason})")
            }
            Self::NonCanonicalPayload => f.write_str("payload is not in canonical form"),
            Self::ColumnMismatch { column } => {
                write!(f, "column {column} does not match the payload")
            }
            Self::Truncated => f.write_str("the anchored event is missing; the log was truncated"),
            Self::AnchorMismatch => f.write_str("the hash differs from the anchored hash"),
        }
    }
}

/// The first row that failed verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainBreak {
    /// The failing row's `seq`. For [`BreakReason::Truncated`] and
    /// [`BreakReason::AnchorMismatch`] this is the anchor's `seq`.
    pub seq: u64,
    /// What failed.
    pub reason: BreakReason,
}

impl fmt::Display for ChainBreak {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "seq {}: {}", self.seq, self.reason)
    }
}

/// The result of [`EventStore::verify`] or [`EventStore::verify_against`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    /// The number of rows that passed every check.
    pub checked: u64,
    /// The last row that passed, or [`ChainHead::GENESIS`] when none did.
    pub head: ChainHead,
    /// The first failure, or `None` when the log is intact.
    pub first_break: Option<ChainBreak>,
}

impl VerifyReport {
    /// Whether every row passed. An empty log is intact.
    #[must_use]
    pub const fn is_intact(&self) -> bool {
        self.first_break.is_none()
    }
}

impl EventStore {
    /// Recomputes the whole chain and reports the first broken row.
    ///
    /// Rows are streamed in `seq` order through one prepared statement, so
    /// the table is never loaded at once, and the statement reads one
    /// consistent snapshot. See the module docs for the checks.
    ///
    /// This cannot detect tail truncation; use
    /// [`EventStore::verify_against`] with a remembered head for that.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sqlite`] when SQLite fails. Tampering is reported in the
    /// [`VerifyReport`], not as an error.
    pub fn verify(&self) -> Result<VerifyReport, StoreError> {
        self.scan(None)
    }

    /// Runs [`EventStore::verify`] and also checks a remembered head.
    ///
    /// When the chain itself is intact, it reports
    /// [`BreakReason::Truncated`] if the log ends before `anchor.seq`, and
    /// [`BreakReason::AnchorMismatch`] if the row at `anchor.seq` has a
    /// different hash. A chain break before the anchor is reported first.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sqlite`] when SQLite fails.
    pub fn verify_against(&self, anchor: &ChainHead) -> Result<VerifyReport, StoreError> {
        self.scan(Some(anchor))
    }

    /// Streams the rows and runs every check, including the anchor's.
    fn scan(&self, anchor: Option<&ChainHead>) -> Result<VerifyReport, StoreError> {
        let mut head = ChainHead::GENESIS;
        let mut checked: u64 = 0;
        let report = |checked, head, first_break| VerifyReport {
            checked,
            head,
            first_break,
        };

        if let Some(anchor) = anchor
            && anchor.seq == 0
            && anchor.hash != GENESIS_HASH
        {
            let broken = ChainBreak {
                seq: 0,
                reason: BreakReason::AnchorMismatch,
            };
            return Ok(report(checked, head, Some(broken)));
        }

        let mut stmt = self.connection().prepare(VERIFY_SQL)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let passed = match check_row(row, &head)? {
                Ok(passed) => passed,
                Err(broken) => return Ok(report(checked, head, Some(broken))),
            };
            if let Some(anchor) = anchor
                && anchor.seq == passed.seq
                && anchor.hash != passed.hash
            {
                let broken = ChainBreak {
                    seq: passed.seq,
                    reason: BreakReason::AnchorMismatch,
                };
                return Ok(report(checked, head, Some(broken)));
            }
            head = passed;
            checked = checked.checked_add(1).ok_or(StoreError::OutOfRange {
                what: "checked rows",
                value: checked,
            })?;
        }

        let truncated = anchor
            .filter(|anchor| anchor.seq > head.seq)
            .map(|anchor| ChainBreak {
                seq: anchor.seq,
                reason: BreakReason::Truncated,
            });
        Ok(report(checked, head, truncated))
    }
}

/// Runs checks 1–6 on one row that follows `prev`.
///
/// Returns the row's head when it passes, or the break.
fn check_row(row: &Row<'_>, prev: &ChainHead) -> Result<Result<ChainHead, ChainBreak>, StoreError> {
    let expected = prev.seq.checked_add(1).ok_or(StoreError::OutOfRange {
        what: "seq",
        value: prev.seq,
    })?;
    let found = stored_seq(row.get(0)?).unwrap_or(0);
    let broken = |reason| Ok(Err(ChainBreak { seq: found, reason }));

    // 1. Contiguous seq.
    if found != expected {
        return broken(BreakReason::SeqGap { expected, found });
    }

    // 2. Link to the previous row.
    if blob32(&row.get(COL_PREV_HASH)?) != Some(prev.hash) {
        return broken(BreakReason::PrevHashMismatch);
    }

    // 3. Recomputed hash.
    let payload: SqlValue = row.get(COL_PAYLOAD)?;
    let payload_bytes = match &payload {
        SqlValue::Text(text) => Some(text.as_bytes()),
        SqlValue::Blob(bytes) => Some(bytes.as_slice()),
        _ => None,
    };
    let Some(hash) = blob32(&row.get(COL_HASH)?) else {
        return broken(BreakReason::HashMismatch);
    };
    match payload_bytes {
        Some(bytes) if chain_hash(&prev.hash, found, bytes) == hash => {}
        _ => return broken(BreakReason::HashMismatch),
    }

    // 4. The payload parses.
    let SqlValue::Text(text) = &payload else {
        return broken(BreakReason::Unparseable {
            reason: "payload is not TEXT".to_owned(),
        });
    };
    let entry = match serde_json::from_str::<LedgerEntry>(text) {
        Ok(entry) => entry,
        Err(error) => {
            return broken(BreakReason::Unparseable {
                reason: describe_json_error(&error),
            });
        }
    };

    // 5. The payload is canonical.
    if to_canonical_json(&entry).ok().as_deref() != Some(text.as_str()) {
        return broken(BreakReason::NonCanonicalPayload);
    }

    // 6. Denormalized columns. An entry whose causation_seq cannot be stored
    //    can never match its column.
    let Ok(columns) = Columns::derive(&entry) else {
        return broken(BreakReason::ColumnMismatch {
            column: "causation_seq",
        });
    };
    for ((column, expected_value), index) in Columns::NAMES
        .into_iter()
        .zip(columns.values())
        .zip(1_usize..)
    {
        if row.get::<_, SqlValue>(index)? != expected_value {
            return broken(BreakReason::ColumnMismatch { column });
        }
    }

    Ok(Ok(ChainHead { seq: found, hash }))
}
