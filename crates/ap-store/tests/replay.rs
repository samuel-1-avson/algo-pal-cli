//! Snapshot, restore and replay tests for the event store (P5-T08, D-040).
//!
//! The fixtures are folded in memory by [`common::kit::Harness`] and appended
//! to a real SQLite file, so every assertion compares a store read with the
//! in-memory fold that produced it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use ap_core::ledger::{BookId, KillSwitchLevel, LedgerEvent};
use ap_store::{
    EventStore, FallbackReason, InstrumentSpec, Projection, RestorePath, SCHEMA_VERSION,
    SNAPSHOT_FORMAT, SNAPSHOT_KEEP, StoreError, ValuationKind, to_canonical_json,
};
use common::TempDir;
use common::kit::{self, Harness};

/// The largest fixture: three replay pages (`Projection::REPLAY_PAGE` is
/// `1_024`), so every full replay crosses the page boundary twice.
const EVENTS: usize = 2_200;

/// Where the snapshot is taken in the tail tests.
const SNAPSHOT_AT: usize = 1_500;

/// How many events follow the snapshot in the tail tests.
const TAIL: usize = EVENTS - SNAPSHOT_AT;

/// A deterministic, accepted sequence of `events` entries: one account open,
/// then marks, deposits and kill-switch changes (the last two are
/// account-level events the operator may emit).
fn busy_harness(events: usize) -> Harness {
    assert!(events >= 1, "the account open is one event");
    let mut harness = Harness::opened("100000");
    let mut index = 0_u64;
    while harness.applied.len() < events {
        match index % 3 {
            0 => harness.mark(kit::SPOT, &format!("{}.5", 100 + index % 40)),
            1 => harness.deposit(BookId::Manual, &format!("{}.01", index % 90 + 1)),
            _ => harness.ok(LedgerEvent::KillSwitchSet {
                level: Some(KillSwitchLevel::HaltNew),
                reason: format!("drill {index}"),
            }),
        }
        index += 1;
    }
    harness
}

/// A store holding the first `events` fixture entries.
fn seeded(label: &str, events: usize) -> (TempDir, EventStore, Harness) {
    let harness = busy_harness(events);
    let dir = TempDir::new(label);
    let mut store = EventStore::open(dir.db()).unwrap();
    store.append_batch(&harness.applied).unwrap();
    (dir, store, harness)
}

/// A store holding the first [`SNAPSHOT_AT`] entries and a snapshot of them.
fn snapshot_seeded(label: &str) -> (TempDir, EventStore) {
    let (dir, mut store, _harness) = seeded(label, SNAPSHOT_AT);
    let projection = Projection::replay(kit::specs(), &store).unwrap();
    store.save_snapshot(&projection).unwrap();
    (dir, store)
}

/// The canonical bytes of a projection: the representation snapshots hash.
fn canonical(projection: &Projection) -> String {
    to_canonical_json(projection).unwrap()
}

fn snapshot_seq() -> u64 {
    u64::try_from(SNAPSHOT_AT).unwrap()
}

fn tail_len() -> u64 {
    u64::try_from(TAIL).unwrap()
}

#[test]
fn replaying_the_same_events_twice_produces_byte_equal_state() {
    let (_dir, store, harness) = seeded("replay-determinism", EVENTS);
    assert!(harness.applied.len() > Projection::REPLAY_PAGE * 2);

    let first = Projection::replay(kit::specs(), &store).unwrap();
    let second = Projection::replay(kit::specs(), &store).unwrap();

    assert_eq!(first, second);
    assert_eq!(first, harness.projection);
    assert_eq!(canonical(&first), canonical(&second));
    assert_eq!(canonical(&first), canonical(&harness.projection));
}

#[test]
fn a_snapshot_at_the_head_restores_without_a_tail() {
    let (_dir, mut store, harness) = seeded("snapshot-head", SNAPSHOT_AT);
    let projection = Projection::replay(kit::specs(), &store).unwrap();
    let seq = snapshot_seq();

    let meta = store.save_snapshot(&projection).unwrap();
    assert_eq!(meta.seq, seq);
    let stored = store.get(seq).unwrap().expect("the covered event exists");
    assert_eq!(meta.head_hash, stored.hash);

    // Re-snapshotting the same seq replaces the row with identical bytes.
    let again = store.save_snapshot(&projection).unwrap();
    assert_eq!(again.hash, meta.hash);
    assert_eq!(again.head_hash, meta.head_hash);
    assert_eq!(store.snapshot_rows().unwrap().len(), 1);

    let loaded = store.load_snapshot().unwrap().expect("a snapshot exists");
    assert_eq!(loaded, again);

    let restored = store.restore(kit::specs()).unwrap();
    assert_eq!(
        restored.path,
        RestorePath::Snapshot {
            seq,
            tail_events: 0
        }
    );
    assert_eq!(restored.projection, projection);
    assert_eq!(canonical(&restored.projection), canonical(&projection));
    assert_eq!(
        canonical(&restored.projection),
        canonical(&harness.projection)
    );
}

#[test]
fn a_snapshot_plus_a_tail_equals_a_full_replay() {
    let harness = busy_harness(EVENTS);
    let dir = TempDir::new("snapshot-tail");
    let mut store = EventStore::open(dir.db()).unwrap();
    store.append_batch(&harness.applied[..SNAPSHOT_AT]).unwrap();

    let snapshot = Projection::replay(kit::specs(), &store).unwrap();
    store.save_snapshot(&snapshot).unwrap();
    store.append_batch(&harness.applied[SNAPSHOT_AT..]).unwrap();

    let mut restored = store.restore(kit::specs()).unwrap();
    assert_eq!(
        restored.path,
        RestorePath::Snapshot {
            seq: snapshot_seq(),
            tail_events: tail_len()
        }
    );
    // `restore` already applied the tail; a further catch-up has nothing to do.
    assert_eq!(restored.projection.catch_up(&store).unwrap(), 0);

    let full = Projection::replay(kit::specs(), &store).unwrap();
    assert_eq!(full, harness.projection);
    assert_eq!(restored.projection, harness.projection);
    assert_eq!(canonical(&restored.projection), canonical(&full));
}

#[test]
fn maybe_snapshot_follows_the_cadence_and_keeps_the_newest_two() {
    let harness = busy_harness(1_000);
    let dir = TempDir::new("cadence");
    let mut store = EventStore::open(dir.db()).unwrap();
    let mut projection = Projection::new(kit::specs()).unwrap();
    let mut saved = Vec::new();

    for chunk in harness.applied.chunks(100) {
        store.append_batch(chunk).unwrap();
        projection.catch_up(&store).unwrap();
        if let Some(meta) = store.maybe_snapshot(&projection, 100).unwrap() {
            saved.push(meta.seq);
        }
    }

    assert_eq!(saved, [100, 200, 300, 400, 500, 600, 700, 800, 900, 1_000]);
    let rows: Vec<u64> = store
        .snapshot_rows()
        .unwrap()
        .iter()
        .map(|row| row.seq)
        .collect();
    assert_eq!(rows, [900, 1_000]);
    assert_eq!(rows.len(), SNAPSHOT_KEEP);

    // The same seq again is a no-op: cadence is idempotent.
    assert!(store.maybe_snapshot(&projection, 100).unwrap().is_none());
    assert_eq!(store.snapshot_rows().unwrap().len(), SNAPSHOT_KEEP);

    let error = store.maybe_snapshot(&projection, 0).unwrap_err();
    assert!(matches!(error, StoreError::InvalidCadence), "{error:?}");
}

#[test]
fn a_tampered_body_is_a_corrupt_snapshot_and_falls_back() {
    let (dir, store) = snapshot_seeded("tamper-body");
    {
        let conn = common::raw(&dir.db());
        conn.execute_batch("UPDATE snapshots SET body = body || ' ';")
            .unwrap();
    }

    let seq = snapshot_seq();
    let error = store.load_snapshot().unwrap_err();
    assert!(
        matches!(error, StoreError::CorruptSnapshot { seq: found } if found == seq),
        "{error:?}"
    );

    let restored = store.restore(kit::specs()).unwrap();
    assert_eq!(
        restored.path,
        RestorePath::Replay {
            events: seq,
            reason: FallbackReason::CorruptSnapshot
        }
    );
    let full = Projection::replay(kit::specs(), &store).unwrap();
    assert_eq!(canonical(&restored.projection), canonical(&full));
}

#[test]
fn a_tampered_head_hash_falls_back_with_head_mismatch() {
    let (dir, store) = snapshot_seeded("tamper-head");
    {
        let conn = common::raw(&dir.db());
        conn.execute_batch("UPDATE snapshots SET head_hash = zeroblob(32);")
            .unwrap();
    }

    // The body still matches its hash, so loading succeeds; binding the
    // snapshot to this log is `restore`'s job, and it fails there.
    let meta = store.load_snapshot().unwrap().expect("the row loads");
    assert_eq!(meta.head_hash, [0; 32]);

    let restored = store.restore(kit::specs()).unwrap();
    assert_eq!(
        restored.path,
        RestorePath::Replay {
            events: snapshot_seq(),
            reason: FallbackReason::HeadMismatch
        }
    );
    let full = Projection::replay(kit::specs(), &store).unwrap();
    assert_eq!(canonical(&restored.projection), canonical(&full));
}

#[test]
fn an_unknown_format_falls_back_to_a_replay() {
    let (dir, store) = snapshot_seeded("tamper-format");
    {
        let conn = common::raw(&dir.db());
        conn.execute_batch("UPDATE snapshots SET format = 99;")
            .unwrap();
    }

    let error = store.load_snapshot().unwrap_err();
    assert!(
        matches!(
            error,
            StoreError::SnapshotFormat {
                seq: 1_500,
                format: 99,
                supported: SNAPSHOT_FORMAT
            }
        ),
        "{error:?}"
    );

    let restored = store.restore(kit::specs()).unwrap();
    assert_eq!(
        restored.path,
        RestorePath::Replay {
            events: snapshot_seq(),
            reason: FallbackReason::UnknownFormat
        }
    );
}

#[test]
fn changed_specs_fall_back_and_replay_under_the_new_specs() {
    let (_dir, mut store, _harness) = seeded("specs-changed", 300);
    let projection = Projection::replay(kit::specs(), &store).unwrap();
    store.save_snapshot(&projection).unwrap();

    let changed = vec![
        InstrumentSpec::new(
            kit::SPOT,
            ValuationKind::CashSettled,
            kit::dec("2"),
            kit::dec("1"),
        )
        .unwrap(),
        kit::perp_spec(),
    ];

    let restored = store.restore(changed.clone()).unwrap();
    assert_eq!(
        restored.path,
        RestorePath::Replay {
            events: 300,
            reason: FallbackReason::SpecsChanged
        }
    );
    let replayed = Projection::replay(changed, &store).unwrap();
    assert_eq!(canonical(&restored.projection), canonical(&replayed));
    assert_ne!(restored.projection, projection);
}

#[test]
fn an_empty_store_has_nothing_to_snapshot_and_restores_empty() {
    let dir = TempDir::new("empty-store");
    let mut store = EventStore::open(dir.db()).unwrap();
    let empty = Projection::new(kit::specs()).unwrap();

    let error = store.save_snapshot(&empty).unwrap_err();
    assert!(matches!(error, StoreError::NothingToSnapshot), "{error:?}");
    assert!(store.load_snapshot().unwrap().is_none());
    assert!(store.snapshot_rows().unwrap().is_empty());

    let restored = store.restore(kit::specs()).unwrap();
    assert_eq!(
        restored.path,
        RestorePath::Replay {
            events: 0,
            reason: FallbackReason::NoSnapshot
        }
    );
    assert_eq!(restored.projection, empty);

    // A projection built away from this store is ahead of it.
    let ahead = busy_harness(5);
    let error = store.save_snapshot(&ahead.projection).unwrap_err();
    assert!(
        matches!(error, StoreError::SnapshotAhead { seq: 5, head: 0 }),
        "{error:?}"
    );
}

#[test]
fn restoring_twice_after_the_log_grew_is_identical() {
    let harness = busy_harness(EVENTS);
    let dir = TempDir::new("restore-twice");
    let mut store = EventStore::open(dir.db()).unwrap();
    store.append_batch(&harness.applied[..SNAPSHOT_AT]).unwrap();
    let snapshot = Projection::replay(kit::specs(), &store).unwrap();
    store.save_snapshot(&snapshot).unwrap();
    store.append_batch(&harness.applied[SNAPSHOT_AT..]).unwrap();

    let first = store.restore(kit::specs()).unwrap();
    let second = store.restore(kit::specs()).unwrap();

    assert_eq!(first.path, second.path);
    assert_eq!(first.projection, second.projection);
    assert_eq!(canonical(&first.projection), canonical(&second.projection));
    assert_eq!(
        first.path,
        RestorePath::Snapshot {
            seq: snapshot_seq(),
            tail_events: tail_len()
        }
    );
}

#[test]
fn a_v1_file_migrates_to_v3_explicitly_schema_v3() {
    let dir = TempDir::new("migrate-v1");
    let head = {
        let mut store = EventStore::open(dir.db()).unwrap();
        store.append_batch(&common::sample_entries()).unwrap();
        store.head().unwrap()
    };

    // The v1 schema is v2 without the snapshots table: remove it and set the
    // version back to simulate a file written before P5-T08.
    {
        let conn = common::raw(&dir.db());
        conn.execute_batch("DROP TABLE snapshots; PRAGMA user_version = 1;")
            .unwrap();
    }

    // An old file is refused until the explicit migration command runs.
    let refused = EventStore::open(dir.db()).unwrap_err();
    assert!(
        matches!(
            refused,
            StoreError::MigrationRequired {
                found: 1,
                wanted: 3
            }
        ),
        "{refused:?}"
    );
    let migrated = EventStore::migrate_file(&dir.db()).unwrap();
    assert_eq!((migrated.from, migrated.to), (1, SCHEMA_VERSION));
    assert!(migrated.migrated);

    let store = EventStore::open(dir.db()).unwrap();
    let version: i64 = common::raw(&dir.db())
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(store.head().unwrap(), head);
    let report = store.verify().unwrap();
    assert!(report.is_intact(), "{report:?}");
    assert_eq!(report.checked, 9);
    // The table exists again (an empty list, not a "no such table" error).
    assert!(store.snapshot_rows().unwrap().is_empty());
}

#[test]
fn v2_store_migrates_from_backup_and_keeps_old_payloads_schema_v3() {
    let dir = TempDir::new("migrate-v2");
    let head = {
        let mut store = EventStore::open(dir.db()).unwrap();
        let mut entry = common::entry(
            0,
            LedgerEvent::OrderCanceled {
                order_id: ap_core::ids::OrderId::from_parts(2, 2).unwrap(),
            },
        );
        entry.caller_client = None;
        store.append(&entry).unwrap();
        let mut named = common::entry(
            1000,
            LedgerEvent::OrderCanceled {
                order_id: ap_core::ids::OrderId::from_parts(3, 3).unwrap(),
            },
        );
        // A genuine pre-v3 row: its payload has no callerClient.
        named.caller_client = None;
        store.append(&named).unwrap();
        store.head().unwrap()
    };
    let payloads_before: Vec<String> = {
        let conn = common::raw(&dir.db());
        let mut stmt = conn
            .prepare("SELECT payload FROM events ORDER BY seq")
            .unwrap();
        let rows = stmt.query_map([], |row| row.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    // Simulate a v2 file: no caller_client column, schema version 2.
    {
        let conn = common::raw(&dir.db());
        conn.execute_batch(
            "ALTER TABLE events DROP COLUMN caller_client; PRAGMA user_version = 2;",
        )
        .unwrap();
    }
    assert!(matches!(
        EventStore::open(dir.db()).unwrap_err(),
        StoreError::MigrationRequired {
            found: 2,
            wanted: 3
        }
    ));
    let backup = dir.path().join("ledger.v2.bak");
    ap_store::backup_database(&dir.db(), &backup).unwrap();
    assert!(backup.exists());
    let report = EventStore::migrate_file(&dir.db()).unwrap();
    assert_eq!((report.from, report.to), (2, 3));
    assert!(report.migrated);
    let store = EventStore::open(dir.db()).unwrap();
    assert_eq!(store.head().unwrap(), head);
    let payloads_after: Vec<String> = {
        let conn = common::raw(&dir.db());
        let mut stmt = conn
            .prepare("SELECT payload FROM events ORDER BY seq")
            .unwrap();
        let rows = stmt.query_map([], |row| row.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    assert_eq!(
        payloads_before, payloads_after,
        "migration must not rewrite old payloads"
    );
    assert!(store.verify().unwrap().is_intact());
    let mut store = store;
    let mut fresh = common::entry(
        2000,
        LedgerEvent::OrderCanceled {
            order_id: ap_core::ids::OrderId::from_parts(4, 4).unwrap(),
        },
    );
    fresh.caller_client = Some("app".to_owned());
    let stored = store.append(&fresh).unwrap();
    assert_eq!(stored.entry.caller_client.as_deref(), Some("app"));
    assert!(store.verify().unwrap().is_intact());
    // Backup is an intact, unmigrated v2 copy that still opens with a v2 reader.
    let backup_version: i64 = common::raw(&backup)
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(backup_version, 2);
}
