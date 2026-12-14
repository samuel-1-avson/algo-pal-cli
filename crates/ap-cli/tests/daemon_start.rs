//! `daemon start` and `daemon logs` through the real binary (AP-011).
//!
//! Every test starts its daemon on a private ledger and stops it when it ends,
//! also when it fails: a daemon that `start` leaves behind is nobody's child.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// How long anything here may take.
const PATIENCE: Duration = Duration::from_secs(30);

/// A private installation whose default ledger is `data/ledger.sqlite`.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-daemon-start-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("logs")).unwrap();
        Self { root }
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
            .current_dir(&self.root)
            .args(args);
        command
    }

    /// Run a command and read everything it prints, as a script does.
    ///
    /// The output ends when the last process that holds it is gone. A daemon that
    /// inherited it would keep this waiting for as long as it runs.
    fn run(&self, args: &[&str]) -> Output {
        let mut command = self.command(args);
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || done.send(command.output().unwrap()));
        finished
            .recv_timeout(PATIENCE)
            .unwrap_or_else(|_| panic!("{args:?} did not end, or left its output open"))
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.run(&full);
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{args:?}: {error}: {}", text(&output)))
    }

    /// Write one day's log file.
    fn log(&self, day: &str, lines: &str) {
        let path = self.root.join("logs").join(format!("algopal.{day}.log"));
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap()
            .write_all(lines.as_bytes())
            .unwrap();
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = self.command(&["daemon", "stop"]).output();
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::fs::remove_dir_all(&self.root).is_err() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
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
fn start_returns_when_the_daemon_answers_and_leaves_it_running() {
    let sandbox = Sandbox::new("start");
    let started = sandbox.json(&["daemon", "start"]);
    assert_eq!(started["ok"], true, "{started}");
    let pid = started["data"]["pid"].as_u64().unwrap();

    let status = sandbox.json(&["daemon", "status"]);
    assert_eq!(status["data"]["pid"], pid, "{status}");
    // It is a whole daemon: commands are routed to it.
    assert!(
        sandbox
            .run(&["mark", "set", "BTC", "60000"])
            .status
            .success()
    );
    assert_eq!(sandbox.json(&["orders"])["data"]["total"], 0);

    assert!(sandbox.run(&["daemon", "stop"]).status.success());
    let deadline = Instant::now() + PATIENCE;
    while sandbox.run(&["daemon", "status"]).status.success() {
        assert!(Instant::now() < deadline, "it never stopped");
        std::thread::sleep(Duration::from_millis(100));
    }
    // And it can be started again on the same ledger, also by a path that only
    // means something in this folder: the daemon runs in another one.
    let again = sandbox.json(&["daemon", "start", "--store", "data/ledger.sqlite"]);
    let pid = again["data"]["pid"].as_u64().unwrap();
    let status = sandbox.json(&["daemon", "status"]);
    assert_eq!(status["data"]["pid"], pid, "{status}");
}

#[test]
fn start_says_whether_the_daemon_has_prices_and_how_to_stop_it() {
    let sandbox = Sandbox::new("says");
    let started = text(&sandbox.run(&["daemon", "start"]));
    for part in [
        "daemon started",
        "feed    none",
        "--live",
        "algopal daemon stop",
    ] {
        assert!(started.contains(part), "{part}: {started}");
    }
}

#[test]
fn a_ledger_that_has_a_daemon_gets_no_second_one() {
    let sandbox = Sandbox::new("twice");
    let first = sandbox.json(&["daemon", "start"]);
    let pid = first["data"]["pid"].as_u64().unwrap().to_string();

    let second = sandbox.run(&["daemon", "start"]);
    assert_eq!(second.status.code(), Some(3), "{}", text(&second));
    for part in ["already", &pid, "daemon stop"] {
        assert!(text(&second).contains(part), "{part}: {}", text(&second));
    }
    let status = sandbox.json(&["daemon", "status"]);
    assert_eq!(status["data"]["pid"].as_u64().unwrap().to_string(), pid);
}

#[test]
fn a_daemon_that_cannot_run_is_not_reported_as_started() {
    let sandbox = Sandbox::new("broken");
    std::fs::create_dir_all(sandbox.root.join("data")).unwrap();
    std::fs::write(
        sandbox.root.join("data").join("ledger.sqlite"),
        "this is not a ledger, it is a sentence that is long enough to be a file header",
    )
    .unwrap();
    let output = sandbox.run(&["daemon", "start"]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    // The daemon's own reason, and not only that it failed.
    assert!(text(&output).contains("event store"), "{}", text(&output));
    assert!(!sandbox.run(&["daemon", "status"]).status.success());

    // A start after a crash must not wipe what the crash left behind, and must
    // not mistake it for its own.
    let printed = sandbox.root.join("data").join("ledger.sqlite.daemon.out");
    std::fs::write(&printed, "error: the crash of last night\n").unwrap();
    let output = sandbox.run(&["daemon", "start"]);
    assert!(text(&output).contains("event store"), "{}", text(&output));
    let kept = std::fs::read_to_string(&printed).unwrap();
    assert!(
        kept.starts_with("error: the crash of last night\n"),
        "{kept}"
    );

    // What can be refused before anything runs is.
    let output = sandbox.run(&["daemon", "start", "--live", "--venue", "nowhere"]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(text(&output).contains("nowhere"), "{}", text(&output));
}

#[test]
fn logs_shows_what_the_daemon_wrote() {
    let sandbox = Sandbox::new("logs");
    let nothing = sandbox.run(&["daemon", "logs"]);
    assert!(nothing.status.success(), "{}", text(&nothing));
    assert!(text(&nothing).contains("no log"), "{}", text(&nothing));

    assert_eq!(sandbox.json(&["daemon", "start"])["ok"], true);
    sandbox.run(&["kill", "halt", "--reason", "drill"]);
    let logs = text(&sandbox.run(&["daemon", "logs"]));
    for part in ["daemon started", "kill switch", "drill"] {
        assert!(logs.contains(part), "{part}: {logs}");
    }
}

#[test]
fn logs_takes_the_newest_lines_across_days() {
    let sandbox = Sandbox::new("days");
    sandbox.log("2026-01-01", "one\ntwo\n");
    sandbox.log("2026-01-02", "three\nfo\u{1b}[2Jur\n");
    // Other files in the folder are not the daemon's log.
    std::fs::write(sandbox.root.join("logs").join("notes.log"), "mine\n").unwrap();

    let lines = |count: &str| {
        let reply = sandbox.json(&["daemon", "logs", "--lines", count]);
        reply["data"]["lines"].clone()
    };
    // A control sequence in a log must not reach the terminal.
    assert_eq!(lines("1"), serde_json::json!(["fo [2Jur"]));
    assert_eq!(lines("3"), serde_json::json!(["two", "three", "fo [2Jur"]));
    assert_eq!(lines("50").as_array().unwrap().len(), 4);
    let shown = sandbox.run(&["daemon", "logs", "--lines", "2"]);
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["three", "fo [2Jur"]
    );
    for refused in [
        &["daemon", "logs", "--lines", "0"][..],
        &["--json", "daemon", "logs", "--follow"],
    ] {
        assert!(!sandbox.run(refused).status.success(), "{refused:?}");
    }
}

#[test]
fn logs_follow_goes_on_past_midnight_and_ends_with_its_reader() {
    let sandbox = Sandbox::new("follow");
    sandbox.log("2026-01-01", "before\n");
    let mut follower = sandbox
        .command(&["daemon", "logs", "--follow"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(follower.stdout.take().unwrap());
    let (line, lines) = mpsc::channel();
    let reading = std::thread::spawn(move || {
        for _ in 0..4 {
            let mut text = String::new();
            reader.read_line(&mut text).unwrap();
            line.send(text.trim_end().to_owned()).unwrap();
        }
        // The reader goes away here, as `| head -4` does.
    });
    let next = || lines.recv_timeout(PATIENCE).unwrap();

    assert_eq!(next(), "before");
    sandbox.log("2026-01-01", "half of a ");
    std::thread::sleep(Duration::from_millis(1_200));
    sandbox.log("2026-01-01", "line\n");
    assert_eq!(next(), "half of a line");
    // The last line of a day and the first of the next, in order.
    sandbox.log("2026-01-01", "last\n");
    sandbox.log("2026-01-02", "first\n");
    assert_eq!(next(), "last");
    assert_eq!(next(), "first");
    reading.join().unwrap();

    let deadline = Instant::now() + PATIENCE;
    while follower.try_wait().unwrap().is_none() {
        sandbox.log("2026-01-02", "nobody reads this\n");
        if Instant::now() > deadline {
            let _ = follower.kill();
            panic!("it goes on for a reader that is gone");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
