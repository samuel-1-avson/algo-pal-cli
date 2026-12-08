//! Crash-safety tests for the append-only event log (P5-T14).
//!
//! These tests need a writer process they can kill in the middle of an
//! append, without a second binary and without a nested `cargo` run. So the
//! test binary re-executes itself: [`crash_child_writer`] is a normal
//! integration test that returns immediately, unless `ALGOPAL_CRASH_CHILD_STORE`
//! names a database. In a child it opens that store, appends valid events
//! forever, and prints `ACK <seq>` after every `append`/`append_batch` that
//! returned. `append` returns only after `COMMIT` under WAL with
//! `synchronous=FULL` (D-032), so an `ACK` line is the durable acknowledgement
//! point.
//!
//! The parent tests kill the child with `Child::kill()` (`TerminateProcess` on
//! Windows, `SIGKILL` on Unix), reopen the file and then prove, on the
//! recovered database, that:
//!
//! - every acknowledged row survived,
//! - the hash chain verifies with no gap,
//! - `PRAGMA integrity_check` reports `ok`,
//! - the last row decodes as a whole `LedgerEntry` (no torn row),
//! - a batch leaves either all of its rows or none of them.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ap_core::ledger::{LedgerEntry, LedgerEvent};
use ap_core::money::Currency;
use ap_store::EventStore;

use common::{TempDir, numbered_entry};

/// The one test the parent re-executes in the child process.
const CHILD_TEST: &str = "crash_child_writer";
/// Names the store file for the child; unset in a normal test run.
const CHILD_STORE_ENV: &str = "ALGOPAL_CRASH_CHILD_STORE";
/// `single` (one append per ack) or `batch` (two entries per ack).
const CHILD_MODE_ENV: &str = "ALGOPAL_CRASH_CHILD_MODE";
/// How long a parent waits for the ACK lines it needs.
const ACK_TIMEOUT: Duration = Duration::from_secs(10);

/// How the child appends: one entry at a time, or two per acknowledgement.
#[derive(Clone, Copy)]
enum ChildMode {
    Single,
    Batch,
}

impl ChildMode {
    const fn name(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Batch => "batch",
        }
    }
}

/// The first event of a fresh log, built exactly like the existing tests do.
fn account_opened() -> LedgerEntry {
    common::entry(
        0,
        LedgerEvent::AccountOpened {
            currency: Currency::Usd,
            starting_cash: common::usd("100000.00"),
            timezone: "UTC".to_owned(),
        },
    )
}

/// Writes one acknowledgement line and flushes it.
fn ack(seq: u64) {
    let stdout = std::io::stdout();
    let mut stdout = stdout.lock();
    writeln!(stdout, "ACK {seq}").expect("the child writes the ACK");
    stdout.flush().expect("the child flushes the ACK");
}

/// The child process: inert in a normal run, a writer loop when spawned by a
/// parent test with [`CHILD_STORE_ENV`] set. It never exits on its own.
#[test]
fn crash_child_writer() {
    let Some(db) = std::env::var_os(CHILD_STORE_ENV) else {
        return;
    };
    let batch = std::env::var(CHILD_MODE_ENV).is_ok_and(|mode| mode == "batch");
    let mut store = EventStore::open(PathBuf::from(db)).expect("the child opens the store");
    let mut next = store.head().expect("the child reads the head").seq;

    if next == 0 {
        if batch {
            let stored = store
                .append_batch(&[account_opened(), numbered_entry(0)])
                .expect("the child appends the opening batch");
            ack(stored[1].seq);
            next = 2;
        } else {
            let stored = store
                .append(&account_opened())
                .expect("the child appends ACCOUNT_OPENED");
            ack(stored.seq);
            next = 1;
        }
    }

    loop {
        if batch {
            let stored = store
                .append_batch(&[numbered_entry(next), numbered_entry(next + 1)])
                .expect("the child appends a batch");
            ack(stored[1].seq);
            next += 2;
        } else {
            let stored = store
                .append(&numbered_entry(next))
                .expect("the child appends an event");
            ack(stored.seq);
            next += 1;
        }
        std::thread::yield_now();
    }
}

/// A spawned child and a reader thread over its stdout.
struct ChildWriter {
    child: Child,
    stderr: Option<ChildStderr>,
    lines: Receiver<String>,
    reader: Option<JoinHandle<()>>,
    finished: bool,
}

impl ChildWriter {
    /// Spawns `this` test binary running exactly [`CHILD_TEST`].
    fn spawn(db: &Path, mode: ChildMode) -> Self {
        let exe = std::env::current_exe().expect("the test binary path is known");
        let mut child = Command::new(exe)
            .arg("--exact")
            .arg(CHILD_TEST)
            .arg("--nocapture")
            .env(CHILD_STORE_ENV, db)
            .env(CHILD_MODE_ENV, mode.name())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the child test process starts");
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let (sender, lines) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stderr: Some(stderr),
            lines,
            reader: Some(reader),
            finished: false,
        }
    }

    /// Reads [`ACK`] lines until `wanted` have arrived, then returns. On a
    /// stall or an early exit it kills the child and panics with its stderr.
    fn collect_acks(&mut self, wanted: usize, acked: &mut Vec<u64>) {
        let deadline = Instant::now() + ACK_TIMEOUT;
        while acked.len() < wanted {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    if let Some(seq) = parse_ack(&line) {
                        if let Some(last) = acked.last() {
                            assert!(seq > *last, "ACK {seq} arrived after ACK {last}");
                        }
                        acked.push(seq);
                    }
                }
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
        if acked.len() < wanted {
            let seen = acked.len();
            let stderr = self.terminate();
            panic!(
                "the child produced {seen} ACK lines but {wanted} were needed within {} s; stderr:\n{stderr}",
                ACK_TIMEOUT.as_secs()
            );
        }
    }

    /// Kills and reaps the child, joins the stdout reader, and returns the
    /// child's captured stderr.
    fn terminate(&mut self) -> String {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.finished = true;
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let mut stderr = String::new();
        if let Some(mut pipe) = self.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        stderr
    }
}

impl Drop for ChildWriter {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// The `seq` in an `ACK <seq>` line.
///
/// The harness may print its `test <name> ... ` progress prefix without a
/// newline, so the first acknowledgement can share a line with it; scanning
/// for the last `ACK ` token keeps that line.
fn parse_ack(line: &str) -> Option<u64> {
    let start = line.rfind("ACK ")?;
    let digits: String = line[start + 4..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Checks every crash invariant on a recovered store and returns its head.
fn assert_store_sound(store: &EventStore, db: &Path, ever_acked: &[u64], min_head: u64) -> u64 {
    let head = store.head().expect("the head reads after the kill");
    assert!(
        head.seq >= min_head,
        "head {} is below the last acknowledged seq {min_head}",
        head.seq
    );
    for &seq in ever_acked {
        assert!(
            store
                .get(seq)
                .expect("an acknowledged seq is readable")
                .is_some(),
            "acknowledged event {seq} was lost"
        );
    }

    let report = store.verify().expect("verify runs on the recovered file");
    assert!(
        report.is_intact(),
        "the chain broke after the kill: {report:?}"
    );
    assert_eq!(
        report.checked, head.seq,
        "verify checked a different number of rows"
    );
    assert_eq!(report.head, head, "verify and head disagree");

    let all = store
        .read_range(1, usize::MAX)
        .expect("the whole log reads");
    let seqs: Vec<u64> = all.iter().map(|event| event.seq).collect();
    let expected: Vec<u64> = (1..=head.seq).collect();
    assert_eq!(seqs, expected, "the log has a gap after the kill");
    assert_eq!(
        u64::try_from(all.len()).expect("a log length fits in u64"),
        head.seq,
        "the row count and the head disagree"
    );

    let conn = common::raw(db);
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("PRAGMA integrity_check runs");
    assert_eq!(
        integrity, "ok",
        "SQLite integrity_check failed after the kill"
    );

    // No torn row: the last row decodes from its raw payload as a whole entry.
    let last = store
        .get(head.seq)
        .expect("the last row reads")
        .expect("the last row exists");
    assert_eq!(last.seq, head.seq);
    let sql_seq = i64::try_from(head.seq).expect("a head seq fits in i64");
    let payload: String = conn
        .query_row(
            "SELECT payload FROM events WHERE seq = ?1",
            [sql_seq],
            |row| row.get(0),
        )
        .expect("the last payload reads");
    let parsed: LedgerEntry =
        serde_json::from_str(&payload).expect("the last payload is a whole ledger entry");
    assert_eq!(
        parsed, last.entry,
        "the last row's payload and decoded entry disagree"
    );

    head.seq
}

#[test]
fn a_killed_writer_loses_no_acknowledged_event() {
    let dir = TempDir::new("crash-single");
    let db = dir.db();

    let mut writer = ChildWriter::spawn(&db, ChildMode::Single);
    let mut acked = Vec::new();
    writer.collect_acks(20, &mut acked);
    let last_acked = *acked.last().expect("at least 20 ACKs arrived");
    let _ = writer.terminate();

    let store = EventStore::open(&db).expect("the store reopens after the kill");
    assert_store_sound(&store, &db, &acked, last_acked);
}

#[test]
fn a_kill_during_a_batch_leaves_all_or_nothing() {
    let dir = TempDir::new("crash-batch");
    let db = dir.db();

    let mut writer = ChildWriter::spawn(&db, ChildMode::Batch);
    let mut acked = Vec::new();
    writer.collect_acks(20, &mut acked);
    let last_acked = *acked.last().expect("at least 20 ACKs arrived");
    let _ = writer.terminate();

    let store = EventStore::open(&db).expect("the store reopens after the kill");
    let head = store.head().expect("the head reads after the kill");
    assert!(
        head.seq >= last_acked,
        "head {} is below the last acknowledged seq {last_acked}",
        head.seq
    );

    // The child opens the log with a two-entry batch, so every acknowledgement
    // is the second row of a pair and both rows must be there.
    for &seq in &acked {
        assert_eq!(
            seq % 2,
            0,
            "batch acknowledgement {seq} is not the second entry of a pair"
        );
        assert!(
            store
                .get(seq)
                .expect("an acked batch tail is readable")
                .is_some(),
            "acknowledged batch tail {seq} was lost"
        );
        assert!(
            store
                .get(seq - 1)
                .expect("an acked batch head is readable")
                .is_some(),
            "batch head {} was lost although its tail {seq} was acked",
            seq - 1
        );
    }

    // Committed batches hold two rows, so an intact log ends on an even seq.
    assert_eq!(
        head.seq % 2,
        0,
        "a partial batch survived: head {}",
        head.seq
    );
    // If the kill landed inside the next batch, neither of its rows exists.
    assert!(
        store
            .get(head.seq + 1)
            .expect("the row after the head is readable")
            .is_none(),
        "a torn first row of the next batch survived"
    );
    assert!(
        store
            .get(head.seq + 2)
            .expect("the second row after the head is readable")
            .is_none(),
        "a torn second row of the next batch survived"
    );
    // Batches committed after the last ACK line we read are whole pairs too.
    assert_eq!(
        (head.seq - last_acked) % 2,
        0,
        "head {} is not a whole number of batches after ack {last_acked}",
        head.seq
    );

    assert_store_sound(&store, &db, &acked, last_acked);
}

#[test]
fn repeated_kills_never_corrupt_the_chain() {
    let dir = TempDir::new("crash-repeat");
    let db = dir.db();
    let mut ever_acked: Vec<u64> = Vec::new();
    let mut previous_head = 0_u64;
    let mut previous_size = 0_u64;

    for cycle in 0..4 {
        let mut writer = ChildWriter::spawn(&db, ChildMode::Single);
        let mut acked = Vec::new();
        writer.collect_acks(10, &mut acked);
        let last_acked = *acked.last().expect("at least 10 ACKs arrived");
        let _ = writer.terminate();

        // The child resumes from the head it finds when it opens the store.
        assert_eq!(
            acked[0],
            previous_head + 1,
            "cycle {cycle}: the child did not resume from the existing head"
        );
        ever_acked.extend_from_slice(&acked);

        let head = {
            let store = EventStore::open(&db).expect("the store reopens after the kill");
            assert_store_sound(&store, &db, &ever_acked, last_acked)
        };
        assert!(
            head > previous_head,
            "cycle {cycle}: head {head} did not grow past {previous_head}"
        );
        previous_head = head;

        let size = std::fs::metadata(&db)
            .expect("the database file has metadata")
            .len();
        assert!(
            size >= previous_size,
            "cycle {cycle}: the database file shrank from {previous_size} to {size} bytes"
        );
        previous_size = size;
    }

    assert!(
        previous_head >= 40,
        "four cycles should have appended at least 40 events, found {previous_head}"
    );
}
