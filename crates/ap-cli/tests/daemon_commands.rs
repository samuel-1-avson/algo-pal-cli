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
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ap_api::ipc::{self, Endpoint, Handler, RpcError};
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

    /// Write a configuration whose largest order is `usd`.
    fn limit_orders_to(&self, usd: u32) {
        let config = self.root.join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("config.toml"),
            format!("[risk]\nmax_order_notional_usd = {usd}\n"),
        )
        .unwrap();
    }

    /// The largest order `risk show` reports, and its note about the limits.
    fn shown_limit(&self) -> (String, Value) {
        let (output, risk) = self.json(&["risk", "show", "--store", self.store_arg()]);
        assert!(output.status.success(), "{}", text(&output));
        let limit = risk["data"]["policy"]["maxOrderNotionalUsd"].as_str();
        (
            limit.unwrap().to_owned(),
            risk["data"]["policyNote"].clone(),
        )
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
fn a_kill_halt_is_routed_to_the_owning_daemon() {
    let sandbox = Sandbox::new("refuse");
    let store = sandbox.store_arg();
    let _daemon = sandbox.start_daemon();

    // The daemon owns the ledger, so the safety control must go through it
    // rather than being refused while the platform runs (REM-T04b).
    let (output, halt) = sandbox.json(&["kill", "halt", "--store", store]);
    assert!(
        output.status.success(),
        "kill halt must be routed to the daemon: {}",
        text(&output)
    );
    assert_eq!(halt["data"]["level"], "halt", "{halt}");

    let (output, status) = sandbox.json(&["kill", "status", "--store", store]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(status["data"]["level"], "halt", "{status}");
}

/// The daemon knows the app by its own key. The app may read and stop trading,
/// and nothing else: clearing the switch stays with the command line
/// (AP-023, D-111, D-112).
#[test]
fn the_app_may_halt_trading_but_not_resume_it_or_change_anything_else() {
    let sandbox = Sandbox::new("app-key");
    let store = sandbox.store_arg();
    let _daemon = sandbox.start_daemon();
    let endpoint = Endpoint::for_store(&sandbox.store);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let as_app = |method: &str, params: Value| {
        runtime.block_on(ipc::call_as(&endpoint, ipc::Client::App, method, params))
    };
    let forbidden = |answer: Result<Value, ipc::IpcError>, what: &str| match answer {
        Err(ipc::IpcError::Rpc(error)) => {
            assert_eq!(error.code, ipc::FORBIDDEN, "{what}: {error:?}");
            assert!(error.message.contains("terminal app"), "{error:?}");
        }
        other => panic!("the app may not {what}, got {other:?}"),
    };

    let health = as_app("system.health", serde_json::json!({}));
    assert!(health.is_ok(), "the app may read: {health:?}");
    let halt = as_app(
        ap_api::METHOD_KILL_SET,
        serde_json::json!({ "level": "halt", "reason": "app" }),
    )
    .unwrap_or_else(|error| panic!("the app may halt trading: {error:?}"));
    assert_eq!(halt["data"]["level"], "halt", "{halt}");

    let off = serde_json::json!({ "level": "off", "reason": "app" });
    forbidden(as_app(ap_api::METHOD_KILL_SET, off), "clear the switch");
    let flatten = serde_json::json!({ "level": "flatten", "reason": "app" });
    forbidden(as_app(ap_api::METHOD_KILL_SET, flatten), "flatten the book");
    let mark = serde_json::json!({ "symbol": "BTC", "price": "60000" });
    forbidden(as_app(ap_api::METHOD_MARK_SET, mark), "set a mark");

    let (output, status) = sandbox.json(&["kill", "status", "--store", store]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(status["data"]["level"], "halt", "{status}");
    assert_eq!(
        status["data"]["reason"], "app",
        "the ledger says who: {status}"
    );
}

/// The app's narrow order tier works end to end: it may preview, confirm and
/// ask to cancel paper orders owned by the daemon, and nothing wider.
#[test]
fn the_app_order_ticket_previews_confirms_and_asks_to_cancel() {
    let sandbox = Sandbox::new("app-ticket");
    let store = sandbox.store_arg();
    let _daemon = sandbox.start_daemon();
    let mark = sandbox.run(&["mark", "set", "BTC", "60000", "--store", store]);
    assert!(mark.status.success(), "{}", text(&mark));
    let endpoint = Endpoint::for_store(&sandbox.store);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let as_app = |method: &str, params: Value| {
        runtime.block_on(ipc::call_as(&endpoint, ipc::Client::App, method, params))
    };
    let preview = as_app(
        ap_api::METHOD_ORDER_PREVIEW,
        serde_json::json!({
            "book": "manual", "symbol": "BTC", "side": "buy",
            "orderType": "market", "qty": "0.01", "price": null, "reduceOnly": false
        }),
    )
    .unwrap_or_else(|error| panic!("the app may preview a paper order: {error:?}"));
    assert_eq!(preview["outcome"], "done", "{preview}");
    assert_eq!(preview["data"]["approved"], true, "{preview}");
    let intent = preview["data"]["intentId"].as_str().unwrap().to_owned();
    let confirm = as_app(
        ap_api::METHOD_ORDER_CONFIRM,
        serde_json::json!({ "intentId": intent }),
    )
    .unwrap_or_else(|error| panic!("the app may confirm an approved intent: {error:?}"));
    assert!(
        matches!(confirm["outcome"].as_str(), Some("done" | "blocked")),
        "confirm must be a real answer, not a denial: {confirm}"
    );
    let order = confirm["data"]["orderId"]
        .as_str()
        .unwrap_or("missing")
        .to_owned();
    let cancel = as_app(
        ap_api::METHOD_ORDER_CANCEL,
        serde_json::json!({ "orderId": order }),
    );
    match cancel {
        Ok(answer) => assert!(answer["outcome"].is_string(), "cancel answered: {answer}"),
        Err(ipc::IpcError::Rpc(error)) => assert_ne!(
            error.code,
            ipc::FORBIDDEN,
            "the app may ask to cancel a working order: {error:?}"
        ),
        other => panic!("cancel must be answered or refused by state, not transport: {other:?}"),
    }

    // The ledger names the app for what the app asked for (T-04).
    let (output, tail) = sandbox.json(&["audit", "tail", "-n", "50", "--store", store]);
    assert!(output.status.success(), "{}", text(&output));
    let entries = tail["data"]["events"].as_array().unwrap();
    let clients = |kind: &str| -> Vec<&str> {
        let of_kind = entries.iter().filter(|entry| entry["kind"] == kind);
        of_kind
            .map(|entry| entry["client"].as_str().unwrap())
            .collect()
    };
    assert_eq!(clients("MARK_UPDATED"), ["cli"], "{tail}");
    assert_eq!(clients("INTENT_CREATED"), ["app"], "{tail}");
    assert_eq!(clients("ORDER_SUBMITTED"), ["app"], "{tail}");
}

/// F05: an app whose key file holds a wrong key stays the app. It must not
/// reach the daemon with the command line's key and be allowed everything.
#[test]
fn an_app_with_a_wrong_key_is_never_taken_for_the_command_line() {
    let sandbox = Sandbox::new("app-stale-key");
    let store = sandbox.store_arg();
    let _daemon = sandbox.start_daemon();
    let endpoint = Endpoint::for_store(&sandbox.store);
    let app_key = endpoint.token_path_for(ipc::Client::App);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mark = serde_json::json!({ "symbol": "BTC", "price": "60000" });
    let off = serde_json::json!({ "level": "off", "reason": "app" });
    for (method, params) in [
        (ap_api::METHOD_DAEMON_STOP, serde_json::json!({})),
        (ap_api::METHOD_MARK_SET, mark),
        (ap_api::METHOD_KILL_SET, off),
    ] {
        std::fs::write(&app_key, "0123456789abcdef0123456789abcdef").unwrap();
        let call = ipc::call_as(&endpoint, ipc::Client::App, method, params);
        match runtime.block_on(call) {
            Err(ipc::IpcError::Rpc(error)) => {
                assert_eq!(error.code, ipc::FORBIDDEN, "{method}: {error:?}");
                assert!(error.message.contains("terminal app"), "{error:?}");
            }
            other => panic!("the app may not call {method}, got {other:?}"),
        }
    }

    // The stop from the app needs its own key too, and gets it back in time.
    std::fs::write(&app_key, "0123456789abcdef0123456789abcdef").unwrap();
    let halt = ap_api::halt_trading(&sandbox.store, Duration::from_secs(5));
    match runtime.block_on(halt) {
        ap_api::KillAnswer::Set { level, .. } => assert_eq!(level, "halt"),
        other => panic!("the app may halt trading, got {other:?}"),
    }
    let (output, tail) = sandbox.json(&["audit", "tail", "-n", "50", "--store", store]);
    assert!(output.status.success(), "{}", text(&output));
    let entries = tail["data"]["events"].as_array().unwrap();
    let last = entries.last().unwrap();
    assert_eq!(last["kind"], "KILL_SWITCH_SET", "{tail}");
    assert_eq!(last["client"], "app", "{tail}");
}

/// A daemon applies the limits it started with. Editing the file does not change
/// them, so showing the file's would be wrong exactly when somebody looks (B-69).
#[test]
fn risk_show_reports_the_limits_the_daemon_enforces() {
    let sandbox = Sandbox::new("limits");
    sandbox.limit_orders_to(4_000);
    let mut daemon = sandbox.start_daemon();
    assert_eq!(sandbox.shown_limit(), ("4000".to_owned(), Value::Null));

    sandbox.limit_orders_to(9_000);
    let store = sandbox.store_arg();
    sandbox.run(&["mark", "set", "BTC", "60000", "--store", store]);
    let order = sandbox.run(&["order", "preview", "BTC", "buy", "0.1", "--store", store]);
    assert_eq!(order.status.code(), Some(2), "$6,000: {}", text(&order));
    let (limit, note) = sandbox.shown_limit();
    assert_eq!(limit, "4000", "the daemon just refused more than this");
    assert!(note.to_string().contains("restart"), "{note}");
    let human = sandbox.run(&["risk", "show", "--store", sandbox.store_arg()]);
    for part in ["max order $4000", "restart"] {
        assert!(text(&human).contains(part), "{part}: {}", text(&human));
    }
    // The switch is ledger state and does not make the limits look edited.
    sandbox.limit_orders_to(4_000);
    sandbox.run(&["kill", "halt", "--store", sandbox.store_arg()]);
    assert_eq!(sandbox.shown_limit(), ("4000".to_owned(), Value::Null));

    // Without a daemon the file is what the next one will apply.
    sandbox.limit_orders_to(9_000);
    daemon.kill();
    assert_eq!(sandbox.shown_limit(), ("9000".to_owned(), Value::Null));
}

/// A daemon that cannot name its limits: one from before `risk.status`, and one
/// that hangs.
#[test]
fn risk_show_says_when_the_daemon_does_not_name_its_limits() {
    struct Mute {
        hangs: bool,
    }
    impl Handler for Mute {
        fn handle(&self, _: ipc::Client, method: &str, _: Value) -> Result<Value, RpcError> {
            if self.hangs {
                std::thread::sleep(Duration::from_secs(60));
            }
            Err(RpcError::method_not_found(method))
        }
    }

    for (hangs, why) in [(false, "older version"), (true, "no answer")] {
        let sandbox = Sandbox::new("mute");
        sandbox.limit_orders_to(4_000);
        let store = sandbox.store_arg();
        sandbox.run(&["mark", "set", "BTC", "60000", "--store", store]);

        let endpoint = Endpoint::for_store(&sandbox.store);
        let served = endpoint.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(ipc::serve(&served, Arc::new(Mute { hangs })))
        });
        assert!(wait_until(READY_TIMEOUT, || ipc::is_live(&endpoint)));

        let (limit, note) = sandbox.shown_limit();
        assert_eq!(limit, "4000", "the file is all there is to show");
        let note = note.to_string();
        assert!(note.contains(why), "{note}");
        assert!(note.contains("may enforce other limits"), "{note}");
    }
}

#[test]
fn a_second_daemon_cannot_own_the_same_store() {
    let sandbox = Sandbox::new("second-owner");
    let store = sandbox.store_arg();
    let _first = sandbox.start_daemon();

    // One writer is the rule the whole ledger rests on: a second daemon on the
    // same ledger must exit, not run beside the first and interleave writes.
    let log = File::create(sandbox.root.join("second-daemon.log")).unwrap();
    let errors = log.try_clone().unwrap();
    let mut command = sandbox.command(&["daemon", "run", "--store", store]);
    command.stdout(log).stderr(errors).stdin(Stdio::null());
    let mut second = command.spawn().unwrap();

    let mut status = None;
    let exited = wait_until(READY_TIMEOUT, || {
        status = second.try_wait().unwrap();
        status.is_some()
    });
    if !exited {
        let _ = second.kill();
        let _ = second.wait();
    }
    let second_log =
        std::fs::read_to_string(sandbox.root.join("second-daemon.log")).unwrap_or_default();
    assert!(
        exited,
        "a second daemon kept running beside the first; its log:\n{second_log}"
    );
    let status = status.expect("the second daemon's exit status");
    assert!(
        !status.success(),
        "a second daemon must not own a store another daemon owns; its log:\n{second_log}"
    );

    // The first daemon is unharmed.
    assert!(
        sandbox
            .run(&["daemon", "status", "--store", store])
            .status
            .success(),
        "the first daemon stopped answering"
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
