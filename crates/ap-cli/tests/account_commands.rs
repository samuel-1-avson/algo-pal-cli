//! End-to-end tests of the commands that show and manage an account: `positions`,
//! `orders`, `fills` and `order cancel` (AP-019).
//!
//! Every test runs the real binary with `ALGOPAL_*_DIR` pointed at a private
//! temporary directory. The same commands are checked twice where it matters:
//! routed to a daemon that owns the ledger, and directly when none runs.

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

/// How long a daemon may take to open its ledger, or to act on an order.
const PATIENCE: Duration = Duration::from_secs(20);

/// A temporary data directory with one ledger and a hermetic configuration.
struct Sandbox {
    root: PathBuf,
    store: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-account-tests/{tag}-{}-{}",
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

    /// A command with every inherited `ALGOPAL_*` variable removed, on this
    /// sandbox's ledger.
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
            .args(args)
            .args(["--store", self.store.to_str().unwrap()]);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Run with `--json`, require `exit`, and return the envelope.
    fn json(&self, args: &[&str], exit: i32) -> Value {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.run(&full);
        assert_eq!(
            output.status.code(),
            Some(exit),
            "{args:?}: {}",
            text(&output)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        serde_json::from_str(stdout.trim())
            .unwrap_or_else(|error| panic!("{args:?}: not one JSON object ({error}): {stdout}"))
    }

    /// The array a listing command returns.
    fn list(&self, args: &[&str]) -> Vec<Value> {
        let reply = self.json(args, 0);
        reply["data"][args[0]]
            .as_array()
            .unwrap_or_else(|| panic!("{args:?} lists nothing: {reply}"))
            .clone()
    }

    fn mark(&self, price: &str) {
        self.json(&["mark", "set", "BTC", price], 0);
    }

    /// Preview and confirm one order; returns its id.
    fn order(&self, args: &[&str]) -> String {
        let mut preview = vec!["order", "preview", "BTC"];
        preview.extend_from_slice(args);
        let preview = self.json(&preview, 0);
        let intent = preview["data"]["intentId"].as_str().unwrap().to_owned();
        let confirm = self.json(&["order", "confirm", &intent], 0);
        confirm["data"]["orderId"].as_str().unwrap().to_owned()
    }

    /// Start `daemon run` on this ledger and wait until it answers.
    fn start_daemon(&self) -> Daemon {
        let log = File::create(self.root.join("daemon.log")).unwrap();
        let errors = log.try_clone().unwrap();
        let mut command = self.command(&["daemon", "run"]);
        command.stdout(log).stderr(errors).stdin(Stdio::null());
        let daemon = Daemon {
            child: Some(command.spawn().unwrap()),
        };
        self.eventually("the daemon answers", || {
            self.run(&["daemon", "status"]).status.success()
        });
        daemon
    }

    /// Poll `check` until it holds.
    fn eventually(&self, what: &str, mut check: impl FnMut() -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !check() {
            assert!(
                Instant::now() < deadline,
                "it never happened that {what}; the daemon's log:\n{}",
                std::fs::read_to_string(self.root.join("daemon.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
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

/// Stdout and stderr of a finished command, for assertion messages.
fn text(output: &Output) -> String {
    format!(
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// `positions` and `fills` report what was traded, and answer the same through a
/// daemon and without one.
#[test]
fn positions_and_fills_report_what_was_traded() {
    let sandbox = Sandbox::new("positions");
    let mut daemon = sandbox.start_daemon();
    sandbox.mark("60000");
    let first = sandbox.order(&["buy", "0.02"]);
    sandbox.eventually("the buy fills", || sandbox.list(&["fills"]).len() == 1);
    let second = sandbox.order(&["sell", "0.005"]);
    sandbox.eventually("the sell fills", || sandbox.list(&["fills"]).len() == 2);
    sandbox.mark("61000");

    let positions = sandbox.list(&["positions"]);
    assert_eq!(positions.len(), 1, "{positions:?}");
    let position = &positions[0];
    assert_eq!(position["symbol"], "BTC/USD", "{position}");
    assert_eq!(position["book"], "MANUAL", "{position}");
    assert_eq!(position["side"], "LONG", "{position}");
    assert_eq!(position["qty"], "0.015", "{position}");
    assert_eq!(position["mark"], "61000", "{position}");
    assert!(position["markAt"].is_i64(), "{position}");
    let number = |field: &str| -> f64 { position[field].as_str().unwrap().parse().unwrap() };
    let profit = 0.015 * (61_000.0 - number("avgEntry"));
    assert!(profit > 0.0, "{position}");
    assert!(
        (number("unrealizedPnl") - profit).abs() < 1e-9,
        "{position}"
    );

    let fills = sandbox.list(&["fills"]);
    assert_eq!(
        fills[0]["orderId"],
        first.as_str(),
        "oldest first: {fills:?}"
    );
    assert_eq!(fills[1]["orderId"], second.as_str(), "{fills:?}");
    assert_eq!(fills[1]["side"], "SELL", "{fills:?}");
    assert_eq!(fills[1]["qty"], "0.005", "{fills:?}");
    let fee: f64 = fills[1]["feeUsd"].as_str().unwrap().parse().unwrap();
    assert!(fee > 0.0, "{fills:?}");

    let newest = sandbox.list(&["fills", "--limit", "1"]);
    assert_eq!(newest, fills[1..], "--limit keeps the newest");
    assert!(
        sandbox
            .list(&["fills", "--book", "bot:01ARZ3NDEKTSV4RRFFQ69G5FAV"])
            .is_empty(),
        "--book narrows the list to one book"
    );

    // The human lines carry the same facts.
    let shown = String::from_utf8_lossy(&sandbox.run(&["positions"]).stdout).into_owned();
    for fact in ["BTC/USD", "LONG", "0.015", "61000", "MANUAL"] {
        assert!(shown.contains(fact), "{fact} is missing:\n{shown}");
    }

    daemon.kill();
    assert_eq!(sandbox.list(&["positions"]), positions, "without a daemon");
    assert_eq!(sandbox.list(&["fills"]), fills, "without a daemon");
}

/// A resting order can be found and canceled on its own. Before AP-019 the only
/// way to remove one was to close every position with `kill flatten`.
#[test]
fn a_resting_order_is_listed_and_canceled_on_its_own() {
    let sandbox = Sandbox::new("cancel");
    let _daemon = sandbox.start_daemon();
    sandbox.mark("60000");
    sandbox.order(&["buy", "0.01"]);
    sandbox.eventually("the position opens", || {
        sandbox.list(&["positions"]).len() == 1
    });
    let keep = sandbox.order(&["buy", "0.01", "--type", "limit", "--price", "50000"]);
    let drop = sandbox.order(&["buy", "0.02", "--type", "limit", "--price", "55000"]);
    sandbox.eventually("both orders rest", || {
        let orders = sandbox.list(&["orders"]);
        orders.len() == 2 && orders.iter().all(|order| order["status"] == "ACCEPTED")
    });

    let orders = sandbox.list(&["orders"]);
    let resting = orders
        .iter()
        .find(|order| order["orderId"] == drop.as_str())
        .unwrap_or_else(|| panic!("{drop} is not listed: {orders:?}"));
    assert_eq!(resting["type"], "LIMIT", "{resting}");
    assert_eq!(resting["side"], "BUY", "{resting}");
    assert_eq!(resting["limitPrice"], "55000", "{resting}");
    assert_eq!(resting["qty"], "0.02", "{resting}");
    assert_eq!(resting["filledQty"], "0", "{resting}");

    let reply = sandbox.json(&["order", "cancel", &drop], 0);
    assert_eq!(reply["data"]["orderId"], drop.as_str(), "{reply}");
    sandbox.eventually("only the other order is left", || {
        let orders = sandbox.list(&["orders"]);
        orders.len() == 1 && orders[0]["orderId"] == keep.as_str()
    });
    let all = sandbox.list(&["orders", "--all"]);
    assert_eq!(all.len(), 3, "--all keeps finished orders: {all:?}");
    let canceled = all.iter().find(|order| order["orderId"] == drop.as_str());
    assert_eq!(canceled.unwrap()["status"], "CANCELED", "{all:?}");

    // The market goes through the canceled price and not through the other one.
    sandbox.mark("54000");
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(sandbox.list(&["fills"]).len(), 1, "a canceled order filled");
    assert_eq!(sandbox.list(&["positions"])[0]["qty"], "0.01");
}

/// An order that cannot be canceled says why, with the state exit status.
#[test]
fn canceling_a_finished_or_unknown_order_is_a_state_error() {
    let sandbox = Sandbox::new("finished");
    let _daemon = sandbox.start_daemon();
    sandbox.mark("60000");
    let filled = sandbox.order(&["buy", "0.01"]);
    sandbox.eventually("it fills", || sandbox.list(&["fills"]).len() == 1);

    let reply = sandbox.json(&["order", "cancel", &filled], 3);
    assert_eq!(reply["ok"], false, "{reply}");
    assert!(reply.to_string().contains(&filled), "{reply}");

    let reply = sandbox.json(&["order", "cancel", "01ARZ3NDEKTSV4RRFFQ69G5FAV"], 3);
    assert_eq!(reply["ok"], false, "{reply}");

    let reply = sandbox.json(&["order", "cancel", "not-an-id"], 1);
    assert!(reply.to_string().contains("order-id"), "{reply}");
}

/// `HALT_NEW` keeps the orders that close a position. The operator can still take
/// one of those back.
#[test]
fn an_order_can_be_canceled_while_trading_is_halted() {
    let sandbox = Sandbox::new("halted");
    let _daemon = sandbox.start_daemon();
    sandbox.mark("60000");
    sandbox.order(&["buy", "0.01"]);
    sandbox.eventually("the position opens", || {
        sandbox.list(&["positions"]).len() == 1
    });
    let close = sandbox.order(&[
        "sell",
        "0.01",
        "--type",
        "limit",
        "--price",
        "70000",
        "--reduce-only",
    ]);
    sandbox.json(&["kill", "halt"], 0);
    let orders = sandbox.list(&["orders"]);
    assert_eq!(orders.len(), 1, "a halt keeps a closing order: {orders:?}");
    assert_eq!(orders[0]["reduceOnly"], true, "{orders:?}");

    sandbox.json(&["order", "cancel", &close], 0);
    sandbox.eventually("the order is gone", || sandbox.list(&["orders"]).is_empty());
}

/// Without a daemon the cancel is recorded, and the next daemon honours it
/// before the order can trade.
#[test]
fn a_cancel_without_a_daemon_holds_when_one_starts() {
    let sandbox = Sandbox::new("offline");
    sandbox.mark("60000");
    let order = sandbox.order(&["buy", "0.01"]);
    let listed = sandbox.list(&["orders"]);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0]["status"], "SUBMITTED", "{listed:?}");

    let reply = sandbox.json(&["order", "cancel", &order], 0);
    assert_eq!(reply["data"]["cancelRequested"], true, "{reply}");

    let _daemon = sandbox.start_daemon();
    sandbox.mark("60000");
    sandbox.eventually("the order is closed", || {
        sandbox.list(&["orders"]).is_empty()
    });
    let all = sandbox.list(&["orders", "--all"]);
    assert_eq!(all[0]["status"], "CANCELED", "{all:?}");
    assert!(sandbox.list(&["fills"]).is_empty());
    assert!(sandbox.list(&["positions"]).is_empty());
}

/// Looking at an account must not create one.
#[test]
fn a_missing_ledger_is_reported_and_not_created() {
    let sandbox = Sandbox::new("missing");
    for command in ["positions", "orders", "fills"] {
        let reply = sandbox.json(&[command], 1);
        assert!(reply.to_string().contains("no ledger"), "{reply}");
        assert!(!sandbox.store.exists(), "`{command}` created a ledger");
    }
    let reply = sandbox.json(&["order", "cancel", "01ARZ3NDEKTSV4RRFFQ69G5FAV"], 1);
    assert!(reply.to_string().contains("no ledger"), "{reply}");
    assert!(!sandbox.store.exists(), "`order cancel` created a ledger");
}

#[test]
fn bots_compare_reads_a_ledger_without_a_daemon_and_creates_none() {
    let sandbox = Sandbox::new("compare");
    let reply = sandbox.json(&["bots", "compare"], 1);
    assert!(reply.to_string().contains("no ledger"), "{reply}");
    assert!(!sandbox.store.exists());

    sandbox.mark("60000");
    let reply = sandbox.json(&["bots", "compare"], 0);
    assert_eq!(reply["data"]["bots"], serde_json::json!([]), "{reply}");
    let reply = sandbox.json(&["bots", "compare", "nobody"], 1);
    assert!(reply.to_string().contains("unknown bot nobody"), "{reply}");
    let reply = sandbox.json(&["bots", "compare", "--venue", "hl-testnet"], 1);
    assert!(reply.to_string().contains("no history endpoint"), "{reply}");
}
