//! `O-03` price alert rules, triggered events and webhook delivery through the
//! real binary and an isolated daemon.
//!
//! Alert rules never place orders. Webhook URLs are supplied only as secret
//! references (`env:` or `keyring:`) and are never printed, logged or written
//! into the rules file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// How long anything here may take.
const PATIENCE: Duration = Duration::from_secs(30);

/// A private installation, with optional environment additions.
struct Sandbox {
    root: PathBuf,
    extra_env: Vec<(&'static str, String)>,
    daemon: Option<Child>,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        Self::with_env(tag, Vec::new())
    }

    fn with_env(tag: &str, extra_env: Vec<(&'static str, String)>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-alerts-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self {
            root,
            extra_env,
            daemon: None,
        }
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
            .envs(self.extra_env.iter().map(|(k, v)| (*k, v.as_str())))
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn json_of(output: &Output) -> Value {
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("not JSON ({error}): {}", text(output)))
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        Self::json_of(&self.run(&full))
    }

    fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    /// Starts `daemon run` as a child and waits until it answers.
    fn start(&mut self) {
        self.start_on("ledger.sqlite");
    }

    /// The same for the ledger with this name in the data directory.
    fn start_on(&mut self, ledger: &str) {
        let store = self.store(ledger);
        let child = self
            .command(&["daemon", "run", "--store", &store])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.daemon = Some(child);
        wait_for("a daemon that answers", || {
            self.run(&["daemon", "status", "--store", &store])
                .status
                .success()
        });
    }

    /// The path of the ledger with this name in the data directory.
    fn store(&self, ledger: &str) -> String {
        let path = self.data_dir().join(ledger);
        path.to_str().unwrap().to_owned()
    }

    /// The file with the alert rules and events of the ledger with this name.
    fn alert_file(&self, ledger: &str) -> PathBuf {
        self.data_dir().join(format!("{ledger}.alerts.json"))
    }

    /// The rules of the ledger with this name, as `alerts list` shows them.
    fn rules(&self, ledger: &str) -> Vec<Value> {
        let listed = self.json(&["alerts", "list", "--store", &self.store(ledger)]);
        listed["data"]["rules"].as_array().unwrap().clone()
    }

    /// Adds a rule on `BTC/USD` above `price` to the ledger with this name.
    fn add(&self, ledger: &str, price: &str) -> String {
        let store = self.store(ledger);
        let args = ["alerts", "add", "BTC", "price_above", price];
        let added = self.json(&[&args[..], &["--store", &store]].concat());
        added["data"]["rule"]["id"].as_str().unwrap().to_owned()
    }

    fn kill(&mut self) {
        if let Some(mut child) = self.daemon.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        self.kill();
        let _ = self.command(&["daemon", "stop"]).output();
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::fs::remove_dir_all(&self.root).is_err() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Waits until `check` holds, or panics saying what was waited for.
fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !check() {
        assert!(Instant::now() < deadline, "no {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Stdout and stderr of a finished command.
fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn events(sandbox: &Sandbox) -> Vec<Value> {
    sandbox.json(&["alerts", "events"])["data"]["events"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// A Discord-style public webhook destination, built in pieces so no literal
/// credential-shaped URL lives in the test source.
fn public_discord_hook() -> String {
    ["https://", "discord.com", "/api/webhooks/", "1", "/tok"].concat()
}

/// Asserts that an `alerts` invocation fails without writing JSON.
fn assert_alert_cli_rejects(sandbox: &Sandbox, args: &[&str]) {
    let failed = sandbox.run(args);
    assert!(
        !failed.status.success(),
        "accepted {args:?}: {}",
        text(&failed)
    );
    assert!(
        failed.stdout.is_empty(),
        "wrote JSON on error: {}",
        text(&failed)
    );
}

#[test]
fn alerts_cli_roundtrip_validates_and_never_prints_webhooks() {
    let sandbox = Sandbox::new("roundtrip");
    let added = sandbox.run(&[
        "--json",
        "alerts",
        "add",
        "BTC",
        "price_above",
        "65000",
        "--severity",
        "warn",
        "--cooldown",
        "5",
        "--webhook-ref",
        "env:AP_ALERT_WEBHOOK",
    ]);
    assert!(added.status.success(), "{}", text(&added));
    let value = Sandbox::json_of(&added);
    let rule = &value["data"]["rule"];
    let id = rule["id"].as_str().expect("rule id").to_owned();
    assert_eq!(rule["symbol"], "BTC/USD");
    assert_eq!(rule["condition"], "PRICE_ABOVE");
    assert_eq!(rule["threshold"], "65000");
    assert_eq!(rule["severity"], "WARN");
    assert_eq!(rule["cooldownSec"], 30, "cooldown clamps to the minimum");
    assert_eq!(rule["enabled"], true);
    assert_eq!(rule["triggerCount"], 0);
    assert_eq!(rule["webhookConfigured"], true);
    assert!(rule.get("webhookUrl").is_none(), "URL surfaced: {rule}");
    let output_text = text(&added);
    assert!(!output_text.contains("webhookUrl"), "{output_text}");
    assert!(!output_text.contains("https://"), "{output_text}");

    let rules_file = std::fs::read_to_string(sandbox.alert_file("ledger.sqlite")).unwrap();
    assert!(rules_file.contains("env:AP_ALERT_WEBHOOK"));
    assert!(!rules_file.contains("webhookUrl"), "{rules_file}");

    let listed = sandbox.json(&["alerts", "list"]);
    let rules = listed["data"]["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["id"], id.as_str());
    assert!(rules[0].get("webhookUrl").is_none());

    let disabled = sandbox.run(&["--json", "alerts", "disable", &id]);
    assert!(disabled.status.success(), "{}", text(&disabled));
    assert_eq!(
        Sandbox::json_of(&disabled)["data"]["rule"]["enabled"],
        false
    );
    let enabled = sandbox.run(&["--json", "alerts", "enable", &id]);
    assert!(enabled.status.success(), "{}", text(&enabled));
    assert_eq!(Sandbox::json_of(&enabled)["data"]["rule"]["enabled"], true);

    // Conditions, thresholds, severities and secret references are validated.
    let inline_hook = public_discord_hook();
    for args in [
        vec!["alerts", "add", "BTC", "price_cross", "65000"],
        vec!["alerts", "add", "BTC", "price_above", "-5"],
        vec!["alerts", "add", "BTC", "rsi_above", "101"],
        vec![
            "alerts",
            "add",
            "BTC",
            "price_above",
            "65000",
            "--severity",
            "loud",
        ],
        vec![
            "alerts",
            "add",
            "BTC",
            "price_above",
            "65000",
            "--webhook-ref",
            inline_hook.as_str(),
        ],
        vec!["alerts", "add", "NOT/A/SYMBOL", "price_above", "65000"],
    ] {
        assert_alert_cli_rejects(&sandbox, &args);
    }
    assert_eq!(
        sandbox.json(&["alerts", "list"])["data"]["rules"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let removed = sandbox.run(&["--json", "alerts", "remove", &id]);
    assert!(removed.status.success(), "{}", text(&removed));
    assert!(
        sandbox.json(&["alerts", "list"])["data"]["rules"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let missing = sandbox.run(&["alerts", "remove", &id]);
    assert!(!missing.status.success());
}

#[test]
fn daemon_triggers_price_alert_once_respects_cooldown_and_reports_health() {
    let mut sandbox = Sandbox::new("daemon-trigger");
    sandbox.start();

    let added = sandbox.run(&[
        "--json",
        "alerts",
        "add",
        "BTC/USD",
        "price_above",
        "65000",
        "--severity",
        "warn",
    ]);
    assert!(added.status.success(), "{}", text(&added));
    let id = Sandbox::json_of(&added)["data"]["rule"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let below = sandbox.run(&["mark", "set", "BTC/USD", "64000"]);
    assert!(below.status.success(), "{}", text(&below));
    std::thread::sleep(Duration::from_millis(2600));
    assert!(events(&sandbox).is_empty(), "fired below the threshold");

    let above = sandbox.run(&["mark", "set", "BTC/USD", "66000"]);
    assert!(above.status.success(), "{}", text(&above));
    wait_for("the price alert to trigger", || {
        !events(&sandbox).is_empty()
    });

    let fired = events(&sandbox);
    assert_eq!(fired.len(), 1, "{fired:?}");
    let event = &fired[0];
    assert_eq!(event["ruleId"], id.as_str());
    assert_eq!(event["symbol"], "BTC/USD");
    assert_eq!(event["condition"], "PRICE_ABOVE");
    assert_eq!(event["severity"], "WARN");
    assert_eq!(event["threshold"], "65000");
    assert_eq!(event["observedValue"], 66000.0);
    assert!(
        event["message"]
            .as_str()
            .unwrap()
            .contains("BTC/USD PRICE ABOVE 65000 (observed 66000.0000)")
    );
    assert!(event["triggeredAt"].as_i64().unwrap() > 1_700_000_000_000);
    assert!(event.get("webhookStatus").is_none(), "{event}");

    let stored = std::fs::read(sandbox.alert_file("ledger.sqlite")).unwrap();
    let stored: Value = serde_json::from_slice(&stored).unwrap();
    assert_eq!(stored["events"][0]["ruleId"], id.as_str(), "{stored}");

    let listed = sandbox.json(&["alerts", "list"]);
    let rule = &listed["data"]["rules"][0];
    assert_eq!(rule["triggerCount"], 1, "{rule}");
    assert!(rule["lastTriggeredAt"].as_i64().unwrap() > 0, "{rule}");

    let health = sandbox.json(&["daemon", "health"]);
    let alerts = health["data"]["alerts"].as_array().unwrap();
    assert!(
        alerts.iter().any(|alert| alert["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("price-alert:"))),
        "trigger missing from daemon health: {alerts:?}"
    );

    // Still above the threshold inside the 300 s cooldown: no second event.
    let higher = sandbox.run(&["mark", "set", "BTC/USD", "67000"]);
    assert!(higher.status.success(), "{}", text(&higher));
    std::thread::sleep(Duration::from_millis(2600));
    assert_eq!(
        events(&sandbox).len(),
        1,
        "cooldown did not suppress repeat"
    );
}

/// F14: a daemon used to fire the rules of every ledger in its folder.
#[test]
fn ledgers_in_one_folder_have_their_own_alerts() {
    let mut sandbox = Sandbox::new("siblings");
    let id = sandbox.add("first.sqlite", "65000");
    assert!(sandbox.rules("second.sqlite").is_empty());

    sandbox.start_on("second.sqlite");
    let second = sandbox.store("second.sqlite");
    let own = sandbox.add("second.sqlite", "60000");
    let mark = sandbox.run(&["mark", "set", "BTC/USD", "66000", "--store", &second]);
    assert!(mark.status.success(), "{}", text(&mark));
    wait_for("the second ledger's own alert", || {
        sandbox.rules("second.sqlite")[0]["triggerCount"] == 1
    });
    let told = sandbox.json(&["alerts", "events", "--store", &second]);
    let told = told["data"]["events"].as_array().unwrap();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["ruleId"], own.as_str());
    let first = sandbox.rules("first.sqlite");
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0]["id"], id.as_str());
    assert_eq!(first[0]["triggerCount"], 0);
}

/// F14: each command read the whole list, changed it and wrote it back, so two of
/// them at once kept only one of the changes.
#[test]
fn rules_added_at_the_same_time_are_all_kept() {
    let sandbox = Sandbox::new("together");
    let prices: Vec<String> = (1..=16).map(|price| price.to_string()).collect();
    let started: Vec<Child> = prices
        .iter()
        .map(|price| {
            sandbox
                .command(&["alerts", "add", "BTC", "price_above", price])
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut command in started {
        assert!(command.wait().unwrap().success());
    }
    let rules = sandbox.rules("ledger.sqlite");
    let mut kept: Vec<&str> = rules
        .iter()
        .map(|rule| rule["threshold"].as_str().unwrap())
        .collect();
    kept.sort_unstable_by_key(|price| price.parse::<u32>().unwrap());
    assert_eq!(kept, prices);
}

/// The names in a folder, sorted.
fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// F14: earlier builds had one `alerts` folder for all ledgers beside it.
#[test]
fn shared_alert_files_go_to_the_first_ledger_that_changes_them() {
    const RULE: &str = "01KCQ2M5T8ZV6H1Y9B3N4P7QRS";
    let sandbox = Sandbox::new("adopt");
    let shared = sandbox.data_dir().join("alerts");
    std::fs::create_dir_all(&shared).unwrap();
    let rules = format!(
        r#"[{{"id":"{RULE}","symbol":"BTC/USD","condition":"PRICE_ABOVE","threshold":"65000",
            "severity":"WARN","cooldownSec":300,"webhookRef":"env:AP_ALERT_WEBHOOK","enabled":true,
            "lastTriggeredAt":1766000000000,"triggerCount":1,"createdAt":1765000000000}}]"#
    );
    let events = format!(
        r#"[{{"id":"AEV-1","ruleId":"{RULE}","symbol":"BTC/USD","condition":"PRICE_ABOVE",
            "severity":"WARN","threshold":"65000","observedValue":66000.0,
            "message":"BTC/USD PRICE ABOVE 65000 (observed 66000.0000)",
            "triggeredAt":1766000000000,"webhookStatus":"SENT_204"}}]"#
    );
    std::fs::write(shared.join("rules.json"), rules).unwrap();
    std::fs::write(shared.join("events.json"), events).unwrap();

    // Looking at them moves nothing: the ledger can be an archive.
    for ledger in ["first.sqlite", "second.sqlite"] {
        assert_eq!(sandbox.rules(ledger)[0]["id"], RULE);
    }
    assert_eq!(names(&sandbox.data_dir()), ["alerts"]);
    assert_eq!(names(&shared), ["events.json", "rules.json"]);

    let first = sandbox.store("first.sqlite");
    let changed = sandbox.run(&["alerts", "disable", RULE, "--store", &first]);
    assert!(changed.status.success(), "{}", text(&changed));
    assert!(text(&changed).contains("moved"), "{}", text(&changed));
    assert!(sandbox.rules("second.sqlite").is_empty());
    let rules = sandbox.rules("first.sqlite");
    assert_eq!(rules.len(), 1, "{rules:?}");
    assert_eq!(rules[0]["enabled"], false);
    assert_eq!(rules[0]["triggerCount"], 1);
    assert_eq!(rules[0]["webhookConfigured"], true);
    let told = sandbox.json(&["alerts", "events", "--store", &first]);
    assert_eq!(told["data"]["events"][0]["webhookStatus"], "SENT_204");
    // The old files stay, under a name that says where their content is now.
    assert_eq!(
        names(&shared),
        ["events.json", "rules.json"]
            .map(|name| format!("{name}.moved-to.first.sqlite.alerts.json"))
    );
}

/// F14: the daemon only wrote this to its log, so no alert came and nobody knew.
#[test]
fn alerts_that_cannot_be_read_are_an_alert_themselves() {
    const BROKEN: &str = "{\"version\": 1, \"ru";
    let mut sandbox = Sandbox::new("unreadable");
    let file = sandbox.alert_file("ledger.sqlite");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, BROKEN).unwrap();
    let refused = sandbox.run(&["alerts", "add", "BTC", "price_above", "65000"]);
    assert!(!refused.status.success());
    let name = file.file_name().unwrap().to_str().unwrap();
    assert!(text(&refused).contains(name), "{}", text(&refused));

    sandbox.start();
    wait_for("an alert about the alerts", || {
        let health = sandbox.json(&["daemon", "health"]);
        let alerts = health["data"]["alerts"].as_array().unwrap();
        alerts.iter().any(|alert| {
            alert["id"] == "price_alerts" && alert["message"].as_str().unwrap().contains(name)
        })
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), BROKEN);
}

#[test]
fn webhook_delivery_is_disabled_by_default_and_ssrf_blocked_when_enabled() {
    // Default config: a configured ref records DISABLED, never sends.
    let mut disabled = Sandbox::with_env(
        "webhook-disabled",
        vec![("AP_ALERT_WEBHOOK", public_discord_hook())],
    );
    disabled.start();
    let added = disabled.run(&[
        "--json",
        "alerts",
        "add",
        "BTC/USD",
        "price_above",
        "100",
        "--webhook-ref",
        "env:AP_ALERT_WEBHOOK",
    ]);
    assert!(added.status.success(), "{}", text(&added));
    let mark = disabled.run(&["mark", "set", "BTC/USD", "150"]);
    assert!(mark.status.success(), "{}", text(&mark));
    wait_for("a DISABLED event", || {
        events(&disabled)
            .first()
            .is_some_and(|event| event["webhookStatus"] == "DISABLED")
    });

    // Enabled config with a loopback URL: the allowlist refuses it before any
    // request is made, and neither files nor logs contain the URL.
    let secret = ["http://", "127.0.0.1:9", "/private-hook"].concat();
    let mut enabled = Sandbox::with_env(
        "webhook-ssrf",
        vec![
            ("ALGOPAL_ALERTS__WEBHOOKS_ENABLED", "true".to_owned()),
            ("AP_ALERT_WEBHOOK", secret.clone()),
        ],
    );
    enabled.start();
    let added = enabled.run(&[
        "--json",
        "alerts",
        "add",
        "BTC/USD",
        "price_above",
        "100",
        "--webhook-ref",
        "env:AP_ALERT_WEBHOOK",
    ]);
    assert!(added.status.success(), "{}", text(&added));
    let mark = enabled.run(&["mark", "set", "BTC/USD", "150"]);
    assert!(mark.status.success(), "{}", text(&mark));
    wait_for("a BLOCKED_INVALID_HOST event", || {
        events(&enabled)
            .first()
            .is_some_and(|event| event["webhookStatus"] == "BLOCKED_INVALID_HOST")
    });

    let file = std::fs::read_to_string(enabled.alert_file("ledger.sqlite")).unwrap();
    assert!(file.contains("BLOCKED_INVALID_HOST"), "{file}");
    assert!(!file.contains(&secret), "{file}");
    let logs = enabled.root.join("logs");
    if let Ok(entries) = std::fs::read_dir(&logs) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(body) = std::fs::read_to_string(&path) {
                assert!(!body.contains(&secret), "secret URL leaked in {path:?}");
            }
        }
    }

    // Enabled config, missing environment variable: no request, clear status.
    let mut missing = Sandbox::with_env(
        "webhook-missing",
        vec![("ALGOPAL_ALERTS__WEBHOOKS_ENABLED", "true".to_owned())],
    );
    missing.start();
    let added = missing.run(&[
        "--json",
        "alerts",
        "add",
        "BTC/USD",
        "price_above",
        "100",
        "--webhook-ref",
        "env:AP_ALERT_NOT_SET",
    ]);
    assert!(added.status.success(), "{}", text(&added));
    let mark = missing.run(&["mark", "set", "BTC/USD", "150"]);
    assert!(mark.status.success(), "{}", text(&mark));
    wait_for("a SECRET_UNAVAILABLE event", || {
        events(&missing)
            .first()
            .is_some_and(|event| event["webhookStatus"] == "SECRET_UNAVAILABLE")
    });
}
