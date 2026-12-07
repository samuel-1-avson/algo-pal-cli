//! Shared fixtures for the `ap-store` integration tests.
//!
//! Every test owns a unique directory under the system temp directory and
//! removes it on drop. No test touches the network.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::must_use_candidate,
    clippy::missing_panics_doc
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ap_core::enums::Actor;
use ap_core::ids::{AccountId, AgentId, BotId, CorrelationId, IntentId};
use ap_core::ledger::{
    BookId, Budget, BudgetSubject, Epoch, KillSwitchLevel, LedgerEntry, LedgerEvent,
};
use ap_core::money::{Currency, Money, Price};
use jiff::Timestamp;
use jiff::civil::Date;
use rusqlite::Connection;

/// `2026-01-01T00:00:00Z` in Unix milliseconds.
pub const OPEN_MS: i64 = 1_767_225_600_000;

const BOT: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A unique temp directory that removes itself when the test ends.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(label: &str) -> Self {
        let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ap-store-{}-{unique}-{label}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp directory is creatable");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The event-store file inside this directory.
    pub fn db(&self) -> PathBuf {
        self.path.join("events.sqlite")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn ts(offset_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(OPEN_MS + offset_ms).expect("test instant is representable")
}

pub fn usd(amount: &str) -> Money {
    Money::parse(amount, Currency::Usd).expect("test amount is valid")
}

pub fn account() -> AccountId {
    AccountId::from_parts(9, 9).expect("valid account id")
}

pub fn bot() -> BotId {
    BOT.parse().expect("valid bot id")
}

/// A plain entry by the operator in the first epoch.
pub fn entry(offset_ms: i64, event: LedgerEvent) -> LedgerEntry {
    LedgerEntry {
        at: ts(offset_ms),
        actor: Actor::Operator,
        account: account(),
        epoch: Epoch::FIRST,
        correlation: None,
        causation_seq: None,
        event,
    }
}

/// Nine entries covering eight event kinds.
///
/// Seq 3 (index 2) is a `KILL_SWITCH_SET` by the operator whose reason is
/// `operator`; the audit tests tamper with it.
pub fn sample_entries() -> Vec<LedgerEntry> {
    let agent: AgentId = BOT.parse().expect("valid agent id");
    let mut entries = vec![
        entry(
            0,
            LedgerEvent::AccountOpened {
                currency: Currency::Usd,
                starting_cash: usd("100000.00"),
                timezone: "UTC".to_owned(),
            },
        ),
        entry(
            1_000,
            LedgerEvent::CashDeposited {
                book: BookId::Bot(bot()),
                amount: usd("2500.5"),
            },
        ),
        entry(
            2_000,
            LedgerEvent::KillSwitchSet {
                level: Some(KillSwitchLevel::HaltNew),
                reason: "operator".to_owned(),
            },
        ),
        entry(
            3_000,
            LedgerEvent::MarkUpdated {
                symbol: "BTC/USD".to_owned(),
                mark: "100250.5".parse::<Price>().expect("valid price"),
                observed_at: ts(2_500),
            },
        ),
        entry(
            4_000,
            LedgerEvent::IntentExpired {
                intent_id: IntentId::from_parts(1, 1).expect("valid intent id"),
            },
        ),
        entry(
            5_000,
            LedgerEvent::DayRolled {
                trading_day: Date::constant(2026, 12, 7),
                timezone: "America/New_York".to_owned(),
                start_of_day_equity: usd("100123.45"),
            },
        ),
        entry(
            6_000,
            LedgerEvent::BudgetSet {
                subject: BudgetSubject::Agent(agent),
                budget: Some(Budget {
                    max_order_notional: usd("5000"),
                    max_orders_per_day: 20,
                    max_loss_per_day: usd("250"),
                    expires_at: Some(ts(86_400_000)),
                }),
            },
        ),
        entry(
            7_000,
            LedgerEvent::RiskPolicySet {
                policy: Box::default(),
            },
        ),
        entry(
            8_000,
            LedgerEvent::KillSwitchSet {
                level: None,
                reason: "cleared".to_owned(),
            },
        ),
    ];
    // Vary the provenance so every denormalized column has a non-default value
    // somewhere in the log.
    entries[1].actor = Actor::Bot(bot());
    entries[4].correlation = Some(CorrelationId::from_parts(4, 4).expect("valid correlation id"));
    entries[4].causation_seq = Some(3);
    entries[5].actor = Actor::System;
    entries[8].epoch = Epoch::FIRST.next().expect("second epoch");
    entries
}

/// A deterministic entry for bulk tests; the kind cycles with `index`.
pub fn numbered_entry(index: u64) -> LedgerEntry {
    let offset = i64::try_from(index).expect("small index") * 1_000;
    let event = match index % 4 {
        0 => LedgerEvent::MarkUpdated {
            symbol: "ETH/USD".to_owned(),
            mark: format!("{}.25", 3_000 + index)
                .parse::<Price>()
                .expect("valid price"),
            observed_at: ts(offset),
        },
        1 => LedgerEvent::CashDeposited {
            book: BookId::Manual,
            amount: usd(&format!("{index}.01")),
        },
        2 => LedgerEvent::KillSwitchSet {
            level: Some(KillSwitchLevel::Flatten),
            reason: format!("drill {index}"),
        },
        _ => LedgerEvent::IntentExpired {
            intent_id: IntentId::from_parts(index, u128::from(index)).expect("valid intent id"),
        },
    };
    entry(offset, event)
}

/// A second, raw connection to the store file.
pub fn raw(db: &Path) -> Connection {
    let conn = Connection::open(db).expect("raw connection opens");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout is settable");
    conn
}

/// A raw connection with both append-only triggers dropped, for tampering.
pub fn tamper(db: &Path) -> Connection {
    let conn = raw(db);
    conn.execute_batch("DROP TRIGGER events_no_update; DROP TRIGGER events_no_delete;")
        .expect("triggers drop");
    conn
}

/// The raw `payload`, `prev_hash` and `hash` of one row.
pub fn raw_row(conn: &Connection, seq: i64) -> (String, Vec<u8>, Vec<u8>) {
    conn.query_row(
        "SELECT payload, prev_hash, hash FROM events WHERE seq = ?1",
        [seq],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .expect("row exists")
}

/// `BLAKE3(prev_hash || seq as u64 big-endian || payload)`, computed by hand.
pub fn manual_hash(prev_hash: &[u8], seq: u64, payload: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(prev_hash);
    hasher.update(&seq.to_be_bytes());
    hasher.update(payload);
    *hasher.finalize().as_bytes()
}
