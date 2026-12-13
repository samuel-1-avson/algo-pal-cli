//! What the account would hold if its working orders filled (AP-003).
//!
//! The evaluator judges one order against one portfolio. A portfolio of filled
//! positions alone lets any number of orders pass that are each harmless on
//! their own, so the portfolio built here also holds the working orders, at the
//! outcome that is worst for the order being judged:
//!
//! - in its own instrument, every working order on the same side has filled;
//! - in every other instrument, the side that leaves the larger position has;
//! - the cash and the margin that those orders would take are already taken.
//!
//! An order that may only close adds nothing, because the venue stops it at
//! flat (see [`PaperVenue::sync_positions`](crate::PaperVenue::sync_positions)).

use std::collections::BTreeMap;

use ap_core::enums::OrderSide;
use ap_core::ledger::BookId;
use ap_core::money::{Price, Qty};
use ap_core::types::{PortfolioState, Position};
use ap_risk::PAPER_FEE_BPS;
use ap_store::projection::ValuationKind;

use rust_decimal::Decimal;

use super::commit::bot_of;
use super::error::OmsError;
use super::{OmsService, PreviewRequest};

/// The unfilled orders of one book in one instrument on one side.
#[derive(Debug, Clone, Copy, Default)]
struct Working {
    /// Quantity of the orders that may open a position.
    plain: Decimal,
    /// Quantity of the orders that may only close one.
    closing: Decimal,
    /// The highest price a plain order may have to pay, zero without one.
    price: Decimal,
}

/// One book's position in one instrument and the orders working on it.
#[derive(Debug, Clone, Copy, Default)]
struct Line {
    held: Decimal,
    buys: Working,
    sells: Working,
}

impl Line {
    fn on(&self, side: OrderSide) -> &Working {
        if side == OrderSide::Buy {
            &self.buys
        } else {
            &self.sells
        }
    }

    /// How much of the position an order on `side` could close.
    fn closable(&self, side: OrderSide) -> Decimal {
        let against = if side == OrderSide::Buy {
            -self.held
        } else {
            self.held
        };
        against.max(Decimal::ZERO)
    }

    /// The position once every working order on `side` has filled.
    fn after(&self, side: OrderSide) -> Result<Decimal, OmsError> {
        let working = self.on(side);
        let filled = working
            .closing
            .min(self.closable(side))
            .checked_add(working.plain)
            .ok_or(OVERFLOW)?;
        if side == OrderSide::Buy {
            self.held.checked_add(filled)
        } else {
            self.held.checked_sub(filled)
        }
        .ok_or(OVERFLOW)
    }

    /// How much of the plain orders on `side` would open a position instead of
    /// closing one, when the closing orders fill first.
    fn opening(&self, side: OrderSide) -> Result<Decimal, OmsError> {
        let working = self.on(side);
        let closable = self.closable(side);
        closable
            .checked_sub(working.closing.min(closable))
            .and_then(|left| working.plain.checked_sub(left))
            .map(|opening| opening.max(Decimal::ZERO))
            .ok_or(OVERFLOW)
    }

    /// Whether no order is working on this line.
    fn is_idle(&self) -> bool {
        [self.buys, self.sells]
            .iter()
            .all(|working| working.plain.is_zero() && working.closing.is_zero())
    }
}

const OVERFLOW: OmsError = OmsError::Overflow {
    what: "working order exposure",
};

impl OmsService {
    /// Every book's position and working orders, by book and symbol.
    fn working_lines(&self) -> Result<BTreeMap<(BookId, String), Line>, OmsError> {
        let ledger = &self.account_state()?.ledger;
        let mut lines: BTreeMap<(BookId, String), Line> = BTreeMap::new();
        for (book, state) in &ledger.books {
            for (symbol, position) in &state.positions {
                lines.entry((*book, symbol.clone())).or_default().held = position.qty.amount();
            }
        }
        for (order_id, order) in &ledger.orders {
            if !order.phase.is_open() {
                continue;
            }
            let payload = self
                .orders
                .get(order_id)
                .ok_or(OmsError::UnknownOrder { order: *order_id })?;
            let remaining = order
                .qty
                .checked_sub(order.filled_qty)
                .map_err(|_| OVERFLOW)?
                .amount();
            let line = lines.entry((order.book, order.symbol.clone())).or_default();
            let working = if order.side == OrderSide::Buy {
                &mut line.buys
            } else {
                &mut line.sells
            };
            if payload.reduce_only {
                working.closing = working.closing.checked_add(remaining).ok_or(OVERFLOW)?;
            } else {
                working.plain = working.plain.checked_add(remaining).ok_or(OVERFLOW)?;
                let stop = payload.stop_price.unwrap_or(Price::ZERO).amount();
                working.price = working
                    .price
                    .max(payload.requested_price.amount())
                    .max(stop);
            }
        }
        Ok(lines)
    }

    /// The position `request` may count on closing.
    ///
    /// An order flagged reduce-only may name the whole position whatever else is
    /// working, because the venue never lets it do more than close: a stop and a
    /// target can share one position, and a flatten is never refused. An order
    /// without the flag counts every working order on its side as filled first,
    /// so two plain sells cannot both pass as the close of one position.
    pub(super) fn closable_position(&self, request: &PreviewRequest) -> Result<Qty, OmsError> {
        let held = self.book_position(request.book, &request.symbol)?;
        if request.reduce_only {
            return Ok(held);
        }
        match self
            .working_lines()?
            .get(&(request.book, request.symbol.clone()))
        {
            Some(line) => Qty::new(line.after(request.side)?).map_err(|_| OVERFLOW),
            None => Ok(held),
        }
    }

    /// Whether `request` can only close: it is flagged, or all of it fits into
    /// the position it may count on. Such an order skips the exposure checks, so
    /// the venue has to hold it to that.
    pub(super) fn only_closes(&self, request: &PreviewRequest) -> Result<bool, OmsError> {
        Ok(request.reduce_only
            || super::risk_bridge::reduces(
                self.closable_position(request)?,
                request.side,
                request.qty,
            ))
    }

    /// The portfolio to judge `request` against, and a second one when working
    /// orders on other instruments point both ways.
    ///
    /// The first has the largest position every other instrument could reach,
    /// which is the worst case for gross exposure. The second has the position
    /// each would reach on the order's own side, which is the worst case for net
    /// exposure. An order must pass both.
    pub(super) fn worst_cases(
        &self,
        portfolio: &PortfolioState,
        request: &PreviewRequest,
    ) -> Result<(PortfolioState, Option<PortfolioState>), OmsError> {
        let lines = self.working_lines()?;
        if lines.values().all(Line::is_idle) {
            return Ok((portfolio.clone(), None));
        }
        let mut reserved = portfolio.clone();
        reserved.positions = Vec::with_capacity(lines.len());
        for ((_, symbol), line) in &lines {
            self.reserve(&mut reserved, symbol, line)?;
        }
        let mut largest = reserved.clone();
        let mut same_side = reserved;
        let opposite = if request.side == OrderSide::Buy {
            OrderSide::Sell
        } else {
            OrderSide::Buy
        };
        let mut differ = false;
        for ((book, symbol), line) in &lines {
            let toward = line.after(request.side)?;
            let away = line.after(opposite)?;
            let large = if *symbol == request.symbol || toward.abs() >= away.abs() {
                toward
            } else {
                away
            };
            differ |= large != toward;
            for (view, qty) in [(&mut largest, large), (&mut same_side, toward)] {
                if !qty.is_zero() {
                    view.positions
                        .push(self.row(portfolio, *book, symbol, line, qty)?);
                }
            }
        }
        Ok((largest, differ.then_some(same_side)))
    }

    /// Takes the cash and the margin that the opening part of `line`'s working
    /// orders needs out of `portfolio`.
    fn reserve(
        &self,
        portfolio: &mut PortfolioState,
        symbol: &str,
        line: &Line,
    ) -> Result<(), OmsError> {
        for side in [OrderSide::Buy, OrderSide::Sell] {
            let opening = line.opening(side)?;
            if opening.is_zero() {
                continue;
            }
            let spec =
                self.projection
                    .specs()
                    .get(symbol)
                    .ok_or_else(|| OmsError::UnknownInstrument {
                        symbol: symbol.to_owned(),
                    })?;
            let value = opening
                .checked_mul(line.on(side).price)
                .and_then(|value| value.checked_mul(spec.multiplier))
                .ok_or(OVERFLOW)?;
            let mut cash = value
                .checked_mul(Decimal::new(i64::from(PAPER_FEE_BPS), 4))
                .ok_or(OVERFLOW)?;
            if spec.kind == ValuationKind::Margined {
                portfolio.locked_margin_usd = value
                    .checked_div(spec.max_leverage)
                    .and_then(|margin| margin.checked_add(portfolio.locked_margin_usd))
                    .ok_or(OVERFLOW)?;
            } else if side == OrderSide::Buy {
                cash = cash.checked_add(value).ok_or(OVERFLOW)?;
            }
            portfolio.cash_balance_usd = portfolio
                .cash_balance_usd
                .checked_sub(cash)
                .ok_or(OVERFLOW)?;
        }
        Ok(())
    }

    /// One position row with `qty` in place of what `book` holds.
    ///
    /// The evaluator reads the quantity, the mark and the average entry. An
    /// existing row keeps its average; a row that only working orders would
    /// create enters at their price.
    fn row(
        &self,
        portfolio: &PortfolioState,
        book: BookId,
        symbol: &str,
        line: &Line,
        qty: Decimal,
    ) -> Result<Position, OmsError> {
        let qty = Qty::new(qty).map_err(|_| OVERFLOW)?;
        let bot_id = bot_of(book);
        if let Some(held) = portfolio
            .positions
            .iter()
            .find(|row| row.symbol == symbol && row.bot_id == bot_id)
        {
            return Ok(Position {
                qty,
                ..held.clone()
            });
        }
        let entry = Price::new(line.buys.price.max(line.sells.price)).map_err(|_| OVERFLOW)?;
        Ok(Position {
            symbol: symbol.to_owned(),
            qty,
            avg_entry_price: entry,
            mark_price: self.mark_price(symbol).unwrap_or(entry),
            market_value_usd: Decimal::ZERO,
            unrealized_pnl_usd: Decimal::ZERO,
            unrealized_pnl_pct: 0.0,
            realized_pnl_usd: Decimal::ZERO,
            fees_paid_usd: Decimal::ZERO,
            stop_loss_price: None,
            take_profit_price: None,
            bot_id,
            opened_at: portfolio.updated_at,
            updated_at: portfolio.updated_at,
        })
    }
}
