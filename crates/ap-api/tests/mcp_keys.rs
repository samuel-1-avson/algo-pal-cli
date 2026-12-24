//! M-01: an MCP client has a key of its own, and only while the owner lets it in.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ap_api::ipc::{
    Client, Endpoint, Handler, IpcError, Listener, McpClient, McpKeys, RpcError, UNAUTHORIZED,
    bind, call, call_as, request_rotation,
};
use ap_core::ClientId;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::task::JoinHandle;

/// Answers every request with the name of its caller.
struct Who;

impl Handler for Who {
    fn handle(&self, caller: Client, _: &str, _: Value) -> Result<Value, RpcError> {
        Ok(json!(caller.to_string()))
    }
}

/// An endpoint of its own for one test.
fn endpoint(tag: &str) -> Endpoint {
    let dir = std::env::temp_dir().join(format!("algopal-mcp-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    Endpoint::for_store(&dir.join("ledger.sqlite"))
}

/// A client that was let in at `minute`.
fn client(name: &str, minute: u8) -> McpClient {
    McpClient {
        name: name.parse().unwrap(),
        id: ClientId::from_bytes([minute; 16]),
    }
}

/// Serves on `endpoint` until the task is stopped.
async fn start(endpoint: &Endpoint) -> (McpKeys, JoinHandle<Result<(), IpcError>>) {
    let listener: Listener = bind(endpoint).unwrap();
    let keys = listener.mcp_keys();
    let served = tokio::spawn(listener.run(Arc::new(Who)));
    assert_eq!(
        call(endpoint, "who", Value::Null).await.unwrap(),
        json!("cli")
    );
    (keys, served)
}

async fn who(endpoint: &Endpoint, client: McpClient) -> Result<Value, IpcError> {
    call_as(endpoint, Client::Mcp(client), "who", Value::Null).await
}

fn key_file(endpoint: &Endpoint, client: McpClient) -> PathBuf {
    endpoint.token_path_for(Client::Mcp(client))
}

fn key(endpoint: &Endpoint, client: McpClient) -> String {
    let path = key_file(endpoint, client);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("no key at {}: {error}", path.display()))
}

/// What the daemon answers to somebody who presents `key`.
async fn answer_to(endpoint: &Endpoint, key: &str) -> Value {
    #[cfg(unix)]
    let stream = tokio::net::UnixStream::connect(endpoint.as_str())
        .await
        .unwrap();
    #[cfg(windows)]
    let stream = loop {
        let options = tokio::net::windows::named_pipe::ClientOptions::new();
        match options.open(endpoint.as_str()) {
            Ok(stream) => break stream,
            Err(error) if error.raw_os_error() == Some(231) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(error) => panic!("cannot open {}: {error}", endpoint.as_str()),
        }
    };
    let (read, write) = tokio::io::split(stream);
    ask(write, key).await;
    let mut line = String::new();
    BufReader::new(read.take(4096))
        .read_line(&mut line)
        .await
        .unwrap();
    serde_json::from_str(&line).unwrap()
}

async fn ask(mut to: impl AsyncWrite + Unpin, key: &str) {
    let frame = json!({
        "jsonrpc": "2.0", "schema_version": "1.0", "id": 1,
        "method": "who", "params": null, "auth": key,
    });
    to.write_all(format!("{frame}\n").as_bytes()).await.unwrap();
    to.flush().await.unwrap();
}

#[tokio::test]
async fn each_mcp_client_calls_with_its_own_key_under_its_own_name() {
    let endpoint = endpoint("own");
    let (keys, _served) = start(&endpoint).await;
    let (hermes, claude) = (client("hermes", 1), client("claude-code", 2));
    keys.set(&[hermes, claude]);

    assert_eq!(who(&endpoint, hermes).await.unwrap(), json!("mcp:hermes"));
    assert_eq!(
        who(&endpoint, claude).await.unwrap(),
        json!("mcp:claude-code")
    );
    let mut all = Client::OWNERS
        .map(|owner| std::fs::read_to_string(endpoint.token_path_for(owner)).unwrap())
        .to_vec();
    all.extend([key(&endpoint, hermes), key(&endpoint, claude)]);
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 4, "no key is used twice");

    // The same list again changes nothing, so a call that has its key goes on.
    let before = key(&endpoint, hermes);
    keys.set(&[claude, hermes]);
    assert_eq!(key(&endpoint, hermes), before);
}

/// The answer names the client and what the owner can do, and no key of the owner
/// is tried in its place.
#[tokio::test]
async fn an_mcp_client_that_nobody_let_in_sends_nothing() {
    let endpoint = endpoint("stranger");
    let (_keys, _served) = start(&endpoint).await;
    match who(&endpoint, client("hermes", 1)).await {
        Err(IpcError::NoKey { client, message }) => {
            assert_eq!(client.to_string(), "mcp:hermes");
            assert!(
                message.contains("MCP client hermes has no key"),
                "{message}"
            );
            assert!(
                message.contains("algopal mcp clients grant hermes"),
                "{message}"
            );
        }
        other => panic!("expected no key, got {other:?}"),
    }
}

/// Taking access away works at once: also for a key that somebody read before, and
/// for one that a rotation just replaced.
#[tokio::test]
async fn an_mcp_client_that_is_shut_out_cannot_use_an_old_key() {
    let endpoint = endpoint("revoked");
    let (keys, _served) = start(&endpoint).await;
    let (hermes, claude) = (client("hermes", 1), client("claude-code", 2));
    keys.set(&[hermes, claude]);
    let first = key(&endpoint, hermes);
    request_rotation(&endpoint).await.unwrap();
    let second = key(&endpoint, hermes);
    assert_ne!(first, second, "a rotation gives MCP clients new keys too");
    for old in [&first, &second] {
        let answer = answer_to(&endpoint, old).await;
        assert_eq!(answer["result"], json!("mcp:hermes"), "{answer}");
    }

    keys.set(&[claude]);
    assert!(!key_file(&endpoint, hermes).exists());
    for old in [&first, &second] {
        let answer = answer_to(&endpoint, old).await;
        assert_eq!(answer["error"]["code"], json!(UNAUTHORIZED), "{answer}");
    }
    assert_eq!(
        who(&endpoint, claude).await.unwrap(),
        json!("mcp:claude-code")
    );
}

/// A name that is let in again is another client: what was read before is void.
#[tokio::test]
async fn a_name_that_is_let_in_again_gets_a_new_key() {
    let endpoint = endpoint("again");
    let (keys, _served) = start(&endpoint).await;
    keys.set(&[client("hermes", 1)]);
    let first = key(&endpoint, client("hermes", 1));
    let again = client("hermes", 2);
    keys.set(&[again]);
    assert_ne!(key(&endpoint, again), first);
    let answer = answer_to(&endpoint, &first).await;
    assert_eq!(answer["error"]["code"], json!(UNAUTHORIZED), "{answer}");
    assert_eq!(who(&endpoint, again).await.unwrap(), json!("mcp:hermes"));
}

/// A lost file comes back, as it does for the command line and the app.
#[tokio::test]
async fn a_lost_key_file_of_an_mcp_client_comes_back() {
    let endpoint = endpoint("lost");
    let (keys, _served) = start(&endpoint).await;
    let hermes = client("hermes", 1);
    keys.set(&[hermes]);
    let before = key(&endpoint, hermes);
    std::fs::remove_file(key_file(&endpoint, hermes)).unwrap();
    assert_eq!(who(&endpoint, hermes).await.unwrap(), json!("mcp:hermes"));
    assert_eq!(key(&endpoint, hermes), before);
}

/// A killed daemon leaves its files. The next one on the same ledger takes them
/// away, and leaves those of another ledger alone.
#[tokio::test]
async fn keys_that_a_killed_daemon_left_are_gone_when_the_next_one_starts() {
    let (endpoint, other) = (endpoint("left"), endpoint("left-other"));
    let hermes = client("hermes", 1);
    let (left, others) = (key_file(&endpoint, hermes), key_file(&other, hermes));
    std::fs::create_dir_all(left.parent().unwrap()).unwrap();
    std::fs::write(&left, "left by a killed daemon").unwrap();
    std::fs::write(&others, "of another ledger").unwrap();
    let listener = bind(&endpoint).unwrap();
    assert!(!left.exists(), "nobody let hermes in here");
    assert!(others.exists());
    std::fs::remove_file(&others).unwrap();
    drop(listener);
}

/// Every key goes with the listener and stays away: the task that repairs the files
/// must not outlive it.
#[tokio::test]
async fn no_key_comes_back_after_the_daemon_stopped_serving() {
    let endpoint = endpoint("stopped");
    let (keys, served) = start(&endpoint).await;
    let hermes = client("hermes", 1);
    keys.set(&[hermes]);
    let files = [Client::CommandLine, Client::App, Client::Mcp(hermes)]
        .map(|client| endpoint.token_path_for(client));
    let there = |when: &str| {
        for file in &files {
            assert!(!file.exists(), "{when}: {}", file.display());
        }
    };
    served.abort();
    served.await.unwrap_err();
    there("right after the end");

    // Longer than the time between two repairs. A late change gives nobody a key.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    there("a moment later");
    keys.set(&[hermes, client("claude-code", 2)]);
    there("after a late change");
}
