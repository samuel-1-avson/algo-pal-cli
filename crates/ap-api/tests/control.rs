//! [`halt_trading`] against a scripted daemon on a real endpoint (D-112): what
//! it sends, and what it makes of every kind of answer.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ap_api::ipc::{self, Client, Endpoint, Handler, RpcError};
use ap_api::{KillAnswer, halt_trading};
use serde_json::{Value, json};

type Script = fn(Client, &Value) -> Result<Value, RpcError>;

/// A daemon that answers from a script and records what it was sent.
struct Scripted {
    script: Script,
    sent: Mutex<Vec<(Client, String, Value)>>,
}

impl Handler for Scripted {
    fn handle(&self, caller: Client, method: &str, params: Value) -> Result<Value, RpcError> {
        let answer = (self.script)(caller, &params);
        self.sent
            .lock()
            .unwrap()
            .push((caller, method.to_owned(), params));
        answer
    }
}

fn store(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "algopal-control-{tag}-{}-{}.sqlite",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Serves `script` on a fresh ledger path.
fn daemon(tag: &str, script: Script) -> (Arc<Scripted>, PathBuf) {
    let store = store(tag);
    let listener = ipc::bind(&Endpoint::for_store(&store)).unwrap();
    let daemon = Arc::new(Scripted {
        script,
        sent: Mutex::default(),
    });
    let served = Arc::clone(&daemon);
    tokio::spawn(async move { listener.run(served).await });
    (daemon, store)
}

/// The envelope of a `kill.set` the daemon carried out.
#[expect(clippy::unnecessary_wraps, reason = "it is a Script")]
fn halted(_: Client, _: &Value) -> Result<Value, RpcError> {
    Ok(json!({
        "outcome": "done", "exit": 0, "text": [],
        "data": { "level": "halt", "reason": "app", "seq": 9 },
        "error": null,
    }))
}

const SOON: Duration = Duration::from_secs(5);

#[tokio::test]
async fn a_halt_goes_as_the_app_and_comes_back_as_the_daemon_reports_it() {
    let (daemon, store) = daemon("halt", halted);
    let answer = halt_trading(&store, SOON).await;
    assert_eq!(
        answer,
        KillAnswer::Set {
            level: "halt".to_owned(),
            seq: Some(9)
        }
    );
    let sent = daemon.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "one request: {sent:?}");
    let (caller, method, params) = &sent[0];
    assert_eq!(*caller, Client::App);
    assert_eq!(method, "kill.set");
    assert_eq!(params["level"], "halt");
    assert_eq!(params["reason"], "app");
}

#[tokio::test]
async fn a_refusal_names_its_reason() {
    let (_, store) = daemon("forbidden", |caller, _| {
        Err(RpcError::forbidden(caller, "kill.set"))
    });
    match halt_trading(&store, SOON).await {
        KillAnswer::Refused(why) => assert!(why.contains("beyond the key"), "{why}"),
        other => panic!("expected a refusal, got {other:?}"),
    }

    let (_, store) = daemon("failed", |_, _| {
        Ok(json!({
            "outcome": "failure", "exit": 3, "text": [], "data": null,
            "error": { "kind": "state", "message": "the ledger is locked" },
        }))
    });
    assert_eq!(
        halt_trading(&store, SOON).await,
        KillAnswer::Refused("the ledger is locked".to_owned())
    );
}

#[tokio::test]
async fn no_daemon_means_nothing_was_sent() {
    match halt_trading(&store("absent"), SOON).await {
        KillAnswer::Unreachable(why) => assert!(why.contains("no daemon"), "{why}"),
        other => panic!("expected unreachable, got {other:?}"),
    }
}

/// A request that got no answer may still have been carried out, so the app
/// must not say it failed.
#[tokio::test]
async fn a_daemon_that_does_not_answer_leaves_the_stop_unknown() {
    let (_, store) = daemon("silent", |_, _| {
        std::thread::sleep(Duration::from_secs(2));
        halted(Client::App, &Value::Null)
    });
    match halt_trading(&store, Duration::from_millis(200)).await {
        KillAnswer::Unknown(why) => assert!(why.contains("no answer"), "{why}"),
        other => panic!("expected unknown, got {other:?}"),
    }
}
