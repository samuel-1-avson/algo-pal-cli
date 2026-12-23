//! `AP-022`: an append must stay flat from 1,000 to 100,000 historical
//! records. The projection is primed with that many accounts and the measured
//! closure is the exact validation + durable append + apply sequence used by
//! `OmsService::commit_batch`.
//!
//! One sample is one append of one event, with the flush to disk that makes it
//! durable. The number in the name is the history before it, not the size of a
//! batch. Warm-up and samples add some thousand events to that history.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

use std::hint::black_box;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ap_core::enums::Actor;
use ap_core::ids::AccountId;
use ap_core::ledger::{BookId, Epoch, LedgerEntry, LedgerEvent};
use ap_core::money::{Currency, Money};
use ap_store::{EventStore, InstrumentSpec, Projection};
use criterion::{
    BenchmarkId, Criterion, SamplingMode, Throughput, criterion_group, criterion_main,
};
use jiff::Timestamp;

const OPEN_MS: i64 = 1_767_225_600_000;

fn usd(minor: i64) -> Money {
    Money::parse(
        &format!("{}.{:02}", minor / 100, minor % 100),
        Currency::Usd,
    )
    .unwrap()
}

fn opened(at: i64, account: AccountId) -> LedgerEntry {
    LedgerEntry {
        at: Timestamp::from_millisecond(at).unwrap(),
        actor: Actor::Operator,
        caller_client: None,
        account,
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event: LedgerEvent::AccountOpened {
            currency: Currency::Usd,
            starting_cash: usd(100_000),
            timezone: "UTC".to_owned(),
        },
    }
}

fn deposit(at: i64, account: AccountId) -> LedgerEntry {
    LedgerEntry {
        at: Timestamp::from_millisecond(at).unwrap(),
        actor: Actor::Operator,
        caller_client: None,
        account,
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event: LedgerEvent::CashDeposited {
            book: BookId::Manual,
            amount: usd(100),
        },
    }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn bench_append(c: &mut Criterion) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut group = c.benchmark_group("append_scaling");
    group
        .sampling_mode(SamplingMode::Flat)
        .measurement_time(Duration::from_nanos(1))
        .sample_size(5_000)
        .nresamples(2_000)
        .throughput(Throughput::Elements(1));
    for history in [1_000_u32, 100_000_u32] {
        let dir = std::env::temp_dir().join(format!(
            "algopal-append-bench-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let scratch = Scratch(dir);
        let path = scratch.0.join("ledger.sqlite");
        let mut store = EventStore::open(&path).unwrap();
        let first = AccountId::from_parts(1, 1).unwrap();
        let mut next_account = 1_u32;
        let mut built = 0_u64;
        while next_account <= history {
            let chunk_end = (next_account + 999).min(history);
            let entries: Vec<LedgerEntry> = (next_account..=chunk_end)
                .map(|index| {
                    let at = OPEN_MS + i64::from(index) * 100;
                    opened(at, AccountId::from_parts(1, u128::from(index)).unwrap())
                })
                .collect();
            store.append_batch(&entries).unwrap();
            built += entries.len() as u64;
            next_account = chunk_end + 1;
        }
        assert_eq!(built, u64::from(history));
        let mut projection =
            Projection::replay(std::iter::empty::<InstrumentSpec>(), &store).unwrap();
        let mut seq = built;
        let mut at = OPEN_MS + i64::from(history) * 100 + 1_000;
        group.bench_with_input(BenchmarkId::from_parameter(built), &built, |bencher, _| {
            bencher.iter(|| {
                seq += 1;
                at += 1_000;
                let entry = deposit(at, first);
                projection
                    .dry_run_batch(std::slice::from_ref(&entry))
                    .unwrap();
                store
                    .append_after(seq - 1, std::slice::from_ref(&entry))
                    .unwrap();
                projection.apply_entry(seq, &entry).unwrap();
                black_box(seq);
            });
        });
        drop(projection);
        drop(store);
        drop(scratch);
    }
    group.finish();
}

criterion_group!(benches, bench_append);
criterion_main!(benches);
