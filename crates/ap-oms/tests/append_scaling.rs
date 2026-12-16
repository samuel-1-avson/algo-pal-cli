//! `AP-022`: validation of an append is staged with an undo log on the live
//! projection, so it neither clones accumulated history nor leaves partial
//! state behind when a later entry in a batch is rejected.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use ap_core::enums::Actor;
use ap_core::ids::AccountId;
use ap_core::ledger::{BookId, Epoch, LedgerEntry, LedgerEvent};
use ap_core::money::{Currency, Money};
use ap_store::{EventStore, InstrumentSpec, Projection};
use jiff::Timestamp;

const OPEN_MS: i64 = 1_767_225_600_000;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "algopal-append-scaling-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn usd(amount: &str) -> Money {
    Money::parse(amount, Currency::Usd).unwrap()
}

fn entry(account: AccountId, at: i64, event: LedgerEvent) -> LedgerEntry {
    LedgerEntry {
        at: Timestamp::from_millisecond(at).unwrap(),
        actor: Actor::Operator,
        caller_client: None,
        account,
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event,
    }
}

fn opened(account: AccountId, at: i64) -> LedgerEntry {
    entry(
        account,
        at,
        LedgerEvent::AccountOpened {
            currency: Currency::Usd,
            starting_cash: usd("1000"),
            timezone: "UTC".to_owned(),
        },
    )
}

fn deposit(account: AccountId, at: i64, amount: &str) -> LedgerEntry {
    entry(
        account,
        at,
        LedgerEvent::CashDeposited {
            book: BookId::Manual,
            amount: usd(amount),
        },
    )
}

#[test]
fn append_scaling_dry_run_batch_restores_every_field_and_is_clone_free() {
    let scratch = Scratch::new("rollback");
    let path = scratch.0.join("ledger.sqlite");
    let mut store = EventStore::open(&path).unwrap();
    let account = AccountId::from_parts(9, 9).unwrap();
    let other = AccountId::from_parts(9, 10).unwrap();
    store.append(&opened(account, OPEN_MS)).unwrap();
    store
        .append(&deposit(account, OPEN_MS + 1_000, "50"))
        .unwrap();
    store.append(&opened(other, OPEN_MS + 2_000)).unwrap();
    let mut projection = Projection::replay(std::iter::empty::<InstrumentSpec>(), &store).unwrap();
    let before = projection.clone();
    assert_eq!(projection.last_seq(), 3);

    // A valid single entry: validation succeeds and restores the projection
    // exactly, including last_seq, last_at and peak equity.
    let valid = deposit(account, OPEN_MS + 5_000, "25");
    projection
        .dry_run_batch(std::slice::from_ref(&valid))
        .unwrap();
    assert_eq!(
        projection, before,
        "dry_run_batch must leave the live projection untouched after success"
    );

    // A valid first entry followed by an invalid duplicate account opening:
    // the error is reported and the first entry's mutation is rolled back.
    let batch = [
        deposit(account, OPEN_MS + 5_000, "25"),
        opened(other, OPEN_MS + 6_000),
    ];
    let error = projection.dry_run_batch(&batch).unwrap_err();
    assert!(error.to_string().contains("already"), "{error}");
    assert_eq!(
        projection, before,
        "a rejected batch must roll back earlier entries completely"
    );

    // Real application still works after dry runs.
    let stored = store.append(&valid).unwrap();
    assert_eq!(stored.seq, 4);
    projection.apply_entry(stored.seq, &valid).unwrap();
    let after = projection.clone();
    projection
        .dry_run_batch(&[
            deposit(account, OPEN_MS + 7_000, "1"),
            opened(other, OPEN_MS + 8_000),
        ])
        .unwrap_err();
    assert_eq!(projection, after);
}
