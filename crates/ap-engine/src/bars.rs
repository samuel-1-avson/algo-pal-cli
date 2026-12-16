//! The paper bar builder: closed bars from mark updates.
//!
//! In paper mode the daemon has no exchange feed yet, so the marks an operator
//! (or a replay) posts are the market: [`MarkBarBuilder::observe`] folds them
//! into one forming bar per watched series, and a bar becomes a [`BarClose`]
//! only when its bucket has ended. A forming bar is never emitted (golden rule
//! 4), and a mark that arrives late — stamped inside an older bucket — updates
//! nothing, because the bar it belongs to is already final.
//!
//! # Buckets
//!
//! Buckets are epoch-aligned: a one-minute bar opens at a whole minute, a four
//! hour bar at 00:00, 04:00 and so on in UTC, and a daily bar at UTC midnight.
//! Session calendars (equities, FX) arrive with the market-data actors; until
//! then every series is 24/7, which is exact for crypto and a documented gap
//! for the rest.
//!
//! # Volume
//!
//! A trade ([`MarkBarBuilder::observe_trade`]) adds its quantity to the bar and
//! is counted. A plain mark moves the price only: nobody said how much traded. A
//! bar built from marks alone therefore has no volume and no trade count, and a
//! strategy with a volume filter needs a feed that sends trades (AP-014).
//!
//! # Gaps
//!
//! No synthetic bars are invented for quiet buckets: if marks stop for an hour,
//! the next mark closes the bar that was forming and opens a fresh one, and the
//! empty hour is simply absent from the series. A bot's window is built from the
//! bars that exist, so a gap reads as a gap, not as a flat price.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use ap_core::enums::Timeframe;
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use jiff::Timestamp;

use crate::event::BarClose;

/// One watched series.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct SeriesKey {
    symbol: String,
    timeframe: Timeframe,
}

/// A bar that has not closed yet.
#[derive(Debug, Clone)]
struct Forming {
    open: Timestamp,
    open_px: Price,
    high: Price,
    low: Price,
    close: Price,
    volume: Qty,
    trades: Option<u32>,
    partial: bool,
}

impl Forming {
    fn new(open: Timestamp, price: Price, traded: Option<Qty>, partial: bool) -> Self {
        let mut forming = Self {
            open,
            open_px: price,
            high: price,
            low: price,
            close: price,
            volume: Qty::ZERO,
            trades: None,
            partial,
        };
        forming.observe(price, traded);
        forming
    }

    fn observe(&mut self, price: Price, traded: Option<Qty>) {
        if let Some(qty) = traded {
            // A sum outside the exact range keeps what it had; no market trades
            // that much in a bar.
            self.volume = self.volume.checked_add(qty).unwrap_or(self.volume);
            self.trades = Some(self.trades.unwrap_or(0).saturating_add(1));
        }
        if price > self.high {
            self.high = price;
        }
        if price < self.low {
            self.low = price;
        }
        self.close = price;
    }

    fn finish(&self, symbol: &str, timeframe: Timeframe) -> BarClose {
        BarClose {
            symbol: symbol.to_owned(),
            timeframe,
            candle: Candle {
                time: self.open,
                open: self.open_px,
                high: self.high,
                low: self.low,
                close: self.close,
                volume: self.volume,
                trades: self.trades,
            },
            partial: self.partial,
        }
    }
}

/// Builds closed bars from marks or trades, one forming bar per watched series.
///
/// A series is watched when a bot is created for it and forgotten when the last
/// bot on it stops, so the builder's memory is one bar per live series.
#[derive(Debug, Clone, Default)]
pub struct MarkBarBuilder {
    forming: BTreeMap<SeriesKey, Option<Forming>>,
    closed: BTreeMap<SeriesKey, u64>,
    watched_at: BTreeMap<SeriesKey, Timestamp>,
    started_at: Option<Timestamp>,
}

impl MarkBarBuilder {
    /// An empty builder with no start-time partial-bar guard (suitable for
    /// offline replays and deterministic unit tests).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A builder anchored at `started_at`: any bar whose bucket opened strictly
    /// before `started_at` (and ends after `started_at`) is flagged `partial`.
    #[must_use]
    pub fn with_started_at(started_at: Timestamp) -> Self {
        Self {
            started_at: Some(started_at),
            ..Self::default()
        }
    }

    /// Anchors the builder's live start time so a mid-bucket startup bar is
    /// flagged `partial` (`T-05` / `B-65`).
    pub fn set_started_at(&mut self, started_at: Timestamp) {
        self.started_at = Some(started_at);
    }

    /// Starts (or refreshes) a series.
    pub fn watch(&mut self, symbol: &str, timeframe: Timeframe) {
        let key = SeriesKey {
            symbol: symbol.to_owned(),
            timeframe,
        };
        self.forming.entry(key.clone()).or_insert(None);
        self.closed.entry(key).or_insert(0);
    }

    /// Starts (or refreshes) a series, recording `at` as the time observation
    /// began if this series was not already watched.
    pub fn watch_at(&mut self, symbol: &str, timeframe: Timeframe, at: Timestamp) {
        let key = SeriesKey {
            symbol: symbol.to_owned(),
            timeframe,
        };
        self.forming.entry(key.clone()).or_insert(None);
        self.closed.entry(key.clone()).or_insert(0);
        self.watched_at.entry(key).or_insert(at);
    }

    /// Forgets a series and any forming bar on it.
    pub fn unwatch(&mut self, symbol: &str, timeframe: Timeframe) {
        let key = SeriesKey {
            symbol: symbol.to_owned(),
            timeframe,
        };
        self.closed
            .retain(|k, _| !(k.symbol == symbol && k.timeframe == timeframe));
        self.watched_at.remove(&key);
        self.forming.remove(&key);
    }

    fn is_partial(&self, key: &SeriesKey, bucket: Timestamp, width: i64) -> bool {
        let Some(start) = self.watched_at.get(key).copied().or(self.started_at) else {
            return false;
        };
        let bucket_ms = bucket.as_millisecond();
        let start_ms = start.as_millisecond();
        start_ms > bucket_ms && start_ms < bucket_ms.saturating_add(width)
    }

    /// The series currently building, for `engine status`.
    #[must_use]
    pub fn watched(&self) -> Vec<(String, Timeframe)> {
        self.forming
            .keys()
            .map(|key| (key.symbol.clone(), key.timeframe))
            .collect()
    }

    /// Open time of the bar a series is building, if a price has started one.
    #[must_use]
    pub fn forming_open(&self, symbol: &str, timeframe: Timeframe) -> Option<Timestamp> {
        let key = SeriesKey {
            symbol: symbol.to_owned(),
            timeframe,
        };
        self.forming.get(&key)?.as_ref().map(|forming| forming.open)
    }

    /// Bars closed per watched series since it started being watched.
    #[must_use]
    pub fn closed_counts(&self) -> Vec<(String, Timeframe, u64)> {
        self.forming
            .keys()
            .map(|key| {
                let bars = self.closed.get(key).copied().unwrap_or(0);
                (key.symbol.clone(), key.timeframe, bars)
            })
            .collect()
    }

    /// Folds one mark into every series on `symbol`, closing any bar whose
    /// bucket the mark has left.
    ///
    /// A mark older than the forming bar's bucket is ignored: the bar it
    /// belongs to is already final.
    pub fn observe(&mut self, symbol: &str, price: Price, now: Timestamp) -> Vec<BarClose> {
        self.fold(symbol, price, None, now)
    }

    /// Folds one trade like [`observe`](Self::observe), and adds `qty` to the
    /// volume of the bar it belongs to.
    pub fn observe_trade(
        &mut self,
        symbol: &str,
        price: Price,
        qty: Qty,
        now: Timestamp,
    ) -> Vec<BarClose> {
        self.fold(symbol, price, Some(qty), now)
    }

    fn fold(
        &mut self,
        symbol: &str,
        price: Price,
        traded: Option<Qty>,
        now: Timestamp,
    ) -> Vec<BarClose> {
        let mut closed = Vec::new();
        let keys: Vec<SeriesKey> = self
            .forming
            .keys()
            .filter(|key| key.symbol == symbol)
            .cloned()
            .collect();
        for key in keys {
            let Some(width) = bar_millis(key.timeframe) else {
                continue;
            };
            let bucket = bucket_start(now, width);
            let partial = self.is_partial(&key, bucket, width);
            match self.forming.entry(key.clone()) {
                Entry::Vacant(slot) => {
                    slot.insert(Some(Forming::new(bucket, price, traded, partial)));
                }
                Entry::Occupied(mut slot) => {
                    let forming = slot.get_mut();
                    match forming {
                        None => *forming = Some(Forming::new(bucket, price, traded, partial)),
                        Some(open) => {
                            if bucket < open.open {
                                continue;
                            }
                            if bucket > open.open {
                                closed.push(open.finish(&key.symbol, key.timeframe));
                                *self.closed.entry(key.clone()).or_insert(0) += 1;
                                *open = Forming::new(bucket, price, traded, partial);
                            } else {
                                open.observe(price, traded);
                            }
                        }
                    }
                }
            }
        }
        closed
    }

    /// Closes every bar whose bucket ended at or before `now`, with no new
    /// mark needed. The series stays watched and reopens on the next mark.
    pub fn close_due(&mut self, now: Timestamp) -> Vec<BarClose> {
        let mut closed = Vec::new();
        let keys: Vec<SeriesKey> = self.forming.keys().cloned().collect();
        for key in keys {
            let Some(width) = bar_millis(key.timeframe) else {
                continue;
            };
            let Some(Some(forming)) = self.forming.get(&key) else {
                continue;
            };
            let ends = forming.open.as_millisecond().saturating_add(width);
            if ends <= now.as_millisecond() {
                let done = forming.finish(&key.symbol, key.timeframe);
                *self.closed.entry(key.clone()).or_insert(0) += 1;
                self.forming.insert(key, None);
                closed.push(done);
            }
        }
        closed
    }
}

/// The bar width in milliseconds, or `None` for a variant this build does not
/// know.
///
/// Kept local so the engine does not depend on the history crate; the mapping
/// is the pure duration one, without session calendars.
#[must_use]
pub const fn bar_millis(timeframe: Timeframe) -> Option<i64> {
    Some(match timeframe {
        Timeframe::S1 => 1_000,
        Timeframe::M1 => 60_000,
        Timeframe::M5 => 300_000,
        Timeframe::M15 => 900_000,
        Timeframe::H1 => 3_600_000,
        Timeframe::H4 => 14_400_000,
        Timeframe::D1 => 86_400_000,
        _ => return None,
    })
}

/// The start of the bucket `at` falls in, epoch-aligned.
#[must_use]
pub fn bucket_start(at: Timestamp, width_ms: i64) -> Timestamp {
    let ms = at.as_millisecond();
    let start = ms.div_euclid(width_ms).saturating_mul(width_ms);
    Timestamp::from_millisecond(start).unwrap_or(at)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use rust_decimal::Decimal;

    use super::*;

    fn price(units: i64) -> Price {
        Price::new(Decimal::new(units, 2)).expect("price")
    }

    fn ts(text: &str) -> Timestamp {
        text.parse().expect("instant")
    }

    #[test]
    fn a_bar_closes_only_after_its_bucket_ends() {
        let mut bars = MarkBarBuilder::new();
        bars.watch("BTC/USD", Timeframe::M1);
        assert!(
            bars.observe("BTC/USD", price(100), ts("2026-12-10T12:00:10Z"))
                .is_empty()
        );
        assert!(
            bars.observe("BTC/USD", price(105), ts("2026-12-10T12:00:50Z"))
                .is_empty()
        );
        assert!(
            bars.close_due(ts("2026-12-10T12:00:59.999Z")).is_empty(),
            "still forming"
        );
        let closed = bars.close_due(ts("2026-12-10T12:01:00Z"));
        assert_eq!(closed.len(), 1);
        let bar = &closed[0];
        assert_eq!(bar.symbol, "BTC/USD");
        assert_eq!(bar.candle.time, ts("2026-12-10T12:00:00Z"));
        assert_eq!(bar.candle.open, price(100));
        assert_eq!(bar.candle.high, price(105));
        assert_eq!(bar.candle.low, price(100));
        assert_eq!(bar.candle.close, price(105));
        assert_eq!(bar.candle.volume, Qty::ZERO);
    }

    #[test]
    fn a_bar_carries_the_volume_that_traded_in_it() {
        let qty = |text: &str| -> Qty { text.parse().expect("qty") };
        let mut bars = MarkBarBuilder::new();
        bars.watch("BTC/USD", Timeframe::M1);
        bars.observe_trade(
            "BTC/USD",
            price(100),
            qty("0.5"),
            ts("2026-12-10T12:00:05Z"),
        );
        // A mark is a price, not a trade.
        bars.observe("BTC/USD", price(103), ts("2026-12-10T12:00:20Z"));
        bars.observe_trade(
            "BTC/USD",
            price(101),
            qty("0.25"),
            ts("2026-12-10T12:00:40Z"),
        );
        // The first trade of the next minute closes the bar and belongs to the new one.
        let closed =
            bars.observe_trade("BTC/USD", price(102), qty("2"), ts("2026-12-10T12:01:00Z"));
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].candle.volume, qty("0.75"));
        assert_eq!(closed[0].candle.trades, Some(2));
        assert_eq!(closed[0].candle.high, price(103));

        let closed = bars.close_due(ts("2026-12-10T12:02:00Z"));
        assert_eq!(closed[0].candle.volume, qty("2"));
        assert_eq!(closed[0].candle.trades, Some(1));
    }

    #[test]
    fn a_new_bucket_closes_the_old_bar() {
        let mut bars = MarkBarBuilder::new();
        bars.watch("BTC/USD", Timeframe::M1);
        bars.observe("BTC/USD", price(100), ts("2026-12-10T12:00:10Z"));
        let closed = bars.observe("BTC/USD", price(110), ts("2026-12-10T12:01:10Z"));
        assert_eq!(
            closed.len(),
            1,
            "the 12:00 bar closes at the first 12:01 mark"
        );
        assert_eq!(closed[0].candle.close, price(100));
        let next = bars.close_due(ts("2026-12-10T12:02:00Z"));
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].candle.time, ts("2026-12-10T12:01:00Z"));
        assert_eq!(next[0].candle.open, price(110));
    }

    #[test]
    fn a_late_mark_never_changes_a_closed_bar() {
        let mut bars = MarkBarBuilder::new();
        bars.watch("BTC/USD", Timeframe::M1);
        bars.observe("BTC/USD", price(100), ts("2026-12-10T12:01:10Z"));
        assert!(
            bars.observe("BTC/USD", price(999), ts("2026-12-10T12:00:30Z"))
                .is_empty(),
            "a mark inside the final bar updates nothing"
        );
        let closed = bars.close_due(ts("2026-12-10T12:02:00Z"));
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].candle.high, price(100));
        assert_eq!(closed[0].candle.close, price(100));
    }

    #[test]
    fn a_quiet_hour_produces_one_bar_per_series_and_no_filler() {
        let mut bars = MarkBarBuilder::new();
        bars.watch("BTC/USD", Timeframe::M1);
        bars.watch("ETH/USD", Timeframe::M1);
        bars.observe("BTC/USD", price(100), ts("2026-12-10T12:00:10Z"));
        assert_eq!(bars.close_due(ts("2026-12-10T12:30:00Z")).len(), 1);
        assert!(
            bars.close_due(ts("2026-12-10T12:31:00Z")).is_empty(),
            "the series reopens only on the next mark"
        );
        bars.observe("ETH/USD", price(50), ts("2026-12-10T12:31:10Z"));
        let closed = bars.close_due(ts("2026-12-10T12:32:00Z"));
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].symbol, "ETH/USD");
        assert_eq!(bars.watched().len(), 2);
    }

    #[test]
    fn buckets_are_epoch_aligned() {
        assert_eq!(
            bucket_start(ts("2026-12-10T12:34:56Z"), 60_000),
            ts("2026-12-10T12:34:00Z")
        );
        assert_eq!(
            bucket_start(ts("2026-12-10T13:59:59Z"), 3_600_000),
            ts("2026-12-10T13:00:00Z")
        );
        assert_eq!(
            bucket_start(ts("2026-12-10T13:59:59Z"), 14_400_000),
            ts("2026-12-10T12:00:00Z"),
            "four-hour buckets are 00, 04, 08, 12, 16, 20 UTC"
        );
    }
}
