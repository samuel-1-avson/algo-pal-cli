//! End-to-end lifecycle of the real `algopal` binary (REM-T14).
//!
//! One test drives a scratch installation through the whole operator
//! lifecycle against a fresh ledger:
//!
//! 1. `config validate` with `ALGOPAL_HISTORY_DIR` set and a non-UTC zone.
//! 2. `mark set` on a store that has never seen an order, then `risk show`,
//!    which must answer an unrolled baseline and exit `0` (audit P2-1).
//! 3. Offline `order preview` -> `order confirm`, reaching `SUBMITTED`.
//! 4. `daemon run` rehydrates the offline order and fills it.
//! 5. `kill halt` makes the same account refuse a new order with exit `2`;
//!    `kill off` resumes trading (kill is account-wide, D-REM-2).
//! 6. `daemon stop`, then `audit verify` reports an intact chain.
//!
//! Every child is killed and every temporary directory removed on the way out,
//! including when an assertion fails: the sandbox owns the directory and the
//! daemon handle owns the child process, and both clean up in `Drop`.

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

/// How long a rehydrated order may take to fill once the venue pumps.
const FILL_TIMEOUT: Duration = Duration::from_secs(30);

/// How long `daemon stop` may take to end the child process.
const STOP_TIMEOUT: Duration = Duration::from_secs(20);

/// The non-UTC trading-day zone the scratch configuration selects.
const TIMEZONE: &str = "America/New_York";

/// A throwaway installation: config, data, history, logs and one ledger.
struct Sandbox {
    root: PathBuf,
    store: PathBuf,
    history: PathBuf,
}

impl Sandbox {
    /// Create a scratch installation whose `config.toml` selects `timezone`.
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-lifecycle-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["config", "data", "cache", "logs", "history"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(
            root.join("config").join("config.toml"),
            format!("mode = \"paper\"\ntimezone = \"{TIMEZONE}\"\n"),
        )
        .unwrap();
        Self {
            store: root.join("data").join("ledger.sqlite"),
            history: root.join("history"),
            root,
        }
    }

    /// The ledger path as a CLI argument.
    fn store_arg(&self) -> &str {
        self.store.to_str().unwrap()
    }

    /// The history directory as a CLI argument.
    fn history_arg(&self) -> &str {
        self.history.to_str().unwrap()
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

    /// Run one command with the sandbox environment plus `extra`.
    fn run_with_env(&self, args: &[&str], extra: &[(&str, &str)]) -> Output {
        let mut command = self.command(args);
        for (key, value) in extra {
            command.env(key, value);
        }
        command.output().unwrap()
    }

    /// Run one command with the sandbox environment.
    fn run(&self, args: &[&str]) -> Output {
        self.run_with_env(args, &[])
    }

    /// Run with `--json` first and parse the one envelope.
    fn json(&self, args: &[&str]) -> (Output, Value) {
        let output = self.run(&prepend_json(args));
        let value = parse(&output);
        (output, value)
    }

    /// Start `daemon run` on this ledger and wait until it answers status.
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

    /// Contents of the daemon's stdout/stderr log, for failure messages.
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
    /// Wait for the child to exit after `daemon stop`, reaping it.
    fn wait_for_exit(&mut self, timeout: Duration) -> bool {
        let Some(mut child) = self.child.take() else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return true,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                _ => {
                    self.child = Some(child);
                    return false;
                }
            }
        }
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

/// `--json` followed by `args`.
fn prepend_json<'a>(args: &'a [&'a str]) -> Vec<&'a str> {
    let mut full = vec!["--json"];
    full.extend_from_slice(args);
    full
}

/// Parse stdout as the single CLI JSON envelope.
fn parse(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(stdout.trim()).unwrap_or_else(|error| {
        panic!("stdout is not one JSON object ({error}):\n{}", text(output))
    })
}

/// Stdout and stderr of a finished command, for assertion messages.
fn text(output: &Output) -> String {
    format!(
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The intent id `order preview` returned.
fn intent_id(preview: &Value) -> String {
    preview["data"]["intentId"]
        .as_str()
        .unwrap_or_else(|| panic!("preview has no intentId: {preview}"))
        .to_owned()
}

/// The ordered `kind`s in an `audit tail` payload.
fn tail_kinds(tail: &Value) -> Vec<String> {
    tail["data"]["events"]
        .as_array()
        .map(|events| {
            events
                .iter()
                .filter_map(|event| event["kind"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Run one `algopal` invocation and assert its exit code.
fn expect_exit(output: &Output, code: i32, what: &str) -> Value {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{what} must exit {code}:\n{}",
        text(output)
    );
    parse(output)
}

#[test]
fn daemon_rotate_auth_replaces_both_token_files_and_keeps_serving() {
    use ap_api::ipc::{Client, Endpoint};

    let sandbox = Sandbox::new("rotate-auth");
    let store = sandbox.store_arg();
    let mut daemon = sandbox.start_daemon();
    let endpoint = Endpoint::for_store(&sandbox.store);
    let old_cli = std::fs::read(endpoint.token_path_for(Client::CommandLine)).unwrap();
    let old_app = std::fs::read(endpoint.token_path_for(Client::App)).unwrap();

    let (rotated_output, rotated) = sandbox.json(&["daemon", "rotate-auth", "--store", store]);
    expect_exit(&rotated_output, 0, "daemon rotate-auth");
    assert_eq!(rotated["data"]["rotated"], true, "{rotated}");
    assert!(
        rotated["data"]["graceSeconds"].as_u64().unwrap() > 0,
        "{rotated}"
    );

    let new_cli = std::fs::read(endpoint.token_path_for(Client::CommandLine)).unwrap();
    let new_app = std::fs::read(endpoint.token_path_for(Client::App)).unwrap();
    assert_ne!(old_cli, new_cli, "the command key must change");
    assert_ne!(old_app, new_app, "the app key must change");
    assert!(!new_cli.is_empty() && !new_app.is_empty());

    // The CLI reads the new key on its next connection, and the daemon still serves.
    let (status_output, status) = sandbox.json(&["daemon", "status", "--store", store]);
    expect_exit(&status_output, 0, "daemon status after rotation");
    assert_eq!(status["status"], "ok", "{status}");
    let rotation_log = sandbox.daemon_log();
    assert!(
        rotation_log.contains("\"event\":\"security.auth_rotated\""),
        "rotation must emit security.auth_rotated: {rotation_log}"
    );

    let (stop_output, _) = sandbox.json(&["daemon", "stop", "--store", store]);
    expect_exit(&stop_output, 0, "daemon stop");
    assert!(
        daemon.wait_for_exit(STOP_TIMEOUT),
        "daemon did not stop after rotation; log:\n{}",
        sandbox.daemon_log()
    );
    let final_log = sandbox.daemon_log();
    for raw in [&old_cli, &new_cli, &old_app, &new_app] {
        let rendered = String::from_utf8_lossy(raw);
        assert!(
            !final_log.contains(rendered.as_ref()),
            "the daemon log must never contain a token"
        );
    }
}

#[test]
fn the_full_cli_lifecycle_holds_on_a_fresh_store() {
    let sandbox = Sandbox::new("lifecycle");
    let store = sandbox.store_arg();
    let history = sandbox.history_arg().to_owned();

    // 1. Configuration: ALGOPAL_HISTORY_DIR is accepted, and the configured
    //    IANA zone is what `config validate` reports.
    let validate = sandbox.run_with_env(
        &prepend_json(&["config", "validate"]),
        &[("ALGOPAL_HISTORY_DIR", history.as_str())],
    );
    let validate = expect_exit(&validate, 0, "config validate");
    assert_eq!(validate["status"], "ok", "{validate}");
    assert_eq!(validate["data"]["timezone"], TIMEZONE, "{validate}");
    assert_eq!(validate["data"]["configFilePresent"], true, "{validate}");

    // An empty ALGOPAL_HISTORY_DIR is an invalid configuration that names the
    // variable (REM-T11), not a silent fallback. `sql` resolves the history
    // root before it opens DuckDB, so the refusal is observable offline.
    let empty_history =
        sandbox.run_with_env(&prepend_json(&["sql"]), &[("ALGOPAL_HISTORY_DIR", "")]);
    assert_eq!(
        empty_history.status.code(),
        Some(1),
        "an empty ALGOPAL_HISTORY_DIR must be refused:\n{}",
        text(&empty_history)
    );
    assert!(
        text(&empty_history).contains("ALGOPAL_HISTORY_DIR"),
        "the refusal must name ALGOPAL_HISTORY_DIR:\n{}",
        text(&empty_history)
    );

    // 2. A fresh store: `mark set` opens the account and records one mark, but
    //    nothing has rolled a trading day yet. `risk show` must still answer,
    //    with an honest unrolled baseline, and exit 0 (audit P2-1).
    let (mark_output, mark) = sandbox.json(&["mark", "set", "BTC", "60000", "--store", store]);
    expect_exit(&mark_output, 0, "mark set");
    assert_eq!(mark["data"]["price"], "60000", "{mark}");

    let (risk_output, risk) = sandbox.json(&["risk", "show", "--store", store]);
    expect_exit(&risk_output, 0, "risk show on a fresh store");
    assert_eq!(risk["status"], "ok", "{risk}");
    assert_eq!(risk["data"]["dayRolled"], false, "{risk}");
    assert_eq!(risk["data"]["dailyPnl"], "0", "{risk}");
    assert!(
        risk["data"]["portfolio"].is_null(),
        "an unrolled store must not invent a portfolio: {risk}"
    );
    assert_eq!(risk["data"]["valuation"]["cash"], "100000", "{risk}");
    assert_eq!(risk["data"]["valuation"]["equity"], "100000", "{risk}");
    assert_eq!(risk["data"]["day"]["timezone"], TIMEZONE, "{risk}");
    assert_eq!(risk["data"]["policySource"], "config", "{risk}");

    // 3. Offline preview and confirm: the first preview rolls the trading day,
    //    the confirm submits a market order that no venue is running yet.
    let (preview_output, preview) =
        sandbox.json(&["order", "preview", "BTC", "buy", "0.01", "--store", store]);
    expect_exit(&preview_output, 0, "offline order preview");
    assert_eq!(preview["data"]["approved"], true, "{preview}");
    let intent = intent_id(&preview);

    let (confirm_output, confirm) = sandbox.json(&["order", "confirm", &intent, "--store", store]);
    expect_exit(&confirm_output, 0, "offline order confirm");
    assert_eq!(confirm["data"]["outcome"], "submitted", "{confirm}");
    assert_eq!(confirm["data"]["order"]["phase"], "SUBMITTED", "{confirm}");
    let order_id = confirm["data"]["orderId"].as_str().unwrap().to_owned();

    // The trading day now exists, so `risk show` reports the rolled view.
    let (rolled_output, rolled) = sandbox.json(&["risk", "show", "--store", store]);
    expect_exit(&rolled_output, 0, "risk show after the first preview");
    assert_eq!(rolled["data"]["dayRolled"], true, "{rolled}");
    assert!(!rolled["data"]["portfolio"].is_null(), "{rolled}");

    // 4. Start the daemon on the same ledger. Its restore must rehydrate the
    //    SUBMITTED order and the paper venue must fill it.
    let mut daemon = sandbox.start_daemon();
    let filled = wait_until(FILL_TIMEOUT, || {
        let (_, tail) = sandbox.json(&["audit", "tail", "-n", "200", "--store", store]);
        tail_kinds(&tail).iter().any(|kind| kind == "ORDER_FILLED")
    });
    assert!(
        filled,
        "the daemon never filled the offline order (order {order_id}); its log:\n{}",
        sandbox.daemon_log()
    );

    // 5. The kill switch is account-wide (D-REM-2): `--book manual` changes
    //    nothing about its reach, and the next order is refused with exit 2.
    let (halt_output, halt) = sandbox.json(&["kill", "halt", "--book", "manual", "--store", store]);
    expect_exit(&halt_output, 0, "kill halt");
    assert_eq!(halt["data"]["level"], "halt", "{halt}");

    let (refused_output, refused) =
        sandbox.json(&["order", "preview", "BTC", "buy", "0.01", "--store", store]);
    expect_exit(&refused_output, 2, "order preview under kill halt");
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("kill switch")),
        "the refusal must name the kill switch: {refused}"
    );

    // `kill off` resumes trading on the same account.
    let (off_output, off) = sandbox.json(&["kill", "off", "--store", store]);
    expect_exit(&off_output, 0, "kill off");
    assert_eq!(off["data"]["level"], "off", "{off}");

    // 6. Stop the daemon, prove the child is gone, and verify the chain.
    let (stop_output, stop) = sandbox.json(&["daemon", "stop", "--store", store]);
    expect_exit(&stop_output, 0, "daemon stop");
    assert_eq!(stop["data"]["stopping"], true, "{stop}");
    assert!(
        daemon.wait_for_exit(STOP_TIMEOUT),
        "the daemon answered `stop` but kept running; its log:\n{}",
        sandbox.daemon_log()
    );

    let (verify_output, verify) = sandbox.json(&["audit", "verify", "--store", store]);
    expect_exit(&verify_output, 0, "audit verify");
    assert_eq!(verify["data"]["present"], true, "{verify}");
    assert_eq!(verify["data"]["intact"], true, "{verify}");
    assert!(
        verify["data"]["head"]["seq"].as_u64().unwrap() > 0,
        "{verify}"
    );
}
