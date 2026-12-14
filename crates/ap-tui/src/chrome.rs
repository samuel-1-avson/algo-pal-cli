//! Shell-chrome state: venue clock, rail and telemetry modes, the kill-switch
//! indicator, live telemetry samples, the symbol pulse, and the exec log.
//!
//! Everything here is plain data owned by [`crate::state::AppState`] and
//! mutated only by the reducer. Every value the chrome draws is computed here,
//! once per change, so the render pass only copies strings and numbers:
//!
//! - [`MarketClockReading`]: UTC and venue wall clocks plus the session
//!   status, evaluated from the shell-injected instant once per second.
//! - [`TelemetrySamples`]: real frame-draw times measured by the shell, the
//!   last API round trip, and the live-feed event rate. The strip shows `--`
//!   until a real sample exists; nothing is ever synthesised.
//! - [`Pulse`]: the active symbol's last price, change, spark, RSI and L2 bid
//!   share, recomputed when candles load or a live event arrives.
//! - [`ExecLog`]: the bounded history of notifications and submitted
//!   commands shown by the `^O` drawer.

// The module is named after the chrome it describes.
#![allow(clippy::module_name_repetitions)]

use std::collections::VecDeque;
use std::time::Duration;

use ap_core::money::Price;
use jiff::{SignedDuration, Timestamp};

use crate::widgets::clock::{
    ClockTimeParts, MarketSessionInfo, MarketVenue, evaluate_market_session, utc_time_parts,
    venue_time_parts,
};
use crate::widgets::toast::ToastSeverity;

/// Width at or above which the `Auto` rail expands.
pub const RAIL_AUTO_EXPAND_WIDTH: u16 = 140;
/// Width below which the rail is always compact.
pub const RAIL_MIN_EXPANDED_VIEWPORT: u16 = 120;
/// Height at or above which the `Auto` telemetry strip is shown.
pub const TELEMETRY_AUTO_HEIGHT: u16 = 30;
/// Smallest height at which a forced-on strip is still drawn.
pub const TELEMETRY_MIN_HEIGHT: u16 = 12;
/// Smallest viewport for the three-row block-clock header.
pub const HEADER_CLOCK_MIN: (u16, u16) = (160, 44);
/// Frame-time samples kept for the density tape and p99.
pub const FRAME_SAMPLES: usize = 96;
/// Live-event rates kept (one per second).
pub const RATE_SAMPLES: usize = 48;
/// Entries kept by the exec log.
pub const EXEC_LOG_CAPACITY: usize = 50;
/// Per-frame budget used to band frame times (60 Hz).
pub const FRAME_BUDGET_US: u32 = 16_667;
/// Whether frame draw times measure the release binary the budget describes.
///
/// Debug builds draw several times slower than release, so their frame times
/// are shown for information but never classified as system overload. Release
/// builds classify every frame against [`FRAME_BUDGET_US`] as before.
const FRAME_TIMING_IS_REPRESENTATIVE: bool = !cfg!(debug_assertions);
/// Round trip that counts as fully loaded for the `NET` band.
pub const NET_BUDGET_US: u32 = 250_000;

/// How the navigation rail chooses its width.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RailMode {
    /// Expanded at ≥ 140 columns, compact below.
    #[default]
    Auto,
    /// Expanded whenever the viewport has at least 120 columns.
    Expanded,
    /// Always compact.
    Collapsed,
}

impl RailMode {
    /// Whether the rail is expanded at `width` columns.
    #[must_use]
    pub const fn expanded_at(self, width: u16) -> bool {
        if width < RAIL_MIN_EXPANDED_VIEWPORT {
            return false;
        }
        match self {
            Self::Auto => width >= RAIL_AUTO_EXPAND_WIDTH,
            Self::Expanded => true,
            Self::Collapsed => false,
        }
    }
}

/// Whether the one-row telemetry strip is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TelemetryMode {
    /// Shown at ≥ 30 rows.
    #[default]
    Auto,
    /// Shown at ≥ 12 rows.
    On,
    /// Hidden.
    Off,
}

impl TelemetryMode {
    /// Whether the strip is drawn at `height` rows.
    #[must_use]
    pub const fn visible_at(self, height: u16) -> bool {
        match self {
            Self::Auto => height >= TELEMETRY_AUTO_HEIGHT,
            Self::On => height >= TELEMETRY_MIN_HEIGHT,
            Self::Off => false,
        }
    }
}

/// One evaluated UTC + venue clock reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketClockReading {
    /// UTC wall clock.
    pub utc: ClockTimeParts,
    /// The venue the reading belongs to.
    pub venue: MarketVenue,
    /// Venue-local wall clock.
    pub local: ClockTimeParts,
    /// Venue session status.
    pub session: MarketSessionInfo,
}

impl MarketClockReading {
    /// Evaluates the reading for `venue` at `instant`.
    ///
    /// `None` only when the bundled zone or calendar is unavailable; the bar
    /// then shows `SYNC` rather than a guess.
    #[must_use]
    pub fn evaluate(instant: Timestamp, venue: MarketVenue) -> Option<Self> {
        Some(Self {
            utc: utc_time_parts(instant),
            venue,
            local: venue_time_parts(instant, venue)?,
            session: evaluate_market_session(venue, instant)?,
        })
    }
}

/// The band a utilisation ratio falls in (`classifyTelemetryBand`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum TelemetryBand {
    /// Below half the budget.
    Nominal,
    /// Half the budget or more.
    Elevated,
    /// 80 % of the budget or more.
    Critical,
}

impl TelemetryBand {
    /// Classifies a ratio, clamped to `0..=1`, like the reference.
    #[must_use]
    pub fn classify(ratio: f64) -> Self {
        let clamped = if ratio.is_finite() {
            ratio.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if clamped >= 0.8 {
            Self::Critical
        } else if clamped >= 0.5 {
            Self::Elevated
        } else {
            Self::Nominal
        }
    }

    /// `NOMINAL`, `ELEVATED`, `CRITICAL`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Nominal => "NOMINAL",
            Self::Elevated => "ELEVATED",
            Self::Critical => "CRITICAL",
        }
    }

    /// `NOM`, `ELV`, `CRT`.
    #[must_use]
    pub const fn short(self) -> &'static str {
        match self {
            Self::Nominal => "NOM",
            Self::Elevated => "ELV",
            Self::Critical => "CRT",
        }
    }
}

/// What the telemetry strip draws, refreshed once per clock tick.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TelemetrySnapshot {
    /// Most recent frame draw time.
    pub frame_last_us: Option<u32>,
    /// 99th percentile over the sample window.
    pub frame_p99_us: Option<u32>,
    /// Frame draw times, oldest first, for the density tape.
    pub frame_tape: Vec<f64>,
    /// Last health-probe round trip.
    pub net_rtt_us: Option<u32>,
    /// Live-feed events in the last full second, when streaming.
    pub ws_rate: Option<u32>,
}

impl TelemetrySnapshot {
    /// Frame-time band against the 60 Hz budget.
    ///
    /// `None` in debug builds: their draw times measure debug rendering, not
    /// the release binary the budget is calibrated for, so they are shown but
    /// never classified as overload. Use [`Self::frame_band_for`] to classify
    /// against a named build mode.
    #[must_use]
    pub fn frame_band(&self) -> Option<TelemetryBand> {
        self.frame_band_for(FRAME_TIMING_IS_REPRESENTATIVE)
    }

    /// Frame-time band as classified in a release build (`release = true`) or
    /// a debug build (`release = false`, which never bands frame times).
    #[must_use]
    pub fn frame_band_for(&self, release: bool) -> Option<TelemetryBand> {
        if !release {
            return None;
        }
        self.frame_p99_us
            .map(|us| TelemetryBand::classify(f64::from(us) / f64::from(FRAME_BUDGET_US)))
    }

    /// Whether frame samples exist that this build does not band.
    ///
    /// True in a debug build once any frame has been measured; the strip then
    /// shows its neutral `DEBUG` state instead of a severity word.
    #[must_use]
    pub fn frame_timing_unbanded(&self) -> bool {
        self.frame_p99_us.is_some() && !FRAME_TIMING_IS_REPRESENTATIVE
    }

    /// Network band against [`NET_BUDGET_US`].
    #[must_use]
    pub fn net_band(&self) -> Option<TelemetryBand> {
        self.net_rtt_us
            .map(|us| TelemetryBand::classify(f64::from(us) / f64::from(NET_BUDGET_US)))
    }

    /// The worst band of the measured channels, or `None` before any sample.
    #[must_use]
    pub fn system_band(&self) -> Option<TelemetryBand> {
        self.system_band_for(FRAME_TIMING_IS_REPRESENTATIVE)
    }

    /// The worst band of the measured channels for a named build mode.
    ///
    /// Network round trips are real in every build and stay banded; frame
    /// times only count when `release` is true (see [`Self::frame_band_for`]).
    #[must_use]
    pub fn system_band_for(&self, release: bool) -> Option<TelemetryBand> {
        self.frame_band_for(release)
            .into_iter()
            .chain(self.net_band())
            .max()
    }
}

/// Real samples the shell measures, plus the snapshot the strip renders.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TelemetrySamples {
    frames: VecDeque<u32>,
    net_rtt_us: Option<u32>,
    ws_pending: u32,
    ws_seen: bool,
    ws_rate: Option<u32>,
    snapshot: TelemetrySnapshot,
}

impl TelemetrySamples {
    /// Records one frame draw. Never marks the state dirty by itself: the
    /// next clock tick publishes it, so measuring cannot cause a redraw loop.
    pub fn record_frame(&mut self, elapsed: Duration) {
        let micros = u32::try_from(elapsed.as_micros()).unwrap_or(u32::MAX);
        if self.frames.len() == FRAME_SAMPLES {
            self.frames.pop_front();
        }
        self.frames.push_back(micros);
    }

    /// Records one API round trip.
    pub fn record_rtt(&mut self, elapsed: Duration) {
        self.net_rtt_us = Some(u32::try_from(elapsed.as_micros()).unwrap_or(u32::MAX));
    }

    /// Counts one live-feed event toward the current second.
    pub fn record_live_event(&mut self) {
        self.ws_pending = self.ws_pending.saturating_add(1);
        self.ws_seen = true;
    }

    /// Closes the current second and rebuilds the snapshot.
    ///
    /// Returns whether the snapshot changed.
    pub fn roll_second(&mut self) -> bool {
        if self.ws_seen {
            self.ws_rate = Some(self.ws_pending);
        }
        self.ws_pending = 0;
        let mut sorted: Vec<u32> = self.frames.iter().copied().collect();
        sorted.sort_unstable();
        let p99 = (!sorted.is_empty()).then(|| {
            let rank = (sorted.len() * 99).div_ceil(100).saturating_sub(1);
            sorted[rank.min(sorted.len() - 1)]
        });
        let next = TelemetrySnapshot {
            frame_last_us: self.frames.back().copied(),
            frame_p99_us: p99,
            frame_tape: self.frames.iter().map(|us| f64::from(*us)).collect(),
            net_rtt_us: self.net_rtt_us,
            ws_rate: self.ws_rate,
        };
        if next == self.snapshot {
            return false;
        }
        self.snapshot = next;
        true
    }

    /// What the strip draws.
    #[must_use]
    pub const fn snapshot(&self) -> &TelemetrySnapshot {
        &self.snapshot
    }
}

/// The active symbol's pulse: price, change, spark, RSI, and L2 share.
#[derive(Debug, Clone, PartialEq)]
pub struct Pulse {
    /// Normalized symbol.
    pub symbol: String,
    /// Last price (exact).
    pub last: Option<Price>,
    /// Change in percent over [`Self::change_window`].
    pub change_pct: Option<f64>,
    /// `24h` when the candles cover a day, otherwise `win` (window start).
    pub change_window: &'static str,
    /// Recent prices, oldest first, for the spark.
    pub spark: Vec<f64>,
    /// Last RSI(14) of the loaded candles.
    pub rsi: Option<f64>,
    /// Bid share of the top live L2 levels, `0..=1`.
    pub bid_share: Option<f64>,
}

/// Levels per side summed for the L2 bid share.
pub const PULSE_BOOK_LEVELS: usize = 10;
/// Prices kept for the pulse spark.
pub const PULSE_SPARK_POINTS: usize = 24;

/// Lossy conversion for display-only ratios; money stays exact elsewhere.
pub(crate) fn price_as_f64(price: Price) -> Option<f64> {
    price
        .amount()
        .to_string()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

impl Pulse {
    /// The candle close that is 24 hours older than the last candle, if the
    /// window covers that far back.
    pub(crate) fn day_reference(
        candles: &[ap_core::types::Candle],
    ) -> Option<(Price, &'static str)> {
        let last = candles.last()?;
        let target = last.time.checked_sub(SignedDuration::from_hours(24)).ok()?;
        match candles.iter().rev().find(|candle| candle.time <= target) {
            Some(candle) => Some((candle.close, "24h")),
            None => candles.first().map(|candle| (candle.open, "win")),
        }
    }

    /// Percent change from `reference` to `last`.
    pub(crate) fn change(last: Price, reference: Price) -> Option<f64> {
        let last = price_as_f64(last)?;
        let reference = price_as_f64(reference)?;
        (reference.abs() > f64::EPSILON).then(|| (last - reference) / reference * 100.0)
    }
}

/// One exec-log entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    /// Severity of a notification; `None` for a submitted command.
    pub severity: Option<ToastSeverity>,
    /// Single-line text.
    pub text: String,
}

/// Bounded history behind the `^O` drawer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecLog {
    entries: VecDeque<LogEntry>,
}

impl ExecLog {
    /// Appends one entry, dropping the oldest past [`EXEC_LOG_CAPACITY`].
    pub fn push(&mut self, severity: Option<ToastSeverity>, text: &str) {
        let text = crate::widgets::sanitize(text.trim());
        if text.is_empty() {
            return;
        }
        if self.entries.len() == EXEC_LOG_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(LogEntry { severity, text });
    }

    /// Entries, oldest first.
    #[must_use = "iterators are lazy"]
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &LogEntry> + ExactSizeIterator {
        self.entries.iter()
    }

    /// Number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the log is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Counts shown on the rail. `None` means no source is attached yet, and the
/// rail shows nothing rather than a made-up zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct RailCounts {
    /// Open paper positions (OMS).
    pub positions: Option<u32>,
    /// Running bots (engine).
    pub bots: Option<u32>,
    /// Active alerts of the daemon, counted on Governance, which lists them.
    pub alerts: Option<u32>,
}

/// All chrome state.
///
/// The four flags are independent user toggles and one engine report; an
/// enum would not describe them better.
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct ChromeState {
    /// The exchange clock paired with UTC.
    pub venue: MarketVenue,
    /// The last evaluated clock reading.
    pub clock: Option<MarketClockReading>,
    /// The last instant injected by the shell, kept to re-evaluate a venue
    /// switch without waiting for the next second.
    pub instant: Option<Timestamp>,
    /// Rail width policy.
    pub rail: RailMode,
    /// Telemetry strip policy.
    pub telemetry: TelemetryMode,
    /// Whether the three-row block-clock header is requested.
    pub header_clock: bool,
    /// Strict 7-bit ASCII glyphs.
    pub ascii: bool,
    /// Kill switch engaged, as reported by the engine. Nothing in the TUI
    /// sets this without an engine report.
    pub halted: bool,
    /// Rail counters reported by future daemons.
    pub counts: RailCounts,
    /// Measured telemetry.
    pub samples: TelemetrySamples,
    /// The active symbol's pulse.
    pub pulse: Option<Pulse>,
    /// Command and notification history.
    pub log: ExecLog,
    /// Whether the exec-log drawer is open.
    pub log_open: bool,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::time::Duration;

    use super::{
        EXEC_LOG_CAPACITY, ExecLog, FRAME_SAMPLES, RailMode, TelemetryBand, TelemetryMode,
        TelemetrySamples, TelemetrySnapshot,
    };

    #[test]
    fn bands_match_the_reference_thresholds() {
        assert_eq!(TelemetryBand::classify(0.2), TelemetryBand::Nominal);
        assert_eq!(TelemetryBand::classify(0.55), TelemetryBand::Elevated);
        assert_eq!(TelemetryBand::classify(0.85), TelemetryBand::Critical);
        assert_eq!(TelemetryBand::classify(f64::NAN), TelemetryBand::Critical);
        assert_eq!(TelemetryBand::classify(-3.0), TelemetryBand::Nominal);
    }

    #[test]
    fn a_release_build_still_bands_an_over_budget_frame_as_critical() {
        let over = TelemetrySnapshot {
            frame_p99_us: Some(30_000),
            ..TelemetrySnapshot::default()
        };
        assert_eq!(
            over.frame_band_for(true),
            Some(TelemetryBand::Critical),
            "30 ms against a 16.7 ms budget is critical in a release build"
        );
        assert_eq!(over.system_band_for(true), Some(TelemetryBand::Critical));
        assert_eq!(
            over.frame_band_for(false),
            None,
            "the debug path never bands frame times"
        );

        // A real network overload stays visible in a debug build too.
        let net_over = TelemetrySnapshot {
            frame_p99_us: Some(30_000),
            net_rtt_us: Some(300_000),
            ..TelemetrySnapshot::default()
        };
        assert_eq!(
            net_over.system_band_for(false),
            Some(TelemetryBand::Critical),
            "debug builds do not hide a real network overload"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_debug_build_does_not_band_frame_times() {
        let slow = TelemetrySnapshot {
            frame_p99_us: Some(30_000),
            ..TelemetrySnapshot::default()
        };
        assert_eq!(slow.frame_band(), None);
        assert_eq!(slow.system_band(), None);
        assert!(slow.frame_timing_unbanded());

        let quick = TelemetrySnapshot {
            frame_p99_us: Some(900),
            ..TelemetrySnapshot::default()
        };
        assert_eq!(
            quick.frame_band(),
            None,
            "debug frames are shown but never banded"
        );
        assert!(quick.frame_timing_unbanded());
    }

    #[test]
    fn rail_and_strip_modes_follow_the_viewport() {
        assert!(!RailMode::Auto.expanded_at(139));
        assert!(RailMode::Auto.expanded_at(140));
        assert!(RailMode::Expanded.expanded_at(120));
        assert!(!RailMode::Expanded.expanded_at(119));
        assert!(!RailMode::Collapsed.expanded_at(240));
        assert!(!TelemetryMode::Auto.visible_at(29));
        assert!(TelemetryMode::Auto.visible_at(30));
        assert!(TelemetryMode::On.visible_at(12));
        assert!(!TelemetryMode::Off.visible_at(70));
    }

    #[test]
    fn telemetry_shows_nothing_until_a_real_sample_arrives() {
        let mut samples = TelemetrySamples::default();
        assert!(!samples.roll_second(), "nothing measured, nothing changes");
        assert_eq!(samples.snapshot().frame_last_us, None);
        assert_eq!(samples.snapshot().ws_rate, None);
        assert_eq!(samples.snapshot().system_band(), None);

        for micros in 1..=100_u64 {
            samples.record_frame(Duration::from_micros(micros * 10));
        }
        samples.record_rtt(Duration::from_millis(12));
        samples.record_live_event();
        samples.record_live_event();
        assert!(samples.roll_second());
        let snapshot = samples.snapshot();
        assert_eq!(snapshot.frame_tape.len(), FRAME_SAMPLES);
        assert_eq!(snapshot.frame_last_us, Some(1_000));
        // Nearest-rank p99 of the 96 kept samples (50..=1000 µs) is the max.
        assert_eq!(snapshot.frame_p99_us, Some(1_000));
        assert_eq!(snapshot.net_rtt_us, Some(12_000));
        assert_eq!(snapshot.ws_rate, Some(2));
        assert_eq!(snapshot.system_band(), Some(TelemetryBand::Nominal));
        // A quiet second after streaming started reports zero, not stale data.
        assert!(samples.roll_second());
        assert_eq!(samples.snapshot().ws_rate, Some(0));
    }

    #[test]
    fn the_exec_log_is_bounded_and_skips_blank_lines() {
        let mut log = ExecLog::default();
        log.push(None, "   ");
        assert!(log.is_empty());
        for index in 0..(EXEC_LOG_CAPACITY + 5) {
            log.push(None, &format!("cmd {index}\nnext"));
        }
        assert_eq!(log.len(), EXEC_LOG_CAPACITY);
        assert_eq!(
            log.iter().next().map(|entry| entry.text.as_str()),
            Some("cmd 5 next")
        );
    }
}
