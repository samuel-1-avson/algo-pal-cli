//! How far a paper run is from a backtest of the same bars.
//!
//! Phase 5 ends with this comparison: the results of a recorded week may differ by
//! no more than the cost model allows. [`round_trips`] turns a bot's fills into
//! trades, [`compare`] pairs them with the trades of
//! [`run_backtest_under`](crate::run_backtest_under), and [`Divergence`] holds the
//! answer.
//!
//! # The tolerance
//!
//! A backtest does not know what a trade will cost; it assumes a fee and a
//! slippage. The two results agree as far as the model can tell when they are no
//! further apart than the costs the backtest charged. A larger difference has to
//! come from something else: other trades, other prices or other sizes.
//!
//! Trades that only one side made count in full, because they are part of the
//! difference. A trade that is still open on either side is left out, because
//! neither result is final.
//!
//! Fills are added up as exact decimals. The comparison itself is research and
//! uses `f64`, like the backtest it compares with.

use std::collections::BTreeSet;

use ap_core::OrderId;
use ap_core::enums::OrderSide;
use ap_core::types::Fill;
use jiff::Timestamp;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;

use crate::model::{BacktestTrade, ExitReason};

/// One trade from flat to flat, in the terms a paper run and a backtest share.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundTrip {
    /// Open time of the bar the position was opened in.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub entry_time: Timestamp,
    /// How it ended, or `None` while the position is open.
    pub exit: Option<Exit>,
    /// Quantity bought.
    pub qty: f64,
    /// Average entry price.
    pub entry_price: f64,
}

/// The end of a [`RoundTrip`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exit {
    /// Open time of the bar the position was closed in.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub time: Timestamp,
    /// Average exit price.
    pub price: f64,
    /// Whether a stop closed it, and not a signal.
    pub stopped: bool,
    /// Profit after fees.
    pub net_pnl: f64,
}

impl From<&BacktestTrade> for RoundTrip {
    fn from(trade: &BacktestTrade) -> Self {
        Self {
            entry_time: trade.entry_time,
            exit: (trade.exit_reason != ExitReason::EndOfData).then(|| Exit {
                time: trade.exit_time,
                price: trade.exit_price,
                stopped: trade.exit_reason == ExitReason::StopLoss,
                net_pnl: trade.net_pnl,
            }),
            qty: trade.qty,
            entry_price: trade.entry_price,
        }
    }
}

impl RoundTrip {
    /// Whether the two were in the market at the same time.
    fn overlaps(&self, other: &Self) -> bool {
        let ends_after =
            |one: &Self, start: Timestamp| one.exit.as_ref().is_none_or(|exit| exit.time > start);
        self.entry_time == other.entry_time
            || (ends_after(self, other.entry_time) && ends_after(other, self.entry_time))
    }
}

/// What one side of a position adds up to.
#[derive(Debug, Default, Clone, Copy)]
struct Leg {
    qty: Decimal,
    notional: Decimal,
}

impl Leg {
    fn add(&mut self, fill: &Fill) {
        self.qty += fill.qty.amount();
        self.notional += fill.qty.amount() * fill.fill_price.amount();
    }

    fn price(&self) -> f64 {
        number(self.notional.checked_div(self.qty).unwrap_or_default())
    }
}

/// Pairs one book's fills in one instrument, in the order they happened, into
/// trades.
///
/// A trade starts with the first fill from flat and ends with the fill that brings
/// the position back to zero, however many fills that takes. `stops` names the
/// orders that were stops, and `bar_open` gives the open time of the bar an instant
/// falls in.
#[must_use]
pub fn round_trips(
    fills: &[Fill],
    multiplier: Decimal,
    stops: &BTreeSet<OrderId>,
    bar_open: impl Fn(Timestamp) -> Timestamp,
) -> Vec<RoundTrip> {
    let mut trades = Vec::new();
    let mut start: Option<(Timestamp, OrderSide)> = None;
    let (mut entry, mut exit, mut fees) = (Leg::default(), Leg::default(), Decimal::ZERO);
    for fill in fills {
        let (entry_time, side) = *start.get_or_insert((bar_open(fill.filled_at), fill.side));
        fees += fill.fee_usd;
        if fill.side == side {
            entry.add(fill);
            continue;
        }
        exit.add(fill);
        if exit.qty < entry.qty {
            continue;
        }
        let gained = if side == OrderSide::Buy {
            exit.notional - entry.notional
        } else {
            entry.notional - exit.notional
        };
        trades.push(RoundTrip {
            entry_time,
            exit: Some(Exit {
                time: bar_open(fill.filled_at),
                price: exit.price(),
                stopped: stops.contains(&fill.order_id),
                net_pnl: number(gained * multiplier - fees),
            }),
            qty: number(entry.qty),
            entry_price: entry.price(),
        });
        start = None;
        (entry, exit, fees) = (Leg::default(), Leg::default(), Decimal::ZERO);
    }
    if let Some((entry_time, _)) = start {
        trades.push(RoundTrip {
            entry_time,
            exit: None,
            qty: number(entry.qty),
            entry_price: entry.price(),
        });
    }
    trades
}

/// A decimal as the number the comparison works with.
fn number(value: Decimal) -> f64 {
    value.to_f64().unwrap_or(f64::NAN)
}

/// How a paper trade and a backtest trade relate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Agreement {
    /// Opened and closed in the same bars, and for the same reason.
    Same,
    /// In the market at the same time, but opened or closed in another bar or for
    /// another reason.
    Different,
    /// The backtest did not make this trade.
    PaperOnly,
    /// The paper run did not make this trade.
    BacktestOnly,
}

/// A paper trade with its counterpart in the backtest; at least one is there.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pair {
    /// What the bot did.
    pub paper: Option<RoundTrip>,
    /// What the backtest did.
    pub backtest: Option<RoundTrip>,
    /// How they relate.
    pub agreement: Agreement,
}

impl Pair {
    fn new(paper: Option<RoundTrip>, backtest: Option<RoundTrip>) -> Self {
        let agreement = match (&paper, &backtest) {
            (Some(paper), Some(backtest)) => {
                let end =
                    |trade: &RoundTrip| trade.exit.as_ref().map(|exit| (exit.time, exit.stopped));
                if paper.entry_time == backtest.entry_time && end(paper) == end(backtest) {
                    Agreement::Same
                } else {
                    Agreement::Different
                }
            }
            (_, None) => Agreement::PaperOnly,
            (None, Some(_)) => Agreement::BacktestOnly,
        };
        Self {
            paper,
            backtest,
            agreement,
        }
    }

    /// Whether a position of this pair is still open, so that its result is not
    /// final.
    #[must_use]
    pub fn is_open(&self) -> bool {
        [&self.paper, &self.backtest]
            .into_iter()
            .flatten()
            .any(|trade| trade.exit.is_none())
    }

    /// The largest difference between the two sides' prices, in basis points of
    /// the backtest's, or `None` when there is only one side.
    #[must_use]
    pub fn price_gap_bps(&self) -> Option<f64> {
        let (paper, backtest) = (self.paper.as_ref()?, self.backtest.as_ref()?);
        let apart = |paper: f64, backtest: f64| ((paper - backtest) / backtest).abs() * 10_000.0;
        let entry = apart(paper.entry_price, backtest.entry_price);
        Some(match (&paper.exit, &backtest.exit) {
            (Some(paper), Some(backtest)) => entry.max(apart(paper.price, backtest.price)),
            _ => entry,
        })
    }
}

/// The comparison of one bot's paper trades with its backtest.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Divergence {
    /// Every trade of either side, oldest first.
    pub pairs: Vec<Pair>,
    /// What the paper run made, after fees.
    pub paper_net: f64,
    /// What the backtest made, after fees and slippage.
    pub backtest_net: f64,
    /// Fees and slippage the backtest charged: how far apart the two may be.
    pub modelled_costs: f64,
}

impl Divergence {
    /// How many pairs relate like `agreement`, leaving out open ones.
    #[must_use]
    pub fn count(&self, agreement: Agreement) -> usize {
        self.closed()
            .filter(|pair| pair.agreement == agreement)
            .count()
    }

    /// The pairs whose result is final.
    pub fn closed(&self) -> impl Iterator<Item = &Pair> {
        self.pairs.iter().filter(|pair| !pair.is_open())
    }

    /// How much more the paper run made than the backtest.
    #[must_use]
    pub fn difference(&self) -> f64 {
        self.paper_net - self.backtest_net
    }

    /// Whether the cost model can account for the difference.
    #[must_use]
    pub fn is_within_costs(&self) -> bool {
        self.difference().abs() <= self.modelled_costs
    }
}

/// Compares what a bot did with what a backtest of the same bars did.
///
/// Both lists are oldest first, and neither holds two positions at once. Trades are
/// paired when they entered in the same bar or were in the market together.
#[must_use]
pub fn compare(paper: &[RoundTrip], backtest: &[BacktestTrade]) -> Divergence {
    let mut paper = paper.iter().cloned().peekable();
    let mut modelled = backtest
        .iter()
        .map(|trade| (RoundTrip::from(trade), trade.fees + trade.slippage_cost))
        .peekable();
    let mut result = Divergence {
        pairs: Vec::new(),
        paper_net: 0.0,
        backtest_net: 0.0,
        modelled_costs: 0.0,
    };
    loop {
        let (take_paper, take_backtest) = match (paper.peek(), modelled.peek()) {
            (None, None) => break,
            (Some(_), None) => (true, false),
            (None, Some(_)) => (false, true),
            (Some(live), Some((tested, _))) if live.overlaps(tested) => (true, true),
            (Some(live), Some((tested, _))) => {
                let paper_first = live.entry_time < tested.entry_time;
                (paper_first, !paper_first)
            }
        };
        let live = if take_paper { paper.next() } else { None };
        let tested = if take_backtest { modelled.next() } else { None };
        let (tested, costs) = tested.unzip();
        let pair = Pair::new(live, tested);
        if !pair.is_open() {
            let net = |trade: &Option<RoundTrip>| {
                trade
                    .as_ref()
                    .and_then(|trade| trade.exit.as_ref())
                    .map_or(0.0, |exit| exit.net_pnl)
            };
            result.paper_net += net(&pair.paper);
            result.backtest_net += net(&pair.backtest);
            result.modelled_costs += costs.unwrap_or(0.0);
        }
        result.pairs.push(pair);
    }
    result
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::float_cmp)]
mod tests {
    use ap_core::enums::ProviderId;
    use ap_core::{BotId, FillId};

    use super::*;
    use crate::model::TradeSide;

    const MINUTE: i64 = 60_000;

    fn at(minute: i64) -> Timestamp {
        Timestamp::from_millisecond(1_797_000_000_000 + minute * MINUTE).unwrap()
    }

    /// A backtest trade of one unit that cost 2 in fees and 1 in slippage.
    fn tested(entry: i64, exit: i64, net_pnl: f64, exit_reason: ExitReason) -> BacktestTrade {
        BacktestTrade {
            id: format!("BT-{entry}"),
            entry_time: at(entry),
            exit_time: at(exit),
            side: TradeSide::Long,
            entry_price: 1_000.0,
            exit_price: 1_002.0 + net_pnl,
            qty: 1.0,
            gross_pnl: net_pnl + 2.0,
            fees: 2.0,
            slippage_cost: 1.0,
            net_pnl,
            return_pct: 0.0,
            exit_reason,
        }
    }

    /// The same trade, as a bot made it with `extra` profit.
    fn made(trade: &BacktestTrade, extra: f64) -> RoundTrip {
        let mut live = RoundTrip::from(trade);
        if let Some(exit) = &mut live.exit {
            exit.net_pnl += extra;
            exit.price += extra;
        }
        live
    }

    fn agreements(divergence: &Divergence) -> Vec<Agreement> {
        divergence.pairs.iter().map(|pair| pair.agreement).collect()
    }

    #[test]
    fn the_same_trades_may_differ_by_what_the_costs_are() {
        let backtest = [
            tested(1, 5, 10.0, ExitReason::Signal),
            tested(8, 9, -4.0, ExitReason::StopLoss),
        ];
        // Two trades cost 6 in the model.
        for (extra, within) in [(0.0, true), (-3.0, true), (3.0, true), (-3.01, false)] {
            let paper: Vec<_> = backtest.iter().map(|trade| made(trade, extra)).collect();
            let result = compare(&paper, &backtest);
            assert_eq!(agreements(&result), [Agreement::Same; 2]);
            assert_eq!(result.count(Agreement::Same), 2);
            assert_eq!((result.backtest_net, result.modelled_costs), (6.0, 6.0));
            assert_eq!(result.is_within_costs(), within, "{extra}");
        }
    }

    #[test]
    fn a_trade_that_only_one_side_made_counts_in_full() {
        let backtest = [
            tested(1, 5, 10.0, ExitReason::Signal),
            tested(20, 25, -50.0, ExitReason::Signal),
        ];
        let missed = compare(&[made(&backtest[0], 0.0)], &backtest);
        assert_eq!(
            agreements(&missed),
            [Agreement::Same, Agreement::BacktestOnly]
        );
        assert_eq!(missed.difference(), 50.0);
        assert!(!missed.is_within_costs());

        let added = compare(
            &[made(&backtest[0], 0.0), made(&backtest[1], 0.0)],
            &backtest[..1],
        );
        assert_eq!(agreements(&added), [Agreement::Same, Agreement::PaperOnly]);
        assert_eq!(added.difference(), -50.0);
    }

    #[test]
    fn trades_that_were_open_together_are_compared_with_each_other() {
        let backtest = [
            tested(1, 5, 1.0, ExitReason::Signal),
            tested(5, 9, 1.0, ExitReason::Signal),
            tested(20, 30, 1.0, ExitReason::Signal),
        ];
        let paper = [
            // One bar later, and stopped.
            made(&tested(2, 5, 1.0, ExitReason::StopLoss), 0.0),
            // It starts in the bar in which the other one ended.
            made(&backtest[1], 0.0),
            made(&tested(12, 14, 1.0, ExitReason::Signal), 0.0),
            made(&tested(20, 31, 1.0, ExitReason::Signal), 0.0),
        ];
        assert_eq!(
            agreements(&compare(&paper, &backtest)),
            [
                Agreement::Different,
                Agreement::Same,
                Agreement::PaperOnly,
                Agreement::Different
            ]
        );
    }

    #[test]
    fn a_position_that_is_still_open_has_no_result_yet() {
        let backtest = [
            tested(1, 5, 1.0, ExitReason::Signal),
            tested(8, 12, 400.0, ExitReason::EndOfData),
        ];
        let paper: Vec<_> = backtest.iter().map(|trade| made(trade, 0.0)).collect();
        assert_eq!(paper[1].exit, None);
        let result = compare(&paper, &backtest);
        assert!(result.pairs[1].is_open());
        assert_eq!(result.pairs[1].agreement, Agreement::Same);
        assert_eq!((result.paper_net, result.backtest_net), (1.0, 1.0));
        assert_eq!(result.count(Agreement::Same), 1);

        // Closed on one side only: the trades differ and neither result counts.
        let closed = made(&tested(8, 10, -300.0, ExitReason::StopLoss), 0.0);
        let result = compare(&[paper[0].clone(), closed], &backtest);
        assert_eq!(result.pairs[1].agreement, Agreement::Different);
        assert_eq!(result.difference(), 0.0);
    }

    #[test]
    fn the_price_gap_is_the_worse_of_entry_and_exit() {
        let trade = tested(1, 5, -2.0, ExitReason::Signal);
        let mut live = made(&trade, 0.5);
        live.entry_price = 1_000.2;
        let gap = compare(&[live], &[trade]).pairs[0].price_gap_bps().unwrap();
        assert!((gap - 5.0).abs() < 1e-9, "{gap}");
    }

    fn fill(order: u128, side: OrderSide, qty: &str, price: &str, minute: i64) -> Fill {
        Fill {
            id: FillId::from_parts(1, order).unwrap(),
            order_id: OrderId::from_parts(1, order).unwrap(),
            intent_id: None,
            client_order_id: "test".to_owned(),
            symbol: "BTC/USD".to_owned(),
            side,
            qty: qty.parse().unwrap(),
            fill_price: price.parse().unwrap(),
            fee_usd: "0.1".parse().unwrap(),
            slippage_usd: Decimal::ZERO,
            realized_pnl_usd: None,
            provider: ProviderId::Hyperliquid,
            bot_id: Some(BotId::from_parts(1, 1).unwrap()),
            filled_at: at(minute)
                .checked_add(jiff::SignedDuration::from_millis(250))
                .unwrap(),
        }
    }

    #[test]
    fn fills_become_trades_from_flat_to_flat() {
        use OrderSide::{Buy, Sell};
        let fills = [
            fill(1, Buy, "0.1", "100", 3),
            fill(1, Buy, "0.3", "104", 3),
            // The stop fills in two parts, a minute apart.
            fill(2, Sell, "0.25", "90", 6),
            fill(2, Sell, "0.15", "80", 7),
            fill(3, Buy, "1", "50", 7),
        ];
        let stops = BTreeSet::from([OrderId::from_parts(1, 2).unwrap()]);
        let bar_open = |instant: Timestamp| {
            let ms = instant.as_millisecond();
            Timestamp::from_millisecond(ms - ms.rem_euclid(MINUTE)).unwrap()
        };
        let trades = round_trips(&fills, Decimal::ONE, &stops, bar_open);
        assert_eq!(trades.len(), 2);

        let (trade, exit) = (&trades[0], trades[0].exit.as_ref().unwrap());
        assert_eq!((trade.entry_time, exit.time), (at(3), at(7)));
        assert_eq!((trade.qty, trade.entry_price), (0.4, 103.0));
        assert_eq!((exit.price, exit.stopped), (86.25, true));
        // 34.5 back for 41.2, and four fees.
        assert_eq!(exit.net_pnl, -7.1);

        assert_eq!(trades[1].entry_time, at(7));
        assert_eq!(trades[1].exit, None, "still open");
    }
}
