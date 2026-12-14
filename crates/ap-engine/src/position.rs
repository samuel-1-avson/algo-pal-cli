//! What a bot holds, how much it buys, and where its stop goes (AP-014).
//!
//! The rules are the backtester's (`ap_backtest::run_historical_backtest`),
//! because a backtest is what justifies running a bot, and paper results that
//! follow other rules cannot confirm or refute it:
//!
//! - a bot enters only when it holds nothing, and an exit sells all it holds;
//! - the stop sits `stop_atr_mult` times the 14-bar ATR of the signal bar away
//!   from the entry price, and never closer than 0.5% of it;
//! - a bot sized by risk buys the quantity that loses `risk_pct` percent of its
//!   capital at that stop, and never spends more than 95% of its capital;
//! - its capital is what it was given plus what it has made and lost since.
//!
//! The ATR is an indicator and starts as an `f64`. It becomes a decimal once,
//! when the bar is evaluated ([`decimal_atr`]); every price and quantity after
//! that is exact.

use ap_core::enums::{OrderSide, OrderType};
use ap_core::ledger::BookId;
use ap_core::money::{MAX_PRICE_SCALE, Price, Qty};
use ap_core::types::Instrument;
use ap_oms::{FeeSchedule, Liquidity, OmsService};
use jiff::Timestamp;
use rust_decimal::prelude::FromPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};

use crate::bot::{BotSize, BotSpec};

/// Digits kept of an ATR; finer than any tick.
const ATR_SCALE: u32 = 10;

/// A bot's open position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Held {
    /// Signed quantity, never zero.
    pub(crate) qty: Decimal,
    /// Average entry price.
    pub(crate) entry: Decimal,
    /// When the position last changed.
    pub(crate) changed_at: Timestamp,
}

impl Held {
    /// The side that closes the position.
    pub(crate) fn exit_side(&self) -> OrderSide {
        if self.qty > Decimal::ZERO {
            OrderSide::Sell
        } else {
            OrderSide::Buy
        }
    }
}

/// What `spec`'s bot holds, or `None` when it is flat.
pub(crate) fn held(oms: &OmsService, spec: &BotSpec) -> Option<Held> {
    let position = oms
        .projection()
        .account(oms.account())?
        .ledger
        .books
        .get(&BookId::Bot(spec.id))?
        .positions
        .get(&spec.symbol)?;
    let multiplier = oms.projection().specs().get(&spec.symbol)?.multiplier;
    let qty = position.qty.amount();
    Some(Held {
        qty,
        entry: position
            .cost_basis
            .checked_div(qty.checked_mul(multiplier)?)?
            .abs(),
        changed_at: position.updated_at,
    })
}

/// What the bot's book has made or lost, once it is flat: realized profit less
/// fees, funding and borrow. Its own money never was in the book, so the cash is
/// the result.
pub(crate) fn earned(oms: &OmsService, spec: &BotSpec) -> Decimal {
    oms.projection()
        .account(oms.account())
        .and_then(|account| account.ledger.books.get(&BookId::Bot(spec.id)))
        .and_then(|book| book.cash.checked_sub(book.contributions))
        .unwrap_or(Decimal::ZERO)
}

/// Whether an order that could open a position is still working for the bot,
/// other than the one named `except`.
pub(crate) fn is_entering(oms: &OmsService, spec: &BotSpec, except: &str) -> bool {
    working(oms, spec).any(|(order, _)| !order.reduce_only && order.client_order_id != except)
}

/// How much of the position the bot's working stops on `side` would close.
pub(crate) fn stopped(oms: &OmsService, spec: &BotSpec, side: OrderSide) -> Decimal {
    working(oms, spec)
        .filter(|(order, _)| order.order_type == OrderType::StopLoss && order.side == side)
        .fold(Decimal::ZERO, |sum, (_, remaining)| {
            sum.checked_add(remaining).unwrap_or(sum)
        })
}

/// The bot's working orders with what is left of each. An order whose cancel is
/// already on its way protects nothing.
fn working<'a>(
    oms: &'a OmsService,
    spec: &'a BotSpec,
) -> impl Iterator<Item = (&'a ap_core::types::Order, Decimal)> {
    oms.projection()
        .account(oms.account())
        .into_iter()
        .flat_map(|account| account.ledger.orders.iter())
        .filter(|(_, state)| {
            state.book == BookId::Bot(spec.id)
                && state.symbol == spec.symbol
                && state.phase.is_open()
                && !state.cancel_requested
        })
        .filter_map(|(id, state)| {
            let left = state.qty.checked_sub(state.filled_qty).ok()?;
            Some((oms.order(*id)?, left.amount()))
        })
}

/// An ATR as a decimal, or `None` before there is one.
pub(crate) fn decimal_atr(atr: Option<f64>) -> Option<Decimal> {
    atr.and_then(Decimal::from_f64)
        .map(|atr| atr.round_dp(ATR_SCALE))
        .filter(|atr| *atr > Decimal::ZERO)
}

/// How far the stop sits from `price`. Without an ATR the backtester assumes one
/// of 1.5% of the price.
pub(crate) fn stop_distance(
    price: Decimal,
    atr: Option<Decimal>,
    multiple: Decimal,
) -> Option<Decimal> {
    let atr = match atr {
        Some(atr) => atr,
        None => price.checked_mul(Decimal::new(15, 3))?,
    };
    let least = price.checked_mul(Decimal::new(5, 3))?;
    Some(atr.checked_mul(multiple)?.max(least))
}

/// The trigger of the stop that protects `held`, on the tick nearer to the entry
/// so that rounding never widens the loss.
pub(crate) fn stop_trigger(
    instrument: &Instrument,
    held: &Held,
    atr: Option<Decimal>,
    multiple: Decimal,
) -> Option<Price> {
    let distance = stop_distance(held.entry, atr, multiple)?;
    let side = held.exit_side();
    let trigger = if side == OrderSide::Sell {
        held.entry.checked_sub(distance)?
    } else {
        held.entry.checked_add(distance)?
    };
    let trigger =
        trigger.round_dp_with_strategy(MAX_PRICE_SCALE, RoundingStrategy::MidpointNearestEven);
    instrument.passive_tick(side, Price::new(trigger).ok()?)
}

/// How much the bot buys at about `price`, in whole lots, or `None` when its
/// size comes to less than one lot or its capital is gone.
pub(crate) fn entry_qty(
    instrument: &Instrument,
    spec: &BotSpec,
    earned: Decimal,
    price: Price,
    atr: Option<Decimal>,
) -> Option<Qty> {
    let (capital_usd, risk_pct) = match spec.size {
        BotSize::Fixed { qty } => return Some(qty),
        BotSize::Risk {
            capital_usd,
            risk_pct,
        } => (capital_usd, risk_pct),
    };
    let price = price.amount();
    let capital = capital_usd.checked_add(earned)?;
    let at_risk = capital
        .checked_mul(risk_pct)?
        .checked_div(Decimal::ONE_HUNDRED)?
        .checked_div(stop_distance(price, atr, spec.stop_atr_mult)?)?;
    let fee = Decimal::new(i64::from(FeeSchedule::DEFAULT.bps(Liquidity::Taker)), 4);
    let affordable = capital
        .checked_mul(Decimal::new(95, 2))?
        .checked_div(price.checked_mul(Decimal::ONE.checked_add(fee)?)?)?;
    let qty = at_risk.min(affordable);
    let lot = instrument.lot_size.amount();
    // A quotient has 28 digits, and a `Qty` refuses more than 18 even when they are
    // zeros, as they are after rounding down to whole lots.
    let qty = qty.checked_sub(qty.checked_rem(lot)?)?.normalize();
    Qty::new(qty).ok().filter(Qty::is_positive)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::str::FromStr;

    use ap_core::BotId;
    use ap_core::enums::Timeframe;
    use ap_core::instruments::InstrumentRegistry;
    use ap_strategy::StrategyId;

    use super::*;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn btc() -> Instrument {
        let registry = InstrumentRegistry::load().unwrap();
        registry.get("BTC/USD").unwrap().clone()
    }

    fn spec(size: BotSize) -> BotSpec {
        let mut spec = BotSpec::new(
            BotId::from_parts(1, 1).unwrap(),
            "sizing",
            "BTC/USD",
            Timeframe::H1,
            StrategyId::from_str("ema_crossover").unwrap(),
            "0.01".parse().unwrap(),
        );
        spec.size = size;
        spec
    }

    fn by_risk(capital: &str) -> BotSpec {
        spec(BotSize::Risk {
            capital_usd: dec(capital),
            risk_pct: dec("1"),
        })
    }

    fn size(spec: &BotSpec, earned: &str, atr: Option<&str>) -> Option<Decimal> {
        entry_qty(
            &btc(),
            spec,
            dec(earned),
            "50000".parse().unwrap(),
            atr.map(dec),
        )
        .map(Qty::amount)
    }

    #[test]
    fn a_stop_out_costs_the_stated_share_of_the_capital() {
        // 1% of 10,000 is 100; the stop is 2 x 1,000 away, so 0.05.
        let spec = by_risk("10000");
        assert_eq!(size(&spec, "0", Some("1000")), Some(dec("0.05")));
        // What the bot has lost no longer counts as capital.
        assert_eq!(size(&spec, "-2000", Some("1000")), Some(dec("0.04")));
        assert_eq!(size(&spec, "-10000", Some("1000")), None, "nothing left");
    }

    #[test]
    fn a_tight_stop_never_buys_more_than_the_capital_affords() {
        // The least distance is 0.5% of 50,000, or 250: 100 / 250 is 0.4 BTC,
        // worth 20,000. 95% of 10,000 buys 0.1899 after the fee.
        let qty = size(&by_risk("10000"), "0", Some("1")).unwrap();
        assert!(qty > dec("0.189") && qty < dec("0.19"), "{qty}");
        let lot = btc().lot_size.amount();
        assert_eq!(qty % lot, Decimal::ZERO, "whole lots");
    }

    #[test]
    fn a_fixed_size_does_not_depend_on_the_market() {
        let spec = spec(BotSize::Fixed {
            qty: "0.01".parse().unwrap(),
        });
        assert_eq!(size(&spec, "-5000", None), Some(dec("0.01")));
    }

    #[test]
    fn the_stop_sits_on_the_losing_side_and_never_too_close() {
        let trigger = |qty: &str, atr: Option<&str>| {
            let held = Held {
                qty: dec(qty),
                entry: dec("50000"),
                changed_at: Timestamp::UNIX_EPOCH,
            };
            stop_trigger(&btc(), &held, atr.map(dec), dec("2"))
                .unwrap()
                .amount()
        };
        assert_eq!(trigger("0.1", Some("400")), dec("49200"));
        assert_eq!(trigger("-0.1", Some("400")), dec("50800"), "a short");
        assert_eq!(trigger("0.1", Some("1")), dec("49750"), "at least 0.5%");
        assert_eq!(
            trigger("0.1", None),
            dec("48500"),
            "2 x 1.5% without an ATR"
        );
    }

    #[test]
    fn an_atr_that_is_not_a_distance_is_no_atr() {
        assert_eq!(decimal_atr(Some(12.5)), Some(dec("12.5")));
        for atr in [None, Some(f64::NAN), Some(f64::INFINITY), Some(0.0)] {
            assert_eq!(decimal_atr(atr), None, "{atr:?}");
        }
    }
}
