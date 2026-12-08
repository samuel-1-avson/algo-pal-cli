//! Property tests of ledger invariants 1–5 (P5-T07, `algopal-quant-domain` §3).
//!
//! Random command sequences over one cash-settled symbol (multiplier 1) and
//! one margined symbol (multiplier 0.1, maximum leverage 20), and three books
//! (manual and two bots), become ledger events. Some are deliberately invalid:
//! overfills, fills on unaccepted or terminal orders, fees above the fill fee,
//! wrong epochs, bots touching other books, bad day rolls. After every event:
//!
//! - a rejected event must leave the projection unchanged, and only events the
//!   driver built to be invalid may be rejected;
//! - after an accepted event, the projection must agree exactly with a naive
//!   reference model that folds the accepted entries itself (it never calls
//!   the projection's arithmetic), and invariants 1–5 must hold exactly.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use ap_core::enums::{Actor, OrderSide};
use ap_core::ledger::{BookId, Epoch, LedgerEntry, LedgerEvent};
use ap_core::money::{Price, Qty};
use ap_core::types::Fill;
use ap_core::{FillId, OrderId};
use ap_store::projection::{BookState, Projection, ProjectionError, Valuation, ValuationKind};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, ToSpan};
use proptest::prelude::*;
use proptest::test_runner::{RngSeed, TestRunner};
use rust_decimal::{Decimal, RoundingStrategy};

use common::kit::{
    Harness, PERP, SPOT, Ticket, actor_for, bot_book, fill_id, money, order_id, other_bot_book,
    spec,
};
use common::{account, bot, usd};

// --- the reference model -------------------------------------------------------

/// Multiplier and whether the symbol is margined, independent of the specs.
fn contract(symbol: &str) -> (Decimal, bool) {
    if symbol == PERP {
        (Decimal::new(1, 1), true)
    } else {
        (Decimal::ONE, false)
    }
}

/// Maximum leverage of the margined symbol.
const PERP_LEVERAGE: i64 = 20;

/// One day in milliseconds.
const DAY_MS: i64 = 86_400_000;

/// One book of the reference model.
#[derive(Debug, Clone, Default, PartialEq)]
struct RefBook {
    cash: Decimal,
    contributions: Decimal,
    realized: Decimal,
    fees: Decimal,
    funding: Decimal,
    borrow: Decimal,
    /// Signed quantity and signed cost basis per open symbol.
    positions: BTreeMap<String, (Decimal, Decimal)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefPhase {
    Submitted,
    Working,
    Done,
}

#[derive(Debug, Clone)]
struct RefOrder {
    ticket: Ticket,
    filled: Decimal,
    phase: RefPhase,
}

#[derive(Debug, Clone)]
struct RefFill {
    ticket: Ticket,
    fee_usd: Decimal,
    charged: Decimal,
}

/// A naive fold of accepted entries: average cost, cash, marks, orders.
#[derive(Debug, Clone, Default)]
struct Reference {
    marks: BTreeMap<String, Decimal>,
    books: BTreeMap<BookId, RefBook>,
    orders: BTreeMap<OrderId, RefOrder>,
    fills: BTreeMap<FillId, RefFill>,
    /// Σ signed fill quantity per symbol in the current epoch.
    net_fills: BTreeMap<String, Decimal>,
    last_day: Option<Date>,
    /// What kinds of fills the model has folded, for coverage.
    shapes: Shapes,
}

/// Coverage counters for the fill paths that need exact bookkeeping.
#[derive(Debug, Clone, Copy, Default)]
struct Shapes {
    partial_closes: u64,
    inexact_removals: u64,
    long_to_short: u64,
    short_to_long: u64,
}

impl Reference {
    fn fold(entries: &[LedgerEntry]) -> Self {
        let mut reference = Self::default();
        for entry in entries {
            reference.apply(entry);
        }
        reference
    }

    fn apply(&mut self, entry: &LedgerEntry) {
        match &entry.event {
            LedgerEvent::AccountOpened { starting_cash, .. }
            | LedgerEvent::PaperAccountReset { starting_cash, .. } => {
                self.start(starting_cash.amount());
            }
            LedgerEvent::CashDeposited { book, amount } => {
                let target = self.books.entry(*book).or_default();
                target.cash += amount.amount();
                target.contributions += amount.amount();
            }
            LedgerEvent::CashWithdrawn { book, amount } => {
                let target = self.books.entry(*book).or_default();
                target.cash -= amount.amount();
                target.contributions -= amount.amount();
            }
            LedgerEvent::MarkUpdated { symbol, mark, .. } => {
                self.marks.insert(symbol.clone(), mark.amount());
            }
            LedgerEvent::DayRolled { trading_day, .. } => self.last_day = Some(*trading_day),
            LedgerEvent::OrderSubmitted { book, order } => {
                let ticket = Ticket {
                    book: *book,
                    intent_id: order.intent_id,
                    order_id: order.id,
                    symbol: order.symbol.clone(),
                    side: order.side,
                    qty: order.qty,
                };
                let record = RefOrder {
                    ticket,
                    filled: Decimal::ZERO,
                    phase: RefPhase::Submitted,
                };
                self.orders.insert(order.id, record);
            }
            LedgerEvent::OrderAccepted { order_id, .. } => {
                self.orders.get_mut(order_id).unwrap().phase = RefPhase::Working;
            }
            LedgerEvent::OrderCanceled { order_id }
            | LedgerEvent::OrderExpired { order_id }
            | LedgerEvent::OrderRejected { order_id, .. } => {
                self.orders.get_mut(order_id).unwrap().phase = RefPhase::Done;
            }
            LedgerEvent::OrderFilled { book, fill } => self.fill(*book, fill),
            LedgerEvent::FeeCharged {
                book,
                fill_id,
                amount,
                ..
            } => {
                let target = self.books.entry(*book).or_default();
                target.cash -= amount.amount();
                target.fees += amount.amount();
                self.fills.get_mut(fill_id).unwrap().charged += amount.amount();
            }
            LedgerEvent::FundingAccrued {
                book, cash_delta, ..
            } => {
                let target = self.books.entry(*book).or_default();
                target.cash += cash_delta.amount();
                target.funding += cash_delta.amount();
            }
            LedgerEvent::BorrowCharged { book, amount, .. } => {
                let target = self.books.entry(*book).or_default();
                target.cash -= amount.amount();
                target.borrow += amount.amount();
            }
            _ => {}
        }
    }

    /// A new epoch: fresh books with the starting cash in the manual book.
    /// Marks survive.
    fn start(&mut self, starting_cash: Decimal) {
        let manual = RefBook {
            cash: starting_cash,
            contributions: starting_cash,
            ..RefBook::default()
        };
        self.books = BTreeMap::from([(BookId::Manual, manual)]);
        self.orders.clear();
        self.fills.clear();
        self.net_fills.clear();
        self.last_day = None;
    }

    /// Average cost, written out longhand: close what the fill opposes, then
    /// open the rest at the fill price.
    fn fill(&mut self, book: BookId, fill: &Fill) {
        let (multiplier, margined) = contract(&fill.symbol);
        let units = fill.qty.amount();
        let px = fill.fill_price.amount();
        let signed = if fill.side == OrderSide::Buy {
            units
        } else {
            -units
        };
        let target = self.books.entry(book).or_default();
        let (mut held, mut basis) = target
            .positions
            .get(&fill.symbol)
            .copied()
            .unwrap_or_default();
        let mut realized = Decimal::ZERO;
        let mut opening = signed;
        if !held.is_zero() && held.is_sign_positive() != signed.is_sign_positive() {
            let direction = if held.is_sign_positive() {
                Decimal::ONE
            } else {
                Decimal::NEGATIVE_ONE
            };
            let closed = units.min(held.abs());
            let removed = if closed == held.abs() {
                basis
            } else {
                let quotient = basis * closed / held.abs();
                let removed =
                    quotient.round_dp_with_strategy(18, RoundingStrategy::MidpointNearestEven);
                self.shapes.partial_closes += 1;
                if removed != quotient {
                    self.shapes.inexact_removals += 1;
                }
                removed
            };
            realized = direction * closed * px * multiplier - removed;
            basis -= removed;
            held -= direction * closed;
            opening = signed + direction * closed;
            if !opening.is_zero() {
                if direction.is_sign_positive() {
                    self.shapes.long_to_short += 1;
                } else {
                    self.shapes.short_to_long += 1;
                }
            }
        }
        basis += opening * px * multiplier;
        held += opening;
        if held.is_zero() {
            target.positions.remove(&fill.symbol);
        } else {
            target.positions.insert(fill.symbol.clone(), (held, basis));
        }
        target.realized += realized;
        if margined {
            target.cash += realized;
        } else {
            target.cash -= signed * px * multiplier;
        }

        let order = self.orders.get_mut(&fill.order_id).unwrap();
        order.filled += units;
        order.phase = if order.filled == order.ticket.qty.amount() {
            RefPhase::Done
        } else {
            RefPhase::Working
        };
        let ticket = order.ticket.clone();
        self.fills.insert(
            fill.id,
            RefFill {
                ticket,
                fee_usd: fill.fee_usd,
                charged: Decimal::ZERO,
            },
        );
        *self.net_fills.entry(fill.symbol.clone()).or_default() += signed;
    }

    /// `Q · mark · m` for every open position, or `None` if one lacks a mark.
    fn market_values(&self, positions: &BTreeMap<String, (Decimal, Decimal)>) -> Option<Vec<Line>> {
        positions
            .iter()
            .map(|(symbol, (held, basis))| {
                let mark = self.marks.get(symbol)?;
                let (multiplier, margined) = contract(symbol);
                Some(Line {
                    value: *held * *mark * multiplier,
                    basis: *basis,
                    margined,
                })
            })
            .collect()
    }

    fn book_equity(&self, book: &RefBook) -> Option<Decimal> {
        let lines = self.market_values(&book.positions)?;
        Some(lines.iter().fold(book.cash, |equity, line| {
            if line.margined {
                equity + line.value - line.basis
            } else {
                equity + line.value
            }
        }))
    }

    fn equity(&self) -> Option<Decimal> {
        self.books.values().map(|book| self.book_equity(book)).sum()
    }

    /// Gross, net and locked margin over every book.
    fn exposure(&self) -> Option<(Decimal, Decimal, Decimal)> {
        let mut gross = Decimal::ZERO;
        let mut net = Decimal::ZERO;
        let mut locked = Decimal::ZERO;
        for book in self.books.values() {
            for line in self.market_values(&book.positions)? {
                gross += line.value.abs();
                net += line.value;
                if line.margined {
                    locked += (line.value.abs() / Decimal::from(PERP_LEVERAGE))
                        .round_dp_with_strategy(8, RoundingStrategy::AwayFromZero);
                }
            }
        }
        Some((gross, net, locked))
    }

    fn open_orders(&self) -> Vec<RefOrder> {
        self.orders
            .values()
            .filter(|order| order.phase != RefPhase::Done)
            .cloned()
            .collect()
    }
}

#[derive(Debug, Clone, Copy)]
struct Line {
    value: Decimal,
    basis: Decimal,
    margined: bool,
}

// --- invariant helpers -------------------------------------------------------------

/// The account totals that invariant 3 compares over a range of events.
#[derive(Debug, Clone, Copy)]
struct Totals {
    equity: Decimal,
    contributions: Decimal,
    realized: Decimal,
    unrealized: Decimal,
    fees: Decimal,
    funding: Decimal,
    borrow: Decimal,
}

impl Totals {
    fn of(v: &Valuation) -> Self {
        Self {
            equity: v.equity,
            contributions: v.contributions,
            realized: v.realized_pnl,
            unrealized: v.unrealized_pnl,
            fees: v.fees,
            funding: v.funding,
            borrow: v.borrow,
        }
    }

    /// `Δequity − (Δcontributions + Δrealized + Δunrealized − Δfees + Δfunding
    /// − Δborrow)`, which must be exactly zero.
    fn drift_since(&self, earlier: &Self) -> Decimal {
        let explained = (self.contributions - earlier.contributions)
            + (self.realized - earlier.realized)
            + (self.unrealized - earlier.unrealized)
            - (self.fees - earlier.fees)
            + (self.funding - earlier.funding)
            - (self.borrow - earlier.borrow);
        (self.equity - earlier.equity) - explained
    }
}

/// `contributions + realized + unrealized − fees + funding − borrow`.
fn explained_equity(v: &Valuation) -> Decimal {
    v.contributions + v.realized_pnl + v.unrealized_pnl - v.fees + v.funding - v.borrow
}

/// What invariants 2 and 5 need to know from just before a fill.
#[derive(Debug, Clone)]
struct FillContext {
    book: BookId,
    symbol: String,
    sell: bool,
    units: Decimal,
    px: Decimal,
    held_before: Decimal,
    cash_before: Decimal,
    realized_before: Decimal,
    order_was_fillable: bool,
}

impl FillContext {
    fn capture(reference: &Reference, before: &Projection, entry: &LedgerEntry) -> Option<Self> {
        let LedgerEvent::OrderFilled { book, fill } = &entry.event else {
            return None;
        };
        let ledger = &before.account(&account())?.ledger;
        let prior = ledger.books.get(book);
        let projected = ledger
            .orders
            .get(&fill.order_id)
            .is_some_and(|order| order.phase.accepts_fills());
        let referenced = reference
            .orders
            .get(&fill.order_id)
            .is_some_and(|order| order.phase == RefPhase::Working);
        Some(Self {
            book: *book,
            symbol: fill.symbol.clone(),
            sell: fill.side == OrderSide::Sell,
            units: fill.qty.amount(),
            px: fill.fill_price.amount(),
            held_before: reference
                .books
                .get(book)
                .and_then(|b| b.positions.get(&fill.symbol))
                .map_or(Decimal::ZERO, |position| position.0),
            cash_before: prior.map_or(Decimal::ZERO, |b| b.cash),
            realized_before: prior.map_or(Decimal::ZERO, |b| b.realized_pnl),
            order_was_fillable: projected && referenced,
        })
    }
}

/// How much of the ledger a run exercised; the test asserts minimums so a
/// driver bug cannot silently skip the interesting paths.
#[derive(Debug, Default, Clone, Copy)]
struct Stats {
    accepted: u64,
    rejected: u64,
    fills: u64,
    margined_fills: u64,
    partial_closes: u64,
    inexact_removals: u64,
    long_to_short: u64,
    short_to_long: u64,
    short_opens: u64,
    resets: u64,
    day_rolls: u64,
    valued: u64,
}

impl Stats {
    fn add(&mut self, other: &Self) {
        self.accepted += other.accepted;
        self.rejected += other.rejected;
        self.fills += other.fills;
        self.margined_fills += other.margined_fills;
        self.partial_closes += other.partial_closes;
        self.inexact_removals += other.inexact_removals;
        self.long_to_short += other.long_to_short;
        self.short_to_long += other.short_to_long;
        self.short_opens += other.short_opens;
        self.resets += other.resets;
        self.day_rolls += other.day_rolls;
        self.valued += other.valued;
    }
}

// --- the driver ------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum Cmd {
    Cash {
        book: u8,
        amount: Decimal,
        deposit: bool,
    },
    Mark {
        symbol: u8,
        px: Decimal,
    },
    Place {
        book: u8,
        symbol: u8,
        buy: bool,
        amount: Decimal,
        accept: bool,
    },
    Fill {
        pick: u8,
        part: u8,
        px: Decimal,
        fee: Decimal,
    },
    Cancel {
        pick: u8,
        request_first: bool,
    },
    Expire {
        pick: u8,
    },
    Funding {
        book: u8,
        delta: Decimal,
    },
    Borrow {
        book: u8,
        amount: Decimal,
    },
    /// Trade against an open position: `tenths` of its size, so 1..=9 is a
    /// partial close, 10 a full close and 11..=19 a flip.
    Reduce {
        pick: u8,
        tenths: u8,
        px: Decimal,
    },
    DayRoll,
    Reset {
        amount: Decimal,
        cancel_open: bool,
    },
    Invalid {
        kind: u8,
        pick: u8,
    },
}

fn book_at(index: u8) -> BookId {
    match index % 3 {
        0 => BookId::Manual,
        1 => bot_book(),
        _ => other_bot_book(),
    }
}

fn symbol_at(index: u8) -> &'static str {
    if index.is_multiple_of(2) { SPOT } else { PERP }
}

fn nth<T: Clone>(items: &[T], pick: u8) -> Option<T> {
    if items.is_empty() {
        None
    } else {
        items.get(usize::from(pick) % items.len()).cloned()
    }
}

#[derive(Debug)]
struct Run {
    h: Harness,
    reference: Reference,
    /// Totals when the epoch started (invariant 3).
    baseline: Option<Totals>,
    /// Totals after the last accepted event that had a valuation.
    previous: Option<Totals>,
    stats: Stats,
}

impl Run {
    fn new(starting_cash: &str) -> Self {
        let specs = vec![
            spec(SPOT, ValuationKind::CashSettled, "1", "1"),
            spec(PERP, ValuationKind::Margined, "0.1", "20"),
        ];
        let mut run = Self {
            h: Harness::new(specs),
            reference: Reference::default(),
            baseline: None,
            previous: None,
            stats: Stats::default(),
        };
        let open = LedgerEvent::AccountOpened {
            currency: ap_core::Currency::Usd,
            starting_cash: usd(starting_cash),
            timezone: "UTC".to_owned(),
        };
        run.submit(Actor::Operator, open, true);
        run
    }

    fn submit(&mut self, actor: Actor, event: LedgerEvent, valid: bool) -> bool {
        let entry = self.h.entry(actor, event);
        self.submit_entry(entry, valid)
    }

    /// Applies one entry and checks everything that must hold afterwards.
    fn submit_entry(&mut self, entry: LedgerEntry, valid: bool) -> bool {
        let before = self.h.projection.clone();
        let seq = self.h.next_seq();
        let kind = entry.event.kind();
        if let Err(error) = self.h.projection.apply_entry(seq, &entry) {
            assert_eq!(
                self.h.projection, before,
                "rejected {kind} changed the projection: {error}"
            );
            assert_eq!(error.seq(), seq, "{error}");
            assert!(!valid, "a valid {kind} was rejected: {error}");
            self.stats.rejected += 1;
            return false;
        }
        assert!(valid, "an invalid {kind} was accepted: {entry:?}");
        self.stats.accepted += 1;
        match &entry.event {
            LedgerEvent::PaperAccountReset { .. } => self.stats.resets += 1,
            LedgerEvent::DayRolled { .. } => self.stats.day_rolls += 1,
            LedgerEvent::OrderFilled { fill, .. } => {
                self.stats.fills += 1;
                if contract(&fill.symbol).1 {
                    self.stats.margined_fills += 1;
                }
            }
            _ => {}
        }
        let context = FillContext::capture(&self.reference, &before, &entry);
        if matches!(
            entry.event,
            LedgerEvent::AccountOpened { .. } | LedgerEvent::PaperAccountReset { .. }
        ) {
            self.baseline = None;
            self.previous = None;
        }
        self.reference.apply(&entry);
        self.h.applied.push(entry);
        self.check_books();
        self.check_orders();
        self.check_net_quantities();
        self.check_valuation();
        if let Some(context) = context {
            self.check_fill(&context);
        }
        true
    }

    fn step(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Cash {
                book,
                amount,
                deposit,
            } => self.cash(book_at(book), amount, deposit),
            Cmd::Mark { symbol, px } => self.mark(symbol_at(symbol), px),
            Cmd::Place {
                book,
                symbol,
                buy,
                amount,
                accept,
            } => {
                self.place(book_at(book), symbol_at(symbol), buy, amount, accept);
            }
            Cmd::Reduce { pick, tenths, px } => self.reduce(pick, tenths, px),
            Cmd::Fill {
                pick,
                part,
                px,
                fee,
            } => self.fill(pick, part, px, fee),
            Cmd::Cancel {
                pick,
                request_first,
            } => self.cancel(pick, request_first),
            Cmd::Expire { pick } => self.expire(pick),
            Cmd::Funding { book, delta } => {
                let book = book_at(book);
                let event = LedgerEvent::FundingAccrued {
                    book,
                    symbol: PERP.to_owned(),
                    cash_delta: money(delta),
                };
                self.submit(actor_for(book), event, true);
            }
            Cmd::Borrow { book, amount } => {
                let book = book_at(book);
                let event = LedgerEvent::BorrowCharged {
                    book,
                    symbol: SPOT.to_owned(),
                    amount: money(amount),
                };
                self.submit(actor_for(book), event, true);
            }
            Cmd::DayRoll => self.roll(Decimal::ZERO),
            Cmd::Reset {
                amount,
                cancel_open,
            } => self.reset(amount, cancel_open),
            Cmd::Invalid { kind, pick } => self.invalid(kind, pick),
        }
    }

    fn cash(&mut self, book: BookId, amount: Decimal, deposit: bool) {
        let amount = money(amount);
        let event = if deposit {
            LedgerEvent::CashDeposited { book, amount }
        } else {
            LedgerEvent::CashWithdrawn { book, amount }
        };
        // Only the operator moves cash, for any book (B-47, D-059).
        self.submit(Actor::Operator, event, true);
    }

    fn mark(&mut self, symbol: &str, px: Decimal) {
        let observed_at = self.h.now();
        let event = LedgerEvent::MarkUpdated {
            symbol: symbol.to_owned(),
            mark: Price::new(px).unwrap(),
            observed_at,
        };
        self.submit(Actor::Operator, event, true);
    }

    fn place(
        &mut self,
        book: BookId,
        symbol: &str,
        buy: bool,
        amount: Decimal,
        accept: bool,
    ) -> Ticket {
        let side = if buy { OrderSide::Buy } else { OrderSide::Sell };
        let ticket = self.h.ticket(book, symbol, side, &amount.to_string());
        let actor = actor_for(book);
        let intent = Box::new(ticket.intent_at(self.h.next_at()));
        self.submit(actor, LedgerEvent::IntentCreated { book, intent }, true);
        let confirm = LedgerEvent::IntentConfirmed {
            intent_id: ticket.intent_id,
            order_id: ticket.order_id,
        };
        self.submit(actor, confirm, true);
        let order = Box::new(ticket.order());
        self.submit(actor, LedgerEvent::OrderSubmitted { book, order }, true);
        if accept {
            let event = LedgerEvent::OrderAccepted {
                order_id: ticket.order_id,
                venue_order_id: None,
            };
            self.submit(actor, event, true);
        }
        ticket
    }

    /// Trades against an open position so that partial closes and flips are
    /// common, not just possible.
    fn reduce(&mut self, pick: u8, tenths: u8, px: Decimal) {
        let positions: Vec<(BookId, String, Decimal)> = self
            .reference
            .books
            .iter()
            .flat_map(|(book, state)| {
                state
                    .positions
                    .iter()
                    .map(move |(symbol, (held, _))| (*book, symbol.clone(), *held))
            })
            .collect();
        let Some((book, symbol, held)) = nth(&positions, pick) else {
            return;
        };
        let amount = (held.abs() * Decimal::from(tenths) / Decimal::TEN)
            .round_dp_with_strategy(4, RoundingStrategy::ToZero);
        if amount.is_zero() {
            return;
        }
        let ticket = self.place(book, &symbol, held.is_sign_negative(), amount, true);
        let id = fill_id(self.h.next_id());
        let event = Self::fill_event(&ticket, id, amount, px, Decimal::ZERO);
        self.submit(actor_for(book), event, true);
    }

    fn working(&self) -> Vec<RefOrder> {
        self.reference
            .open_orders()
            .into_iter()
            .filter(|order| order.phase == RefPhase::Working)
            .collect()
    }

    fn fill_event(
        ticket: &Ticket,
        id: FillId,
        units: Decimal,
        px: Decimal,
        fee: Decimal,
    ) -> LedgerEvent {
        let record = ticket.fill(id, Qty::new(units).unwrap(), Price::new(px).unwrap(), fee);
        LedgerEvent::OrderFilled {
            book: ticket.book,
            fill: Box::new(record),
        }
    }

    fn fill(&mut self, pick: u8, part: u8, px: Decimal, fee: Decimal) {
        let Some(order) = nth(&self.working(), pick) else {
            return;
        };
        let remaining = order.ticket.qty.amount() - order.filled;
        let mut units = (remaining * Decimal::from(part) / Decimal::from(4u8))
            .round_dp_with_strategy(4, RoundingStrategy::ToZero);
        if units.is_zero() || part >= 4 {
            units = remaining;
        }
        let id = fill_id(self.h.next_id());
        let actor = actor_for(order.ticket.book);
        let event = Self::fill_event(&order.ticket, id, units, px, fee);
        if self.submit(actor, event, true) {
            let charge = LedgerEvent::FeeCharged {
                book: order.ticket.book,
                order_id: order.ticket.order_id,
                fill_id: id,
                amount: money(fee),
            };
            self.submit(actor, charge, true);
        }
    }

    fn cancel(&mut self, pick: u8, request_first: bool) {
        let Some(order) = nth(&self.reference.open_orders(), pick) else {
            return;
        };
        let actor = actor_for(order.ticket.book);
        let order_id = order.ticket.order_id;
        if request_first {
            let reason = "drill".to_owned();
            self.submit(
                actor,
                LedgerEvent::OrderCancelRequested { order_id, reason },
                true,
            );
        }
        self.submit(actor, LedgerEvent::OrderCanceled { order_id }, true);
    }

    fn expire(&mut self, pick: u8) {
        let Some(order) = nth(&self.reference.open_orders(), pick) else {
            return;
        };
        let valid = order.phase == RefPhase::Working;
        let event = LedgerEvent::OrderExpired {
            order_id: order.ticket.order_id,
        };
        self.submit(actor_for(order.ticket.book), event, valid);
    }

    /// Rolls a new trading day; valid only with a valuation and no offset.
    fn roll(&mut self, offset: Decimal) {
        // A new UTC day: strictly after the last roll and never in the future.
        self.h.skip(DAY_MS);
        let trading_day = self.today();
        let (equity, valid) = match self.reference.equity() {
            Some(equity) => (equity + offset, offset.is_zero()),
            None => (Decimal::ZERO, false),
        };
        let event = LedgerEvent::DayRolled {
            trading_day,
            timezone: "UTC".to_owned(),
            start_of_day_equity: money(equity),
        };
        self.submit(Actor::Operator, event, valid);
    }

    fn reset(&mut self, amount: Decimal, cancel_open: bool) {
        if cancel_open {
            for order in self.reference.open_orders() {
                let event = LedgerEvent::OrderCanceled {
                    order_id: order.ticket.order_id,
                };
                self.submit(actor_for(order.ticket.book), event, true);
            }
        }
        let valid = self.reference.open_orders().is_empty();
        let current = self.h.epoch;
        let next = current.next().unwrap();
        self.h.epoch = next;
        let event = LedgerEvent::PaperAccountReset {
            epoch: next,
            starting_cash: money(amount),
        };
        if !self.submit(Actor::Operator, event, valid) {
            self.h.epoch = current;
        }
    }

    /// The UTC date of the clock.
    fn today(&self) -> Date {
        self.h.now().to_zoned(TimeZone::UTC).date()
    }

    /// Deliberately invalid events; every one must be rejected.
    #[allow(clippy::match_same_arms)] // arms 5 and 12 are both invalid paths, kept separate for coverage
    fn invalid(&mut self, kind: u8, pick: u8) {
        match kind % 13 {
            10 => self.future_day_or_wrong_zone(pick),
            11 => {
                let observed_at = self
                    .h
                    .now()
                    .checked_add(SignedDuration::from_hours(1))
                    .unwrap();
                let event = LedgerEvent::MarkUpdated {
                    symbol: symbol_at(pick).to_owned(),
                    mark: Price::new(Decimal::ONE).unwrap(),
                    observed_at,
                };
                self.submit(Actor::Operator, event, false);
            }
            12 => self.wrong_epoch(pick),
            0 => self.overfill(pick),
            1 => self.fill_closed_order(pick, RefPhase::Submitted),
            2 => self.fill_closed_order(pick, RefPhase::Done),
            3 => self.bad_fee(pick, true),
            4 => self.bad_fee(pick, false),
            5 => self.roll(Decimal::ONE),
            6 => {
                let book = if pick.is_multiple_of(2) {
                    BookId::Manual
                } else {
                    other_bot_book()
                };
                let event = LedgerEvent::CashDeposited {
                    book,
                    amount: usd("1"),
                };
                self.submit(Actor::Bot(bot()), event, false);
            }
            7 => {
                let ticket = self.h.ticket(book_at(pick), SPOT, OrderSide::Buy, "1");
                let id = fill_id(self.h.next_id());
                let event =
                    Self::fill_event(&ticket, id, Decimal::ONE, Decimal::ONE, Decimal::ZERO);
                self.submit(actor_for(ticket.book), event, false);
            }
            8 => self.roll(Decimal::ONE),
            _ => {
                if let Some(last) = self.reference.last_day {
                    let equity = self.reference.equity().unwrap_or_default();
                    let event = LedgerEvent::DayRolled {
                        trading_day: last,
                        timezone: "UTC".to_owned(),
                        start_of_day_equity: money(equity),
                    };
                    self.submit(Actor::Operator, event, false);
                }
            }
        }
    }

    /// A day roll three days ahead, or in a time zone the account does not
    /// use.
    fn future_day_or_wrong_zone(&mut self, pick: u8) {
        let equity = self.reference.equity().unwrap_or_default();
        let (trading_day, timezone) = if pick.is_multiple_of(2) {
            (self.today().checked_add(3.days()).unwrap(), "UTC")
        } else {
            (self.today(), "America/New_York")
        };
        let event = LedgerEvent::DayRolled {
            trading_day,
            timezone: timezone.to_owned(),
            start_of_day_equity: money(equity),
        };
        self.submit(Actor::Operator, event, false);
    }

    fn overfill(&mut self, pick: u8) {
        let Some(order) = nth(&self.working(), pick) else {
            return;
        };
        let units = order.ticket.qty.amount() - order.filled + Decimal::ONE;
        let id = fill_id(self.h.next_id());
        let event = Self::fill_event(&order.ticket, id, units, Decimal::ONE, Decimal::ZERO);
        self.submit(actor_for(order.ticket.book), event, false);
    }

    fn fill_closed_order(&mut self, pick: u8, phase: RefPhase) {
        let orders: Vec<RefOrder> = self
            .reference
            .orders
            .values()
            .filter(|order| order.phase == phase)
            .cloned()
            .collect();
        let Some(order) = nth(&orders, pick) else {
            return;
        };
        let id = fill_id(self.h.next_id());
        let event = Self::fill_event(&order.ticket, id, Decimal::ONE, Decimal::ONE, Decimal::ZERO);
        self.submit(actor_for(order.ticket.book), event, false);
    }

    /// A fee above what is left of the fill fee, or one naming another order.
    fn bad_fee(&mut self, pick: u8, too_large: bool) {
        let fills: Vec<(FillId, RefFill)> = self
            .reference
            .fills
            .iter()
            .map(|(id, fill)| (*id, fill.clone()))
            .collect();
        let Some((id, fill)) = nth(&fills, pick) else {
            return;
        };
        let (order, amount) = if too_large {
            let over = fill.fee_usd - fill.charged + Decimal::new(1, 2);
            (fill.ticket.order_id, over)
        } else {
            (order_id(self.h.next_id()), Decimal::ZERO)
        };
        let event = LedgerEvent::FeeCharged {
            book: fill.ticket.book,
            order_id: order,
            fill_id: id,
            amount: money(amount),
        };
        self.submit(actor_for(fill.ticket.book), event, false);
    }

    fn wrong_epoch(&mut self, pick: u8) {
        let event = LedgerEvent::CashDeposited {
            book: BookId::Manual,
            amount: usd("1"),
        };
        let mut entry = self.h.entry(Actor::Operator, event);
        entry.epoch = if pick.is_multiple_of(2) || self.h.epoch == Epoch::FIRST {
            self.h.epoch.next().unwrap()
        } else {
            Epoch::FIRST
        };
        self.submit_entry(entry, false);
    }

    // --- checks -----------------------------------------------------------------------

    /// The projection's books equal the reference model's, field by field.
    fn check_books(&self) {
        let ledger = &self.h.state().ledger;
        let empty_state = BookState::default();
        let empty_ref = RefBook::default();
        let ids: BTreeSet<BookId> = ledger
            .books
            .keys()
            .chain(self.reference.books.keys())
            .copied()
            .collect();
        for id in ids {
            let got = ledger.books.get(&id).unwrap_or(&empty_state);
            let want = self.reference.books.get(&id).unwrap_or(&empty_ref);
            assert_eq!(got.cash, want.cash, "{id}: cash");
            assert_eq!(got.contributions, want.contributions, "{id}: contributions");
            assert_eq!(got.realized_pnl, want.realized, "{id}: realized");
            assert_eq!(got.fees, want.fees, "{id}: fees");
            assert_eq!(got.funding, want.funding, "{id}: funding");
            assert_eq!(got.borrow, want.borrow, "{id}: borrow");
            let positions: BTreeMap<&String, (Decimal, Decimal)> = got
                .positions
                .iter()
                .map(|(symbol, p)| (symbol, (p.qty.amount(), p.cost_basis)))
                .collect();
            let expected: BTreeMap<&String, (Decimal, Decimal)> = want
                .positions
                .iter()
                .map(|(symbol, p)| (symbol, *p))
                .collect();
            assert_eq!(positions, expected, "{id}: positions");
        }
    }

    /// Invariant 2: Σ fills ≤ order qty for every order, fees within the fill.
    fn check_orders(&self) {
        let ledger = &self.h.state().ledger;
        let mut summed: BTreeMap<OrderId, Decimal> = BTreeMap::new();
        for fill in ledger.fills.values() {
            *summed.entry(fill.order_id).or_default() += fill.qty.amount();
            assert!(fill.fees_charged <= fill.fee_usd, "{fill:?}");
        }
        assert_eq!(ledger.orders.len(), self.reference.orders.len());
        for (id, order) in &ledger.orders {
            let filled = summed.get(id).copied().unwrap_or_default();
            assert_eq!(order.filled_qty.amount(), filled, "{id}");
            assert!(filled <= order.qty.amount(), "{id} is overfilled");
            assert_eq!(self.reference.orders[id].filled, filled, "{id}");
        }
    }

    /// Invariant 4 (quantities): per-symbol net qty across books equals the
    /// naive sum of signed fill quantities.
    fn check_net_quantities(&self) {
        let mut net: BTreeMap<&str, Decimal> = BTreeMap::new();
        for state in self.h.state().ledger.books.values() {
            for (symbol, position) in &state.positions {
                *net.entry(symbol.as_str()).or_default() += position.qty.amount();
            }
        }
        for symbol in [SPOT, PERP] {
            let expected = self
                .reference
                .net_fills
                .get(symbol)
                .copied()
                .unwrap_or_default();
            let found = net.get(symbol).copied().unwrap_or_default();
            assert_eq!(found, expected, "{symbol}: net quantity");
        }
    }

    /// Invariants 1, 3 and 4 (valuation).
    fn check_valuation(&mut self) {
        let valuation = self.h.projection.valuation(&account());
        let Some(expected) = self.reference.equity() else {
            assert!(
                matches!(valuation, Err(ProjectionError::MissingMark { .. })),
                "{valuation:?}"
            );
            return;
        };
        self.stats.valued += 1;
        let valuation = valuation.unwrap();
        let total = &valuation.total;
        assert_eq!(total.equity, expected, "invariant 1: equity at the mark");
        assert_eq!(
            total.equity,
            explained_equity(total),
            "invariant 1: identity"
        );
        for (id, book) in &valuation.books {
            assert_eq!(book.equity, explained_equity(book), "{id}: identity");
            let reference = self.reference.books.get(id).cloned().unwrap_or_default();
            assert_eq!(
                Some(book.equity),
                self.reference.book_equity(&reference),
                "{id}"
            );
        }
        let (gross, net, locked) = self.reference.exposure().unwrap();
        assert_eq!(total.gross_exposure, gross);
        assert_eq!(total.net_exposure, net);
        assert_eq!(total.locked_margin, locked);
        assert_eq!(total.free_margin, total.equity - total.locked_margin);
        check_books_sum_to_total(&valuation.books, total);

        let now = Totals::of(total);
        let baseline = *self.baseline.get_or_insert(now);
        assert_eq!(
            now.drift_since(&baseline),
            Decimal::ZERO,
            "invariant 3 from epoch start"
        );
        if let Some(previous) = self.previous {
            assert_eq!(
                now.drift_since(&previous),
                Decimal::ZERO,
                "invariant 3 since last"
            );
        }
        self.previous = Some(now);
    }

    /// Invariants 2 and 5 for one accepted fill.
    fn check_fill(&mut self, context: &FillContext) {
        assert!(
            context.order_was_fillable,
            "invariant 2: a fill was accepted on an order that was not accepted"
        );
        let ledger = &self.h.state().ledger;
        let empty = BookState::default();
        let after = ledger.books.get(&context.book).unwrap_or(&empty);
        let (multiplier, margined) = contract(&context.symbol);
        let notional = context.units * context.px * multiplier;
        let cash_delta = after.cash - context.cash_before;
        if margined {
            let realized = after.realized_pnl - context.realized_before;
            assert_eq!(
                cash_delta, realized,
                "invariant 5: margined cash moves by realized"
            );
        } else if context.sell {
            assert_eq!(
                cash_delta, notional,
                "invariant 5: a sell credits exactly |d|·p·m"
            );
        } else {
            assert_eq!(cash_delta, -notional, "a buy debits exactly |d|·p·m");
        }
        if context.sell
            && (context.held_before <= Decimal::ZERO || context.units > context.held_before)
        {
            let qty = after
                .positions
                .get(&context.symbol)
                .map(|position| position.qty.amount());
            assert!(
                qty.is_some_and(|q| q < Decimal::ZERO),
                "invariant 5: a sell from {} of {} left {qty:?}",
                context.held_before,
                context.units
            );
            assert_eq!(qty, Some(context.held_before - context.units));
            self.stats.short_opens += 1;
        }
    }
}

/// One numeric field of a valuation.
type Field = fn(&Valuation) -> Decimal;

/// Invariant 4 (money): every book field sums exactly to the account total.
fn check_books_sum_to_total(books: &BTreeMap<BookId, Valuation>, total: &Valuation) {
    let fields: [(&str, Field); 12] = [
        ("cash", |v| v.cash),
        ("contributions", |v| v.contributions),
        ("realized", |v| v.realized_pnl),
        ("unrealized", |v| v.unrealized_pnl),
        ("fees", |v| v.fees),
        ("funding", |v| v.funding),
        ("borrow", |v| v.borrow),
        ("equity", |v| v.equity),
        ("gross", |v| v.gross_exposure),
        ("net", |v| v.net_exposure),
        ("locked", |v| v.locked_margin),
        ("free", |v| v.free_margin),
    ];
    for (name, field) in fields {
        let sum: Decimal = books.values().map(field).sum();
        assert_eq!(field(total), sum, "invariant 4: {name}");
    }
    let positions: usize = books.values().map(|book| book.positions.len()).sum();
    assert_eq!(total.positions.len(), positions);
}

// --- strategies ----------------------------------------------------------------------------

/// A positive decimal `units × 10^−scale`.
fn positive(max: i64, max_scale: u32) -> impl Strategy<Value = Decimal> {
    (1..=max, 0..=max_scale).prop_map(|(units, scale)| Decimal::new(units, scale))
}

/// A decimal in `[min, max] × 10^−scale`.
fn ranged(min: i64, max: i64, max_scale: u32) -> impl Strategy<Value = Decimal> {
    (min..=max, 0..=max_scale).prop_map(|(units, scale)| Decimal::new(units, scale))
}

fn cmd() -> impl Strategy<Value = Cmd> {
    prop_oneof![
        5 => (0u8..3, 0u8..2, any::<bool>(), positive(1_000, 4), prop::bool::weighted(0.85))
            .prop_map(|(book, symbol, buy, amount, accept)| Cmd::Place {
                book,
                symbol,
                buy,
                amount,
                accept,
            }),
        7 => (any::<u8>(), 1u8..=4, positive(100_000, 4), ranged(0, 500, 2))
            .prop_map(|(pick, part, px, fee)| Cmd::Fill { pick, part, px, fee }),
        4 => (0u8..2, positive(100_000, 4)).prop_map(|(symbol, px)| Cmd::Mark { symbol, px }),
        2 => (0u8..3, positive(1_000_000, 2), any::<bool>())
            .prop_map(|(book, amount, deposit)| Cmd::Cash { book, amount, deposit }),
        1 => (any::<u8>(), any::<bool>())
            .prop_map(|(pick, request_first)| Cmd::Cancel { pick, request_first }),
        1 => any::<u8>().prop_map(|pick| Cmd::Expire { pick }),
        1 => (0u8..3, ranged(-50_000, 50_000, 4))
            .prop_map(|(book, delta)| Cmd::Funding { book, delta }),
        1 => (0u8..3, ranged(0, 10_000, 4)).prop_map(|(book, amount)| Cmd::Borrow { book, amount }),
        4 => (any::<u8>(), (1u8..=19).prop_filter("10 is a full close", |t| *t != 10), positive(100_000, 4))
            .prop_map(|(pick, tenths, px)| Cmd::Reduce { pick, tenths, px }),
        1 => (any::<u8>(), Just(10u8), positive(100_000, 4))
            .prop_map(|(pick, tenths, px)| Cmd::Reduce { pick, tenths, px }),
        1 => Just(Cmd::DayRoll),
        1 => (positive(1_000_000, 2), any::<bool>())
            .prop_map(|(amount, cancel_open)| Cmd::Reset { amount, cancel_open }),
        3 => (0u8..13, any::<u8>()).prop_map(|(kind, pick)| Cmd::Invalid { kind, pick }),
    ]
}

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 256,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(0x5EED_0007),
        ..ProptestConfig::default()
    }
}

/// One generated case: run the commands, then check the end state.
fn run_case(cmds: &[Cmd], cash: Decimal) -> Stats {
    let mut run = Run::new(&cash.to_string());
    for cmd in cmds {
        run.step(*cmd);
    }

    // The incremental reference model is the pure fold of the accepted
    // entries.
    let refolded = Reference::fold(&run.h.applied);
    assert_eq!(refolded.books, run.reference.books);
    assert_eq!(refolded.net_fills, run.reference.net_fills);

    // Folding the same entries again gives an equal projection that
    // serializes to the same bytes.
    let mut again = Projection::new(run.h.projection.specs().values().cloned()).unwrap();
    for (seq, entry) in (1..).zip(&run.h.applied) {
        again.apply_entry(seq, entry).unwrap();
    }
    assert_eq!(again, run.h.projection);
    assert_eq!(
        serde_json::to_vec(&again).unwrap(),
        serde_json::to_vec(&run.h.projection).unwrap()
    );
    let mut stats = run.stats;
    stats.partial_closes = run.reference.shapes.partial_closes;
    stats.inexact_removals = run.reference.shapes.inexact_removals;
    stats.long_to_short = run.reference.shapes.long_to_short;
    stats.short_to_long = run.reference.shapes.short_to_long;
    stats
}

#[test]
fn ledger_invariants_hold_after_every_event() {
    let totals = RefCell::new(Stats::default());
    let strategy = (prop::collection::vec(cmd(), 1..=60), positive(1_000_000, 2));
    let mut runner = TestRunner::new(config());
    let result = runner.run(&strategy, |(cmds, cash)| {
        let stats = run_case(&cmds, cash);
        totals.borrow_mut().add(&stats);
        Ok(())
    });
    if let Err(error) = result {
        panic!("{error}");
    }
    let totals = totals.into_inner();
    eprintln!("ledger invariants coverage: {totals:?}");
    // Minimums are about a third of a typical run, so a random seed never
    // trips them but a driver that stops reaching a path does.
    assert!(totals.accepted >= 4_000, "{totals:?}");
    assert!(totals.rejected >= 250, "{totals:?}");
    assert!(totals.fills >= 400, "{totals:?}");
    assert!(totals.margined_fills >= 200, "{totals:?}");
    assert!(totals.partial_closes >= 15, "{totals:?}");
    assert!(totals.short_opens >= 180, "{totals:?}");
    assert!(totals.resets >= 60, "{totals:?}");
    assert!(totals.day_rolls >= 80, "{totals:?}");
    assert!(totals.valued >= 3_000, "{totals:?}");
}
