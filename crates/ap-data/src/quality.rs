//! Data-quality monitoring for normalized market-data events.
//!
//! [`QualityMonitor`] observes [`MarketEvent`]s and computes one [`FeedHealth`]
//! record per symbol and venue. It is deliberately clock-free:
//! [`QualityMonitor::observe`] uses only the event's own timestamps, and every
//! query takes the caller's `now`, so live operation, replay and tests see the
//! same result for the same inputs.
//!
//! # Freshness
//!
//! The age of a feed is `now - max(last_event_at, last_received_at)`. Taking the
//! later of the two means a venue clock that lags delivery, or an event without a
//! venue timestamp, never makes a live feed look older than it is. Both raw
//! timestamps are still reported unchanged in [`FeedHealth`].
//!
//! | Age | Status |
//! | --- | --- |
//! | `age <= stale_after` | `LIVE` |
//! | `stale_after < age <= disconnect_after` | `STALE` |
//! | `age > disconnect_after` | `DISCONNECTED` |
//! | no event observed yet | `UNAVAILABLE` |
//!
//! When the optional [`SessionCalendar`] says the venue is closed at `now`, the
//! record is `UNAVAILABLE` with an `expected closure: <kind>` note and the
//! staleness penalty is waived. An expected closure is not an outage
//! (`P2-calendars.md` §4.2): a weekend or holiday must never raise `STALE` or
//! `DISCONNECTED`.
//!
//! # Sequence gaps
//!
//! `Trade`, `Tick` and `BookDelta` events carry an optional venue sequence. The
//! monitor remembers the last accepted sequence per symbol and venue:
//!
//! - a forward jump of `n` adds `n` to [`FeedHealth::sequence_gaps`];
//! - a duplicate or an older sequence is ignored and never lowers the counter;
//! - an event without a sequence carries no gap information at all.
//!
//! A venue restart renumbers from zero, which would otherwise look like an
//! infinite backwards jump. That case is an explicit
//! [`QualityMonitor::note_venue_reset`] call: it drops the sequence expectation
//! and increments an observable reset counter. A backwards sequence is never
//! guessed to be a reset. `Bar` has no sequence and `BookSnapshot` is a request
//! response, so neither participates in gap detection.
//!
//! # Outliers
//!
//! Prices come from trades, the tick `last` (or bid/ask midpoint), book-snapshot
//! midpoints and bar closes. The monitor keeps the most recent `mad_window`
//! prices per feed and, before inserting a new price, computes the median and
//! the median absolute deviation (`MAD`) of the window. The robust deviation is
//! `|price - median| / (1.4826 * MAD)`; a value above `mad_k` is an outlier.
//!
//! A perfectly flat window has `MAD = 0`, so the monitor uses an explicit
//! relative epsilon instead of dividing by zero: any deviation larger than
//! `0.0001 * |median|` (one basis point) is an outlier. Outliers are counted
//! while they remain inside the rolling window and degrade the score; the
//! observed prices and the event tape are never rewritten.
//!
//! # Cross-venue divergence
//!
//! For each symbol the monitor compares the latest price of every **live**
//! venue. Stale and disconnected venues are never compared. With at least two
//! live prices, the spread is `(high - low) / midpoint` in basis points; a spread
//! above `divergence_bps` marks every live venue for that symbol as divergent,
//! subtracts [`DIVERGENCE_PENALTY`] from each score, and adds a sanitized note
//! naming the spread and the two extreme venues.
//!
//! # Quality score
//!
//! The score starts at 100 and subtracts five capped, measurable penalties, so
//! it is always in `0..=100` and never a constant:
//!
//! | Penalty | Value |
//! | --- | --- |
//! | Staleness | 0 while live; linearly up to [`MAX_STALENESS_PENALTY`] between `stale_after` and `disconnect_after`; the whole score when disconnected. An expected calendar closure is not penalized. |
//! | Sequence gaps | [`GAP_PENALTY_PER_GAP`] per missing sequence, capped at [`QualityConfig::max_gap_penalty`]. |
//! | Outliers | [`OUTLIER_PENALTY`] per price currently flagged in the `MAD` window, capped at [`MAX_OUTLIER_PENALTY`]. |
//! | Divergence | [`DIVERGENCE_PENALTY`] when the symbol's live venues spread more than `divergence_bps`. |
//! | Latency | 0 at or below `latency_budget_ms`, rising linearly to [`MAX_LATENCY_PENALTY`] at twice the budget. |
//!
//! [`FeedHealth::clamp_quality_score`] is applied at the boundary, and a feed
//! that has never produced an event scores 0 because nothing is measurable.
//!
//! # Provenance and sanitization
//!
//! Every [`FeedHealth`] carries the venue, the symbol, both timestamps, the
//! measured latency (saturating at [`u32::MAX`]; a negative venue clock skew
//! becomes 0) and a short, sanitized note. Notes contain only enum names,
//! numbers and configured durations: never credentials, tokens or URLs.

#![allow(clippy::module_name_repetitions)]

use std::collections::{BTreeMap, VecDeque};

use ap_core::Price;
use ap_core::enums::{FeedStatus, ProviderId};
use jiff::{SignedDuration, Timestamp};
use rust_decimal::Decimal;

use crate::session::{ClosureKind, SessionCalendar};
use crate::types::{FeedHealth, MarketEvent};

/// Minimum number of prices needed before a new price can be classified.
///
/// A one- or two-sample window has no spread to measure, so everything is
/// accepted until the third price arrives.
pub const MIN_MAD_SAMPLES: usize = 3;

/// Penalty subtracted per missing sequence number, before the configured cap.
pub const GAP_PENALTY_PER_GAP: Decimal = Decimal::from_parts(5, 0, 0, false, 0);

/// Largest staleness penalty a still-connected feed can accrue.
///
/// A disconnected feed loses the whole score instead; see the module formula.
pub const MAX_STALENESS_PENALTY: Decimal = Decimal::from_parts(50, 0, 0, false, 0);

/// Penalty subtracted per price currently flagged as a `MAD` outlier.
pub const OUTLIER_PENALTY: Decimal = Decimal::from_parts(10, 0, 0, false, 0);

/// Cap on the total outlier penalty.
pub const MAX_OUTLIER_PENALTY: Decimal = Decimal::from_parts(30, 0, 0, false, 0);

/// Penalty subtracted when a symbol's live venues diverge beyond the threshold.
pub const DIVERGENCE_PENALTY: Decimal = Decimal::from_parts(20, 0, 0, false, 0);

/// Full latency penalty, reached at twice the configured budget.
pub const MAX_LATENCY_PENALTY: Decimal = Decimal::from_parts(10, 0, 0, false, 0);

/// Scale that turns a `MAD` into a robust standard-deviation estimate.
const MAD_TO_SIGMA: Decimal = Decimal::from_parts(14_826, 0, 0, false, 4);

/// Relative deviation treated as significant when a window has `MAD = 0`.
///
/// One basis point, `0.0001` of the median. Documented in the module formula.
const MAD_ZERO_RELATIVE_EPSILON: Decimal = Decimal::from_parts(1, 0, 0, false, 4);

/// Score ceiling and maximum possible penalty.
const HUNDRED: Decimal = Decimal::from_parts(100, 0, 0, false, 0);

/// Reasons a [`QualityConfig`] is rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum QualityConfigError {
    /// `stale_after` must be strictly positive.
    #[error("stale_after must be positive")]
    StaleNotPositive,
    /// `disconnect_after` must be strictly greater than `stale_after`.
    #[error(
        "disconnect_after ({disconnect_ms} ms) must be greater than stale_after ({stale_ms} ms)"
    )]
    DisconnectNotAfterStale {
        /// The rejected `stale_after`, in milliseconds.
        stale_ms: i128,
        /// The rejected `disconnect_after`, in milliseconds.
        disconnect_ms: i128,
    },
    /// The latency budget must be at least one millisecond.
    #[error("latency_budget_ms must be at least 1")]
    LatencyBudgetZero,
    /// The `MAD` window must hold at least [`MIN_MAD_SAMPLES`] prices.
    #[error("mad_window ({window}) must be at least {minimum}")]
    WindowTooSmall {
        /// The rejected window size.
        window: usize,
        /// The smallest accepted window size.
        minimum: usize,
    },
    /// The robust-deviation multiple must be strictly positive.
    #[error("mad_k must be positive")]
    MadKNotPositive,
    /// The divergence threshold must be strictly positive.
    #[error("divergence_bps must be positive")]
    DivergenceNotPositive,
    /// The gap-penalty cap must be inside `0..=100` score points.
    #[error("max_gap_penalty ({max_gap_penalty}) must be between 0 and 100")]
    GapPenaltyOutOfRange {
        /// The rejected cap.
        max_gap_penalty: Decimal,
    },
}

/// Tunables for [`QualityMonitor`].
///
/// Every knob is explicit and validated: the monitor applies no implicit
/// defaults, so a score is reproducible from the configuration stored with it.
/// Build one with [`QualityConfig::new`] or construct the struct directly and
/// call [`QualityConfig::validate`]. [`QualityMonitor::new`] validates again, so
/// an invalid configuration can never drive a health record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualityConfig {
    /// Time since the freshness anchor after which a feed is `STALE`.
    pub stale_after: SignedDuration,
    /// Time since the freshness anchor after which a feed is `DISCONNECTED`.
    ///
    /// Must be strictly greater than [`QualityConfig::stale_after`].
    pub disconnect_after: SignedDuration,
    /// End-to-end latency budget in milliseconds.
    ///
    /// Must be at least one. Latency beyond it subtracts up to
    /// [`MAX_LATENCY_PENALTY`] from the score.
    pub latency_budget_ms: u32,
    /// Number of prices in the rolling window used for outlier detection.
    ///
    /// Must be at least [`MIN_MAD_SAMPLES`]. The window is a bounded
    /// [`VecDeque`], so memory is capped by this value.
    pub mad_window: usize,
    /// Robust-deviation multiple above which a price is an outlier.
    ///
    /// Must be strictly positive.
    pub mad_k: Decimal,
    /// Cross-venue spread in basis points above which a symbol is divergent.
    ///
    /// Must be strictly positive.
    pub divergence_bps: Decimal,
    /// Cap on the sequence-gap penalty, in score points.
    ///
    /// Must be inside `0..=100`.
    pub max_gap_penalty: Decimal,
}

impl QualityConfig {
    /// Builds and validates a configuration.
    ///
    /// # Errors
    ///
    /// Returns the first [`QualityConfigError`] the values violate.
    pub fn new(
        stale_after: SignedDuration,
        disconnect_after: SignedDuration,
        latency_budget_ms: u32,
        mad_window: usize,
        mad_k: Decimal,
        divergence_bps: Decimal,
        max_gap_penalty: Decimal,
    ) -> Result<Self, QualityConfigError> {
        let config = Self {
            stale_after,
            disconnect_after,
            latency_budget_ms,
            mad_window,
            mad_k,
            divergence_bps,
            max_gap_penalty,
        };
        config.validate()?;
        Ok(config)
    }

    /// Re-checks every invariant of the configuration.
    ///
    /// # Errors
    ///
    /// Returns the first [`QualityConfigError`] the values violate:
    /// non-positive durations, `disconnect_after <= stale_after`, a zero
    /// latency budget, a window smaller than [`MIN_MAD_SAMPLES`], a
    /// non-positive `mad_k` or divergence threshold, or a gap-penalty cap
    /// outside `0..=100`.
    pub fn validate(&self) -> Result<(), QualityConfigError> {
        let stale_ms = self.stale_after.as_millis();
        if stale_ms <= 0 {
            return Err(QualityConfigError::StaleNotPositive);
        }
        let disconnect_ms = self.disconnect_after.as_millis();
        if disconnect_ms <= stale_ms {
            return Err(QualityConfigError::DisconnectNotAfterStale {
                stale_ms,
                disconnect_ms,
            });
        }
        if self.latency_budget_ms == 0 {
            return Err(QualityConfigError::LatencyBudgetZero);
        }
        if self.mad_window < MIN_MAD_SAMPLES {
            return Err(QualityConfigError::WindowTooSmall {
                window: self.mad_window,
                minimum: MIN_MAD_SAMPLES,
            });
        }
        if self.mad_k <= Decimal::ZERO {
            return Err(QualityConfigError::MadKNotPositive);
        }
        if self.divergence_bps <= Decimal::ZERO {
            return Err(QualityConfigError::DivergenceNotPositive);
        }
        if self.max_gap_penalty < Decimal::ZERO || self.max_gap_penalty > HUNDRED {
            return Err(QualityConfigError::GapPenaltyOutOfRange {
                max_gap_penalty: self.max_gap_penalty,
            });
        }
        Ok(())
    }
}

/// One price retained in a feed's rolling `MAD` window.
#[derive(Debug, Clone, Copy)]
struct PriceSample {
    /// The observed price.
    price: Decimal,
    /// Whether the price was classified as an outlier when it arrived.
    outlier: bool,
}

/// Mutable quality state for one symbol and venue.
#[derive(Debug, Clone, Default)]
struct VenueState {
    /// Venue timestamp of the most recent event, or `None` when it carried none.
    last_event_at: Option<Timestamp>,
    /// Local receipt time of the most recent event.
    last_received_at: Option<Timestamp>,
    /// Last accepted sequence number.
    last_sequence: Option<u64>,
    /// Missing sequence numbers observed since the feed started.
    sequence_gaps: u64,
    /// Venue restarts recorded explicitly by the caller.
    sequence_resets: u64,
    /// Last measured end-to-end latency.
    latency_ms: u32,
    /// Latest price, used for cross-venue divergence.
    latest_price: Option<Decimal>,
    /// Bounded rolling window of recent prices.
    window: VecDeque<PriceSample>,
    /// Number of outliers currently inside `window`.
    outliers: u32,
}

impl VenueState {
    /// The freshness anchor: the later of the two event timestamps.
    fn anchor(&self) -> Option<Timestamp> {
        match (self.last_event_at, self.last_received_at) {
            (Some(event), Some(received)) => Some(event.max(received)),
            (event, received) => event.or(received),
        }
    }
}

/// A detected cross-venue divergence for one symbol.
#[derive(Debug, Clone)]
struct Divergence {
    /// Spread between the highest and lowest live price, in basis points.
    bps: Decimal,
    /// Venue quoting the lowest live price.
    low: ProviderId,
    /// Venue quoting the highest live price.
    high: ProviderId,
    /// Every live venue for the symbol.
    venues: Vec<ProviderId>,
}

/// Observes market data and computes [`FeedHealth`] per symbol and venue.
///
/// The monitor never reads the wall clock and never mutates a market event. It
/// has no I/O, so it is safe to run in replay, tests and the live engine.
///
/// ```rust
/// use ap_core::enums::{FeedStatus, ProviderId};
/// use ap_data::quality::{QualityConfig, QualityMonitor};
/// use jiff::{SignedDuration, Timestamp};
/// use rust_decimal::Decimal;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let config = QualityConfig::new(
///     SignedDuration::from_secs(5),
///     SignedDuration::from_secs(15),
///     250,
///     32,
///     Decimal::from(6),
///     Decimal::from(10),
///     Decimal::from(30),
/// )?;
/// let monitor = QualityMonitor::new(config, None)?;
/// let now = Timestamp::from_millisecond(1_767_225_600_000)?;
/// let health = monitor.health("BTC/USD", ProviderId::Kraken, now);
/// assert_eq!(health.status, FeedStatus::Unavailable, "no event observed yet");
/// assert_eq!(health.quality_score, 0.0);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct QualityMonitor {
    config: QualityConfig,
    calendar: Option<SessionCalendar>,
    feeds: BTreeMap<String, BTreeMap<ProviderId, VenueState>>,
}

impl QualityMonitor {
    /// Creates a monitor for `config`, optionally with a session calendar.
    ///
    /// `calendar` applies to every symbol this monitor observes. Use one monitor
    /// per venue family when symbols trade on different calendars.
    ///
    /// # Errors
    ///
    /// Returns [`QualityConfigError`] when `config` fails
    /// [`QualityConfig::validate`]. An invalid configuration is never stored.
    pub fn new(
        config: QualityConfig,
        calendar: Option<SessionCalendar>,
    ) -> Result<Self, QualityConfigError> {
        config.validate()?;
        Ok(Self {
            config,
            calendar,
            feeds: BTreeMap::new(),
        })
    }

    /// The validated configuration the monitor runs with.
    #[must_use]
    pub const fn config(&self) -> &QualityConfig {
        &self.config
    }

    /// Observes one market event.
    ///
    /// [`MarketEvent::FeedHealth`] is ignored: it is this monitor's output, and
    /// feeding it back would let a stale health record extend its own liveness.
    /// Malformed optional fields are treated as absent; nothing here panics.
    pub fn observe(&mut self, event: &MarketEvent) {
        match event {
            MarketEvent::Tick(tick) => self.record(
                &tick.symbol,
                tick.venue,
                tick.venue_time,
                tick.received_at,
                tick.sequence,
                tick.last
                    .map(Price::amount)
                    .or_else(|| mid(tick.bid, tick.ask)),
            ),
            MarketEvent::Trade(trade) => self.record(
                &trade.symbol,
                trade.venue,
                trade.venue_time,
                trade.received_at,
                trade.sequence,
                Some(trade.price.amount()),
            ),
            MarketEvent::BookSnapshot(book) => self.record(
                &book.symbol,
                book.venue,
                book.venue_time,
                book.received_at,
                None,
                mid(book.best_bid(), book.best_ask()),
            ),
            MarketEvent::BookDelta(delta) => self.record(
                &delta.symbol,
                delta.venue,
                delta.venue_time,
                delta.received_at,
                delta.sequence,
                None,
            ),
            MarketEvent::Bar(bar) => self.record(
                &bar.symbol,
                bar.venue,
                None,
                bar.received_at,
                None,
                Some(bar.close.amount()),
            ),
            MarketEvent::FeedHealth(_) => {}
        }
    }

    /// Computes the health of one feed at `now`.
    ///
    /// An unknown symbol or venue reports `UNAVAILABLE` with a score of 0 and a
    /// `no data observed` note.
    #[must_use]
    pub fn health(&self, symbol: &str, venue: ProviderId, now: Timestamp) -> FeedHealth {
        let state = self.feeds.get(symbol).and_then(|venues| venues.get(&venue));
        let closure = self.closure_at(now);
        let status = match state {
            None => FeedStatus::Unavailable,
            Some(_) if closure.is_some() => FeedStatus::Unavailable,
            Some(state) => self.freshness(state, now),
        };
        let divergence = self.divergence(symbol, now);
        let divergent = divergence
            .as_ref()
            .is_some_and(|found| found.venues.contains(&venue));
        let (last_event_at, last_received_at, sequence_gaps, latency_ms) = match state {
            Some(state) => (
                state.last_event_at,
                state.last_received_at,
                state.sequence_gaps,
                state.latency_ms,
            ),
            None => (None, None, 0, 0),
        };
        let quality_score = match state {
            Some(state) => self.score(state, now, status, closure, divergent),
            None => 0.0,
        };
        FeedHealth {
            venue,
            symbol: Some(symbol.to_owned()),
            status,
            last_event_at,
            last_received_at,
            sequence_gaps,
            latency_ms,
            quality_score: FeedHealth::clamp_quality_score(quality_score),
            error: self.describe(status, closure, divergence.as_ref(), divergent, state, now),
        }
    }

    /// Computes every tracked feed's health at `now`.
    ///
    /// Records are ordered by symbol, then by venue, so the output is stable
    /// across runs and platforms.
    #[must_use]
    pub fn health_all(&self, now: Timestamp) -> Vec<FeedHealth> {
        self.feeds
            .iter()
            .flat_map(|(symbol, venues)| {
                venues
                    .keys()
                    .map(move |venue| self.health(symbol, *venue, now))
            })
            .collect()
    }

    /// Records that `venue` restarted its sequence numbering for `symbol`.
    ///
    /// The next sequenced event starts a new expectation instead of being read
    /// as a backwards jump, and the reset is observable through
    /// [`QualityMonitor::sequence_resets`]. The price window is untouched; use
    /// [`QualityMonitor::reset_window`] when the restart also invalidates prices.
    pub fn note_venue_reset(&mut self, symbol: &str, venue: ProviderId) {
        let state = self
            .feeds
            .entry(symbol.to_owned())
            .or_default()
            .entry(venue)
            .or_default();
        state.last_sequence = None;
        state.sequence_resets = state.sequence_resets.saturating_add(1);
    }

    /// How many venue restarts the caller has recorded for one feed.
    #[must_use]
    pub fn sequence_resets(&self, symbol: &str, venue: ProviderId) -> u64 {
        self.feeds
            .get(symbol)
            .and_then(|venues| venues.get(&venue))
            .map_or(0, |state| state.sequence_resets)
    }

    /// Discards the rolling price window and the outlier count for one feed.
    ///
    /// Use it after a venue restart or a resync that makes old prices
    /// incomparable. Sequence state is untouched; call
    /// [`QualityMonitor::note_venue_reset`] for that.
    pub fn reset_window(&mut self, symbol: &str, venue: ProviderId) {
        if let Some(state) = self
            .feeds
            .get_mut(symbol)
            .and_then(|venues| venues.get_mut(&venue))
        {
            state.window.clear();
            state.outliers = 0;
        }
    }

    /// Records one reading into the feed state.
    fn record(
        &mut self,
        symbol: &str,
        venue: ProviderId,
        venue_time: Option<Timestamp>,
        received_at: Timestamp,
        sequence: Option<u64>,
        price: Option<Decimal>,
    ) {
        let config = &self.config;
        let state = self
            .feeds
            .entry(symbol.to_owned())
            .or_default()
            .entry(venue)
            .or_default();
        state.last_event_at = venue_time;
        state.last_received_at = Some(received_at);
        if let Some(venue_time) = venue_time {
            state.latency_ms = latency_ms(received_at, venue_time);
        }
        if let Some(sequence) = sequence {
            update_sequence(state, sequence);
        }
        if let Some(price) = price {
            update_price(state, price, config);
        }
    }

    /// Status from the timestamps alone, without the calendar.
    fn freshness(&self, state: &VenueState, now: Timestamp) -> FeedStatus {
        let Some(anchor) = state.anchor() else {
            return FeedStatus::Unavailable;
        };
        let age = now.duration_since(anchor);
        if age <= self.config.stale_after {
            FeedStatus::Live
        } else if age <= self.config.disconnect_after {
            FeedStatus::Stale
        } else {
            FeedStatus::Disconnected
        }
    }

    /// The expected closure at `now`, when a calendar is configured.
    fn closure_at(&self, now: Timestamp) -> Option<ClosureKind> {
        self.calendar
            .as_ref()
            .and_then(|calendar| calendar.closed_by_calendar(now))
    }

    /// Detects cross-venue divergence for `symbol` at `now`.
    fn divergence(&self, symbol: &str, now: Timestamp) -> Option<Divergence> {
        let venues = self.feeds.get(symbol)?;
        let mut live: Vec<(ProviderId, Decimal)> = venues
            .iter()
            .filter(|(_, state)| {
                self.closure_at(now).is_none() && self.freshness(state, now) == FeedStatus::Live
            })
            .filter_map(|(venue, state)| state.latest_price.map(|price| (*venue, price)))
            .collect();
        if live.len() < 2 {
            return None;
        }
        live.sort_by_key(|left| left.1);
        let low = *live.first()?;
        let high = *live.last()?;
        let midpoint = low
            .1
            .checked_add(high.1)
            .and_then(|sum| sum.checked_div(Decimal::TWO))?;
        if midpoint <= Decimal::ZERO {
            return None;
        }
        let spread = high.1.checked_sub(low.1)?.abs();
        let bps = spread
            .checked_div(midpoint)?
            .checked_mul(Decimal::ONE_HUNDRED)?
            .checked_mul(HUNDRED)?;
        if bps <= self.config.divergence_bps {
            return None;
        }
        Some(Divergence {
            bps,
            low: low.0,
            high: high.0,
            venues: live.iter().map(|(venue, _)| *venue).collect(),
        })
    }

    /// Computes the documented 0..=100 quality score.
    fn score(
        &self,
        state: &VenueState,
        now: Timestamp,
        status: FeedStatus,
        closure: Option<ClosureKind>,
        divergent: bool,
    ) -> f64 {
        let mut penalty = Decimal::ZERO;

        penalty += if closure.is_some() && status == FeedStatus::Unavailable {
            Decimal::ZERO
        } else {
            match status {
                FeedStatus::Stale => MAX_STALENESS_PENALTY * self.stale_fraction(state, now),
                FeedStatus::Disconnected | FeedStatus::Unavailable => HUNDRED,
                _ => Decimal::ZERO,
            }
        };

        let gap_penalty = (Decimal::from(state.sequence_gaps) * GAP_PENALTY_PER_GAP)
            .min(self.config.max_gap_penalty);
        penalty += gap_penalty;

        let outlier_penalty =
            (Decimal::from(state.outliers) * OUTLIER_PENALTY).min(MAX_OUTLIER_PENALTY);
        penalty += outlier_penalty;

        if divergent {
            penalty += DIVERGENCE_PENALTY;
        }

        let budget = self.config.latency_budget_ms;
        if state.latency_ms > budget {
            let overage = Decimal::from(state.latency_ms - budget);
            let ratio = (overage / Decimal::from(budget)).min(Decimal::ONE);
            penalty += MAX_LATENCY_PENALTY * ratio;
        }

        let score = HUNDRED - penalty.min(HUNDRED);
        FeedHealth::clamp_quality_score(score.as_f64())
    }

    /// Position of the age between `stale_after` and `disconnect_after`, in `0..=1`.
    fn stale_fraction(&self, state: &VenueState, now: Timestamp) -> Decimal {
        let Some(anchor) = state.anchor() else {
            return Decimal::ONE;
        };
        let age = i64::try_from(now.duration_since(anchor).as_millis())
            .unwrap_or(i64::MAX)
            .max(0);
        let stale_millis = i64::try_from(self.config.stale_after.as_millis()).unwrap_or(i64::MAX);
        let disconnect_millis =
            i64::try_from(self.config.disconnect_after.as_millis()).unwrap_or(i64::MAX);
        let span = disconnect_millis.saturating_sub(stale_millis).max(1);
        let overage = age.saturating_sub(stale_millis).min(span);
        Decimal::from(overage) / Decimal::from(span)
    }

    /// Builds the sanitized note attached to a health record.
    fn describe(
        &self,
        status: FeedStatus,
        closure: Option<ClosureKind>,
        divergence: Option<&Divergence>,
        divergent: bool,
        state: Option<&VenueState>,
        now: Timestamp,
    ) -> Option<String> {
        let mut notes: Vec<String> = Vec::new();
        if state.is_none() {
            notes.push("no data observed".to_owned());
        }
        if let Some(kind) = closure {
            notes.push(format!("expected closure: {}", kind.as_str()));
        }
        if matches!(status, FeedStatus::Stale | FeedStatus::Disconnected)
            && let Some(state) = state
            && let Some(anchor) = state.anchor()
        {
            let age = now.duration_since(anchor).as_millis().max(0);
            notes.push(format!(
                "no event for {age} ms (stale after {} ms, disconnect after {} ms)",
                self.config.stale_after.as_millis(),
                self.config.disconnect_after.as_millis()
            ));
        }
        if divergent && let Some(divergence) = divergence {
            notes.push(format!(
                "cross-venue divergence: {:.1} bps between {:?} and {:?}",
                divergence.bps, divergence.low, divergence.high
            ));
        }
        if notes.is_empty() {
            None
        } else {
            Some(notes.join("; "))
        }
    }
}

/// Midpoint of a two-sided quote, when both sides are present.
fn mid(bid: Option<Price>, ask: Option<Price>) -> Option<Decimal> {
    let bid = bid?.amount();
    let ask = ask?.amount();
    bid.checked_add(ask)?.checked_div(Decimal::TWO)
}

/// End-to-end latency in milliseconds, saturating at [`u32::MAX`] and at 0.
///
/// A negative difference is venue clock skew, not negative latency.
fn latency_ms(received_at: Timestamp, venue_time: Timestamp) -> u32 {
    let millis = received_at.duration_since(venue_time).as_millis().max(0);
    u32::try_from(millis).unwrap_or(u32::MAX)
}

/// Applies one sequence observation to the feed state.
fn update_sequence(state: &mut VenueState, sequence: u64) {
    match state.last_sequence {
        None => state.last_sequence = Some(sequence),
        Some(last) if sequence == last => {}
        Some(last) if sequence < last => {}
        Some(last) => {
            let expected = last.saturating_add(1);
            state.sequence_gaps = state
                .sequence_gaps
                .saturating_add(sequence.saturating_sub(expected));
            state.last_sequence = Some(sequence);
        }
    }
}

/// Applies one price to the rolling window and classifies it as an outlier.
fn update_price(state: &mut VenueState, price: Decimal, config: &QualityConfig) {
    let outlier =
        state.window.len() >= MIN_MAD_SAMPLES && is_outlier(&state.window, price, config.mad_k);
    if outlier {
        state.outliers = state.outliers.saturating_add(1);
    }
    if state.window.len() == config.mad_window
        && let Some(evicted) = state.window.pop_front()
        && evicted.outlier
    {
        state.outliers = state.outliers.saturating_sub(1);
    }
    state.window.push_back(PriceSample { price, outlier });
    state.latest_price = Some(price);
}

/// Whether `price` deviates from the window more than `k` robust sigmas.
///
/// Every step is checked: a price or deviation that does not fit the decimal
/// range is treated as not classifiable rather than panicking.
fn is_outlier(window: &VecDeque<PriceSample>, price: Decimal, k: Decimal) -> bool {
    let prices: Vec<Decimal> = window.iter().map(|sample| sample.price).collect();
    let center = median(&prices);
    let mad = median_absolute_deviation(&prices, center);
    let Some(deviation) = price.checked_sub(center).map(|value| value.abs()) else {
        return false;
    };
    let threshold = if mad.is_zero() {
        center.abs().checked_mul(MAD_ZERO_RELATIVE_EPSILON)
    } else {
        k.checked_mul(MAD_TO_SIGMA)
            .and_then(|scaled| scaled.checked_mul(mad))
    };
    threshold.is_some_and(|threshold| deviation > threshold)
}

/// Median of a price slice; zero for an empty slice.
fn median(values: &[Decimal]) -> Decimal {
    let mut sorted = values.to_vec();
    sorted.sort();
    if sorted.is_empty() {
        return Decimal::ZERO;
    }
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        return sorted.get(middle).copied().unwrap_or(Decimal::ZERO);
    }
    let lower = middle
        .checked_sub(1)
        .and_then(|index| sorted.get(index))
        .copied();
    let upper = sorted.get(middle).copied();
    match (lower, upper) {
        (Some(lower), Some(upper)) => lower
            .checked_add(upper)
            .and_then(|sum| sum.checked_div(Decimal::TWO))
            .unwrap_or(Decimal::ZERO),
        _ => Decimal::ZERO,
    }
}

/// Median absolute deviation of `values` around `center`.
fn median_absolute_deviation(values: &[Decimal], center: Decimal) -> Decimal {
    let deviations: Vec<Decimal> = values
        .iter()
        .filter_map(|value| value.checked_sub(center).map(|difference| difference.abs()))
        .collect();
    median(&deviations)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn median_handles_odd_even_and_empty_slices() {
        assert_eq!(median(&[]), Decimal::ZERO);
        assert_eq!(median(&[Decimal::from(3)]), Decimal::from(3));
        assert_eq!(
            median(&[Decimal::from(3), Decimal::from(1), Decimal::from(2)]),
            Decimal::from(2)
        );
        assert_eq!(
            median(&[
                Decimal::from(1),
                Decimal::from(2),
                Decimal::from(3),
                Decimal::from(4)
            ]),
            Decimal::from(25) / Decimal::from(10)
        );
    }

    #[test]
    fn latency_never_goes_negative_and_saturates() {
        let base = Timestamp::from_millisecond(1_767_225_600_000).expect("instant");
        assert_eq!(latency_ms(base, base), 0);
        assert_eq!(
            latency_ms(
                base.checked_add(SignedDuration::from_millis(250))
                    .expect("instant"),
                base
            ),
            250
        );
        assert_eq!(
            latency_ms(
                base,
                base.checked_add(SignedDuration::from_millis(250))
                    .expect("instant")
            ),
            0,
            "a venue clock ahead of local time is skew, not latency"
        );
        assert_eq!(
            latency_ms(
                base.checked_add(SignedDuration::from_secs(5_000_000))
                    .expect("instant"),
                base
            ),
            u32::MAX
        );
    }
}
