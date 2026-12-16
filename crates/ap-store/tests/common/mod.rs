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
        caller_client: None,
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

/// Builders and a harness for the projection tests (P5-T07).
pub mod kit {
    use ap_core::enums::{
        Actor, IntentStatus, OperationalMode, OrderSide, OrderStatus, OrderType, ProviderId,
    };
    use ap_core::ids::{AccountId, BotId, FillId, IntentId, OrderId};
    use ap_core::ledger::{BookId, Epoch, INTENT_TTL_MS, LedgerEntry, LedgerEvent};
    use ap_core::money::{Currency, Money, Price, Qty};
    use ap_core::types::{Fill, Order, OrderIntent, RiskEvaluation};
    use ap_store::projection::{
        AccountState, AccountValuation, InstrumentSpec, Projection, ProjectionError, ValuationKind,
    };
    use jiff::{SignedDuration, Timestamp};
    use rust_decimal::Decimal;

    use super::{account, bot, ts, usd};

    /// A cash-settled symbol: multiplier 1, maximum leverage 1.
    pub const SPOT: &str = "BTC/USD";
    /// A margined perpetual: multiplier 1, maximum leverage 10.
    pub const PERP: &str = "BTC-PERP";

    const OTHER_BOT: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";

    pub fn dec(text: &str) -> Decimal {
        Decimal::from_str_exact(text).expect("test decimal is valid")
    }

    pub fn qty(text: &str) -> Qty {
        text.parse().expect("test quantity is valid")
    }

    pub fn price(text: &str) -> Price {
        text.parse().expect("test price is valid")
    }

    pub fn money(amount: Decimal) -> Money {
        Money::new(amount, Currency::Usd).expect("test amount is valid")
    }

    /// A second account, distinct from [`account`].
    pub fn second_account() -> AccountId {
        AccountId::from_parts(9, 10).expect("valid account id")
    }

    /// A second bot, distinct from [`bot`].
    pub fn other_bot() -> BotId {
        OTHER_BOT.parse().expect("valid bot id")
    }

    pub fn bot_book() -> BookId {
        BookId::Bot(bot())
    }

    pub fn other_bot_book() -> BookId {
        BookId::Bot(other_bot())
    }

    pub fn book_bot(book: BookId) -> Option<BotId> {
        if let BookId::Bot(id) = book {
            Some(id)
        } else {
            None
        }
    }

    /// The actor that normally trades `book`: its bot, or the operator.
    pub fn actor_for(book: BookId) -> Actor {
        book_bot(book).map_or(Actor::Operator, Actor::Bot)
    }

    pub fn spec(
        symbol: &str,
        kind: ValuationKind,
        multiplier: &str,
        leverage: &str,
    ) -> InstrumentSpec {
        InstrumentSpec::new(symbol, kind, dec(multiplier), dec(leverage)).expect("valid spec")
    }

    pub fn spot_spec() -> InstrumentSpec {
        spec(SPOT, ValuationKind::CashSettled, "1", "1")
    }

    pub fn perp_spec() -> InstrumentSpec {
        spec(PERP, ValuationKind::Margined, "1", "10")
    }

    pub fn specs() -> Vec<InstrumentSpec> {
        vec![spot_spec(), perp_spec()]
    }

    pub fn intent_id(n: u128) -> IntentId {
        IntentId::from_parts(1, n).expect("valid intent id")
    }

    pub fn order_id(n: u128) -> OrderId {
        OrderId::from_parts(2, n).expect("valid order id")
    }

    pub fn fill_id(n: u128) -> FillId {
        FillId::from_parts(3, n).expect("valid fill id")
    }

    fn evaluation() -> RiskEvaluation {
        RiskEvaluation {
            approved: true,
            blocked_reasons: Vec::new(),
            checks: Vec::new(),
            estimated_notional_usd: Decimal::ZERO,
            estimated_fee_usd: Decimal::ZERO,
            estimated_slippage_usd: Decimal::ZERO,
            evaluated_at: ts(0),
        }
    }

    /// One order's identity: enough to build its intent, order and fills.
    #[derive(Debug, Clone)]
    pub struct Ticket {
        pub book: BookId,
        pub intent_id: IntentId,
        pub order_id: OrderId,
        pub symbol: String,
        pub side: OrderSide,
        pub qty: Qty,
    }

    impl Ticket {
        pub fn intent(&self) -> OrderIntent {
            OrderIntent {
                id: self.intent_id,
                client_order_id: format!("cli-{}", self.intent_id),
                symbol: self.symbol.clone(),
                side: self.side,
                order_type: OrderType::Market,
                time_in_force: None,
                qty: self.qty,
                limit_price: None,
                stop_price: None,
                take_profit_price: None,
                stop_loss_price: None,
                twap_slices: None,
                trailing_distance_bps: None,
                gtd_expires_at: None,
                reference_price: price("1"),
                provider: ProviderId::Hyperliquid,
                price_timestamp: ts(0),
                reduce_only: false,
                mode: OperationalMode::Paper,
                bot_id: book_bot(self.book),
                status: IntentStatus::PendingConfirmation,
                risk_evaluation: evaluation(),
                created_at: ts(0),
                expires_at: ts(120_000),
            }
        }

        /// The intent with its creation time anchored at `created_at`, so its
        /// TTL is exactly [`INTENT_TTL_MS`] (D-039). Tests that create an
        /// intent after the harness clock has moved a day must use this.
        pub fn intent_at(&self, created_at: Timestamp) -> OrderIntent {
            let mut intent = self.intent();
            intent.created_at = created_at;
            intent.expires_at = created_at
                .checked_add(SignedDuration::from_millis(INTENT_TTL_MS))
                .expect("test instant is representable");
            intent
        }

        pub fn order(&self) -> Order {
            Order {
                id: self.order_id,
                intent_id: self.intent_id,
                client_order_id: format!("cli-{}", self.intent_id),
                symbol: self.symbol.clone(),
                side: self.side,
                order_type: OrderType::Market,
                time_in_force: None,
                qty: self.qty,
                filled_qty: Qty::ZERO,
                requested_price: price("1"),
                stop_price: None,
                take_profit_price: None,
                stop_loss_price: None,
                twap_slices: None,
                twap_slices_done: None,
                trailing_distance_bps: None,
                gtd_expires_at: None,
                fill_price: None,
                fee_usd: Decimal::ZERO,
                slippage_usd: Decimal::ZERO,
                status: OrderStatus::Submitted,
                mode: OperationalMode::Paper,
                provider: ProviderId::Hyperliquid,
                bot_id: book_bot(self.book),
                reduce_only: false,
                realized_pnl_usd: None,
                exit_reason: None,
                rejection_reason: None,
                created_at: ts(0),
                updated_at: ts(0),
            }
        }

        pub fn fill(&self, id: FillId, size: Qty, at: Price, fee: Decimal) -> Fill {
            Fill {
                id,
                order_id: self.order_id,
                intent_id: Some(self.intent_id),
                client_order_id: format!("cli-{}", self.intent_id),
                symbol: self.symbol.clone(),
                side: self.side,
                qty: size,
                fill_price: at,
                fee_usd: fee,
                slippage_usd: Decimal::ZERO,
                realized_pnl_usd: None,
                provider: ProviderId::Hyperliquid,
                bot_id: book_bot(self.book),
                filled_at: ts(0),
            }
        }
    }

    /// A projection with one account and a clock. Entries go to the next `seq`.
    #[derive(Debug)]
    pub struct Harness {
        pub projection: Projection,
        pub account: AccountId,
        pub epoch: Epoch,
        /// Every accepted entry, in order.
        pub applied: Vec<LedgerEntry>,
        clock: i64,
        ids: u128,
    }

    impl Harness {
        pub fn new(specs: Vec<InstrumentSpec>) -> Self {
            Self {
                projection: Projection::new(specs).expect("valid specs"),
                account: account(),
                epoch: Epoch::FIRST,
                applied: Vec::new(),
                clock: 0,
                ids: 0,
            }
        }

        /// The spot and perp specs, with the account open at `cash` USD.
        pub fn opened(cash: &str) -> Self {
            let mut harness = Self::new(specs());
            harness.open(cash);
            harness
        }

        pub fn now(&self) -> Timestamp {
            ts(self.clock)
        }

        /// The `at` the next [`Harness::entry`] will carry.
        pub fn next_at(&self) -> Timestamp {
            ts(self.clock + 1_000)
        }

        /// Moves the clock forward by `ms` milliseconds.
        pub fn skip(&mut self, ms: i64) {
            assert!(ms >= 0, "the clock never goes back");
            self.clock += ms;
        }

        /// Sets the clock so that the next entry is at `ts(offset_ms)`, which
        /// must be after the last entry.
        pub fn next_entry_at(&mut self, offset_ms: i64) {
            assert!(offset_ms > self.clock, "entries never go back in time");
            self.clock = offset_ms - 1_000;
        }

        pub fn next_id(&mut self) -> u128 {
            self.ids += 1;
            self.ids
        }

        pub fn next_seq(&self) -> u64 {
            self.projection.last_seq() + 1
        }

        /// An entry for this account and epoch, one second after the last.
        pub fn entry(&mut self, actor: Actor, event: LedgerEvent) -> LedgerEntry {
            self.clock += 1_000;
            LedgerEntry {
                at: ts(self.clock),
                actor,
                caller_client: None,
                account: self.account,
                epoch: self.epoch,
                correlation: None,
                causation_seq: None,
                event,
            }
        }

        pub fn try_entry(&mut self, entry: LedgerEntry) -> Result<(), ProjectionError> {
            let seq = self.next_seq();
            self.projection.apply_entry(seq, &entry)?;
            self.applied.push(entry);
            Ok(())
        }

        pub fn try_apply(
            &mut self,
            actor: Actor,
            event: LedgerEvent,
        ) -> Result<(), ProjectionError> {
            let entry = self.entry(actor, event);
            self.try_entry(entry)
        }

        pub fn apply(&mut self, actor: Actor, event: LedgerEvent) {
            let kind = event.kind();
            if let Err(error) = self.try_apply(actor, event) {
                panic!("{kind} was rejected: {error}");
            }
        }

        /// Applies `event` as the operator.
        pub fn ok(&mut self, event: LedgerEvent) {
            self.apply(Actor::Operator, event);
        }

        /// Applies `entry` at `seq`, expects a rejection, and checks that the
        /// projection did not change.
        pub fn reject_at(&mut self, seq: u64, entry: &LedgerEntry) -> ProjectionError {
            let before = self.projection.clone();
            let kind = entry.event.kind();
            let Err(error) = self.projection.apply_entry(seq, entry) else {
                panic!("{kind} at seq {seq} was accepted");
            };
            assert_eq!(
                self.projection, before,
                "rejected {kind} changed the projection"
            );
            assert_eq!(self.projection.last_seq(), before.last_seq());
            assert_eq!(error.seq(), seq, "{error}");
            error
        }

        pub fn reject_entry(&mut self, entry: &LedgerEntry) -> ProjectionError {
            let seq = self.next_seq();
            self.reject_at(seq, entry)
        }

        pub fn reject(&mut self, actor: Actor, event: LedgerEvent) -> ProjectionError {
            let entry = self.entry(actor, event);
            self.reject_entry(&entry)
        }

        pub fn open(&mut self, cash: &str) {
            self.ok(LedgerEvent::AccountOpened {
                currency: Currency::Usd,
                starting_cash: usd(cash),
                timezone: "UTC".to_owned(),
            });
        }

        /// Marks `symbol`, observed now (always later than the last mark).
        pub fn mark(&mut self, symbol: &str, mark: &str) {
            let observed_at = self.now();
            self.ok(LedgerEvent::MarkUpdated {
                symbol: symbol.to_owned(),
                mark: price(mark),
                observed_at,
            });
        }

        /// Funds a book. Only the operator moves cash, for any book (B-47).
        pub fn deposit(&mut self, book: BookId, amount: &str) {
            self.apply(
                Actor::Operator,
                LedgerEvent::CashDeposited {
                    book,
                    amount: usd(amount),
                },
            );
        }

        /// Fresh ids for an order, without applying anything.
        pub fn ticket(
            &mut self,
            book: BookId,
            symbol: &str,
            side: OrderSide,
            units: &str,
        ) -> Ticket {
            let n = self.next_id();
            Ticket {
                book,
                intent_id: intent_id(n),
                order_id: order_id(n),
                symbol: symbol.to_owned(),
                side,
                qty: qty(units),
            }
        }

        pub fn create(&mut self, ticket: &Ticket) {
            let intent = ticket.intent_at(self.next_at());
            self.apply(
                actor_for(ticket.book),
                LedgerEvent::IntentCreated {
                    book: ticket.book,
                    intent: Box::new(intent),
                },
            );
        }

        pub fn confirm(&mut self, ticket: &Ticket) {
            self.apply(
                actor_for(ticket.book),
                LedgerEvent::IntentConfirmed {
                    intent_id: ticket.intent_id,
                    order_id: ticket.order_id,
                },
            );
        }

        /// Intent, confirmation and submission, but no acceptance.
        pub fn submit(&mut self, ticket: &Ticket) {
            self.create(ticket);
            self.confirm(ticket);
            self.apply(
                actor_for(ticket.book),
                LedgerEvent::OrderSubmitted {
                    book: ticket.book,
                    order: Box::new(ticket.order()),
                },
            );
        }

        pub fn accept(&mut self, ticket: &Ticket) {
            self.apply(
                actor_for(ticket.book),
                LedgerEvent::OrderAccepted {
                    order_id: ticket.order_id,
                    venue_order_id: None,
                },
            );
        }

        /// A new order, submitted and accepted, ready to fill.
        pub fn place(
            &mut self,
            book: BookId,
            symbol: &str,
            side: OrderSide,
            units: &str,
        ) -> Ticket {
            let ticket = self.ticket(book, symbol, side, units);
            self.submit(&ticket);
            self.accept(&ticket);
            ticket
        }

        /// One fill of `size` at `at`, then its `FEE_CHARGED` for `fee`.
        pub fn fill(&mut self, ticket: &Ticket, size: &str, at: &str, fee: &str) -> FillId {
            let id = fill_id(self.next_id());
            let actor = actor_for(ticket.book);
            let record = ticket.fill(id, qty(size), price(at), dec(fee));
            self.apply(
                actor,
                LedgerEvent::OrderFilled {
                    book: ticket.book,
                    fill: Box::new(record),
                },
            );
            self.apply(
                actor,
                LedgerEvent::FeeCharged {
                    book: ticket.book,
                    order_id: ticket.order_id,
                    fill_id: id,
                    amount: usd(fee),
                },
            );
            id
        }

        /// Places an order and fills it completely at one price.
        pub fn trade(
            &mut self,
            book: BookId,
            symbol: &str,
            side: OrderSide,
            units: &str,
            at: &str,
            fee: &str,
        ) -> Ticket {
            let ticket = self.place(book, symbol, side, units);
            self.fill(&ticket, units, at, fee);
            ticket
        }

        pub fn state(&self) -> &AccountState {
            self.projection
                .account(&self.account)
                .expect("the account is open")
        }

        pub fn valuation(&self) -> AccountValuation {
            self.projection
                .valuation(&self.account)
                .expect("the account has a valuation")
        }
    }
}
