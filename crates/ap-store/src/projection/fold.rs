//! Planning and committing one event.
//!
//! [`plan`] validates an event against the current state through shared
//! references only and returns the [`Change`]s it makes, with every new value
//! already computed. [`AccountState::commit`] then writes them and cannot
//! fail. A rejected event therefore never leaves a partial write behind, and
//! the projection is never cloned to get that guarantee.

use std::collections::BTreeMap;

use ap_core::enums::{Actor, OperationalMode, OrderSide};
use ap_core::ledger::{
    BookId, Budget, BudgetSubject, Epoch, INTENT_TTL_MS, KillSwitchLevel, LedgerEntry, LedgerEvent,
    OrderProgress,
};
use ap_core::money::{Currency, MAX_PRICE_SCALE, Money, Price, Qty};
use ap_core::types::{Fill, Order, OrderIntent, RiskPolicy};
use ap_core::{AccountId, BotId, FillId, IntentId, OrderId};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use rust_decimal::{Decimal, RoundingStrategy};

use super::MARK_MAX_FUTURE_MS;
use super::accounting::{self, Calc};
use super::error::ProjectionError;
use super::spec::{InstrumentSpec, ValuationKind};
use super::state::{
    AccountState, BookDayStart, BookState, DayState, EpochState, FillState, IntentPhase,
    IntentState, MarkState, OrderPhase, OrderState, OrderTerms,
};
use super::valuation::value_account;

/// One write that a planned event makes to its account.
#[derive(Debug)]
pub(crate) enum Change {
    /// A new account (`ACCOUNT_OPENED`).
    OpenAccount(Box<AccountState>),
    /// A new epoch (`PAPER_ACCOUNT_RESET`).
    Reset {
        /// The epoch that starts.
        epoch: Epoch,
        /// Its fresh state.
        ledger: Box<EpochState>,
    },
    /// Replace one book.
    Book(BookId, Box<BookState>),
    /// Replace the epoch's deposit and withdrawal totals.
    Flows {
        /// New deposit total.
        deposits: Decimal,
        /// New withdrawal total.
        withdrawals: Decimal,
    },
    /// Insert or replace one intent.
    Intent(IntentId, Box<IntentState>),
    /// Insert or replace one order.
    Order(OrderId, Box<OrderState>),
    /// Insert or replace one fill.
    Fill(FillId, Box<FillState>),
    /// Record the trading day.
    Day(Box<DayState>),
    /// Replace the risk policy.
    Policy(Box<RiskPolicy>),
    /// Set or clear the kill switch.
    KillSwitch(Option<KillSwitchLevel>),
    /// Set or remove a budget.
    Budget(BudgetSubject, Option<Budget>),
    /// Replace a symbol's mark.
    Mark(String, MarkState),
}

impl AccountState {
    /// Writes one planned change. Infallible by construction.
    pub(crate) fn commit(&mut self, change: Change) {
        match change {
            // The projection inserts new accounts itself.
            Change::OpenAccount(_) => {}
            Change::Reset { epoch, ledger } => {
                self.epoch = epoch;
                self.ledger = *ledger;
            }
            Change::Book(id, book) => {
                self.ledger.books.insert(id, *book);
            }
            Change::Flows {
                deposits,
                withdrawals,
            } => {
                self.ledger.deposits = deposits;
                self.ledger.withdrawals = withdrawals;
            }
            Change::Intent(id, intent) => {
                self.ledger.intents.insert(id, *intent);
            }
            Change::Order(id, order) => {
                self.ledger.orders.insert(id, *order);
            }
            Change::Fill(id, fill) => {
                self.ledger.fills.insert(id, *fill);
            }
            Change::Day(day) => self.ledger.day = Some(*day),
            Change::Policy(policy) => self.risk_policy = Some(*policy),
            Change::KillSwitch(level) => self.kill_switch = level,
            Change::Budget(subject, budget) => {
                if let Some(budget) = budget {
                    self.budgets.insert(subject, budget);
                } else {
                    self.budgets.remove(&subject);
                }
            }
            Change::Mark(symbol, mark) => {
                self.marks.insert(symbol, mark);
            }
        }
    }
}

/// Events that change the account rather than one book. A bot actor may not
/// emit them (audit M3).
const fn is_account_level(event: &LedgerEvent) -> bool {
    matches!(
        event,
        LedgerEvent::AccountOpened { .. }
            | LedgerEvent::PaperAccountReset { .. }
            | LedgerEvent::DayRolled { .. }
            | LedgerEvent::RiskPolicySet { .. }
            | LedgerEvent::KillSwitchSet { .. }
            | LedgerEvent::BudgetSet { .. }
            | LedgerEvent::MarkUpdated { .. }
    )
}

/// Events only the operator or the system may write, whatever the book: the
/// account-level events, cash movements and approvals (B-47, D-059).
const fn is_operator_only(event: &LedgerEvent) -> bool {
    is_account_level(event)
        || matches!(
            event,
            LedgerEvent::CashDeposited { .. }
                | LedgerEvent::CashWithdrawn { .. }
                | LedgerEvent::IntentApproved { .. }
        )
}

/// The only events an agent, MCP client or plugin may write: its own proposal
/// and the refusal of it (D-056). Everything else is operator or system work.
const fn is_proposal(event: &LedgerEvent) -> bool {
    matches!(
        event,
        LedgerEvent::IntentCreated { .. } | LedgerEvent::IntentRejected { .. }
    )
}

/// Whether `actor` may not write `event` at all, whatever the book (B-47,
/// D-059). The operator and the system write anything. A bot writes no
/// operator-only event. An agent, MCP client or plugin writes only a proposal,
/// and no operator-only event. An actor this build does not know writes
/// nothing: the match fails closed.
const fn refused_for(actor: Actor, event: &LedgerEvent) -> bool {
    match actor {
        Actor::Operator | Actor::System => false,
        Actor::Bot(_) => is_operator_only(event),
        Actor::Agent(_) | Actor::Mcp(_) | Actor::Plugin(_) => {
            is_operator_only(event) || !is_proposal(event)
        }
        _ => true,
    }
}

/// Validates `entry` at `seq` and returns the changes it makes.
pub(crate) fn plan(
    seq: u64,
    entry: &LedgerEntry,
    specs: &BTreeMap<String, InstrumentSpec>,
    accounts: &BTreeMap<AccountId, AccountState>,
) -> Result<Vec<Change>, ProjectionError> {
    if refused_for(entry.actor, &entry.event) {
        // Account-level events name no book in the error, as before.
        let book = if is_account_level(&entry.event) {
            None
        } else {
            entry.event.book()
        };
        return Err(ProjectionError::ActorNotAllowed {
            seq,
            actor: entry.actor,
            kind: entry.event.kind(),
            book,
        });
    }
    let existing = accounts.get(&entry.account);
    if let LedgerEvent::AccountOpened {
        currency,
        starting_cash,
        timezone,
    } = &entry.event
    {
        if existing.is_some() {
            return Err(ProjectionError::AccountAlreadyOpen {
                seq,
                account: entry.account,
            });
        }
        return open_account(seq, entry, *starting_cash, *currency, timezone);
    }
    let account = existing.ok_or(ProjectionError::UnknownAccount {
        seq,
        account: entry.account,
    })?;
    let planner = Planner {
        calc: Calc::at(seq),
        entry,
        specs,
        account,
    };
    if let LedgerEvent::PaperAccountReset {
        epoch,
        starting_cash,
    } = &entry.event
    {
        return planner.reset(*epoch, *starting_cash);
    }
    if entry.epoch != account.epoch {
        return Err(planner.wrong_epoch(account.epoch, entry.epoch));
    }
    planner.dispatch()
}

/// Plans `ACCOUNT_OPENED`.
fn open_account(
    seq: u64,
    entry: &LedgerEntry,
    starting_cash: Money,
    currency: Currency,
    timezone: &str,
) -> Result<Vec<Change>, ProjectionError> {
    if entry.epoch != Epoch::FIRST {
        return Err(ProjectionError::WrongEpoch {
            seq,
            account: entry.account,
            expected: Epoch::FIRST,
            found: entry.epoch,
        });
    }
    if starting_cash.currency() != currency {
        return Err(ProjectionError::CurrencyMismatch {
            seq,
            what: "starting_cash",
            expected: currency,
            found: starting_cash.currency(),
        });
    }
    let cash = starting_cash.amount();
    if cash < Decimal::ZERO {
        return Err(ProjectionError::NegativeAmount {
            seq,
            what: "starting_cash",
            amount: cash,
        });
    }
    let account = AccountState {
        currency,
        timezone: timezone.to_owned(),
        epoch: Epoch::FIRST,
        marks: BTreeMap::new(),
        risk_policy: None,
        kill_switch: None,
        budgets: BTreeMap::new(),
        opened_at: entry.at,
        last_at: entry.at,
        last_seq: seq,
        ledger: EpochState::opening(cash, entry.at),
    };
    Ok(vec![Change::OpenAccount(Box::new(account))])
}

/// Whether a cash movement adds to or takes from a book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    /// `CASH_DEPOSITED`.
    Deposit,
    /// `CASH_WITHDRAWN`.
    Withdrawal,
}

/// One step of the intent lifecycle.
#[derive(Debug, Clone, Copy)]
enum IntentStep {
    /// `INTENT_APPROVAL_REQUESTED`.
    RequestApproval,
    /// `INTENT_APPROVED`.
    Approve,
    /// `INTENT_CONFIRMED` for an order.
    Confirm(OrderId),
    /// `INTENT_REJECTED`.
    Reject,
    /// `INTENT_EXPIRED`.
    Expire,
}

/// One step of the order lifecycle, other than a fill.
#[derive(Debug, Clone)]
enum OrderStep {
    /// `ORDER_ACCEPTED`, with the venue's id.
    Accept(Option<String>),
    /// `ORDER_PROGRESSED`.
    Progress(OrderProgress),
    /// `ORDER_REJECTED`.
    Reject,
    /// `ORDER_CANCEL_REQUESTED`.
    RequestCancel,
    /// `ORDER_CANCELED`.
    Cancel,
    /// `ORDER_EXPIRED`.
    Expire,
}

/// Validates one event of an open account.
#[derive(Debug)]
struct Planner<'a> {
    calc: Calc,
    entry: &'a LedgerEntry,
    specs: &'a BTreeMap<String, InstrumentSpec>,
    account: &'a AccountState,
}

impl<'a> Planner<'a> {
    /// The event's `seq`.
    const fn seq(&self) -> u64 {
        self.calc.seq()
    }

    /// Routes every event except `ACCOUNT_OPENED` and `PAPER_ACCOUNT_RESET`.
    fn dispatch(&self) -> Result<Vec<Change>, ProjectionError> {
        match &self.entry.event {
            LedgerEvent::CashDeposited { book, amount } => self.cash(*book, *amount, Flow::Deposit),
            LedgerEvent::CashWithdrawn { book, amount } => {
                self.cash(*book, *amount, Flow::Withdrawal)
            }
            LedgerEvent::DayRolled {
                trading_day,
                timezone,
                start_of_day_equity,
            } => self.day_rolled(*trading_day, timezone, *start_of_day_equity),
            LedgerEvent::RiskPolicySet { policy } => {
                // A stored policy with an unenforceable limit would disable that
                // breaker on every replay, so the fold refuses it (B-58 (a)).
                policy
                    .validate()
                    .map_err(|error| ProjectionError::InvalidPolicy {
                        seq: self.seq(),
                        reason: error.to_string(),
                    })?;
                Ok(vec![Change::Policy(policy.clone())])
            }
            LedgerEvent::KillSwitchSet { level, .. } => Ok(vec![Change::KillSwitch(*level)]),
            LedgerEvent::BudgetSet { subject, budget } => self.budget(*subject, *budget),
            LedgerEvent::IntentCreated { book, intent } => self.intent_created(*book, intent),
            LedgerEvent::IntentApprovalRequested { intent_id } => {
                self.intent_step(*intent_id, IntentStep::RequestApproval)
            }
            LedgerEvent::IntentApproved { intent_id } => {
                self.intent_step(*intent_id, IntentStep::Approve)
            }
            LedgerEvent::IntentConfirmed {
                intent_id,
                order_id,
            } => self.intent_step(*intent_id, IntentStep::Confirm(*order_id)),
            LedgerEvent::IntentRejected { intent_id, .. } => {
                self.intent_step(*intent_id, IntentStep::Reject)
            }
            LedgerEvent::IntentExpired { intent_id } => {
                self.intent_step(*intent_id, IntentStep::Expire)
            }
            LedgerEvent::OrderSubmitted { book, order } => self.order_submitted(*book, order),
            LedgerEvent::OrderAccepted {
                order_id,
                venue_order_id,
            } => self.order_step(*order_id, OrderStep::Accept(venue_order_id.clone())),
            LedgerEvent::OrderProgressed { order_id, progress } => {
                self.progress_amounts(progress)?;
                self.order_step(*order_id, OrderStep::Progress(*progress))
            }
            LedgerEvent::OrderRejected { order_id, .. } => {
                self.order_step(*order_id, OrderStep::Reject)
            }
            LedgerEvent::OrderCancelRequested { order_id, .. } => {
                self.order_step(*order_id, OrderStep::RequestCancel)
            }
            LedgerEvent::OrderCanceled { order_id } => {
                self.order_step(*order_id, OrderStep::Cancel)
            }
            LedgerEvent::OrderExpired { order_id } => self.order_step(*order_id, OrderStep::Expire),
            LedgerEvent::OrderFilled { book, fill } => self.order_filled(*book, fill),
            LedgerEvent::FeeCharged {
                book,
                order_id,
                fill_id,
                amount,
            } => self.fee_charged(*book, *order_id, *fill_id, *amount),
            LedgerEvent::FundingAccrued {
                book,
                symbol,
                cash_delta,
            } => self.funding(*book, symbol, *cash_delta),
            LedgerEvent::BorrowCharged {
                book,
                symbol,
                amount,
            } => self.borrow(*book, symbol, *amount),
            LedgerEvent::MarkUpdated {
                symbol,
                mark,
                observed_at,
            } => self.mark(symbol, *mark, *observed_at),
            // `ACCOUNT_OPENED` and `PAPER_ACCOUNT_RESET` never reach here, and
            // a future event kind fails closed.
            _ => Err(ProjectionError::Unsupported {
                seq: self.seq(),
                what: self.entry.event.kind(),
            }),
        }
    }

    // --- shared checks -----------------------------------------------------

    /// The `WrongEpoch` error for this event.
    const fn wrong_epoch(&self, expected: Epoch, found: Epoch) -> ProjectionError {
        ProjectionError::WrongEpoch {
            seq: self.seq(),
            account: self.entry.account,
            expected,
            found,
        }
    }

    /// The amount of `money`, which must be in the account currency.
    fn amount(&self, what: &'static str, money: Money) -> Result<Decimal, ProjectionError> {
        if money.currency() == self.account.currency {
            Ok(money.amount())
        } else {
            Err(ProjectionError::CurrencyMismatch {
                seq: self.seq(),
                what,
                expected: self.account.currency,
                found: money.currency(),
            })
        }
    }

    /// The spec for `symbol`, which must exist.
    fn spec(&self, symbol: &str) -> Result<&'a InstrumentSpec, ProjectionError> {
        self.specs
            .get(symbol)
            .ok_or_else(|| ProjectionError::UnknownInstrument {
                seq: self.seq(),
                symbol: symbol.to_owned(),
            })
    }

    /// Rejects a bot actor touching any book but its own (audit M3).
    fn may_touch(&self, book: BookId) -> Result<(), ProjectionError> {
        match self.entry.actor {
            Actor::Bot(bot) if book != BookId::Bot(bot) => Err(ProjectionError::ActorNotAllowed {
                seq: self.seq(),
                actor: self.entry.actor,
                kind: self.entry.event.kind(),
                book: Some(book),
            }),
            _ => Ok(()),
        }
    }

    /// Requires `bot_id` to agree with `book`: `BOT:x` needs `Some(x)` and
    /// `MANUAL` needs `None`.
    fn bot_matches(
        &self,
        what: &'static str,
        book: BookId,
        bot_id: Option<BotId>,
    ) -> Result<(), ProjectionError> {
        let agrees = match book {
            BookId::Manual => bot_id.is_none(),
            BookId::Bot(owner) => bot_id == Some(owner),
            _ => false,
        };
        if agrees {
            Ok(())
        } else {
            Err(ProjectionError::BotIdMismatch {
                seq: self.seq(),
                what,
                book,
                bot_id,
            })
        }
    }

    /// Requires a positive quantity.
    fn positive_qty(&self, what: &'static str, qty: Qty) -> Result<(), ProjectionError> {
        if qty.is_positive() {
            Ok(())
        } else {
            Err(ProjectionError::NonPositiveQty {
                seq: self.seq(),
                what,
                qty: qty.amount(),
            })
        }
    }

    /// Requires a non-negative amount.
    fn not_negative(&self, what: &'static str, amount: Decimal) -> Result<(), ProjectionError> {
        if amount < Decimal::ZERO {
            Err(ProjectionError::NegativeAmount {
                seq: self.seq(),
                what,
                amount,
            })
        } else {
            Ok(())
        }
    }

    /// Requires paper mode: testnet stays out of the ledger until P8 amends
    /// D-038.
    fn paper_only(&self, what: &'static str, mode: OperationalMode) -> Result<(), ProjectionError> {
        if mode == OperationalMode::Paper {
            Ok(())
        } else {
            Err(ProjectionError::ModeNotAllowed {
                seq: self.seq(),
                what,
                mode,
            })
        }
    }

    /// A copy of `id`'s book to modify, or an empty book. A book first touched
    /// after the day rolled starts from a zero baseline, so a later deposit is
    /// a contribution, not trading `PnL`.
    fn book(&self, id: BookId) -> BookState {
        if let Some(book) = self.account.ledger.books.get(&id) {
            return book.clone();
        }
        let mut book = BookState::default();
        if let Some(day) = &self.account.ledger.day {
            book.day_start = Some(BookDayStart::zero(day.trading_day));
        }
        book
    }

    // --- account-level events ----------------------------------------------

    /// Plans `PAPER_ACCOUNT_RESET`.
    fn reset(&self, epoch: Epoch, starting_cash: Money) -> Result<Vec<Change>, ProjectionError> {
        let expected = self
            .account
            .epoch
            .next()
            .map_err(|_| self.calc.overflow("epoch"))?;
        for found in [self.entry.epoch, epoch] {
            if found != expected {
                return Err(self.wrong_epoch(expected, found));
            }
        }
        let cash = self.amount("starting_cash", starting_cash)?;
        self.not_negative("starting_cash", cash)?;
        let ledger = &self.account.ledger;
        let mut open = ledger
            .orders
            .iter()
            .filter(|(_, order)| order.phase.is_open())
            .map(|(id, _)| *id);
        if let Some(order_id) = open.next() {
            return Err(ProjectionError::OpenOrdersAtReset {
                seq: self.seq(),
                account: self.entry.account,
                order_id,
                open: open.count() + 1,
            });
        }
        Ok(vec![Change::Reset {
            epoch: expected,
            ledger: Box::new(EpochState::opening(cash, self.entry.at)),
        }])
    }

    /// Plans `DAY_ROLLED`.
    fn day_rolled(
        &self,
        trading_day: Date,
        timezone: &str,
        start_of_day_equity: Money,
    ) -> Result<Vec<Change>, ProjectionError> {
        let found = self.amount("start_of_day_equity", start_of_day_equity)?;
        if timezone != self.account.timezone {
            return Err(ProjectionError::TimezoneMismatch {
                seq: self.seq(),
                expected: self.account.timezone.clone(),
                found: timezone.to_owned(),
            });
        }
        if let Some(last) = &self.account.ledger.day
            && trading_day <= last.trading_day
        {
            return Err(ProjectionError::DayNotAdvancing {
                seq: self.seq(),
                last: last.trading_day,
                found: trading_day,
            });
        }
        // The latest trading day any time zone can have reached at `at` is
        // the UTC date plus one (UTC+14 at most).
        let latest = self
            .entry
            .at
            .to_zoned(TimeZone::UTC)
            .date()
            .tomorrow()
            .map_err(|_| self.calc.overflow("latest trading day"))?;
        if trading_day > latest {
            return Err(ProjectionError::DayFromFuture {
                seq: self.seq(),
                trading_day,
                latest,
            });
        }
        let valuation = value_account(self.calc, self.specs, self.account)?;
        let equity = valuation.total.equity;
        if found != equity {
            return Err(ProjectionError::DayStartEquityMismatch {
                seq: self.seq(),
                equity,
                found,
            });
        }
        let mut changes = Vec::with_capacity(self.account.ledger.books.len() + 1);
        for (id, book) in &self.account.ledger.books {
            let value = valuation
                .books
                .get(id)
                .ok_or_else(|| self.calc.overflow("book valuation at day roll"))?;
            let mut next = book.clone();
            next.day_start = Some(BookDayStart {
                trading_day,
                equity: value.equity,
                contributions: value.contributions,
                realized_pnl: value.realized_pnl,
                unrealized_pnl: value.unrealized_pnl,
                fees: value.fees,
                funding: value.funding,
                borrow: value.borrow,
            });
            changes.push(Change::Book(*id, Box::new(next)));
        }
        changes.push(Change::Day(Box::new(DayState {
            trading_day,
            timezone: timezone.to_owned(),
            start_of_day_equity: found,
            rolled_at: self.entry.at,
        })));
        Ok(changes)
    }

    /// Plans `BUDGET_SET`.
    fn budget(
        &self,
        subject: BudgetSubject,
        budget: Option<Budget>,
    ) -> Result<Vec<Change>, ProjectionError> {
        if let Some(limits) = &budget {
            self.amount("budget max_order_notional", limits.max_order_notional)?;
            self.amount("budget max_loss_per_day", limits.max_loss_per_day)?;
        }
        Ok(vec![Change::Budget(subject, budget)])
    }

    /// Plans `MARK_UPDATED`.
    fn mark(
        &self,
        symbol: &str,
        price: Price,
        observed_at: Timestamp,
    ) -> Result<Vec<Change>, ProjectionError> {
        self.spec(symbol)?;
        if !price.is_positive() {
            return Err(ProjectionError::NonPositivePrice {
                seq: self.seq(),
                what: "mark",
                price: price.amount(),
            });
        }
        let horizon = self
            .entry
            .at
            .checked_add(SignedDuration::from_millis(MARK_MAX_FUTURE_MS))
            .map_err(|_| self.calc.overflow("mark horizon"))?;
        if observed_at > horizon {
            return Err(ProjectionError::MarkFromFuture {
                seq: self.seq(),
                symbol: symbol.to_owned(),
                observed_at,
                entry_at: self.entry.at,
            });
        }
        if let Some(stored) = self.account.marks.get(symbol)
            && observed_at < stored.observed_at
        {
            return Err(ProjectionError::StaleMark {
                seq: self.seq(),
                symbol: symbol.to_owned(),
                stored: stored.observed_at,
                observed_at,
            });
        }
        Ok(vec![Change::Mark(
            symbol.to_owned(),
            MarkState { price, observed_at },
        )])
    }

    // --- cash events --------------------------------------------------------

    /// Plans `CASH_DEPOSITED` and `CASH_WITHDRAWN`.
    fn cash(&self, id: BookId, money: Money, flow: Flow) -> Result<Vec<Change>, ProjectionError> {
        self.may_touch(id)?;
        let what = match flow {
            Flow::Deposit => "deposit",
            Flow::Withdrawal => "withdrawal",
        };
        let amount = self.amount(what, money)?;
        if amount <= Decimal::ZERO {
            return Err(ProjectionError::NonPositiveAmount {
                seq: self.seq(),
                what,
                amount,
            });
        }
        let calc = self.calc;
        let ledger = &self.account.ledger;
        let mut book = self.book(id);
        let (deposits, withdrawals) = if flow == Flow::Deposit {
            book.cash = calc.add(book.cash, amount, "book cash")?;
            book.contributions = calc.add(book.contributions, amount, "book contributions")?;
            (
                calc.add(ledger.deposits, amount, "deposits")?,
                ledger.withdrawals,
            )
        } else {
            book.cash = calc.sub(book.cash, amount, "book cash")?;
            book.contributions = calc.sub(book.contributions, amount, "book contributions")?;
            (
                ledger.deposits,
                calc.add(ledger.withdrawals, amount, "withdrawals")?,
            )
        };
        Ok(vec![
            Change::Book(id, Box::new(book)),
            Change::Flows {
                deposits,
                withdrawals,
            },
        ])
    }

    /// Plans `FUNDING_ACCRUED`.
    fn funding(
        &self,
        id: BookId,
        symbol: &str,
        cash_delta: Money,
    ) -> Result<Vec<Change>, ProjectionError> {
        self.may_touch(id)?;
        let spec = self.spec(symbol)?;
        if spec.kind != ValuationKind::Margined {
            return Err(ProjectionError::NotMargined {
                seq: self.seq(),
                symbol: symbol.to_owned(),
            });
        }
        let delta = self.amount("funding cash_delta", cash_delta)?;
        let mut book = self.book(id);
        book.cash = self.calc.add(book.cash, delta, "book cash")?;
        book.funding = self.calc.add(book.funding, delta, "book funding")?;
        Ok(vec![Change::Book(id, Box::new(book))])
    }

    /// Plans `BORROW_CHARGED`.
    fn borrow(
        &self,
        id: BookId,
        symbol: &str,
        money: Money,
    ) -> Result<Vec<Change>, ProjectionError> {
        self.may_touch(id)?;
        self.spec(symbol)?;
        let amount = self.amount("borrow", money)?;
        self.not_negative("borrow", amount)?;
        let mut book = self.book(id);
        book.cash = self.calc.sub(book.cash, amount, "book cash")?;
        book.borrow = self.calc.add(book.borrow, amount, "book borrow")?;
        Ok(vec![Change::Book(id, Box::new(book))])
    }

    // --- intents ------------------------------------------------------------

    /// Plans `INTENT_CREATED`.
    fn intent_created(
        &self,
        book: BookId,
        intent: &OrderIntent,
    ) -> Result<Vec<Change>, ProjectionError> {
        self.may_touch(book)?;
        if self.account.ledger.intents.contains_key(&intent.id) {
            return Err(ProjectionError::DuplicateIntent {
                seq: self.seq(),
                intent_id: intent.id,
            });
        }
        self.bot_matches("intent.bot_id", book, intent.bot_id)?;
        // The TTL is exact (D-039): any other window is a bug, not a policy
        // choice, and the OMS assumes the same 120 s.
        let ttl_ms = intent
            .expires_at
            .as_millisecond()
            .checked_sub(intent.created_at.as_millisecond());
        if ttl_ms != Some(INTENT_TTL_MS) {
            return Err(ProjectionError::InvalidIntentTtl {
                seq: self.seq(),
                created_at: intent.created_at,
                expires_at: intent.expires_at,
            });
        }
        self.positive_qty("intent.qty", intent.qty)?;
        self.spec(&intent.symbol)?;
        self.paper_only("intent.mode", intent.mode)?;
        let state = IntentState {
            book,
            symbol: intent.symbol.clone(),
            side: intent.side,
            qty: intent.qty,
            terms: OrderTerms::of_intent(intent),
            phase: IntentPhase::Pending,
            order_id: None,
            // Store the pair the gate validated, so a late-appended
            // INTENT_CREATED cannot shorten or stretch the TTL. The entry
            // time is provenance, not the intent's creation time.
            created_at: intent.created_at,
            expires_at: intent.expires_at,
            updated_at: self.entry.at,
            created_by: Some(self.entry.actor),
        };
        Ok(vec![Change::Intent(intent.id, Box::new(state))])
    }

    /// Plans every intent event after `INTENT_CREATED`.
    fn intent_step(
        &self,
        intent_id: IntentId,
        step: IntentStep,
    ) -> Result<Vec<Change>, ProjectionError> {
        let ledger = &self.account.ledger;
        let intent = ledger
            .intents
            .get(&intent_id)
            .ok_or(ProjectionError::UnknownIntent {
                seq: self.seq(),
                intent_id,
            })?;
        self.may_touch(intent.book)?;
        // D-039: the window is exclusive. Approval requests, approvals and
        // confirmations need `at < expires_at`; expiry needs
        // `at >= expires_at`. The check precedes the phase table so the ledger
        // and the OMS always agree on why an event is refused.
        match step {
            IntentStep::RequestApproval | IntentStep::Approve | IntentStep::Confirm(_) => {
                if self.entry.at >= intent.expires_at {
                    return Err(ProjectionError::IntentTtlElapsed {
                        seq: self.seq(),
                        intent_id,
                        expires_at: intent.expires_at,
                        at: self.entry.at,
                    });
                }
            }
            IntentStep::Expire => {
                if self.entry.at < intent.expires_at {
                    return Err(ProjectionError::IntentNotExpired {
                        seq: self.seq(),
                        intent_id,
                        expires_at: intent.expires_at,
                        at: self.entry.at,
                    });
                }
            }
            IntentStep::Reject => {}
        }
        let from = intent.phase;
        let to = match (step, from) {
            (IntentStep::RequestApproval, IntentPhase::Pending) => IntentPhase::ApprovalRequested,
            (IntentStep::Approve, IntentPhase::ApprovalRequested) => IntentPhase::Approved,
            (IntentStep::Confirm(_), IntentPhase::Pending | IntentPhase::Approved) => {
                IntentPhase::Confirmed
            }
            (
                IntentStep::Reject,
                IntentPhase::Pending | IntentPhase::ApprovalRequested | IntentPhase::Approved,
            ) => IntentPhase::Rejected,
            (
                IntentStep::Expire,
                IntentPhase::Pending | IntentPhase::ApprovalRequested | IntentPhase::Approved,
            ) => IntentPhase::Expired,
            _ => {
                return Err(ProjectionError::InvalidIntentTransition {
                    seq: self.seq(),
                    intent_id,
                    from,
                    kind: self.entry.event.kind(),
                });
            }
        };
        let mut next = intent.clone();
        if let IntentStep::Confirm(order_id) = step {
            if ledger.orders.contains_key(&order_id) {
                return Err(ProjectionError::DuplicateOrder {
                    seq: self.seq(),
                    order_id,
                });
            }
            // One order per intent and one intent per order id.
            if let Some(holder) = ledger
                .intents
                .iter()
                .find(|(id, other)| **id != intent_id && other.order_id == Some(order_id))
                .map(|(id, _)| *id)
            {
                return Err(ProjectionError::OrderIdInUse {
                    seq: self.seq(),
                    order_id,
                    intent_id: holder,
                });
            }
            next.order_id = Some(order_id);
        }
        next.phase = to;
        next.updated_at = self.entry.at;
        Ok(vec![Change::Intent(intent_id, Box::new(next))])
    }

    // --- orders -------------------------------------------------------------

    /// Plans `ORDER_SUBMITTED`: intent → confirm → submit is the only door,
    /// one order per intent.
    fn order_submitted(&self, book: BookId, order: &Order) -> Result<Vec<Change>, ProjectionError> {
        self.may_touch(book)?;
        let ledger = &self.account.ledger;
        if ledger.orders.contains_key(&order.id) {
            return Err(ProjectionError::DuplicateOrder {
                seq: self.seq(),
                order_id: order.id,
            });
        }
        let intent =
            ledger
                .intents
                .get(&order.intent_id)
                .ok_or(ProjectionError::UnknownIntent {
                    seq: self.seq(),
                    intent_id: order.intent_id,
                })?;
        if intent.phase != IntentPhase::Confirmed || intent.order_id != Some(order.id) {
            return Err(ProjectionError::IntentNotConfirmed {
                seq: self.seq(),
                intent_id: order.intent_id,
                order_id: order.id,
                phase: intent.phase,
                confirmed_order: intent.order_id,
            });
        }
        let differs = if intent.book != book {
            Some("book")
        } else if intent.symbol != order.symbol {
            Some("symbol")
        } else if intent.side != order.side {
            Some("side")
        } else if intent.qty != order.qty {
            Some("qty")
        } else {
            None
        };
        if let Some(field) = differs {
            return Err(ProjectionError::OrderIntentMismatch {
                seq: self.seq(),
                order_id: order.id,
                intent_id: order.intent_id,
                field,
            });
        }
        self.paper_only("order.mode", order.mode)?;
        // Prices (`limit_price`/`reference_price` against `requested_price`)
        // are compared by the OMS in T13, not here.
        if let Some(field) = intent.terms.first_difference(&OrderTerms::of_order(order)) {
            return Err(ProjectionError::OrderIntentMismatch {
                seq: self.seq(),
                order_id: order.id,
                intent_id: order.intent_id,
                field,
            });
        }
        self.positive_qty("order.qty", order.qty)?;
        self.bot_matches("order.bot_id", book, order.bot_id)?;
        self.spec(&order.symbol)?;
        let state = OrderState {
            book,
            intent_id: order.intent_id,
            symbol: order.symbol.clone(),
            side: order.side,
            qty: order.qty,
            filled_qty: Qty::ZERO,
            filled_notional: Decimal::ZERO,
            avg_fill_price: None,
            phase: OrderPhase::Submitted,
            cancel_requested: false,
            venue_order_id: None,
            progress: None,
            submitted_at: self.entry.at,
            updated_at: self.entry.at,
            origin: intent.created_by.or(Some(self.entry.actor)),
        };
        Ok(vec![Change::Order(order.id, Box::new(state))])
    }

    /// Requires a positive trailing price and a queue that is not negative.
    fn progress_amounts(&self, progress: &OrderProgress) -> Result<(), ProjectionError> {
        if let Some(extreme) = progress.trailing_extreme
            && !extreme.is_positive()
        {
            return Err(ProjectionError::NonPositivePrice {
                seq: self.seq(),
                what: "progress.trailing_extreme",
                price: extreme.amount(),
            });
        }
        let queue = progress.queue_ahead.map_or(Decimal::ZERO, Qty::amount);
        self.not_negative("progress.queue_ahead", queue)
    }

    /// Plans every order event except submission and fills.
    fn order_step(
        &self,
        order_id: OrderId,
        step: OrderStep,
    ) -> Result<Vec<Change>, ProjectionError> {
        let order =
            self.account
                .ledger
                .orders
                .get(&order_id)
                .ok_or(ProjectionError::UnknownOrder {
                    seq: self.seq(),
                    order_id,
                })?;
        self.may_touch(order.book)?;
        let from = order.phase;
        let mut next = order.clone();
        match step {
            OrderStep::Accept(venue_order_id) if from == OrderPhase::Submitted => {
                next.phase = OrderPhase::Accepted;
                next.venue_order_id = venue_order_id;
            }
            OrderStep::Progress(progress)
                if from.accepts_fills() && goes_on(order.side, order.progress, progress) =>
            {
                next.progress = Some(progress);
            }
            // A venue refusal before any fill, before or after acceptance (B-55 (a)).
            OrderStep::Reject if matches!(from, OrderPhase::Submitted | OrderPhase::Accepted) => {
                next.phase = OrderPhase::Rejected;
            }
            OrderStep::RequestCancel if from.is_open() => next.cancel_requested = true,
            OrderStep::Cancel if from.is_open() => next.phase = OrderPhase::Canceled,
            OrderStep::Expire if from.accepts_fills() => next.phase = OrderPhase::Expired,
            _ => {
                return Err(ProjectionError::InvalidOrderTransition {
                    seq: self.seq(),
                    order_id,
                    from,
                    kind: self.entry.event.kind(),
                });
            }
        }
        next.updated_at = self.entry.at;
        Ok(vec![Change::Order(order_id, Box::new(next))])
    }

    // --- fills and fees -----------------------------------------------------

    /// Checks a fill against its order and returns the order.
    fn fillable_order(&self, book: BookId, fill: &Fill) -> Result<&'a OrderState, ProjectionError> {
        let seq = self.seq();
        let ledger = &self.account.ledger;
        if ledger.fills.contains_key(&fill.id) {
            return Err(ProjectionError::DuplicateFill {
                seq,
                fill_id: fill.id,
            });
        }
        let order = ledger
            .orders
            .get(&fill.order_id)
            .ok_or(ProjectionError::UnknownOrder {
                seq,
                order_id: fill.order_id,
            })?;
        if order.book != book {
            return Err(ProjectionError::BookMismatch {
                seq,
                what: "fill book",
                expected: order.book,
                found: book,
            });
        }
        let differs = if fill.symbol != order.symbol {
            Some("symbol")
        } else if fill.side != order.side {
            Some("side")
        } else if fill.intent_id.is_some_and(|id| id != order.intent_id) {
            Some("intent_id")
        } else {
            None
        };
        if let Some(field) = differs {
            return Err(ProjectionError::FillOrderMismatch {
                seq,
                fill_id: fill.id,
                order_id: fill.order_id,
                field,
            });
        }
        if !order.phase.accepts_fills() {
            return Err(ProjectionError::FillNotAccepted {
                seq,
                fill_id: fill.id,
                order_id: fill.order_id,
                phase: order.phase,
            });
        }
        Ok(order)
    }

    /// Plans `ORDER_FILLED`.
    fn order_filled(&self, id: BookId, fill: &Fill) -> Result<Vec<Change>, ProjectionError> {
        self.may_touch(id)?;
        let order = self.fillable_order(id, fill)?;
        let calc = self.calc;
        self.positive_qty("fill.qty", fill.qty)?;
        if !fill.fill_price.is_positive() {
            return Err(ProjectionError::NonPositivePrice {
                seq: self.seq(),
                what: "fill.fill_price",
                price: fill.fill_price.amount(),
            });
        }
        let filled = calc.add(
            order.filled_qty.amount(),
            fill.qty.amount(),
            "order filled qty",
        )?;
        if filled > order.qty.amount() {
            return Err(ProjectionError::Overfill {
                seq: self.seq(),
                order_id: fill.order_id,
                order_qty: order.qty.amount(),
                filled_qty: order.filled_qty.amount(),
                fill_qty: fill.qty.amount(),
            });
        }
        self.bot_matches("fill.bot_id", id, fill.bot_id)?;
        self.not_negative("fill.fee_usd", fill.fee_usd)?;
        let spec = self.spec(&order.symbol)?;
        let signed_qty = match fill.side {
            OrderSide::Buy => fill.qty.amount(),
            OrderSide::Sell => calc.sub(Decimal::ZERO, fill.qty.amount(), "fill qty")?,
            _ => {
                return Err(ProjectionError::Unsupported {
                    seq: self.seq(),
                    what: "order side",
                });
            }
        };
        let price = fill.fill_price.amount();

        let mut book = self.book(id);
        let effect = accounting::apply_fill(
            calc,
            spec,
            book.positions.get(&order.symbol),
            signed_qty,
            price,
            fill.filled_at,
        )?;
        book.cash = calc.add(book.cash, effect.cash_delta, "book cash")?;
        book.realized_pnl = calc.add(book.realized_pnl, effect.realized, "book realized pnl")?;
        if let Some(position) = effect.position {
            book.positions.insert(order.symbol.clone(), position);
        } else {
            book.positions.remove(&order.symbol);
        }
        let next = self.after_fill(order, fill, filled)?;
        let record = FillState {
            book: id,
            order_id: fill.order_id,
            symbol: fill.symbol.clone(),
            side: fill.side,
            qty: fill.qty,
            price: fill.fill_price,
            fee_usd: fill.fee_usd,
            fees_charged: Decimal::ZERO,
            realized_pnl: effect.realized,
            filled_at: fill.filled_at,
        };
        Ok(vec![
            Change::Book(id, Box::new(book)),
            Change::Order(fill.order_id, Box::new(next)),
            Change::Fill(fill.id, Box::new(record)),
        ])
    }

    /// The order after `fill`, which takes its filled quantity to `filled`.
    fn after_fill(
        &self,
        order: &OrderState,
        fill: &Fill,
        filled: Decimal,
    ) -> Result<OrderState, ProjectionError> {
        let calc = self.calc;
        let mut next = order.clone();
        let notional = calc.mul(
            fill.qty.amount(),
            fill.fill_price.amount(),
            "order filled notional",
        )?;
        next.filled_notional = calc.add(next.filled_notional, notional, "order filled notional")?;
        next.filled_qty = Qty::new(filled).map_err(|_| calc.overflow("order filled qty scale"))?;
        let average = calc
            .div(next.filled_notional, filled, "order average fill price")?
            .round_dp_with_strategy(MAX_PRICE_SCALE, RoundingStrategy::MidpointNearestEven);
        next.avg_fill_price =
            Some(Price::new(average).map_err(|_| calc.overflow("order average fill price"))?);
        next.phase = if filled == order.qty.amount() {
            OrderPhase::Filled
        } else {
            OrderPhase::PartiallyFilled
        };
        next.updated_at = self.entry.at;
        Ok(next)
    }

    /// Plans `FEE_CHARGED`.
    fn fee_charged(
        &self,
        id: BookId,
        order_id: OrderId,
        fill_id: FillId,
        money: Money,
    ) -> Result<Vec<Change>, ProjectionError> {
        self.may_touch(id)?;
        let seq = self.seq();
        let fill = self
            .account
            .ledger
            .fills
            .get(&fill_id)
            .ok_or(ProjectionError::UnknownFill { seq, fill_id })?;
        let differs = if fill.order_id != order_id {
            Some("order_id")
        } else if fill.book != id {
            Some("book")
        } else {
            None
        };
        if let Some(field) = differs {
            return Err(ProjectionError::FeeFillMismatch {
                seq,
                fill_id,
                field,
            });
        }
        let amount = self.amount("fee", money)?;
        self.not_negative("fee", amount)?;
        let calc = self.calc;
        let charged = calc.add(fill.fees_charged, amount, "fees charged")?;
        if charged > fill.fee_usd {
            return Err(ProjectionError::FeeExceedsFill {
                seq,
                fill_id,
                fee_usd: fill.fee_usd,
                charged: fill.fees_charged,
                amount,
            });
        }
        let mut book = self.book(id);
        book.cash = calc.sub(book.cash, amount, "book cash")?;
        book.fees = calc.add(book.fees, amount, "book fees")?;
        if let Some(position) = book.positions.get_mut(&fill.symbol) {
            position.fees_paid = calc.add(position.fees_paid, amount, "position fees")?;
        }
        let mut next = fill.clone();
        next.fees_charged = charged;
        Ok(vec![
            Change::Book(id, Box::new(book)),
            Change::Fill(fill_id, Box::new(next)),
        ])
    }
}

/// Whether `next` can follow `known` for an order on `side`: a stop that has
/// triggered stays triggered, and a trailing price only gets better.
fn goes_on(side: OrderSide, known: Option<OrderProgress>, next: OrderProgress) -> bool {
    let Some(known) = known else {
        return true;
    };
    let no_worse = match (known.trailing_extreme, next.trailing_extreme) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(best), Some(price)) if side == OrderSide::Buy => price <= best,
        (Some(best), Some(price)) => price >= best,
    };
    no_worse && (next.stop_triggered || !known.stop_triggered)
}
