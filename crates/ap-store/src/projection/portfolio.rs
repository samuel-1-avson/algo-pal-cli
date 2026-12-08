//! The bridge to risk: [`ap_core::types::PortfolioState`] from the valuation
//! (D-038 (5)).

use std::collections::BTreeMap;

use ap_core::enums::OperationalMode;
use ap_core::ledger::BookId;
use ap_core::money::{MAX_PRICE_SCALE, Price};
use ap_core::types::{PortfolioState, Position};
use ap_core::{AccountId, BotId};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};

use super::accounting::Calc;
use super::error::ProjectionError;
use super::spec::InstrumentSpec;
use super::state::{AccountState, OrderPhase};
use super::valuation::{PositionValuation, value_account};

/// Builds the account's [`PortfolioState`]; see
/// [`Projection::to_portfolio_state`](super::Projection::to_portfolio_state).
pub(crate) fn portfolio_state(
    calc: Calc,
    specs: &BTreeMap<String, InstrumentSpec>,
    id: &AccountId,
    account: &AccountState,
) -> Result<PortfolioState, ProjectionError> {
    let ledger = &account.ledger;
    let day = ledger.day.as_ref().ok_or(ProjectionError::NoTradingDay {
        seq: calc.seq(),
        account: *id,
    })?;
    let valuation = value_account(calc, specs, account)?;
    let total = &valuation.total;
    let equity = total.equity;
    let peak = ledger.peak_equity.map_or(equity, |peak| peak.max(equity));
    let drawdown = calc.sub(peak, equity, "drawdown")?;
    let daily_pnl = calc.sub(equity, day.start_of_day_equity, "daily pnl")?;
    let positions = total
        .positions
        .iter()
        .map(|line| position(calc, line))
        .collect::<Result<Vec<_>, _>>()?;
    let open_orders = ledger
        .orders
        .values()
        .filter(|order| order.phase.is_open())
        .count();
    let filled_orders = ledger
        .orders
        .values()
        .filter(|order| order.phase == OrderPhase::Filled)
        .count();
    Ok(PortfolioState {
        mode: OperationalMode::Paper,
        starting_capital_usd: ledger.starting_cash,
        net_deposits_usd: calc.sub(ledger.deposits, ledger.withdrawals, "net deposits")?,
        cash_balance_usd: total.cash,
        locked_margin_usd: total.locked_margin,
        equity_usd: equity,
        realized_pnl_usd: total.realized_pnl,
        unrealized_pnl_usd: total.unrealized_pnl,
        total_fees_usd: total.fees,
        peak_equity_usd: peak,
        drawdown_pct: percent(calc, "drawdown_pct", drawdown, peak)?,
        daily_start_equity_usd: day.start_of_day_equity,
        daily_pnl_pct: percent(calc, "daily_pnl_pct", daily_pnl, day.start_of_day_equity)?,
        leverage: ratio(calc, "leverage", total.gross_exposure, equity)?,
        positions,
        equity_history: Vec::new(),
        attribution: Vec::new(),
        open_orders_count: count(calc, "open_orders_count", open_orders)?,
        filled_orders_count: count(calc, "filled_orders_count", filled_orders)?,
        updated_at: account.last_at,
    })
}

/// One [`Position`] row from a position valuation.
fn position(calc: Calc, line: &PositionValuation) -> Result<Position, ProjectionError> {
    let avg_entry = line
        .avg_entry
        .round_dp_with_strategy(MAX_PRICE_SCALE, RoundingStrategy::MidpointNearestEven);
    let avg_entry_price =
        Price::new(avg_entry).map_err(|_| calc.overflow("position average entry price"))?;
    let unrealized_pnl_pct = if line.cost_basis.is_zero() {
        0.0
    } else {
        let scaled = calc.mul(
            line.unrealized_pnl,
            Decimal::ONE_HUNDRED,
            "unrealized pnl pct",
        )?;
        let pct = calc.div(scaled, line.cost_basis.abs(), "unrealized pnl pct")?;
        to_f64(calc, "unrealized pnl pct", pct)?
    };
    Ok(Position {
        symbol: line.symbol.clone(),
        qty: line.qty,
        avg_entry_price,
        mark_price: line.mark,
        market_value_usd: line.market_value,
        unrealized_pnl_usd: line.unrealized_pnl,
        unrealized_pnl_pct,
        realized_pnl_usd: line.realized_pnl,
        fees_paid_usd: line.fees_paid,
        stop_loss_price: None,
        take_profit_price: None,
        bot_id: book_bot(line.book),
        opened_at: line.opened_at,
        updated_at: line.updated_at,
    })
}

/// The bot that owns `book`, or `None` for the manual book.
fn book_bot(book: BookId) -> Option<BotId> {
    if let BookId::Bot(bot) = book {
        Some(bot)
    } else {
        None
    }
}

/// `numerator / denominator` as an `f64` display ratio. A zero or negative
/// denominator has no meaningful ratio and is an error, never a guess.
fn ratio(
    calc: Calc,
    what: &'static str,
    numerator: Decimal,
    denominator: Decimal,
) -> Result<f64, ProjectionError> {
    if denominator <= Decimal::ZERO {
        return Err(ProjectionError::UndefinedRatio {
            seq: calc.seq(),
            what,
            denominator,
        });
    }
    let value = calc.div(numerator, denominator, what)?;
    to_f64(calc, what, value)
}

/// `numerator / denominator × 100` as an `f64`, with the rules of [`ratio`].
fn percent(
    calc: Calc,
    what: &'static str,
    numerator: Decimal,
    denominator: Decimal,
) -> Result<f64, ProjectionError> {
    let scaled = calc.mul(numerator, Decimal::ONE_HUNDRED, what)?;
    ratio(calc, what, scaled, denominator)
}

/// Converts an exact display ratio to `f64`.
fn to_f64(calc: Calc, what: &'static str, value: Decimal) -> Result<f64, ProjectionError> {
    value.to_f64().ok_or_else(|| calc.overflow(what))
}

/// A count as the `u32` that [`PortfolioState`] stores.
fn count(calc: Calc, what: &'static str, value: usize) -> Result<u32, ProjectionError> {
    u32::try_from(value).map_err(|_| calc.overflow(what))
}
