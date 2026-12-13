//! The daemon's [`Core`] against a real ledger, without a socket.
//!
//! The end-to-end suites start the binary and talk to it over IPC, which is the
//! right level for routing and process lifetime. The faults here need control
//! over the instant of a tick, a venue print or a failed append, so they call
//! the core the pump and the connections call.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use ap_config::AppConfig;
use jiff::SignedDuration;

use super::super::ledger::manual_account;
use super::*;

/// A core over a throw-away ledger, removed when the rig is dropped.
struct Rig {
    root: PathBuf,
    core: Core,
}

impl Rig {
    /// A daemon that only an operator prices.
    fn new(tag: &str) -> Self {
        Self::with_feed(tag, false)
    }

    /// A daemon whose prices come from a venue feed when `live` is set.
    fn with_feed(tag: &str, live: bool) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-daemon-core-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let core = open_core(&root, live);
        Self { root, core }
    }

    fn store(&self) -> PathBuf {
        self.root.join("ledger.sqlite")
    }

    /// Previews and confirms one manual order through the routed handlers.
    fn trade(&self, side: &str, order_type: &str, qty: &str, price: Option<&str>) -> String {
        let preview = self
            .core
            .order_preview(&json!({
                "book": "MANUAL", "symbol": "BTC/USD", "side": side,
                "orderType": order_type, "qty": qty, "price": price, "reduceOnly": false,
            }))
            .unwrap();
        assert_eq!(preview["outcome"], "done", "{preview}");
        let intent = preview["data"]["intentId"].as_str().unwrap().to_owned();
        let confirm = self
            .core
            .order_confirm(&json!({ "intentId": intent }))
            .unwrap();
        assert_eq!(confirm["outcome"], "done", "{confirm}");
        confirm["data"]["orderId"].as_str().unwrap().to_owned()
    }

    fn mark(&self, price: &str) {
        let reply = self
            .core
            .mark_set(&json!({ "symbol": "BTC/USD", "price": price }))
            .unwrap();
        assert_eq!(reply["outcome"], "done", "{reply}");
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Opens a core on `root` the way `serve_store` does, minus the socket.
fn open_core(root: &Path, live: bool) -> Core {
    let store_path = root.join("ledger.sqlite");
    let context = LedgerContext {
        config: AppConfig::default(),
        store_path: store_path.clone(),
        account: manual_account().unwrap(),
        timezone: "UTC".to_owned(),
        snapshot_every: None,
    };
    let (service, quotes) = open_service_with_quotes(&context, None).unwrap();
    let mut out = Output::new(false, Box::new(std::io::sink()));
    let (engine, bots) = open_engine(&store_path, &mut out).unwrap();
    Core::new(Parts {
        service,
        engine,
        bots,
        quotes,
        registry: InstrumentRegistry::load().unwrap(),
        endpoint: endpoint_for(&context),
        context,
        shutdown: Arc::new(Shutdown::default()),
        live,
    })
}

fn later(now: Timestamp, millis: i64) -> Timestamp {
    now.checked_add(SignedDuration::from_millis(millis))
        .unwrap()
}

#[test]
fn a_fault_stays_visible_after_the_daemon_recovers() {
    let rig = Rig::new("fault");
    rig.mark("60000");
    rig.trade("buy", "market", "0.05", None);

    // Another process holds SQLite's write lock past the 5 s busy timeout, so
    // the tick that should append the fill cannot.
    let blocker = rusqlite::Connection::open(rig.store()).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    rig.core.tick_once(later(now_ms(), 1_000));
    let during = rig.core.health_json();
    assert_eq!(during["pumpFailing"], true, "{during}");
    blocker.execute_batch("ROLLBACK").unwrap();

    rig.core.tick_once(later(now_ms(), 2_000));
    let after = rig.core.health_json();
    assert!(
        after["lastPumpError"]
            .as_str()
            .is_some_and(|text| text.contains("locked")),
        "a fault must not vanish on the next good tick: {after}"
    );
    assert_eq!(after["pumpErrors"], 1, "{after}");
    assert!(after["lastPumpErrorAt"].is_i64(), "{after}");
    assert_eq!(after["pumpFailing"], false, "{after}");
}

/// The manual book's BTC quantity, as `risk show` would count it.
fn btc(core: &Core) -> String {
    core.lock_service()
        .unwrap()
        .projection()
        .account(&manual_account().unwrap())
        .and_then(|account| account.ledger.books.get(&ap_core::BookId::Manual))
        .and_then(|book| book.positions.get("BTC/USD"))
        .map_or_else(
            || "0".to_owned(),
            |position| position.qty.amount().normalize().to_string(),
        )
}

#[test]
fn a_manual_order_in_live_mode_never_locks_the_account() {
    // `daemon run --live` with no bots: the feed prices BTC/USD in memory and
    // nothing has ever written a mark to the ledger (AP-002).
    let rig = Rig::new("live-manual");
    let start = now_ms();
    rig.core
        .ingest_mark("BTC/USD", "47755.0".parse().unwrap(), start);
    rig.trade("buy", "market", "0.01", None);
    rig.core.tick_once(later(now_ms(), 300));
    assert_eq!(btc(&rig.core), "0.01");

    let reply = rig
        .core
        .kill_set(&json!({ "level": "flatten", "reason": "drill" }))
        .unwrap();
    assert_eq!(reply["outcome"], "done", "{reply}");
    rig.core.tick_once(later(now_ms(), 600));
    assert_eq!(btc(&rig.core), "0", "flatten left the position open");
    assert_eq!(rig.core.health_json()["pumpErrors"], 0);
}

#[test]
fn the_kill_switch_reports_the_reason_and_the_entry_the_ledger_holds() {
    let rig = Rig::new("kill-reason");
    rig.mark("60000");
    rig.trade("buy", "market", "0.05", None);
    rig.core.tick_once(later(now_ms(), 300));

    // Flatten writes more entries after the switch, so "the last entry" is not
    // the one that holds it. The control characters must not reach a terminal.
    let reply = rig
        .core
        .kill_set(&json!({ "level": "flatten", "reason": "spread blew\u{1b}[2J out\non BTC" }))
        .unwrap();
    assert_eq!(reply["outcome"], "done", "{reply}");
    let status = rig.core.kill_status(&json!({})).unwrap();
    for answer in [&reply, &status] {
        assert_eq!(
            answer["data"]["reason"], "spread blew [2J out on BTC",
            "{answer}"
        );
    }
    assert_eq!(reply["data"]["seq"], status["data"]["seq"]);
}

#[test]
fn a_mark_through_the_limit_fills_a_resting_order_when_no_feed_is_attached() {
    // Without a feed the operator's marks are the only market there is, and a
    // resting order has to be able to trade in it (AP-004).
    let rig = Rig::new("mark-fills");
    rig.mark("60000");
    rig.trade("buy", "limit", "0.01", Some("59000"));
    std::thread::sleep(Duration::from_millis(100));
    rig.core.tick_once(now_ms());
    for (price, expected) in [("59500", "0"), ("58900", "0.01")] {
        rig.mark(price);
        rig.core.tick_once(now_ms());
        assert_eq!(btc(&rig.core), expected, "after a mark at {price}");
    }
    assert_eq!(rig.core.health_json()["pumpErrors"], 0);
}

#[test]
fn a_feed_trade_fills_a_resting_order_and_a_typed_mark_does_not() {
    let rig = Rig::with_feed("feed-fills", true);
    let print = |price: &str, qty: &str| {
        rig.core.ingest_trade(
            "BTC/USD",
            price.parse().unwrap(),
            qty.parse().unwrap(),
            now_ms(),
        );
        rig.core.tick_once(now_ms());
        btc(&rig.core)
    };
    assert_eq!(print("60000", "1"), "0");
    rig.trade("buy", "limit", "0.01", Some("59000"));
    std::thread::sleep(Duration::from_millis(100));
    rig.core.tick_once(now_ms());

    rig.mark("58000");
    rig.core.tick_once(now_ms());
    assert_eq!(btc(&rig.core), "0", "nobody traded at 58000");
    assert_eq!(print("59500", "1"), "0", "above the limit");
    // Only what traded can fill.
    assert_eq!(print("58900", "0.004"), "0.004");
    assert_eq!(print("58900", "5"), "0.01");
    assert_eq!(rig.core.health_json()["pumpErrors"], 0);
}
