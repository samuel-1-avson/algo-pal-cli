//! Append-only, hash-chained event log for the Algo Pal paper-trading ledger.
//!
//! Every change to trading state is an [`ap_core::LedgerEntry`]. This crate
//! persists entries in one SQLite file and proves they were not changed
//! afterwards (`TARGET_ARCHITECTURE.md` §6.2, D-032). [`Projection`] folds the
//! log into account state, and snapshots cache that state in the same file
//! with an explicit fallback to a full replay (D-040).
//!
//! # Invariants
//!
//! - **Append-only.** The `events` table has triggers that abort every
//!   `UPDATE` and `DELETE` with `events are append-only`.
//! - **Contiguous.** `seq` starts at 1 and grows by exactly 1 per event.
//! - **Canonical payload.** `payload` is the canonical JSON of the whole entry
//!   ([`to_canonical_json`]): keys sorted at every depth, no whitespace. An
//!   entry that does not survive the round trip is rejected.
//! - **Hash chain.** For every row:
//!
//!   ```text
//!   hash = BLAKE3(prev_hash (32 bytes) || seq as u64 big-endian (8 bytes) || payload bytes)
//!   ```
//!
//!   The genesis `prev_hash` for seq 1 is 32 zero bytes ([`GENESIS_HASH`]).
//! - **Single writer.** [`EventStore`] owns one connection and every write
//!   takes `&mut self`. Appends read the head inside `BEGIN IMMEDIATE`, so two
//!   handles on one file cannot fork the chain.
//! - **Durable acknowledgement.** WAL with `synchronous=FULL`; an append
//!   returns only after `COMMIT` succeeds.
//!
//! # Reading beside the writer
//!
//! [`EventStore::open_read_only`] opens the file for reading only, and
//! [`EventStore::search`] finds entries in it with a bound on its work. Neither
//! waits for the writer, and the writer waits for neither.
//!
//! # Audit
//!
//! [`EventStore::verify`] recomputes the chain and reports the first broken
//! `seq`. It cannot see tail truncation on its own, so
//! [`EventStore::verify_against`] also checks a remembered [`ChainHead`].
//!
//! # Projections
//!
//! [`Projection`] folds the log into account state (books, positions,
//! orders, intents, fees, `PnL`, epochs) and values it at the mark for risk
//! and the OMS (D-038). It is also the ledger gate: an event that is
//! structurally impossible is rejected with a typed [`ProjectionError`] and
//! leaves the projection unchanged.
//!
//! # Example
//!
//! ```no_run
//! # fn demo(entry: ap_core::LedgerEntry) -> Result<(), ap_store::StoreError> {
//! let mut store = ap_store::EventStore::open("ledger.sqlite")?;
//! let stored = store.append(&entry)?; // durable once this returns
//! let report = store.verify_against(&ap_store::ChainHead {
//!     seq: stored.seq,
//!     hash: stored.hash,
//! })?;
//! assert!(report.is_intact());
//! # Ok(())
//! # }
//! ```

pub mod audit;
pub mod backup;
pub mod canonical;
pub mod error;
pub mod export;
pub mod log;
pub mod maintenance;
pub mod metrics;
pub mod projection;
pub mod schema;
pub mod search;
pub mod snapshot;
pub mod switch;

pub use audit::{BreakReason, ChainBreak, VerifyReport};
pub use backup::BackupError;
pub use canonical::to_canonical_json;
pub use error::StoreError;
pub use log::{
    ChainHead, EventStore, GENESIS_HASH, MigrationReport, StoredEvent, backup_database, chain_hash,
    schema_version,
};
pub use maintenance::{RetentionReport, VacuumReport, WalCheckpointReport};
pub use metrics::{AppendBucket, AppendMetrics, append_metrics};
pub use projection::{
    AccountState, AccountValuation, InstrumentSpec, MARK_MAX_FUTURE_MS, Projection,
    ProjectionError, SpecError, Valuation, ValuationKind,
};
pub use schema::SCHEMA_VERSION;
pub use search::{EventFilter, EventPage};
pub use snapshot::{
    FallbackReason, RestorePath, Restored, SNAPSHOT_FORMAT, SNAPSHOT_KEEP, SnapshotMeta,
};
