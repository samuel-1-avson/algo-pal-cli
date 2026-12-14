//! The terminal app against a real daemon, end to end (AP-012).
//!
//! `algopal --plain` prints the state the terminal app would open on, so it shows
//! what the app knows about the daemon without needing a terminal.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// How long a daemon may take to open its ledger, or to act on an order.
const PATIENCE: Duration = Duration::from_secs(20);

/// A private installation whose default ledger is `data/ledger.sqlite`.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-tui-daemon-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        Self { root }
    }

    fn store(&self) -> String {
        self.root
            .join("data")
            .join("ledger.sqlite")
            .to_str()
            .unwrap()
            .to_owned()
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

    /// Run a command that has to succeed, and return what it printed.
    fn run(&self, args: &[&str]) -> String {
        let output: Output = self.command(args).output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            output.status.success(),
            "{args:?}: {text}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        text
    }

    /// Preview and confirm one BTC order.
    fn trade(&self, order: &[&str]) {
        let mut preview = vec!["--json", "order", "preview", "BTC"];
        preview.extend_from_slice(order);
        let reply = self.run(&preview);
        let reply: serde_json::Value = serde_json::from_str(reply.trim()).unwrap();
        self.run(&[
            "order",
            "confirm",
            reply["data"]["intentId"].as_str().unwrap(),
        ]);
    }

    fn start_daemon(&self) -> Daemon {
        let log = File::create(self.root.join("daemon.log")).unwrap();
        let mut command = self.command(&["daemon", "run"]);
        command
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .stdin(Stdio::null());
        let daemon = Daemon(command.spawn().unwrap());
        eventually("the daemon answers", || {
            self.command(&["daemon", "status"])
                .output()
                .unwrap()
                .status
                .success()
        });
        daemon
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A running `algopal daemon run`, killed when it is dropped.
struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !check() {
        assert!(Instant::now() < deadline, "it never happened that {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// With a position, a running bot and the kill switch set, the app knows all
/// three. Without a daemon it claims none of them.
#[test]
fn the_app_opens_on_what_the_daemon_of_its_ledger_holds() {
    let sandbox = Sandbox::new("default-ledger");
    let before = sandbox.run(&["--plain"]);
    assert!(before.contains("oms AWAITING DAEMON"), "{before}");
    assert!(!before.contains("positions"), "{before}");

    let daemon = sandbox.start_daemon();
    sandbox.run(&["mark", "set", "BTC", "60000"]);
    sandbox.trade(&["buy", "0.01"]);
    eventually("the order fills", || {
        sandbox.run(&["positions"]).contains("BTC/USD")
    });
    sandbox.run(&["bots", "create", "alpha", "--strategy", "ema_crossover"]);
    sandbox.run(&["kill", "halt"]);

    let screen = sandbox.run(&["--plain"]);
    for fact in [
        "oms CONNECTED",
        "HALTED",
        "1 open position",
        "0 of 1 bots running",
        "kill switch halt",
        "equity $",
    ] {
        assert!(screen.contains(fact), "{fact:?} is missing:\n{screen}");
    }

    drop(daemon);
    let after = sandbox.run(&["--plain"]);
    assert!(after.contains("oms AWAITING DAEMON"), "{after}");
    assert!(!after.contains("HALTED"), "{after}");
}

/// `--store` in front of a command belongs to the app and not to the command. It
/// must not be dropped in silence: a halt would stop the default account and leave
/// the one that was meant running.
#[test]
fn a_ledger_named_before_a_command_is_refused_and_not_ignored() {
    let sandbox = Sandbox::new("misplaced");
    let _daemon = sandbox.start_daemon();
    let meant = Sandbox::new("meant").store();
    for command in [
        &["kill", "halt"][..],
        &["bots", "list"],
        &["tui", "--plain"],
    ] {
        let mut args = vec!["--store", &meant];
        args.extend_from_slice(command);
        let output = sandbox.command(&args).output().unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?} was accepted");
        assert!(errors.contains("after the command"), "{args:?}: {errors}");
    }
    let status = sandbox.run(&["kill", "status"]);
    assert!(status.contains("kill switch: off"), "{status}");
    // Behind the command it is the command's own, at either of its two places.
    let own = sandbox.store();
    sandbox.run(&["bots", "list", "--store", &own]);
    sandbox.run(&["bots", "--store", &own, "list"]);
}

/// The app's reader understands every answer the daemon really gives.
#[test]
fn the_reader_understands_the_daemon() {
    let sandbox = Sandbox::new("reader");
    let _daemon = sandbox.start_daemon();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut monitor = ap_api::Monitor::new(sandbox.store().into());
    let mut look = || runtime.block_on(monitor.read()).unwrap();

    // An account that never traded is worth its starting cash and has limits.
    let risk = look().risk.unwrap();
    assert_eq!(risk.equity.to_string(), "100000");
    assert!(risk.policy.max_order_notional_usd > 0.into());
    assert_eq!(risk.policy_source, "config");

    sandbox.run(&["mark", "set", "BTC", "60000"]);
    sandbox.trade(&["buy", "0.02"]);
    eventually("the buy fills", || look().fills.unwrap().len() == 1);
    sandbox.trade(&["sell", "0.005"]);
    eventually("the sell fills", || look().fills.unwrap().len() == 2);
    sandbox.trade(&["buy", "0.01", "--type", "limit", "--price", "50000"]);
    sandbox.run(&["bots", "create", "alpha", "--strategy", "ema_crossover"]);
    sandbox.run(&["mark", "set", "BTC", "61000"]);

    let look = look();
    let positions = look.positions.unwrap();
    assert_eq!(positions.len(), 1, "{positions:?}");
    assert_eq!(positions[0].qty.to_string(), "0.015");
    assert_eq!(positions[0].mark.to_string(), "61000");
    assert!(positions[0].mark_at.is_some());
    let working = look.working.unwrap();
    assert_eq!(working.len(), 1, "{working:?}");
    assert_eq!(working[0].kind, "LIMIT");
    assert_eq!(working[0].limit_price.unwrap().to_string(), "50000");
    let recent = look.recent.unwrap();
    assert_eq!(recent.len(), 3, "{recent:?}");
    assert_eq!(recent[1].status, "FILLED");
    assert_eq!(recent[1].order_id, look.fills.unwrap()[1].order_id);
    assert_eq!(look.bots.unwrap()[0].name, "alpha");
    assert_eq!(look.kill_switch.unwrap(), "off");
    assert!(!look.health.pump_failing);

    // The only book that traded explains the whole change of the account.
    let risk = look.risk.unwrap();
    assert!(risk.day.is_some());
    assert_eq!(risk.books.len(), 1, "{:?}", risk.books);
    assert_eq!(risk.books[0].book, "MANUAL");
    assert_eq!(risk.equity - risk.books[0].net_pnl, 100_000.into());
    assert!(!risk.books[0].net_pnl.is_zero());
}

/// A run kept in its own ledger is reached with `--store`, like every command.
#[test]
fn the_app_can_be_pointed_at_another_ledger() {
    let run = Sandbox::new("the-run");
    let _daemon = run.start_daemon();
    let elsewhere = Sandbox::new("elsewhere");
    let own = elsewhere.run(&["--plain"]);
    assert!(own.contains("oms AWAITING DAEMON"), "{own}");
    for noun in [&["--plain"][..], &["--plain", "tui"], &["--plain", "live"]] {
        let mut args = noun.to_vec();
        let store = run.store();
        args.extend_from_slice(&["--store", &store]);
        if noun.last() == Some(&"live") {
            args.push("--no-backfill");
        }
        let screen = elsewhere.run(&args);
        assert!(screen.contains("oms CONNECTED"), "{noun:?}:\n{screen}");
    }
}
