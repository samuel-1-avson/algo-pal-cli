//! Valuation at the mark (D-038 (3)).
//!
//! For each open position with quantity `Q`, cost basis `B`, mark `mark` and
//! multiplier `m`:
//!
//! - `market_value = Q · mark · m` and `unrealized = market_value − B`;
//! - `equity = cash + Σ_cash-settled market_value + Σ_margined unrealized`, so
//!   a perpetual's notional never inflates equity (B-30);
//! - `gross = Σ |market_value|` and `net = Σ market_value`: exposure is
//!   valued at the mark, never at an order price (B-34);
//! - `locked_margin = Σ_margined |market_value| / max_leverage`, each
//!   position rounded up to 8 decimal places, assuming every position runs at
//!   the instrument's maximum leverage (B-31);
//! - `free_margin = equity − locked_margin`.
//!
//! A non-flat position without a mark has no valuation:
//! [`ProjectionError::MissingMark`], never a zero value. Account totals are
//! the field-wise sum of the books.

use std::collections::BTreeMap;

use ap_core::ledger::BookId;
use ap_core::money::{Currency, Price, Qty};
use jiff::Timestamp;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use super::accounting::Calc;
use super::error::ProjectionError;
use super::spec::{InstrumentSpec, ValuationKind};
use super::state::{AccountState, BookState, PositionState};

/// Decimal places of locked margin, which is rounded up.
const LOCKED_MARGIN_DP: u32 = 8;

/// The valuation of one book, or of a whole account.
///
/// Amounts are in [`Valuation::currency`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Valuation {
    /// The account currency.
    pub currency: Currency,
    /// Cash, or collateral for margined positions.
    pub cash: Decimal,
    /// Starting cash plus deposits minus withdrawals.
    pub contributions: Decimal,
    /// Realized `PnL` of the epoch.
    pub realized_pnl: Decimal,
    /// `Σ (Q · mark · m − B)` over open positions.
    pub unrealized_pnl: Decimal,
    /// Fees charged.
    pub fees: Decimal,
    /// Funding exchanged: positive received, negative paid.
    pub funding: Decimal,
    /// Borrow charged.
    pub borrow: Decimal,
    /// `cash + Σ_cash-settled Q · mark · m + Σ_margined (Q · mark · m − B)`.
    pub equity: Decimal,
    /// `Σ |Q · mark · m|`.
    pub gross_exposure: Decimal,
    /// `Σ Q · mark · m`.
    pub net_exposure: Decimal,
    /// Margin locked by margined positions at their instrument's maximum
    /// leverage, rounded up per position.
    pub locked_margin: Decimal,
    /// `equity − locked_margin`.
    pub free_margin: Decimal,
    /// Open positions, ordered by book and then symbol.
    pub positions: Vec<PositionValuation>,
}

impl Valuation {
    /// A valuation with every amount zero and no positions.
    #[must_use]
    pub const fn empty(currency: Currency) -> Self {
        Self {
            currency,
            cash: Decimal::ZERO,
            contributions: Decimal::ZERO,
            realized_pnl: Decimal::ZERO,
            unrealized_pnl: Decimal::ZERO,
            fees: Decimal::ZERO,
            funding: Decimal::ZERO,
            borrow: Decimal::ZERO,
            equity: Decimal::ZERO,
            gross_exposure: Decimal::ZERO,
            net_exposure: Decimal::ZERO,
            locked_margin: Decimal::ZERO,
            free_margin: Decimal::ZERO,
            positions: Vec::new(),
        }
    }

    /// Adds `other` field by field and appends its positions.
    fn absorb(&mut self, calc: Calc, other: &Self) -> Result<(), ProjectionError> {
        self.cash = calc.add(self.cash, other.cash, "total cash")?;
        self.contributions = calc.add(
            self.contributions,
            other.contributions,
            "total contributions",
        )?;
        self.realized_pnl =
            calc.add(self.realized_pnl, other.realized_pnl, "total realized pnl")?;
        self.unrealized_pnl = calc.add(
            self.unrealized_pnl,
            other.unrealized_pnl,
            "total unrealized pnl",
        )?;
        self.fees = calc.add(self.fees, other.fees, "total fees")?;
        self.funding = calc.add(self.funding, other.funding, "total funding")?;
        self.borrow = calc.add(self.borrow, other.borrow, "total borrow")?;
        self.equity = calc.add(self.equity, other.equity, "total equity")?;
        self.gross_exposure = calc.add(
            self.gross_exposure,
            other.gross_exposure,
            "total gross exposure",
        )?;
        self.net_exposure =
            calc.add(self.net_exposure, other.net_exposure, "total net exposure")?;
        self.locked_margin = calc.add(
            self.locked_margin,
            other.locked_margin,
            "total locked margin",
        )?;
        self.free_margin = calc.add(self.free_margin, other.free_margin, "total free margin")?;
        self.positions.extend(other.positions.iter().cloned());
        Ok(())
    }
}

/// The valuation of one open position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionValuation {
    /// Book that holds the position.
    pub book: BookId,
    /// Instrument symbol.
    pub symbol: String,
    /// How the instrument is valued.
    pub kind: ValuationKind,
    /// Signed quantity `Q`.
    pub qty: Qty,
    /// Signed cost basis `B`.
    pub cost_basis: Decimal,
    /// Average entry price `|B| / (|Q| · m)`.
    pub avg_entry: Decimal,
    /// The mark used.
    pub mark: Price,
    /// `Q · mark · m`. For a margined position this is exposure, not a
    /// contribution to equity.
    pub market_value: Decimal,
    /// `Q · mark · m − B`.
    pub unrealized_pnl: Decimal,
    /// `|Q · mark · m| / max_leverage` rounded up to 8 decimal places for a
    /// margined position, zero for a cash-settled one.
    pub locked_margin: Decimal,
    /// Realized `PnL` booked since the position opened.
    pub realized_pnl: Decimal,
    /// Fees charged on fills of this position.
    pub fees_paid: Decimal,
    /// Time of the fill that opened the position.
    pub opened_at: Timestamp,
    /// Time of the last fill.
    pub updated_at: Timestamp,
}

/// The valuation of a whole account: every book, and their field-wise sum.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountValuation {
    /// The field-wise sum of [`AccountValuation::books`].
    pub total: Valuation,
    /// Each book's valuation.
    pub books: BTreeMap<BookId, Valuation>,
}

/// Values one book at the account's marks.
pub(crate) fn value_book(
    calc: Calc,
    specs: &BTreeMap<String, InstrumentSpec>,
    account: &AccountState,
    id: BookId,
    book: &BookState,
) -> Result<Valuation, ProjectionError> {
    let mut valuation = Valuation {
        cash: book.cash,
        contributions: book.contributions,
        realized_pnl: book.realized_pnl,
        fees: book.fees,
        funding: book.funding,
        borrow: book.borrow,
        equity: book.cash,
        ..Valuation::empty(account.currency)
    };
    for (symbol, position) in &book.positions {
        let line = value_position(calc, specs, account, id, symbol, position)?;
        let contribution = match line.kind {
            ValuationKind::CashSettled => line.market_value,
            ValuationKind::Margined => line.unrealized_pnl,
        };
        valuation.equity = calc.add(valuation.equity, contribution, "book equity")?;
        valuation.unrealized_pnl = calc.add(
            valuation.unrealized_pnl,
            line.unrealized_pnl,
            "book unrealized pnl",
        )?;
        valuation.gross_exposure = calc.add(
            valuation.gross_exposure,
            line.market_value.abs(),
            "book gross exposure",
        )?;
        valuation.net_exposure = calc.add(
            valuation.net_exposure,
            line.market_value,
            "book net exposure",
        )?;
        valuation.locked_margin = calc.add(
            valuation.locked_margin,
            line.locked_margin,
            "book locked margin",
        )?;
        valuation.positions.push(line);
    }
    valuation.free_margin = calc.sub(
        valuation.equity,
        valuation.locked_margin,
        "book free margin",
    )?;
    Ok(valuation)
}

/// Values one position at its mark.
fn value_position(
    calc: Calc,
    specs: &BTreeMap<String, InstrumentSpec>,
    account: &AccountState,
    book: BookId,
    symbol: &str,
    position: &PositionState,
) -> Result<PositionValuation, ProjectionError> {
    let spec = specs
        .get(symbol)
        .ok_or_else(|| ProjectionError::UnknownInstrument {
            seq: calc.seq(),
            symbol: symbol.to_owned(),
        })?;
    let mark = account
        .marks
        .get(symbol)
        .ok_or_else(|| ProjectionError::MissingMark {
            seq: calc.seq(),
            symbol: symbol.to_owned(),
        })?
        .price;
    let qty = position.qty.amount();
    let at_mark = calc.mul(qty, mark.amount(), "market value")?;
    let market_value = calc.mul(at_mark, spec.multiplier, "market value")?;
    let unrealized_pnl = calc.sub(market_value, position.cost_basis, "unrealized pnl")?;
    let size = calc.mul(qty.abs(), spec.multiplier, "position size")?;
    let avg_entry = calc.div(position.cost_basis.abs(), size, "average entry price")?;
    let locked_margin = match spec.kind {
        ValuationKind::CashSettled => Decimal::ZERO,
        ValuationKind::Margined => calc
            .div(market_value.abs(), spec.max_leverage, "locked margin")?
            .round_dp_with_strategy(LOCKED_MARGIN_DP, RoundingStrategy::AwayFromZero),
    };
    Ok(PositionValuation {
        book,
        symbol: symbol.to_owned(),
        kind: spec.kind,
        qty: position.qty,
        cost_basis: position.cost_basis,
        avg_entry,
        mark,
        market_value,
        unrealized_pnl,
        locked_margin,
        realized_pnl: position.realized_pnl,
        fees_paid: position.fees_paid,
        opened_at: position.opened_at,
        updated_at: position.updated_at,
    })
}

/// Values every book of an account and sums them.
pub(crate) fn value_account(
    calc: Calc,
    specs: &BTreeMap<String, InstrumentSpec>,
    account: &AccountState,
) -> Result<AccountValuation, ProjectionError> {
    let mut total = Valuation::empty(account.currency);
    let mut books = BTreeMap::new();
    for (id, book) in &account.ledger.books {
        let valuation = value_book(calc, specs, account, *id, book)?;
        total.absorb(calc, &valuation)?;
        books.insert(*id, valuation);
    }
    Ok(AccountValuation { total, books })
}
