//! `O-03` price alert rules, triggered events and webhook delivery through the
//! real binary and an isolated daemon.
//!
//! Alert rules never place orders. Webhook URLs are supplied only as secret
//! references (`env:` or `keyring:`) and are never printed, logged or written
//! into the rules file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::path::PathBuf;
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
        let child = self
            .command(&["daemon", "run"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.daemon = Some(child);
        wait_for("a daemon that answers", || {
            self.run(&["daemon", "status"]).status.success()
        });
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

    let rules_path = sandbox.data_dir().join("alerts").join("rules.json");
    let rules_file = std::fs::read_to_string(&rules_path).expect("rules.json");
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

    let events_file = sandbox.data_dir().join("alerts").join("events.json");
    let stored = std::fs::read_to_string(&events_file).expect("events.json");
    assert!(stored.contains(&id), "{stored}");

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

    let rules_file =
        std::fs::read_to_string(enabled.data_dir().join("alerts").join("rules.json")).unwrap();
    let events_file =
        std::fs::read_to_string(enabled.data_dir().join("alerts").join("events.json")).unwrap();
    assert!(!rules_file.contains(&secret), "{rules_file}");
    assert!(!events_file.contains(&secret), "{events_file}");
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
