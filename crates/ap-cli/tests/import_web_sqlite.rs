//! `algopal import web-sqlite`: read-only migration of custom strategies and
//! alert rules from the Quant//OS web reference's SQLite database.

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

use rusqlite::Connection;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_algopal");

const VALID_YAML: &str = "name: Imported Breakout\nentry:\n  conditions:\n    - supertrend_up\nexit:\n  conditions:\n    - supertrend_down\n";

struct Sandbox {
    root: PathBuf,
    data: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-import-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        Self { root, data }
    }

    fn source(&self) -> PathBuf {
        self.root.join("quant-os.sqlite")
    }

    fn create_source(&self, strategies: &[(&str, &str, &str)], alerts: &[(&str, &str)]) {
        let path = self.source();
        let _ = fs::remove_file(&path);
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE custom_strategies (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    description TEXT,
                    yaml_source TEXT NOT NULL,
                    created_at INTEGER NOT NULL
                 );
                 CREATE TABLE alert_rules (
                    id TEXT PRIMARY KEY,
                    payload_json TEXT NOT NULL
                 );",
            )
            .unwrap();
        for (id, name, yaml) in strategies {
            connection
                .execute(
                    "INSERT INTO custom_strategies (id, name, description, yaml_source, created_at) VALUES (?1, ?2, '', ?3, 1760000000000)",
                    [id, name, yaml],
                )
                .unwrap();
        }
        for (id, payload) in alerts {
            connection
                .execute(
                    "INSERT INTO alert_rules (id, payload_json) VALUES (?1, ?2)",
                    [id, payload],
                )
                .unwrap();
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let inherited: Vec<std::ffi::OsString> = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_string_lossy().starts_with("ALGOPAL_"))
            .collect();
        let mut command = Command::new(BIN);
        for key in inherited {
            command.env_remove(key);
        }
        command
            .env("ALGOPAL_CONFIG_DIR", self.root.join("config"))
            .env("ALGOPAL_DATA_DIR", &self.data)
            .env("ALGOPAL_CACHE_DIR", self.root.join("cache"))
            .env("ALGOPAL_LOG_DIR", self.root.join("logs"));
        command.args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> (Output, Value) {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.run(&full);
        let text = String::from_utf8_lossy(&output.stdout);
        let value = serde_json::from_str(text.trim()).unwrap_or_else(|error| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            panic!("stdout is not one JSON object ({error}): {text}\nstderr: {stderr}")
        });
        (output, value)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn alert_rule_payload(marker: &str) -> String {
    format!(
        r#"{{"id":"alert-1","symbol":"BTC/USD","condition":"PRICE_ABOVE","threshold":65000.0,"severity":"WARN","cooldownSec":300,"webhookUrl":"https://hooks.invalid/{marker}","enabled":true,"lastTriggeredAt":null,"triggerCount":0,"createdAt":1760000000000}}"#
    )
}

fn assert_not_leaked(output: &Output, haystack: &str, marker: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stdout.contains(marker), "stdout leaked the webhook URL");
    assert!(!stderr.contains(marker), "stderr leaked the webhook URL");
    assert!(
        !haystack.contains(marker),
        "imported file leaked the webhook URL"
    );
    assert!(
        !haystack.contains("webhookUrl"),
        "webhookUrl key was imported"
    );
}

#[test]
fn import_web_sqlite_copies_valid_strategies_and_redacts_alert_webhooks() {
    let sandbox = Sandbox::new("happy");
    let marker = "WEBHOOK-MARK-9f3a";
    sandbox.create_source(
        &[("my-breakout", "Imported Breakout", VALID_YAML)],
        &[("alert-1", &alert_rule_payload(marker))],
    );
    let source = sandbox.source();
    let source_arg = source.to_str().unwrap();

    let (output, value) = sandbox.json(&["import", "web-sqlite", source_arg]);
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["strategies"]["total"], 1);
    assert_eq!(value["data"]["strategies"]["imported"], 1);
    assert_eq!(value["data"]["strategies"]["skipped"], 0);
    assert_eq!(value["data"]["alertRules"]["imported"], 1);
    assert_eq!(value["data"]["alertRules"]["withStrippedWebhook"], 1);
    assert_eq!(value["data"]["warnings"].as_array().unwrap().len(), 1);

    let strategy_file = sandbox.data.join("strategies").join("my-breakout.yaml");
    assert_eq!(fs::read_to_string(&strategy_file).unwrap(), VALID_YAML);
    let alerts_text =
        fs::read_to_string(sandbox.data.join("alerts").join("imported.json")).unwrap();
    assert_not_leaked(&output, &alerts_text, marker);
    let alerts: Value = serde_json::from_str(&alerts_text).unwrap();
    let rules = alerts.as_array().unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["id"], "alert-1");
    assert_eq!(rules[0]["symbol"], "BTC/USD");
    assert_eq!(rules[0]["webhookNeedsKeyring"], true);
    assert!(rules[0].get("webhookUrl").is_none());
}

#[test]
fn import_web_sqlite_is_idempotent_and_refuses_invalid_or_conflicting_data() {
    let sandbox = Sandbox::new("idempotent");
    sandbox.create_source(
        &[("my-breakout", "Imported Breakout", VALID_YAML)],
        &[("alert-1", &alert_rule_payload("MARK-ALPHA"))],
    );
    let source = sandbox.source();
    let source_arg = source.to_str().unwrap();

    let (first, _) = sandbox.json(&["import", "web-sqlite", source_arg]);
    assert!(first.status.success(), "stderr: {:?}", first.stderr);

    // Importing the unchanged source again appends and rewrites nothing.
    let alerts_file = sandbox.data.join("alerts").join("imported.json");
    let before = fs::read(&alerts_file).unwrap();
    let (second, value) = sandbox.json(&["import", "web-sqlite", source_arg]);
    assert!(second.status.success(), "stderr: {:?}", second.stderr);
    assert_eq!(value["data"]["strategies"]["imported"], 0);
    assert_eq!(value["data"]["strategies"]["skipped"], 1);
    assert_eq!(value["data"]["alertRules"]["imported"], 0);
    assert_eq!(value["data"]["alertRules"]["skipped"], 1);
    assert_eq!(fs::read(&alerts_file).unwrap(), before);

    // A conflicting destination is never overwritten.
    let strategy_file = sandbox.data.join("strategies").join("my-breakout.yaml");
    fs::write(&strategy_file, "name: Local Edit\n").unwrap();
    let (conflict, _) = sandbox.json(&["import", "web-sqlite", source_arg]);
    assert!(!conflict.status.success());
    assert_eq!(
        fs::read_to_string(&strategy_file).unwrap(),
        "name: Local Edit\n"
    );

    // Atomic preflight: one invalid strategy means no new files at all.
    let other = Sandbox::new("atomic");
    other.create_source(
        &[
            ("good-one", "Good", VALID_YAML),
            ("bad-one", "Bad", "name: Bad\nentry: [not yaml\n"),
        ],
        &[("alert-1", &alert_rule_payload("MARK-BETA"))],
    );
    let source = other.source();
    let (bad, value) = other.json(&["import", "web-sqlite", source.to_str().unwrap()]);
    assert!(!bad.status.success());
    assert_eq!(value["status"], "error");
    assert!(!other.data.join("strategies").exists());
    assert!(!other.data.join("alerts").exists());

    // Missing tables are refused without touching the data directory.
    let plain = Sandbox::new("not-a-web-db");
    let plain_db = plain.root.join("plain.sqlite");
    Connection::open(&plain_db)
        .unwrap()
        .execute_batch("CREATE TABLE unrelated (id TEXT);")
        .unwrap();
    let (refused, value) = plain.json(&["import", "web-sqlite", plain_db.to_str().unwrap()]);
    assert!(!refused.status.success());
    assert_eq!(value["status"], "error");
    assert!(!plain.data.join("strategies").exists());
    assert!(!Path::new(&plain_db).with_extension("sqlite-wal").exists());
}
