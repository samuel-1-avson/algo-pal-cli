//! V-04 / F05: programs of different ages on one endpoint.
//!
//! Two questions are decided apart from each other. *Which frames* a program may
//! send is a question of the schema version. *Who* a program is, is a question
//! of its key, and no compatibility rule may answer it: an app that has no key,
//! or a wrong one, is refused and never becomes the command line.
//!
//! [`old_daemon`] speaks as a daemon did before keys were issued per client: it
//! knows one key, the file the command line reads, and answers without a
//! `schema_version`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ap_api::ipc::{Client, Endpoint, IpcError, UNAUTHORIZED, call, call_as, request_rotation};
use ap_api::{KillAnswer, Monitor, TicketAnswer, confirm_order, halt_trading};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

const OLD_KEY: &str = "0123456789abcdef0123456789abcdef";

fn store(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "algopal-peers-{tag}-{}-{}.sqlite",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// What an old daemon carried out, by method. Refused requests are not in it.
type Carried = Arc<Mutex<Vec<String>>>;

/// Starts an old daemon on the ledger `store` and returns what it carries out.
/// Its key file is removed with the returned guard.
fn old_daemon(store: &std::path::Path) -> (Carried, KeyFile) {
    let endpoint = Endpoint::for_store(store);
    let key = KeyFile(endpoint.token_path());
    std::fs::create_dir_all(key.0.parent().unwrap()).unwrap();
    std::fs::write(&key.0, OLD_KEY).unwrap();
    let carried = Carried::default();
    let log = Arc::clone(&carried);

    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;

        let name = endpoint.as_str().to_owned();
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&name)
            .unwrap();
        tokio::spawn(async move {
            while server.connect().await.is_ok() {
                let connected = server;
                server = ServerOptions::new().create(&name).unwrap();
                tokio::spawn(old_connection(connected, Arc::clone(&log)));
            }
        });
    }
    #[cfg(unix)]
    {
        let _ = std::fs::remove_file(endpoint.as_str());
        let listener = tokio::net::UnixListener::bind(endpoint.as_str()).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(old_connection(stream, Arc::clone(&log)));
            }
        });
    }
    (carried, key)
}

/// Answers one connection the way an old daemon did.
async fn old_connection<S: AsyncRead + AsyncWrite>(stream: S, carried: Carried) {
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let request: Value = serde_json::from_str(&line).unwrap();
        let known = request["auth"] == OLD_KEY;
        let reply = if known {
            let method = request["method"].as_str().unwrap().to_owned();
            carried.lock().unwrap().push(method);
            json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "ok": true, "pid": 7 } })
        } else {
            json!({
                "jsonrpc": "2.0", "id": request["id"],
                "error": { "code": UNAUTHORIZED, "message": "the request did not carry a valid auth token" },
            })
        };
        if write
            .write_all(format!("{reply}\n").as_bytes())
            .await
            .is_err()
            || !known
        {
            return;
        }
    }
}

/// A key file of a test, removed when the test ends.
struct KeyFile(PathBuf);

impl Drop for KeyFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The command line and an old daemon still understand each other: a reply
/// without a version is accepted up to version 0.2 (D-194).
#[tokio::test]
async fn the_command_line_reaches_an_old_daemon() {
    let store = store("cli");
    let (carried, _key) = old_daemon(&store);
    let reply = call(&Endpoint::for_store(&store), "system.health", json!({})).await;
    assert_eq!(reply.unwrap(), json!({ "ok": true, "pid": 7 }));
    assert_eq!(*carried.lock().unwrap(), ["system.health"]);
}

/// An old daemon wrote no key for the app. Before B-76 the app then took the
/// command line's, and the daemon let it do everything.
#[tokio::test]
async fn the_app_is_no_command_line_to_an_old_daemon() {
    let store = store("app");
    let (carried, _key) = old_daemon(&store);
    let endpoint = Endpoint::for_store(&store);
    match call_as(&endpoint, Client::App, "daemon.stop", json!({})).await {
        Err(IpcError::NoKey { client, message }) => {
            assert_eq!(client, Client::App);
            assert!(message.contains("older version"), "{message}");
        }
        other => panic!("expected no key, got {other:?}"),
    }
    // One left by a daemon that crashed earlier is not accepted either.
    let stale = KeyFile(endpoint.token_path_for(Client::App));
    std::fs::write(&stale.0, "fedcba9876543210fedcba9876543210").unwrap();
    match call_as(&endpoint, Client::App, "daemon.stop", json!({})).await {
        Err(IpcError::Rpc(error)) => {
            assert_eq!(error.code, UNAUTHORIZED, "{error:?}");
            assert!(error.message.contains("older version"), "{error:?}");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(*carried.lock().unwrap(), Vec::<String>::new());
}

/// On Windows, daemons from before 2026-12-15 kept their key in another folder.
/// `rotate-auth` then said that the daemon had stopped, and to run it again.
#[tokio::test]
async fn a_rotation_beside_an_old_daemon_names_the_way_out() {
    let store = store("rotate");
    let (carried, key) = old_daemon(&store);
    drop(key);
    let endpoint = Endpoint::for_store(&store);
    match request_rotation(&endpoint).await {
        Err(IpcError::NoKey { client, message }) => {
            assert_eq!(client, Client::CommandLine);
            assert!(message.contains("older version"), "{message}");
        }
        other => panic!("expected no key, got {other:?}"),
    }
    assert!(!endpoint.rotate_request_path().exists());
    assert_eq!(*carried.lock().unwrap(), Vec::<String>::new());
}

/// What a person sees in the app: nothing was sent, so nothing is unknown. The
/// screen names the way out, which is a daemon of this version.
#[tokio::test]
async fn the_app_says_that_nothing_was_sent_to_an_old_daemon() {
    let store = store("words");
    let (carried, _key) = old_daemon(&store);
    let within = Duration::from_secs(5);
    match halt_trading(&store, within).await {
        KillAnswer::Unreachable(why) => assert!(why.contains("older version"), "{why}"),
        other => panic!("a halt that was never sent is not {other:?}"),
    }
    match confirm_order(&store, "intent-1", within).await {
        TicketAnswer::Unreachable(why) => assert!(why.contains("older version"), "{why}"),
        other => panic!("an order that was never sent is not {other:?}"),
    }
    let error = Monitor::new(store).read().await.unwrap_err();
    assert!(error.to_string().contains("older version"), "{error}");
    assert_eq!(*carried.lock().unwrap(), Vec::<String>::new());
}
