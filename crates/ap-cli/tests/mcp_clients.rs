//! M-01: the owner decides which MCP clients may talk to the daemon, and such a
//! client only reads. `algopal mcp serve` is how it asks.
//!
//! Every test runs the real binary with `ALGOPAL_*_DIR` pointed at a private
//! temporary directory, so the suite never touches the operator's ledger.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ap_api::ipc::{self, Client, Endpoint, Handler, IpcError, McpClient, RpcError};
use ap_core::enums::{ProviderId, Timeframe};
use jiff::Timestamp;
use serde_json::{Value, json};

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// How long a daemon may take to start, and to follow a change.
const PATIENCE: Duration = Duration::from_secs(20);

/// A temporary data directory with one ledger and a hermetic configuration.
struct Sandbox {
    root: PathBuf,
    daemon: Option<Child>,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-mcp-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data")).unwrap();
        Self { root, daemon: None }
    }

    fn ledger(&self) -> PathBuf {
        self.root.join("data").join("ledger.sqlite")
    }

    fn endpoint(&self) -> Endpoint {
        Endpoint::for_store(&self.ledger())
    }

    /// The file that says who has access.
    fn list(&self) -> PathBuf {
        self.root
            .join("data")
            .join("ledger.sqlite.mcp-clients.json")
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

    /// Runs with `--json`: the exit status and the one envelope.
    fn json(&self, args: &[&str]) -> (i32, Value) {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.run(&full);
        let envelope = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("not one JSON object ({error}): {}", text(&output)));
        (output.status.code().unwrap(), envelope)
    }

    /// The same for a command that must work: its data.
    fn data(&self, args: &[&str]) -> Value {
        let (exit, envelope) = self.json(args);
        assert_eq!(exit, 0, "{args:?}: {envelope}");
        envelope["data"].clone()
    }

    fn grant(&self, name: &str) -> McpClient {
        let granted = self.data(&["mcp", "clients", "grant", name]);
        McpClient {
            name: granted["client"]["name"].as_str().unwrap().parse().unwrap(),
            id: granted["client"]["id"].as_str().unwrap().parse().unwrap(),
        }
    }

    fn start_daemon(&mut self) {
        let log = File::create(self.root.join("daemon.txt")).unwrap();
        let errors = log.try_clone().unwrap();
        let child = self
            .command(&["daemon", "run"])
            .stdout(log)
            .stderr(errors)
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        self.daemon = Some(child);
        let ready = wait_until(|| self.run(&["daemon", "status"]).status.success());
        let said = fs::read_to_string(self.root.join("daemon.txt")).unwrap_or_default();
        assert!(ready, "the daemon never answered: {said}");
    }

    /// Previews and confirms a paper order for BTC.
    fn order(&self, args: &[&str]) {
        let mut preview = vec!["order", "preview", "BTC"];
        preview.extend_from_slice(args);
        let preview = self.data(&preview);
        let intent = preview["intentId"].as_str().unwrap();
        self.data(&["order", "confirm", intent]);
    }

    /// What the daemon wrote to its log file so far.
    fn log(&self) -> String {
        let files = fs::read_dir(self.root.join("logs")).unwrap();
        files
            .map(|file| fs::read_to_string(file.unwrap().path()).unwrap())
            .collect()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Some(mut daemon) = self.daemon.take() {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
        // A killed daemon leaves its keys. The next one on the same ledger removes them.
        let endpoint = self.endpoint();
        runtime().block_on(async { drop(ipc::bind(&endpoint)) });
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn wait_until(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn text(output: &Output) -> String {
    format!(
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Asks the daemon on `endpoint` as `client`.
fn ask(
    endpoint: &Endpoint,
    client: McpClient,
    method: &str,
    params: Value,
) -> Result<Value, IpcError> {
    runtime().block_on(ipc::call_as(endpoint, Client::Mcp(client), method, params))
}

#[test]
fn the_owner_lets_mcp_clients_in_and_shuts_them_out() {
    let sandbox = Sandbox::new("list");
    let none = sandbox.data(&["mcp", "clients", "list"]);
    assert_eq!(none["clients"], json!([]));
    assert!(!sandbox.list().exists(), "looking writes nothing");

    let hermes = sandbox.data(&["mcp", "clients", "grant", "hermes"]);
    assert_eq!(hermes["new"], true, "{hermes}");
    assert_eq!(hermes["client"]["name"], "hermes", "{hermes}");
    assert!(hermes["client"]["grantedAt"].is_string(), "{hermes}");
    assert_eq!(hermes["daemonFollows"], Value::Null, "no daemon runs");
    let again = sandbox.data(&["mcp", "clients", "grant", "hermes"]);
    assert_eq!(again["new"], false, "{again}");
    assert_eq!(again["client"], hermes["client"], "nothing changed");
    sandbox.grant("claude-code");

    let listed = sandbox.data(&["mcp", "clients", "list"]);
    let names: Vec<&str> = listed["clients"]
        .as_array()
        .unwrap()
        .iter()
        .map(|client| client["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["claude-code", "hermes"], "sorted by name");

    let gone = sandbox.data(&["mcp", "clients", "revoke", "hermes"]);
    assert_eq!(gone["revoked"], hermes["client"], "{gone}");
    let (exit, unknown) = sandbox.json(&["mcp", "clients", "revoke", "hermes"]);
    assert_eq!(exit, 1, "{unknown}");
    assert_eq!(unknown["error"]["field"], "name", "{unknown}");
    let back = sandbox.data(&["mcp", "clients", "grant", "hermes"]);
    assert_ne!(back["client"]["id"], hermes["client"]["id"], "a new client");
}

#[test]
fn a_name_that_is_not_plain_is_refused_and_nothing_is_written() {
    let sandbox = Sandbox::new("names");
    for name in ["Hermes", "her mes", "../app", "", "mcp:hermes"] {
        let (exit, refused) = sandbox.json(&["mcp", "clients", "grant", name]);
        assert_eq!(exit, 1, "{name:?}: {refused}");
        assert_eq!(refused["error"]["field"], "name", "{name:?}: {refused}");
    }
    assert!(!sandbox.list().exists());
}

#[test]
fn only_so_many_clients_have_access_at_once() {
    let sandbox = Sandbox::new("many");
    for number in 0..16 {
        sandbox.grant(&format!("client-{number}"));
    }
    let (exit, refused) = sandbox.json(&["mcp", "clients", "grant", "one-more"]);
    assert_eq!(exit, 1, "{refused}");
    assert!(refused.to_string().contains("at most 16"), "{refused}");
    sandbox.data(&["mcp", "clients", "revoke", "client-3"]);
    sandbox.grant("one-more");
}

/// Two ledgers in one folder do not share their clients.
#[test]
fn access_is_for_one_ledger() {
    let sandbox = Sandbox::new("ledgers");
    let other = sandbox.root.join("data").join("other.sqlite");
    let other = other.to_str().unwrap();
    sandbox.data(&["mcp", "clients", "grant", "hermes", "--store", other]);
    let here = sandbox.data(&["mcp", "clients", "list"]);
    assert_eq!(here["clients"], json!([]));
    let there = sandbox.data(&["mcp", "clients", "list", "--store", other]);
    assert_eq!(there["clients"][0]["name"], "hermes");
}

/// The whole of it with a daemon: let in while it runs, read, nothing else, shut out.
#[test]
fn a_running_daemon_lets_an_mcp_client_read_until_it_is_shut_out() {
    let mut sandbox = Sandbox::new("daemon");
    sandbox.start_daemon();
    let marked = sandbox.run(&["mark", "set", "BTC", "60000"]);
    assert!(marked.status.success(), "{}", text(&marked));
    let endpoint = sandbox.endpoint();

    let granted = sandbox.data(&["mcp", "clients", "grant", "hermes"]);
    assert_eq!(granted["daemonFollows"], true, "{granted}");
    let hermes = sandbox.grant("hermes");
    let entries = || sandbox.data(&["audit", "verify"])["checked"].clone();
    let before = entries();

    for (method, params) in [
        ("system.health", json!({})),
        ("account.positions", json!({})),
        ("engine.status", json!({})),
        ("risk.status", json!({})),
    ] {
        let read = ask(&endpoint, hermes, method, params);
        assert!(read.is_ok(), "hermes may read {method}: {read:?}");
    }
    for (method, params) in [
        ("kill.set", json!({ "level": "halt", "reason": "mcp" })),
        ("kill.set", json!({ "level": "off", "reason": "mcp" })),
        ("mark.set", json!({ "symbol": "BTC", "price": "1" })),
        (
            "order.preview",
            json!({
                "book": "MANUAL", "symbol": "BTC/USD", "side": "buy", "orderType": "market",
                "qty": "0.01", "price": null, "reduceOnly": false,
            }),
        ),
        ("engine.control", json!({ "action": "stop" })),
        ("daemon.stop", json!({})),
    ] {
        match ask(&endpoint, hermes, method, params) {
            Err(IpcError::Rpc(error)) => {
                assert_eq!(error.code, ipc::FORBIDDEN, "{method}: {error:?}");
                assert!(error.message.contains("MCP client hermes"), "{error:?}");
            }
            other => panic!("hermes may not call {method}, got {other:?}"),
        }
    }
    // The name of a method can be as long as a whole message.
    let huge = "x".repeat(50_000);
    ask(&endpoint, hermes, &huge, json!({})).unwrap_err();
    assert_eq!(entries(), before, "nothing was written to the ledger");

    let gone = sandbox.data(&["mcp", "clients", "revoke", "hermes"]);
    assert_eq!(gone["daemonFollows"], true, "{gone}");
    match ask(&endpoint, hermes, "system.health", json!({})) {
        Err(IpcError::NoKey { message, .. }) => {
            assert!(message.contains("mcp clients grant hermes"), "{message}");
        }
        other => panic!("hermes has no access any more, got {other:?}"),
    }

    let log = sandbox.log();
    let lines = |what: &str| -> Vec<&str> { log.lines().filter(|it| it.contains(what)).collect() };
    let calls = lines("mcp request");
    assert_eq!(calls.len(), 11, "every request is there: {calls:#?}");
    for field in ["hermes", "tier", "duration_ms", "status"] {
        assert!(
            calls.iter().all(|line| line.contains(field)),
            "{field}: {calls:#?}"
        );
    }
    assert!(calls[0].contains("system.health") && calls[0].contains("ok"));
    let refused = ipc::FORBIDDEN.to_string();
    assert!(calls[4].contains("kill.set") && calls[4].contains(&refused));
    assert!(calls.iter().all(|line| line.len() < 1_000), "{calls:#?}");
    assert_eq!(lines("mcp client let in").len(), 1, "{log}");
    assert_eq!(lines("mcp client shut out").len(), 1, "{log}");
}

/// Who was let in before has a key as soon as the daemon answers. A list that cannot
/// be read lets nobody in.
#[test]
fn a_daemon_starts_with_the_clients_of_its_ledger_and_fails_closed() {
    let mut sandbox = Sandbox::new("start");
    let hermes = sandbox.grant("hermes");
    sandbox.start_daemon();
    let endpoint = sandbox.endpoint();
    assert!(ask(&endpoint, hermes, "system.health", json!({})).is_ok());

    let good = fs::read(sandbox.list()).unwrap();
    let key = endpoint.token_path_for(Client::Mcp(hermes));
    fs::write(sandbox.list(), "{ not a list").unwrap();
    assert!(wait_until(|| !key.exists()), "nobody is let in");
    let answer = ask(&endpoint, hermes, "system.health", json!({}));
    assert!(matches!(answer, Err(IpcError::NoKey { .. })), "{answer:?}");
    assert!(
        sandbox.log().contains("nobody is let in"),
        "{}",
        sandbox.log()
    );
    let (exit, broken) = sandbox.json(&["mcp", "clients", "grant", "other"]);
    assert_eq!(exit, 1, "{broken}");
    assert_eq!(fs::read(sandbox.list()).unwrap(), b"{ not a list");

    // A newer build can mean something by it that this one does not know.
    fs::write(sandbox.list(), r#"{"version":2,"clients":[]}"#).unwrap();
    let (exit, newer) = sandbox.json(&["mcp", "clients", "list"]);
    assert_eq!(exit, 1, "{newer}");
    assert!(newer.to_string().contains("newer build"), "{newer}");

    fs::write(sandbox.list(), good).unwrap();
    assert!(wait_until(|| key.exists()), "the list can be read again");
    assert!(ask(&endpoint, hermes, "system.health", json!({})).is_ok());
}

/// Reads nothing and has let hermes in for good.
struct Deaf;

impl Handler for Deaf {
    fn handle(&self, _: Client, _: &str, _: Value) -> Result<Value, RpcError> {
        Ok(Value::Null)
    }
}

/// Access that a daemon still gives is not taken away, whatever the list says.
#[test]
fn a_revoke_that_the_daemon_does_not_follow_is_a_failure() {
    let sandbox = Sandbox::new("deaf");
    let hermes = sandbox.grant("hermes");
    let endpoint = sandbox.endpoint();
    let (ready, bound) = std::sync::mpsc::channel();
    let stop = Arc::new(tokio::sync::Notify::new());
    let stopped = Arc::clone(&stop);
    let daemon = std::thread::spawn(move || {
        runtime().block_on(async move {
            let listener = ipc::bind(&endpoint).unwrap();
            listener.mcp_keys().set(&[hermes]);
            ready.send(()).unwrap();
            tokio::select! {
                served = listener.run(Arc::new(Deaf)) => served.unwrap(),
                () = stopped.notified() => {}
            }
        });
    });
    bound.recv().unwrap();

    let (exit, failed) = sandbox.json(&["mcp", "clients", "revoke", "hermes"]);
    assert_eq!(exit, 3, "{failed}");
    let message = failed["error"]["message"].as_str().unwrap();
    assert!(message.contains("still"), "{message}");
    assert!(message.contains("algopal daemon stop"), "{message}");
    let left = sandbox.data(&["mcp", "clients", "list"]);
    assert_eq!(left["clients"], json!([]), "the next daemon has no key");

    let ignored = sandbox.data(&["mcp", "clients", "grant", "claude-code"]);
    assert_eq!(ignored["daemonFollows"], false, "{ignored}");
    stop.notify_one();
    daemon.join().unwrap();
}

/// A process that does not outlive its test, whatever happens to that.
struct Started(Child);

impl Drop for Started {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `algopal mcp serve`, started the way an MCP host does it.
struct Host {
    child: Started,
    input: ChildStdin,
    lines: Receiver<String>,
    errors: JoinHandle<String>,
}

impl Host {
    fn start(sandbox: &Sandbox, args: &[&str]) -> Self {
        let mut child = sandbox
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (send, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in output.lines() {
                let _ = send.send(line.unwrap());
            }
        });
        let mut stderr = child.stderr.take().unwrap();
        let errors = std::thread::spawn(move || {
            let mut said = String::new();
            stderr.read_to_string(&mut said).unwrap();
            said
        });
        Self {
            input: child.stdin.take().unwrap(),
            child: Started(child),
            lines,
            errors,
        }
    }

    /// Starts a server for hermes and greets it.
    fn greeted(sandbox: &Sandbox, version: &str) -> Self {
        Self::greeted_for(sandbox, version, "hermes")
    }

    /// Starts a server for one client and greets it.
    fn greeted_for(sandbox: &Sandbox, version: &str, client: &str) -> Self {
        let serve = ["mcp", "serve", "--stdio", "--client", client];
        let mut host = Self::start(sandbox, &serve);
        let greeting = host.ask(
            "initialize",
            &json!({
                "protocolVersion": version, "capabilities": {},
                "clientInfo": { "name": "test-host", "version": "1" },
            }),
        );
        assert_eq!(greeting["result"]["protocolVersion"], version, "{greeting}");
        host.tell(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        host
    }

    fn tell(&mut self, message: &Value) {
        writeln!(self.input, "{message}").unwrap();
        self.input.flush().unwrap();
    }

    /// Sends one request. The next line has to be its answer: nothing else may be on
    /// the standard output of the server.
    fn ask(&mut self, method: &str, params: &Value) -> Value {
        self.tell(&json!({ "jsonrpc": "2.0", "id": 2, "method": method, "params": params }));
        let line = self
            .lines
            .recv_timeout(PATIENCE)
            .unwrap_or_else(|_| panic!("no answer to {method}"));
        let answer: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line}"));
        assert_eq!(answer["jsonrpc"], "2.0", "{answer}");
        assert_eq!(answer["id"], 2, "{answer}");
        answer
    }

    fn call(&mut self, tool: &str, arguments: &Value) -> Value {
        let call = json!({ "name": tool, "arguments": arguments });
        self.ask("tools/call", &call)["result"].clone()
    }

    /// The data of a tool that has to work, inside the envelope of Plan §9.4.
    fn data(&mut self, tool: &str, arguments: &Value) -> Value {
        let result = self.call(tool, arguments);
        assert_eq!(result["isError"], false, "{tool}: {result}");
        result["structuredContent"]["data"].clone()
    }

    fn health(&mut self) -> Value {
        self.call("daemon_health", &json!({}))
    }

    /// What the tool said when it did not work.
    fn refusal(&mut self) -> String {
        let result = self.health();
        assert_eq!(result["isError"], true, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }

    /// Ends the connection. Returns the exit status and what the server logged.
    fn end(self) -> (Option<i32>, String) {
        let Self {
            mut child,
            input,
            lines,
            errors,
        } = self;
        drop(input);
        let mut status = None;
        let ended = wait_until(|| {
            status = child.0.try_wait().unwrap();
            status.is_some()
        });
        drop(child);
        let said = errors.join().unwrap();
        assert!(ended, "the server goes on without a host: {said}");
        let left: Vec<String> = lines.iter().collect();
        assert!(left.is_empty(), "more than the answers: {left:?}");
        (status.unwrap().code(), said)
    }
}

/// The whole of it: a host starts the server, sees the tools, reads the health of the
/// daemon with one, and nothing changes.
#[test]
fn an_mcp_host_reads_the_health_of_the_daemon_and_changes_nothing() {
    let recorded = include_str!("../../ap-mcp/tests/golden/tools_list.response.json");
    let recorded: Value = serde_json::from_str(recorded).unwrap();
    let mut sandbox = Sandbox::new("serve");
    sandbox.start_daemon();
    let marked = sandbox.run(&["mark", "set", "BTC", "60000"]);
    assert!(marked.status.success(), "{}", text(&marked));
    sandbox.grant("hermes");
    let entries = || sandbox.data(&["audit", "verify"])["checked"].clone();
    let before = entries();

    for version in ["2025-06-18", "2025-11-25"] {
        let mut host = Host::greeted(&sandbox, version);
        let tools = host.ask("tools/list", &json!({}));
        assert_eq!(tools, recorded, "the program lists what is recorded");

        let health = host.health();
        assert_eq!(health["isError"], false, "{health}");
        let data = &health["structuredContent"]["data"];
        assert_eq!(data["ok"], true, "{health}");
        assert_eq!(data["version"], env!("CARGO_PKG_VERSION"), "{health}");
        assert!(data["uptimeMs"].is_u64(), "{health}");
        assert!(data["alerts"].is_array(), "{health}");
        assert!(!health.to_string().contains("ledger.sqlite"), "{health}");

        let (exit, said) = host.end();
        assert_eq!(exit, Some(0), "{said}");
        let calls: Vec<&str> = said.lines().filter(|it| it.contains("mcp tool")).collect();
        assert_eq!(calls.len(), 1, "one line for one call: {said}");
        for field in [
            "mcp_client=hermes",
            "tool=\"daemon_health\"",
            "tier=\"T0\"",
            "duration_ms=",
            "response_bytes=",
            "status=\"ok\"",
        ] {
            assert!(calls[0].contains(field), "{field}: {said}");
        }
    }
    assert_eq!(entries(), before, "nothing was written to the ledger");

    let log = sandbox.log();
    let asked: Vec<&str> = log
        .lines()
        .filter(|it| it.contains("mcp request"))
        .collect();
    assert_eq!(asked.len(), 2, "the daemon knows who asked: {log}");
    assert!(
        asked.iter().all(|line| line.contains("hermes")
            && line.contains("system.health")
            && line.contains("ok")),
        "{asked:#?}"
    );
}

/// A strategy text with values that the program changes, and with a field that it ignores.
const GOOD: &str = "\
name: Pullback!
timeframe: 4h
entry:
  conditions: [supertrend_up, RSI_14 <= 40.5]
exit:
  conditions: [close > bb_upper]
risk: { risk_per_trade_percent: 50, take_profit_rr: 2.345, leverage: 3 }
";

/// `strategy_validate` says what `algopal strategy validate` says, and neither it nor
/// `strategy_explain` leaves the text anywhere.
fn a_strategy_text_gets_the_verdict_of_the_command(sandbox: &Sandbox, host: &mut Host) {
    let file = sandbox.root.join("mine.yaml");
    let path = file.to_str().unwrap();
    fs::write(&file, GOOD).unwrap();
    let shown = sandbox.data(&["strategy", "validate", path]);
    let said = host.data("strategy_validate", &json!({ "source": GOOD }));
    assert_eq!(said["valid"], true, "{said}");
    let read = said["strategy"].as_object().unwrap();
    assert_eq!(read.len(), 10, "{said}");
    for (name, value) in read {
        assert_eq!(value, &shown[name], "{name}");
    }

    let bad = GOOD
        .replace("supertrend_up", "go_up")
        .replace("bb_upper", "5");
    fs::write(&file, &bad).unwrap();
    let (exit, refused) = sandbox.json(&["strategy", "validate", path]);
    let said = host.data("strategy_validate", &json!({ "source": bad }));
    assert_eq!((exit != 0, &said["valid"]), (true, &json!(false)), "{said}");
    let errors = said["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 2, "{said}");
    let refused = refused["error"]["message"].as_str().unwrap();
    for error in errors {
        assert!(refused.contains(error.as_str().unwrap()), "{refused}");
    }

    let explained = host.data("strategy_explain", &json!({ "source": GOOD }));
    assert_eq!(
        explained["exit"]["conditions"][0]["condition"],
        "close > bb_upper"
    );
    fs::remove_file(&file).unwrap();
    assert!(!sandbox.root.join("data").join("strategies").exists());
    assert!(!sandbox.log().contains("Pullback"), "{}", sandbox.log());
}

/// The history that a host reads page by page is that of `algopal audit tail`, without
/// the number of the account and without free texts.
fn the_history_is_that_of_the_ledger(sandbox: &Sandbox, host: &mut Host) -> Vec<Value> {
    let shown = sandbox.data(&["audit", "tail", "--limit", "500"]);
    let shown = shown["events"].as_array().unwrap();
    let (mut ask, mut found) = (json!({ "limit": 7 }), Vec::new());
    loop {
        let page = host.data("audit_query", &ask);
        assert_eq!(page["headSeq"], shown.len(), "{page}");
        found.extend(page["entries"].as_array().unwrap().iter().cloned());
        if page["next_cursor"].is_null() {
            break;
        }
        ask["cursor"] = page["next_cursor"].clone();
    }
    assert_eq!(found.len(), shown.len());
    for (entry, shown) in found.iter().zip(shown) {
        for (name, column) in [
            ("seq", "seq"),
            ("at", "at"),
            ("eventType", "kind"),
            ("actor", "actor"),
            ("book", "book"),
            ("epoch", "epoch"),
        ] {
            assert_eq!(entry[name], shown[column], "{name}: {entry}");
        }
        let client = entry["callerClient"].as_str().unwrap_or("unknown");
        assert_eq!(client, shown["client"], "{entry}");
    }

    // The owner asks for an order, and the program fills it.
    let filter = json!({ "event_type": "ORDER_FILLED", "book": "MANUAL", "actor": "SYSTEM" });
    let fills = host.data("audit_query", &filter);
    let fill = &fills["entries"][0]["facts"]["fill"];
    let shown = sandbox.data(&["fills"]);
    assert_eq!(fill["fillPrice"], shown["fills"][0]["price"], "{fills}");
    assert_eq!(fill["feeUsd"], shown["fills"][0]["feeUsd"], "{fills}");
    let intents = host.data("audit_query", &json!({ "event_type": "INTENT_CREATED" }));
    let checks = &intents["entries"][0]["facts"]["intent"]["riskEvaluation"]["checks"];
    assert_eq!(checks[0]["passed"], true, "{intents}");
    assert_eq!(checks[0].as_object().unwrap().len(), 2, "{intents}");
    let nobody = json!({ "caller_client": "mcp:hermes" });
    let nothing = host.data("audit_query", &nobody);
    assert_eq!(nothing["entries"], json!([]), "reading leaves no trace");
    found.push(fills);
    found.push(intents);
    found
}

/// The names and contents of all files of the stored history.
fn stored_history(sandbox: &Sandbox) -> Vec<(PathBuf, Vec<u8>)> {
    let mut folders = vec![sandbox.root.join("data").join("history")];
    let mut found = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.push((path.clone(), fs::read(path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

/// The price is that of the last `algopal mark set`, and the bars are those that
/// `algopal sql` finds. No command loads bars without a venue, so the test stores them.
fn the_market_is_what_is_stored(sandbox: &Sandbox, host: &mut Host) -> [Value; 2] {
    const HOUR_MS: i64 = 3_600_000;
    let quote = host.data("market_quote", &json!({ "symbol": "BTC" }));
    assert_eq!(quote["symbol"], "BTC/USD", "{quote}");
    assert_eq!(quote["price"], "61000", "{quote}");
    assert!(quote["ageMs"].is_u64(), "{quote}");
    assert_eq!(quote["bid"], Value::Null, "nobody published a book");

    let time = |hour: i64| Timestamp::from_millisecond(1_767_225_600_000 + hour * HOUR_MS).unwrap();
    let bars: Vec<ap_data::Bar> = (0..5)
        .map(|hour| ap_data::Bar {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Kraken,
            timeframe: Timeframe::H1,
            open_time: time(hour),
            open: "60000.10".parse().unwrap(),
            high: "60200".parse().unwrap(),
            low: "59800.123456789".parse().unwrap(),
            close: format!("6010{hour}").parse().unwrap(),
            volume: "12.5".parse().unwrap(),
            trades: Some(340),
            received_at: time(hour + 1),
        })
        .collect();
    let store = ap_data::HistoryStore::new(sandbox.root.join("data").join("history"));
    store.append(&bars).unwrap();
    let files = stored_history(sandbox);
    let shown = sandbox.data(&[
        "sql",
        "SELECT open_time_ms, open_exact, high_exact, low_exact, close_exact, volume_exact, \
         trades, venue FROM candles WHERE symbol = 'BTC/USD' AND timeframe = '1h' \
         ORDER BY open_time_ms",
    ]);
    let columns = [
        "time", "open", "high", "low", "close", "volume", "trades", "venue",
    ];
    let plain = |value: &Value| {
        let text = value.as_str().map(str::to_owned);
        text.unwrap_or_else(|| value.to_string())
    };

    let mut ask = json!({
        "symbol": "BTC/USD", "timeframe": "1h", "start": time(0).to_string(), "limit": 2,
    });
    let mut found = Vec::new();
    loop {
        let page = host.data("market_bars", &ask);
        for bar in page["bars"].as_array().unwrap() {
            let mut bar = bar.clone();
            bar["venue"] = page["venue"].clone();
            found.push(json!(columns.map(|name| plain(&bar[name]))));
        }
        if page["next_cursor"].is_null() {
            break;
        }
        ask["cursor"] = page["next_cursor"].clone();
    }
    assert_eq!(found.len(), 5, "{found:?}");
    assert_eq!(json!(found), shown["rows"]);
    let newest = json!({ "symbol": "BTC", "timeframe": "1h", "limit": 1 });
    let newest = host.data("market_bars", &newest);
    assert_eq!(newest["bars"][0]["close"], "60104", "{newest}");
    let nothing = json!({ "symbol": "BTC", "timeframe": "1d" });
    let nothing = host.data("market_bars", &nothing);
    assert_eq!(nothing["venue"], Value::Null, "{nothing}");
    assert!(
        stored_history(sandbox) == files,
        "reading changed the history"
    );
    [quote, newest]
}

/// The JSON document of one reading of the resource at `uri`, checked against
/// `resources/read`.
fn resource(host: &mut Host, uri: &str) -> Value {
    let answer = host.ask("resources/read", &json!({ "uri": uri }));
    assert!(answer.get("error").is_none(), "{uri}: {answer}");
    let contents = answer["result"]["contents"].as_array().unwrap();
    assert_eq!(contents.len(), 1, "{uri}: {answer}");
    assert_eq!(contents[0]["uri"], uri, "{answer}");
    assert_eq!(contents[0]["mimeType"], "application/json", "{answer}");
    serde_json::from_str(contents[0]["text"].as_str().unwrap()).unwrap()
}

/// M-02: what a host reads by a resource URI is what the tools give, the tail goes
/// back from the newest entry of the ledger page by page, and reading leaves no trace.
fn the_resources_are_what_the_tools_give(
    sandbox: &Sandbox,
    host: &mut Host,
    candles_host: &mut Host,
    audit_host: &mut Host,
    account: &Value,
) -> Vec<Value> {
    let listed = host.ask("resources/list", &json!({}));
    let listed = listed["result"]["resources"].as_array().unwrap();
    let uris: Vec<&str> = listed
        .iter()
        .map(|resource| resource["uri"].as_str().unwrap())
        .collect();
    assert_eq!(
        uris,
        [
            "algopal://health",
            "algopal://portfolio",
            "algopal://positions",
            "algopal://orders/open",
            "algopal://audit/tail",
        ],
        "{listed:?}"
    );
    let templated = host.ask("resources/templates/list", &json!({}));
    let templated = templated["result"]["resourceTemplates"].as_array().unwrap();
    let template_uris: Vec<&str> = templated
        .iter()
        .map(|template| template["uriTemplate"].as_str().unwrap())
        .collect();
    assert_eq!(
        template_uris,
        [
            "algopal://strategies/{id}",
            "algopal://market/{symbol}/{timeframe}/candles",
        ],
        "{templated:?}"
    );

    let health = host.data("daemon_health", &json!({}));
    let (mut read, mut shown) = (resource(host, "algopal://health"), health.clone());
    assert!(read["uptimeMs"].is_u64(), "{read}");
    for health in [&mut read, &mut shown] {
        let fields = health.as_object_mut().unwrap();
        fields.remove("uptimeMs");
        fields.remove("heartbeatAt");
    }
    assert_eq!(read, shown);
    assert_eq!(resource(host, "algopal://portfolio"), *account);
    assert_eq!(
        resource(host, "algopal://positions?limit=2"),
        account["positions"]
    );
    assert_eq!(
        resource(host, "algopal://orders/open?limit=2"),
        account["openOrders"]
    );
    let strategy = host.data("strategy_get", &json!({ "id": "ema_crossover" }));
    assert_eq!(
        resource(host, "algopal://strategies/ema_crossover"),
        strategy
    );

    let (one, two) = the_candles_resource_pages_like_market_bars(candles_host);
    the_audit_tail_walks_the_ledger(sandbox, audit_host);

    // Reading leaves no trace in the ledger.
    let reader = "algopal://audit/tail?limit=5&caller_client=mcp%3Ahermes";
    let page = resource(host, reader);
    assert_eq!(page["entries"], json!([]), "reading leaves no trace");

    vec![health, strategy, one, two]
}

/// The bars resource pages with the cursors of `market_bars` and gives the same pages.
fn the_candles_resource_pages_like_market_bars(host: &mut Host) -> (Value, Value) {
    let start = "2026-01-01T00:00:00Z";
    let first = format!("algopal://market/BTC%2FUSD/1h/candles?limit=2&start={start}");
    let one = resource(host, &first);
    let ask = json!({ "symbol": "BTC/USD", "timeframe": "1h", "start": start, "limit": 2 });
    let same_as_tool = |read: &Value, mut tool: Value| {
        let (mut read, tool_as_of) = (read.clone(), tool["asOf"].take());
        assert!(read["asOf"].is_u64(), "{read}");
        assert!(tool_as_of.is_u64(), "{read}");
        read.as_object_mut().unwrap().remove("asOf");
        tool.as_object_mut().unwrap().remove("asOf");
        assert_eq!(read, tool);
        read["next_cursor"].as_str().map(str::to_owned)
    };
    let cursor = same_as_tool(&one, host.data("market_bars", &ask)).unwrap();
    assert_eq!(one["bars"].as_array().unwrap().len(), 2, "{one}");
    let second = format!("{first}&cursor={cursor}");
    let two = resource(host, &second);
    let mut next = ask;
    next["cursor"] = json!(cursor);
    assert_eq!(
        same_as_tool(&two, host.data("market_bars", &next)),
        two["next_cursor"].as_str().map(str::to_owned)
    );
    (one, two)
}

/// The audit tail resource goes back from the newest ledger entry to the oldest,
/// and every entry matches `algopal audit tail`.
fn the_audit_tail_walks_the_ledger(sandbox: &Sandbox, host: &mut Host) {
    let shown = sandbox.data(&["audit", "tail", "--limit", "500"]);
    let shown = shown["events"].as_array().unwrap();
    let mut found = Vec::new();
    let mut uri = "algopal://audit/tail?limit=7".to_owned();
    loop {
        let page = resource(host, &uri);
        assert_eq!(page["headSeq"], shown.len(), "{page}");
        found.extend(page["entries"].as_array().unwrap().iter().cloned());
        match page["next_cursor"].as_str() {
            Some(cursor) => uri = format!("algopal://audit/tail?limit=7&cursor={cursor}"),
            None => break,
        }
    }
    assert_eq!(found.len(), shown.len(), "every entry once");
    found.sort_by_key(|entry| entry["seq"].as_u64().unwrap());
    let rows = u64::try_from(shown.len()).unwrap();
    let seqs: Vec<u64> = found
        .iter()
        .map(|entry| entry["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, (1..=rows).collect::<Vec<u64>>(), "every entry once");
    for (entry, shown) in found.iter().zip(shown) {
        for (name, column) in [
            ("seq", "seq"),
            ("at", "at"),
            ("eventType", "kind"),
            ("actor", "actor"),
            ("book", "book"),
            ("epoch", "epoch"),
        ] {
            assert_eq!(entry[name], shown[column], "{name}: {entry}");
        }
        let client = entry["callerClient"].as_str().unwrap_or("unknown");
        assert_eq!(client, shown["client"], "{entry}");
    }
}

/// M-02: `research_backtest` runs in memory on stored closed bars, states its
/// assumptions, changes neither the history nor the ledger, and leaks no paths.
fn a_backtest_runs_with_stated_assumptions(sandbox: &Sandbox, host: &mut Host) -> Value {
    const QUARTER_MS: i64 = 900_000;
    let time =
        |bar: i64| Timestamp::from_millisecond(1_767_225_600_000 + bar * QUARTER_MS).unwrap();
    let bars: Vec<ap_data::Bar> = (0..80_i64)
        .map(|bar| {
            let wave = ((bar % 24) - 12).abs();
            let base = 59_000_i64 + wave * 300;
            ap_data::Bar {
                symbol: "BTC/USD".to_owned(),
                venue: ProviderId::Kraken,
                timeframe: Timeframe::M15,
                open_time: time(bar),
                open: format!("{base}.00").parse().unwrap(),
                high: format!("{}.00", base + 180).parse().unwrap(),
                low: format!("{}.00", base - 180).parse().unwrap(),
                close: format!("{}.00", base + if bar % 2 == 0 { 75 } else { -55 })
                    .parse()
                    .unwrap(),
                volume: "12.5".parse().unwrap(),
                trades: Some(180),
                received_at: time(bar + 1),
            }
        })
        .collect();
    let store = ap_data::HistoryStore::new(sandbox.root.join("data").join("history"));
    store.append(&bars).unwrap();
    let files = stored_history(sandbox);

    let report = host.data(
        "research_backtest",
        &json!({
            "strategy_ref": "ema_crossover",
            "symbol": "BTC",
            "timeframe": "15m",
            "start": time(0).to_string(),
            "end": time(80).to_string(),
            "initial_cash": "100000.00",
            "fee_bps": "4.0",
            "slippage_bps": "3.0"
        }),
    );
    assert_eq!(report["strategyId"], "ema_crossover", "{report}");
    assert_eq!(report["symbol"], "BTC/USD", "{report}");
    assert_eq!(report["timeframe"], "15m", "{report}");
    assert_eq!(report["venue"], "KRAKEN", "{report}");
    assert_eq!(report["candleCount"], 80, "{report}");
    assert_eq!(report["initialCapital"], "100000.00", "{report}");
    assert_eq!(report["assumptions"]["bars"], "closed_only", "{report}");
    assert_eq!(
        report["assumptions"]["fillTiming"], "next_bar_open",
        "{report}"
    );
    assert_eq!(report["assumptions"]["inMemoryOnly"], true, "{report}");
    assert_eq!(report["assumptions"]["feeBps"], "4.0", "{report}");
    assert_eq!(report["assumptions"]["slippageBps"], "3.0", "{report}");
    assert!(report["metrics"]["sharpeRatio"].is_number(), "{report}");
    assert_eq!(
        report["equityCurve"].as_array().unwrap().len(),
        80,
        "{report}"
    );
    assert!(
        stored_history(sandbox) == files,
        "backtesting changed the history"
    );
    report
}

/// M-02 (Slice 6): `research_walk_forward`, `research_cpcv`, and
/// `research_reality_check` run in memory on stored closed bars, state their
/// assumptions, change neither the history nor the ledger, and leak no paths.
fn research_studies_run_with_stated_assumptions(
    sandbox: &Sandbox,
    walk_forward_host: &mut Host,
    cpcv_host: &mut Host,
    reality_check_host: &mut Host,
) -> [Value; 3] {
    const HOUR_MS: i64 = 3_600_000;
    let time = |bar: i64| Timestamp::from_millisecond(1_767_225_600_000 + bar * HOUR_MS).unwrap();
    let bars: Vec<ap_data::Bar> = (0..320_i64)
        .map(|bar| {
            let wave = ((bar % 28) - 14).abs();
            let base = 58_500_i64 + wave * 320;
            ap_data::Bar {
                symbol: "ETH/USD".to_owned(),
                venue: ProviderId::Kraken,
                timeframe: Timeframe::H1,
                open_time: time(bar),
                open: format!("{base}.00").parse().unwrap(),
                high: format!("{}.00", base + 200).parse().unwrap(),
                low: format!("{}.00", base - 200).parse().unwrap(),
                close: format!("{}.00", base + if bar % 2 == 0 { 85 } else { -65 })
                    .parse()
                    .unwrap(),
                volume: "14.0".parse().unwrap(),
                trades: Some(195),
                received_at: time(bar + 1),
            }
        })
        .collect();
    let store = ap_data::HistoryStore::new(sandbox.root.join("data").join("history"));
    store.append(&bars).unwrap();
    let files = stored_history(sandbox);

    let wf = walk_forward_host.data(
        "research_walk_forward",
        &json!({
            "strategy_ref": "ema_crossover",
            "symbol": "ETH",
            "timeframe": "1h",
            "start": time(0).to_string(),
            "end": time(320).to_string(),
            "folds": 3,
            "train_ratio": 0.65
        }),
    );
    assert_eq!(wf["strategyId"], "ema_crossover", "{wf}");
    assert_eq!(wf["symbol"], "ETH/USD", "{wf}");
    assert_eq!(wf["candleCount"], 320, "{wf}");
    assert_eq!(wf["folds"], 3, "{wf}");
    assert_eq!(wf["assumptions"]["bars"], "closed_only", "{wf}");
    assert_eq!(wf["assumptions"]["fillTiming"], "next_bar_open", "{wf}");
    assert_eq!(wf["assumptions"]["inMemoryOnly"], true, "{wf}");
    assert!(wf["verdict"].is_string(), "{wf}");

    let cpcv = cpcv_host.data(
        "research_cpcv",
        &json!({
            "strategy_ref": "ema_crossover",
            "symbol": "ETH",
            "timeframe": "1h",
            "start": time(0).to_string(),
            "end": time(320).to_string(),
            "groups": 6,
            "test_groups": 2,
            "purge_bars": 1,
            "embargo_bars": 1,
            "n_trials": 20
        }),
    );
    assert_eq!(cpcv["candleCount"], 320, "{cpcv}");
    assert_eq!(cpcv["trialCount"], 20, "{cpcv}");
    assert_eq!(cpcv["gridTrialCount"], 9, "{cpcv}");
    assert_eq!(cpcv["assumptions"]["inMemoryOnly"], true, "{cpcv}");
    assert!(cpcv["pbo"].is_number(), "{cpcv}");
    assert!(cpcv["dsr"].is_number(), "{cpcv}");

    let rc = reality_check_host.data(
        "research_reality_check",
        &json!({
            "strategy_ref": "ema_crossover",
            "symbol": "ETH",
            "timeframe": "1h",
            "start": time(0).to_string(),
            "end": time(320).to_string(),
            "n_trials": 24,
            "cpcv_groups": 6,
            "cpcv_test_groups": 2,
            "purge_bars": 5,
            "embargo_bars": 5,
            "cost_multipliers": ["1.0", "2.0", "3.0"]
        }),
    );
    assert_eq!(rc["candleCount"], 320, "{rc}");
    assert_eq!(rc["reportedTrials"], 24, "{rc}");
    assert_eq!(rc["effectiveTrialCount"], 24, "{rc}");
    assert_eq!(rc["checks"].as_array().unwrap().len(), 8, "{rc}");
    assert_eq!(rc["costStress"].as_array().unwrap().len(), 3, "{rc}");
    assert_eq!(rc["assumptions"]["inMemoryOnly"], true, "{rc}");
    assert!(rc["verdict"].is_string(), "{rc}");
    assert!(rc["nextAction"].is_string(), "{rc}");

    assert!(
        stored_history(sandbox) == files,
        "research studies changed the history"
    );
    [wf, cpcv, rc]
}

fn grant_clients(sandbox: &Sandbox) {
    for client in [
        "hermes",
        "claude-code",
        "codex",
        "cursor",
        "windsurf",
        "cline",
        "qwen",
        "vscode",
        "gemini",
        "zed",
    ] {
        sandbox.grant(client);
    }
}

/// Runs the read surfaces over separate client identities, so each gets its own
/// per-client rate-limit bucket (Plan §9.4).
fn the_other_surfaces_with_their_own_clients(
    sandbox: &Sandbox,
    account: &Value,
) -> (Value, Value, Vec<Value>, Value, [Value; 3]) {
    let mut history_host = Host::greeted_for(sandbox, "2025-11-25", "claude-code");
    let history = json!(the_history_is_that_of_the_ledger(
        sandbox,
        &mut history_host
    ));
    assert_eq!(history_host.end().0, Some(0));
    let mut market_host = Host::greeted_for(sandbox, "2025-11-25", "codex");
    let market = json!(the_market_is_what_is_stored(sandbox, &mut market_host));
    assert_eq!(market_host.end().0, Some(0));
    let mut resource_host = Host::greeted_for(sandbox, "2025-11-25", "cursor");
    let mut candles_host = Host::greeted_for(sandbox, "2025-11-25", "gemini");
    let mut audit_host = Host::greeted_for(sandbox, "2025-11-25", "zed");
    let resources = the_resources_are_what_the_tools_give(
        sandbox,
        &mut resource_host,
        &mut candles_host,
        &mut audit_host,
        account,
    );
    assert_eq!(resource_host.end().0, Some(0));
    assert_eq!(candles_host.end().0, Some(0));
    assert_eq!(audit_host.end().0, Some(0));
    let mut backtest_host = Host::greeted_for(sandbox, "2025-11-25", "windsurf");
    let backtest = a_backtest_runs_with_stated_assumptions(sandbox, &mut backtest_host);
    assert_eq!(backtest_host.end().0, Some(0));
    let mut walk_forward_host = Host::greeted_for(sandbox, "2025-11-25", "cline");
    let mut cpcv_host = Host::greeted_for(sandbox, "2025-11-25", "qwen");
    let mut reality_check_host = Host::greeted_for(sandbox, "2025-11-25", "vscode");
    let [walk_forward, cpcv, reality_check] = research_studies_run_with_stated_assumptions(
        sandbox,
        &mut walk_forward_host,
        &mut cpcv_host,
        &mut reality_check_host,
    );
    assert_eq!(walk_forward_host.end().0, Some(0));
    assert_eq!(cpcv_host.end().0, Some(0));
    assert_eq!(reality_check_host.end().0, Some(0));
    (
        history,
        market,
        resources,
        backtest,
        [walk_forward, cpcv, reality_check],
    )
}

/// What a host reads of the account, the limits and the strategies is what the owner sees
/// with the commands, digit for digit, and reading it changes nothing.
#[test]
fn an_mcp_host_reads_the_account_as_the_commands_show_it() {
    let mut sandbox = Sandbox::new("reads");
    sandbox.start_daemon();
    sandbox.data(&["mark", "set", "BTC", "60000"]);
    sandbox.order(&["buy", "0.02"]);
    let filled = wait_until(|| sandbox.data(&["fills"])["total"] == 1);
    assert!(filled, "the order never filled: {}", sandbox.log());
    sandbox.order(&["buy", "0.01", "--type", "limit", "--price", "50000"]);
    let rests = wait_until(|| sandbox.data(&["orders"])["orders"][0]["status"] == "ACCEPTED");
    assert!(rests, "the order never rested: {}", sandbox.log());
    sandbox.data(&["mark", "set", "BTC", "61000"]);
    grant_clients(&sandbox);
    let entries = || sandbox.data(&["audit", "verify"])["checked"].clone();
    let before = entries();

    let mut host = Host::greeted(&sandbox, "2025-11-25");
    let account = host.data("portfolio_state", &json!({}));
    for (part, command) in [
        ("positions", "positions"),
        ("openOrders", "orders"),
        ("fills", "fills"),
    ] {
        // A field that a command prints and the tool does not give shows here, and
        // somebody has to decide about it.
        let shown = sandbox.data(&[command]);
        assert_eq!(account[part]["total"], 1, "{part}: {account}");
        assert_eq!(account[part]["rows"], shown[command], "{part}");
    }
    let risk = sandbox.data(&["risk", "show"]);
    for amount in ["equity", "lockedMargin", "grossExposure"] {
        assert_eq!(account[amount], risk["valuation"][amount], "{amount}");
        assert!(account[amount].is_string(), "{amount}: {account}");
    }
    assert_eq!(account["killSwitch"], "off", "{account}");
    let limits = host.data("risk_policy", &json!({}));
    assert_eq!(limits["killSwitch"], "off", "{limits}");
    assert_eq!(limits["policySource"], risk["policySource"]);
    for (name, limit) in limits["policy"].as_object().unwrap() {
        assert_eq!(limit, &risk["policy"][name], "{name}");
    }

    let strategies = host.data("strategy_list", &json!({}));
    let shown = sandbox.data(&["strategy", "list"]);
    assert_eq!(strategies["strategies"], shown["strategies"]);
    let strategy = host.data("strategy_get", &json!({ "id": "ema_crossover" }));
    let shown = sandbox.data(&["strategy", "show", "ema_crossover"]);
    assert_eq!(strategy["entryRules"], shown["rules"]["entry"]);
    a_strategy_text_gets_the_verdict_of_the_command(&sandbox, &mut host);
    // Each read host has its own bucket: one host that made every read would hit
    // the per-client rate limit (Plan §9.4).
    let (history, market, resources, backtest, [walk_forward, cpcv, reality_check]) =
        the_other_surfaces_with_their_own_clients(&sandbox, &account);
    let can = host.data("capabilities", &json!({}));
    assert_eq!(can["client"]["name"], "hermes", "{can}");
    assert_eq!(can["daemon"]["version"], env!("CARGO_PKG_VERSION"));

    let owner = risk["account"].as_str().unwrap();
    for answer in [
        &account,
        &limits,
        &strategies,
        &strategy,
        &history,
        &market,
        &backtest,
        &walk_forward,
        &cpcv,
        &reality_check,
        &can,
    ]
    .into_iter()
    .chain(resources.iter())
    {
        let answer = answer.to_string();
        assert!(!answer.contains("ledger.sqlite"), "{answer}");
        assert!(
            !answer.contains(owner),
            "the number of the account: {answer}"
        );
    }
    assert_eq!(entries(), before, "nothing was written to the ledger");

    // The kill switch shows, and the order that it cancels is gone.
    sandbox.data(&["kill", "halt", "--reason", "drill"]);
    let canceled = wait_until(|| sandbox.data(&["orders"])["total"] == 0);
    assert!(canceled, "the order still rests: {}", sandbox.log());
    let account = host.data("portfolio_state", &json!({}));
    assert_eq!(account["killSwitch"], "halt", "{account}");
    assert_eq!(account["openOrders"], json!({ "total": 0, "rows": [] }));
    let limits = host.data("risk_policy", &json!({}));
    assert_eq!(limits["killSwitch"], "halt", "{limits}");
    let switch = host.data("audit_query", &json!({ "event_type": "KILL_SWITCH_SET" }));
    let switch = switch["entries"].as_array().unwrap();
    assert_eq!(switch.len(), 1, "{switch:?}");
    // Not in it is the reason, which is a text of the owner.
    assert_eq!(switch[0]["facts"], json!({ "level": "HALT_NEW" }));
    let (exit, said) = host.end();
    assert_eq!(exit, Some(0), "{said}");

    // Also what is built into the server is not for a client that is shut out.
    let mut host = Host::greeted(&sandbox, "2025-11-25");
    sandbox.data(&["mcp", "clients", "revoke", "hermes"]);
    every_tool_is_refused_after_revoke(&mut host);
}

fn every_tool_is_refused_after_revoke(host: &mut Host) {
    for (tool, arguments) in [
        ("capabilities", json!({})),
        ("strategy_list", json!({})),
        ("strategy_validate", json!({ "source": GOOD })),
        ("strategy_explain", json!({ "source": GOOD })),
        ("portfolio_state", json!({})),
        ("audit_query", json!({})),
        ("market_quote", json!({ "symbol": "BTC" })),
        ("market_bars", json!({ "symbol": "BTC", "timeframe": "1h" })),
        (
            "research_backtest",
            json!({
                "strategy_ref": "ema_crossover",
                "symbol": "BTC",
                "timeframe": "15m",
                "start": "2026-01-01T00:00:00Z",
                "end": "2026-01-02T00:00:00Z"
            }),
        ),
        (
            "research_walk_forward",
            json!({
                "strategy_ref": "ema_crossover",
                "symbol": "ETH",
                "timeframe": "1h",
                "start": "2026-01-01T00:00:00Z",
                "end": "2026-01-10T00:00:00Z"
            }),
        ),
        (
            "research_cpcv",
            json!({
                "strategy_ref": "ema_crossover",
                "symbol": "ETH",
                "timeframe": "1h",
                "start": "2026-01-01T00:00:00Z",
                "end": "2026-01-10T00:00:00Z"
            }),
        ),
        (
            "research_reality_check",
            json!({
                "strategy_ref": "ema_crossover",
                "symbol": "ETH",
                "timeframe": "1h",
                "start": "2026-01-01T00:00:00Z",
                "end": "2026-01-10T00:00:00Z",
                "n_trials": 24
            }),
        ),
    ] {
        let result = host.call(tool, &arguments);
        assert_eq!(result["isError"], true, "{tool}: {result}");
        let said = result["content"][0]["text"].as_str().unwrap();
        assert!(said.starts_with("FORBIDDEN_TIER: "), "{tool}: {said}");
    }
    for uri in [
        "algopal://health",
        "algopal://portfolio",
        "algopal://positions",
        "algopal://orders/open",
        "algopal://audit/tail",
        "algopal://strategies/ema_crossover",
        "algopal://market/BTC%2FUSD/1h/candles",
    ] {
        let answer = host.ask("resources/read", &json!({ "uri": uri }));
        let said = answer["error"]["message"].as_str().unwrap_or("");
        assert_eq!(answer["error"]["code"], -32603, "{uri}: {answer}");
        assert!(said.starts_with("FORBIDDEN_TIER: "), "{uri}: {said}");
    }
    // The lists say only what this server has, and need no daemon.
    let listed = host.ask("resources/list", &json!({}));
    assert_eq!(
        listed["result"]["resources"].as_array().unwrap().len(),
        5,
        "{listed}"
    );
}

/// A server without a daemon, and one whose client is shut out, say so for each call.
/// They work again when the daemon or the access is back.
#[test]
fn a_server_that_cannot_ask_says_why() {
    let mut sandbox = Sandbox::new("why");
    sandbox.grant("hermes");
    let mut host = Host::greeted(&sandbox, "2025-11-25");
    let said = host.refusal();
    assert!(said.starts_with("DAEMON_UNAVAILABLE: "), "{said}");

    sandbox.start_daemon();
    let health = host.health();
    assert_eq!(health["isError"], false, "{health}");

    sandbox.data(&["mcp", "clients", "revoke", "hermes"]);
    let said = host.refusal();
    assert!(said.starts_with("FORBIDDEN_TIER: "), "{said}");
    assert!(said.contains("mcp clients grant hermes"), "{said}");
    let key = "mcp-hermes.token";
    assert!(!said.contains(key), "a path is not for the host: {said}");

    sandbox.grant("hermes");
    let health = host.health();
    assert_eq!(health["isError"], false, "{health}");

    let (exit, said) = host.end();
    assert_eq!(exit, Some(0), "{said}");
    for status in ["DAEMON_UNAVAILABLE", "FORBIDDEN_TIER"] {
        assert!(said.contains(&format!("status=\"{status}\"")), "{said}");
    }
    let refused = said.lines().find(|line| line.contains("FORBIDDEN_TIER"));
    assert!(refused.unwrap().contains(key), "it is for the log: {said}");
}

/// A server that nobody let in, or that is asked for something it cannot do, does not
/// start. It says why on the standard error and never on the standard output, where
/// a host expects the protocol, also with `--json`.
#[test]
fn a_server_without_access_does_not_start() {
    let sandbox = Sandbox::new("closed");
    sandbox.grant("claude-code");
    let refused = |mut command: Command, reason: &str| {
        let output = command.stdin(Stdio::null()).output().unwrap();
        let said = text(&output);
        assert!(!output.status.success(), "{reason}: {said}");
        assert_eq!(output.stdout, b"", "{reason}: {said}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(reason),
            "{reason}: {said}"
        );
    };
    for (args, reason) in [
        (vec!["mcp", "serve", "--stdio"], "--client"),
        (vec!["mcp", "serve", "--client", "Hermes"], "small letters"),
        (
            vec!["mcp", "serve", "--stdio", "--client", "hermes"],
            "algopal mcp clients grant hermes",
        ),
        (
            vec!["--json", "mcp", "serve", "--client", "hermes"],
            "algopal mcp clients grant hermes",
        ),
        (
            vec![
                "--json",
                "--mode",
                "live",
                "mcp",
                "serve",
                "--client",
                "claude-code",
            ],
            "paper only",
        ),
        (
            vec![
                "mcp",
                "serve",
                "--client",
                "claude-code",
                "--http",
                "127.0.0.1:7878",
            ],
            "HTTP",
        ),
    ] {
        refused(sandbox.command(&args), reason);
    }

    // The owner can switch the server off in the settings, and a list that cannot be
    // read lets nobody in.
    let args = ["mcp", "serve", "--client", "claude-code"];
    let mut off = sandbox.command(&args);
    off.env("ALGOPAL_MCP__STDIO", "false");
    refused(off, "mcp.stdio");
    fs::write(sandbox.list(), "{ not a list").unwrap();
    refused(sandbox.command(&args), "mcp-clients.json");
}

/// The clients of another ledger have no access to this one.
#[test]
fn a_server_is_for_one_ledger() {
    let sandbox = Sandbox::new("serve-ledgers");
    let other = sandbox.root.join("data").join("other.sqlite");
    let other = other.to_str().unwrap();
    sandbox.data(&["mcp", "clients", "grant", "hermes", "--store", other]);
    let here = sandbox.run(&["mcp", "serve", "--client", "hermes"]);
    assert!(!here.status.success(), "{}", text(&here));
    let there = sandbox
        .command(&["mcp", "serve", "--client", "hermes", "--store", other])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(there.status.success(), "{}", text(&there));
}

/// A backup says that it does not contain who has access.
#[test]
fn a_backup_leaves_the_mcp_clients_out_and_says_so() {
    let sandbox = Sandbox::new("backup");
    let marked = sandbox.run(&["mark", "set", "BTC", "60000"]);
    assert!(marked.status.success(), "{}", text(&marked));
    sandbox.grant("hermes");
    let folder = sandbox.root.join("copy");
    let made = sandbox.data(&["backup", "create", "--out", folder.to_str().unwrap()]);
    let missing = made["notIncluded"].to_string();
    assert!(missing.contains("mcp-clients.json"), "{missing}");
    for file in fs::read_dir(&folder).unwrap() {
        let name = file.unwrap().file_name();
        assert!(!name.to_string_lossy().contains("mcp"), "{name:?}");
    }
}
