//! The tape's own bar series: one `1m` bucket per streamed symbol.
//!
//! The public tape ([`ap_data::tape`]) streams one quote per symbol across the
//! compiled universe. A quote is enough to draw a live chart: every venue's
//! tape carries a last price, and [`BarBuilder`] folds ticks into OHLC buckets
//! with `volume = 0` and `trades = None` because a quote is not a print. The
//! chart shows that price rather than staying empty because no candle channel was
//! subscribed for the symbol. The store keeps these bars apart from venue history
//! ([`ap_data::history::BarSource::Ticker`]), so no backtest reads them and the
//! venue's own bar replaces them when it is downloaded (AP-010).
//!
//! # Why fold ticks instead of subscribing candles
//!
//! A candle subscription is per symbol. The universe is more than a thousand
//! symbols across three venues, and three thousand candle channels would cost
//! more bandwidth and more venue rate-limit budget than the whole quote tape,
//! while adding nothing to a chart that only needs OHLC. Folding the quotes the
//! tape already receives gives every symbol a series at no extra subscription.
//!
//! # Bucket rules
//!
//! One [`BarBuilder`] per `(symbol, venue)` at [`Timeframe::M1`] and
//! [`SessionId::Crypto24x7`]: every tick from the tape is a crypto quote, and
//! the tape routes each symbol to exactly one venue, so a series can never
//! splice two venues' prices. A tick's own timestamp anchors its bucket; the
//! bucket closes when a later tick crosses the boundary **or** when
//! [`TapeBars::flush`] is handed a wall clock past the bucket end. The clock
//! flush matters here more than it does for the 1 s build: a quiet symbol may
//! not tick again for minutes, and its bar must still reach the chart on time.
//!
//! A tick without a last price is ignored by [`BarBuilder`]. A symbol that
//! never ticks never grows a builder, so the map holds exactly the symbols the
//! tape is actually streaming.

use std::collections::BTreeMap;

use ap_core::enums::{ProviderId, Timeframe};
use ap_data::bar_builder::{BarBuilder, BarBuilderConfig};
use ap_data::session::SessionId;
use ap_data::{Bar, DataError, Tick};
use jiff::Timestamp;

/// Folds the tape's ticks into `1m` bars, one series per `(symbol, venue)`.
#[derive(Debug, Default)]
pub struct TapeBars {
    builders: BTreeMap<(String, ProviderId), BarBuilder>,
}

impl TapeBars {
    /// An empty fold: the first tick of each symbol opens its first bucket.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Folds one tick in, returning the bar its arrival closed — if any.
    ///
    /// A tick inside the forming bucket returns `None`; only a tick in the
    /// next minute closes the previous bucket. A tick with no last price is
    /// ignored by the builder and also returns `None`.
    ///
    /// # Errors
    ///
    /// Returns [`DataError`] when the session calendar cannot be resolved or
    /// the tick disagrees with the builder it was routed to.
    pub fn on_tick(&mut self, tick: &Tick) -> Result<Option<Bar>, DataError> {
        let key = (tick.symbol.clone(), tick.venue);
        if !self.builders.contains_key(&key) {
            let config = BarBuilderConfig::new(
                tick.symbol.clone(),
                tick.venue,
                Timeframe::M1,
                SessionId::Crypto24x7,
            );
            self.builders.insert(key.clone(), BarBuilder::new(config)?);
        }
        let Some(builder) = self.builders.get_mut(&key) else {
            return Ok(None);
        };
        builder.push_tick(tick)
    }

    /// Closes every bucket whose end `now` has reached.
    ///
    /// Bars come back in `(symbol, venue)` order so a caller that appends them
    /// to the store writes partitions in a stable order. A bucket still forming
    /// at `now` stays open and returns nothing.
    #[must_use]
    pub fn flush(&mut self, now: Timestamp) -> Vec<Bar> {
        let mut out = Vec::new();
        for builder in self.builders.values_mut() {
            if let Some(bar) = builder.flush(now) {
                out.push(bar);
            }
        }
        out
    }

    /// The number of series currently building a bucket.
    #[must_use]
    pub fn series(&self) -> usize {
        self.builders.len()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use ap_core::{Price, Qty};
    use jiff::SignedDuration;

    fn price(text: &str) -> Price {
        Price::try_from(text).expect("test price is valid")
    }

    fn tick(symbol: &str, last: &str, at: Timestamp) -> Tick {
        Tick {
            symbol: symbol.to_owned(),
            venue: ProviderId::Kraken,
            last: Some(price(last)),
            bid: None,
            ask: None,
            bid_qty: None,
            ask_qty: None,
            open_24h: None,
            venue_time: Some(at),
            received_at: at,
            sequence: None,
        }
    }

    /// A whole-minute instant: `1_779_999_960` is divisible by 60, so every
    /// bucket in these tests starts exactly on the minute.
    fn at(minute: i64) -> Timestamp {
        Timestamp::from_second(1_779_999_960 + minute * 60).expect("timestamp")
    }

    #[test]
    fn every_symbol_gets_its_own_series() {
        let mut bars = TapeBars::new();
        assert!(
            bars.on_tick(&tick("BTC/USD", "100", at(0)))
                .expect("btc")
                .is_none()
        );
        assert!(
            bars.on_tick(&tick("ETH/USD", "50", at(0)))
                .expect("eth")
                .is_none()
        );
        assert_eq!(bars.series(), 2);

        let closed = bars.flush(at(1));
        assert_eq!(closed.len(), 2, "both buckets close on the minute");
        assert_eq!(closed[0].symbol, "BTC/USD");
        assert_eq!(closed[0].timeframe, Timeframe::M1);
        assert_eq!(closed[1].symbol, "ETH/USD");
        assert_eq!(closed[0].volume, Qty::ZERO, "a quote is not a print");
        assert_eq!(closed[0].trades, None);
    }

    #[test]
    fn a_tick_in_the_next_minute_closes_the_previous_bucket() {
        let mut bars = TapeBars::new();
        bars.on_tick(&tick("BTC/USD", "100", at(0))).expect("open");
        let closed = bars.on_tick(&tick("BTC/USD", "101", at(1))).expect("close");
        let bar = closed.expect("the second tick closes the first bucket");
        assert_eq!(bar.open, price("100"));
        assert_eq!(bar.close, price("100"));
        assert_eq!(bar.open_time, at(0));
    }

    #[test]
    fn flush_leaves_the_forming_bucket_open() {
        let mut bars = TapeBars::new();
        bars.on_tick(&tick("BTC/USD", "100", at(0))).expect("open");
        let early = at(0)
            .checked_add(SignedDuration::from_secs(30))
            .expect("time");
        assert!(bars.flush(early).is_empty());
        assert_eq!(bars.flush(at(1)).len(), 1);
        assert!(bars.flush(at(2)).is_empty(), "a bucket closes exactly once");
    }

    #[test]
    fn a_quiet_symbol_still_closes_on_the_clock() {
        let mut bars = TapeBars::new();
        bars.on_tick(&tick("XRP/USD", "1.0", at(0))).expect("open");
        // No second tick: the tape may not quote this symbol for minutes.
        let closed = bars.flush(at(5));
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].close, price("1.0"));
    }

    #[test]
    fn a_tick_without_a_last_price_grows_nothing() {
        let mut bars = TapeBars::new();
        let mut quote = tick("BTC/USD", "100", at(0));
        quote.last = None;
        assert!(bars.on_tick(&quote).expect("ignored").is_none());
        assert_eq!(bars.series(), 1, "the builder exists but holds no bucket");
        assert!(bars.flush(at(1)).is_empty());
    }
}
