//! End-to-end tests of the daemon (P5b). A real `algopal daemon run` child owns a
//! temporary ledger, the CLI commands are routed to it, and a `SIGKILL` loses no
//! event the daemon had acknowledged.
//!
//! Every test runs the real binary with `ALGOPAL_*_DIR` pointed at a private
//! temporary directory, so the suite never touches the operator's ledger.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::ffi::OsString;
use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// How long a daemon may take to bind its endpoint and open its ledger.
const READY_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a routed order may take to fill once the venue pumps.
const FILL_TIMEOUT: Duration = Duration::from_secs(20);

/// A temporary data directory with one ledger and a hermetic configuration.
struct Sandbox {
    root: PathBuf,
    store: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-daemon-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        Self {
            store: root.join("data").join("ledger.sqlite"),
            root,
        }
    }

    /// The ledger path as a CLI argument.
    fn store_arg(&self) -> &str {
        self.store.to_str().unwrap()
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
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Run with `--json` first and parse the one envelope.
    fn json(&self, args: &[&str]) -> (Output, Value) {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.run(&full);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let value = serde_json::from_str(stdout.trim()).unwrap_or_else(|error| {
            panic!(
                "stdout is not one JSON object ({error}): {stdout}\n{}",
                text(&output)
            )
        });
        (output, value)
    }

    /// Start `daemon run` on this ledger and wait until it answers `daemon status`.
    fn start_daemon(&self) -> Daemon {
        let log = File::create(self.root.join("daemon.log")).unwrap();
        let errors = log.try_clone().unwrap();
        let mut command = self.command(&["daemon", "run", "--store", self.store_arg()]);
        command.stdout(log).stderr(errors).stdin(Stdio::null());
        let child = command.spawn().unwrap();
        let daemon = Daemon { child: Some(child) };
        let ready = wait_until(READY_TIMEOUT, || {
            self.run(&["daemon", "status", "--store", self.store_arg()])
                .status
                .success()
        });
        assert!(
            ready,
            "the daemon never answered `daemon status`; its log:\n{}",
            self.daemon_log()
        );
        daemon
    }

    fn daemon_log(&self) -> String {
        std::fs::read_to_string(self.root.join("daemon.log")).unwrap_or_default()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A running `algopal daemon run`, killed when it is dropped.
struct Daemon {
    child: Option<Child>,
}

impl Daemon {
    /// Kill the daemon the way a crash does: it gets no chance to clean up.
    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Poll `check` until it returns true or `timeout` passes.
fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if check() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Stdout and stderr of a finished command, for assertion messages.
fn text(output: &Output) -> String {
    format!(
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn a_routed_order_fills_through_the_daemon() {
    let sandbox = Sandbox::new("fill");
    let store = sandbox.store_arg();
    let mut daemon = sandbox.start_daemon();

    let (output, mark) = sandbox.json(&["mark", "set", "BTC", "60000", "--store", store]);
    assert!(
        output.status.success(),
        "mark set failed: {}",
        text(&output)
    );
    assert_eq!(mark["data"]["price"], "60000", "{mark}");

    let (output, preview) =
        sandbox.json(&["order", "preview", "BTC", "buy", "0.001", "--store", store]);
    assert!(output.status.success(), "preview failed: {}", text(&output));
    assert_eq!(preview["data"]["approved"], true, "{preview}");
    let intent = preview["data"]["intentId"].as_str().unwrap().to_owned();

    let (output, confirm) = sandbox.json(&["order", "confirm", &intent, "--store", store]);
    assert!(output.status.success(), "confirm failed: {}", text(&output));
    assert_eq!(confirm["data"]["outcome"], "submitted", "{confirm}");

    let filled = wait_until(FILL_TIMEOUT, || {
        let (_, tail) = sandbox.json(&["audit", "tail", "--store", store]);
        tail.to_string().contains("ORDER_FILLED")
    });
    assert!(
        filled,
        "the daemon never filled the order; its log:\n{}",
        sandbox.daemon_log()
    );

    let (output, verify) = sandbox.json(&["audit", "verify", "--store", store]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(verify["data"]["intact"], true, "{verify}");
    daemon.kill();
}

#[test]
fn a_direct_write_is_refused_while_the_daemon_owns_the_store() {
    let sandbox = Sandbox::new("refuse");
    let store = sandbox.store_arg();
    let _daemon = sandbox.start_daemon();

    let output = sandbox.run(&["kill", "halt", "--store", store]);
    let combined = text(&output);
    assert!(
        !output.status.success(),
        "a direct write must not succeed while a daemon owns the store: {combined}"
    );
    assert!(
        combined.contains("owns"),
        "the refusal should name the daemon: {combined}"
    );
}

#[test]
fn a_sigkilled_daemon_loses_no_acknowledged_mark() {
    let sandbox = Sandbox::new("restart");
    let store = sandbox.store_arg();
    let mut first = sandbox.start_daemon();

    let (output, mark) = sandbox.json(&["mark", "set", "BTC", "60000", "--store", store]);
    assert!(output.status.success(), "{}", text(&output));
    let acknowledged_seq = mark["data"]["seq"].clone();

    first.kill();
    let (output, verify) = sandbox.json(&["audit", "verify", "--store", store]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(verify["data"]["intact"], true, "{verify}");
    assert_eq!(verify["data"]["head"]["seq"], acknowledged_seq, "{verify}");

    // With no daemon live, the CLI writes to the store directly again.
    let (output, direct) = sandbox.json(&["mark", "set", "BTC", "61000", "--store", store]);
    assert!(
        output.status.success(),
        "a direct write after the daemon died must succeed: {}",
        text(&output)
    );
    assert_eq!(
        direct["data"]["seq"],
        acknowledged_seq.as_u64().unwrap() + 1,
        "{direct}"
    );

    // A restarted daemon restores its marks from the ledger, so a preview is
    // priced at the mark the direct write recorded.
    let _second = sandbox.start_daemon();
    let (output, preview) =
        sandbox.json(&["order", "preview", "BTC", "buy", "0.001", "--store", store]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(preview["data"]["approved"], true, "{preview}");
}

#[test]
fn a_routed_market_preview_with_a_price_uses_it_as_the_reference() {
    let sandbox = Sandbox::new("routed-market-price");
    let store = sandbox.store_arg();
    let mut daemon = sandbox.start_daemon();

    let (output, mark) = sandbox.json(&["mark", "set", "BTC", "60000", "--store", store]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(mark["data"]["price"], "60000", "{mark}");

    // The daemon applies `--price` as a quote override for this preview only. A
    // market order must not carry it as a limit.
    let (output, preview) = sandbox.json(&[
        "order", "preview", "BTC", "buy", "0.05", "--price", "61000", "--store", store,
    ]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(preview["data"]["approved"], true, "{preview}");
    assert!(preview["data"]["limitPrice"].is_null(), "{preview}");

    // The override is cleared afterwards: a preview without `--price` is priced at
    // the mark, not at the earlier override.
    let (output, plain) =
        sandbox.json(&["order", "preview", "BTC", "buy", "0.05", "--store", store]);
    assert!(output.status.success(), "{}", text(&output));
    assert!(
        !plain["data"]["referencePrice"]
            .to_string()
            .contains("61000"),
        "the override must not outlive its preview: {plain}"
    );
    daemon.kill();
}
