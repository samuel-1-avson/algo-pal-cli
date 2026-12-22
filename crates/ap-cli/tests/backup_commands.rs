//! Online backup & restore (`T-07a`): `algopal backup create|restore`.
//!
//! Drills the Plan v2 §11.2 disaster-recovery flow end to end: hot `VACUUM INTO`
//! snapshot, `config.toml` + bot registry copy (never IPC runtime tokens),
//! Parquet partition manifest, `BACKUP_SHA256SUMS`, tamper refusal, and the
//! post-restore audit verification.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use ap_core::enums::{Actor, Timeframe};
use ap_core::ids::{AccountId, BotId};
use ap_core::ledger::{BookId, Epoch, LedgerEntry, LedgerEvent};
use ap_core::money::{Currency, Money};
use ap_engine::{BotSpec, BotState, PersistedBot, RegistryFile};
use ap_store::EventStore;
use ap_store::backup::{BACKUP_MANIFEST_FILE, BACKUP_SUMS_FILE, sha256_file};
use jiff::Timestamp;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_algopal");
const OPEN_MS: i64 = 1_767_225_600_000; // 2026-01-01T00:00:00.000Z
const CONFIG_TOML: &str = "[data]\nvenue = \"KRAKEN\"\n";
const REGISTRY_FILE: &str = r#"{"version":1,"bots":[]}"#;
const PARQUET_PART: &str =
    "venue=KRAKEN/symbol=BTC-USD/timeframe=1h/year=2026/month=01/part-1-000000000001.parquet";
const PARQUET_BYTES: &[u8] = b"PAR1 fake columnar payload";

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-backup-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data")).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        fs::create_dir_all(root.join("logs")).unwrap();
        Self { root }
    }

    fn store(&self) -> PathBuf {
        self.root.join("data").join("ledger.sqlite")
    }

    fn config(&self) -> PathBuf {
        self.root.join("config").join("config.toml")
    }

    fn registry(&self) -> PathBuf {
        self.root.join("data").join("ledger.sqlite.bots.json")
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

fn seed(path: &Path, count: usize) -> EventStore {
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

/// Lay down config, bot registry and two history files (one real partition,
/// plus non-Parquet files the manifest must ignore).
fn write_fixture(sandbox: &Sandbox, events: usize) -> EventStore {
    let store = seed(&sandbox.store(), events);
    fs::write(sandbox.config(), CONFIG_TOML).unwrap();
    fs::write(sandbox.registry(), REGISTRY_FILE).unwrap();
    let partition = sandbox.root.join("history").join(PARQUET_PART);
    fs::create_dir_all(partition.parent().unwrap()).unwrap();
    fs::write(&partition, PARQUET_BYTES).unwrap();
    let siblings = partition.parent().unwrap();
    fs::write(siblings.join("notes.txt"), b"not a parquet file").unwrap();
    fs::write(siblings.join("part-2-000000000002.parquet.tmp"), b"partial").unwrap();
    store
}

fn create_backup(sandbox: &Sandbox, dir: &Path) -> Value {
    let (output, value) = sandbox.json(&["backup", "create", "--out", dir.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "backup create failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    value
}

fn dir_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn error_message(value: &Value) -> String {
    value["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[test]
#[allow(clippy::too_many_lines)]
fn backup_create_snapshots_ledger_config_registry_and_manifest_without_tokens() {
    let sandbox = Sandbox::new("create");
    let mut live = write_fixture(&sandbox, 3);
    // IPC runtime auth files share the data dir: they must never enter a backup.
    let tokens = [
        "ledger.sqlite.token",
        "ledger.sqlite.app.token",
        "daemon.sock.token",
    ];
    for name in tokens {
        fs::write(sandbox.root.join("data").join(name), b"runtime-secret").unwrap();
    }

    let backup = sandbox.root.join("backups").join("first");
    let created = create_backup(&sandbox, &backup);
    let data = &created["data"];
    assert_eq!(created["command"], "backup create");
    assert_eq!(data["verified"], true);
    assert_eq!(data["parquetPartitions"], 1);
    let listed: Vec<&str> = data["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        listed,
        vec![
            "config.toml",
            "ledger.sqlite",
            "ledger.sqlite.bots.json",
            "parquet_manifest.json"
        ],
        "every fleet file is listed, sorted, and no token is present"
    );

    // The snapshot is a plain self-contained directory: five files, no IPC tokens.
    assert_eq!(
        dir_names(&backup),
        vec![
            BACKUP_SUMS_FILE,
            "config.toml",
            "ledger.sqlite",
            "ledger.sqlite.bots.json",
            BACKUP_MANIFEST_FILE
        ],
        "no runtime auth token or WAL sidecar may leak into the backup"
    );

    // BACKUP_SHA256SUMS is sha256sum-compatible and covers every backed-up file.
    let sums = fs::read_to_string(backup.join(BACKUP_SUMS_FILE)).unwrap();
    let mut summed = Vec::new();
    for line in sums.lines() {
        let (digest, name) = line.split_once("  ").unwrap();
        let (actual, bytes) = sha256_file(&backup.join(name)).unwrap();
        assert_eq!(
            digest, actual,
            "checksum line for {name} must match the file"
        );
        assert!(bytes > 0, "{name} must not be empty");
        summed.push(name.to_owned());
    }
    assert_eq!(summed, listed);
    assert!(
        !sums.contains("token"),
        "runtime auth files must never be listed: {sums}"
    );

    // The Parquet partition manifest records relative paths, sizes and digests.
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(backup.join(BACKUP_MANIFEST_FILE)).unwrap())
            .unwrap();
    assert_eq!(manifest["version"], 1);
    assert_eq!(manifest["partitionCount"], 1);
    let partitions = manifest["partitions"].as_array().unwrap();
    assert_eq!(partitions.len(), 1);
    assert_eq!(partitions[0]["path"], PARQUET_PART);
    assert_eq!(partitions[0]["bytes"], PARQUET_BYTES.len());
    assert_eq!(
        partitions[0]["sha256"],
        sha256_file(&sandbox.root.join("history").join(PARQUET_PART))
            .unwrap()
            .0
    );
    assert_eq!(manifest["totalBytes"], PARQUET_BYTES.len());

    // Hot snapshot: the daemon-side writer keeps appending after the backup ran,
    // while the snapshot stays at the three events it captured.
    live.append(&LedgerEntry {
        at: Timestamp::from_millisecond(OPEN_MS + 60_000).unwrap(),
        actor: Actor::Operator,
        caller_client: None,
        account: AccountId::from_parts(9, 9).unwrap(),
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event: LedgerEvent::CashDeposited {
            book: BookId::Manual,
            amount: usd("5"),
        },
    })
    .unwrap();
    let snapshot = EventStore::open(backup.join("ledger.sqlite")).unwrap();
    let report = snapshot.verify().unwrap();
    assert!(report.is_intact(), "backup ledger must verify: {report:?}");
    assert_eq!(report.checked, 3);
    assert_eq!(snapshot.tail(1).unwrap()[0].seq, 3);

    // An existing backup directory is never overwritten in place.
    let (again, failed) = sandbox.json(&["backup", "create", "--out", backup.to_str().unwrap()]);
    assert!(!again.status.success());
    assert_eq!(failed["status"], "error");
    assert!(error_message(&failed).contains("already holds a backup"));
}

#[test]
#[allow(clippy::too_many_lines)]
fn backup_restore_drill_restores_state_and_audit_verify_passes() {
    let sandbox = Sandbox::new("restore");
    write_fixture(&sandbox, 4);
    let backup = sandbox.root.join("backups").join("drill");
    create_backup(&sandbox, &backup);

    // Explicit target directory.
    let target = sandbox.root.join("restored");
    let (output, value) = sandbox.json(&[
        "backup",
        "restore",
        "--from",
        backup.to_str().unwrap(),
        "--to",
        target.to_str().unwrap(),
    ]);
    assert!(
        output.status.success(),
        "restore failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data = &value["data"];
    assert_eq!(value["command"], "backup restore");
    assert_eq!(data["verified"], true);
    assert_eq!(data["checked"], 4);
    assert_eq!(data["lastSeq"], 4);
    assert_eq!(data["lastAt"], OPEN_MS + 3_000);
    assert_eq!(data["head"]["seq"], 4);
    assert!(target.join("ledger.sqlite").is_file());
    assert_eq!(
        fs::read_to_string(target.join("config.toml")).unwrap(),
        CONFIG_TOML
    );
    assert!(target.join("ledger.sqlite.bots.json").is_file());

    // The restored ledger passes the real `audit verify` command.
    let verify = sandbox.json(&[
        "audit",
        "verify",
        "--store",
        target.join("ledger.sqlite").to_str().unwrap(),
    ]);
    assert!(verify.0.status.success());
    assert_eq!(verify.1["data"]["intact"], true);
    assert_eq!(verify.1["data"]["checked"], 4);

    // An existing destination file is never overwritten without --force.
    let (again, refused) = sandbox.json(&[
        "backup",
        "restore",
        "--from",
        backup.to_str().unwrap(),
        "--to",
        target.to_str().unwrap(),
    ]);
    assert!(!again.status.success());
    assert!(error_message(&refused).contains("--force"));
    let (forced, _) = sandbox.json(&[
        "backup",
        "restore",
        "--from",
        backup.to_str().unwrap(),
        "--to",
        target.to_str().unwrap(),
        "--force",
    ]);
    assert!(
        forced.status.success(),
        "restore --force must replace files"
    );

    // Without --to, files land in the platform config and data directories
    // (sandboxed here by ALGOPAL_CONFIG_DIR / ALGOPAL_DATA_DIR).
    let fresh = Sandbox::new("restore-default");
    let copied = fresh.root.join("incoming");
    copy_tree(&backup, &copied);
    let (defaulted, default_value) =
        fresh.json(&["backup", "restore", "--from", copied.to_str().unwrap()]);
    assert!(
        defaulted.status.success(),
        "default restore failed: {}",
        String::from_utf8_lossy(&defaulted.stderr)
    );
    assert_eq!(default_value["data"]["verified"], true);
    assert!(fresh.store().is_file());
    assert_eq!(fs::read_to_string(fresh.config()).unwrap(), CONFIG_TOML);
    assert!(fresh.registry().is_file());
    let verify = fresh.json(&["audit", "verify"]);
    assert!(verify.0.status.success());
    assert_eq!(verify.1["data"]["intact"], true);
    assert_eq!(verify.1["data"]["checked"], 4);
}

/// F06: a stop that the daemon could only note, because the list was blocked.
#[test]
fn a_backup_has_the_noted_stop_and_a_restore_replaces_the_note() {
    let sandbox = Sandbox::new("noted-stop");
    write_fixture(&sandbox, 2);
    let list = RegistryFile::new(sandbox.registry());
    let bot = |state| PersistedBot {
        spec: BotSpec::new(
            BotId::from_parts(1, 1).unwrap(),
            "trend",
            "BTC/USD",
            Timeframe::M5,
            "ema_crossover".parse().unwrap(),
            "0.01".parse().unwrap(),
        ),
        state,
        halt_reason: None,
    };
    list.save(&[bot(BotState::Running)]).unwrap();
    let before = sandbox.root.join("backups").join("before");
    create_backup(&sandbox, &before);

    fs::write(
        sandbox.root.join("noted.json"),
        fs::read_to_string(sandbox.registry())
            .unwrap()
            .replace("RUNNING", "STOPPED"),
    )
    .unwrap();
    let note = sandbox.registry().with_extension("json.unsaved");
    fs::rename(sandbox.root.join("noted.json"), &note).unwrap();
    let during = sandbox.root.join("backups").join("during");
    create_backup(&sandbox, &during);
    let copied = fs::read_to_string(during.join("ledger.sqlite.bots.json")).unwrap();
    assert!(copied.contains("STOPPED"), "{copied}");
    assert_eq!(dir_names(&during), dir_names(&before), "no other file");
    assert!(note.exists(), "a backup leaves the installation alone");

    // The list of an older backup must not be corrected by a note about another.
    for file in [sandbox.store(), sandbox.config(), sandbox.registry()] {
        fs::remove_file(file).unwrap();
    }
    let restore = ["backup", "restore", "--from", before.to_str().unwrap()];
    let (refused, value) = sandbox.json(&restore);
    assert!(!refused.status.success(), "the note is somebody's record");
    let error = error_message(&value);
    assert!(
        error.contains(".unsaved") && error.contains("--force"),
        "{error}"
    );
    assert!(!sandbox.registry().exists(), "nothing was restored");
    let (forced, value) = sandbox.json(&[&restore[..], &["--force"]].concat());
    assert!(forced.status.success(), "{value}");
    assert!(!note.exists());
    assert_eq!(list.load().unwrap(), [bot(BotState::Running)]);
}

#[test]
#[allow(clippy::too_many_lines)]
fn backup_restore_fails_closed_on_tampered_or_unsafe_checksums() {
    let sandbox = Sandbox::new("tamper");
    write_fixture(&sandbox, 2);
    let backup = sandbox.root.join("backups").join("tamper");
    create_backup(&sandbox, &backup);
    let target = sandbox.root.join("never");
    let from = backup.to_str().unwrap();
    let to = target.to_str().unwrap();

    // A single flipped byte in one backed-up file must abort before any write.
    fs::write(backup.join("config.toml"), b"tampered").unwrap();
    let (output, value) = sandbox.json(&["backup", "restore", "--from", from, "--to", to]);
    assert!(!output.status.success());
    assert!(
        error_message(&value).contains("checksum mismatch for `config.toml`"),
        "unexpected error: {}",
        error_message(&value)
    );
    assert!(
        !target.join("ledger.sqlite").exists(),
        "a tampered backup must fail closed before restoring the ledger"
    );

    // Put the original bytes back: the well-formed backup verifies again.
    fs::write(backup.join("config.toml"), CONFIG_TOML).unwrap();
    let (output, value) = sandbox.json(&["backup", "restore", "--from", from, "--to", to]);
    assert!(
        output.status.success(),
        "untampered backup restores: {value}"
    );
    fs::remove_dir_all(&target).unwrap();

    // Missing BACKUP_SHA256SUMS is refused.
    let sums = fs::read_to_string(backup.join(BACKUP_SUMS_FILE)).unwrap();
    fs::remove_file(backup.join(BACKUP_SUMS_FILE)).unwrap();
    let (output, value) = sandbox.json(&["backup", "restore", "--from", from, "--to", to]);
    assert!(!output.status.success());
    assert!(
        error_message(&value).contains("BACKUP_SHA256SUMS"),
        "unexpected error: {}",
        error_message(&value)
    );

    // Path traversal entries in the manifest are rejected outright.
    let escape = "0".repeat(64) + "  ../escape.sqlite\n";
    fs::write(backup.join(BACKUP_SUMS_FILE), escape).unwrap();
    let (output, value) = sandbox.json(&["backup", "restore", "--from", from, "--to", to]);
    assert!(!output.status.success());
    assert!(
        error_message(&value).contains("unsafe file name"),
        "unexpected error: {}",
        error_message(&value)
    );
    assert!(!sandbox.root.join("escape.sqlite").exists());
    assert!(
        !target.exists(),
        "refused restore must not create the target"
    );

    // Malformed lines, duplicate entries, and a missing ledger are all refused.
    for bad in [
        "not-a-checksum\n".to_owned(),
        format!(
            "{}  config.toml\n{}  config.toml\n",
            "0".repeat(64),
            "0".repeat(64)
        ),
        sums.replace("ledger.sqlite\n", "other.sqlite\n"),
    ] {
        fs::write(backup.join(BACKUP_SUMS_FILE), bad).unwrap();
        let (output, value) = sandbox.json(&["backup", "restore", "--from", from, "--to", to]);
        assert!(!output.status.success(), "malformed sums must be refused");
        assert!(
            !value["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .is_empty()
        );
        assert!(!target.exists());
    }
}

#[test]
fn backup_restore_reports_a_broken_chain_in_the_restored_ledger_with_exit_two() {
    let sandbox = Sandbox::new("broken");
    write_fixture(&sandbox, 3);
    let backup = sandbox.root.join("backups").join("broken");
    create_backup(&sandbox, &backup);

    // Tamper with a recorded event and refresh the checksums so verification
    // passes and the restore itself must catch the broken chain.
    let ledger = backup.join("ledger.sqlite");
    let connection = rusqlite::Connection::open(&ledger).unwrap();
    connection
        .execute_batch("DROP TRIGGER events_no_update;")
        .unwrap();
    connection
        .execute(
            "UPDATE events SET payload = payload || ' ' WHERE seq = 2",
            [],
        )
        .unwrap();
    drop(connection);
    let names: Vec<String> = dir_names(&backup)
        .into_iter()
        .filter(|name| name != BACKUP_SUMS_FILE)
        .collect();
    ap_store::backup::write_checksums(&backup, &names).unwrap();

    let target = sandbox.root.join("restored-broken");
    let (output, value) = sandbox.json(&[
        "backup",
        "restore",
        "--from",
        backup.to_str().unwrap(),
        "--to",
        target.to_str().unwrap(),
    ]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "broken chain exits with code 2"
    );
    assert_eq!(value["status"], "error");
    assert_eq!(value["error"]["kind"], "validation");
    let message = error_message(&value);
    assert!(
        message.contains("broken at seq 2"),
        "unexpected error: {message}"
    );
    assert!(
        target.join("ledger.sqlite").is_file(),
        "the ledger was restored; only its audit verification failed"
    );
}
