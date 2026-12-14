//! The market the paper venue trades against when nobody published depth.
//!
//! A mark says where the market is, not what it costs to trade there. An
//! operator's `mark set`, and a feed that sends prices without a book, leave the
//! venue with exactly that. Filling at the mark would make every paper result
//! better than the real one, so the venue assumes a price that is worse by a
//! stated amount (AP-016):
//!
//! - a buy pays [`ASSUMED_SLIPPAGE_BPS`] above the mark, rounded **up** to a
//!   tick, and a sell receives that much less, rounded **down**;
//! - the depth at that price is [`ASSUMED_DEPTH`] units, enough for any order the
//!   default risk limits allow, because the real depth is unknown.
//!
//! The rate is the reference's `PAPER_SLIPPAGE_BPS`. It is one number for every
//! instrument and every size: an assumption for when there is nothing better, and
//! never used while a venue publishes its book.

use ap_core::enums::OrderSide;
use ap_core::money::{MAX_PRICE_SCALE, Price, Qty};
use ap_core::types::Instrument;
use jiff::Timestamp;
use rust_decimal::{Decimal, RoundingStrategy};

use crate::venue::{L2Book, Level};

/// How much worse than the mark an order trades when the depth is unknown, in
/// basis points a side.
pub const ASSUMED_SLIPPAGE_BPS: i64 = 3;

/// How many units are assumed to be there at that price.
pub const ASSUMED_DEPTH: i64 = 1_000_000;

/// A one-level book around `mark` for an instrument whose depth is unknown.
///
/// A side whose price cannot be represented, or would not be positive, is left
/// empty: an order on it finds no liquidity instead of an invented price.
#[must_use]
pub fn assumed_book(instrument: &Instrument, mark: Price, at: Timestamp) -> L2Book {
    let slippage = mark
        .amount()
        .checked_mul(Decimal::new(ASSUMED_SLIPPAGE_BPS, 4));
    let depth = Qty::new(Decimal::from(ASSUMED_DEPTH)).ok();
    // The side a level belongs to decides which way it rounds: an ask up, a bid
    // down. Both are away from the mark.
    let levels = |owner: OrderSide, price: Option<Decimal>| -> Vec<Level> {
        price
            .map(|price| {
                price.round_dp_with_strategy(MAX_PRICE_SCALE, RoundingStrategy::MidpointNearestEven)
            })
            .and_then(|price| Price::new(price).ok())
            .and_then(|price| instrument.passive_tick(owner, price))
            .zip(depth)
            .map(|(price, qty)| Level { price, qty })
            .into_iter()
            .collect()
    };
    let moved = |apply: fn(Decimal, Decimal) -> Option<Decimal>| {
        slippage.and_then(|slippage| apply(mark.amount(), slippage))
    };
    L2Book {
        symbol: instrument.symbol.clone(),
        bids: levels(OrderSide::Buy, moved(Decimal::checked_sub)),
        asks: levels(OrderSide::Sell, moved(Decimal::checked_add)),
        at,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use ap_core::instruments::InstrumentRegistry;

    use super::*;

    #[test]
    fn every_instrument_gets_an_uncrossed_book_on_its_ticks() {
        for instrument in &InstrumentRegistry::load().unwrap() {
            for ticks in [10_u32, 1_234, 987_654] {
                let mark = instrument.tick_size.amount() * Decimal::from(ticks);
                let mark = Price::new(mark).unwrap();
                let book = assumed_book(instrument, mark, Timestamp::UNIX_EPOCH);
                let [bid] = book.bids[..] else {
                    panic!("{}: no bid at {mark}", instrument.symbol);
                };
                let [ask] = book.asks[..] else {
                    panic!("{}: no ask at {mark}", instrument.symbol);
                };
                assert!(
                    bid.price < mark && mark < ask.price,
                    "{}: {} / {mark} / {}",
                    instrument.symbol,
                    bid.price,
                    ask.price
                );
                assert!(instrument.is_on_tick(bid.price) && instrument.is_on_tick(ask.price));
                // Never less than the stated rate.
                let rate = |price: Price| {
                    (price.amount() - mark.amount()).abs() * Decimal::from(10_000) / mark.amount()
                };
                assert!(rate(bid.price) >= Decimal::from(ASSUMED_SLIPPAGE_BPS));
                assert!(rate(ask.price) >= Decimal::from(ASSUMED_SLIPPAGE_BPS));
            }
        }
    }

    #[test]
    fn a_mark_of_one_tick_has_no_bid_below_it() {
        let registry = InstrumentRegistry::load().unwrap();
        let instrument = registry.get("BTC/USD").unwrap();
        let book = assumed_book(instrument, instrument.tick_size, Timestamp::UNIX_EPOCH);
        assert!(book.bids.is_empty(), "{book:?}");
        assert_eq!(book.asks.len(), 1);
    }
}
