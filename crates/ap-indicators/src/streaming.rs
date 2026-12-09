//! Single-pass streaming versions of every batch indicator.
//!
//! The batch functions in [`crate::trend`], [`crate::volatility`],
//! [`crate::momentum`], [`crate::volume`], and [`crate::stats`] are the parity
//! contract. Each stream here consumes closed candles one at a time and returns
//! the value the batch function produces at the same index, including the
//! warm-up `None` slots and the reference's edge sentinels.
//!
//! State is bounded: a windowed indicator keeps a ring buffer of at most its
//! period plus a running sum or recurrence value, and the cumulative indicators
//! keep one or two totals. Nothing replays the batch function over the history,
//! and no stream reads a future bar.
//!
//! Candle-driven streams implement [`StreamingIndicator`]. The two statistical
//! series expose scalar `update` methods instead because their batch
//! counterparts take plain numeric slices rather than candles.

use std::collections::VecDeque;

use ap_core::types::Candle;

use crate::CandleView;
use crate::stats::clamp_correlation;
use crate::trend::TrendDirection;

/// A stateful indicator that consumes closed candles one at a time.
///
/// Every implementation is strictly causal: the value returned for a bar
/// depends only on the bars seen so far. Feeding a stream a prefix of a series
/// therefore produces exactly the values that the full run produces for that
/// prefix.
#[allow(clippy::module_name_repetitions)] // the trait name is fixed by the Phase 3 interface
pub trait StreamingIndicator {
    /// Per-bar output. Multi-value indicators return a struct whose fields
    /// match the batch function's series, each `None` during warm-up.
    type Output;

    /// Consumes one closed candle and returns its indicator value.
    fn update(&mut self, candle: &Candle) -> Self::Output;
}

/// Fixed-capacity FIFO used as a sliding window, oldest value first.
#[derive(Debug, Clone)]
struct Ring<T> {
    values: VecDeque<T>,
    capacity: usize,
}

impl<T> Ring<T> {
    fn new(capacity: usize) -> Self {
        Self {
            values: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    /// Whether the window holds a full period of values.
    ///
    /// A zero-capacity window is never full, which keeps `period == 0`
    /// degenerate cases from looking like a complete window.
    fn is_full(&self) -> bool {
        self.capacity > 0 && self.values.len() == self.capacity
    }

    fn front(&self) -> Option<&T> {
        self.values.front()
    }

    fn iter(&self) -> std::collections::vec_deque::Iter<'_, T> {
        self.values.iter()
    }

    /// Appends a value, dropping the oldest one once the window is full.
    fn push(&mut self, value: T) {
        if self.capacity == 0 {
            return;
        }
        if self.values.len() == self.capacity {
            self.values.pop_front();
        }
        self.values.push_back(value);
    }
}

/// Converts a window length into the dimensionless divisor used by the
/// reference arithmetic.
#[allow(clippy::cast_precision_loss)]
fn period_f64(period: usize) -> f64 {
    period as f64
}

/// Rounds a non-negative float to a count, matching `Math.round` for the
/// non-negative square roots used here.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn round_to_usize(value: f64) -> usize {
    value.round() as usize
}

// ---------------------------------------------------------------------------
// trend
// ---------------------------------------------------------------------------

/// Streaming simple moving average, matching [`crate::trend::sma`].
#[derive(Debug, Clone)]
pub struct SmaStream {
    core: SmaCore,
}

impl SmaStream {
    /// Creates a simple moving average stream over `period` closes.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            core: SmaCore::rebuilt(period),
        }
    }
}

impl StreamingIndicator for SmaStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        self.core.push(CandleView::from_candle(candle).close)
    }
}

/// Number of sliding-window updates between exact rebuilds of a running sum.
///
/// Every incremental update adds rounding error, and a long stream lets it
/// accumulate without bound. Rebuilding every 256 updates keeps the worst-case
/// relative drift at a few dozen ulps while recomputation stays negligible.
const SUM_RECOMPUTE_INTERVAL: usize = 256;

/// Running-sum simple moving average shared by the other windowed streams.
///
/// The sum is maintained incrementally, but with [`SumPolicy::Rebuilt`] it is
/// rebuilt from the ring buffer every `SUM_RECOMPUTE_INTERVAL` updates. A pure
/// subtract-then-add update rounds twice per bar, and the error accumulates
/// linearly: over 100k bars it can dwarf the true sum, especially once a large
/// value leaves a window of much smaller ones. Rebuilding bounds the drift to
/// a single interval of roundings while keeping the per-bar cost `O(1)`
/// amortised.
#[derive(Debug, Clone)]
struct SmaCore {
    period: usize,
    divisor: f64,
    sum: f64,
    window: Ring<f64>,
    updates_since_recompute: usize,
    policy: SumPolicy,
}

/// How a [`SmaCore`] maintains its running sum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SumPolicy {
    /// Reproduce the reference's `sum += value; if full { sum -= oldest }`
    /// accumulation order exactly. Required where an ulp-level difference is
    /// amplified downstream: CCI divides by the mean deviation, which can
    /// approach zero, so its mean must be bit-identical to `crate::trend::sma`.
    ReferenceOrder,
    /// Rebuild the sum from the ring buffer every `SUM_RECOMPUTE_INTERVAL`
    /// updates. Used where the mean is emitted (or feeds a band) directly, so
    /// drift would show up in the result but no denominator can amplify it.
    Rebuilt,
}

impl SmaCore {
    fn reference(period: usize) -> Self {
        Self::with_policy(period, SumPolicy::ReferenceOrder)
    }

    fn rebuilt(period: usize) -> Self {
        Self::with_policy(period, SumPolicy::Rebuilt)
    }

    fn with_policy(period: usize, policy: SumPolicy) -> Self {
        Self {
            period,
            divisor: period_f64(period),
            sum: 0.0,
            window: Ring::new(period),
            updates_since_recompute: 0,
            policy,
        }
    }

    /// Matches the reference's `sum += value; if full { sum -= oldest }`
    /// accumulation order, which keeps the floating-point result identical.
    ///
    /// A [`SumPolicy::Rebuilt`] core rebuilds the sum at the first full window
    /// and then every `SUM_RECOMPUTE_INTERVAL` updates, trading a few ulps of
    /// agreement with the reference's running sum for a bounded distance from
    /// the exact window sum.
    fn push(&mut self, value: f64) -> Option<f64> {
        if self.period == 0 {
            return None;
        }
        let was_full = self.window.is_full();
        self.sum += value;
        if was_full && let Some(oldest) = self.window.front().copied() {
            self.sum -= oldest;
        }
        self.window.push(value);

        if self.policy == SumPolicy::Rebuilt {
            if !was_full {
                // Warm-up appends values in the same order an exact sum would,
                // so the running sum is exact; the recompute countdown starts
                // once the window is full.
                self.updates_since_recompute = 0;
            } else if self.updates_since_recompute + 1 >= SUM_RECOMPUTE_INTERVAL {
                self.sum = self.window.iter().sum();
                self.updates_since_recompute = 0;
            } else {
                self.updates_since_recompute += 1;
            }
        }

        if self.window.is_full() {
            Some(self.sum / self.divisor)
        } else {
            None
        }
    }
}

/// Streaming exponential moving average, matching [`crate::trend::ema`].
#[derive(Debug, Clone)]
pub struct EmaStream {
    core: EmaCore,
}

impl EmaStream {
    /// Creates an EMA stream over `period` closes, seeded with the simple
    /// average of the first `period` closes.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            core: EmaCore::new(period),
        }
    }
}

impl StreamingIndicator for EmaStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        self.core.push(CandleView::from_candle(candle).close)
    }
}

/// Simple-average-seeded exponential moving average recurrence.
#[derive(Debug, Clone)]
struct EmaCore {
    period: usize,
    smoothing: f64,
    seen: usize,
    seed_sum: f64,
    previous: Option<f64>,
}

impl EmaCore {
    fn new(period: usize) -> Self {
        let smoothing = if period == 0 {
            0.0
        } else {
            2.0 / (period_f64(period) + 1.0)
        };
        Self {
            period,
            smoothing,
            seen: 0,
            seed_sum: 0.0,
            previous: None,
        }
    }

    fn push(&mut self, value: f64) -> Option<f64> {
        if self.period == 0 {
            return None;
        }
        if let Some(previous) = self.previous {
            let next = value * self.smoothing + previous * (1.0 - self.smoothing);
            self.previous = Some(next);
            return Some(next);
        }
        self.seed_sum += value;
        self.seen += 1;
        if self.seen == self.period {
            let seed_average = self.seed_sum / period_f64(self.period);
            self.previous = Some(seed_average);
            Some(seed_average)
        } else {
            None
        }
    }
}

/// Streaming weighted moving average, matching [`crate::trend::wma`].
#[derive(Debug, Clone)]
pub struct WmaStream {
    core: WmaCore,
}

impl WmaStream {
    /// Creates a WMA stream over `period` closes.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            core: WmaCore::new(period),
        }
    }
}

impl StreamingIndicator for WmaStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        self.core.push(CandleView::from_candle(candle).close)
    }
}

/// Weighted moving average over a ring buffer.
///
/// The weighted sum is recomputed oldest to newest with the same weights the
/// reference uses, so the floating-point accumulation order is identical.
#[derive(Debug, Clone)]
struct WmaCore {
    period: usize,
    denominator: f64,
    window: Ring<f64>,
}

impl WmaCore {
    fn new(period: usize) -> Self {
        let denominator = period_f64(period.saturating_mul(period.saturating_add(1)) / 2);
        Self {
            period,
            denominator,
            window: Ring::new(period),
        }
    }

    fn push(&mut self, value: f64) -> Option<f64> {
        if self.period == 0 {
            return None;
        }
        self.window.push(value);
        if !self.window.is_full() {
            return None;
        }
        let mut weighted = 0.0;
        for (offset, &value) in self.window.iter().enumerate() {
            weighted += value * period_f64(offset + 1);
        }
        Some(weighted / self.denominator)
    }
}

/// Streaming Hull moving average, matching [`crate::trend::hma`].
#[derive(Debug, Clone)]
pub struct HmaStream {
    half: WmaCore,
    full: WmaCore,
    smoothing: WmaCore,
}

impl HmaStream {
    /// Creates a Hull moving average stream over `period` closes, using the
    /// reference's half and square-root smoothing periods.
    #[must_use]
    pub fn new(period: usize) -> Self {
        let half = period / 2;
        let half = if half < 2 { 2 } else { half };
        let smoothed = round_to_usize(period_f64(period).sqrt());
        let smoothed = if smoothed < 2 { 2 } else { smoothed };
        Self {
            half: WmaCore::new(half),
            full: WmaCore::new(period),
            smoothing: WmaCore::new(smoothed),
        }
    }
}

impl Default for HmaStream {
    fn default() -> Self {
        Self::new(20)
    }
}

impl StreamingIndicator for HmaStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        let close = CandleView::from_candle(candle).close;
        let half = self.half.push(close);
        let full = self.full.push(close);
        match (half, full) {
            (Some(half), Some(full)) => self.smoothing.push(2.0 * half - full),
            _ => None,
        }
    }
}

/// One Donchian channel observation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DonchianValue {
    /// Highest high of the trailing window, `None` during warm-up.
    pub upper: Option<f64>,
    /// Lowest low of the trailing window, `None` during warm-up.
    pub lower: Option<f64>,
}

/// Streaming Donchian channel, matching [`crate::trend::donchian`].
#[derive(Debug, Clone)]
pub struct DonchianStream {
    period: usize,
    window: Ring<(f64, f64)>,
}

impl DonchianStream {
    /// Creates a Donchian channel stream over `period` bars.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            period,
            window: Ring::new(period),
        }
    }
}

impl Default for DonchianStream {
    fn default() -> Self {
        Self::new(20)
    }
}

impl StreamingIndicator for DonchianStream {
    type Output = DonchianValue;

    fn update(&mut self, candle: &Candle) -> DonchianValue {
        let view = CandleView::from_candle(candle);
        if self.period == 0 {
            return DonchianValue {
                upper: None,
                lower: None,
            };
        }
        self.window.push((view.high, view.low));
        if !self.window.is_full() {
            return DonchianValue {
                upper: None,
                lower: None,
            };
        }
        let mut highest = f64::NEG_INFINITY;
        let mut lowest = f64::INFINITY;
        for &(high, low) in self.window.iter() {
            if high > highest {
                highest = high;
            }
            if low < lowest {
                lowest = low;
            }
        }
        DonchianValue {
            upper: Some(highest),
            lower: Some(lowest),
        }
    }
}

/// One Supertrend observation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SupertrendValue {
    /// Active band value, `None` until the ATR warm-up completes.
    pub line: Option<f64>,
    /// Active trend direction, `None` until the ATR warm-up completes.
    pub dir: Option<TrendDirection>,
}

/// Streaming Supertrend, matching [`crate::trend::supertrend`].
#[derive(Debug, Clone)]
pub struct SupertrendStream {
    multiplier: f64,
    atr: AtrCore,
    line: Option<f64>,
    upper_band: f64,
    lower_band: f64,
    trend: TrendDirection,
    previous_close: Option<f64>,
}

impl SupertrendStream {
    /// Creates a Supertrend stream with the reference's ATR period and band
    /// multiplier.
    #[must_use]
    pub fn new(period: usize, multiplier: f64) -> Self {
        Self {
            multiplier,
            atr: AtrCore::new(period),
            line: None,
            upper_band: 0.0,
            lower_band: 0.0,
            trend: TrendDirection::Up,
            previous_close: None,
        }
    }

    /// Applies the reference's band ratchet and direction flip for one bar.
    #[allow(clippy::manual_midpoint)] // `(high + low) / 2` order is parity-critical
    fn advance(
        &mut self,
        view: &CandleView,
        average: f64,
        previous_close: Option<f64>,
    ) -> SupertrendValue {
        let midpoint = (view.high + view.low) / 2.0;
        let basic_upper = midpoint + self.multiplier * average;
        let basic_lower = midpoint - self.multiplier * average;

        if self.line.is_none() || previous_close.is_none() {
            self.upper_band = basic_upper;
            self.lower_band = basic_lower;
            self.trend = if view.close >= midpoint {
                TrendDirection::Up
            } else {
                TrendDirection::Down
            };
        } else if let Some(previous_close) = previous_close {
            if basic_upper < self.upper_band || previous_close > self.upper_band {
                self.upper_band = basic_upper;
            }
            if basic_lower > self.lower_band || previous_close < self.lower_band {
                self.lower_band = basic_lower;
            }
            if self.trend == TrendDirection::Up && view.close < self.lower_band {
                self.trend = TrendDirection::Down;
            } else if self.trend == TrendDirection::Down && view.close > self.upper_band {
                self.trend = TrendDirection::Up;
            }
        }

        let line = if self.trend == TrendDirection::Up {
            self.lower_band
        } else {
            self.upper_band
        };
        self.line = Some(line);
        SupertrendValue {
            line: Some(line),
            dir: Some(self.trend),
        }
    }
}

impl Default for SupertrendStream {
    fn default() -> Self {
        Self::new(10, 3.0)
    }
}

impl StreamingIndicator for SupertrendStream {
    type Output = SupertrendValue;

    fn update(&mut self, candle: &Candle) -> SupertrendValue {
        let view = CandleView::from_candle(candle);
        let previous_close = self.previous_close;
        self.previous_close = Some(view.close);
        let Some(average) = self.atr.push(&view) else {
            return SupertrendValue {
                line: None,
                dir: None,
            };
        };
        self.advance(&view, average, previous_close)
    }
}

/// One Ichimoku observation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IchimokuValue {
    /// Conversion line (tenkan-sen), the 9-bar midpoint.
    pub tenkan: Option<f64>,
    /// Base line (kijun-sen), the 26-bar midpoint.
    pub kijun: Option<f64>,
}

/// Streaming Ichimoku conversion and base lines, matching
/// [`crate::trend::ichimoku`].
#[derive(Debug, Clone)]
pub struct IchimokuStream {
    tenkan_window: Ring<(f64, f64)>,
    kijun_window: Ring<(f64, f64)>,
}

impl IchimokuStream {
    /// Creates an Ichimoku stream with the reference's fixed 9/26 periods.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tenkan_window: Ring::new(9),
            kijun_window: Ring::new(26),
        }
    }
}

impl Default for IchimokuStream {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamingIndicator for IchimokuStream {
    type Output = IchimokuValue;

    fn update(&mut self, candle: &Candle) -> IchimokuValue {
        let view = CandleView::from_candle(candle);
        self.tenkan_window.push((view.high, view.low));
        self.kijun_window.push((view.high, view.low));
        IchimokuValue {
            tenkan: midpoint_of(&self.tenkan_window),
            kijun: midpoint_of(&self.kijun_window),
        }
    }
}

/// Rolling midpoint of the highest high and lowest low, matching the
/// reference's `(high + low) / 2` expression.
#[allow(clippy::manual_midpoint)] // order is parity-critical
fn midpoint_of(window: &Ring<(f64, f64)>) -> Option<f64> {
    if !window.is_full() {
        return None;
    }
    let mut highest = f64::NEG_INFINITY;
    let mut lowest = f64::INFINITY;
    for &(high, low) in window.iter() {
        if high > highest {
            highest = high;
        }
        if low < lowest {
            lowest = low;
        }
    }
    Some((highest + lowest) / 2.0)
}

// ---------------------------------------------------------------------------
// volatility
// ---------------------------------------------------------------------------

/// One Bollinger Bands observation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BollingerValue {
    /// Upper band, `None` during warm-up.
    pub upper: Option<f64>,
    /// Middle band (simple moving average), `None` during warm-up.
    pub middle: Option<f64>,
    /// Lower band, `None` during warm-up.
    pub lower: Option<f64>,
}

/// Streaming Bollinger Bands, matching [`crate::volatility::bollinger`].
#[derive(Debug, Clone)]
pub struct BollingerStream {
    period: usize,
    multiplier: f64,
    mean: SmaCore,
    window: Ring<f64>,
}

impl BollingerStream {
    /// Creates a Bollinger stream over `period` closes with the given standard
    /// deviation multiplier.
    #[must_use]
    pub fn new(period: usize, std_dev_multiplier: f64) -> Self {
        Self {
            period,
            multiplier: std_dev_multiplier,
            mean: SmaCore::rebuilt(period),
            window: Ring::new(period),
        }
    }
}

impl Default for BollingerStream {
    fn default() -> Self {
        Self::new(20, 2.0)
    }
}

impl StreamingIndicator for BollingerStream {
    type Output = BollingerValue;

    fn update(&mut self, candle: &Candle) -> BollingerValue {
        let close = CandleView::from_candle(candle).close;
        if self.period == 0 {
            return BollingerValue {
                upper: None,
                middle: None,
                lower: None,
            };
        }
        let middle = self.mean.push(close);
        self.window.push(close);
        let Some(mean) = middle else {
            return BollingerValue {
                upper: None,
                middle: None,
                lower: None,
            };
        };
        let mut sum_of_squares = 0.0;
        for &value in self.window.iter() {
            let delta = value - mean;
            sum_of_squares += delta * delta;
        }
        let deviation = (sum_of_squares / period_f64(self.period)).sqrt();
        BollingerValue {
            upper: Some(mean + self.multiplier * deviation),
            middle: Some(mean),
            lower: Some(mean - self.multiplier * deviation),
        }
    }
}

/// Streaming average true range, matching [`crate::volatility::atr`].
#[derive(Debug, Clone)]
pub struct AtrStream {
    core: AtrCore,
}

impl AtrStream {
    /// Creates an ATR stream over `period` bars.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            core: AtrCore::new(period),
        }
    }
}

impl Default for AtrStream {
    fn default() -> Self {
        Self::new(14)
    }
}

impl StreamingIndicator for AtrStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        self.core.push(&CandleView::from_candle(candle))
    }
}

/// Wilder-smoothed average true range shared by ATR, Supertrend, and Keltner.
#[derive(Debug, Clone)]
struct AtrCore {
    period: usize,
    bars: usize,
    previous_close: Option<f64>,
    seed_sum: f64,
    average: Option<f64>,
}

impl AtrCore {
    fn new(period: usize) -> Self {
        Self {
            period,
            bars: 0,
            previous_close: None,
            seed_sum: 0.0,
            average: None,
        }
    }

    fn push(&mut self, view: &CandleView) -> Option<f64> {
        if self.period == 0 {
            self.previous_close = Some(view.close);
            return None;
        }
        // The reference seeds the average with the true ranges of bars
        // `1..=period`; bar 0 only supplies a previous close.
        let Some(previous_close) = self.previous_close else {
            self.previous_close = Some(view.close);
            return None;
        };
        let high_low = view.high - view.low;
        let high_close = (view.high - previous_close).abs();
        let low_close = (view.low - previous_close).abs();
        let true_range = high_low.max(high_close).max(low_close);
        self.previous_close = Some(view.close);

        if let Some(average) = self.average {
            let next =
                (average * period_f64(self.period - 1) + true_range) / period_f64(self.period);
            self.average = Some(next);
            return Some(next);
        }

        self.bars += 1;
        self.seed_sum += true_range;
        if self.bars == self.period {
            let average = self.seed_sum / period_f64(self.period);
            self.average = Some(average);
            Some(average)
        } else {
            None
        }
    }
}

/// One Keltner Channels observation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeltnerValue {
    /// Upper channel, `None` until both the EMA and ATR warm up.
    pub upper: Option<f64>,
    /// Lower channel, `None` until both the EMA and ATR warm up.
    pub lower: Option<f64>,
}

/// Streaming Keltner Channels, matching [`crate::volatility::keltner`].
#[derive(Debug, Clone)]
pub struct KeltnerStream {
    multiplier: f64,
    mean: EmaCore,
    atr: AtrCore,
}

impl KeltnerStream {
    /// Creates a Keltner stream over `period` bars with the given ATR
    /// multiplier.
    #[must_use]
    pub fn new(period: usize, atr_multiplier: f64) -> Self {
        Self {
            multiplier: atr_multiplier,
            mean: EmaCore::new(period),
            atr: AtrCore::new(period),
        }
    }
}

impl Default for KeltnerStream {
    fn default() -> Self {
        Self::new(20, 2.0)
    }
}

impl StreamingIndicator for KeltnerStream {
    type Output = KeltnerValue;

    fn update(&mut self, candle: &Candle) -> KeltnerValue {
        let view = CandleView::from_candle(candle);
        let mean = self.mean.push(view.close);
        let true_range = self.atr.push(&view);
        match (mean, true_range) {
            (Some(mean), Some(true_range)) => KeltnerValue {
                upper: Some(mean + self.multiplier * true_range),
                lower: Some(mean - self.multiplier * true_range),
            },
            _ => KeltnerValue {
                upper: None,
                lower: None,
            },
        }
    }
}

/// Streaming average directional index, matching [`crate::volatility::adx`].
///
/// The reference skips a series shorter than `2 * period + 1` entirely, a
/// length-dependent guard that a stream cannot know in advance. The stream
/// therefore emits the causal value from index `2 * period - 1` on, which is
/// exactly what the batch produces on every series long enough for the guard
/// to permit output.
#[derive(Debug, Clone)]
pub struct AdxStream {
    period: usize,
    index: usize,
    previous: Option<CandleView>,
    seed_tr: f64,
    seed_plus: f64,
    seed_minus: f64,
    smooth_tr: f64,
    smooth_plus: f64,
    smooth_minus: f64,
    dx_count: usize,
    dx_sum: f64,
    adx: Option<f64>,
}

impl AdxStream {
    /// Creates an ADX stream over `period` bars.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            period,
            index: 0,
            previous: None,
            seed_tr: 0.0,
            seed_plus: 0.0,
            seed_minus: 0.0,
            smooth_tr: 0.0,
            smooth_plus: 0.0,
            smooth_minus: 0.0,
            dx_count: 0,
            dx_sum: 0.0,
            adx: None,
        }
    }
}

impl Default for AdxStream {
    fn default() -> Self {
        Self::new(14)
    }
}

impl StreamingIndicator for AdxStream {
    type Output = Option<f64>;

    #[allow(clippy::similar_names)] // `+DM`/`-DM`/`+DI`/`-DI` names come from the reference
    fn update(&mut self, candle: &Candle) -> Option<f64> {
        let view = CandleView::from_candle(candle);
        let index = self.index;
        self.index += 1;
        if self.period == 0 {
            self.previous = Some(view);
            return None;
        }
        let Some(previous) = self.previous else {
            self.previous = Some(view);
            return None;
        };
        self.previous = Some(view);

        let up_move = view.high - previous.high;
        let down_move = previous.low - view.low;
        let plus_dm = if up_move > down_move && up_move > 0.0 {
            up_move
        } else {
            0.0
        };
        let minus_dm = if down_move > up_move && down_move > 0.0 {
            down_move
        } else {
            0.0
        };
        let high_low = view.high - view.low;
        let high_close = (view.high - previous.close).abs();
        let low_close = (view.low - previous.close).abs();
        let true_range = high_low.max(high_close).max(low_close);

        if index < self.period {
            self.seed_tr += true_range;
            self.seed_plus += plus_dm;
            self.seed_minus += minus_dm;
            return None;
        }
        if index == self.period {
            self.smooth_tr = self.seed_tr + true_range;
            self.smooth_plus = self.seed_plus + plus_dm;
            self.smooth_minus = self.seed_minus + minus_dm;
        } else {
            let period = period_f64(self.period);
            self.smooth_tr = self.smooth_tr - self.smooth_tr / period + true_range;
            self.smooth_plus = self.smooth_plus - self.smooth_plus / period + plus_dm;
            self.smooth_minus = self.smooth_minus - self.smooth_minus / period + minus_dm;
        }

        let plus_di = if self.smooth_tr > 0.0 {
            100.0 * self.smooth_plus / self.smooth_tr
        } else {
            0.0
        };
        let minus_di = if self.smooth_tr > 0.0 {
            100.0 * self.smooth_minus / self.smooth_tr
        } else {
            0.0
        };
        let denominator = plus_di + minus_di;
        let dx = if denominator > 0.0 {
            100.0 * (plus_di - minus_di).abs() / denominator
        } else {
            0.0
        };

        if let Some(previous_adx) = self.adx {
            let next = (previous_adx * period_f64(self.period - 1) + dx) / period_f64(self.period);
            self.adx = Some(next);
            Some(next)
        } else {
            self.dx_sum += dx;
            self.dx_count += 1;
            if self.dx_count == self.period {
                let first = self.dx_sum / period_f64(self.period);
                self.adx = Some(first);
                Some(first)
            } else {
                None
            }
        }
    }
}

// ---------------------------------------------------------------------------
// momentum
// ---------------------------------------------------------------------------

/// Streaming relative strength index, matching [`crate::momentum::rsi`].
#[derive(Debug, Clone)]
pub struct RsiStream {
    period: usize,
    previous_close: Option<f64>,
    seen: usize,
    avg_gain: f64,
    avg_loss: f64,
    seeded: bool,
}

impl RsiStream {
    /// Creates an RSI stream over `period` closes.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            period,
            previous_close: None,
            seen: 0,
            avg_gain: 0.0,
            avg_loss: 0.0,
            seeded: false,
        }
    }
}

impl Default for RsiStream {
    fn default() -> Self {
        Self::new(14)
    }
}

impl StreamingIndicator for RsiStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        let close = CandleView::from_candle(candle).close;
        if self.period == 0 {
            self.previous_close = Some(close);
            return None;
        }
        let Some(previous_close) = self.previous_close else {
            self.previous_close = Some(close);
            return None;
        };
        self.previous_close = Some(close);
        let period = period_f64(self.period);
        let diff = close - previous_close;

        if !self.seeded {
            self.seen += 1;
            if diff >= 0.0 {
                self.avg_gain += diff;
            } else {
                self.avg_loss += -diff;
            }
            if self.seen < self.period {
                return None;
            }
            self.avg_gain /= period;
            self.avg_loss /= period;
            self.seeded = true;
            return Some(rsi_from_averages(self.avg_gain, self.avg_loss));
        }

        let gain = if diff > 0.0 { diff } else { 0.0 };
        let loss = if diff < 0.0 { -diff } else { 0.0 };
        let decay = period_f64(self.period - 1);
        self.avg_gain = (self.avg_gain * decay + gain) / period;
        self.avg_loss = (self.avg_loss * decay + loss) / period;
        Some(rsi_from_averages(self.avg_gain, self.avg_loss))
    }
}

/// RSI from the smoothed average gain and loss, including the reference's
/// exact `avgLoss === 0` sentinel.
#[allow(clippy::float_cmp)] // mirrors the reference's exact `=== 0` check
fn rsi_from_averages(avg_gain: f64, avg_loss: f64) -> f64 {
    if avg_loss == 0.0 {
        100.0
    } else {
        100.0 - 100.0 / (1.0 + avg_gain / avg_loss)
    }
}

/// One MACD observation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MacdValue {
    /// Difference between the fast and slow EMA, `None` during warm-up.
    pub line: Option<f64>,
    /// Signal EMA of the compacted line, `None` during warm-up.
    pub signal: Option<f64>,
    /// Line minus signal, `None` where either is unavailable.
    pub hist: Option<f64>,
}

/// Streaming MACD, matching [`crate::momentum::macd`].
#[derive(Debug, Clone)]
pub struct MacdStream {
    fast: EmaCore,
    slow: EmaCore,
    signal: EmaCore,
}

impl MacdStream {
    /// Creates a MACD stream with fast, slow, and signal periods.
    #[must_use]
    pub fn new(fast: usize, slow: usize, signal_period: usize) -> Self {
        Self {
            fast: EmaCore::new(fast),
            slow: EmaCore::new(slow),
            signal: EmaCore::new(signal_period),
        }
    }
}

impl Default for MacdStream {
    fn default() -> Self {
        Self::new(12, 26, 9)
    }
}

impl StreamingIndicator for MacdStream {
    type Output = MacdValue;

    fn update(&mut self, candle: &Candle) -> MacdValue {
        let close = CandleView::from_candle(candle).close;
        let fast = self.fast.push(close);
        let slow = self.slow.push(close);
        let Some(line) = fast.zip(slow).map(|(fast, slow)| fast - slow) else {
            return MacdValue {
                line: None,
                signal: None,
                hist: None,
            };
        };
        // The reference smooths the *compacted* non-null line, not the raw
        // index series, so only valid bars feed the signal EMA.
        let signal = self.signal.push(line);
        MacdValue {
            line: Some(line),
            signal,
            hist: signal.map(|signal| line - signal),
        }
    }
}

/// One Stochastic observation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StochasticValue {
    /// Raw `%K` oscillator, `None` during warm-up.
    pub k: Option<f64>,
    /// `%D` average of the last `d_period` `%K` values, `None` during warm-up.
    pub d: Option<f64>,
}

/// Streaming Stochastic oscillator, matching [`crate::momentum::stochastic`].
#[derive(Debug, Clone)]
pub struct StochasticStream {
    k_period: usize,
    d_period: usize,
    window: Ring<(f64, f64)>,
    k_window: Ring<f64>,
}

impl StochasticStream {
    /// Creates a Stochastic stream with `%K` and `%D` periods.
    #[must_use]
    pub fn new(k_period: usize, d_period: usize) -> Self {
        Self {
            k_period,
            d_period,
            window: Ring::new(k_period),
            k_window: Ring::new(d_period),
        }
    }
}

impl Default for StochasticStream {
    fn default() -> Self {
        Self::new(14, 3)
    }
}

impl StreamingIndicator for StochasticStream {
    type Output = StochasticValue;

    fn update(&mut self, candle: &Candle) -> StochasticValue {
        let view = CandleView::from_candle(candle);
        if self.k_period == 0 || self.d_period == 0 {
            return StochasticValue { k: None, d: None };
        }
        self.window.push((view.high, view.low));
        let k = if self.window.is_full() {
            let mut high = f64::NEG_INFINITY;
            let mut low = f64::INFINITY;
            for &(window_high, window_low) in self.window.iter() {
                if window_high > high {
                    high = window_high;
                }
                if window_low < low {
                    low = window_low;
                }
            }
            Some(if high > low {
                (view.close - low) / (high - low) * 100.0
            } else {
                50.0
            })
        } else {
            None
        };

        let d = k.and_then(|value| {
            self.k_window.push(value);
            if self.k_window.is_full() {
                let mut sum = 0.0;
                for &window_value in self.k_window.iter() {
                    sum += window_value;
                }
                Some(sum / period_f64(self.d_period))
            } else {
                None
            }
        });
        StochasticValue { k, d }
    }
}

/// Streaming Commodity Channel Index, matching [`crate::momentum::cci`].
#[derive(Debug, Clone)]
pub struct CciStream {
    period: usize,
    mean: SmaCore,
    typical_window: Ring<f64>,
}

impl CciStream {
    /// Creates a CCI stream over `period` bars.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            period,
            // CCI divides by the mean deviation, which can approach zero; its
            // mean must therefore reproduce the reference's running sum
            // bit-for-bit instead of rebuilding it.
            mean: SmaCore::reference(period),
            typical_window: Ring::new(period),
        }
    }
}

impl Default for CciStream {
    fn default() -> Self {
        Self::new(20)
    }
}

impl StreamingIndicator for CciStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        let view = CandleView::from_candle(candle);
        if self.period == 0 {
            return None;
        }
        let typical = (view.high + view.low + view.close) / 3.0;
        let mean = self.mean.push(typical);
        self.typical_window.push(typical);
        let mean = mean?;
        let mut deviation = 0.0;
        for &value in self.typical_window.iter() {
            deviation += (value - mean).abs();
        }
        let deviation = deviation / period_f64(self.period);
        Some(if deviation > 0.0 {
            (typical - mean) / (0.015 * deviation)
        } else {
            0.0
        })
    }
}

/// Streaming Williams %R, matching [`crate::momentum::williams_r`].
#[derive(Debug, Clone)]
pub struct WilliamsRStream {
    period: usize,
    window: Ring<(f64, f64)>,
}

impl WilliamsRStream {
    /// Creates a Williams %R stream over `period` bars.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            period,
            window: Ring::new(period),
        }
    }
}

impl Default for WilliamsRStream {
    fn default() -> Self {
        Self::new(14)
    }
}

impl StreamingIndicator for WilliamsRStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        let view = CandleView::from_candle(candle);
        if self.period == 0 {
            return None;
        }
        self.window.push((view.high, view.low));
        if !self.window.is_full() {
            return None;
        }
        let mut high = f64::NEG_INFINITY;
        let mut low = f64::INFINITY;
        for &(window_high, window_low) in self.window.iter() {
            if window_high > high {
                high = window_high;
            }
            if window_low < low {
                low = window_low;
            }
        }
        Some(if high > low {
            (high - view.close) / (high - low) * -100.0
        } else {
            -50.0
        })
    }
}

/// Streaming rate of change, matching [`crate::momentum::roc`].
#[derive(Debug, Clone)]
pub struct RocStream {
    period: usize,
    window: Ring<f64>,
}

impl RocStream {
    /// Creates a rate-of-change stream over `period` closes.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            period,
            window: Ring::new(period),
        }
    }
}

impl Default for RocStream {
    fn default() -> Self {
        Self::new(12)
    }
}

impl StreamingIndicator for RocStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        let close = CandleView::from_candle(candle).close;
        if self.period == 0 {
            return None;
        }
        let previous = if self.window.is_full() {
            self.window.front().copied()
        } else {
            None
        };
        let result = previous.map(|previous| {
            if previous > 0.0 {
                (close - previous) / previous * 100.0
            } else {
                0.0
            }
        });
        self.window.push(close);
        result
    }
}

// ---------------------------------------------------------------------------
// volume
// ---------------------------------------------------------------------------

/// Streaming volume-weighted average price, matching [`crate::volume::vwap`].
///
/// This is the reference's series-anchored cumulative form: zero or negative
/// volume counts as one unit and the first bar already has a value.
#[derive(Debug, Clone)]
pub struct VwapStream {
    cumulative_price_volume: f64,
    cumulative_volume: f64,
}

impl VwapStream {
    /// Creates a VWAP stream anchored at the first bar it sees.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cumulative_price_volume: 0.0,
            cumulative_volume: 0.0,
        }
    }
}

impl Default for VwapStream {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamingIndicator for VwapStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        let view = CandleView::from_candle(candle);
        let typical = (view.high + view.low + view.close) / 3.0;
        let volume = if view.volume > 0.0 { view.volume } else { 1.0 };
        self.cumulative_price_volume += typical * volume;
        self.cumulative_volume += volume;
        Some(if self.cumulative_volume > 0.0 {
            self.cumulative_price_volume / self.cumulative_volume
        } else {
            view.close
        })
    }
}

/// Streaming On-Balance Volume, matching [`crate::volume::obv`].
#[derive(Debug, Clone)]
pub struct ObvStream {
    previous_close: Option<f64>,
    running: f64,
}

impl ObvStream {
    /// Creates an OBV stream starting at zero.
    #[must_use]
    pub fn new() -> Self {
        Self {
            previous_close: None,
            running: 0.0,
        }
    }
}

impl Default for ObvStream {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamingIndicator for ObvStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        let view = CandleView::from_candle(candle);
        let Some(previous_close) = self.previous_close else {
            self.previous_close = Some(view.close);
            return Some(self.running);
        };
        if view.close > previous_close {
            self.running += view.volume;
        } else if view.close < previous_close {
            self.running -= view.volume;
        }
        self.previous_close = Some(view.close);
        Some(self.running)
    }
}

/// Streaming Money Flow Index, matching [`crate::volume::mfi`].
#[derive(Debug, Clone)]
pub struct MfiStream {
    period: usize,
    previous_typical: Option<f64>,
    flows: Ring<(f64, bool)>,
}

impl MfiStream {
    /// Creates an MFI stream over `period` bars.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            period,
            previous_typical: None,
            flows: Ring::new(period),
        }
    }
}

impl Default for MfiStream {
    fn default() -> Self {
        Self::new(14)
    }
}

impl StreamingIndicator for MfiStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        let view = CandleView::from_candle(candle);
        if self.period == 0 {
            return None;
        }
        let typical = (view.high + view.low + view.close) / 3.0;
        let Some(previous_typical) = self.previous_typical else {
            self.previous_typical = Some(typical);
            return None;
        };
        self.previous_typical = Some(typical);
        let money_flow = typical * view.volume.max(0.0);
        self.flows.push((money_flow, typical >= previous_typical));
        if !self.flows.is_full() {
            return None;
        }
        let mut positive = 0.0;
        let mut negative = 0.0;
        for &(flow, is_positive) in self.flows.iter() {
            if is_positive {
                positive += flow;
            } else {
                negative += flow;
            }
        }
        Some(if negative == 0.0 {
            100.0
        } else {
            100.0 - 100.0 / (1.0 + positive / negative)
        })
    }
}

/// Streaming Chaikin Money Flow, matching [`crate::volume::cmf`].
#[derive(Debug, Clone)]
pub struct CmfStream {
    period: usize,
    window: Ring<(f64, f64)>,
}

impl CmfStream {
    /// Creates a CMF stream over `period` bars.
    #[must_use]
    pub fn new(period: usize) -> Self {
        Self {
            period,
            window: Ring::new(period),
        }
    }
}

impl Default for CmfStream {
    fn default() -> Self {
        Self::new(20)
    }
}

impl StreamingIndicator for CmfStream {
    type Output = Option<f64>;

    fn update(&mut self, candle: &Candle) -> Option<f64> {
        let view = CandleView::from_candle(candle);
        if self.period == 0 {
            return None;
        }
        let range = view.high - view.low;
        let multiplier = if range > 0.0 {
            ((view.close - view.low) - (view.high - view.close)) / range
        } else {
            0.0
        };
        self.window.push((multiplier * view.volume, view.volume));
        if !self.window.is_full() {
            return None;
        }
        let mut money_flow_volume = 0.0;
        let mut volume_sum = 0.0;
        for &(money_flow, volume) in self.window.iter() {
            money_flow_volume += money_flow;
            volume_sum += volume;
        }
        Some(if volume_sum > 0.0 {
            money_flow_volume / volume_sum
        } else {
            0.0
        })
    }
}

// ---------------------------------------------------------------------------
// stats
// ---------------------------------------------------------------------------

/// Streaming Pearson correlation over every pair seen so far.
///
/// Mirrors [`crate::stats::pearson_correlation`] with a numerically stable
/// online covariance (Welford's update). The reference aligns the common tail
/// of two series; a stream sees equally long prefixes, so the aligned window is
/// always the whole prefix. Fewer than five pairs yields `None`, a flat pair
/// yields `0.0`, and a finite result is clamped to `[-1, 1]`, matching the
/// reference's sentinels.
#[derive(Debug, Clone)]
pub struct PearsonStream {
    count: usize,
    mean_first: f64,
    mean_second: f64,
    squared_first: f64,
    squared_second: f64,
    co_moment: f64,
}

impl PearsonStream {
    /// Creates a correlation stream over all pairs it is given.
    #[must_use]
    pub fn new() -> Self {
        Self {
            count: 0,
            mean_first: 0.0,
            mean_second: 0.0,
            squared_first: 0.0,
            squared_second: 0.0,
            co_moment: 0.0,
        }
    }

    /// Adds one aligned pair and returns the correlation of everything seen so
    /// far, or `None` while fewer than five pairs are available.
    #[must_use]
    pub fn update(&mut self, first: f64, second: f64) -> Option<f64> {
        self.count += 1;
        let count = period_f64(self.count);
        let delta_first = first - self.mean_first;
        self.mean_first += delta_first / count;
        let delta_second = second - self.mean_second;
        self.mean_second += delta_second / count;
        self.squared_first += delta_first * (first - self.mean_first);
        self.squared_second += delta_second * (second - self.mean_second);
        self.co_moment += delta_first * (second - self.mean_second);

        if self.count < 5 {
            return None;
        }
        let denominator = (self.squared_first * self.squared_second).sqrt();
        let correlation = if denominator > 0.0 {
            self.co_moment / denominator
        } else {
            0.0
        };
        Some(clamp_correlation(correlation))
    }
}

impl Default for PearsonStream {
    fn default() -> Self {
        Self::new()
    }
}

/// Streaming natural-log returns, matching [`crate::stats::log_returns`].
///
/// Returns one value per adjacent pair whose two closes are strictly positive
/// and `None` otherwise, so a strictly positive series produces `n - 1`
/// returns.
#[derive(Debug, Clone)]
pub struct LogReturnsStream {
    previous_close: Option<f64>,
}

impl LogReturnsStream {
    /// Creates a log-returns stream starting at the first close it sees.
    #[must_use]
    pub fn new() -> Self {
        Self {
            previous_close: None,
        }
    }

    /// Adds one close and returns its log return against the previous close.
    #[must_use]
    pub fn update(&mut self, close: f64) -> Option<f64> {
        let previous_close = self.previous_close.replace(close)?;
        if previous_close > 0.0 && close > 0.0 {
            Some((close / previous_close).ln())
        } else {
            None
        }
    }
}

impl Default for LogReturnsStream {
    fn default() -> Self {
        Self::new()
    }
}
