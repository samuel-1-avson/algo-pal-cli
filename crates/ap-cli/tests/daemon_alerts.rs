//! Alerts of a running daemon, and what is left to say after one is gone, through
//! the real binary.
//!
//! Desktop notifications are off in every command here. What a daemon considers an
//! alert is tested beside the code; these tests check that it reaches a person.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ap_api::ipc::{self, Endpoint, Handler, RpcError};
use serde_json::Value;

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// How long anything here may take.
const PATIENCE: Duration = Duration::from_secs(30);

/// A private installation, and the daemon a test runs in it.
struct Sandbox {
    root: PathBuf,
    daemon: Option<Child>,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-daemon-alerts-tests/{tag}-{}-{}",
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
fn an_alert_is_in_the_status_and_in_the_log() {
    let mut sandbox = Sandbox::new("status");
    sandbox.start();
    assert_eq!(
        sandbox.json(&["daemon", "status"])["data"]["alerts"],
        serde_json::json!([])
    );

    let created = sandbox.json(&["bots", "create", "alpha", "--symbol", "BTC"]);
    let id = created["data"]["bot"]["id"].as_str().unwrap().to_owned();
    assert_eq!(sandbox.json(&["bots", "start", &id])["ok"], true);
    let halted = sandbox.json(&["bots", "halt", &id, "--reason", "drill"]);
    assert_eq!(halted["ok"], true, "{halted}");

    wait_for("alert in the status", || {
        let status = sandbox.json(&["daemon", "status"]);
        status["data"]["alerts"][0]["title"] == "Bot halted"
    });
    let status = text(&sandbox.run(&["daemon", "status"]));
    for part in ["ALERT", "Bot halted", "alpha", "drill"] {
        assert!(status.contains(part), "{part}: {status}");
    }
    let log = text(&sandbox.run(&["daemon", "logs"]));
    assert!(log.contains("alert") && log.contains("alpha"), "{log}");

    // A daemon that has something to tell still works.
    let check = sandbox.run(&["daemon", "check"]);
    assert!(check.status.success(), "{}", text(&check));
    assert!(text(&check).contains("1 alert"), "{}", text(&check));
}

#[test]
fn a_daemon_that_died_is_reported_and_one_that_was_stopped_is_not() {
    let mut sandbox = Sandbox::new("died");
    sandbox.start();
    sandbox.kill();

    let check = sandbox.run(&["daemon", "check"]);
    assert_eq!(check.status.code(), Some(3), "{}", text(&check));
    for part in ["ended without being stopped", "ledger.sqlite", "UTC"] {
        assert!(text(&check).contains(part), "{part}: {}", text(&check));
    }
    // Whoever asks in another way learns it too.
    let status = text(&sandbox.run(&["daemon", "status"]));
    for part in ["no daemon owns", "ended without being stopped"] {
        assert!(status.contains(part), "{part}: {status}");
    }
    let started = text(&sandbox.run(&["daemon", "start"]));
    assert!(
        started.contains("daemon started") && started.contains("ended without being stopped"),
        "{started}"
    );

    assert!(sandbox.run(&["daemon", "stop"]).status.success());
    wait_for("end of the daemon", || {
        !sandbox.run(&["daemon", "status"]).status.success()
    });
    // It answers no more, and may still be writing that it was stopped.
    wait_for("quiet check", || {
        sandbox.run(&["daemon", "check"]).status.success()
    });
    let check = text(&sandbox.run(&["daemon", "check"]));
    assert!(check.contains("was stopped at"), "{check}");
    let started = text(&sandbox.run(&["daemon", "start"]));
    assert!(!started.contains("the last daemon"), "{started}");
    assert!(sandbox.run(&["daemon", "stop"]).status.success());
}

/// Serves `answer` as the health of a daemon on the ledger of `sandbox`.
fn scripted(sandbox: &Sandbox, answer: fn() -> Value) {
    struct Scripted(fn() -> Value);

    impl Handler for Scripted {
        fn handle(&self, _: ipc::Client, _: &str, _: Value) -> Result<Value, RpcError> {
            Ok(self.0())
        }
    }

    std::fs::create_dir_all(sandbox.root.join("data")).unwrap();
    let store = sandbox.root.join("data").join("ledger.sqlite");
    let endpoint = Endpoint::for_store(&store);
    // The thread ends with the test.
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = ipc::bind(&endpoint).unwrap();
            listener.run(Arc::new(Scripted(answer))).await
        })
    });
    wait_for("scripted daemon", || {
        ipc::is_live(&Endpoint::for_store(&store))
    });
}

#[test]
fn a_daemon_that_hangs_is_not_mistaken_for_one_that_is_gone() {
    let sandbox = Sandbox::new("frozen");
    // It answers when nobody waits any more.
    scripted(&sandbox, || {
        std::thread::sleep(ap_api::monitor::READ_LIMIT + Duration::from_secs(2));
        Value::Null
    });
    let check = sandbox.run(&["daemon", "check"]);
    assert_eq!(check.status.code(), Some(3), "{}", text(&check));
    assert!(text(&check).contains("does not answer"), "{}", text(&check));
    // Its bots may trade or not. Nobody knows, so it must not be claimed.
    assert!(!text(&check).contains("no bot trades"), "{}", text(&check));
}

/// A daemon keeps running while the program beside it is updated.
#[test]
fn a_daemon_that_knows_no_alerts_is_not_said_to_have_none() {
    let sandbox = Sandbox::new("older");
    scripted(
        &sandbox,
        || serde_json::json!({ "ok": true, "pid": 7, "pumps": 4, "events": 0 }),
    );
    for command in ["check", "status"] {
        let output = sandbox.run(&["daemon", command]);
        assert!(output.status.success(), "{}", text(&output));
        let said = text(&output);
        assert!(said.contains("pid 7"), "{said}");
        assert!(said.contains("older version"), "{command}: {said}");
        assert!(!said.contains("no alerts"), "{command}: {said}");
    }
}

#[test]
fn a_ledger_nobody_knows_about_is_not_called_fine() {
    let sandbox = Sandbox::new("unknown");
    // For instance a daemon from before the record that has just died.
    let check = sandbox.run(&["daemon", "check"]);
    assert_eq!(check.status.code(), Some(3), "{}", text(&check));
    assert!(text(&check).contains("no daemon runs"), "{}", text(&check));
}

#[test]
fn a_test_notification_says_when_notifications_are_off() {
    let sandbox = Sandbox::new("off");
    let test = sandbox.run(&["daemon", "check", "--test-notification"]);
    assert_eq!(test.status.code(), Some(1), "{}", text(&test));
    assert!(text(&test).contains("desktop = true"), "{}", text(&test));
}
