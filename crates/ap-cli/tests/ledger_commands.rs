//! End-to-end tests of the ledger CLI over temporary event stores (P5-T15).
//!
//! Every test runs the real `algopal` binary with `ALGOPAL_*_DIR` pointed at a
//! private temporary directory and a `--store` path inside it, so the suite
//! never touches the operator's real ledger and never opens a network socket.
//!
//! The stores are seeded with `ap_store` events (`ACCOUNT_OPENED`,
//! `DAY_ROLLED`, `MARK_UPDATED`) or, for the flatten case, by driving the real
//! `OmsService` through one preview/confirm/pump so the position is produced by
//! the same code the CLI uses, not by a hand-built projection.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::float_cmp,
    clippy::similar_names
)]

use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ap_core::enums::{Actor, OrderSide, OrderType, TimeInForce};
use ap_core::instruments::InstrumentRegistry;
use ap_core::money::{Currency, Money, Price, Qty};
use ap_core::types::{MarketQuote, RiskPolicy};
use ap_core::{AccountId, BookId, Epoch, LedgerEntry, LedgerEvent};
use ap_oms::{
    ConfirmOutcome, L2Book, Level, OmsConfig, OmsService, PaperVenue, PreviewRequest, QuoteError,
    QuoteSource,
};
use ap_store::EventStore;
use ap_store::projection::InstrumentSpec;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// The stable manual account id the CLI writes (see `commands/ledger.rs`).
const MANUAL_ACCOUNT: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

/// A temporary directory holding one ledger and a hermetic configuration.
struct Sandbox {
    root: PathBuf,
    store: PathBuf,
}

impl Sandbox {
    /// A fresh sandbox with a `data/` directory but no ledger file yet.
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-ledger-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        Self {
            store: root.join("data").join("ledger.sqlite"),
            root,
        }
    }

    /// A command for the binary with every inherited `ALGOPAL_*` variable
    /// removed and the sandbox directories set.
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
            .env("ALGOPAL_LOG_DIR", self.root.join("logs"));
        command.args(args);
        command
    }

    /// Run the binary with every inherited `ALGOPAL_*` variable removed.
    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Run with `--json` first and parse the one envelope.
    fn json(&self, args: &[&str]) -> (Output, Value) {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.run(&full);
        let text = String::from_utf8_lossy(&output.stdout);
        let value = serde_json::from_str(text.trim()).unwrap_or_else(|error| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            panic!("stdout is not one JSON object ({error}): {text}\nstderr: {stderr}")
        });
        (output, value)
    }

    /// The ledger path as a CLI argument.
    fn store_arg(&self) -> &str {
        self.store.to_str().unwrap()
    }

    /// Create an empty, schema-initialized ledger.
    fn empty_store(&self) {
        EventStore::open(&self.store).unwrap();
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The manual account as a typed id.
fn account() -> AccountId {
    MANUAL_ACCOUNT.parse().unwrap()
}

/// The current instant truncated to whole milliseconds, as `ap-store` requires.
fn now_ms() -> Timestamp {
    let now = Timestamp::now();
    Timestamp::from_millisecond(now.as_millisecond()).unwrap()
}

/// One entry the CLI-s own account would write.
fn entry(at: Timestamp, event: LedgerEvent) -> LedgerEntry {
    LedgerEntry {
        at,
        actor: Actor::Operator,
        caller_client: None,
        account: account(),
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event,
    }
}

/// An exact USD amount.
fn usd(text: &str) -> Money {
    Money::parse(text, Currency::Usd).unwrap()
}

/// An exact price.
fn price(text: &str) -> Price {
    Price::try_from(text).unwrap()
}

/// An exact quantity.
fn qty(text: &str) -> Qty {
    Qty::try_from(text).unwrap()
}

/// Seed `ACCOUNT_OPENED`, `DAY_ROLLED` and a BTC mark at 60,000.
///
/// Returns the instant all three events carry.
fn seed_market(path: &Path) -> Timestamp {
    let mut store = EventStore::open(path).unwrap();
    let at = now_ms();
    store
        .append(&entry(
            at,
            LedgerEvent::AccountOpened {
                currency: Currency::Usd,
                starting_cash: usd("100000"),
                timezone: "UTC".to_owned(),
            },
        ))
        .unwrap();
    store
        .append(&entry(
            at,
            LedgerEvent::DayRolled {
                trading_day: at.to_zoned(TimeZone::UTC).date(),
                timezone: "UTC".to_owned(),
                start_of_day_equity: usd("100000"),
            },
        ))
        .unwrap();
    store
        .append(&entry(
            at,
            LedgerEvent::MarkUpdated {
                symbol: "BTC/USD".to_owned(),
                mark: price("60000"),
                observed_at: at,
            },
        ))
        .unwrap();
    at
}

/// A scripted quote and one-level book for the OMS seeding step.
#[derive(Debug)]
struct StaticQuotes {
    quote: MarketQuote,
    book: L2Book,
}

impl QuoteSource for StaticQuotes {
    fn quote(&self, symbol: &str) -> Result<Option<MarketQuote>, QuoteError> {
        Ok((symbol == self.quote.symbol).then(|| self.quote.clone()))
    }

    fn book(&self, symbol: &str) -> Result<Option<L2Book>, QuoteError> {
        Ok((symbol == self.book.symbol).then(|| self.book.clone()))
    }
}

/// A healthy BTC quote at `mark`.
fn btc_quote(mark: &str, at: Timestamp) -> MarketQuote {
    let mark: u64 = mark.parse().unwrap();
    serde_json::from_value(json!({
        "ask": mark,
        "assetClass": "CRYPTO",
        "bid": mark - 1,
        "change24h": 0,
        "changePct24h": 0.0,
        "dataQualityScore": 99,
        "exchange": "Hyperliquid",
        "instrumentType": "PERPETUAL",
        "latencyMs": 1,
        "name": "Bitcoin Perpetual",
        "prevClose": mark,
        "price": mark,
        "provider": "HYPERLIQUID",
        "receivedAt": at.as_millisecond(),
        "sessionState": "OPEN_24_7",
        "status": "LIVE",
        "symbol": "BTC/USD",
        "timestamp": at.as_millisecond(),
        "tradableInPaper": true
    }))
    .unwrap()
}

/// Drive the real OMS through preview/confirm/pump so the store holds a long
/// BTC position of 0.05, then drop the service (closing its store handle).
fn seed_position(path: &Path, at: Timestamp) {
    let registry = InstrumentRegistry::load().unwrap();
    let instrument = registry.get("BTC/USD").unwrap().clone();
    let spec = InstrumentSpec::from_instrument(&instrument).unwrap();
    let quotes = Arc::new(StaticQuotes {
        quote: btc_quote("60000", at),
        book: L2Book {
            symbol: "BTC/USD".to_owned(),
            bids: vec![Level {
                price: price("59999"),
                qty: qty("1000000"),
            }],
            asks: vec![Level {
                price: price("60000"),
                qty: qty("1000000"),
            }],
            at,
        },
    });
    let mut service = OmsService::open(
        EventStore::open(path).unwrap(),
        vec![spec],
        registry,
        RiskPolicy::default(),
        PaperVenue::default(),
        quotes,
        OmsConfig::new(account(), "UTC", None),
    )
    .unwrap();
    let intent = service
        .preview(
            Actor::Operator,
            PreviewRequest {
                book: BookId::Manual,
                symbol: "BTC/USD".to_owned(),
                side: OrderSide::Buy,
                order_type: OrderType::Market,
                qty: qty("0.05"),
                limit_price: None,
                stop_price: None,
                trailing: None,
                time_force: Some(TimeInForce::Gtc),
                expires_at: None,
                reduce_only: false,
                client_order_id: "seed-fill-1".to_owned(),
            },
            at,
        )
        .unwrap();
    assert!(
        intent.risk_evaluation.approved,
        "{:?}",
        intent.risk_evaluation
    );
    match service.confirm(Actor::Operator, intent.id, at).unwrap() {
        ConfirmOutcome::Order(_) | ConfirmOutcome::AlreadyConfirmed(_) => {}
        other => panic!("seed confirm did not submit: {other:?}"),
    }
    let later = Timestamp::from_millisecond(at.as_millisecond() + 1_000).unwrap();
    service.pump(later).unwrap();
    let position = service
        .projection()
        .account(&account())
        .unwrap()
        .ledger
        .books
        .get(&BookId::Manual)
        .unwrap()
        .positions
        .get("BTC/USD")
        .cloned();
    assert_eq!(position.unwrap().qty, qty("0.05"));
}

/// A: an empty store verifies at head 0, tails nothing, and risk show fails
/// closed instead of panicking.
#[test]
fn a_empty_store_verify_tail_and_risk_show() {
    let sandbox = Sandbox::new("empty");
    sandbox.empty_store();

    let verify = sandbox.run(&["audit", "verify", "--store", sandbox.store_arg()]);
    assert!(verify.status.success(), "stderr: {:?}", verify.stderr);
    let verify_text = String::from_utf8_lossy(&verify.stdout);
    assert!(verify_text.contains("checked 0 events"), "{verify_text}");
    assert!(verify_text.contains("head seq 0"), "{verify_text}");

    let (verify_json, verify_value) =
        sandbox.json(&["audit", "verify", "--store", sandbox.store_arg()]);
    assert!(verify_json.status.success());
    assert_eq!(verify_value["status"], "ok");
    assert_eq!(verify_value["ok"], true);
    assert_eq!(verify_value["data"]["head"]["seq"], 0);
    assert_eq!(verify_value["data"]["checked"], 0);

    let tail = sandbox.run(&["audit", "tail", "--store", sandbox.store_arg()]);
    assert!(tail.status.success(), "stderr: {:?}", tail.stderr);
    assert!(
        String::from_utf8_lossy(&tail.stdout).trim().is_empty(),
        "an empty ledger tails nothing"
    );

    let risk = sandbox.run(&["risk", "show", "--store", sandbox.store_arg()]);
    assert_eq!(risk.status.code(), Some(1), "risk show fails closed");
    let risk_text = String::from_utf8_lossy(&risk.stderr);
    assert!(risk_text.contains("is not open"), "{risk_text}");
    assert!(!risk_text.contains("panicked"), "{risk_text}");
}

/// B-70: `audit tail --follow | head` closes the reader after one line and
/// the follower exits cleanly instead of failing on the closed pipe.
#[test]
fn a_following_tail_exits_cleanly_when_the_reader_closes_the_pipe() {
    let sandbox = Sandbox::new("follow-closed-pipe");
    seed_market(&sandbox.store);
    let mut child: Child = sandbox
        .command(&["audit", "tail", "--follow", "--store", sandbox.store_arg()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let stdout = child.stdout.take().expect("piped stdout");
    let mut reader = BufReader::new(stdout);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert!(first.contains("ACCOUNT_OPENED"), "{first}");
    drop(reader);

    // A new event reaches the follower after its reader left, so the write is
    // where the closed pipe is noticed — the same way `| head` ends it.
    let at = now_ms();
    let mut store = EventStore::open(&sandbox.store).unwrap();
    store
        .append(&entry(
            at,
            LedgerEvent::MarkUpdated {
                symbol: "BTC/USD".to_owned(),
                mark: price("60001"),
                observed_at: at,
            },
        ))
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert_eq!(status.code(), Some(0), "follow must exit cleanly");
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("audit tail --follow did not exit after its reader closed");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// B: a seeded store verifies the right head and tails exactly the last two
/// events, in human and JSON form.
#[test]
fn b_seeded_store_verify_and_tail() {
    let sandbox = Sandbox::new("seeded");
    seed_market(&sandbox.store);

    let verify = sandbox.run(&["audit", "verify", "--store", sandbox.store_arg()]);
    assert!(verify.status.success(), "stderr: {:?}", verify.stderr);
    let verify_text = String::from_utf8_lossy(&verify.stdout);
    assert!(verify_text.contains("checked 3 events"), "{verify_text}");
    assert!(verify_text.contains("head seq 3"), "{verify_text}");

    let tail = sandbox.run(&["audit", "tail", "-n", "2", "--store", sandbox.store_arg()]);
    assert!(tail.status.success(), "stderr: {:?}", tail.stderr);
    let tail_text = String::from_utf8_lossy(&tail.stdout);
    let lines: Vec<&str> = tail_text.lines().collect();
    assert_eq!(lines.len(), 2, "exactly two event lines: {tail_text}");
    assert!(lines[0].contains("DAY_ROLLED"), "{tail_text}");
    assert!(lines[1].contains("MARK_UPDATED"), "{tail_text}");
    assert!(lines[1].contains("BTC/USD"), "{tail_text}");

    let (tail_json, value) =
        sandbox.json(&["audit", "tail", "-n", "2", "--store", sandbox.store_arg()]);
    assert!(tail_json.status.success());
    assert_eq!(value["status"], "ok");
    let events = value["data"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    for event in events {
        for key in ["seq", "at", "kind", "actor", "account", "entry"] {
            assert!(event.get(key).is_some(), "missing `{key}` in {event}");
        }
        assert_eq!(event["entry"]["account"], MANUAL_ACCOUNT);
    }
    assert_eq!(events[0]["kind"], "DAY_ROLLED");
    assert_eq!(events[1]["kind"], "MARK_UPDATED");
    assert_eq!(events[1]["entry"]["event"]["mark"], "60000");
}

/// C: risk show prints the equity and the policy, and JSON carries the same
/// exact numbers.
#[test]
fn c_risk_show_seeded_account() {
    let sandbox = Sandbox::new("risk");
    let at = seed_market(&sandbox.store);
    let today = at.to_zoned(TimeZone::UTC).date().to_string();

    let human = sandbox.run(&["risk", "show", "--store", sandbox.store_arg()]);
    assert!(human.status.success(), "stderr: {:?}", human.stderr);
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("$100000"), "{text}");
    assert!(text.contains("max order $5000"), "{text}");
    assert!(text.contains("kill switch  off"), "{text}");
    assert!(text.contains(&today), "{text}");

    let (json, value) = sandbox.json(&["risk", "show", "--store", sandbox.store_arg()]);
    assert!(json.status.success(), "stderr: {:?}", json.stderr);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["account"], MANUAL_ACCOUNT);
    assert_eq!(value["data"]["portfolio"]["equityUsd"], "100000");
    assert_eq!(value["data"]["portfolio"]["cashBalanceUsd"], "100000");
    assert_eq!(value["data"]["policy"]["maxOrderNotionalUsd"], "5000");
    assert_eq!(value["data"]["policy"]["maxDailyLossPct"], 2.0);
    assert_eq!(value["data"]["killSwitch"]["level"], "off");
    assert_eq!(value["data"]["day"]["tradingDay"], today);
    assert_eq!(value["data"]["day"]["startOfDayEquity"], "100000");
    assert_eq!(value["data"]["policySource"], "config");
}

/// `risk set` writes one `RISK_POLICY_SET`, keeps untouched limits, and is
/// visible to both `risk show` and the OMS's effective policy. Invalid or
/// unsettable assignments append nothing.
#[test]
fn risk_set_changes_limits_in_the_ledger() {
    let sandbox = Sandbox::new("risk-set");
    seed_market(&sandbox.store);

    let (set, value) = sandbox.json(&[
        "risk",
        "set",
        "max_daily_loss_pct=1.25",
        "max-open-positions=4",
        "allow_shorting=true",
    ]);
    assert!(set.status.success(), "stderr: {:?}", set.stderr);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["policy"]["maxDailyLossPct"], 1.25);
    assert_eq!(value["data"]["policy"]["maxOpenPositions"], 4);
    assert_eq!(value["data"]["policy"]["allowShorting"], true);
    assert_eq!(value["data"]["policy"]["maxOrderNotionalUsd"], "5000");
    assert_eq!(value["data"]["policySource"], "ledger");
    let seq = value["data"]["seq"].as_u64().unwrap();

    let (show, shown) = sandbox.json(&["risk", "show", "--store", sandbox.store_arg()]);
    assert!(show.status.success(), "stderr: {:?}", show.stderr);
    assert_eq!(shown["data"]["policySource"], "ledger");
    assert_eq!(shown["data"]["policy"]["maxDailyLossPct"], 1.25);
    assert_eq!(shown["data"]["policy"]["maxOpenPositions"], 4);
    assert_eq!(shown["data"]["policy"]["maxOrderNotionalUsd"], "5000");

    // One newest event carries the policy and the operator actor.
    let store = EventStore::open(&sandbox.store).unwrap();
    assert_eq!(store.head().unwrap().seq, seq);
    let newest = store.get(seq).unwrap().expect("newest event");
    assert!(
        matches!(newest.entry.event, LedgerEvent::RiskPolicySet { .. }),
        "{:?}",
        newest.entry.event
    );

    // Refused assignments never reach the ledger.
    for assignment in [
        "max_daily_loss_pct=101",
        "live_trading_locked=false",
        "not_a_limit=1",
        "max_open_positions",
        "max_open_positions=abc",
    ] {
        let before = EventStore::open(&sandbox.store)
            .unwrap()
            .head()
            .unwrap()
            .seq;
        let (refused, error) = sandbox.json(&["risk", "set", assignment]);
        assert!(
            !refused.status.success(),
            "{assignment} unexpectedly succeeded"
        );
        assert_eq!(
            refused.status.code(),
            Some(1),
            "{assignment}: {:?}",
            refused.stderr
        );
        assert_eq!(error["status"], "error");
        let after = EventStore::open(&sandbox.store)
            .unwrap()
            .head()
            .unwrap()
            .seq;
        assert_eq!(after, before, "{assignment} appended an event");
    }
    let (refused, _) = sandbox.json(&["risk", "set", "max_order_notional_usd=-1"]);
    assert!(!refused.status.success());
    let after = EventStore::open(&sandbox.store)
        .unwrap()
        .head()
        .unwrap()
        .seq;
    assert_eq!(after, seq, "invalid policy was appended");
}

/// F03: this build has no standing economic calendar, so the blackout window
/// cannot be switched on, and trying changes nothing.
#[test]
fn risk_set_refuses_a_blackout_window_without_a_calendar() {
    let sandbox = Sandbox::new("blackout-set");
    seed_market(&sandbox.store);
    let store = sandbox.store_arg();
    let buy = || sandbox.json(&["order", "preview", "BTC", "buy", "0.01", "--store", store]);
    let head = || EventStore::open(&sandbox.store).unwrap().head().unwrap();
    let (before, value) = buy();
    assert!(before.status.success(), "{value}");

    let written = head();
    let (refused, value) = sandbox.json(&[
        "risk",
        "set",
        "max_open_positions=3",
        "blackout_window_enabled=true",
        "--store",
        store,
    ]);
    assert_eq!(refused.status.code(), Some(1), "{value}");
    assert_eq!(value["error"]["kind"], "validation", "{value}");
    let message = value["error"]["message"].as_str().unwrap();
    for part in ["no economic calendar is configured", "unchanged"] {
        assert!(message.contains(part), "{part}: {message}");
    }
    assert_eq!(head(), written, "a refused change was recorded");

    let (_, shown) = sandbox.json(&["risk", "show", "--store", store]);
    assert_eq!(shown["data"]["policy"]["blackoutWindowEnabled"], false);
    assert_eq!(shown["data"]["policy"]["maxOpenPositions"], 6, "{shown}");
    let (after, value) = buy();
    assert!(after.status.success(), "the same buy as before: {value}");
}

/// F03: a ledger whose window was switched on by an earlier version. It refuses
/// new risk, says why, still closes its position and can be put right.
#[test]
fn a_ledger_with_a_blackout_window_and_no_calendar_can_be_closed_and_repaired() {
    let sandbox = Sandbox::new("blackout-legacy");
    let at = seed_market(&sandbox.store);
    seed_position(&sandbox.store, at);
    EventStore::open(&sandbox.store)
        .unwrap()
        .append(&entry(
            now_ms(),
            LedgerEvent::RiskPolicySet {
                policy: Box::new(RiskPolicy {
                    blackout_window_enabled: true,
                    ..RiskPolicy::default()
                }),
            },
        ))
        .unwrap();
    let store = sandbox.store_arg();
    let run = |args: &[&str]| {
        let mut full = args.to_vec();
        full.extend(["--store", store]);
        sandbox.json(&full)
    };

    let (refused, value) = run(&["order", "preview", "BTC", "buy", "0.01"]);
    assert_eq!(refused.status.code(), Some(1), "{value}");
    assert!(
        value.to_string().contains("no economic calendar"),
        "{value}"
    );

    let (_, shown) = run(&["risk", "show"]);
    let note = shown["data"]["policyNote"].as_str().unwrap_or_default();
    for part in [
        "no economic calendar is configured",
        "add risk are refused",
        "blackout_window_enabled=false",
    ] {
        assert!(note.contains(part), "{part}: {shown}");
    }

    // A tighter limit is welcome at any time.
    let (tighter, value) = run(&["risk", "set", "max_open_positions=3"]);
    assert!(tighter.status.success(), "{value}");

    let (exit, value) = run(&["order", "preview", "BTC", "sell", "0.05", "--reduce-only"]);
    assert!(exit.status.success(), "the position is trapped: {value}");
    let (flatten, value) = run(&["kill", "flatten"]);
    assert!(flatten.status.success(), "the emergency close: {value}");
    assert_eq!(value["data"]["orderIds"].as_array().unwrap().len(), 1);

    let (off, value) = run(&["risk", "set", "blackout_window_enabled=false"]);
    assert!(off.status.success(), "{value}");
    let (_, shown) = run(&["risk", "show"]);
    assert_eq!(shown["data"]["policyNote"], Value::Null, "{shown}");
    assert_eq!(shown["data"]["policy"]["maxOpenPositions"], 3, "{shown}");
    let ledger = EventStore::open(&sandbox.store).unwrap();
    assert!(ledger.verify().unwrap().is_intact());
}

/// `paper deposit|withdraw|reset` move only paper cash, refuse overdrafts and
/// non-positive amounts without appending, and reset starts a new epoch while
/// keeping earlier history.
#[test]
fn paper_deposit_withdraw_and_reset_keep_history() {
    let sandbox = Sandbox::new("paper-cash");
    seed_market(&sandbox.store);
    let store = sandbox.store_arg();

    let (deposit, value) = sandbox.json(&["paper", "deposit", "500", "--store", store]);
    assert!(deposit.status.success(), "stderr: {:?}", deposit.stderr);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["amount"], "500");
    assert_eq!(value["data"]["cash"], "100500");
    let after_deposit_seq = value["data"]["seq"].as_u64().unwrap();
    let stored = EventStore::open(&sandbox.store).unwrap();
    let entries = stored.read_range(1, 100).unwrap();
    assert_eq!(
        entries.last().unwrap().entry.caller_client.as_deref(),
        Some("cli"),
        "a CLI write names its client in the chain (schema v3)"
    );
    assert!(stored.verify().unwrap().is_intact());

    let (withdraw, value) = sandbox.json(&["paper", "withdraw", "100.25", "--store", store]);
    assert!(withdraw.status.success(), "stderr: {:?}", withdraw.stderr);
    assert_eq!(value["data"]["cash"], "100399.75");
    let after_withdraw_seq = value["data"]["seq"].as_u64().unwrap();
    assert_eq!(after_withdraw_seq, after_deposit_seq + 1);

    for (command, amount) in [
        ("deposit", "0"),
        ("deposit", "-5"),
        ("deposit", "abc"),
        ("withdraw", "0"),
        ("withdraw", "-1"),
        ("withdraw", "1000000"),
    ] {
        let (refused, _) = sandbox.json(&["paper", command, amount, "--store", store]);
        assert!(
            !refused.status.success(),
            "{command} {amount} unexpectedly succeeded"
        );
        assert_eq!(
            EventStore::open(&sandbox.store)
                .unwrap()
                .head()
                .unwrap()
                .seq,
            after_withdraw_seq,
            "{command} {amount} appended an event"
        );
    }

    // Reset without --yes changes nothing.
    let (refused, _) = sandbox.json(&["paper", "reset", "--store", store]);
    assert!(!refused.status.success());
    assert_eq!(
        EventStore::open(&sandbox.store)
            .unwrap()
            .head()
            .unwrap()
            .seq,
        after_withdraw_seq
    );

    let (reset, value) = sandbox.json(&[
        "paper", "reset", "--yes", "--amount", "25000", "--store", store,
    ]);
    assert!(reset.status.success(), "stderr: {:?}", reset.stderr);
    assert_eq!(value["data"]["epoch"], "2");
    assert_eq!(value["data"]["startingCash"], "25000");
    assert_eq!(value["data"]["cash"], "25000");
    let reset_seq = value["data"]["seq"].as_u64().unwrap();
    assert!(reset_seq > after_withdraw_seq);

    // History is kept: both earlier cash events are still readable.
    let log = EventStore::open(&sandbox.store).unwrap();
    let kinds: Vec<_> = (1..=reset_seq)
        .filter_map(|seq| log.get(seq).unwrap())
        .map(|row| row.entry.event.kind())
        .collect();
    assert!(kinds.contains(&"CASH_DEPOSITED"));
    assert!(kinds.contains(&"CASH_WITHDRAWN"));
    assert_eq!(kinds.last(), Some(&"PAPER_ACCOUNT_RESET"));

    let (show, shown) = sandbox.json(&["risk", "show", "--store", store]);
    assert!(show.status.success(), "stderr: {:?}", show.stderr);
    assert_eq!(shown["data"]["valuation"]["cash"], "25000");
    assert_eq!(shown["data"]["day"]["startOfDayEquity"], "25000");

    let (orders, listed) = sandbox.json(&["orders", "--all", "--store", store]);
    assert!(orders.status.success(), "stderr: {:?}", orders.stderr);
    assert_eq!(listed["data"]["total"], 0);
    let (positions, listed) = sandbox.json(&["positions", "--store", store]);
    assert!(positions.status.success(), "stderr: {:?}", positions.stderr);
    assert_eq!(listed["data"]["total"], 0);

    // A second reset advances the epoch again and uses the default cash.
    let (reset, value) = sandbox.json(&["paper", "reset", "--yes", "--store", store]);
    assert!(reset.status.success(), "stderr: {:?}", reset.stderr);
    assert_eq!(value["data"]["epoch"], "3");
    assert_eq!(value["data"]["startingCash"], "100000");
}

/// D: an affordable preview is approved with an intent id; one far beyond the
/// capital is blocked with reasons and exit 2.
#[test]
fn d_order_preview_approved_and_blocked() {
    let sandbox = Sandbox::new("preview");
    seed_market(&sandbox.store);

    let (approved, value) = sandbox.json(&[
        "order",
        "preview",
        "BTC",
        "buy",
        "0.05",
        "--store",
        sandbox.store_arg(),
    ]);
    assert!(approved.status.success(), "stderr: {:?}", approved.stderr);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["approved"], true);
    assert_eq!(value["data"]["symbol"], "BTC/USD");
    assert_eq!(value["data"]["qty"], "0.05");
    assert_eq!(value["data"]["referencePrice"], "60000");
    assert!(value["data"]["intentId"].as_str().unwrap().len() >= 26);
    assert!(
        value["data"]["expiresAt"].as_i64().unwrap() > value["data"]["createdAt"].as_i64().unwrap()
    );

    let (blocked, value) = sandbox.json(&[
        "order",
        "preview",
        "BTC",
        "buy",
        "1000",
        "--store",
        sandbox.store_arg(),
    ]);
    assert_eq!(blocked.status.code(), Some(2), "a risk block exits 2");
    assert_eq!(value["status"], "blocked");
    assert_eq!(value["data"]["approved"], false);
    let reasons = value["data"]["blockedReasons"].as_array().unwrap();
    assert!(!reasons.is_empty(), "every failed rule is printed: {value}");
    assert!(
        reasons
            .iter()
            .any(|reason| reason.as_str().unwrap().contains("MAX_ORDER_NOTIONAL")),
        "the single-order cap is named: {value}"
    );
    let human = sandbox.run(&[
        "order",
        "preview",
        "BTC",
        "buy",
        "1000",
        "--store",
        sandbox.store_arg(),
    ]);
    assert_eq!(human.status.code(), Some(2));
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("BLOCK"), "{text}");
}

/// E: confirm after preview creates an order; an unknown intent exits 3.
#[test]
fn e_order_confirm_and_unknown_intent() {
    let sandbox = Sandbox::new("confirm");
    seed_market(&sandbox.store);

    let (preview, value) = sandbox.json(&[
        "order",
        "preview",
        "BTC",
        "buy",
        "0.05",
        "--store",
        sandbox.store_arg(),
    ]);
    assert!(preview.status.success(), "stderr: {:?}", preview.stderr);
    let intent_id = value["data"]["intentId"].as_str().unwrap().to_owned();

    let (confirm, value) = sandbox.json(&[
        "order",
        "confirm",
        &intent_id,
        "--store",
        sandbox.store_arg(),
    ]);
    assert!(confirm.status.success(), "stderr: {:?}", confirm.stderr);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["outcome"], "submitted");
    let order_id = value["data"]["orderId"].as_str().unwrap();
    assert!(!order_id.is_empty());
    assert_eq!(value["data"]["order"]["symbol"], "BTC/USD");
    assert_eq!(value["data"]["order"]["phase"], "SUBMITTED");

    let (unknown, value) = sandbox.json(&[
        "order",
        "confirm",
        MANUAL_ACCOUNT,
        "--store",
        sandbox.store_arg(),
    ]);
    assert_eq!(unknown.status.code(), Some(3), "a state error exits 3");
    assert_eq!(value["status"], "error");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown intent"),
        "{value}"
    );
}

/// F: halt blocks a preview (2), off restores it, and flatten returns the
/// closing order id for a seeded position.
#[test]
fn f_kill_switch_round_trip() {
    let sandbox = Sandbox::new("kill");
    let at = seed_market(&sandbox.store);

    let (halt, value) = sandbox.json(&["kill", "halt", "--store", sandbox.store_arg()]);
    assert!(halt.status.success(), "stderr: {:?}", halt.stderr);
    assert_eq!(value["data"]["level"], "halt");

    let (blocked, value) = sandbox.json(&[
        "order",
        "preview",
        "BTC",
        "buy",
        "0.01",
        "--store",
        sandbox.store_arg(),
    ]);
    assert_eq!(blocked.status.code(), Some(2), "halt blocks new risk");
    assert_eq!(value["status"], "error");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("kill switch"),
        "{value}"
    );

    let (off, value) = sandbox.json(&["kill", "off", "--store", sandbox.store_arg()]);
    assert!(off.status.success(), "stderr: {:?}", off.stderr);
    assert_eq!(value["data"]["level"], "off");

    let (allowed, value) = sandbox.json(&[
        "order",
        "preview",
        "BTC",
        "buy",
        "0.01",
        "--store",
        sandbox.store_arg(),
    ]);
    assert!(allowed.status.success(), "off restores previews: {value}");

    seed_position(&sandbox.store, at);
    let (flatten, value) = sandbox.json(&["kill", "flatten", "--store", sandbox.store_arg()]);
    assert!(flatten.status.success(), "stderr: {:?}", flatten.stderr);
    assert_eq!(value["data"]["level"], "flatten");
    let order_ids = value["data"]["orderIds"].as_array().unwrap();
    assert!(
        !order_ids.is_empty(),
        "a flatten order id is returned: {value}"
    );
    assert_eq!(value["data"]["orders"][0]["symbol"], "BTC/USD");
    assert_eq!(value["data"]["orders"][0]["book"], "MANUAL");
    assert_eq!(value["data"]["orders"][0]["side"], "SELL");
}

/// Manual smoke seeding, ignored by the normal suite.
///
/// Set `ALGOPAL_SMOKE_STORE` to the file to create. Set
/// `ALGOPAL_SMOKE_POSITION=1` to also take a 0.05 BTC long through the real
/// OMS. Run with:
/// `cargo test -p ap-cli --test ledger_commands -- --ignored seed_manual_smoke_store`
#[test]
#[ignore = "manual smoke: seeds a store named by ALGOPAL_SMOKE_STORE"]
fn seed_manual_smoke_store() {
    let Some(raw) = std::env::var_os("ALGOPAL_SMOKE_STORE") else {
        return;
    };
    let path = PathBuf::from(raw);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.clone().into_os_string();
        file.push(suffix);
        let _ = std::fs::remove_file(file);
    }
    let at = seed_market(&path);
    if std::env::var_os("ALGOPAL_SMOKE_POSITION").is_some() {
        seed_position(&path, at);
    }
    eprintln!("seeded {} for account {MANUAL_ACCOUNT}", path.display());
}

/// G: `mark set` writes the price a paper order confirms at, on an empty store.
/// Without a mark, confirm refuses with "no quote with a positive price".
#[test]
fn g_mark_set_lets_an_order_confirm_on_an_empty_store() {
    let sandbox = Sandbox::new("mark");

    let (refused, value) =
        sandbox.json(&["mark", "set", "BTC", "0", "--store", sandbox.store_arg()]);
    assert!(!refused.status.success(), "a zero price is refused");
    assert_eq!(value["status"], "error", "{value}");

    let (set, value) = sandbox.json(&[
        "mark",
        "set",
        "BTC",
        "60000",
        "--store",
        sandbox.store_arg(),
    ]);
    assert!(set.status.success(), "stderr: {:?}", set.stderr);
    assert_eq!(value["status"], "ok", "{value}");
    assert_eq!(value["data"]["symbol"], "BTC/USD");
    assert_eq!(value["data"]["price"], "60000");

    let (preview, value) = sandbox.json(&[
        "order",
        "preview",
        "BTC",
        "buy",
        "0.05",
        "--type",
        "limit",
        "--price",
        "60000",
        "--store",
        sandbox.store_arg(),
    ]);
    assert!(preview.status.success(), "stderr: {:?}", preview.stderr);
    let intent_id = value["data"]["intentId"].as_str().unwrap().to_owned();

    let (confirm, value) = sandbox.json(&[
        "order",
        "confirm",
        &intent_id,
        "--store",
        sandbox.store_arg(),
    ]);
    assert!(confirm.status.success(), "{value}");
    assert_eq!(value["data"]["outcome"], "submitted");
}

#[test]
fn h_a_market_preview_with_a_price_uses_it_as_the_reference_not_a_limit() {
    let sandbox = Sandbox::new("market-price");
    let (set, value) = sandbox.json(&[
        "mark",
        "set",
        "BTC",
        "60000",
        "--store",
        sandbox.store_arg(),
    ]);
    assert!(set.status.success(), "{value}");

    // `--price` on a market order is the reference the quote is taken at. It is
    // not a limit: the OMS refuses a market order that carries one.
    let (preview, value) = sandbox.json(&[
        "order",
        "preview",
        "BTC",
        "buy",
        "0.05",
        "--price",
        "61000",
        "--store",
        sandbox.store_arg(),
    ]);
    assert!(
        preview.status.success(),
        "a market preview is valid: {value}"
    );
    assert_eq!(value["data"]["orderType"], "MARKET", "{value}");
    assert!(value["data"]["limitPrice"].is_null(), "{value}");
    let reference = value["data"]["referencePrice"].as_str().unwrap();
    assert_eq!(
        Price::try_from(reference).unwrap(),
        Price::try_from("61000").unwrap(),
        "{value}"
    );
}

/// I: `audit verify --store <missing>` fails closed instead of reporting a
/// pass (AP-027); the default path with no ledger stays a first-run state.
#[test]
fn i_audit_verify_explicit_missing_store_fails_closed() {
    let sandbox = Sandbox::new("missing-verify");
    let missing = sandbox.root.join("data").join("typo.sqlite");
    let missing_arg = missing.to_str().unwrap();

    let verify = sandbox.run(&["audit", "verify", "--store", missing_arg]);
    assert_eq!(
        verify.status.code(),
        Some(1),
        "a missing explicit --store must fail closed: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );
    let stderr = String::from_utf8_lossy(&verify.stderr);
    assert!(stderr.contains("no ledger at"), "{stderr}");
    assert!(stderr.contains("typo.sqlite"), "{stderr}");

    let (verify_json, value) = sandbox.json(&["audit", "verify", "--store", missing_arg]);
    assert_eq!(verify_json.status.code(), Some(1), "{value}");
    assert_eq!(value["status"], "error", "{value}");
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["error"]["kind"], "config", "{value}");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no ledger at"),
        "{value}"
    );

    // Without --store the default path is still a normal first-run state.
    let default_run = sandbox.run(&["audit", "verify"]);
    assert!(
        default_run.status.success(),
        "the default ledger stays optional: {:?}",
        String::from_utf8_lossy(&default_run.stderr)
    );
}
