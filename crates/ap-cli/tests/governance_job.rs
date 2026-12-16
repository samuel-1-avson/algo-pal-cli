//! Governance jobs (`T-03a`): retention/compaction, WAL checkpoint, VACUUM,
//! the append histogram and the daemon's scheduled `governance.job_completed`
//! log events.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ap_core::enums::Actor;
use ap_core::ids::AccountId;
use ap_core::ledger::{BookId, Epoch, LedgerEntry, LedgerEvent};
use ap_core::money::{Currency, Money};
use ap_store::metrics::reset_append_metrics;
use ap_store::{EventStore, InstrumentSpec, Projection, append_metrics};
use jiff::Timestamp;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_algopal");
const OPEN_MS: i64 = 1_767_225_600_000;

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-governance-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data")).unwrap();
        fs::create_dir_all(root.join("logs")).unwrap();
        Self { root }
    }

    fn store(&self) -> PathBuf {
        self.root.join("data").join("ledger.sqlite")
    }

    fn command(&self, args: &[&str]) -> Command {
        let inherited: Vec<OsString> = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_string_lossy().starts_with("ALGOPAL_"))
            .collect();
        let mut command = Command::new(BIN);
        for key in inherited {
            command.env_remove(key);
        }
        command
            .env("ALGOPAL_CONFIG_DIR", self.root.join("config"))
            .env("ALGOPAL_DATA_DIR", self.root.join("data"))
            .env("ALGOPAL_CACHE_DIR", self.root.join("cache"))
            .env("ALGOPAL_LOG_DIR", self.root.join("logs"))
            .env("ALGOPAL_ALERTS__DESKTOP", "false")
            .env("ALGOPAL_HISTORY_DIR", self.root.join("history"))
            .args(args);
        command
    }

    fn json(&self, args: &[&str]) -> (std::process::Output, Value) {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.command(&full).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let value = serde_json::from_str(text.trim()).unwrap_or_else(|error| {
            panic!(
                "stdout is not JSON ({error}): {text}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output, value)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn usd(amount: &str) -> Money {
    Money::parse(amount, Currency::Usd).unwrap()
}

fn seed(path: &std::path::Path, count: usize) -> EventStore {
    let mut store = EventStore::open(path).unwrap();
    let account = AccountId::from_parts(9, 9).unwrap();
    store
        .append(&LedgerEntry {
            at: Timestamp::from_millisecond(OPEN_MS).unwrap(),
            actor: Actor::Operator,
            caller_client: None,
            account,
            epoch: Epoch::FIRST,
            correlation: None,
            causation_seq: None,
            event: LedgerEvent::AccountOpened {
                currency: Currency::Usd,
                starting_cash: usd("100000"),
                timezone: "UTC".to_owned(),
            },
        })
        .unwrap();
    for index in 1..count {
        store
            .append(&LedgerEntry {
                at: Timestamp::from_millisecond(OPEN_MS + i64::try_from(index).unwrap() * 1_000)
                    .unwrap(),
                actor: Actor::Operator,
                caller_client: None,
                account,
                epoch: Epoch::FIRST,
                correlation: None,
                causation_seq: None,
                event: LedgerEvent::CashDeposited {
                    book: BookId::Manual,
                    amount: usd("10"),
                },
            })
            .unwrap();
    }
    store
}

fn logs(root: &std::path::Path) -> String {
    let Ok(entries) = fs::read_dir(root.join("logs")) else {
        return String::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| fs::read_to_string(entry.path()).ok())
        .collect()
}

struct Daemon {
    stop: Command,
    child: std::process::Child,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.stop.output();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn governance_job_compact_trims_snapshots_checkpoints_wal_and_counts_appends() {
    reset_append_metrics();
    let sandbox = Sandbox::new("compact");
    let path = sandbox.store();
    let mut store = seed(&path, 3);
    assert!(
        append_metrics().count >= 3,
        "the append histogram must observe real appends"
    );
    let metrics = append_metrics();
    let bucketed: u64 = metrics
        .buckets
        .iter()
        .map(|bucket| bucket.count)
        .sum::<u64>()
        + metrics.overflow;
    assert_eq!(bucketed, metrics.count, "every append lands in one bucket");
    assert!(
        (metrics.buckets.last().unwrap().le_ms - 500.0).abs() <= f64::EPSILON,
        "the histogram keeps fixed millisecond buckets"
    );

    let projection = Projection::replay(std::iter::empty::<InstrumentSpec>(), &store).unwrap();
    let first = store.save_snapshot(&projection).unwrap();
    assert_eq!(first.seq, 3);
    store
        .append(&LedgerEntry {
            at: Timestamp::from_millisecond(OPEN_MS + 5_000).unwrap(),
            actor: Actor::Operator,
            caller_client: None,
            account: AccountId::from_parts(9, 9).unwrap(),
            epoch: Epoch::FIRST,
            correlation: None,
            causation_seq: None,
            event: LedgerEvent::CashWithdrawn {
                book: BookId::Manual,
                amount: usd("50"),
            },
        })
        .unwrap();
    let projection = Projection::replay(std::iter::empty::<InstrumentSpec>(), &store).unwrap();
    let second = store.save_snapshot(&projection).unwrap();
    assert_eq!(second.seq, 4);
    assert_eq!(store.snapshot_rows().unwrap().len(), 2);
    drop(store);

    let store_arg = path.to_string_lossy().into_owned();
    let (output, value) = sandbox.json(&[
        "ledger",
        "compact",
        "--store",
        &store_arg,
        "--keep-snapshots",
        "1",
    ]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["data"]["verifiedEvents"], 4);
    assert_eq!(value["data"]["retention"]["removed"], 1);
    assert_eq!(value["data"]["retention"]["kept"], 1);
    assert_eq!(value["data"]["checkpoint"]["busy"], false);
    let wal = path.with_extension("sqlite-wal");
    let wal_bytes = fs::metadata(&wal).map_or(0, |meta| meta.len());
    assert_eq!(wal_bytes, 0, "a TRUNCATE checkpoint empties the WAL");

    let store = EventStore::open(&path).unwrap();
    assert!(
        store.verify().unwrap().is_intact(),
        "events survive compaction"
    );
    assert_eq!(store.len().unwrap(), 4);
    assert_eq!(store.snapshot_rows().unwrap().len(), 1);

    let missing = sandbox
        .command(&["--json", "ledger", "compact", "--keep-snapshots", "0"])
        .output()
        .unwrap();
    assert!(
        !missing.status.success(),
        "zero retention must be refused by clap"
    );
}

#[test]
fn governance_job_vacuum_reclaims_free_pages_and_keeps_the_chain_intact() {
    let sandbox = Sandbox::new("vacuum");
    let path = sandbox.store();
    seed(&path, 2);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE junk (data BLOB); \
         INSERT INTO junk VALUES (zeroblob(400000)); \
         INSERT INTO junk VALUES (zeroblob(400000)); \
         DROP TABLE junk; \
         PRAGMA wal_checkpoint(TRUNCATE);",
    )
    .unwrap();
    drop(conn);

    let store_arg = path.to_string_lossy().into_owned();
    let (output, value) = sandbox.json(&["db", "vacuum", "--store", &store_arg]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(value["ok"], true, "{value}");
    let vacuum = &value["data"]["vacuum"];
    assert_eq!(vacuum["freePagesAfter"], 0, "{vacuum}");
    assert!(
        vacuum["reclaimedBytes"].as_u64().unwrap() > 0,
        "dropping a large table leaves free pages to reclaim: {vacuum}"
    );
    assert_eq!(vacuum["checkpoint"]["busy"], false);

    let store = EventStore::open(&path).unwrap();
    assert!(store.quick_check().unwrap());
    let report = store.verify().unwrap();
    assert!(report.is_intact());
    assert_eq!(report.checked, 2);

    let missing = sandbox.root.join("absent.sqlite");
    let (output, value) = sandbox.json(&["db", "vacuum", "--store", missing.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(value["error"]["kind"], "config");
}

#[test]
fn governance_job_runs_on_schedule_in_the_daemon_and_emits_metrics() {
    let sandbox = Sandbox::new("daemon");
    let mut command = sandbox.command(&["daemon", "run"]);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = command.spawn().unwrap();
    let mut daemon = Daemon {
        stop: sandbox.command(&["daemon", "stop"]),
        child,
    };

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut ready = false;
    while Instant::now() < deadline {
        let (_, status) = sandbox.json(&["daemon", "status"]);
        if status["ok"] == true {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "daemon did not become ready");

    let mut text = String::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        text = logs(&sandbox.root);
        if [
            "daily_reconciliation",
            "retention_compaction",
            "wal_checkpoint",
            "history_compaction",
            "data.compaction_done",
        ]
        .iter()
        .all(|job| text.contains(job))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(
        text.matches("governance.job_completed").count() >= 4,
        "all four scheduled governance jobs must log completion:\n{text}"
    );
    assert!(
        text.contains("data.compaction_done"),
        "compaction event missing:\n{text}"
    );
    assert!(
        text.contains("store.append_ms"),
        "append histogram missing:\n{text}"
    );
    assert!(
        text.contains("projection.memory_bytes"),
        "projection memory gauge missing:\n{text}"
    );
    let (_, stopped) = sandbox.json(&["daemon", "stop"]);
    assert_eq!(stopped["ok"], true, "{stopped}");
    let _ = daemon.child.kill();
    let _ = daemon.child.wait();
}

#[test]
fn store_migrate_backs_up_v2_then_audit_tail_names_client_schema_v3() {
    let sandbox = Sandbox::new("migrate-v2");
    let path = sandbox.store();
    drop(seed(&path, 3));
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "ALTER TABLE events DROP COLUMN caller_client; PRAGMA user_version = 2;",
        )
        .unwrap();
    }
    let store_arg = path.to_string_lossy().into_owned();
    let (output, value) = sandbox.json(&["store", "migrate", "--store", &store_arg]);
    assert!(
        output.status.success(),
        "{value}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["data"]["from"], 2);
    assert_eq!(value["data"]["to"], 3);
    assert_eq!(value["data"]["migrated"], true);
    let backup = value["data"]["backup"]
        .as_str()
        .expect("backup path")
        .to_owned();
    assert!(std::path::Path::new(&backup).exists(), "{backup}");
    let backup_version: i64 = rusqlite::Connection::open(&backup)
        .unwrap()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(backup_version, 2, "the pre-migration copy is untouched v2");
    assert_eq!(value["data"]["verifiedEvents"], 3);

    // Re-running reports no change and takes no second backup.
    let (again, again_value) = sandbox.json(&["store", "migrate", "--store", &store_arg]);
    assert!(again.status.success(), "{again_value}");
    assert_eq!(again_value["data"]["migrated"], false);
    assert!(again_value["data"]["backup"].is_null());

    // A new entry written after migration names the client on the CLI path.
    let mut store = EventStore::open(&path).unwrap();
    store
        .append(&LedgerEntry {
            at: Timestamp::from_millisecond(OPEN_MS + 9_000).unwrap(),
            actor: Actor::Operator,
            caller_client: Some("app".to_owned()),
            account: AccountId::from_parts(9, 9).unwrap(),
            epoch: Epoch::FIRST,
            correlation: None,
            causation_seq: None,
            event: LedgerEvent::CashDeposited {
                book: BookId::Manual,
                amount: usd("25"),
            },
        })
        .unwrap();
    drop(store);

    let (tail_out, tail) = sandbox.json(&["audit", "tail", "--store", &store_arg, "-n", "10"]);
    assert!(tail_out.status.success(), "{tail}");
    let events = tail["data"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 4);
    for event in events {
        assert!(event.get("actor").is_some(), "actor on every row: {event}");
        assert!(
            event.get("client").is_some(),
            "client on every row: {event}"
        );
    }
    assert_eq!(events[0]["client"], "unknown", "migrated legacy row");
    assert_eq!(events[3]["client"], "app");
    assert_eq!(events[3]["entry"]["callerClient"], "app");
}
