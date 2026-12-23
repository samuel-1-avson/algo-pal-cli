//! `algopal daemon health --json`: the stable monitoring view of a running
//! daemon, through the real binary.
//!
//! O-03 fixes a golden key set for the health document so monitors and the
//! operator can rely on it; new fields are additive only.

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

/// The exact top-level keys of the `daemon health` data document (sorted).
const HEALTH_KEYS: [&str; 29] = [
    "account",
    "alerts",
    "barSource",
    "books",
    "endpoint",
    "events",
    "feed",
    "feedLagS",
    "heartbeatAgeMs",
    "heartbeatAt",
    "history",
    "http429Count",
    "killSwitch",
    "lastPumpError",
    "lastPumpErrorAt",
    "ledger",
    "ok",
    "openOrders",
    "pid",
    "pumpErrors",
    "pumpFailing",
    "pumps",
    "running",
    "schemaVersion",
    "startedAt",
    "store",
    "uptimeMs",
    "version",
    "walBytes",
];

/// A private installation, and the daemon a test runs in it.
struct Sandbox {
    root: PathBuf,
    daemon: Option<Child>,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-daemon-health-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self { root, daemon: None }
    }

    /// A command with every inherited `ALGOPAL_*` variable removed.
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
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.run(&full);
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{args:?}: {error}: {}", text(&output)))
    }

    /// Starts `daemon run` as a child, so that a test can kill it.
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

    /// Ends the daemon the way a crash or a power cut does.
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
        // A daemon that `start` left behind is nobody's child.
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

#[test]
fn daemon_health_json_golden_schema_heartbeat_and_risk_fields() {
    let mut sandbox = Sandbox::new("schema");
    sandbox.start();
    // Wait for at least one pump tick so the heartbeat is real.
    wait_for("a pump tick", || {
        sandbox.json(&["daemon", "status"])["data"]["pumps"]
            .as_u64()
            .unwrap_or(0)
            > 0
    });

    let value = sandbox.json(&["daemon", "health"]);
    assert_eq!(value["schema"], "algopal.cli.v1");
    assert_eq!(value["command"], "daemon health");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["ok"], true, "{value}");
    let data = &value["data"];
    let mut keys: Vec<&str> = data
        .as_object()
        .unwrap_or_else(|| panic!("health data is not an object: {value}"))
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, HEALTH_KEYS, "golden schema drift: {data}");

    assert_eq!(data["schemaVersion"], 1);
    assert_eq!(data["ok"], true);
    assert_eq!(data["running"], true);
    assert_eq!(data["version"], env!("CARGO_PKG_VERSION"));
    assert!(data["pid"].as_u64().unwrap() > 0);
    assert!(data["endpoint"].as_str().unwrap().contains("algopal"));
    assert!(data["store"].as_str().unwrap().contains("ledger.sqlite"));
    assert_eq!(data["killSwitch"], "off");
    assert_eq!(data["openOrders"], 0);
    assert_eq!(data["alerts"], serde_json::json!([]));
    let uptime = data["uptimeMs"].as_u64().unwrap();
    let heartbeat_age = data["heartbeatAgeMs"].as_u64().unwrap();
    assert!(data["heartbeatAt"].as_i64().unwrap() > 0);
    assert!(heartbeat_age < 5_000, "stale heartbeat: {heartbeat_age}");
    assert!(uptime < 120_000, "implausible uptime: {uptime}");
    assert!(data["walBytes"].as_u64().is_some(), "{data}");
    assert!(data["pumps"].as_u64().unwrap() > 0);
    assert_eq!(data["pumpFailing"], false);
    assert_eq!(data["feed"], Value::Null);
    assert_eq!(data["books"], serde_json::json!([]));
    assert_eq!(data["feedLagS"], Value::Null);
    assert_eq!(data["history"], Value::Null);
    assert_eq!(data["lastPumpError"], Value::Null);
    assert_eq!(data["http429Count"], 0);
    assert!(data["ledger"]["appendCount"].as_u64().is_some(), "{data}");
    assert!(data["ledger"]["appendP95UpperMs"].is_number(), "{data}");
    assert!(data["ledger"]["appendMaxMs"].is_number(), "{data}");

    // The human view says the same things in words.
    let human = text(&sandbox.run(&["daemon", "health"]));
    for part in [
        "daemon running on",
        "uptime",
        "heartbeat",
        "kill switch off",
        "open orders 0",
        "alerts 0",
    ] {
        assert!(human.contains(part), "{part}: {human}");
    }
}

#[test]
fn daemon_health_json_reports_a_missing_daemon_as_an_error() {
    let sandbox = Sandbox::new("gone");
    let output = sandbox.run(&["--json", "daemon", "health"]);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["status"], "error");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no daemon owns"),
        "{value}"
    );
}
