//! `algopal bots logs`: one bot's ledger events, in sequence order.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use ap_core::enums::Actor;
use ap_core::ids::{AccountId, BotId};
use ap_core::ledger::{BookId, Epoch, LedgerEntry, LedgerEvent};
use ap_core::money::{Currency, Money};
use ap_store::EventStore;
use jiff::Timestamp;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_algopal");
const BOT_A: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const BOT_B: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";
const OPEN_MS: i64 = 1_767_225_600_000;

struct Sandbox {
    root: PathBuf,
    data: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-botlogs-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        Self { root, data }
    }

    fn store(&self) -> PathBuf {
        self.data.join("ledger.sqlite")
    }

    fn run(&self, args: &[&str]) -> Output {
        let inherited: Vec<std::ffi::OsString> = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_string_lossy().starts_with("ALGOPAL_"))
            .collect();
        let mut command = Command::new(BIN);
        for key in inherited {
            command.env_remove(key);
        }
        command
            .env("ALGOPAL_CONFIG_DIR", self.root.join("config"))
            .env("ALGOPAL_DATA_DIR", &self.data)
            .env("ALGOPAL_CACHE_DIR", self.root.join("cache"))
            .env("ALGOPAL_LOG_DIR", self.root.join("logs"));
        command.args(args);
        command.output().unwrap()
    }

    fn json(&self, args: &[&str]) -> (Output, Value) {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.run(&full);
        let text = String::from_utf8_lossy(&output.stdout);
        let value = serde_json::from_str(text.trim()).unwrap_or_else(|error| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            panic!("stdout is not JSON ({error}): {text}\nstderr: {stderr}")
        });
        (output, value)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn usd(amount: &str) -> Money {
    Money::parse(amount, Currency::Usd).unwrap()
}

fn entry(offset_ms: i64, actor: Actor, book: BookId) -> LedgerEntry {
    let event = if offset_ms == 0 {
        LedgerEvent::AccountOpened {
            currency: Currency::Usd,
            starting_cash: usd("100000"),
            timezone: "UTC".to_owned(),
        }
    } else {
        LedgerEvent::CashDeposited {
            book,
            amount: usd("10"),
        }
    };
    LedgerEntry {
        at: Timestamp::from_millisecond(OPEN_MS + offset_ms).unwrap(),
        actor,
        caller_client: None,
        account: AccountId::from_parts(9, 9).unwrap(),
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event,
    }
}

fn seed_bot_events(path: &PathBuf) -> [u64; 3] {
    let mut store = EventStore::open(path).unwrap();
    let bot_a: BotId = BOT_A.parse().unwrap();
    let bot_b: BotId = BOT_B.parse().unwrap();
    let operator = Actor::Operator;
    let seq_open = store
        .append(&entry(0, operator, BookId::Manual))
        .unwrap()
        .seq;
    let seq_a_book = store
        .append(&entry(1_000, operator, BookId::Bot(bot_a)))
        .unwrap()
        .seq;
    let seq_b = store
        .append(&entry(2_000, Actor::Bot(bot_b), BookId::Bot(bot_b)))
        .unwrap()
        .seq;
    let seq_a_actor = store
        .append(&entry(3_000, Actor::Bot(bot_a), BookId::Manual))
        .unwrap()
        .seq;
    let seq_other = store
        .append(&entry(4_000, operator, BookId::Manual))
        .unwrap()
        .seq;
    let seq_a_last = store
        .append(&entry(5_000, Actor::Bot(bot_a), BookId::Bot(bot_a)))
        .unwrap()
        .seq;
    assert!(seq_open < seq_a_book && seq_b < seq_a_actor && seq_other < seq_a_last);
    [seq_a_book, seq_a_actor, seq_a_last]
}

#[test]
fn bots_logs_shows_only_that_bots_events_oldest_first() {
    let sandbox = Sandbox::new("filter");
    let store = sandbox.store();
    let expected = seed_bot_events(&store);
    let store_arg = store.to_str().unwrap();

    let (output, value) = sandbox.json(&["bots", "logs", BOT_A, "--store", store_arg]);
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["botId"], BOT_A);
    assert_eq!(value["data"]["present"], true);
    assert_eq!(value["data"]["follow"], false);
    let events = value["data"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 3);
    let seqs: Vec<u64> = events
        .iter()
        .map(|event| event["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, expected);
    for event in events {
        assert_eq!(event["kind"], "CASH_DEPOSITED");
    }

    // `--limit` keeps the newest matching events, still oldest first.
    let (limited_output, limited) =
        sandbox.json(&["bots", "logs", BOT_A, "--store", store_arg, "--limit", "2"]);
    assert!(limited_output.status.success());
    let limited_seqs: Vec<u64> = limited["data"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(limited_seqs, [expected[1], expected[2]]);

    // Human output prints one line per matching event, without the other bot.
    let human = sandbox.run(&["bots", "logs", BOT_A, "--store", store_arg]);
    assert!(human.status.success(), "stderr: {:?}", human.stderr);
    let text = String::from_utf8_lossy(&human.stdout);
    assert_eq!(text.lines().count(), 3);
    assert!(text.contains("CASH_DEPOSITED"));
    assert!(!text.contains(BOT_B));
}

#[test]
fn bots_logs_rejects_bad_ids_and_reports_a_missing_ledger() {
    let sandbox = Sandbox::new("errors");
    let store = sandbox.store();
    seed_bot_events(&store);
    let store_arg = store.to_str().unwrap();

    let (bad, value) = sandbox.json(&["bots", "logs", "not-a-bot", "--store", store_arg]);
    assert_eq!(bad.status.code(), Some(1));
    assert_eq!(value["status"], "error");
    assert_eq!(value["error"]["kind"], "validation");

    let (zero, value) =
        sandbox.json(&["bots", "logs", BOT_A, "--store", store_arg, "--limit", "0"]);
    assert_eq!(zero.status.code(), Some(1));
    assert_eq!(value["error"]["kind"], "validation");

    let missing = sandbox.root.join("absent.sqlite");
    let (empty, value) =
        sandbox.json(&["bots", "logs", BOT_A, "--store", missing.to_str().unwrap()]);
    assert!(empty.status.success());
    assert_eq!(value["data"]["present"], false);
    assert_eq!(value["data"]["events"].as_array().unwrap().len(), 0);
}
