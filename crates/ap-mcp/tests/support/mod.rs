//! An MCP host at the other end of a pipe in memory, for the tests of the server.
//!
//! It speaks lines of JSON, so a test sees what a real host sees.

// Each test file is a program of its own and uses a part of this.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use ap_api::McpClient;
use ap_api::ipc::Endpoint;
use ap_core::ClientId;
use ap_mcp::Server;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf};
use tokio::io::{WriteHalf, duplex, split};

/// How long an answer may take. Asking a daemon that does not answer takes 5 seconds.
pub const PATIENCE: Duration = Duration::from_secs(20);

pub fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn hermes() -> McpClient {
    McpClient {
        name: "hermes".parse().unwrap(),
        id: ClientId::from_bytes([1; 16]),
    }
}

/// An endpoint of its own for each test, where nobody listens yet.
pub fn endpoint(tag: &str) -> Endpoint {
    let name = format!("algopal-mcp-{tag}-{}.sqlite", std::process::id());
    Endpoint::for_store(&std::env::temp_dir().join(name))
}

pub struct Host {
    pub write: WriteHalf<DuplexStream>,
    pub lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    pub server: tokio::task::JoinHandle<bool>,
}

impl Host {
    /// Starts a server that has not been spoken to yet.
    pub fn silent(endpoint: Endpoint) -> Self {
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
    pub async fn greeted(endpoint: Endpoint, version: &str) -> Self {
        let mut host = Self::silent(endpoint);
        let greeting = host.ask(initialize(version)).await;
        assert_eq!(greeting["result"]["protocolVersion"], version, "{greeting}");
        host.tell(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        host
    }

    pub async fn tell(&mut self, message: &Value) {
        self.line(&message.to_string()).await;
    }

    pub async fn line(&mut self, line: &str) {
        self.write.write_all(line.as_bytes()).await.unwrap();
        self.write.write_all(b"\n").await.unwrap();
    }

    pub async fn hear(&mut self) -> Value {
        let line = tokio::time::timeout(PATIENCE, self.lines.next_line())
            .await
            .expect("the server did not answer in time")
            .unwrap()
            .expect("the server ended the connection without an answer");
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("not JSON: {line}"))
    }

    /// Sends one request and returns the next message, which has to be its answer.
    pub async fn ask(&mut self, request: Value) -> Value {
        self.tell(&request).await;
        let answer = self.hear().await;
        assert_eq!(answer["jsonrpc"], "2.0", "{answer}");
        assert_eq!(answer["id"], request["id"], "{answer}");
        answer
    }

    pub async fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.ask(json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        }))
        .await
    }

    /// The names of the tools, in the order of the list.
    pub async fn tools(&mut self) -> Vec<String> {
        let answer = self.ask(list_tools()).await;
        let tools = answer["result"]["tools"].as_array().unwrap();
        tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }
}

pub fn initialize(version: &str) -> Value {
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": version,
            "capabilities": {},
            "clientInfo": { "name": "boundary-test", "version": "1" },
        },
    })
}

pub fn list_tools() -> Value {
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })
}

/// The text of a tool that says it did not work.
pub fn failure(answer: &Value) -> &str {
    assert_eq!(answer["result"]["isError"], true, "{answer}");
    answer["result"]["content"][0]["text"].as_str().unwrap()
}

/// The data of a tool that worked, inside the envelope of Plan §9.4. A host that knows
/// only text sees the same envelope.
pub fn data(answer: &Value) -> &Value {
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    let envelope = &answer["result"]["structuredContent"];
    let text = answer["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(&serde_json::from_str::<Value>(text).unwrap(), envelope);
    assert_eq!(envelope["schema_version"], "1.0", "{envelope}");
    &envelope["data"]
}

/// The T0 row of the one list of the tools (`D-195`).
pub fn planned_for_reading() -> Vec<String> {
    let plan = repository().join("docs/rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md");
    let plan = std::fs::read_to_string(plan).unwrap();
    let row = plan
        .lines()
        .find(|line| line.starts_with("| **T0 (Read)** |"))
        .expect("the table of the tools");
    let tools = row.split('|').nth(3).expect("the column of the tools");
    let names = tools.split('`').skip(1).step_by(2);
    names.map(str::to_owned).collect()
}
