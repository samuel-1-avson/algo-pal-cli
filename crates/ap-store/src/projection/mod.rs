//! The read side of the ledger: a pure, deterministic fold of stored events
//! into account state, and the valuation that risk and the OMS read (D-038).
//!
//! # The fold is the ledger gate
//!
//! [`Projection`] applies [`StoredEvent`]s in `seq` order, exactly
//! `last_seq + 1` each time, for any number of accounts. An event that is
//! structurally impossible is rejected with a typed [`ProjectionError`]
//! carrying its `seq`, and the projection is left exactly as it was: each
//! event is validated in full before anything is written, so a replay fails
//! closed on a corrupt ledger instead of folding a bad fact. The gate refuses:
//!
//! - an unknown account, instrument, intent, order or fill, and duplicate ids;
//! - an event outside its epoch: `ACCOUNT_OPENED` must be the account's first
//!   event, in epoch 1, every other event must carry the current epoch, and
//!   `PAPER_ACCOUNT_RESET` must start exactly the next one;
//! - money in a currency other than the account's;
//! - an intent or order in any mode but paper (testnet waits for P8);
//! - an intent whose lifetime is not exactly `INTENT_TTL_MS`, an approval
//!   request, approval or confirmation at or after its expiry, and an expiry
//!   before it (D-039, exclusive);
//! - an intent confirmed for an order id that another intent or an order
//!   already holds;
//! - an order whose intent is not `Confirmed` for that order id, or that
//!   differs from it in book, symbol, side, quantity, order type, time in
//!   force, reduce-only, stop, take-profit or stop-loss price, TWAP slices or
//!   mode: intent → confirm → submit is the only door, with one order per
//!   intent;
//! - an order event its phase does not allow, any event on a terminal order,
//!   and a fill outside `Accepted` or `PartiallyFilled` (invariant 2);
//! - an overfill (invariant 2), and fees above the fill's `fee_usd`;
//! - a mark that is not positive, goes back in time, or is observed more than
//!   [`MARK_MAX_FUTURE_MS`] after the entry that records it;
//! - a `DAY_ROLLED` that does not advance, names a day later than the UTC date
//!   of its entry plus one, uses a time zone other than the account's, or
//!   whose start-of-day equity is not the account equity at that moment;
//! - an event whose exact arithmetic needs more than 28 significant digits
//!   ([`ProjectionError::PrecisionLoss`]): the ledger never rounds a sum,
//!   difference or product silently;
//! - a reset while an order is open;
//! - an `Actor::Bot(x)` event on any book other than `BOT:x`, or on an
//!   account-level event (audit M3, defence in depth).
//!
//! # Accounting and valuation
//!
//! Positions use exact average cost with a signed quantity and a signed cost
//! basis per book and symbol; the formulas are on [`apply`](Projection::apply)
//! and in D-038. Cash-settled fills move cash by the notional, margined fills
//! move collateral by realized `PnL` only. [`Projection::valuation`] values
//! every book at the account's marks:
//!
//! ```text
//! equity        = cash + Σ_cash-settled Q·mark·m + Σ_margined (Q·mark·m − B)
//! gross         = Σ |Q·mark·m|        net = Σ Q·mark·m
//! locked_margin = Σ_margined |Q·mark·m| / max_leverage   (rounded up, 8 dp)
//! free_margin   = equity − locked_margin
//! ```
//!
//! and `equity = contributions + realized + unrealized − fees + funding −
//! borrow` holds exactly. Sums, differences and products are exact or the
//! event is rejected; the only rounded steps are explicit: the basis a
//! partial close removes (18 decimal places, its rounding cancels in the
//! identity), average prices, locked margin and the display ratios. Locked margin assumes every margined position runs
//! at its instrument's maximum leverage (B-31), until per-position leverage
//! exists.
//!
//! # Epochs
//!
//! A reset clears books, positions, intents, orders, fills, the trading day
//! and the peaks, and credits the new starting cash to the manual book. It
//! keeps marks, the risk policy, the kill-switch level and budgets: a reset
//! never clears a kill switch.
//!
//! # Determinism
//!
//! All state is `BTreeMap`-based and serde-serializable, so two folds of the
//! same events are equal and serialize to the same bytes, which snapshots rely
//! on. Money is exact [`Decimal`] in the account
//! currency; `f64` appears only in the display ratios of
//! [`Projection::to_portfolio_state`].

mod accounting;
mod error;
mod fold;
mod portfolio;
mod spec;
mod state;
mod validate;
mod valuation;

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use ap_core::types::PortfolioState;
use ap_core::{AccountId, BookId, LedgerEntry};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::log::{EventStore, StoredEvent};

use self::accounting::Calc;
use self::fold::Change;

pub use self::error::{ProjectionError, SpecError};
pub use self::spec::{InstrumentSpec, ValuationKind};
pub use self::state::{
    AccountState, BookDayPnl, BookDayStart, BookState, DayState, EpochState, FillState,
    IntentPhase, IntentState, MarkState, OrderPhase, OrderState, OrderTerms, PositionState,
};
pub use self::validate::ValidateError;
pub use self::valuation::{AccountValuation, PositionValuation, Valuation};

/// How far, in milliseconds, a mark's `observed_at` may lie after the `at` of
/// the entry that records it. A mark from further in the future is rejected
/// with [`ProjectionError::MarkFromFuture`].
pub const MARK_MAX_FUTURE_MS: i64 = 60_000;

/// The fold of the event log into account state, for any number of accounts.
///
/// See the [module documentation](self) for the rules it enforces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Projection {
    /// Instrument specs by symbol.
    specs: BTreeMap<String, InstrumentSpec>,
    /// Accounts by id.
    accounts: BTreeMap<AccountId, AccountState>,
    /// `seq` of the last applied event, 0 before the first.
    last_seq: u64,
}

impl Projection {
    /// How many events [`Projection::catch_up`] reads from the store at a time.
    pub const REPLAY_PAGE: usize = 1_024;

    /// An empty projection that values instruments with `specs`.
    ///
    /// # Errors
    ///
    /// [`SpecError::Duplicate`] when two specs share a symbol, and the errors
    /// of [`InstrumentSpec::validate`] for an invalid spec.
    pub fn new<I>(specs: I) -> Result<Self, SpecError>
    where
        I: IntoIterator<Item = InstrumentSpec>,
    {
        let mut by_symbol = BTreeMap::new();
        for spec in specs {
            spec.validate()?;
            match by_symbol.entry(spec.symbol.clone()) {
                Entry::Occupied(_) => {
                    return Err(SpecError::Duplicate {
                        symbol: spec.symbol,
                    });
                }
                Entry::Vacant(slot) => {
                    slot.insert(spec);
                }
            }
        }
        Ok(Self {
            specs: by_symbol,
            accounts: BTreeMap::new(),
            last_seq: 0,
        })
    }

    /// Folds the whole event store into a new projection.
    ///
    /// # Errors
    ///
    /// [`ProjectionError::InvalidSpec`] for invalid specs, and the errors of
    /// [`Projection::catch_up`].
    pub fn replay<I>(specs: I, store: &EventStore) -> Result<Self, ProjectionError>
    where
        I: IntoIterator<Item = InstrumentSpec>,
    {
        let mut projection =
            Self::new(specs).map_err(|source| ProjectionError::InvalidSpec { seq: 0, source })?;
        projection.catch_up(store)?;
        Ok(projection)
    }

    /// Applies every stored event after [`Projection::last_seq`], reading
    /// [`Projection::REPLAY_PAGE`] events at a time, and returns how many it
    /// applied.
    ///
    /// # Errors
    ///
    /// [`ProjectionError::Store`] when a page cannot be read, and the first
    /// rejection of [`Projection::apply`]. Events before the failing one stay
    /// applied; the failing one does not.
    pub fn catch_up(&mut self, store: &EventStore) -> Result<u64, ProjectionError> {
        let start = self.last_seq;
        loop {
            let from = self
                .last_seq
                .checked_add(1)
                .ok_or(ProjectionError::Overflow {
                    seq: self.last_seq,
                    what: "seq",
                })?;
            let page = store
                .read_range(from, Self::REPLAY_PAGE)
                .map_err(|source| ProjectionError::Store {
                    seq: from,
                    source: Box::new(source),
                })?;
            for event in &page {
                self.apply(event)?;
            }
            if page.len() < Self::REPLAY_PAGE {
                return self
                    .last_seq
                    .checked_sub(start)
                    .ok_or(ProjectionError::Overflow {
                        seq: self.last_seq,
                        what: "applied event count",
                    });
            }
        }
    }

    /// Applies one stored event.
    ///
    /// The event's `seq` must be exactly [`Projection::last_seq`] plus one.
    /// A fill of signed quantity `d` (BUY positive) at price `p` and
    /// multiplier `m` against a position `(Q, B)` first closes
    /// `c = sign(d) · min(|d|, |Q|)` when it opposes `Q`, removing `B` on a
    /// full close and otherwise `B · (−c) / Q` rounded half-even to 18
    /// decimal places, with `realized = (−c) · p · m − removed`; the rest
    /// `d − c` then opens at `p`. Flat positions are removed; their realized
    /// `PnL` stays in the book.
    ///
    /// After every applied event, the peak equity of each book, and of the
    /// account, is raised to its current equity when that equity is defined.
    ///
    /// # Errors
    ///
    /// A [`ProjectionError`] naming the first rule the event breaks. The
    /// projection is then unchanged, and `last_seq` does not advance.
    pub fn apply(&mut self, event: &StoredEvent) -> Result<(), ProjectionError> {
        self.apply_entry(event.seq, &event.entry)
    }

    /// Applies one entry as if it were stored at `seq`.
    ///
    /// # Errors
    ///
    /// As for [`Projection::apply`].
    pub fn apply_entry(&mut self, seq: u64, entry: &LedgerEntry) -> Result<(), ProjectionError> {
        let expected = self
            .last_seq
            .checked_add(1)
            .ok_or(ProjectionError::Overflow { seq, what: "seq" })?;
        if seq != expected {
            return Err(ProjectionError::OutOfOrder { seq, expected });
        }
        let changes = fold::plan(seq, entry, &self.specs, &self.accounts)?;
        // Nothing below can fail: the plan computed every value.
        for change in changes {
            match change {
                Change::OpenAccount(account) => {
                    self.accounts.insert(entry.account, *account);
                }
                other => {
                    if let Some(account) = self.accounts.get_mut(&entry.account) {
                        account.commit(other);
                    }
                }
            }
        }
        if let Some(account) = self.accounts.get_mut(&entry.account) {
            account.last_at = entry.at;
            account.last_seq = seq;
        }
        self.last_seq = seq;
        self.refresh_peaks(&entry.account);
        Ok(())
    }

    /// `seq` of the last applied event, or 0 before the first.
    #[must_use]
    pub const fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// One account's state, if it is open.
    #[must_use]
    pub fn account(&self, id: &AccountId) -> Option<&AccountState> {
        self.accounts.get(id)
    }

    /// Every open account.
    #[must_use]
    pub const fn accounts(&self) -> &BTreeMap<AccountId, AccountState> {
        &self.accounts
    }

    /// The instrument specs, by symbol.
    #[must_use]
    pub const fn specs(&self) -> &BTreeMap<String, InstrumentSpec> {
        &self.specs
    }

    /// Re-checks every instrument spec, risk policy, budget and ledger record,
    /// for a projection that did not come from [`Projection::new`].
    ///
    /// `Projection` and its state deserialize without validation, so a
    /// snapshot is never trusted until this passes (B-48, P0-12): a spec with
    /// a zero multiplier would make fills move no cash, a NaN leverage cap
    /// would make every sizing check false, and a negative budget would limit
    /// nothing. The fold rejects these on the way in; this is the snapshot
    /// path's re-check.
    ///
    /// # Errors
    ///
    /// The first [`ValidateError`] the projection breaks.
    pub fn validate(&self) -> Result<(), ValidateError> {
        validate::check(self)
    }

    /// Values every book of an account at its marks, and their sum.
    ///
    /// # Errors
    ///
    /// [`ProjectionError::UnknownAccount`], or
    /// [`ProjectionError::MissingMark`] when a non-flat position has no
    /// mark. `seq` in the error is [`Projection::last_seq`].
    pub fn valuation(&self, id: &AccountId) -> Result<AccountValuation, ProjectionError> {
        let account = self.known(id)?;
        valuation::value_account(Calc::at(self.last_seq), &self.specs, account)
    }

    /// Values one book. A book nothing has touched in this epoch values at
    /// zero.
    ///
    /// # Errors
    ///
    /// As for [`Projection::valuation`].
    pub fn book_valuation(
        &self,
        id: &AccountId,
        book: BookId,
    ) -> Result<Valuation, ProjectionError> {
        let account = self.known(id)?;
        account.ledger.books.get(&book).map_or_else(
            || Ok(Valuation::empty(account.currency)),
            |state| {
                valuation::value_book(Calc::at(self.last_seq), &self.specs, account, book, state)
            },
        )
    }

    /// One book's exact `PnL` since its current day-start baseline.
    ///
    /// `realized_pnl` includes fees, funding and borrow; `unrealized_pnl` is
    /// the movement of open-position `PnL` since the day roll; `total_pnl` is
    /// their sum and excludes cash flows (deposits and withdrawals). A book
    /// nothing has touched in this epoch values at zero `PnL`. A book present
    /// in the ledger without a baseline for the current day (a legacy snapshot
    /// or a corrupt state) is refused with
    /// [`ProjectionError::MissingDayBaseline`], never assumed flat.
    ///
    /// # Errors
    ///
    /// [`ProjectionError::UnknownAccount`],
    /// [`ProjectionError::NoTradingDay`] before the epoch's first
    /// `DAY_ROLLED`, [`ProjectionError::MissingDayBaseline`], or the errors of
    /// [`Projection::book_valuation`].
    pub fn book_day_pnl(
        &self,
        id: &AccountId,
        book: BookId,
    ) -> Result<BookDayPnl, ProjectionError> {
        let account = self.known(id)?;
        let day = account
            .ledger
            .day
            .as_ref()
            .ok_or(ProjectionError::NoTradingDay {
                seq: self.last_seq,
                account: *id,
            })?;
        let Some(state) = account.ledger.books.get(&book) else {
            return Ok(BookDayPnl {
                trading_day: day.trading_day,
                start_equity: Decimal::ZERO,
                realized_pnl: Decimal::ZERO,
                unrealized_pnl: Decimal::ZERO,
                total_pnl: Decimal::ZERO,
            });
        };
        let baseline = state
            .day_start
            .as_ref()
            .filter(|baseline| baseline.trading_day == day.trading_day)
            .ok_or(ProjectionError::MissingDayBaseline {
                seq: self.last_seq,
                account: *id,
                book,
                trading_day: day.trading_day,
            })?;
        let value = self.book_valuation(id, book)?;
        let calc = Calc::at(self.last_seq);
        let realized = calc.sub(
            value.realized_pnl,
            baseline.realized_pnl,
            "day realized pnl",
        )?;
        let funding = calc.sub(value.funding, baseline.funding, "day funding")?;
        let fees = calc.sub(value.fees, baseline.fees, "day fees")?;
        let borrow = calc.sub(value.borrow, baseline.borrow, "day borrow")?;
        let realized_pnl = calc.sub(
            calc.sub(
                calc.add(realized, funding, "day realized and funding pnl")?,
                fees,
                "day realized pnl after fees",
            )?,
            borrow,
            "day realized pnl after borrow",
        )?;
        let unrealized_pnl = calc.sub(
            value.unrealized_pnl,
            baseline.unrealized_pnl,
            "day unrealized pnl",
        )?;
        let total_pnl = calc.add(realized_pnl, unrealized_pnl, "day total pnl")?;
        Ok(BookDayPnl {
            trading_day: day.trading_day,
            start_equity: baseline.equity,
            realized_pnl,
            unrealized_pnl,
            total_pnl,
        })
    }

    /// The account as an [`ap_core::types::PortfolioState`] for risk.
    ///
    /// Amounts are in the account currency, whatever the `_usd` field names
    /// say. `starting_capital_usd` is the epoch's starting cash and
    /// `net_deposits_usd` is deposits minus withdrawals. One
    /// [`ap_core::types::Position`] is emitted per book and symbol, with
    /// `bot_id` taken from the book. For a margined position
    /// `market_value_usd` (`Q · mark · m`) is **exposure, not a contribution
    /// to equity**: only its unrealized `PnL` counts towards `equity_usd`, so
    /// `cash + Σ market value = equity` holds for cash-settled positions only
    /// (the `ap-core` documentation of `PortfolioState` predates margined
    /// valuation). `equity_history` and `attribution` are empty;
    /// `updated_at` is the `at` of the account's last applied event.
    ///
    /// # Errors
    ///
    /// - [`ProjectionError::NoTradingDay`] until the epoch has a
    ///   `DAY_ROLLED`: the OMS must roll before risk is evaluated;
    /// - the errors of [`Projection::valuation`];
    /// - [`ProjectionError::UndefinedRatio`] when peak equity, start-of-day
    ///   equity or equity (for leverage) is zero or negative.
    pub fn to_portfolio_state(&self, id: &AccountId) -> Result<PortfolioState, ProjectionError> {
        let account = self.known(id)?;
        portfolio::portfolio_state(Calc::at(self.last_seq), &self.specs, id, account)
    }

    /// The account, or `UnknownAccount` at the last applied `seq`.
    fn known(&self, id: &AccountId) -> Result<&AccountState, ProjectionError> {
        self.accounts
            .get(id)
            .ok_or(ProjectionError::UnknownAccount {
                seq: self.last_seq,
                account: *id,
            })
    }

    /// Raises the peak equity of every valued book, and of the account when
    /// every book is valued (D-038).
    fn refresh_peaks(&mut self, id: &AccountId) {
        let calc = Calc::at(self.last_seq);
        let Some(account) = self.accounts.get(id) else {
            return;
        };
        let mut book_equity = Vec::with_capacity(account.ledger.books.len());
        let mut total = Some(Decimal::ZERO);
        for (book, state) in &account.ledger.books {
            if let Ok(valuation) = valuation::value_book(calc, &self.specs, account, *book, state) {
                total = total.and_then(|sum| sum.checked_add(valuation.equity));
                book_equity.push((*book, valuation.equity));
            } else {
                total = None;
            }
        }
        let Some(account) = self.accounts.get_mut(id) else {
            return;
        };
        for (book, equity) in book_equity {
            if let Some(state) = account.ledger.books.get_mut(&book) {
                state.peak_equity = Some(raise(state.peak_equity, equity));
            }
        }
        if let Some(equity) = total {
            account.ledger.peak_equity = Some(raise(account.ledger.peak_equity, equity));
        }
    }
}

/// `max(peak, equity)`, starting from `equity`.
fn raise(peak: Option<Decimal>, equity: Decimal) -> Decimal {
    peak.map_or(equity, |peak| peak.max(equity))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use ap_core::AccountId;
    use ap_core::enums::Actor;
    use ap_core::ledger::{Epoch, LedgerEntry, LedgerEvent};
    use ap_core::money::{Currency, Money};
    use ap_core::types::RiskPolicy;
    use jiff::Timestamp;

    use super::{Projection, ValidateError};

    /// An open account, folded from one `ACCOUNT_OPENED`.
    fn opened() -> (Projection, AccountId) {
        let account = AccountId::from_parts(9, 9).expect("valid account id");
        let mut projection = Projection::new(Vec::new()).expect("no specs is valid");
        let entry = LedgerEntry {
            at: Timestamp::from_millisecond(0).expect("a representable instant"),
            actor: Actor::Operator,
            account,
            epoch: Epoch::FIRST,
            correlation: None,
            causation_seq: None,
            event: LedgerEvent::AccountOpened {
                currency: Currency::Usd,
                starting_cash: Money::parse("100000", Currency::Usd).expect("valid cash"),
                timezone: "UTC".to_owned(),
            },
        };
        projection
            .apply_entry(1, &entry)
            .expect("the account opens");
        (projection, account)
    }

    /// JSON has no `NaN` or infinity, so a build that wrote one can only be
    /// reproduced by setting the policy after the fold, not by deserializing.
    #[test]
    fn a_non_finite_leverage_cap_is_rejected() {
        for cap in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let (mut projection, account) = opened();
            let policy = RiskPolicy {
                max_leverage: cap,
                ..RiskPolicy::default()
            };
            projection
                .accounts
                .get_mut(&account)
                .expect("the account is open")
                .risk_policy = Some(policy);
            let error = projection
                .validate()
                .expect_err("a non-finite cap is invalid");
            assert!(
                matches!(&error, ValidateError::RiskPolicy { field, .. } if *field == "max_leverage"),
                "{error}"
            );
        }
    }
}
