//! End-to-end tests of the kill switch and `daemon stop` while a daemon owns the
//! ledger (REM-T04b).
//!
//! A real `algopal daemon run` child owns a temporary ledger. `kill halt` and
//! `kill status` must be routed to it and answer exactly as the direct path
//! would, `daemon stop` must end the process, and every command must still work
//! when no daemon is running. Every test runs the real binary with `ALGOPAL_*`
//! pointed at a private temporary directory, so the suite never touches the
//! operator's ledger.
//!
//! The daemon's stdout and stderr are written to files under the temporary root;
//! a failing assertion prints them so a hung or refused daemon is diagnosable.
//! Every daemon is killed from [`Daemon::drop`], so a panic cannot leak a
//! process onto the developer's machine.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// How long a daemon may take to bind its endpoint and open its ledger.
const READY_TIMEOUT: Duration = Duration::from_secs(15);

/// How long a daemon may take to exit after acknowledging `daemon stop`.
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// How long an `endpoint is live` probe may take to notice the daemon is gone.
const LIVENESS_TIMEOUT: Duration = Duration::from_secs(10);

/// A temporary data directory with one ledger and a hermetic configuration.
struct Sandbox {
    root: PathBuf,
    store: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-daemon-kill-tests/{tag}-{}-{}",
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
            .env("ALGOPAL_ALERTS__DESKTOP", "false")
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
        let out = File::create(self.root.join("daemon.out")).unwrap();
        let err = File::create(self.root.join("daemon.err")).unwrap();
        let mut command = self.command(&["daemon", "run", "--store", self.store_arg()]);
        command.stdout(out).stderr(err).stdin(Stdio::null());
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

    /// Everything the daemon has written so far.
    fn daemon_log(&self) -> String {
        let out = std::fs::read_to_string(self.root.join("daemon.out")).unwrap_or_default();
        let err = std::fs::read_to_string(self.root.join("daemon.err")).unwrap_or_default();
        format!("stdout: {out}\nstderr: {err}")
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
    /// The process id the daemon reports in `daemon status` and `daemon stop`.
    fn pid(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }

    /// Wait, bounded, for the child to exit on its own.
    ///
    /// Returns whether it did. The child is still owned afterwards, so dropping
    /// this value kills a daemon that ignored the stop.
    fn wait_exit(&mut self) -> bool {
        wait_until(STOP_TIMEOUT, || match self.child.as_mut() {
            Some(child) => match child.try_wait().unwrap() {
                Some(_) => {
                    self.child = None;
                    true
                }
                None => false,
            },
            None => true,
        })
    }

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

/// Whether `daemon status` sees a live daemon for this store.
fn daemon_is_live(root: &Path, store: &str) -> bool {
    Command::new(BIN)
        .env("ALGOPAL_CONFIG_DIR", root.join("config"))
        .env("ALGOPAL_DATA_DIR", root.join("data"))
        .args(["daemon", "status", "--store", store])
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn kill_halt_and_status_are_routed_to_the_daemon_and_stop_ends_it() {
    let sandbox = Sandbox::new("routed");
    let store = sandbox.store_arg().to_owned();
    let mut daemon = sandbox.start_daemon();
    let pid = daemon.pid();

    // The safety control must work while the platform runs, not only beside it.
    let halt = sandbox.run(&["kill", "halt", "--store", &store]);
    assert!(
        halt.status.success(),
        "kill halt must work through the daemon: {}",
        text(&halt)
    );

    let (status, value) = sandbox.json(&["kill", "status", "--store", &store]);
    assert!(status.status.success(), "{}", text(&status));
    assert_eq!(value["data"]["level"], "halt", "{value}");
    assert_eq!(value["data"]["present"], true, "{value}");

    let (stop, reply) = sandbox.json(&["daemon", "stop", "--store", &store]);
    assert!(stop.status.success(), "daemon stop failed: {}", text(&stop));
    assert_eq!(reply["data"]["stopping"], true, "{reply}");
    assert_eq!(
        reply["data"]["pid"].as_u64(),
        Some(u64::from(pid)),
        "{reply}"
    );

    assert!(
        daemon.wait_exit(),
        "the daemon did not exit after `daemon stop`; its log:\n{}",
        sandbox.daemon_log()
    );
    assert!(
        wait_until(LIVENESS_TIMEOUT, || !daemon_is_live(&sandbox.root, &store)),
        "the endpoint is still live after the daemon exited"
    );

    // The level the daemon wrote is the same event the direct path reads.
    let (after, value) = sandbox.json(&["kill", "status", "--store", &store]);
    assert!(after.status.success(), "{}", text(&after));
    assert_eq!(value["data"]["level"], "halt", "{value}");
}

#[test]
fn kill_halt_without_a_daemon_uses_the_direct_path() {
    let sandbox = Sandbox::new("direct");
    let store = sandbox.store_arg().to_owned();

    let halt = sandbox.run(&["kill", "halt", "--store", &store]);
    assert!(halt.status.success(), "{}", text(&halt));

    let (status, value) = sandbox.json(&["kill", "status", "--store", &store]);
    assert!(status.status.success(), "{}", text(&status));
    assert_eq!(value["data"]["level"], "halt", "{value}");

    let off = sandbox.run(&["kill", "off", "--store", &store]);
    assert!(off.status.success(), "{}", text(&off));
    let (status, value) = sandbox.json(&["kill", "status", "--store", &store]);
    assert!(status.status.success(), "{}", text(&status));
    assert_eq!(value["data"]["level"], "off", "{value}");
}

#[test]
fn daemon_stop_without_a_daemon_fails_and_names_the_store() {
    let sandbox = Sandbox::new("absent");
    let store = sandbox.store_arg().to_owned();

    let output = sandbox.run(&["daemon", "stop", "--store", &store]);
    let combined = text(&output);
    assert!(
        !output.status.success(),
        "stopping a daemon that is not running must fail: {combined}"
    );
    assert!(
        combined.contains("no daemon owns"),
        "the message must name the absent daemon: {combined}"
    );
    assert!(
        combined.contains(&store),
        "the message must name the store: {combined}"
    );
}
