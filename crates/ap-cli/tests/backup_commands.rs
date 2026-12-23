//! Online backup & restore (`T-07a`): `algopal backup create|restore`.
//!
//! Drills the Plan v2 §11.2 disaster-recovery flow end to end: hot `VACUUM INTO`
//! snapshot, `config.toml` + bot registry copy (never IPC runtime tokens),
//! Parquet partition manifest, `BACKUP_SHA256SUMS`, tamper refusal, and the
//! post-restore audit verification.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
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
        !target.join("ledger.sqlite").exists(),
        "a ledger that fails its audit is not installed"
    );
}

/// Every file and folder of the installation, with what is in it.
fn installation(sandbox: &Sandbox) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, found: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(root).unwrap().to_string_lossy();
            let name = name.replace('\\', "/");
            if path.is_dir() {
                found.insert(name + "/", Vec::new());
                walk(root, &path, found);
            } else {
                found.insert(name, fs::read(&path).unwrap());
            }
        }
    }
    let mut found = BTreeMap::new();
    for part in ["config", "data"] {
        walk(&sandbox.root, &sandbox.root.join(part), &mut found);
    }
    found
}

fn bot(name: &str, state: BotState) -> PersistedBot {
    let id = name.bytes().map(u128::from).sum();
    PersistedBot {
        spec: BotSpec::new(
            BotId::from_parts(1, id).unwrap(),
            name,
            "BTC/USD",
            Timeframe::M5,
            "ema_crossover".parse().unwrap(),
            "0.01".parse().unwrap(),
        ),
        state,
        halt_reason: None,
    }
}

const OLD_CONFIG: &str = "# old\ntimezone = \"UTC\"\n";
const NEW_CONFIG: &str = "# new\ntimezone = \"UTC\"\n";

/// An installation that went on after its backup: the backup has 3 events and one
/// running bot, the installation 5 events, that bot stopped and another one.
fn moved_on(tag: &str) -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new(tag);
    let mut ledger = write_fixture(&sandbox, 3);
    let list = RegistryFile::new(sandbox.registry());
    fs::write(sandbox.config(), OLD_CONFIG).unwrap();
    list.save(&[bot("first", BotState::Running)]).unwrap();
    let backup = sandbox.root.join("backup");
    create_backup(&sandbox, &backup);

    deposit(&mut ledger, 2);
    drop(ledger);
    fs::write(sandbox.config(), NEW_CONFIG).unwrap();
    list.save(&[
        bot("first", BotState::Stopped),
        bot("second", BotState::Running),
    ])
    .unwrap();
    (sandbox, backup)
}

fn deposit(ledger: &mut EventStore, count: i64) {
    for index in 0..count {
        ledger
            .append(&LedgerEntry {
                at: Timestamp::from_millisecond(OPEN_MS + 100_000 + index).unwrap(),
                actor: Actor::Operator,
                caller_client: None,
                account: AccountId::from_parts(9, 9).unwrap(),
                epoch: Epoch::FIRST,
                correlation: None,
                causation_seq: None,
                event: LedgerEvent::CashDeposited {
                    book: BookId::Manual,
                    amount: usd("7"),
                },
            })
            .unwrap();
    }
}

/// Makes the checksums of a changed backup right again.
fn reseal(backup: &Path) {
    let names: Vec<String> = dir_names(backup)
        .into_iter()
        .filter(|name| name != BACKUP_SUMS_FILE)
        .collect();
    ap_store::backup::write_checksums(backup, &names).unwrap();
}

/// Changes a recorded event, which breaks the chain.
fn break_chain(ledger: &Path) {
    let connection = rusqlite::Connection::open(ledger).unwrap();
    connection
        .execute_batch(
            "DROP TRIGGER events_no_update;
             UPDATE events SET payload = payload || ' ' WHERE seq = 2;",
        )
        .unwrap();
}

/// The file names of the two generations, as [`installation`] spells them.
const CONFIG: &str = "config/config.toml";
const LEDGER: &str = "data/ledger.sqlite";
const BOTS: &str = "data/ledger.sqlite.bots.json";

fn force(sandbox: &Sandbox, backup: &Path) -> (std::process::Output, Value) {
    let from = backup.to_str().unwrap();
    sandbox.json(&["backup", "restore", "--from", from, "--force"])
}

/// The number of events in the installed ledger, which must be intact.
fn events(sandbox: &Sandbox) -> u64 {
    let (output, value) = sandbox.json(&["audit", "verify"]);
    assert!(output.status.success(), "{value}");
    value["data"]["checked"].as_u64().unwrap()
}

/// F07: valid checksums say that a backup is unchanged, not that it can be used.
#[test]
fn a_backup_that_cannot_be_used_replaces_nothing() {
    type Damage = fn(&Path);
    let cases: [(&str, Damage, &str, i32); 4] = [
        (
            "chain",
            |backup| break_chain(&backup.join("ledger.sqlite")),
            "broken at seq 2",
            2,
        ),
        (
            "not-a-ledger",
            |backup| fs::write(backup.join("ledger.sqlite"), vec![7; 5000]).unwrap(),
            "not a database",
            1,
        ),
        (
            "newer-bots",
            |backup| {
                fs::write(
                    backup.join("ledger.sqlite.bots.json"),
                    r#"{"version":99,"bots":[]}"#,
                )
                .unwrap();
            },
            "version 99",
            1,
        ),
        (
            "torn-bots",
            |backup| fs::write(backup.join("ledger.sqlite.bots.json"), "{\"ver").unwrap(),
            "not valid",
            1,
        ),
    ];
    for (tag, damage, words, exit) in cases {
        let (sandbox, backup) = moved_on(tag);
        damage(&backup);
        reseal(&backup);
        let before = installation(&sandbox);
        let (output, value) = force(&sandbox, &backup);
        assert_eq!(output.status.code(), Some(exit), "{tag}: {value}");
        let error = error_message(&value);
        assert!(error.contains(words), "{tag}: {error}");
        assert!(installation(&sandbox) == before, "{tag}: something changed");
    }
}

/// F07: Windows does not let a file be moved while a program has it open.
#[cfg(windows)]
#[test]
fn a_file_in_use_stops_the_whole_restore() {
    use std::os::windows::fs::OpenOptionsExt;

    for used in [CONFIG, LEDGER, BOTS] {
        let (sandbox, backup) = moved_on("in-use");
        let before = installation(&sandbox);
        // Others may read and write the file, but not move or delete it.
        let held = fs::File::options()
            .read(true)
            .share_mode(3)
            .open(sandbox.root.join(used))
            .unwrap();
        let (output, value) = force(&sandbox, &backup);
        assert!(!output.status.success(), "{used}: {value}");
        let name = Path::new(used).file_name().unwrap().to_str().unwrap();
        let error = error_message(&value);
        assert!(error.contains(name), "{used}: {error}");
        assert!(installation(&sandbox) == before, "{used}: a mix is left");

        drop(held);
        let (output, value) = force(&sandbox, &backup);
        assert!(output.status.success(), "{used}: {value}");
        let after = installation(&sandbox);
        assert_eq!(after[CONFIG], OLD_CONFIG.as_bytes());
        assert_eq!(events(&sandbox), 3);
    }
}

/// F07: a killed daemon leaves its latest events in the write-ahead log.
#[test]
fn the_log_of_the_old_ledger_does_not_reach_the_restored_one() {
    let (killed, backup) = moved_on("old-log");
    let mut live = EventStore::open(killed.store()).unwrap();
    deposit(&mut live, 4);
    let sandbox = Sandbox::new("old-log-left");
    for name in ["ledger.sqlite", "ledger.sqlite-wal"] {
        let from = killed.root.join("data").join(name);
        assert!(fs::metadata(&from).unwrap().len() > 0, "{name} is empty");
        fs::copy(from, sandbox.root.join("data").join(name)).unwrap();
    }
    drop(live);

    let (output, value) = force(&sandbox, &backup);
    assert!(output.status.success(), "{value}");
    assert_eq!(value["data"]["lastSeq"], 3);
    assert_eq!(events(&sandbox), 3);

    // The killed ledger is kept with its log, so none of its 9 events is lost.
    let kept = previous(&value, "ledger.sqlite");
    let (output, value) = sandbox.json(&["audit", "verify", "--store", kept.to_str().unwrap()]);
    assert!(output.status.success(), "{value}");
    assert_eq!(value["data"]["checked"], 9);
}

/// The file that a restore replaced, from the folders that its answer names.
fn previous(restored: &Value, name: &str) -> PathBuf {
    let folders = restored["data"]["previous"].as_array();
    folders
        .unwrap_or_else(|| panic!("no previous files: {restored}"))
        .iter()
        .map(|folder| Path::new(folder.as_str().unwrap()).join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("{name} was not kept: {restored}"))
}

#[test]
fn a_forced_restore_keeps_what_it_replaces() {
    let (sandbox, backup) = moved_on("kept");
    let before = installation(&sandbox);
    let (output, value) = force(&sandbox, &backup);
    assert!(output.status.success(), "{value}");
    for file in [CONFIG, LEDGER, BOTS] {
        let name = Path::new(file).file_name().unwrap().to_str().unwrap();
        let kept = previous(&value, name);
        assert!(fs::read(kept).unwrap() == before[file], "{file}");
    }
    let list = RegistryFile::new(sandbox.registry());
    assert_eq!(list.load().unwrap(), [bot("first", BotState::Running)]);
    assert_eq!(installation(&sandbox)[CONFIG], OLD_CONFIG.as_bytes());
    assert_eq!(events(&sandbox), 3);

    // A new place has nothing to keep.
    let target = sandbox.root.join("elsewhere");
    let (from, to) = (backup.to_str().unwrap(), target.to_str().unwrap());
    let (output, value) = sandbox.json(&["backup", "restore", "--from", from, "--to", to]);
    assert!(output.status.success(), "{value}");
    assert_eq!(value["data"]["previous"], serde_json::json!([]));
    assert_eq!(
        dir_names(&target),
        ["config.toml", "ledger.sqlite", "ledger.sqlite.bots.json"]
    );
}

/// F07: bots of a later time do not belong to the restored ledger. The settings
/// are not about a ledger, and losing them would loosen the owner's limits.
#[test]
fn a_backup_without_bots_or_settings_leaves_only_the_settings() {
    let (sandbox, backup) = moved_on("without");
    for name in ["ledger.sqlite.bots.json", "config.toml"] {
        fs::remove_file(backup.join(name)).unwrap();
    }
    reseal(&backup);
    let from = backup.to_str().unwrap();
    fs::remove_file(sandbox.store()).unwrap();
    let (refused, value) = sandbox.json(&["backup", "restore", "--from", from]);
    assert!(!refused.status.success(), "{value}");
    assert!(error_message(&value).contains("bots.json"), "{value}");

    let (output, value) = force(&sandbox, &backup);
    assert!(output.status.success(), "{value}");
    assert!(!sandbox.registry().exists(), "bots of another time");
    let kept = RegistryFile::new(previous(&value, "ledger.sqlite.bots.json"));
    assert_eq!(kept.load().unwrap().len(), 2);
    assert_eq!(installation(&sandbox)[CONFIG], NEW_CONFIG.as_bytes());
}

/// What a restore leaves that ended after it had replaced two of three files.
fn interrupted(sandbox: &Sandbox, backup: &Path) {
    let mut incoming = Vec::new();
    let mut aside = Vec::new();
    for file in [CONFIG, LEDGER, BOTS] {
        let path = sandbox.root.join(file);
        let name = path.file_name().unwrap();
        let staged = path.with_file_name("restore-1.incoming").join(name);
        let kept = path.with_file_name("before-restore-1").join(name);
        fs::create_dir_all(staged.parent().unwrap()).unwrap();
        fs::create_dir_all(kept.parent().unwrap()).unwrap();
        fs::copy(backup.join(name), &staged).unwrap();
        fs::rename(&path, &kept).unwrap();
        if file != BOTS {
            fs::rename(&staged, &path).unwrap();
        }
        incoming.push(serde_json::json!({"from": staged, "to": path}));
        aside.push(serde_json::json!({"from": path, "to": kept}));
    }
    let plan = serde_json::json!({
        "version": 1,
        "from": backup,
        "started": "2026-12-22T20:00:00Z",
        "incoming": incoming,
    });
    let text = format!("{plan}\n{}\n", Value::Array(aside));
    fs::write(journal(sandbox), text).unwrap();
}

fn journal(sandbox: &Sandbox) -> PathBuf {
    sandbox
        .root
        .join("data")
        .join("ledger.sqlite.restore-journal")
}

/// F07: after a crash the previous installation is whole again before anything
/// reads it, whichever command comes first.
#[test]
fn the_next_command_undoes_an_interrupted_restore() {
    let store = |sandbox: &Sandbox| sandbox.store().to_str().unwrap().to_owned();
    let first = bot("first", BotState::Running).spec.id.to_string();
    for command in ["audit", "config", "bots"] {
        let (sandbox, backup) = moved_on("interrupted");
        let before = installation(&sandbox);
        interrupted(&sandbox, &backup);
        let (output, value) = match command {
            "audit" => sandbox.json(&["audit", "verify", "--store", &store(&sandbox)]),
            "config" => sandbox.json(&["config", "validate"]),
            _ => sandbox.json(&["bots", "logs", &first]),
        };
        assert!(output.status.success(), "{command}: {value}");
        let note = String::from_utf8_lossy(&output.stderr);
        assert!(note.contains("did not finish"), "{command}: {note}");
        assert!(
            installation(&sandbox) == before,
            "{command}: not the previous installation"
        );
        if command == "audit" {
            assert_eq!(value["data"]["checked"], 5);
        }
        assert_eq!(events(&sandbox), 5);

        // And the restore can be done again.
        let (output, value) = force(&sandbox, &backup);
        assert!(output.status.success(), "{command}: {value}");
        assert_eq!(events(&sandbox), 3);
    }
}

#[test]
fn nothing_uses_the_files_while_a_restore_replaces_them() {
    let (sandbox, backup) = moved_on("running");
    interrupted(&sandbox, &backup);
    let halfway = installation(&sandbox);
    let running = fs::File::options()
        .read(true)
        .write(true)
        .open(journal(&sandbox))
        .unwrap();
    running.lock().unwrap();
    for command in [
        &["audit", "verify"][..],
        &["config", "validate"],
        &["mark", "set", "BTC/USD", "1"],
        &["daemon", "run"],
        &["backup", "create", "--out", "never"],
    ] {
        let (output, value) = sandbox.json(command);
        assert!(!output.status.success(), "{command:?}: {value}");
        let error = error_message(&value);
        assert!(error.contains("restore"), "{command:?}: {error}");
    }
    let (output, value) = force(&sandbox, &backup);
    assert!(!output.status.success(), "{value}");

    // Stopping the trade on another ledger is none of that restore's business.
    // Allowing it again uses the settings, which are being replaced.
    let other = sandbox.root.join("other.sqlite");
    let other = other.to_str().unwrap();
    let (output, value) = sandbox.json(&["kill", "halt", "--store", other]);
    assert!(output.status.success(), "{value}");
    let (output, value) = sandbox.json(&["kill", "off", "--store", other]);
    assert!(!output.status.success(), "{value}");
    assert!(error_message(&value).contains("restore"), "{value}");

    running.unlock().unwrap();
    assert!(installation(&sandbox) == halfway, "somebody interfered");
}

#[test]
fn a_restore_says_what_the_backup_lacks() {
    let (sandbox, backup) = moved_on("lacks");
    let damaged = "# old\ntimezone = = \"UTC\"\n";
    fs::write(backup.join("config.toml"), damaged).unwrap();
    reseal(&backup);
    fs::remove_file(sandbox.root.join("history").join(PARQUET_PART)).unwrap();

    let (output, value) = force(&sandbox, &backup);
    // The ledger is what cannot be written again. Settings can be corrected.
    assert!(output.status.success(), "{value}");
    let data = &value["data"];
    assert_eq!(data["candles"]["listed"], 1);
    assert_eq!(data["candles"]["missing"], 1);
    let warnings = data["warnings"].to_string();
    assert!(warnings.contains("config.toml"), "{warnings}");
    assert!(warnings.contains("candle"), "{warnings}");
    let age = data["ageMs"].as_i64().unwrap();
    assert!((0..600_000).contains(&age), "{age}");
    assert!(data["tookMs"].is_u64(), "{data}");
}

/// F07: the owner stopped this bot after the backup. It must not trade again
/// unannounced.
#[test]
fn a_restore_names_the_bots_that_will_trade_again() {
    let (sandbox, backup) = moved_on("again");
    let (output, value) = force(&sandbox, &backup);
    assert!(output.status.success(), "{value}");
    let warnings = value["data"]["warnings"].to_string();
    assert!(warnings.contains("trade"), "{warnings}");
    assert!(warnings.contains("first"), "{warnings}");

    let list = RegistryFile::new(backup.join("ledger.sqlite.bots.json"));
    list.save(&[bot("first", BotState::Stopped)]).unwrap();
    reseal(&backup);
    let (output, value) = force(&sandbox, &backup);
    assert!(output.status.success(), "{value}");
    assert_eq!(value["data"]["warnings"], serde_json::json!([]));
}

/// F07: the owner has to copy these separately, and only knows if we say so.
#[test]
fn a_backup_says_what_it_leaves_out() {
    let (sandbox, _) = moved_on("left-out");
    let data = sandbox.root.join("data");
    let config = sandbox.root.join("config");
    let alerts = "ledger.sqlite.alerts.json";
    for (folder, file) in [
        (data.clone(), alerts),
        (data.join("strategies").join("drafts"), "mine.yaml"),
        (config.clone(), "calendar_overrides.toml"),
        (config.clone(), "tui.toml"),
        (config.join("layouts"), "mine.toml"),
        (config.join("tearsheets"), "report.html"),
    ] {
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(file), "[]").unwrap();
    }
    let value = create_backup(&sandbox, &sandbox.root.join("again"));
    let left_out = value["data"]["notIncluded"].as_array().unwrap();
    let names: Vec<&str> = left_out
        .iter()
        .map(|path| Path::new(path.as_str().unwrap()))
        .map(|path| path.file_name().unwrap().to_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "history",
            alerts,
            "strategies",
            "calendar_overrides.toml",
            "tui.toml",
            "layouts",
            "tearsheets"
        ]
    );

    fs::remove_file(data.join(alerts)).unwrap();
    let value = create_backup(&sandbox, &sandbox.root.join("third"));
    let left_out = value["data"]["notIncluded"].to_string();
    assert!(!left_out.contains("alerts"), "{left_out}");
}

/// F07: learning this from the restore would be too late.
#[test]
fn creating_a_backup_that_cannot_be_restored_says_so() {
    let (sandbox, _) = moved_on("evidence");
    let out = sandbox.root.join("evidence");
    let create = ["backup", "create", "--out", out.to_str().unwrap()];
    fs::write(sandbox.registry(), "{\"ver").unwrap();
    let (output, value) = sandbox.json(&create);
    assert_eq!(output.status.code(), Some(2), "{value}");
    assert!(error_message(&value).contains("cannot be restored"));
    fs::remove_dir_all(&out).unwrap();

    fs::write(sandbox.registry(), REGISTRY_FILE).unwrap();
    break_chain(&sandbox.store());
    let (output, value) = sandbox.json(&create);
    assert_eq!(output.status.code(), Some(2), "{value}");
    let error = error_message(&value);
    assert!(error.contains("cannot be restored"), "{error}");
    assert!(error.contains("broken at seq 2"), "{error}");
    // The runbook keeps the broken ledger as evidence this way.
    assert!(ap_store::backup::verify_checksums(&out).is_ok());
}

/// F07: a backup is most needed after an update, when the ledger format may be older.
#[test]
fn a_backup_of_an_older_ledger_format_can_be_restored() {
    let (sandbox, backup) = moved_on("older");
    let ledger = backup.join("ledger.sqlite");
    rusqlite::Connection::open(&ledger)
        .unwrap()
        .execute_batch("ALTER TABLE events DROP COLUMN caller_client; PRAGMA user_version = 2;")
        .unwrap();
    reseal(&backup);
    let (output, value) = force(&sandbox, &backup);
    assert!(output.status.success(), "{value}");
    assert_eq!(value["data"]["migratedFrom"], 2);
    assert_eq!(events(&sandbox), 3);
    assert_eq!(ap_store::schema_version(&ledger).unwrap(), 2);

    // Creating one does not change the format, which an older build may need.
    fs::copy(&ledger, sandbox.store()).unwrap();
    let again = sandbox.root.join("again");
    create_backup(&sandbox, &again);
    let copied = ap_store::schema_version(&again.join("ledger.sqlite"));
    assert_eq!(copied.unwrap(), 2);
}
