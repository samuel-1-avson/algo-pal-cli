//! M-02: looking for entries in the log beside its one writer.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use ap_core::ledger::{BookId, LedgerEvent};
use ap_store::{EventFilter, EventPage, EventStore, StoreError, StoredEvent};

use common::{TempDir, bot, entry, numbered_entry, raw, sample_entries, ts};

/// More than any log here has.
const ALL: usize = 10_000;
const FAR: u64 = 10_000;

fn seqs(page: &EventPage) -> Vec<u64> {
    page.events.iter().map(|event| event.seq).collect()
}

/// Sets a filter, and says whether an entry fits it.
type Case = (fn(&mut EventFilter), usize, fn(&StoredEvent) -> bool);

/// Each filter finds what a look at every entry finds.
#[test]
fn a_filter_finds_its_entries_and_only_those() {
    let dir = TempDir::new("search-filter");
    let mut entries = sample_entries();
    entries[2].caller_client = Some("cli".into());
    entries[3].caller_client = Some("mcp:hermes".into());
    let mut store = EventStore::open(dir.db()).unwrap();
    store.append_batch(&entries).unwrap();
    let all = store.read_range(1, ALL).unwrap();

    let cases: [Case; 12] = [
        (|_| {}, 9, |_| true),
        (
            |filter| filter.kind = Some("KILL_SWITCH_SET".into()),
            2,
            |it| it.entry.event.kind() == "KILL_SWITCH_SET",
        ),
        (
            |filter| filter.actor = Some("BOT".into()),
            1,
            |it| it.entry.actor.kind() == "BOT",
        ),
        (
            |filter| filter.actor = Some("USER".into()),
            7,
            |it| it.entry.actor.kind() == "USER",
        ),
        // The beginning of a kind is not the kind, and a sign for any text is none.
        (|filter| filter.actor = Some("SYS".into()), 0, |_| false),
        (
            |filter| filter.caller_client = Some("mcp:%".into()),
            0,
            |_| false,
        ),
        (
            |filter| filter.caller_client = Some("mcp:hermes".into()),
            1,
            |it| it.seq == 4,
        ),
        (
            |filter| filter.book = Some(BookId::Bot(bot())),
            1,
            |it| it.entry.event.book() == Some(BookId::Bot(bot())),
        ),
        // The first entry says nothing of a book and belongs to this one.
        (
            |filter| filter.book = Some(BookId::Manual),
            1,
            |it| it.seq == 1,
        ),
        (
            |filter| {
                (filter.from_seq, filter.to_seq) = (3, Some(6));
                filter.actor = Some("USER".into());
            },
            3,
            |it| [3, 4, 5].contains(&it.seq),
        ),
        (
            |filter| (filter.from_seq, filter.to_seq) = (3, Some(2)),
            0,
            |_| false,
        ),
        (|filter| filter.from_seq = u64::MAX, 0, |_| false),
    ];
    for (set, count, fits) in cases {
        let mut filter = EventFilter::default();
        set(&mut filter);
        let page = store.search(&filter, ALL, FAR).unwrap();
        let expected: Vec<StoredEvent> = all.iter().filter(|it| fits(it)).cloned().collect();
        assert_eq!(page.events, expected, "{filter:?}");
        assert_eq!(page.events.len(), count, "{filter:?}");
        assert_eq!((page.next_seq, page.head_seq), (None, 9), "{filter:?}");
    }
}

/// The pages of one question follow each other without a gap or a double, also when a
/// look ends before it found enough and when the log grows meanwhile.
#[test]
fn pages_follow_each_other_while_the_log_grows() {
    let dir = TempDir::new("search-pages");
    let mut store = EventStore::open(dir.db()).unwrap();
    let batch: Vec<_> = (1..=100).map(numbered_entry).collect();
    store.append_batch(&batch).unwrap();
    let kind = Some("KILL_SWITCH_SET".to_owned());
    for (rows, span) in [(7, FAR), (7, 10), (7, 3), (1, 1), (ALL, 33)] {
        let mut filter = EventFilter {
            kind: kind.clone(),
            ..EventFilter::default()
        };
        let (mut found, mut calls) = (Vec::new(), 0);
        loop {
            let page = store.search(&filter, rows, span).unwrap();
            assert!(page.events.len() <= rows);
            found.extend(seqs(&page));
            calls += 1;
            let Some(next) = page.next_seq else { break };
            assert!(next > filter.from_seq, "it goes on");
            assert!(
                next - filter.from_seq.max(1) <= span,
                "no more than it may look at"
            );
            filter.from_seq = next;
            if calls == 1 {
                store
                    .append(&entry(
                        0,
                        LedgerEvent::MarkUpdated {
                            symbol: "BTC/USD".to_owned(),
                            mark: "1".parse().unwrap(),
                            observed_at: ts(0),
                        },
                    ))
                    .unwrap();
            }
        }
        let expected: Vec<u64> = (1..=100).filter(|seq| seq % 4 == 2).collect();
        assert_eq!(found, expected, "{rows} rows, {span} entries");
    }

    // A page that ends with the last entry has none after it.
    let head = store.head().unwrap().seq;
    let filter = EventFilter {
        from_seq: head - 1,
        ..EventFilter::default()
    };
    let page = store.search(&filter, 2, FAR).unwrap();
    assert_eq!((seqs(&page), page.next_seq), (vec![head - 1, head], None));
    let page = store.search(&filter, 1, FAR).unwrap();
    assert_eq!((seqs(&page), page.next_seq), (vec![head - 1], Some(head)));
    let page = store.search(&filter, 0, FAR).unwrap();
    assert_eq!((seqs(&page), page.next_seq), (vec![], Some(head - 1)));
}

/// A page has a bound on its size too. An entry that is larger comes alone.
#[test]
fn a_page_of_long_entries_is_short() {
    let dir = TempDir::new("search-size");
    let mut store = EventStore::open(dir.db()).unwrap();
    let long = |length: usize| {
        entry(
            0,
            LedgerEvent::KillSwitchSet {
                level: None,
                reason: "x".repeat(length),
            },
        )
    };
    let share = ap_store::search::PAGE_BYTES / 4;
    let batch: Vec<_> = [share, share, share, share, 1, 8 * share, 1, 1]
        .map(long)
        .to_vec();
    store.append_batch(&batch).unwrap();
    let (mut pages, mut filter) = (Vec::new(), EventFilter::default());
    loop {
        let page = store.search(&filter, ALL, FAR).unwrap();
        pages.push(seqs(&page));
        let Some(next) = page.next_seq else { break };
        filter.from_seq = next;
    }
    assert_eq!(pages, [vec![1, 2, 3], vec![4, 5], vec![6], vec![7, 8]]);
}

/// A handle that only reads writes nothing, creates nothing, and does not wait for a
/// writer.
#[test]
fn a_reading_handle_changes_nothing_and_waits_for_nobody() {
    let dir = TempDir::new("search-reader");
    assert!(EventStore::open_read_only(dir.db()).is_err());
    assert!(!dir.db().exists(), "it creates no file");

    let mut writer = EventStore::open(dir.db()).unwrap();
    writer.append_batch(&sample_entries()).unwrap();
    let mut reader = EventStore::open_read_only(dir.db()).unwrap();
    let error = reader.append(&numbered_entry(1)).unwrap_err();
    assert!(matches!(error, StoreError::Sqlite(_)), "{error:?}");
    assert_eq!(writer.len().unwrap(), 9);

    let writing = raw(&dir.db());
    writing.execute_batch("BEGIN IMMEDIATE;").unwrap();
    let page = reader.search(&EventFilter::default(), ALL, FAR).unwrap();
    assert_eq!(page.events.len(), 9);
    writing.execute_batch("ROLLBACK;").unwrap();

    // It follows the writer.
    writer.append(&numbered_entry(1)).unwrap();
    let page = reader.search(&EventFilter::default(), ALL, FAR).unwrap();
    assert_eq!(page.head_seq, 10);
}

#[test]
fn a_reading_handle_refuses_a_file_of_another_version() {
    let dir = TempDir::new("search-version");
    drop(EventStore::open(dir.db()).unwrap());
    for (version, says) in [(2, "store migrate"), (99, "unsupported")] {
        raw(&dir.db())
            .execute_batch(&format!("PRAGMA user_version = {version};"))
            .unwrap();
        let error = EventStore::open_read_only(dir.db()).unwrap_err();
        assert!(error.to_string().contains(says), "{error}");
    }
}
