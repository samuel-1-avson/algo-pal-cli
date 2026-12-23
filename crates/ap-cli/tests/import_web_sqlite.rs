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

    /// Imports the source with these options.
    fn import(&self, options: &[&str]) -> (Output, Value) {
        let source = self.source();
        let args = ["import", "web-sqlite", source.to_str().unwrap()];
        self.json(&[&args[..], options].concat())
    }

    /// What `alerts list` says about the default ledger.
    fn listed(&self) -> Value {
        self.json(&["alerts", "list"]).1["data"].clone()
    }

    /// The file with the alert rules of the default ledger.
    fn alerts_file(&self) -> PathBuf {
        self.data.join("ledger.sqlite.alerts.json")
    }

    /// The names of the files in the folder of the strategies.
    fn strategies(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.data.join("strategies")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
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

/// A rule as the web app stores it, but for one field.
fn web_rule(field: &str, value: Value) -> String {
    let mut rule: Value = serde_json::from_str(&alert_rule_payload("MARK-WEB")).unwrap();
    rule[field] = value;
    rule.to_string()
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
    let alerts_text = fs::read_to_string(sandbox.alerts_file()).unwrap();
    assert_not_leaked(&output, &alerts_text, marker);
    let alerts: Value = serde_json::from_str(&alerts_text).unwrap();
    let rules = alerts["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["symbol"], "BTC/USD");
    assert_eq!(rules[0]["enabled"], false);
    assert!(rules[0].get("webhookRef").is_none_or(Value::is_null));
    // The owner learns which rule lost its webhook, and how to give it a new one.
    let warning = value["data"]["warnings"][0].as_str().unwrap();
    assert!(warning.contains("alert-1"), "{warning}");
    assert!(warning.contains("keyring:"), "{warning}");
}

/// F14: imported rules went to a file that nothing reads, and were still counted
/// as imported.
#[test]
fn imported_alert_rules_are_in_the_list_and_off() {
    let sandbox = Sandbox::new("off");
    sandbox.create_source(&[], &[("ALR-0A1B2C", &alert_rule_payload("MARK-OFF"))]);
    let (output, value) = sandbox.import(&[]);
    assert!(output.status.success(), "{value}");
    assert_eq!(value["data"]["alertRules"]["imported"], 1);
    assert_eq!(value["data"]["alertRules"]["active"], 0);
    let rules = sandbox.listed()["rules"].as_array().unwrap().clone();
    assert_eq!(rules.len(), 1, "{rules:?}");
    let rule = &rules[0];
    assert_eq!(rule["symbol"], "BTC/USD");
    assert_eq!(rule["condition"], "PRICE_ABOVE");
    assert_eq!(rule["threshold"], "65000");
    assert_eq!(rule["cooldownSec"], 300);
    assert_eq!(rule["enabled"], false);
    assert_eq!(rule["webhookConfigured"], false);

    // Its owner turns it on. Another import leaves that alone, and says so.
    let id = rule["id"].as_str().unwrap();
    assert!(sandbox.run(&["alerts", "enable", id]).status.success());
    let (_, value) = sandbox.import(&[]);
    let counts = &value["data"]["alertRules"];
    assert_eq!(
        (&counts["imported"], &counts["skipped"]),
        (&0.into(), &1.into())
    );
    assert_eq!(counts["active"], 1);
    assert_eq!(sandbox.listed()["rules"][0]["enabled"], true);

    // Another ledger has its own rules.
    let other = sandbox.data.join("other.sqlite");
    let (_, value) = sandbox.import(&["--store", other.to_str().unwrap()]);
    assert_eq!(value["data"]["alertRules"]["imported"], 1);
    assert_eq!(value["data"]["alertRules"]["active"], 0);
}

/// F14: a rule was counted as imported without a look at what it says.
#[test]
fn a_rule_that_cannot_be_used_is_quarantined_with_the_reason() {
    let sandbox = Sandbox::new("quarantine");
    let own = sandbox.run(&["alerts", "add", "ETH", "price_above", "5000"]);
    assert!(own.status.success());
    let bad = [
        ("symbol", web_rule("symbol", "BTC USD!".into())),
        ("condition", web_rule("condition", "VOLUME_ABOVE".into())),
        ("threshold", web_rule("threshold", (-5).into())),
        ("severity", web_rule("severity", "LOUD".into())),
        ("cooldownSec", web_rule("cooldownSec", "soon".into())),
        ("createdAt", web_rule("createdAt", Value::Null)),
        ("object", "[\"https://hooks.invalid/MARK-WEB\"]".to_owned()),
        (
            "read",
            "{\"webhookUrl\":\"https://hooks.invalid/MARK-WEB\"".to_owned(),
        ),
    ];
    let good = web_rule("condition", "PRICE_BELOW".into());
    let mut source: Vec<(&str, &str)> = bad.iter().map(|(id, it)| (*id, it.as_str())).collect();
    source.push(("zzz-good", &good));
    sandbox.create_source(&[], &source);

    let (output, value) = sandbox.import(&[]);
    assert!(output.status.success(), "{value}");
    let counts = &value["data"]["alertRules"];
    assert_eq!(counts["total"], 9);
    assert_eq!(counts["validated"], 1);
    assert_eq!(counts["imported"], 1);
    assert_eq!(counts["skipped"], 0);
    assert_eq!(counts["quarantined"], 8);
    assert_eq!(counts["active"], 0);
    let listed = sandbox.listed();
    let quarantined = listed["quarantined"].as_array().unwrap();
    assert_eq!(quarantined.len(), bad.len(), "{quarantined:?}");
    for (id, _) in &bad {
        let entry = quarantined.iter().find(|entry| entry["id"] == *id).unwrap();
        let reason = entry["reason"].as_str().unwrap();
        assert!(reason.contains(id), "{id}: {reason}");
    }
    let file = fs::read_to_string(sandbox.alerts_file()).unwrap();
    assert_not_leaked(&output, &file, "MARK-WEB");
    let on: Vec<&Value> = listed["rules"].as_array().unwrap().iter().collect();
    assert_eq!(on.len(), 2, "{on:?}");
    assert_eq!(
        (&on[0]["symbol"], &on[0]["enabled"]),
        (&"ETH/USD".into(), &true.into())
    );
    assert_eq!(on[1]["enabled"], false);

    // One is repaired in the web app, and one is given up.
    source[0].1 = &good;
    sandbox.create_source(&[], &source);
    let (_, value) = sandbox.import(&[]);
    let counts = &value["data"]["alertRules"];
    assert_eq!(
        (&counts["imported"], &counts["quarantined"]),
        (&1.into(), &7.into())
    );
    assert!(sandbox.run(&["alerts", "remove", "read"]).status.success());
    let listed = sandbox.listed();
    assert_eq!(listed["quarantined"].as_array().unwrap().len(), 6);
    assert_eq!(listed["rules"].as_array().unwrap().len(), 3);
}

/// F14: there was no way to see what an import does before it does it.
#[test]
fn a_dry_run_reports_the_import_and_writes_nothing() {
    let sandbox = Sandbox::new("dry");
    let odd = web_rule("condition", "VOLUME_ABOVE".into());
    sandbox.create_source(
        &[("my-breakout", "Imported Breakout", VALID_YAML)],
        &[("alert-1", &alert_rule_payload("MARK-DRY")), ("odd", &odd)],
    );
    let (output, dry) = sandbox.import(&["--dry-run"]);
    assert!(output.status.success(), "{dry}");
    assert_eq!(dry["data"]["dryRun"], true);
    assert_eq!(fs::read_dir(&sandbox.data).unwrap().count(), 0);
    let (_, real) = sandbox.import(&[]);
    assert_eq!(real["data"]["dryRun"], false);
    for part in ["strategies", "alertRules", "warnings"] {
        assert_eq!(dry["data"][part], real["data"][part], "{part}");
    }
    assert_eq!(real["data"]["alertRules"]["imported"], 1);
}

/// F14: the strategies were written before the alert file was looked at.
#[test]
fn an_import_that_fails_leaves_nothing_behind() {
    let sandbox = Sandbox::new("fails");
    sandbox.create_source(
        &[("one", "One", VALID_YAML), ("two", "Two", VALID_YAML)],
        &[("alert-1", &alert_rule_payload("MARK-FAILS"))],
    );
    let file = sandbox.alerts_file();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "{\"ver").unwrap();
    let (output, value) = sandbox.import(&[]);
    assert!(!output.status.success(), "{value}");
    assert_eq!(sandbox.strategies(), [""; 0]);
    assert_eq!(fs::read_to_string(&file).unwrap(), "{\"ver");

    // The alert file is good, but cannot be written.
    fs::remove_file(&file).unwrap();
    let blocked = sandbox.data.join("ledger.sqlite.alerts.json.tmp");
    fs::create_dir_all(&blocked).unwrap();
    let (output, value) = sandbox.import(&[]);
    assert!(!output.status.success(), "{value}");
    assert_eq!(sandbox.strategies(), [""; 0]);

    fs::remove_dir_all(&blocked).unwrap();
    let (output, value) = sandbox.import(&[]);
    assert!(output.status.success(), "{value}");
    assert_eq!(value["data"]["strategies"]["imported"], 2);
}

/// A process that ends in the middle of an import leaves some whole files, and
/// perhaps half of one under a name that no strategy has.
#[test]
fn an_import_that_was_cut_short_can_be_repeated() {
    let sandbox = Sandbox::new("short");
    sandbox.create_source(
        &[("one", "One", VALID_YAML), ("two", "Two", VALID_YAML)],
        &[("alert-1", &alert_rule_payload("MARK-SHORT"))],
    );
    let folder = sandbox.data.join("strategies");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("one.yaml"), VALID_YAML).unwrap();
    fs::write(folder.join("two.yaml.importing"), "name: Imp").unwrap();
    let (output, value) = sandbox.import(&[]);
    assert!(output.status.success(), "{value}");
    let counts = &value["data"]["strategies"];
    assert_eq!(
        (&counts["imported"], &counts["skipped"]),
        (&1.into(), &1.into())
    );
    assert_eq!(value["data"]["alertRules"]["imported"], 1);
    assert_eq!(sandbox.strategies(), ["one.yaml", "two.yaml"]);
    assert_eq!(
        fs::read_to_string(folder.join("two.yaml")).unwrap(),
        VALID_YAML
    );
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
    let alerts_file = sandbox.alerts_file();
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
    assert!(!other.alerts_file().exists());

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
