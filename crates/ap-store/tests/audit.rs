//! Tamper tests for hash-chain verification (P5-T03).
//!
//! Each test builds a clean log, then edits the file through a raw
//! `rusqlite` connection after dropping both append-only triggers, and checks
//! that `verify` reports the exact first broken `seq`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use ap_store::{BreakReason, ChainBreak, ChainHead, EventStore, StoreError, StoredEvent};
use rusqlite::params;

use common::{TempDir, manual_hash, numbered_entry, raw_row, sample_entries, tamper};

/// A store holding the nine sample entries.
fn seeded(label: &str) -> (TempDir, EventStore, Vec<StoredEvent>) {
    let dir = TempDir::new(label);
    let mut store = EventStore::open(dir.db()).unwrap();
    let stored = store.append_batch(&sample_entries()).unwrap();
    assert_eq!(stored.len(), 9);
    (dir, store, stored)
}

fn head_of(event: &StoredEvent) -> ChainHead {
    ChainHead {
        seq: event.seq,
        hash: event.hash,
    }
}

fn first_break(store: &EventStore) -> ChainBreak {
    store
        .verify()
        .unwrap()
        .first_break
        .expect("verify reports a break")
}

#[test]
fn a_clean_log_is_intact() {
    let (_dir, store, stored) = seeded("clean");
    let report = store.verify().unwrap();
    assert!(report.is_intact(), "{report:?}");
    assert_eq!(report.checked, 9);
    assert_eq!(report.head, head_of(&stored[8]));
    assert_eq!(report.head, store.head().unwrap());
}

#[test]
fn an_empty_log_is_intact_with_nothing_checked() {
    let dir = TempDir::new("audit-empty");
    let store = EventStore::open(dir.db()).unwrap();
    let report = store.verify().unwrap();
    assert!(report.is_intact());
    assert_eq!(report.checked, 0);
    assert_eq!(report.head, ChainHead::GENESIS);
    assert!(
        store
            .verify_against(&ChainHead::GENESIS)
            .unwrap()
            .is_intact()
    );
}

#[test]
fn an_edited_payload_breaks_at_its_seq_with_a_hash_mismatch() {
    let (dir, store, stored) = seeded("edit-payload");
    let conn = tamper(&dir.db());
    let changed = conn
        .execute(
            "UPDATE events SET payload = replace(payload, 'operator', 'intruder') WHERE seq = 3",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1);

    let report = store.verify().unwrap();
    assert_eq!(
        report.first_break,
        Some(ChainBreak {
            seq: 3,
            reason: BreakReason::HashMismatch
        })
    );
    assert_eq!(report.checked, 2);
    assert_eq!(report.head, head_of(&stored[1]));
}

#[test]
fn an_edited_payload_with_a_recomputed_hash_breaks_the_next_link() {
    let (dir, store, _stored) = seeded("edit-rehash");
    let conn = tamper(&dir.db());
    let (payload, prev_hash, _hash) = raw_row(&conn, 3);
    let forged = payload.replace("operator", "intruder");
    assert_ne!(forged, payload);
    let forged_hash = manual_hash(&prev_hash, 3, forged.as_bytes());
    conn.execute(
        "UPDATE events SET payload = ?1, hash = ?2 WHERE seq = 3",
        params![forged, forged_hash],
    )
    .unwrap();

    let report = store.verify().unwrap();
    assert_eq!(
        report.first_break,
        Some(ChainBreak {
            seq: 4,
            reason: BreakReason::PrevHashMismatch
        })
    );
    assert_eq!(report.checked, 3);
    assert_eq!(
        report.head,
        ChainHead {
            seq: 3,
            hash: forged_hash
        }
    );
}

#[test]
fn a_deleted_row_breaks_at_the_next_seq_with_a_gap() {
    let (dir, store, _stored) = seeded("delete-row");
    let conn = tamper(&dir.db());
    assert_eq!(
        conn.execute("DELETE FROM events WHERE seq = 3", [])
            .unwrap(),
        1
    );

    assert_eq!(
        first_break(&store),
        ChainBreak {
            seq: 4,
            reason: BreakReason::SeqGap {
                expected: 3,
                found: 4
            }
        }
    );
}

#[test]
fn swapped_rows_break_at_the_first_swapped_seq() {
    let (dir, store, _stored) = seeded("swap-rows");
    let conn = tamper(&dir.db());
    let (payload3, _, hash3) = raw_row(&conn, 3);
    let (payload4, _, hash4) = raw_row(&conn, 4);
    let swap = "UPDATE events SET payload = ?1, hash = ?2 WHERE seq = ?3";
    conn.execute(swap, params![payload4, hash4, 3]).unwrap();
    conn.execute(swap, params![payload3, hash3, 4]).unwrap();

    // Row 3 still links to row 2, but its hash was computed for seq 4 with a
    // different prev_hash, so the recomputed hash differs.
    assert_eq!(
        first_break(&store),
        ChainBreak {
            seq: 3,
            reason: BreakReason::HashMismatch
        }
    );
}

#[test]
fn a_changed_actor_column_is_a_column_mismatch() {
    let (dir, store, _stored) = seeded("actor-column");
    let conn = tamper(&dir.db());
    conn.execute("UPDATE events SET actor = 'SYSTEM' WHERE seq = 3", [])
        .unwrap();

    let report = store.verify().unwrap();
    assert_eq!(
        report.first_break,
        Some(ChainBreak {
            seq: 3,
            reason: BreakReason::ColumnMismatch { column: "actor" }
        })
    );
    assert_eq!(report.checked, 2);
}

#[test]
fn every_denormalized_column_is_checked_against_the_payload() {
    // Seq 5 has a correlation id and a causation seq, so no column is NULL.
    let cases = [
        ("ts_ms", "ts_ms = ts_ms + 1"),
        ("kind", "kind = 'ORDER_CANCELED'"),
        ("actor", "actor = 'USER '"),
        ("account", "account = '01ARZ3NDEKTSV4RRFFQ69G5FAV'"),
        ("epoch", "epoch = 2"),
        ("correlation_id", "correlation_id = NULL"),
        ("causation_seq", "causation_seq = 2"),
        // Same text, wrong storage class: a BLOB never equals TEXT.
        ("actor", "actor = CAST('USER' AS BLOB)"),
    ];
    for (column, assignment) in cases {
        let (dir, store, _stored) = seeded(column);
        let conn = tamper(&dir.db());
        let changed = conn
            .execute(&format!("UPDATE events SET {assignment} WHERE seq = 5"), [])
            .unwrap();
        assert_eq!(changed, 1, "{assignment}");
        assert_eq!(
            first_break(&store),
            ChainBreak {
                seq: 5,
                reason: BreakReason::ColumnMismatch { column }
            },
            "{assignment}"
        );
    }
}

#[test]
fn a_pretty_printed_payload_with_a_valid_hash_is_non_canonical() {
    let (dir, store, _stored) = seeded("whitespace");
    let conn = tamper(&dir.db());
    let (payload, prev_hash, _hash) = raw_row(&conn, 3);
    let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
    let pretty = serde_json::to_string_pretty(&value).unwrap();
    assert_ne!(pretty, payload);
    let pretty_hash = manual_hash(&prev_hash, 3, pretty.as_bytes());
    conn.execute(
        "UPDATE events SET payload = ?1, hash = ?2 WHERE seq = 3",
        params![pretty, pretty_hash],
    )
    .unwrap();

    assert_eq!(
        first_break(&store),
        ChainBreak {
            seq: 3,
            reason: BreakReason::NonCanonicalPayload
        }
    );
}

#[test]
fn an_unparseable_payload_with_a_valid_hash_is_reported_and_reads_fail() {
    let (dir, store, _stored) = seeded("unparseable");
    let conn = tamper(&dir.db());
    let (_payload, prev_hash, _hash) = raw_row(&conn, 3);
    let junk = r#"{"note":"must-not-be-echoed"}"#;
    let junk_hash = manual_hash(&prev_hash, 3, junk.as_bytes());
    conn.execute(
        "UPDATE events SET payload = ?1, hash = ?2 WHERE seq = 3",
        params![junk, junk_hash],
    )
    .unwrap();

    let broken = first_break(&store);
    assert_eq!(broken.seq, 3);
    match &broken.reason {
        BreakReason::Unparseable { reason } => {
            assert!(!reason.contains("must-not-be-echoed"), "{reason}");
        }
        other => panic!("expected Unparseable, got {other:?}"),
    }

    match store.get(3) {
        Err(StoreError::Corrupt { seq: 3, reason }) => {
            assert!(!reason.contains("must-not-be-echoed"), "{reason}");
        }
        other => panic!("expected Corrupt at seq 3, got {other:?}"),
    }
    assert!(matches!(
        store.read_range(1, 10),
        Err(StoreError::Corrupt { seq: 3, .. })
    ));
}

#[test]
fn a_truncated_tail_is_detected_only_against_an_anchor() {
    let (dir, store, stored) = seeded("truncate");
    let anchor = store.head().unwrap();
    assert_eq!(anchor.seq, 9);
    let conn = tamper(&dir.db());
    conn.execute("DELETE FROM events WHERE seq = 9", [])
        .unwrap();

    let plain = store.verify().unwrap();
    assert!(plain.is_intact(), "{plain:?}");
    assert_eq!(plain.checked, 8);

    let anchored = store.verify_against(&anchor).unwrap();
    assert_eq!(
        anchored.first_break,
        Some(ChainBreak {
            seq: 9,
            reason: BreakReason::Truncated
        })
    );
    assert_eq!(anchored.checked, 8);
    assert_eq!(anchored.head, head_of(&stored[7]));

    // An older anchor that is still present passes.
    assert!(
        store
            .verify_against(&head_of(&stored[4]))
            .unwrap()
            .is_intact()
    );
}

#[test]
fn an_anchor_with_a_different_hash_is_reported_at_its_seq() {
    let (_dir, store, stored) = seeded("anchor-mismatch");
    let forged = ChainHead {
        seq: 3,
        hash: [7; 32],
    };
    let report = store.verify_against(&forged).unwrap();
    assert_eq!(
        report.first_break,
        Some(ChainBreak {
            seq: 3,
            reason: BreakReason::AnchorMismatch
        })
    );
    assert_eq!(report.checked, 2);
    assert_eq!(report.head, head_of(&stored[1]));
}

#[test]
fn a_clean_log_of_a_thousand_events_is_intact() {
    let dir = TempDir::new("thousand");
    let mut store = EventStore::open(dir.db()).unwrap();
    for batch in 0..10_u64 {
        let entries: Vec<_> = (0..100_u64)
            .map(|index| numbered_entry(batch * 100 + index))
            .collect();
        store.append_batch(&entries).unwrap();
    }
    assert_eq!(store.len().unwrap(), 1000);

    let report = store.verify().unwrap();
    assert!(report.is_intact(), "{report:?}");
    assert_eq!(report.checked, 1000);
    assert_eq!(report.head, store.head().unwrap());
    assert!(store.verify_against(&report.head).unwrap().is_intact());
}
