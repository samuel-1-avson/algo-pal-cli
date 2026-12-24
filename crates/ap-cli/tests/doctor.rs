//! `algopal doctor --json`: the operations diagnostic document, through the
//! real binary.
//!
//! O-03 makes `doctor` a real diagnostic (system, ledger integrity, orphaned
//! IPC keys, live daemon health, clock skew) with a stable golden key set and
//! a no-leak guarantee for key files and environment values.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ap_api::ipc::{Client, Endpoint, McpClient};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// How long anything here may take.
const PATIENCE: Duration = Duration::from_secs(30);

/// The exact top-level keys of the `doctor` data document (sorted).
const DOCTOR_KEYS: [&str; 17] = [
    "checks",
    "clockSkewMs",
    "clockSource",
    "config",
    "daemon",
    "disk",
    "envOverrides",
    "feedLagS",
    "http429Count",
    "memory",
    "ok",
    "phase",
    "rssBytes",
    "schemaVersion",
    "store",
    "tokens",
    "version",
];

/// The check names every doctor pass reports, in order.
const CHECK_NAMES: [&str; 7] = [
    "config", "store", "disk", "memory", "tokens", "daemon", "clock",
];

/// A value that must never appear in doctor output.
const PROBE_MARKER: &str = "doctor-probe-marker";

/// Name of the valid config override that carries the marker as its value.
const PROBE_VAR: &str = "ALGOPAL_AI__PROVIDERS__OLLAMA__BASE_URL";

/// A private installation, and the daemon a test runs in it.
struct Sandbox {
    root: PathBuf,
    daemon: Option<Child>,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-doctor-tests/{tag}-{}-{}",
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
            .env(PROBE_VAR, format!("http://{PROBE_MARKER}.invalid"))
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Parses the stdout of an `--json` invocation, or panics with both streams.
    fn json_of(output: &Output) -> Value {
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("not JSON ({error}): {}", text(output)))
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        Self::json_of(&self.run(&full))
    }

    /// The ledger path this sandbox's commands resolve by default.
    fn store(&self) -> PathBuf {
        self.root.join("data").join("ledger.sqlite")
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

/// The check entry for `name`, panicking when it is missing.
fn check<'a>(data: &'a Value, name: &str) -> &'a Value {
    data["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("no check named {name}: {data}"))
}

/// The sorted key list of a JSON object.
fn keys(value: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap_or_else(|| panic!("not an object: {value}"))
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    keys
}

/// Seconds since the Unix epoch as a float.
fn unix_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

#[test]
fn doctor_json_offline_golden_schema_and_system_facts() {
    let sandbox = Sandbox::new("offline");
    let output = sandbox.run(&["--json", "doctor"]);
    assert!(output.status.success(), "{}", text(&output));
    let value = Sandbox::json_of(&output);
    assert_eq!(value["schema"], "algopal.cli.v1");
    assert_eq!(value["command"], "doctor");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["ok"], true, "{value}");
    let data = &value["data"];
    assert_eq!(keys(data), DOCTOR_KEYS, "golden schema drift: {data}");

    assert_eq!(data["schemaVersion"], 1);
    assert_eq!(data["ok"], true, "{data}");
    assert_eq!(data["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(data["phase"], 5);

    // Configuration resolves in a fresh sandbox and is valid.
    let config = &data["config"];
    assert!(
        config["path"].as_str().unwrap().ends_with("config.toml"),
        "{config}"
    );
    assert_eq!(config["valid"], true);
    assert_eq!(config["error"], Value::Null);
    assert_eq!(check(data, "config")["status"], "ok");

    // No ledger yet: reported honestly, not an error.
    let store = &data["store"];
    assert!(
        store["path"].as_str().unwrap().ends_with("ledger.sqlite"),
        "{store}"
    );
    assert_eq!(store["exists"], false);
    assert_eq!(store["databaseBytes"], 0);
    assert_eq!(store["walBytes"], 0);
    assert_eq!(store["schemaVersion"], Value::Null);
    assert_eq!(store["chainChecked"], Value::Null);
    assert_eq!(store["chainIntact"], Value::Null);
    assert_eq!(check(data, "store")["status"], "ok");

    // Real system facts from this host.
    let free = data["disk"]["freeBytes"].as_u64().unwrap();
    let total = data["disk"]["totalBytes"].as_u64().unwrap();
    assert!(free > 0 && total >= free, "{data}");
    let available = data["memory"]["availableBytes"].as_u64().unwrap();
    let memory_total = data["memory"]["totalBytes"].as_u64().unwrap();
    assert!(available > 0 && memory_total >= available, "{data}");
    assert!(data["rssBytes"].as_u64().unwrap() > 0, "{data}");

    // Offline by default: no clock probe, no daemon, no rate limiting.
    assert_eq!(data["clockSkewMs"], Value::Null);
    assert_eq!(data["clockSource"], "offline");
    assert_eq!(data["daemon"], Value::Null);
    assert_eq!(data["feedLagS"], Value::Null);
    assert_eq!(data["http429Count"], 0);

    // Orphaned IPC keys are reported by count, with a bounded path sample.
    let tokens = &data["tokens"];
    assert!(tokens["orphaned"].as_array().is_some(), "{tokens}");
    let orphaned_count = tokens["orphanedCount"].as_u64().unwrap();
    assert!(
        orphaned_count >= tokens["orphaned"].as_array().unwrap().len() as u64,
        "{tokens}"
    );
    assert!(
        tokens["orphaned"].as_array().unwrap().len() <= 8,
        "{tokens}"
    );
    assert_eq!(tokens["removed"], 0, "{tokens}");

    // Environment overrides show names only, never values.
    let names = data["envOverrides"].as_array().unwrap();
    assert!(names.iter().any(|name| name == PROBE_VAR), "{names:?}");
    assert!(
        names.iter().any(|name| name == "ALGOPAL_DATA_DIR"),
        "{names:?}"
    );

    // Every check is present, ordered, and none failed.
    let names: Vec<&str> = data["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, CHECK_NAMES, "{data}");
    for entry in data["checks"].as_array().unwrap() {
        let status = entry["status"].as_str().unwrap();
        assert!(matches!(status, "ok" | "warn"), "{entry}");
        assert!(
            entry["detail"].as_str().is_some_and(|d| !d.is_empty()),
            "{entry}"
        );
    }
    assert_eq!(check(data, "memory")["status"], "ok");
    assert_eq!(check(data, "clock")["status"], "ok");

    // Nothing sensitive leaks into either output form.
    let human = sandbox.run(&["doctor"]);
    let stdout = String::from_utf8_lossy(&human.stdout).to_string();
    assert!(!stdout.contains(PROBE_MARKER), "{stdout}");
    assert!(!text(&output).contains(PROBE_MARKER));
    for part in ["algopal doctor", "config", "store", "daemon", "clock"] {
        assert!(stdout.contains(part), "{part}: {stdout}");
    }
    assert!(stdout.contains("everything checked is healthy"), "{stdout}");
}

#[test]
#[allow(clippy::too_many_lines)]
fn doctor_json_reports_a_live_daemon_then_orphaned_keys_after_a_crash() {
    let mut sandbox = Sandbox::new("live");
    let granted = sandbox.json(&["mcp", "clients", "grant", "hermes"]);
    let hermes = McpClient {
        name: "hermes".parse().unwrap(),
        id: granted["data"]["client"]["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap(),
    };
    sandbox.start();
    wait_for("a pump tick", || {
        sandbox.json(&["daemon", "status"])["data"]["pumps"]
            .as_u64()
            .unwrap_or(0)
            > 0
    });
    let pid = sandbox.daemon.as_ref().unwrap().id();

    // The daemon wrote its IPC key files; the doctor must never echo them.
    let endpoint = Endpoint::for_store(&sandbox.store());
    let app_key = endpoint.token_path_for(Client::App);
    let shared_key = endpoint.token_path_for(Client::CommandLine);
    let mcp_key = endpoint.token_path_for(Client::Mcp(hermes));
    let app_key_text = std::fs::read_to_string(&app_key).unwrap();
    let shared_key_text = std::fs::read_to_string(&shared_key).unwrap();
    assert!(app_key_text.len() > 8, "{app_key_text:?}");
    assert!(shared_key_text.len() > 8, "{shared_key_text:?}");

    let output = sandbox.run(&["--json", "doctor"]);
    assert!(output.status.success(), "{}", text(&output));
    let rendered = text(&output);
    for needle in [PROBE_MARKER, &app_key_text, &shared_key_text] {
        assert!(!rendered.contains(needle), "doctor leaked: {rendered}");
    }
    let value = Sandbox::json_of(&output);
    let data = &value["data"];
    let human = text(&sandbox.run(&["doctor"]));
    for needle in [PROBE_MARKER, &app_key_text, &shared_key_text] {
        assert!(!human.contains(needle), "doctor leaked: {human}");
    }

    // The live ledger is verified: schema v3 and an intact hash chain.
    let store = &data["store"];
    assert_eq!(store["exists"], true, "{store}");
    assert!(store["databaseBytes"].as_u64().unwrap() > 0, "{store}");
    assert_eq!(store["schemaVersion"], 3, "{store}");
    assert!(store["chainChecked"].as_u64().is_some(), "{store}");
    assert_eq!(store["chainIntact"], true, "{store}");
    assert_eq!(check(data, "store")["status"], "ok");
    assert!(
        check(data, "store")["detail"]
            .as_str()
            .unwrap()
            .contains("ledger intact"),
        "{data}"
    );

    // The daemon view names the running process and its risk state.
    let daemon = &data["daemon"];
    assert!(daemon.is_object(), "{data}");
    assert_eq!(daemon["pid"], pid, "{daemon}");
    assert_eq!(daemon["killSwitch"], "off");
    assert_eq!(daemon["openOrders"], 0);
    assert_eq!(daemon["http429Count"], 0);
    assert_eq!(daemon["feedLagS"], Value::Null);
    assert!(daemon["uptimeMs"].as_u64().unwrap() < 120_000, "{daemon}");
    assert!(
        daemon["heartbeatAgeMs"].as_u64().unwrap() < 5_000,
        "{daemon}"
    );
    assert!(daemon["rssBytes"].as_u64().unwrap() > 0, "{daemon}");
    assert!(daemon["pumps"].as_u64().unwrap() > 0, "{daemon}");
    assert_eq!(check(data, "daemon")["status"], "ok");

    // Key cleanup never touches a live daemon's key files.
    let tokens = &data["tokens"];
    assert!(tokens["orphanedCount"].as_u64().is_some(), "{tokens}");
    assert_eq!(tokens["removed"], 0, "{tokens}");
    assert!(
        tokens["orphaned"].as_array().unwrap().len() <= 8,
        "{tokens}"
    );
    let _ = sandbox.json(&["doctor", "--clean-tokens"]);
    assert!(
        app_key.exists(),
        "--clean-tokens removed a live daemon's key"
    );
    assert!(shared_key.exists(), "--clean-tokens removed the shared key");
    assert!(mcp_key.exists(), "--clean-tokens removed a live MCP key");
    assert_eq!(data["feedLagS"], Value::Null);
    assert_eq!(data["http429Count"], 0);

    // A killed daemon leaves its key files behind; the doctor calls them out.
    sandbox.kill();
    wait_for("the daemon to disappear", || {
        !sandbox.run(&["daemon", "status"]).status.success()
    });
    let after = sandbox.json(&["doctor"]);
    let after_data = &after["data"];
    assert_eq!(after_data["daemon"], Value::Null, "{after_data}");
    let before_count = after_data["tokens"]["orphanedCount"].as_u64().unwrap();
    assert!(before_count >= 2, "the app's and hermes's: {after_data}");
    assert_eq!(check(after_data, "tokens")["status"], "warn");
    assert_eq!(check(after_data, "daemon")["status"], "ok");

    // `--clean-tokens` removes dead key files and reports how many.
    let cleaned = sandbox.json(&["doctor", "--clean-tokens"]);
    let cleaned_data = &cleaned["data"];
    assert!(
        cleaned_data["tokens"]["removed"].as_u64().unwrap() >= 1,
        "{cleaned_data}"
    );
    assert!(!app_key.exists(), "--clean-tokens left the dead key behind");
    assert!(!mcp_key.exists(), "--clean-tokens left the MCP key behind");
    assert!(
        shared_key.exists(),
        "the shared key file must survive cleanup"
    );
    let after_clean = sandbox.json(&["doctor"]);
    assert_eq!(
        after_clean["data"]["tokens"]["orphanedCount"], 0,
        "{after_clean}"
    );
    assert_eq!(check(&after_clean["data"], "tokens")["status"], "ok");

    // Leave the runtime directory as clean as the test found it.
    let _ = std::fs::remove_file(&shared_key);
}

#[test]
fn doctor_online_compares_the_clock_with_the_time_url() {
    let sandbox = Sandbox::new("online");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (output, url) = runtime.block_on(async {
        let server = MockServer::start().await;
        // The exchange clock is two seconds behind this host.
        let epoch = unix_secs() - 2.0;
        Mock::given(method("GET"))
            .and(path("/time"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "iso": "2026-12-16T00:00:00.000Z", "epoch": epoch })),
            )
            .mount(&server)
            .await;
        let url = format!("{}/time", server.uri());
        let run = {
            let args = ["--json", "doctor", "--online", "--time-url", url.as_str()];
            let mut command = sandbox.command(&args);
            tokio::task::spawn_blocking(move || command.output().unwrap())
                .await
                .unwrap()
        };
        (run, url)
    });
    assert!(output.status.success(), "{}", text(&output));
    let value = Sandbox::json_of(&output);
    let data = &value["data"];

    assert_eq!(data["clockSource"], url, "{data}");
    let skew = data["clockSkewMs"].as_i64().unwrap();
    assert!(
        (1_500..8_000).contains(&skew),
        "skew {skew} ms, expected ~2000: {data}"
    );
    assert_eq!(check(data, "clock")["status"], "ok");
    assert!(
        check(data, "clock")["detail"]
            .as_str()
            .unwrap()
            .contains(&url),
        "{data}"
    );
}

/// The documents name the ledger as `./practice.sqlite`. The check must not be
/// skipped for that.
#[test]
fn doctor_reads_the_free_space_for_a_ledger_named_from_the_current_folder() {
    let sandbox = Sandbox::new("relative");
    for store in [
        "practice.sqlite",
        "./practice.sqlite",
        "new/practice.sqlite",
    ] {
        let output = sandbox
            .command(&["--json", "doctor", "--store", store])
            .current_dir(&sandbox.root)
            .output()
            .unwrap();
        let data = &Sandbox::json_of(&output)["data"];
        assert!(
            data["disk"]["freeBytes"]
                .as_u64()
                .is_some_and(|free| free > 0),
            "{store}: {data}"
        );
    }
}

#[test]
fn doctor_time_url_requires_online() {
    let sandbox = Sandbox::new("requires");
    let output = sandbox.run(&["doctor", "--time-url", "http://127.0.0.1:9/time"]);
    assert!(!output.status.success(), "{}", text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--online"), "{stderr}");
}

#[test]
fn doctor_json_reports_an_invalid_config_without_crashing() {
    let sandbox = Sandbox::new("bad-config");
    std::fs::create_dir_all(sandbox.root.join("config")).unwrap();
    std::fs::write(
        sandbox.root.join("config").join("config.toml"),
        "this is [not toml",
    )
    .unwrap();
    let output = sandbox.run(&["--json", "doctor"]);
    assert!(output.status.success(), "{}", text(&output));
    let value = Sandbox::json_of(&output);
    let data = &value["data"];
    assert_eq!(data["ok"], false, "{data}");
    assert_eq!(data["config"]["valid"], false, "{data}");
    assert!(data["config"]["error"].as_str().is_some(), "{data}");
    assert_eq!(check(data, "config")["status"], "fail");
    assert!(data["disk"]["freeBytes"].as_u64().unwrap() > 0);
    assert!(data["rssBytes"].as_u64().unwrap() > 0);

    let human = text(&sandbox.run(&["doctor"]));
    assert!(human.contains("fail config"), "{human}");
    assert!(human.contains("failed"), "{human}");
}
