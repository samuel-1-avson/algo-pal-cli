//! `algopal audit export`: signed, verifiable bundles of the whole chain.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use ap_core::enums::Actor;
use ap_core::ids::AccountId;
use ap_core::ledger::{BookId, Epoch, LedgerEntry, LedgerEvent};
use ap_core::money::{Currency, Money};
use ap_store::EventStore;
use ap_store::export::{
    AUDIT_BUNDLE_SCHEMA, AUDIT_SIGNING_KEY_NAME, parse_signing_key, verify_audit_bundle,
};
use jiff::Timestamp;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_algopal");
const OPEN_MS: i64 = 1_767_225_600_000;
const KEY_HEX: &str = "1111111111111111111111111111111111111111111111111111111111111111";

struct Sandbox {
    root: PathBuf,
    data: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-audit-export-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        Self { root, data }
    }

    fn store(&self) -> PathBuf {
        self.data.join("ledger.sqlite")
    }

    fn run(&self, args: &[&str], key: Option<&str>) -> Output {
        let inherited: Vec<std::ffi::OsString> = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_string_lossy().starts_with("ALGOPAL_"))
            .collect();
        let mut command = Command::new(BIN);
        for variable in inherited {
            command.env_remove(variable);
        }
        command
            .env("ALGOPAL_CONFIG_DIR", self.root.join("config"))
            .env("ALGOPAL_DATA_DIR", &self.data)
            .env("ALGOPAL_CACHE_DIR", self.root.join("cache"))
            .env("ALGOPAL_LOG_DIR", self.root.join("logs"));
        if let Some(key) = key {
            command.env(
                format!("ALGOPAL_SECRET_{}", AUDIT_SIGNING_KEY_NAME.to_uppercase()),
                key,
            );
        }
        command.args(args);
        command.output().unwrap()
    }

    fn json(&self, args: &[&str], key: Option<&str>) -> (Output, Value) {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.run(&full, key);
        let text = String::from_utf8_lossy(&output.stdout);
        let value = serde_json::from_str(text.trim()).unwrap_or_else(|error| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            panic!("stdout is not JSON ({error}): {text}\nstderr: {stderr}")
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

fn seed(path: &Path) {
    let mut store = EventStore::open(path).unwrap();
    let account = AccountId::from_parts(9, 9).unwrap();
    for (offset, event) in [
        (
            0,
            LedgerEvent::AccountOpened {
                currency: Currency::Usd,
                starting_cash: usd("100000"),
                timezone: "UTC".to_owned(),
            },
        ),
        (
            1_000,
            LedgerEvent::CashDeposited {
                book: BookId::Manual,
                amount: usd("500"),
            },
        ),
        (
            2_000,
            LedgerEvent::CashWithdrawn {
                book: BookId::Manual,
                amount: usd("100"),
            },
        ),
    ] {
        store
            .append(&LedgerEntry {
                at: Timestamp::from_millisecond(OPEN_MS + offset).unwrap(),
                actor: Actor::Operator,
                caller_client: None,
                account,
                epoch: Epoch::FIRST,
                correlation: None,
                causation_seq: None,
                event,
            })
            .unwrap();
    }
}

#[test]
fn audit_export_writes_a_signed_bundle_that_verifies_and_rejects_tampering() {
    let sandbox = Sandbox::new("signed");
    seed(&sandbox.store());
    let out = sandbox.root.join("exports").join("bundle.json");
    let store_arg = sandbox.store().to_string_lossy().into_owned();
    let out_arg = out.to_string_lossy().into_owned();

    let (output, value) = sandbox.json(
        &["audit", "export", "--store", &store_arg, "--out", &out_arg],
        Some(KEY_HEX),
    );
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["schema"], AUDIT_BUNDLE_SCHEMA);
    assert_eq!(value["data"]["eventCount"], 3);
    assert_eq!(value["data"]["head"]["seq"], 3);
    assert_eq!(value["data"]["events"].as_array().unwrap().len(), 3);
    assert_eq!(value["data"]["out"], out.to_string_lossy().as_ref());
    let signature = value["data"]["signature"].as_str().unwrap();
    assert_eq!(signature.len(), 64);
    assert!(!value.to_string().contains(KEY_HEX));

    let written: Value = serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(
        written,
        value["data"]
            .as_object()
            .map(|map| {
                let mut clone = map.clone();
                clone.remove("out");
                clone.remove("store");
                Value::Object(clone)
            })
            .unwrap()
    );
    let key = parse_signing_key(KEY_HEX).unwrap();
    verify_audit_bundle(&written, &key).unwrap();

    // Tampering with any event breaks the signature.
    let mut tampered = written.clone();
    tampered["events"][1]["entry"]["event"]["amount"] = serde_json::json!("999999");
    assert!(verify_audit_bundle(&tampered, &key).is_err());

    // A different key does not verify.
    let other_key = parse_signing_key(&"22".repeat(32)).unwrap();
    assert!(verify_audit_bundle(&written, &other_key).is_err());

    // Human output without --out prints the JSON bundle itself.
    let stdout_run = sandbox.run(&["audit", "export", "--store", &store_arg], Some(KEY_HEX));
    assert!(
        stdout_run.status.success(),
        "stderr: {:?}",
        stdout_run.stderr
    );
    let printed: Value = serde_json::from_slice(&stdout_run.stdout).unwrap();
    assert_eq!(printed["schema"], AUDIT_BUNDLE_SCHEMA);
    verify_audit_bundle(&printed, &key).unwrap();
}

#[test]
fn audit_export_fails_closed_without_key_on_broken_chain_and_missing_store() {
    let sandbox = Sandbox::new("refusals");
    seed(&sandbox.store());
    let store_arg = sandbox.store().to_string_lossy().into_owned();
    let out = sandbox.root.join("never.json");
    let out_arg = out.to_string_lossy().into_owned();

    // No key in the keyring or environment.
    let (missing_key, value) = sandbox.json(
        &["audit", "export", "--store", &store_arg, "--out", &out_arg],
        None,
    );
    assert_eq!(missing_key.status.code(), Some(1));
    assert_eq!(value["status"], "error");
    assert_eq!(value["error"]["kind"], "config");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("audit_signing_key")
    );
    assert!(!out.exists());

    // Malformed key is a validation error.
    let (bad_key, value) = sandbox.json(
        &["audit", "export", "--store", &store_arg, "--out", &out_arg],
        Some("not-a-key"),
    );
    assert_eq!(bad_key.status.code(), Some(1));
    assert_eq!(value["error"]["kind"], "validation");
    assert!(!out.exists());

    // Corrupt the payload after dropping the append-only trigger.
    let conn = rusqlite::Connection::open(sandbox.store()).unwrap();
    conn.execute_batch(
        "DROP TRIGGER events_no_update; UPDATE events SET payload = replace(payload, '100000', '999999') WHERE seq = 1;",
    )
    .unwrap();
    drop(conn);
    let (broken, value) = sandbox.json(
        &["audit", "export", "--store", &store_arg, "--out", &out_arg],
        Some(KEY_HEX),
    );
    assert_eq!(broken.status.code(), Some(2));
    assert_eq!(value["status"], "error");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("refusing to export")
    );
    assert!(
        !out.exists(),
        "a broken chain must not leave a bundle behind"
    );

    let missing = sandbox.root.join("no-such.sqlite");
    let (absent, value) = sandbox.json(
        &["audit", "export", "--store", missing.to_str().unwrap()],
        Some(KEY_HEX),
    );
    assert_eq!(absent.status.code(), Some(1));
    assert_eq!(value["error"]["kind"], "config");
}
