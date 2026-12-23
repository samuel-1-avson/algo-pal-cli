//! [`Monitor`] against a scripted daemon: an older one, a refusing one, one that
//! hangs, and none at all. The real daemon's answers are checked in `ap-cli`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ap_api::Monitor;
use ap_api::ipc::{self, Client, Endpoint, Handler, IpcError, RpcError};
use serde_json::{Value, json};

/// A daemon that answers from a script and records what it was asked.
struct Scripted {
    script: fn(&str) -> Result<Value, RpcError>,
    asked: Mutex<Vec<String>>,
    callers: Mutex<Vec<Client>>,
}

impl Handler for Scripted {
    fn handle(&self, caller: Client, method: &str, _: Value) -> Result<Value, RpcError> {
        self.asked.lock().unwrap().push(method.to_owned());
        self.callers.lock().unwrap().push(caller);
        (self.script)(method)
    }
}

impl Scripted {
    fn times(&self, method: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|name| *name == method).count()
    }
}

fn store(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "algopal-monitor-{tag}-{}-{}.sqlite",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Serves `script` on a fresh ledger path and returns a monitor for it.
fn daemon(tag: &str, script: fn(&str) -> Result<Value, RpcError>) -> (Arc<Scripted>, Monitor) {
    let store = store(tag);
    let listener = ipc::bind(&Endpoint::for_store(&store)).unwrap();
    let daemon = Arc::new(Scripted {
        script,
        asked: Mutex::default(),
        callers: Mutex::default(),
    });
    let served = Arc::clone(&daemon);
    tokio::spawn(async move { listener.run(served).await });
    (daemon, Monitor::new(store))
}

/// The envelope of a routed command that worked.
fn done(data: &Value) -> Value {
    json!({ "outcome": "done", "exit": 0, "text": [], "data": data, "error": null })
}

/// What a daemon from before `risk.status` answers, with a slow kill switch.
fn older(method: &str) -> Result<Value, RpcError> {
    Ok(match method {
        "system.health" => json!({ "ok": true, "pid": 7 }),
        "bots.list" => done(&json!({ "bots": [] })),
        "account.positions" => done(&json!({ "total": 0, "positions": [] })),
        "account.orders" => done(&json!({ "total": 0, "orders": [] })),
        "account.fills" => done(&json!({ "total": 0, "fills": [] })),
        "kill.status" => {
            std::thread::sleep(Duration::from_millis(50));
            done(&json!({ "level": "halt" }))
        }
        other => return Err(RpcError::method_not_found(other)),
    })
}

#[tokio::test]
async fn an_older_daemon_is_readable_and_its_slow_answer_is_not_asked_for_every_time() {
    let (daemon, mut monitor) = daemon("older", older);
    for _ in 0..3 {
        let look = monitor.read().await.unwrap();
        assert_eq!(look.health.pid, 7);
        assert_eq!(look.health.alerts, None, "unknown, and not none");
        assert_eq!(look.positions, Ok(Vec::new()));
        assert_eq!(look.kill_switch.as_deref(), Ok("halt"));
        let why = look.risk.unwrap_err();
        assert!(why.contains("older version"), "{why}");
    }
    // The switch took 50 ms to read, with the ledger locked, so the next read of
    // it is seconds away. Everything else is read every time.
    assert_eq!(daemon.times("kill.status"), 1);
    assert_eq!(daemon.times("account.positions"), 3);
    for asked in daemon.asked.lock().unwrap().iter() {
        assert!(
            [
                "system.health",
                "bots.list",
                "account.positions",
                "account.orders",
                "account.fills",
                "risk.status",
                "kill.status"
            ]
            .contains(&asked.as_str()),
            "a monitor only reads, and it asked for {asked}"
        );
    }
}

/// The daemon knows the app by its own key (AP-023).
#[tokio::test]
async fn the_monitor_calls_as_the_app() {
    let (daemon, mut monitor) = daemon("as-app", older);
    monitor.read().await.unwrap();
    let callers = daemon.callers.lock().unwrap().clone();
    assert!(!callers.is_empty());
    assert!(
        callers.iter().all(|caller| *caller == Client::App),
        "every call is the app's: {callers:?}"
    );
}

/// When the app's key file is gone, the monitor waits for the daemon to write
/// it again. It never reads with the command line's key meanwhile (F05).
#[tokio::test]
async fn the_monitor_waits_for_the_apps_key_and_stays_the_app() {
    let store = store("key-gone");
    let endpoint = Endpoint::for_store(&store);
    let listener = ipc::bind(&endpoint).unwrap();
    std::fs::remove_file(endpoint.token_path_for(Client::App)).unwrap();
    let daemon = Arc::new(Scripted {
        script: older,
        asked: Mutex::default(),
        callers: Mutex::default(),
    });
    let served = Arc::clone(&daemon);
    tokio::spawn(async move { listener.run(served).await });

    let look = Monitor::new(store).read().await.unwrap();
    assert_eq!(look.health.pid, 7);
    assert_eq!(look.positions, Ok(Vec::new()));
    let callers = daemon.callers.lock().unwrap().clone();
    assert!(
        callers.iter().all(|caller| *caller == Client::App),
        "every call is the app's: {callers:?}"
    );
}

#[tokio::test]
async fn one_refused_list_does_not_hide_the_others_or_become_empty() {
    let (_daemon, mut monitor) = daemon("refusing", |method| match method {
        "account.positions" => Ok(json!({
            "outcome": "failure", "exit": 1, "text": [], "data": null,
            "error": { "kind": "config", "message": "no mark for BTC/USD" },
        })),
        "account.fills" => Ok(done(&json!({ "fills": [{ "price": "1" }] }))),
        other => older(other),
    });
    let look = monitor.read().await.unwrap();
    assert_eq!(look.positions, Err("no mark for BTC/USD".to_owned()));
    let unknown = look.fills.unwrap_err();
    assert!(unknown.contains("unknown form"), "{unknown}");
    assert_eq!(look.working, Ok(Vec::new()));
}

#[tokio::test]
async fn the_alerts_of_a_daemon_come_with_its_health() {
    let (_daemon, mut monitor) = daemon("alerts", |method| match method {
        "system.health" => Ok(json!({
            "ok": true, "pid": 7, "alerts": [{
                "id": "feed", "critical": true, "title": "Market feed down",
                "message": "no prices", "since": 1_765_700_000_000_i64,
            }],
        })),
        other => older(other),
    });
    let alerts = monitor.read().await.unwrap().health.alerts.unwrap();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].title, "Market feed down");
    assert!(alerts[0].critical);
}

#[tokio::test]
async fn no_daemon_and_a_hung_daemon_are_told_apart() {
    let mut absent = Monitor::new(store("absent"));
    let error = absent.read().await.unwrap_err();
    assert!(matches!(error, IpcError::NotRunning { .. }), "{error}");

    let (_daemon, mut hung) = daemon("hung", |_| {
        std::thread::sleep(Duration::from_secs(7));
        Ok(Value::Null)
    });
    let error = hung.read().await.unwrap_err();
    assert!(
        error.to_string().contains("no answer within 5 s"),
        "{error}"
    );
}
