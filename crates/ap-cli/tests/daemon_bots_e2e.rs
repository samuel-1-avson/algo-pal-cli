//! Bots and the engine, end to end through the real binary (P5b-E07).
//!
//! The daemon owns the bot registry, so every command here is a routed
//! request. The test proves the whole surface against one running daemon:
//!
//! 1. `bots create` makes an inert bot; `bots list` and `bots info` see it.
//! 2. The lifecycle commands walk it through `running`, `paused`, `running`,
//!    and `halt` records its reason.
//! 3. `engine pause`/`resume` move every bot the table accepts, and
//!    `engine status` counts them.
//! 4. The registry survives a daemon restart, and a halted bot stays halted —
//!    `bots start` on it is refused, not silently ignored.
//! 5. `bots logs` is still a stub: it refuses with the phase, because an empty
//!    log would read as "nothing happened".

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

/// How long `daemon stop` may take to end the child process.
const STOP_TIMEOUT: Duration = Duration::from_secs(20);

/// A throwaway installation: config, data, cache and logs.
struct Sandbox {
    root: PathBuf,
    store: PathBuf,
}

impl Sandbox {
    /// Create a scratch installation.
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-bots-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["config", "data", "cache", "logs"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(
            root.join("config").join("config.toml"),
            "mode = \"paper\"\n",
        )
        .unwrap();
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

    /// Run one command with the sandbox environment.
    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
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

#[test]
fn shadow_arena_cli_validates_and_restores_candidates() {
    let sandbox = Sandbox::new("shadow-arena");
    let store = sandbox.store_arg();
    let drafts = sandbox.root.join("data/strategies/drafts");
    std::fs::create_dir_all(&drafts).unwrap();
    let draft = drafts.join("candidate.yaml");
    let (scaffold, _) = sandbox.json(&[
        "strategy",
        "new",
        "candidate",
        "--out",
        draft.to_str().unwrap(),
    ]);
    expect_exit(&scaffold, 0, "create a candidate draft");

    let mut daemon = sandbox.start_daemon();
    let (single, _) = sandbox.json(&[
        "bots",
        "create",
        "single",
        "--shadow",
        "ema_crossover",
        "--store",
        store,
    ]);
    expect_exit(&single, 1, "refuse one candidate");
    let (duplicate, _) = sandbox.json(&[
        "bots",
        "create",
        "duplicate",
        "--shadow",
        "ema_crossover",
        "--shadow",
        "ema_crossover",
        "--store",
        store,
    ]);
    expect_exit(&duplicate, 1, "refuse duplicate candidates");

    let (output, created) = sandbox.json(&[
        "bots",
        "create",
        "shadow",
        "--shadow",
        "draft:candidate",
        "--shadow",
        "macd_momentum",
        "--store",
        store,
    ]);
    expect_exit(&output, 0, "create a bot with valid candidates");
    let id = bot_id(&created);
    expect_exit(
        &sandbox.json(&["daemon", "stop", "--store", store]).0,
        0,
        "stop the first daemon",
    );
    assert!(daemon.wait_for_exit(STOP_TIMEOUT));

    // A running trial uses the recorded candidate, even if the draft changes.
    std::fs::write(draft, "invalid draft").unwrap();
    let mut daemon = sandbox.start_daemon();
    let (output, info) = sandbox.json(&["bots", "info", &id, "--store", store]);
    expect_exit(&output, 0, "read restored shadow scoreboard");
    assert_eq!(info["data"]["shadow"]["barsCompared"], 0);
    let candidates = info["data"]["shadow"]["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0]["strategy"], "draft:candidate");
    assert_eq!(candidates[1]["strategy"], "macd_momentum");
    expect_exit(
        &sandbox.json(&["daemon", "stop", "--store", store]).0,
        0,
        "stop the restored daemon",
    );
    assert!(daemon.wait_for_exit(STOP_TIMEOUT));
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

/// The bot id a create or control reply carries.
fn bot_id(reply: &Value) -> String {
    reply["data"]["bot"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("reply has no bot id: {reply}"))
        .to_owned()
}

#[test]
fn bots_and_the_engine_are_owned_by_the_daemon() {
    let sandbox = Sandbox::new("bots");
    let store = sandbox.store_arg();

    // Every bot command needs the daemon that owns the registry.
    let (unowned_output, unowned) = sandbox.json(&["bots", "list"]);
    assert_eq!(
        unowned_output.status.code(),
        Some(3),
        "bots list without a daemon must refuse:\n{}",
        text(&unowned_output)
    );
    assert_eq!(unowned["ok"], false, "{unowned}");

    let mut daemon = sandbox.start_daemon();

    // 1. Create: inert until started, and the reply is the whole view.
    let (create_output, created) = sandbox.json(&[
        "bots",
        "create",
        "alpha",
        "--symbol",
        "BTC",
        "--timeframe",
        "1m",
        "--qty",
        "0.01",
        "--store",
        store,
    ]);
    expect_exit(&create_output, 0, "bots create");
    assert_eq!(created["data"]["bot"]["state"], "created", "{created}");
    assert_eq!(created["data"]["bot"]["symbol"], "BTC/USD", "{created}");
    assert_eq!(created["data"]["bot"]["timeframe"], "1m", "{created}");
    assert_eq!(created["data"]["bot"]["qty"], "0.01", "{created}");
    let id = bot_id(&created);

    let (list_output, listed) = sandbox.json(&["bots", "list", "--store", store]);
    expect_exit(&list_output, 0, "bots list");
    let bots = listed["data"]["bots"].as_array().unwrap();
    assert_eq!(bots.len(), 1, "{listed}");
    assert_eq!(bots[0]["id"], id, "{listed}");

    let (info_output, info) = sandbox.json(&["bots", "info", &id, "--store", store]);
    expect_exit(&info_output, 0, "bots info");
    assert_eq!(info["data"]["bot"]["name"], "alpha", "{info}");

    // 2. The lifecycle through the routed controls.
    let (start_output, started) = sandbox.json(&["bots", "start", &id, "--store", store]);
    expect_exit(&start_output, 0, "bots start");
    assert_eq!(started["data"]["bot"]["state"], "running", "{started}");

    let (pause_output, paused) = sandbox.json(&["bots", "pause", &id, "--store", store]);
    expect_exit(&pause_output, 0, "bots pause");
    assert_eq!(paused["data"]["bot"]["state"], "paused", "{paused}");

    let (resume_output, resumed) = sandbox.json(&["bots", "resume", &id, "--store", store]);
    expect_exit(&resume_output, 0, "bots resume");
    assert_eq!(resumed["data"]["bot"]["state"], "running", "{resumed}");

    // 3. Engine-wide controls take the same table.
    let (engine_pause_output, engine_paused) = sandbox.json(&["engine", "pause", "--store", store]);
    expect_exit(&engine_pause_output, 0, "engine pause");
    assert_eq!(
        engine_paused["data"]["changed"].as_array().unwrap().len(),
        1,
        "{engine_paused}"
    );

    let (status_output, status) = sandbox.json(&["engine", "status", "--store", store]);
    expect_exit(&status_output, 0, "engine status");
    assert_eq!(status["data"]["total"], 1, "{status}");
    assert_eq!(status["data"]["paused"], 1, "{status}");

    let (engine_resume_output, engine_resumed) =
        sandbox.json(&["engine", "resume", "--store", store]);
    expect_exit(&engine_resume_output, 0, "engine resume");
    assert_eq!(
        engine_resumed["data"]["changed"].as_array().unwrap().len(),
        1,
        "{engine_resumed}"
    );

    // Halt records why, and the table makes it terminal.
    let (halt_output, halted) = sandbox.json(&[
        "bots",
        "halt",
        &id,
        "--reason",
        "operator drill",
        "--store",
        store,
    ]);
    expect_exit(&halt_output, 0, "bots halt");
    assert_eq!(halted["data"]["bot"]["state"], "halted", "{halted}");
    assert_eq!(
        halted["data"]["bot"]["haltReason"], "operator drill",
        "{halted}"
    );

    let (restart_output, restart) = sandbox.json(&["bots", "start", &id, "--store", store]);
    assert_eq!(
        restart_output.status.code(),
        Some(1),
        "a halted bot must not start again:\n{}",
        text(&restart_output)
    );
    assert_eq!(restart["ok"], false, "{restart}");

    // 4. The registry survives a daemon restart.
    let (stop_output, stop) = sandbox.json(&["daemon", "stop", "--store", store]);
    expect_exit(&stop_output, 0, "daemon stop");
    assert!(stop["data"]["stopping"].as_bool().unwrap(), "{stop}");
    assert!(
        daemon.wait_for_exit(STOP_TIMEOUT),
        "the daemon never exited; its log:\n{}",
        sandbox.daemon_log()
    );

    let mut daemon = sandbox.start_daemon();
    let (relist_output, relisted) = sandbox.json(&["bots", "list", "--store", store]);
    expect_exit(&relist_output, 0, "bots list after a restart");
    let bots = relisted["data"]["bots"].as_array().unwrap();
    assert_eq!(bots.len(), 1, "{relisted}");
    assert_eq!(bots[0]["id"], id, "{relisted}");
    assert_eq!(bots[0]["state"], "halted", "{relisted}");
    assert_eq!(bots[0]["haltReason"], "operator drill", "{relisted}");

    // Clearing the halt is the operator's way back: it leaves the bot paused
    // with no stale reason, and a paused bot resumes.
    let (clear_output, cleared) = sandbox.json(&["bots", "clear-halt", &id, "--store", store]);
    expect_exit(&clear_output, 0, "bots clear-halt");
    assert_eq!(cleared["data"]["bot"]["state"], "paused", "{cleared}");
    assert_eq!(
        cleared["data"]["bot"]["haltReason"], "operator drill",
        "a cleared halt still remembers why it happened: {cleared}"
    );

    let (resume_output, resumed) = sandbox.json(&["bots", "resume", &id, "--store", store]);
    expect_exit(&resume_output, 0, "bots resume after a cleared halt");
    assert_eq!(resumed["data"]["bot"]["state"], "running", "{resumed}");

    // 5. `bots logs` reads this bot's persisted ledger events while the
    // daemon is still running.
    let (logs_output, logs) = sandbox.json(&["bots", "logs", &id, "--store", store]);
    assert_eq!(
        logs_output.status.code(),
        Some(0),
        "bots logs must read the ledger while the daemon runs:\n{}",
        text(&logs_output)
    );
    assert_eq!(logs["status"], "ok", "{logs}");
    assert_eq!(logs["data"]["present"], true, "{logs}");
    assert!(
        logs["data"]["events"].is_array(),
        "bots logs must return an event array even when the bot has not traded: {logs}"
    );

    daemon.kill();
}

/// F06: the disk refuses the bot list, the bot stops all the same, and the process
/// dies before it could save that.
#[test]
fn a_stop_that_could_not_be_saved_survives_a_killed_daemon() {
    let sandbox = Sandbox::new("bots-unsaved");
    let store = sandbox.store_arg();
    let mut daemon = sandbox.start_daemon();
    let (output, created) = sandbox.json(&[
        "bots",
        "create",
        "unsaved",
        "--timeframe",
        "1m",
        "--store",
        store,
    ]);
    expect_exit(&output, 0, "bots create");
    let id = bot_id(&created);
    let (output, _) = sandbox.json(&["bots", "start", &id, "--store", store]);
    expect_exit(&output, 0, "bots start");

    // A folder where the list's temporary file goes.
    let blocked = sandbox.root.join("data/ledger.sqlite.bots.json.tmp");
    std::fs::create_dir(&blocked).unwrap();
    let (output, stopped) = sandbox.json(&["bots", "stop", &id, "--store", store]);
    expect_exit(&output, 0, "bots stop");
    assert_eq!(stopped["data"]["bot"]["state"], "stopped", "{stopped}");
    let warning = stopped["data"]["warning"].as_str().unwrap_or_default();
    assert!(warning.contains("could not be saved"), "{stopped}");
    let alerted = wait_until(Duration::from_secs(10), || {
        let status = sandbox.run(&["daemon", "status", "--store", store]);
        text(&status).contains("ALERT Bot list not saved")
    });
    assert!(alerted, "{}", sandbox.daemon_log());
    // A supervisor restarts a daemon that is not healthy, which would not help.
    let (output, _) = sandbox.json(&["daemon", "health", "--store", store]);
    expect_exit(&output, 0, "daemon health");

    daemon.kill();
    std::fs::remove_dir(&blocked).unwrap();
    let list = sandbox.root.join("data/ledger.sqlite.bots.json");
    let saved = std::fs::read_to_string(list).unwrap();
    assert!(saved.contains("RUNNING"), "the stop is not in it: {saved}");
    let mut daemon = sandbox.start_daemon();
    let (output, listed) = sandbox.json(&["bots", "list", "--store", store]);
    expect_exit(&output, 0, "bots list after the crash");
    let bots = listed["data"]["bots"].as_array().unwrap();
    assert_eq!(bots.len(), 1, "{listed}");
    assert_eq!(bots[0]["state"], "stopped", "{listed}");
    // Whoever did not see the first reply may ask again.
    let (output, again) = sandbox.json(&["bots", "stop", &id, "--store", store]);
    expect_exit(&output, 0, "bots stop, repeated");
    assert!(again["data"]["warning"].is_null(), "{again}");
    daemon.kill();
}

#[test]
fn a_killed_daemon_loses_no_event_and_keeps_its_bots() {
    let sandbox = Sandbox::new("bots-crash");
    let store = sandbox.store_arg();

    let mut daemon = sandbox.start_daemon();

    let (create_output, created) = sandbox.json(&[
        "bots",
        "create",
        "crash",
        "--symbol",
        "BTC",
        "--timeframe",
        "1m",
        "--store",
        store,
    ]);
    expect_exit(&create_output, 0, "bots create");
    let id = bot_id(&created);
    let (start_output, _) = sandbox.json(&["bots", "start", &id, "--store", store]);
    expect_exit(&start_output, 0, "bots start");

    // Marks reach the engine through the daemon: the series is in flight.
    let (mark_output, _) = sandbox.json(&["mark", "set", "BTC", "60000", "--store", store]);
    expect_exit(&mark_output, 0, "mark set");
    let (status_output, status) = sandbox.json(&["engine", "status", "--store", store]);
    expect_exit(&status_output, 0, "engine status");
    assert_eq!(status["data"]["running"], 1, "{status}");
    assert_eq!(
        status["data"]["series"][0]["symbol"], "BTC/USD",
        "the mark must reach the bar builder: {status}"
    );

    // A crash, not a stop: the child gets no chance to flush anything.
    daemon.kill();

    let mut daemon = sandbox.start_daemon();
    let (verify_output, verify) = sandbox.json(&["audit", "verify", "--store", store]);
    expect_exit(&verify_output, 0, "audit verify after a crash");
    assert_eq!(verify["data"]["intact"], true, "{verify}");

    let (info_output, info) = sandbox.json(&["bots", "info", &id, "--store", store]);
    expect_exit(&info_output, 0, "bots info after a crash");
    assert_eq!(info["data"]["bot"]["state"], "running", "{info}");

    daemon.kill();
}
