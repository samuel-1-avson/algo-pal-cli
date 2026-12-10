//! Session-aware `OHLCV` bar construction from trades and ticks.
//!
//! A [`BarBuilder`] aggregates one symbol, one timeframe and one venue, and it
//! anchors every bucket to a [`SessionCalendar`] resolved from a [`SessionId`].
//! Nothing here reads the wall clock: every decision uses the event's own
//! timestamp or the `now` the caller passes to [`BarBuilder::flush`], so a
//! replay, a backtest and a live feed all produce the same bars.
//!
//! # Bucket rules
//!
//! - The first bucket of a session is the grid cell holding the first event: it
//!   opens at the session open when that event lands in the first cell, and at
//!   the grid step `session_open + k * timeframe` otherwise. Every later bucket
//!   starts on the same grid.
//! - A bucket is truncated at the session close, so a 4h United States equity
//!   bar closes at 13:30 ET and 16:00 ET rather than at 04:00/08:00/12:00/16:00
//!   (`P2-calendars.md` §4.7, the audit L2 fix).
//! - Buckets never merge across a session close, a weekend, a holiday, an
//!   overnight maintenance break or the Tokyo lunch break: every
//!   [`SessionWindow`] the calendar returns is a separate anchor.
//! - Boundaries are half-open `[open, end)`. A trade exactly at a bucket end
//!   belongs to the next bucket; a trade exactly at a session close is outside
//!   the session and is not ingested.
//! - A bucket with no contributing event is never emitted. The builder does not
//!   fabricate empty bars; the quality monitor, not this type, decides whether a
//!   missing bar is an outage.
//!
//! # Events
//!
//! Trades are authoritative: they set the open, high, low and close, add exact
//! [`Qty`] volume, and increment the `u32` trade counter ([`Bar::trades`] is
//! `Some(count)`). Ticks contribute their `last` price only, never volume and
//! never a trade count, so a tick-only bar reports `volume = 0` and
//! `trades = None`. A tick without a `last` price is ignored entirely.
//!
//! Events are timestamped with `venue_time` when the venue supplies one and with
//! `received_at` otherwise. An event strictly before the forming bucket is late
//! or out of order and is dropped, because rewriting a bucket that already
//! opened would rewrite history. An event outside every session window closes
//! the forming bucket at that bucket's own end and is then dropped.
//!
//! # Late arrivals
//!
//! Published bars are final. The builder keeps a high-water mark,
//! [`BarBuilder::last_flushed_open_time`], and every event whose computed bucket
//! starts at or before that mark is dropped instead of reopening a bucket that
//! already closed: a late tick can never produce a second closed bar for the
//! same interval. Each dropped trade or tick increments
//! [`BarBuilder::late_drop_count`], so a caller can log or alert on a feed that
//! delivers late data. The counter is also incremented for an event that arrives
//! before the bucket currently forming, which is the same out-of-order hazard.
//!
//! # Publishing
//!
//! A bar leaves the builder in exactly three ways: [`BarBuilder::push_trade`] or
//! [`BarBuilder::push_tick`] returning the bucket that just ended,
//! [`BarBuilder::flush`] returning a bucket whose end the caller's clock has
//! reached, and [`build_bars`] returning the batch equivalent of the streaming
//! sequence. [`BarBuilder::snapshot`] is a display copy of the forming bucket
//! and is never a [`crate::MarketEvent::Bar`]: strategies must not see it, and
//! [`BarBuilder::finish`] plus `Drop` never emit anything.
//!
//! # Errors
//!
//! Constructors reject a blank symbol, a timeframe this builder cannot anchor
//! (anything longer than one day, or a variant without a fixed duration) and a
//! session that does not resolve, with [`DataError::InvalidRequest`]. Pushing an
//! event for another symbol or venue is also [`DataError::InvalidRequest`]. An
//! exact-quantity or trade-counter overflow is reported as
//! [`DataError::Protocol`], because it violates the bar invariant rather than the
//! caller's request; `DataError` has no aggregation variant and this task does
//! not extend it. Nothing in this module panics on venue input.

// The architecture names this module `bar_builder` and the brief pins the public
// type names (`BarBuilder`, `BarBuilderConfig`), so the `Bar` prefix repeats the
// module name.
#![allow(clippy::module_name_repetitions)]

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Price, Qty};
use jiff::Timestamp;

use crate::session::{SessionCalendar, SessionId, SessionWindow};
use crate::source::DataError;
use crate::types::{Bar, Tick, Trade, timeframe_millis};

/// Milliseconds in one civil day.
///
/// The longest bucket this builder anchors: a session-anchored bar cannot be
/// longer than a day, and a longer timeframe would silently degenerate into
/// truncated daily bars.
const MILLIS_PER_DAY: i64 = 86_400_000;

/// What one [`BarBuilder`] aggregates.
///
/// The four fields are the complete identity of the output series: a bar is only
/// comparable with another bar when symbol, venue and timeframe match, and its
/// boundaries are only meaningful relative to `session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarBuilderConfig {
    /// Internal Algo Pal symbol, for example `BTC/USD`.
    pub symbol: String,
    /// Venue every accepted event must carry.
    pub venue: ProviderId,
    /// Aggregation interval. At most one day; see [`BarBuilderConfig::validate`].
    pub timeframe: Timeframe,
    /// Session calendar the buckets are anchored to.
    pub session: SessionId,
}

impl BarBuilderConfig {
    /// Creates a configuration.
    #[must_use]
    pub fn new(
        symbol: impl Into<String>,
        venue: ProviderId,
        timeframe: Timeframe,
        session: SessionId,
    ) -> Self {
        Self {
            symbol: symbol.into(),
            venue,
            timeframe,
            session,
        }
    }

    /// Checks the configuration before a builder is constructed.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] naming `symbol` when the symbol is
    /// empty or blank, and naming `timeframe` when the interval has no bucket
    /// length this builder can anchor (a variant without a fixed duration, or one
    /// longer than a day).
    pub fn validate(&self) -> Result<(), DataError> {
        if self.symbol.trim().is_empty() {
            return Err(DataError::InvalidRequest {
                field: "symbol",
                reason: "must not be empty".to_owned(),
            });
        }
        validate_period(self.timeframe)?;
        Ok(())
    }
}

/// One bucket that has opened and not yet ended.
#[derive(Debug, Clone)]
struct FormingBar {
    /// Session-anchored bucket start.
    open_time: Timestamp,
    /// Bucket end: the session close or the next grid step, whichever is first.
    end: Timestamp,
    open: Price,
    high: Price,
    low: Price,
    close: Price,
    volume: Qty,
    /// `None` until a trade contributes; ticks never invent a count.
    trades: Option<u32>,
    received_at: Timestamp,
}

impl FormingBar {
    /// Opens a bucket with its first contributing event.
    fn new(open_time: Timestamp, end: Timestamp, price: Price, received_at: Timestamp) -> Self {
        Self {
            open_time,
            end,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: Qty::ZERO,
            trades: None,
            received_at,
        }
    }

    /// Folds one event into the bucket.
    ///
    /// Every fallible part is computed before any field is written, so a rejected
    /// event leaves the bucket exactly as it was.
    fn absorb(
        &mut self,
        price: Price,
        qty: Option<Qty>,
        received_at: Timestamp,
    ) -> Result<(), DataError> {
        let volume = match qty {
            Some(qty) => self
                .volume
                .checked_add(qty)
                .map_err(|error| DataError::Protocol {
                    message: format!("bar volume overflow: {error}"),
                })?,
            None => self.volume,
        };
        let trades = match qty {
            Some(_) => Some(match self.trades {
                Some(count) => count.checked_add(1).ok_or_else(|| DataError::Protocol {
                    message: "bar trade count overflowed u32".to_owned(),
                })?,
                None => 1,
            }),
            None => self.trades,
        };

        if price > self.high {
            self.high = price;
        }
        if price < self.low {
            self.low = price;
        }
        self.close = price;
        self.volume = volume;
        self.trades = trades;
        self.received_at = received_at;
        Ok(())
    }

    /// Materializes the bucket as a [`Bar`].
    fn to_bar(&self, config: &BarBuilderConfig) -> Bar {
        Bar {
            symbol: config.symbol.clone(),
            venue: config.venue,
            timeframe: config.timeframe,
            open_time: self.open_time,
            open: self.open,
            high: self.high,
            low: self.low,
            close: self.close,
            volume: self.volume,
            trades: self.trades,
            received_at: self.received_at,
        }
    }
}

/// Builds `OHLCV` bars on session-anchored boundaries.
///
/// Construct with [`BarBuilder::new`] (or [`BarBuilder::with_calendar`] to share
/// an already-resolved calendar), feed it trades and optionally ticks, and take
/// closed bars from the return value of each push and of
/// [`BarBuilder::flush`]. See the module documentation for the boundary rules.
#[derive(Debug)]
pub struct BarBuilder {
    config: BarBuilderConfig,
    calendar: SessionCalendar,
    period_millis: i64,
    forming: Option<FormingBar>,
    /// Open time of the most recently published bar: the late-tick watermark.
    last_flushed_open_time: Option<Timestamp>,
    /// Trades and ticks dropped because they belonged to an already-final bucket.
    late_drops: u64,
}

impl BarBuilder {
    /// Resolves the configured session calendar and opens a builder.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] when the configuration is invalid
    /// ([`BarBuilderConfig::validate`]) or when the compiled-in calendar for
    /// `config.session` does not resolve, which can only happen if the bundled
    /// time-zone database lost a zone.
    pub fn new(config: BarBuilderConfig) -> Result<Self, DataError> {
        config.validate()?;
        let calendar =
            SessionCalendar::new(config.session).map_err(|error| DataError::InvalidRequest {
                field: "session_calendar",
                reason: error.to_string(),
            })?;
        Self::with_calendar(config, calendar)
    }

    /// Opens a builder from a session id written as a registry label.
    ///
    /// The label must be one of [`SessionId::ALL`] exactly; there is no trimming,
    /// case folding or aliasing.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] naming `session_calendar` when the
    /// label is not a canonical session id, plus the errors of
    /// [`BarBuilder::new`].
    pub fn from_registry_label(
        symbol: impl Into<String>,
        venue: ProviderId,
        timeframe: Timeframe,
        label: &str,
    ) -> Result<Self, DataError> {
        let session = SessionId::from_registry_label(label)?;
        Self::new(BarBuilderConfig::new(symbol, venue, timeframe, session))
    }

    /// Opens a builder from an already-resolved calendar.
    ///
    /// The engine resolves each calendar once and shares it across the builders
    /// of a venue.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] when the configuration is invalid or
    /// when `calendar` belongs to a different session than `config.session`.
    pub fn with_calendar(
        config: BarBuilderConfig,
        calendar: SessionCalendar,
    ) -> Result<Self, DataError> {
        config.validate()?;
        if calendar.id() != config.session {
            return Err(DataError::InvalidRequest {
                field: "session_calendar",
                reason: format!(
                    "calendar {} does not match configured session {}",
                    calendar.id(),
                    config.session
                ),
            });
        }
        let period_millis = validate_period(config.timeframe)?;
        Ok(Self {
            config,
            calendar,
            period_millis,
            forming: None,
            last_flushed_open_time: None,
            late_drops: 0,
        })
    }

    /// The configuration this builder was created with.
    #[must_use]
    pub const fn config(&self) -> &BarBuilderConfig {
        &self.config
    }

    /// The resolved session calendar the buckets are anchored to.
    #[must_use]
    pub const fn calendar(&self) -> &SessionCalendar {
        &self.calendar
    }

    /// The open time of the forming bucket, if one is open.
    ///
    /// The bucket has not ended yet: this is a boundary label for the UI and the
    /// scheduler, never a bar a strategy may consume.
    #[must_use]
    pub fn forming_open_time(&self) -> Option<Timestamp> {
        self.forming.as_ref().map(|forming| forming.open_time)
    }

    /// The open time of the most recently published bar, if one was published.
    ///
    /// This is the late-tick high-water mark. Every bucket at or before it is
    /// final: an event timestamped into such a bucket is dropped, never used to
    /// reopen it, so an emitted bar is never followed by a second closed bar for
    /// the same interval.
    #[must_use]
    pub fn last_flushed_open_time(&self) -> Option<Timestamp> {
        self.last_flushed_open_time
    }

    /// How many trades and ticks this builder has dropped as late.
    ///
    /// Counts every event whose bucket is at or before
    /// [`BarBuilder::last_flushed_open_time`] plus every event that arrives
    /// before the bucket currently forming. A growing count is the observable
    /// signal that the feed is delivering out-of-order data.
    #[must_use]
    pub const fn late_drop_count(&self) -> u64 {
        self.late_drops
    }

    /// A read-only copy of the forming bucket, for display only.
    ///
    /// This is **not** a closed bar. It is never published as
    /// [`crate::MarketEvent::Bar`], strategies never receive it, and its `close`
    /// is only the last traded price so far. [`BarBuilder::flush`] is the only
    /// way to publish it.
    #[must_use]
    pub fn snapshot(&self) -> Option<Bar> {
        self.forming
            .as_ref()
            .map(|forming| forming.to_bar(&self.config))
    }

    /// Folds one trade into the builder.
    ///
    /// Returns the bar the trade closed, when it crossed a bucket or session
    /// boundary. A trade before the forming bucket, or into a bucket that was
    /// already published, is dropped and counted in
    /// [`BarBuilder::late_drop_count`], and returns `None`; a trade outside every
    /// session window closes the forming bucket at its end and is not ingested.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] when the trade's symbol or venue does
    /// not match the builder, and [`DataError::Protocol`] when exact volume or the
    /// `u32` trade counter overflows.
    pub fn push_trade(&mut self, trade: &Trade) -> Result<Option<Bar>, DataError> {
        self.check_identity(&trade.symbol, trade.venue)?;
        let at = event_time(trade.venue_time, trade.received_at);
        self.observe(at, trade.received_at, trade.price, Some(trade.qty))
    }

    /// Folds one tick's `last` price into the builder.
    ///
    /// Ticks are optional. They move high, low and close but never volume and
    /// never the trade count: trade volume is authoritative, so a tick-only bar
    /// reports zero volume and `trades = None`. A tick whose `last` is `None` is
    /// ignored and returns `None`. A tick for a bucket that was already
    /// published is dropped and counted in [`BarBuilder::late_drop_count`].
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] when the tick's symbol or venue does
    /// not match the builder.
    pub fn push_tick(&mut self, tick: &Tick) -> Result<Option<Bar>, DataError> {
        self.check_identity(&tick.symbol, tick.venue)?;
        let Some(price) = tick.last else {
            return Ok(None);
        };
        let at = event_time(tick.venue_time, tick.received_at);
        self.observe(at, tick.received_at, price, None)
    }

    /// Publishes the forming bucket once the caller's clock has reached its end.
    ///
    /// Returns `None` one millisecond before the end and the closed bar at exactly
    /// the end, matching the half-open boundary. The builder then has no forming
    /// bucket until the next event arrives.
    pub fn flush(&mut self, now: Timestamp) -> Option<Bar> {
        let forming = self.forming.as_ref()?;
        if now < forming.end {
            return None;
        }
        self.close()
    }

    /// Ends the stream, discarding any forming bucket.
    ///
    /// A bucket that has not reached its end is never published, so this returns
    /// nothing and dropping a builder is equally silent. The late-tick watermark
    /// keeps the open time of the last bar that *was* published.
    pub fn finish(&mut self) {
        self.forming = None;
    }

    /// Validates that an event belongs to this builder.
    fn check_identity(&self, symbol: &str, venue: ProviderId) -> Result<(), DataError> {
        if symbol != self.config.symbol {
            return Err(DataError::InvalidRequest {
                field: "symbol",
                reason: format!(
                    "builder aggregates {} but received {symbol}",
                    self.config.symbol
                ),
            });
        }
        if venue != self.config.venue {
            return Err(DataError::InvalidRequest {
                field: "venue",
                reason: format!(
                    "builder aggregates {:?} but received {venue:?}",
                    self.config.venue
                ),
            });
        }
        Ok(())
    }

    /// Routes one timestamped price event into a bucket.
    fn observe(
        &mut self,
        at: Timestamp,
        received_at: Timestamp,
        price: Price,
        qty: Option<Qty>,
    ) -> Result<Option<Bar>, DataError> {
        if let Some(forming) = self.forming.as_ref() {
            if at < forming.open_time {
                // Late or out of order: a bucket that already opened is history.
                self.late_drops = self.late_drops.saturating_add(1);
                return Ok(None);
            }
            if at < forming.end {
                if let Some(forming) = self.forming.as_mut() {
                    forming.absorb(price, qty, received_at)?;
                }
                return Ok(None);
            }
        }

        let Some(window) = self.calendar.window_containing(at) else {
            // Outside every session: close at the bucket's own end, drop the event.
            return Ok(self.close());
        };

        let (open_time, end) = self.bucket_bounds(window, at);
        if self
            .last_flushed_open_time
            .is_some_and(|flushed| open_time <= flushed)
        {
            // The bucket was published already. Reopening it would emit a second
            // closed bar for the same interval, so the event is dropped instead.
            self.late_drops = self.late_drops.saturating_add(1);
            return Ok(None);
        }

        let closed = self.close();
        let mut forming = FormingBar::new(open_time, end, price, received_at);
        forming.absorb(price, qty, received_at)?;
        self.forming = Some(forming);
        Ok(closed)
    }

    /// Takes the forming bucket, if any, as a closed bar and advances the
    /// late-tick high-water mark.
    fn close(&mut self) -> Option<Bar> {
        let forming = self.forming.take()?;
        let bar = forming.to_bar(&self.config);
        self.last_flushed_open_time = Some(bar.open_time);
        Some(bar)
    }

    /// The session-anchored `[open, end)` bucket containing `at`.
    ///
    /// `at` is inside `window`, so the offset from the session open is
    /// non-negative and the start is between the session open and the event.
    fn bucket_bounds(&self, window: SessionWindow, at: Timestamp) -> (Timestamp, Timestamp) {
        let session_open = window.open().as_millisecond();
        let offset = at.as_millisecond().saturating_sub(session_open).max(0);
        let index = offset / self.period_millis;
        let start_ms = session_open.saturating_add(index.saturating_mul(self.period_millis));
        let end_ms = start_ms
            .saturating_add(self.period_millis)
            .min(window.close().as_millisecond());
        (
            Timestamp::from_millisecond(start_ms).unwrap_or_else(|_| window.open()),
            Timestamp::from_millisecond(end_ms).unwrap_or_else(|_| window.close()),
        )
    }
}

/// Builds the whole sequence of closed bars from `trades`.
///
/// Trades are pushed in input order and the tail is flushed at `now`, so the
/// result is identical to pushing the same trades one by one into a
/// [`BarBuilder`] configured the same way and calling
/// [`BarBuilder::flush`] with the same `now`. A bucket is only emitted once its
/// end is passed; the forming bucket is never returned as a closed bar.
///
/// # Errors
///
/// Returns the errors of [`BarBuilder::new`] and [`BarBuilder::push_trade`].
pub fn build_bars(
    trades: &[Trade],
    config: BarBuilderConfig,
    now: Timestamp,
) -> Result<Vec<Bar>, DataError> {
    let mut builder = BarBuilder::new(config)?;
    let mut bars = Vec::new();
    for trade in trades {
        if let Some(bar) = builder.push_trade(trade)? {
            bars.push(bar);
        }
    }
    if let Some(bar) = builder.flush(now) {
        bars.push(bar);
    }
    Ok(bars)
}

/// The instant an event belongs to: venue time when present, receipt time else.
fn event_time(venue_time: Option<Timestamp>, received_at: Timestamp) -> Timestamp {
    venue_time.unwrap_or(received_at)
}

/// The bucket length of `timeframe`, or a typed error when it cannot be anchored.
fn validate_period(timeframe: Timeframe) -> Result<i64, DataError> {
    validate_period_millis(timeframe_millis(timeframe), timeframe)
}

/// The shared guard behind [`validate_period`], expressed on a raw duration.
///
/// [`Timeframe`] is `#[non_exhaustive]` in `ap-core`, so a variant added there
/// reaches this builder as `i64::MAX` from [`timeframe_millis`] instead of failing
/// to compile; that path must be a typed error, not a panic or a one-day bucket.
fn validate_period_millis(millis: i64, timeframe: Timeframe) -> Result<i64, DataError> {
    if millis <= 0 || millis > MILLIS_PER_DAY {
        return Err(DataError::InvalidRequest {
            field: "timeframe",
            reason: format!(
                "{timeframe:?} has no session-anchorable bucket length; at most one day is supported"
            ),
        });
    }
    Ok(millis)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn instant(text: &str) -> Timestamp {
        text.parse().expect("test instant is RFC 3339")
    }

    fn price(text: &str) -> Price {
        Price::try_from(text).expect("test price is valid")
    }

    fn qty(text: &str) -> Qty {
        Qty::try_from(text).expect("test quantity is valid")
    }

    #[test]
    fn rejects_periods_that_cannot_be_anchored() {
        for millis in [0, -1, MILLIS_PER_DAY + 1, i64::MAX] {
            let error = validate_period_millis(millis, Timeframe::M1)
                .expect_err("an unanchorable duration must be rejected");
            assert!(matches!(
                error,
                DataError::InvalidRequest {
                    field: "timeframe",
                    ..
                }
            ));
        }
        for millis in [60_000, 900_000, 3_600_000, MILLIS_PER_DAY] {
            assert_eq!(
                validate_period_millis(millis, Timeframe::M1).expect("valid duration"),
                millis
            );
        }
    }

    #[test]
    fn trade_counter_overflow_is_a_typed_error_that_leaves_the_bucket_untouched() {
        let start = instant("2026-01-05T14:30:00Z");
        let end = instant("2026-01-05T15:30:00Z");
        let mut forming = FormingBar::new(start, end, price("100"), start);
        forming.trades = Some(u32::MAX - 1);
        forming
            .absorb(price("101"), Some(qty("2")), end)
            .expect("the next trade still fits in u32");

        let before = forming.clone();
        let error = forming
            .absorb(price("102"), Some(qty("3")), end)
            .expect_err("the trade counter cannot exceed u32::MAX");

        assert!(matches!(error, DataError::Protocol { .. }));
        assert!(error.to_string().contains("trade count"));
        assert_eq!(
            forming.close, before.close,
            "a rejected event is not folded"
        );
        assert_eq!(forming.volume, before.volume);
        assert_eq!(forming.trades, Some(u32::MAX));
    }
}
