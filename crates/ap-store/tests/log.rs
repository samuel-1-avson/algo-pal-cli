//! Integration tests for the append-only event log (P5-T02).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::BTreeSet;

use ap_core::ledger::{LedgerEntry, LedgerEvent};
use ap_core::types::RiskPolicy;
use ap_store::{
    ChainHead, EventStore, GENESIS_HASH, SCHEMA_VERSION, StoreError, chain_hash, to_canonical_json,
};
use serde::Serialize;

use common::{TempDir, entry, manual_hash, raw, sample_entries};

fn seq_of(index: usize) -> u64 {
    u64::try_from(index).unwrap() + 1
}

#[test]
fn appended_entries_of_many_kinds_read_back_unchanged() {
    let dir = TempDir::new("round-trip");
    let mut store = EventStore::open(dir.db()).unwrap();
    let entries = sample_entries();
    let kinds: BTreeSet<&str> = entries.iter().map(|e| e.event.kind()).collect();
    assert!(kinds.len() >= 6, "{kinds:?}");

    for (index, entry) in entries.iter().enumerate() {
        let stored = store.append(entry).unwrap();
        assert_eq!(stored.seq, seq_of(index));
        assert_eq!(&stored.entry, entry);
    }

    for (index, entry) in entries.iter().enumerate() {
        let stored = store.get(seq_of(index)).unwrap().expect("event exists");
        assert_eq!(&stored.entry, entry);
    }
    let all = store.read_range(1, 100).unwrap();
    let read: Vec<&LedgerEntry> = all.iter().map(|s| &s.entry).collect();
    assert_eq!(read, entries.iter().collect::<Vec<_>>());

    let middle = store.read_range(3, 2).unwrap();
    assert_eq!(middle.iter().map(|s| s.seq).collect::<Vec<_>>(), [3, 4]);

    let tail = store.tail(3).unwrap();
    assert_eq!(tail.iter().map(|s| s.seq).collect::<Vec<_>>(), [7, 8, 9]);
    assert_eq!(tail[2].entry, entries[8]);
    assert_eq!(store.tail(100).unwrap().len(), entries.len());

    assert!(store.get(0).unwrap().is_none());
    assert!(store.get(10).unwrap().is_none());
    assert!(store.get(u64::MAX).unwrap().is_none());
    assert!(store.read_range(u64::MAX, 5).unwrap().is_empty());
    assert_eq!(store.len().unwrap(), 9);
    assert!(!store.is_empty().unwrap());
}

#[test]
fn an_empty_log_has_the_genesis_head() {
    let dir = TempDir::new("empty");
    let store = EventStore::open(dir.db()).unwrap();
    assert_eq!(store.head().unwrap(), ChainHead::GENESIS);
    assert_eq!(store.head().unwrap().hash, GENESIS_HASH);
    assert_eq!(ChainHead::GENESIS.hash_hex(), "0".repeat(64));
    assert_eq!(store.len().unwrap(), 0);
    assert!(store.is_empty().unwrap());
    assert!(store.tail(5).unwrap().is_empty());
}

#[test]
fn seq_is_contiguous_and_each_prev_hash_links_to_the_previous_hash() {
    let dir = TempDir::new("links");
    let mut store = EventStore::open(dir.db()).unwrap();
    let stored = store.append_batch(&sample_entries()).unwrap();

    let mut prev = GENESIS_HASH;
    for (index, event) in stored.iter().enumerate() {
        assert_eq!(event.seq, seq_of(index));
        assert_eq!(event.prev_hash, prev, "seq {}", event.seq);
        assert_ne!(event.hash, prev);
        prev = event.hash;
    }
    assert_eq!(store.head().unwrap(), ChainHead { seq: 9, hash: prev });
    assert_eq!(store.read_range(1, 100).unwrap(), stored);
}

#[test]
fn each_stored_hash_is_blake3_of_prev_hash_seq_and_canonical_payload() {
    let dir = TempDir::new("manual-hash");
    let mut store = EventStore::open(dir.db()).unwrap();
    let entries = sample_entries();
    store.append_batch(&entries).unwrap();

    let conn = raw(&dir.db());
    let mut stmt = conn
        .prepare("SELECT seq, payload, prev_hash, hash FROM events ORDER BY seq")
        .unwrap();
    let rows: Vec<(i64, String, Vec<u8>, Vec<u8>)> = stmt
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), entries.len());

    let mut prev = vec![0_u8; 32];
    for ((seq, payload, prev_hash, hash), entry) in rows.iter().zip(&entries) {
        let seq = u64::try_from(*seq).unwrap();
        assert_eq!(prev_hash, &prev, "seq {seq} links to the previous hash");
        assert_eq!(payload, &to_canonical_json(entry).unwrap());
        let expected = manual_hash(prev_hash, seq, payload.as_bytes());
        assert_eq!(hash.as_slice(), expected.as_slice(), "seq {seq}");
        let prev_array: [u8; 32] = prev_hash.as_slice().try_into().unwrap();
        assert_eq!(chain_hash(&prev_array, seq, payload.as_bytes()), expected);
        prev.clone_from(hash);
    }
}

#[test]
fn raw_update_and_delete_are_rejected_as_append_only() {
    let dir = TempDir::new("triggers");
    let mut store = EventStore::open(dir.db()).unwrap();
    store.append_batch(&sample_entries()[..3]).unwrap();
    let before = store.get(2).unwrap();
    let head = store.head().unwrap();

    let conn = raw(&dir.db());
    let update = conn
        .execute("UPDATE events SET actor = 'SYSTEM' WHERE seq = 2", [])
        .unwrap_err();
    assert!(update.to_string().contains("append-only"), "{update}");
    let delete = conn
        .execute("DELETE FROM events WHERE seq = 2", [])
        .unwrap_err();
    assert!(delete.to_string().contains("append-only"), "{delete}");

    assert_eq!(store.get(2).unwrap(), before);
    assert_eq!(store.head().unwrap(), head);
    assert_eq!(store.len().unwrap(), 3);
    assert!(store.verify().unwrap().is_intact());
}

#[test]
fn reopening_keeps_the_head_and_the_next_append_continues_the_chain() {
    let dir = TempDir::new("reopen");
    let entries = sample_entries();
    let head = {
        let mut store = EventStore::open(dir.db()).unwrap();
        store.append_batch(&entries[..4]).unwrap();
        store.head().unwrap()
    };
    assert_eq!(head.seq, 4);

    let mut store = EventStore::open(dir.db()).unwrap();
    assert_eq!(store.head().unwrap(), head);
    let next = store.append(&entries[4]).unwrap();
    assert_eq!(next.seq, 5);
    assert_eq!(next.prev_hash, head.hash);

    let report = store.verify().unwrap();
    assert!(report.is_intact(), "{report:?}");
    assert_eq!(report.checked, 5);
}

#[test]
fn two_handles_appending_alternately_build_one_contiguous_chain() {
    let dir = TempDir::new("two-handles");
    let mut first = EventStore::open(dir.db()).unwrap();
    let mut second = EventStore::open(dir.db()).unwrap();
    let entries = sample_entries();

    let mut prev = GENESIS_HASH;
    for (index, entry) in entries.iter().enumerate() {
        let store = if index % 2 == 0 {
            &mut first
        } else {
            &mut second
        };
        let stored = store.append(entry).unwrap();
        assert_eq!(stored.seq, seq_of(index));
        assert_eq!(stored.prev_hash, prev);
        prev = stored.hash;
    }

    assert_eq!(first.head().unwrap(), second.head().unwrap());
    for store in [&first, &second] {
        let report = store.verify().unwrap();
        assert!(report.is_intact(), "{report:?}");
        assert_eq!(report.checked, 9);
    }
}

#[test]
fn a_batch_with_a_bad_third_entry_leaves_the_log_unchanged() {
    let dir = TempDir::new("batch-atomic");
    let mut store = EventStore::open(dir.db()).unwrap();
    let entries = sample_entries();
    store.append_batch(&entries[..2]).unwrap();
    let head = store.head().unwrap();

    let mut batch = entries[2..5].to_vec();
    batch[2].causation_seq = Some(99);
    let error = store.append_batch(&batch).unwrap_err();
    assert!(
        matches!(
            error,
            StoreError::InvalidCausation {
                seq: 5,
                causation_seq: 99,
                ..
            }
        ),
        "{error:?}"
    );

    assert_eq!(store.len().unwrap(), 2);
    assert_eq!(store.head().unwrap(), head);
    assert!(store.get(3).unwrap().is_none());

    // The same batch without the bad link commits as one unit.
    batch[2].causation_seq = Some(3);
    let stored = store.append_batch(&batch).unwrap();
    assert_eq!(stored.iter().map(|s| s.seq).collect::<Vec<_>>(), [3, 4, 5]);
    assert_eq!(stored[0].prev_hash, head.hash);
    assert!(store.append_batch(&[]).unwrap().is_empty());
    assert_eq!(store.len().unwrap(), 5);
}

#[test]
fn causation_seq_must_point_at_an_earlier_event() {
    let dir = TempDir::new("causation");
    let mut store = EventStore::open(dir.db()).unwrap();
    let entries = sample_entries();

    for causation in [0, 1, 2] {
        let mut first = entries[0].clone();
        first.causation_seq = Some(causation);
        let error = store.append(&first).unwrap_err();
        assert!(
            matches!(
                error,
                StoreError::InvalidCausation { seq: 1, causation_seq, kind: "ACCOUNT_OPENED" }
                    if causation_seq == causation
            ),
            "{error:?}"
        );
    }
    assert_eq!(store.len().unwrap(), 0);

    store.append_batch(&entries[..2]).unwrap();
    let mut third = entries[2].clone();
    third.causation_seq = Some(3);
    assert!(matches!(
        store.append(&third),
        Err(StoreError::InvalidCausation {
            seq: 3,
            causation_seq: 3,
            ..
        })
    ));
    third.causation_seq = Some(2);
    assert_eq!(store.append(&third).unwrap().entry.causation_seq, Some(2));

    // A later entry of a batch may point at an earlier entry of the same batch.
    let mut linked = entries[3].clone();
    linked.causation_seq = Some(4);
    let stored = store.append_batch(&[entries[4].clone(), linked]).unwrap();
    assert_eq!(stored[1].seq, 5);
    assert_eq!(stored[1].entry.causation_seq, Some(4));
}

#[test]
fn a_new_file_is_stamped_with_the_current_schema_version_schema_v3() {
    let dir = TempDir::new("user-version");
    drop(EventStore::open(dir.db()).unwrap());
    let version: i64 = raw(&dir.db())
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 3);
    assert_eq!(SCHEMA_VERSION, 3);

    // Reopening a v3 file leaves it as is.
    drop(EventStore::open(dir.db()).unwrap());
    let version: i64 = raw(&dir.db())
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 3);
    // The caller-client column exists on new files.
    let has_column: i64 = raw(&dir.db())
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('events') WHERE name = 'caller_client'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(has_column, 1);
}

#[test]
fn a_file_with_an_unknown_schema_version_is_rejected() {
    let dir = TempDir::new("future-version");
    {
        let conn = raw(&dir.db());
        conn.execute_batch("PRAGMA user_version = 99;").unwrap();
    }
    let error = EventStore::open(dir.db()).unwrap_err();
    assert!(
        matches!(
            error,
            StoreError::UnsupportedSchema {
                found: 99,
                supported: 3
            }
        ),
        "{error:?}"
    );
}

#[test]
fn the_store_runs_in_wal_mode() {
    let dir = TempDir::new("wal");
    let _store = EventStore::open(dir.db()).unwrap();
    let mode: String = raw(&dir.db())
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}

#[test]
fn an_in_memory_database_is_refused_because_it_cannot_use_wal() {
    let error = EventStore::open(":memory:").unwrap_err();
    assert!(
        matches!(
            error,
            StoreError::Pragma {
                pragma: "journal_mode",
                ..
            }
        ),
        "{error:?}"
    );
}

/// Fields are declared out of alphabetical order on purpose.
#[derive(Serialize)]
struct Outer {
    zeta: u32,
    alpha: Inner,
    middle: Vec<Inner>,
    beta: Option<String>,
}

#[derive(Serialize)]
struct Inner {
    yes: bool,
    big: f64,
    abc: &'static str,
}

#[test]
fn canonical_json_sorts_keys_at_every_depth_without_whitespace() {
    let value = Outer {
        zeta: 7,
        alpha: Inner {
            yes: true,
            big: 1.5,
            abc: "x y",
        },
        middle: vec![Inner {
            yes: false,
            big: -0.25,
            abc: "",
        }],
        beta: None,
    };
    let canonical = to_canonical_json(&value).unwrap();
    assert_eq!(
        canonical,
        r#"{"alpha":{"abc":"x y","big":1.5,"yes":true},"beta":null,"middle":[{"abc":"","big":-0.25,"yes":false}],"zeta":7}"#
    );

    // The stored payload of a ledger entry is canonical too.
    let stored = to_canonical_json(&sample_entries()[1]).unwrap();
    assert!(stored.starts_with(r#"{"account":"#), "{stored}");
    assert!(!stored.contains(['\n', '\t', '\r']));
    assert!(!stored.contains(": ") && !stored.contains(", "));
}

#[test]
fn a_risk_policy_with_a_nan_is_rejected_as_non_canonical() {
    let dir = TempDir::new("nan");
    let mut store = EventStore::open(dir.db()).unwrap();
    let policy = RiskPolicy {
        max_leverage: f64::NAN,
        ..RiskPolicy::default()
    };
    let bad = entry(
        0,
        LedgerEvent::RiskPolicySet {
            policy: Box::new(policy),
        },
    );
    let error = store.append(&bad).unwrap_err();
    assert!(
        matches!(
            error,
            StoreError::NonCanonical {
                seq: 1,
                kind: "RISK_POLICY_SET"
            }
        ),
        "{error:?}"
    );
    assert_eq!(store.len().unwrap(), 0);
}

#[test]
fn an_entry_time_below_a_millisecond_is_rejected_as_non_canonical() {
    let dir = TempDir::new("sub-ms");
    let mut store = EventStore::open(dir.db()).unwrap();
    let mut precise = sample_entries()[0].clone();
    precise.at = precise
        .at
        .checked_add(jiff::SignedDuration::from_nanos(1))
        .unwrap();
    assert!(matches!(
        store.append(&precise),
        Err(StoreError::NonCanonical { seq: 1, .. })
    ));
    assert!(store.is_empty().unwrap());
}

#[test]
fn concurrent_writers_on_two_threads_cannot_fork_the_chain() {
    let dir = TempDir::new("threads");
    let writers: Vec<_> = (0..2_u64)
        .map(|writer| {
            let mut store = EventStore::open(dir.db()).unwrap();
            std::thread::spawn(move || {
                for index in 0..40_u64 {
                    store
                        .append(&common::numbered_entry(writer * 1_000 + index))
                        .unwrap();
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }

    let store = EventStore::open(dir.db()).unwrap();
    let report = store.verify().unwrap();
    assert!(report.is_intact(), "{report:?}");
    assert_eq!(report.checked, 80);
    assert_eq!(store.len().unwrap(), 80);
}

#[test]
fn the_event_store_can_move_to_a_writer_thread() {
    fn assert_send<T: Send>() {}
    assert_send::<EventStore>();
    assert_send::<StoreError>();

    let dir = TempDir::new("send");
    let mut store = EventStore::open(dir.db()).unwrap();
    let entries = sample_entries();
    let handle = std::thread::spawn(move || {
        store.append_batch(&entries).unwrap();
        store
    });
    let store = handle.join().unwrap();
    assert_eq!(store.len().unwrap(), 9);
}

#[test]
fn caller_client_is_signed_into_the_chain_schema_v3() {
    let plain = TempDir::new("caller-plain");
    let named = TempDir::new("caller-named");
    let mut entry = common::entry(
        0,
        LedgerEvent::OrderCanceled {
            order_id: ap_core::ids::OrderId::from_parts(2, 2).unwrap(),
        },
    );
    entry.caller_client = None;
    let mut plain_store = EventStore::open(plain.db()).unwrap();
    let plain_stored = plain_store.append(&entry).unwrap();
    drop(plain_store);

    entry.caller_client = Some("cli".to_owned());
    let mut named_store = EventStore::open(named.db()).unwrap();
    let named_stored = named_store.append(&entry).unwrap();
    assert!(
        named_stored.hash != plain_stored.hash,
        "caller_client must be part of the signed payload"
    );
    let payload = raw(&named.db())
        .query_row("SELECT payload FROM events WHERE seq = 1", [], |row| {
            row.get::<_, String>(0)
        })
        .unwrap();
    assert!(payload.contains("\"callerClient\":\"cli\""), "{payload}");
    let column: Option<String> = raw(&named.db())
        .query_row(
            "SELECT caller_client FROM events WHERE seq = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(column.as_deref(), Some("cli"));
    assert!(named_store.verify().unwrap().is_intact());
    let back = named_store.read_range(1, 1).unwrap();
    assert_eq!(back[0].entry.caller_client.as_deref(), Some("cli"));
}

#[test]
fn v2_reader_refuses_a_v3_store_with_typed_unsupported_schema_schema_v3() {
    let error = ap_store::schema::ensure_supported_by(3, 2).unwrap_err();
    assert!(
        matches!(
            error,
            StoreError::UnsupportedSchema {
                found: 3,
                supported: 2
            }
        ),
        "{error:?}"
    );
}
