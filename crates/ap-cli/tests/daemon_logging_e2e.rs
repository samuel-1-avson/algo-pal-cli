//! The running daemon leaves a trace on disk (audit 2026-12-13, AP-011).
//!
//! A long paper run died on 2026-12-11 with two log files that ended at
//! startup, because nothing installed the tracing subscriber. This drives the
//! real binary and reads the file an operator would read.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_algopal");

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("algopal-logging-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["config", "data", "cache"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        Self { root }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(BIN);
        command
            .env("ALGOPAL_CONFIG_DIR", self.root.join("config"))
            .env("ALGOPAL_DATA_DIR", self.root.join("data"))
            .env("ALGOPAL_CACHE_DIR", self.root.join("cache"))
            .env("ALGOPAL_LOG_DIR", self.root.join("logs"))
            .env("ALGOPAL_ALERTS__DESKTOP", "false")
            .env("ALGOPAL_HISTORY_DIR", self.root.join("history"))
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Every log file in `dir`, concatenated.
fn logs(dir: &Path) -> String {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return String::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .collect()
}

#[test]
fn the_daemon_logs_its_start_its_kill_switch_and_its_stop() {
    let sandbox = Sandbox::new();
    let child = sandbox
        .command(&["daemon", "run"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut daemon = Daemon(child);
    assert!(
        wait_until(|| sandbox.run(&["daemon", "status"]).status.success()),
        "the daemon never answered"
    );
    assert!(
        sandbox
            .run(&["kill", "halt", "--reason", "drill"])
            .status
            .success()
    );
    assert!(sandbox.run(&["daemon", "stop"]).status.success());
    assert!(
        wait_until(|| matches!(daemon.0.try_wait(), Ok(Some(_)))),
        "the daemon never exited"
    );

    let text = logs(&sandbox.root.join("logs"));
    for expected in ["daemon started", "kill switch", "daemon stopped"] {
        assert!(
            text.contains(expected),
            "the log must mention {expected:?}:\n{text}"
        );
    }
}
