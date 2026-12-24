//! M-01: what the MCP server may be and do. It cannot reach the ledger, its tools
//! only read, it speaks the protocol versions named here, and without a daemon it has
//! nothing to say but that.
//!
//! The protocol runs over a pipe in memory, as lines of JSON, so these tests see what
//! an MCP host sees. `ap-cli/tests/mcp_clients.rs` does the same with the real program
//! and a real daemon.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ap_api::McpClient;
use ap_api::ipc::{self, Client, Endpoint, Handler, Listener, RpcError};
use ap_core::ClientId;
use ap_mcp::Server;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf};
use tokio::io::{WriteHalf, duplex, split};

/// How long an answer may take. Asking a daemon that does not answer takes 5 seconds.
const PATIENCE: Duration = Duration::from_secs(20);

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn hermes() -> McpClient {
    McpClient {
        name: "hermes".parse().unwrap(),
        id: ClientId::from_bytes([1; 16]),
    }
}

/// An endpoint of its own for each test, where nobody listens yet.
fn endpoint(tag: &str) -> Endpoint {
    let name = format!("algopal-mcp-{tag}-{}.sqlite", std::process::id());
    Endpoint::for_store(&std::env::temp_dir().join(name))
}

/// An MCP host at the other end of the pipe.
struct Host {
    write: WriteHalf<DuplexStream>,
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    server: tokio::task::JoinHandle<bool>,
}

impl Host {
    /// Starts a server that has not been spoken to yet.
    fn silent(endpoint: Endpoint) -> Self {
        let (here, there) = duplex(4 << 20);
        let (read, write) = split(there);
        let server = Server::new(endpoint, hermes());
        let server = tokio::spawn(async move { server.run(read, write).await.is_ok() });
        let (read, write) = split(here);
        Self {
            write,
            lines: BufReader::new(read).lines(),
            server,
        }
    }

    /// The same after the greeting, which has to agree on `version`.
    async fn greeted(endpoint: Endpoint, version: &str) -> Self {
        let mut host = Self::silent(endpoint);
        let greeting = host.ask(initialize(version)).await;
        assert_eq!(greeting["result"]["protocolVersion"], version, "{greeting}");
        host.tell(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        host
    }

    async fn tell(&mut self, message: &Value) {
        self.line(&message.to_string()).await;
    }

    async fn line(&mut self, line: &str) {
        self.write.write_all(line.as_bytes()).await.unwrap();
        self.write.write_all(b"\n").await.unwrap();
    }

    async fn hear(&mut self) -> Value {
        let line = tokio::time::timeout(PATIENCE, self.lines.next_line())
            .await
            .expect("the server did not answer in time")
            .unwrap()
            .expect("the server ended the connection without an answer");
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("not JSON: {line}"))
    }

    /// Sends one request and returns the next message, which has to be its answer.
    async fn ask(&mut self, request: Value) -> Value {
        self.tell(&request).await;
        let answer = self.hear().await;
        assert_eq!(answer["jsonrpc"], "2.0", "{answer}");
        assert_eq!(answer["id"], request["id"], "{answer}");
        answer
    }

    async fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.ask(json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        }))
        .await
    }
}

fn initialize(version: &str) -> Value {
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": version,
            "capabilities": {},
            "clientInfo": { "name": "boundary-test", "version": "1" },
        },
    })
}

fn list_tools() -> Value {
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })
}

/// The text of a tool that says it did not work.
fn failure(answer: &Value) -> &str {
    assert_eq!(answer["result"]["isError"], true, "{answer}");
    answer["result"]["content"][0]["text"].as_str().unwrap()
}

/// Every package that `package` is built with, on any system. What only its tests
/// need does not count.
fn reaches(metadata: &Value, package: &str) -> BTreeSet<String> {
    let packages = metadata["packages"].as_array().unwrap();
    let names: BTreeMap<&str, &str> = packages
        .iter()
        .map(|it| (it["id"].as_str().unwrap(), it["name"].as_str().unwrap()))
        .collect();
    let nodes: BTreeMap<&str, &Value> = metadata["resolve"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| (node["id"].as_str().unwrap(), node))
        .collect();
    let start = names.iter().find(|(_, name)| **name == package).unwrap().0;
    let mut seen = BTreeSet::new();
    let mut open = vec![*start];
    while let Some(id) = open.pop() {
        for dependency in nodes[id]["deps"].as_array().unwrap() {
            let kinds = dependency["dep_kinds"].as_array().unwrap();
            let next = dependency["pkg"].as_str().unwrap();
            if kinds.iter().any(|kind| kind["kind"] != "dev") && seen.insert(next) {
                open.push(next);
            }
        }
    }
    seen.into_iter().map(|id| names[id].to_owned()).collect()
}

/// The server cannot open the ledger or send an order, because none of the code that
/// can is built into it.
#[test]
fn nothing_that_stores_or_trades_is_built_into_the_server() {
    const FENCED: [&str; 4] = ["ap-store", "ap-oms", "rusqlite", "duckdb"];
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(repository())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "cargo metadata: {said}");
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();

    let program = reaches(&metadata, "ap-cli");
    for package in FENCED {
        assert!(program.contains(package), "the search misses {package}");
    }
    let server = reaches(&metadata, "ap-mcp");
    assert!(server.contains("ap-api") && server.contains("rmcp"));
    for package in FENCED {
        assert!(!server.contains(package), "ap-mcp is built with {package}");
    }
}

/// The two versions that the hosts speak, and the newer of them for every other wish.
/// A library update must not change this list.
#[tokio::test]
async fn the_protocol_versions_are_fixed() {
    let endpoint = endpoint("versions");
    for (wished, agreed) in [
        ("2025-06-18", "2025-06-18"),
        ("2025-11-25", "2025-11-25"),
        ("2024-11-05", "2025-11-25"),
        ("2025-03-26", "2025-11-25"),
        ("2026-07-28", "2025-11-25"),
        ("2099-01-01", "2025-11-25"),
        ("not a date", "2025-11-25"),
    ] {
        let mut host = Host::silent(endpoint.clone());
        let greeting = host.ask(initialize(wished)).await;
        let result = &greeting["result"];
        assert_eq!(result["protocolVersion"], agreed, "{wished}: {greeting}");
        assert_eq!(result["serverInfo"]["name"], "algopal", "{greeting}");
        assert_eq!(
            result["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION"),
            "{greeting}"
        );
        // Tools, and nothing else that this server cannot do.
        assert_eq!(result["capabilities"], json!({ "tools": {} }), "{greeting}");
    }
}

/// A host that ends the connection ends the server, before and after the greeting.
#[tokio::test]
async fn the_server_ends_with_the_connection() {
    let endpoint = endpoint("end");
    let greeted = Host::greeted(endpoint.clone(), "2025-11-25").await;
    for host in [Host::silent(endpoint), greeted] {
        let Host {
            write,
            lines,
            server,
        } = host;
        drop((write, lines));
        let ended = tokio::time::timeout(PATIENCE, server).await;
        assert!(ended.expect("the server goes on").unwrap(), "not an error");
    }
}

/// What a host is told about the tools, word for word. A change of this file is a
/// change of the contract.
#[tokio::test]
async fn the_list_of_tools_is_the_recorded_one() {
    let recorded = include_str!("golden/tools_list.response.json");
    let recorded: Value = serde_json::from_str(recorded).unwrap();
    for version in ["2025-06-18", "2025-11-25"] {
        let mut host = Host::greeted(endpoint("golden"), version).await;
        assert_eq!(host.ask(list_tools()).await, recorded, "{version}");
    }
}

/// Every tool is one of the T0 tools of the plan, says that it only reads, and takes
/// nothing that it does not describe.
#[tokio::test]
async fn every_tool_only_reads() {
    let plan = repository().join("docs/rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md");
    let plan = std::fs::read_to_string(plan).unwrap();
    let reading = plan
        .lines()
        .find(|line| line.starts_with("| **T0 (Read)** |"))
        .expect("the table of the tools");

    let mut host = Host::greeted(endpoint("tools"), "2025-11-25").await;
    let answer = host.ask(list_tools()).await;
    let tools = answer["result"]["tools"].as_array().unwrap();
    assert!(!tools.is_empty());
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        assert!(reading.contains(&format!("`{name}`")), "{name} is not T0");
        let hints = &tool["annotations"];
        assert_eq!(hints["readOnlyHint"], true, "{tool}");
        assert_eq!(hints["destructiveHint"], false, "{tool}");
        assert_eq!(hints["openWorldHint"], false, "{tool}");
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object", "{tool}");
        assert_eq!(schema["additionalProperties"], false, "{tool}");
    }
}

/// A daemon that knows who asked, and answers as it is told to.
struct Daemon {
    asked: AtomicUsize,
    answer: fn() -> Result<Value, RpcError>,
}

impl Handler for Daemon {
    fn handle(&self, caller: Client, method: &str, params: Value) -> Result<Value, RpcError> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        let expected = matches!(caller, Client::Mcp(client) if client.name.as_str() == "hermes");
        if !expected || method != "system.health" || params != json!({}) {
            return Err(RpcError::internal(format!("{caller}: {method} {params}")));
        }
        (self.answer)()
    }
}

/// Listens on `endpoint` and lets hermes in.
fn daemon(endpoint: &Endpoint, answer: fn() -> Result<Value, RpcError>) -> Arc<Daemon> {
    let listener: Listener = ipc::bind(endpoint).unwrap();
    listener.mcp_keys().set(&[hermes()]);
    let daemon = Arc::new(Daemon {
        asked: AtomicUsize::new(0),
        answer,
    });
    tokio::spawn(listener.run(Arc::clone(&daemon)));
    daemon
}

/// The answer of the daemon, without what only the owner of the computer should see:
/// a host can send all of it to the company behind its language model.
#[tokio::test]
async fn the_health_tool_asks_the_daemon_and_names_no_path() {
    let endpoint = endpoint("health");
    let daemon = daemon(&endpoint, || {
        Ok(json!({
            "schemaVersion": 1, "ok": true, "version": "0.1.0", "pid": 4711,
            "endpoint": r"\\.\pipe\algopal-1", "store": r"C:\Users\someone\ledger.sqlite",
            "account": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "feed": null, "pumpFailing": false,
            "alerts": [{ "id": "feed", "critical": true, "title": "No prices" }],
            "somethingNew": "nobody has looked at this field yet",
        }))
    });
    let mut host = Host::greeted(endpoint, "2025-11-25").await;
    let answer = host.call("daemon_health", json!({})).await;
    let result = &answer["result"];
    assert_eq!(result["isError"], false, "{answer}");
    let expected = json!({
        "ok": true, "version": "0.1.0", "feed": null, "pumpFailing": false,
        "alerts": [{ "id": "feed", "critical": true, "title": "No prices" }],
    });
    assert_eq!(result["structuredContent"], expected, "{answer}");
    let text = result["content"][0]["text"].as_str().unwrap();
    let text: Value = serde_json::from_str(text).unwrap();
    assert_eq!(text, expected, "a host that knows only text sees the same");

    // The arguments can be left out.
    let bare = json!({
        "jsonrpc": "2.0", "id": 8, "method": "tools/call",
        "params": { "name": "daemon_health" },
    });
    let answer = host.ask(bare).await;
    assert_eq!(answer["result"]["structuredContent"], expected, "{answer}");
    assert_eq!(daemon.asked.load(Ordering::Relaxed), 2);
}

/// What is wrong with a request is said before anybody asks the daemon.
#[tokio::test]
async fn a_request_that_fits_no_tool_does_not_reach_the_daemon() {
    let endpoint = endpoint("refused");
    let daemon = daemon(&endpoint, || Ok(json!({ "ok": true })));
    let mut host = Host::greeted(endpoint, "2025-11-25").await;

    let answer = host.call("daemon_health", json!({ "store": "x" })).await;
    let said = failure(&answer);
    assert!(said.starts_with("VALIDATION_ERROR: "), "{said}");
    assert!(said.contains("store"), "it says what is wrong: {said}");

    // A tool that decides instead of reading is not refused; there is none.
    let huge = "x".repeat(50_000);
    for name in [
        "approvals_decide",
        "orders_preview",
        "kill_switch_reset",
        &huge,
    ] {
        let answer = host.call(name, json!({})).await;
        assert_eq!(answer["error"]["code"], -32602, "{answer}");
        assert!(answer.to_string().len() < 500, "{answer}");
    }
    for method in [
        "resources/list",
        "prompts/list",
        "system.health",
        "order.preview",
    ] {
        let request = json!({ "jsonrpc": "2.0", "id": 9, "method": method, "params": {} });
        let answer = host.ask(request).await;
        assert_eq!(answer["error"]["code"], -32601, "{method}: {answer}");
    }
    let page = json!({
        "jsonrpc": "2.0", "id": 10, "method": "tools/list", "params": { "cursor": "2" },
    });
    let answer = host.ask(page).await;
    assert_eq!(
        answer["error"]["code"], -32602,
        "there is one page: {answer}"
    );
    assert_eq!(daemon.asked.load(Ordering::Relaxed), 0);
}

/// A line that is too long is refused, and the next one is answered.
#[tokio::test]
async fn a_line_over_one_mebibyte_is_refused() {
    let mut host = Host::greeted(endpoint("long"), "2025-11-25").await;
    let padding = "x".repeat(1 << 20);
    let answer = host.call("daemon_health", json!({ "x": padding })).await;
    assert_eq!(answer["error"]["code"], -32600, "{answer}");
    let answer = host.ask(list_tools()).await;
    assert!(answer["result"]["tools"].is_array(), "{answer}");
}

/// Without a daemon, without access and without an answer the tool says so. It never
/// makes something up and never tries another key. It names no file: the reasons of the
/// daemon and of the system can, and with the file the owner of the computer.
#[tokio::test]
async fn the_health_tool_fails_closed() {
    let nobody = endpoint("nobody");
    let mut host = Host::greeted(nobody, "2025-11-25").await;
    let answer = host.call("daemon_health", json!({})).await;
    let said = failure(&answer);
    assert!(said.starts_with("DAEMON_UNAVAILABLE: "), "{said}");
    assert!(said.contains("algopal daemon start"), "{said}");

    let shut = endpoint("shut");
    let listener = ipc::bind(&shut).unwrap();
    tokio::spawn(listener.run(Arc::new(Daemon {
        asked: AtomicUsize::new(0),
        answer: || Ok(json!({ "ok": true })),
    })));
    let mut host = Host::greeted(shut, "2025-11-25").await;
    let answer = host.call("daemon_health", json!({})).await;
    let said = failure(&answer);
    assert!(said.starts_with("FORBIDDEN_TIER: "), "{said}");
    assert!(said.contains("mcp clients grant hermes"), "{said}");
    assert!(!said.contains(".token"), "the file of the key: {said}");

    let broken = endpoint("broken");
    daemon(&broken, || {
        Err(RpcError::internal(
            r"C:\Users\someone\ledger.sqlite is locked",
        ))
    });
    let mut host = Host::greeted(broken, "2025-11-25").await;
    let answer = host.call("daemon_health", json!({})).await;
    let said = failure(&answer);
    assert!(said.starts_with("INTERNAL_ERROR: "), "{said}");
    assert!(!said.contains("someone"), "{said}");
    assert!(said.contains("log"), "it says where the reason is: {said}");

    let strange = endpoint("strange");
    daemon(&strange, || Ok(json!("fine")));
    let mut host = Host::greeted(strange, "2025-11-25").await;
    let answer = host.call("daemon_health", json!({})).await;
    let said = failure(&answer);
    assert!(said.starts_with("INTERNAL_ERROR: "), "{said}");

    let slow = endpoint("slow");
    daemon(&slow, || {
        std::thread::sleep(Duration::from_secs(7));
        Ok(json!({ "ok": true }))
    });
    let mut host = Host::greeted(slow, "2025-11-25").await;
    let began = Instant::now();
    let answer = host.call("daemon_health", json!({})).await;
    let said = failure(&answer);
    assert!(said.starts_with("DAEMON_UNAVAILABLE: "), "{said}");
    assert!(began.elapsed() < Duration::from_millis(6_500), "it waited");
}
