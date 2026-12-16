//! The bot runner: one bot, one closed-bar window, one decision per bar.
//!
//! The runner is deliberately blind: it holds the last `window_bars` closed
//! bars of its series (D-076), rebuilds [`IndicatorSnapshot`] from exactly
//! those bars, and asks the strategy about the tail (`index = len - 1`). It
//! cannot see the bar that is forming, the next bar, or any other symbol, so a
//! lookahead bug has nowhere to enter (golden rule 4).
//!
//! It is also inert outside [`BotState::Running`]: a paused, halted, stopped
//! or not-yet-started bot evaluates nothing, and every bar it receives in that
//! state is ignored.

use ap_core::types::Candle;
use ap_strategy::{IndicatorSnapshot, evaluate_strategy_at_bar};
use jiff::Timestamp;
use rust_decimal::Decimal;
use thiserror::Error;

use crate::bars::bar_millis;
use crate::bot::{BotControl, BotRecord, BotSpec, BotState, BotTransitionError};
use crate::event::{BarClose, BotDecision};
use crate::position::decimal_atr;

/// A warm-up series that is not strictly older than what the runner holds.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WarmUpError {
    /// A bar did not advance in time; replaying bars would double-count them.
    #[error("warm-up bar at {next} does not follow the last accepted bar at {last}")]
    NotAscending {
        /// Time of the last bar the runner already holds.
        last: Timestamp,
        /// Time of the offending bar.
        next: Timestamp,
    },
}

/// Runs one bot over a bounded window of closed bars.
#[derive(Debug, Clone)]
pub struct BotRunner {
    record: BotRecord,
    window: Vec<Candle>,
    last_closed: Option<Timestamp>,
    /// Whether the window may lack bars: those from before the bot started or
    /// resumed, or some in between that never arrived.
    unfilled: bool,
    /// The live bar that history was last loaded for. A bar that is still missing
    /// right before it is one the venue does not have either.
    filled_to: Option<Timestamp>,
    dropped: u64,
    /// ATR of the newest bar in the window.
    atr: Option<Decimal>,
    /// ATR of the bar whose signal opened the position, for its stop. A restart
    /// forgets it, and the newest one takes its place.
    entry_atr: Option<Decimal>,
    /// The position and the bar the last stop was attempted for.
    stop_attempt: Option<(Timestamp, Option<Timestamp>)>,
}

impl BotRunner {
    /// Wraps a validated bot record.
    #[must_use]
    pub fn new(record: BotRecord) -> Self {
        let capacity = record.spec().window_bars;
        Self {
            record,
            window: Vec::with_capacity(capacity),
            last_closed: None,
            unfilled: true,
            filled_to: None,
            dropped: 0,
            atr: None,
            entry_atr: None,
            stop_attempt: None,
        }
    }

    /// Remembers the ATR an entry was sized with, so that its stop uses the same.
    pub(crate) fn entered(&mut self, atr: Option<Decimal>) {
        self.entry_atr = atr;
    }

    /// The ATR to place a stop with.
    pub(crate) fn stop_atr(&self) -> Option<Decimal> {
        self.entry_atr.or(self.atr)
    }

    /// Whether a stop may be attempted for a position that last changed at
    /// `changed_at`: once, and then once for every closed bar. A refused stop is
    /// recorded in the ledger, and the daemon asks several times a second.
    pub(crate) fn attempt_stop(&mut self, changed_at: Timestamp) -> bool {
        let attempt = Some((changed_at, self.last_closed));
        if self.stop_attempt == attempt {
            return false;
        }
        self.stop_attempt = attempt;
        true
    }

    /// The bot's definition and lifecycle state.
    #[must_use]
    pub fn record(&self) -> &BotRecord {
        &self.record
    }

    /// The bot's spec.
    #[must_use]
    pub fn spec(&self) -> &BotSpec {
        self.record.spec()
    }

    /// The bot's lifecycle state.
    #[must_use]
    pub const fn state(&self) -> BotState {
        self.record.state()
    }

    /// The closed bars the next evaluation will see, oldest first.
    #[must_use]
    pub fn window(&self) -> &[Candle] {
        &self.window
    }

    /// Open time of the newest bar in the window.
    #[must_use]
    pub const fn last_closed(&self) -> Option<Timestamp> {
        self.last_closed
    }

    /// Bars that arrived but were not evaluated because they were duplicate or
    /// older than the window tail.
    #[must_use]
    pub const fn dropped_bars(&self) -> u64 {
        self.dropped
    }

    /// Applies a lifecycle control.
    ///
    /// Stopping a bot drops its window: it is terminal and its bars are dead
    /// weight (D-026). Pausing and halting keep the window, but a bot sees no
    /// bars meanwhile, so one that runs again asks for what it missed.
    ///
    /// # Errors
    ///
    /// Returns [`BotTransitionError`] when the lifecycle table refuses the
    /// control; see [`BotRecord::apply`].
    pub fn apply(&mut self, control: &BotControl) -> Result<BotState, BotTransitionError> {
        let state = self.record.apply(control)?;
        self.unfilled |= state.can_evaluate();
        if state.is_terminal() {
            self.window.clear();
            self.window.shrink_to_fit();
            self.last_closed = None;
        }
        Ok(state)
    }

    /// Seeds the window from a backfill series, oldest first.
    ///
    /// Warm-up bars are never evaluated: this only fills the window. The
    /// series must advance strictly in time, and only the newest
    /// `window_bars` are kept. Returns how many bars were accepted.
    ///
    /// # Errors
    ///
    /// Returns [`WarmUpError::NotAscending`] when a bar does not follow the
    /// last accepted bar; the bars before it stay in the window and the
    /// offending bar is not added.
    pub fn warm_up(
        &mut self,
        candles: impl IntoIterator<Item = Candle>,
    ) -> Result<usize, WarmUpError> {
        let mut accepted = 0;
        for candle in candles {
            if let Some(last) = self.last_closed
                && candle.time <= last
            {
                return Err(WarmUpError::NotAscending {
                    last,
                    next: candle.time,
                });
            }
            self.push(candle);
            accepted += 1;
        }
        Ok(accepted)
    }

    /// Takes a closed bar into the window without deciding on it.
    pub(crate) fn keep(&mut self, candle: Candle) {
        self.unfilled |= self.misses_bars_before(candle.time);
        // A bar that is not newer than the window is in it already.
        let _ = self.warm_up([candle]);
    }

    /// Whether this bot runs on a window that may lack bars, when the bar being
    /// built opened at `forming`.
    pub(crate) fn needs_history(&self, forming: Option<Timestamp>) -> bool {
        self.record.state().can_evaluate()
            && (self.unfilled || forming.is_some_and(|open| self.misses_bars_before(open)))
    }

    /// Whether bars are missing between the newest one in the window and the one
    /// that opens at `next`: the computer slept, or the feed was down (B-68).
    fn misses_bars_before(&self, next: Timestamp) -> bool {
        let (Some(last), Some(width)) = (self.last_closed, bar_millis(self.spec().timeframe))
        else {
            return false;
        };
        let apart = next.as_millisecond().saturating_sub(last.as_millisecond());
        apart > width && self.filled_to != Some(next)
    }

    /// Replaces this bot's bars with the closed ones of `history` from before
    /// `until`, and keeps its own only where they are newer. None is evaluated.
    ///
    /// `forming` is the open of the bar being built. The bot's first bar from
    /// `until` on has to be the one at `until`: if another closed while `history`
    /// was loaded and the bot did not see it, the window would have a hole. Then
    /// nothing changes, the answer is `false`, and the bot still needs history.
    ///
    /// # Errors
    ///
    /// Returns [`WarmUpError::NotAscending`], and changes nothing, when `history`
    /// is not in order.
    pub(crate) fn fill(
        &mut self,
        history: &[Candle],
        until: Timestamp,
        forming: Option<Timestamp>,
    ) -> Result<bool, WarmUpError> {
        let mut seen = self.window.iter().map(|bar| bar.time);
        if seen.find(|time| *time >= until).or(forming) != Some(until) {
            return Ok(false);
        }
        let mut filled = self.clone();
        filled.window.clear();
        filled.last_closed = None;
        if filled.warm_up(history.iter().take_while(|bar| bar.time < until).copied())? > 0 {
            let newest = filled.last_closed;
            let since = self.window.iter().filter(|bar| Some(bar.time) > newest);
            filled.warm_up(since.copied())?;
            let snapshot = IndicatorSnapshot::from_candles(&filled.window);
            filled.atr = decimal_atr(snapshot.atr14.last().copied().flatten());
            *self = filled;
        }
        self.unfilled = false;
        self.filled_to = Some(until);
        Ok(true)
    }

    /// Evaluates one bar, if this bot should see it.
    ///
    /// Returns `None` when the bot is not running, when the bar belongs to a
    /// different series, or when it is a duplicate or older than the window
    /// tail (counted in [`Self::dropped_bars`]). Otherwise the bar is appended,
    /// the window is trimmed to `window_bars`, and the decision is returned
    /// together with the exact prefix that produced it.
    ///
    /// A `Hold` is still a decision; the executor filters it.
    #[must_use]
    pub fn on_bar(&mut self, bar: &BarClose) -> Option<BotDecision> {
        if !self.record.state().can_evaluate() {
            return None;
        }
        if bar.symbol != self.record.spec().symbol || bar.timeframe != self.record.spec().timeframe
        {
            return None;
        }
        if let Some(last) = self.last_closed
            && bar.candle.time <= last
        {
            self.dropped += 1;
            return None;
        }
        self.unfilled |= self.misses_bars_before(bar.candle.time);
        self.push(bar.candle);
        self.record.record_bar(bar.candle.time);
        let spec = self.record.spec();
        let index = self.window.len() - 1;
        let snapshot = IndicatorSnapshot::from_candles(&self.window);
        let signal = evaluate_strategy_at_bar(spec.strategy, &self.window, &snapshot, index);
        let atr = decimal_atr(snapshot.atr14.get(index).copied().flatten());
        self.last_closed = Some(bar.candle.time);
        self.atr = atr;
        Some(BotDecision {
            bot: spec.id,
            strategy: spec.strategy,
            symbol: spec.symbol.clone(),
            timeframe: spec.timeframe,
            bar_time: bar.candle.time,
            signal,
            close: bar.candle.close,
            atr,
        })
    }

    /// Appends a bar and trims the oldest bars past the window size.
    fn push(&mut self, candle: Candle) {
        self.window.push(candle);
        self.last_closed = Some(candle.time);
        let capacity = self.record.spec().window_bars;
        if self.window.len() > capacity {
            let excess = self.window.len() - capacity;
            self.window.drain(..excess);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use ap_core::BotId;
    use ap_core::enums::Timeframe;
    use ap_core::money::{Price, Qty};
    use ap_strategy::StrategyId;

    use super::*;

    fn candle(index: i64) -> Result<Candle, Box<dyn std::error::Error>> {
        // A deterministic zig-zag so a crossover strategy has something to see.
        let price = 100 + ((index * 7) % 23);
        let open = Price::new(Decimal::new(price, 2))?;
        let high = Price::new(Decimal::new(price + 2, 2))?;
        let low = Price::new(Decimal::new(price - 1, 2))?;
        Ok(Candle {
            time: Timestamp::from_millisecond(1_700_000_000_000 + index * 300_000)?,
            open,
            high,
            low,
            close: open,
            volume: Qty::new(Decimal::new(5, 0))?,
            trades: None,
        })
    }

    fn bar(index: i64) -> Result<BarClose, Box<dyn std::error::Error>> {
        Ok(BarClose {
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::M5,
            candle: candle(index)?,
            partial: false,
        })
    }

    fn runner(window_bars: usize) -> Result<BotRunner, Box<dyn std::error::Error>> {
        let mut spec = BotSpec::new(
            BotId::from_parts(7, 11)?,
            "zig zag",
            "BTC/USD",
            Timeframe::M5,
            StrategyId::from_str("ema_crossover")?,
            "0.01".parse()?,
        );
        spec.window_bars = window_bars;
        Ok(BotRunner::new(BotRecord::new(spec)?))
    }

    #[test]
    fn a_decision_equals_the_strategy_on_the_exact_prefix() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut runner = runner(64)?;
        runner.apply(&BotControl::Start)?;
        let mut prefix: Vec<Candle> = Vec::new();
        for index in 0..40 {
            let bar = bar(index)?;
            prefix.push(bar.candle);
            let decision = runner.on_bar(&bar);
            if prefix.len() < 3 {
                // The dispatcher has no opinion before index 2; it is still a decision.
                assert!(decision.is_some());
                continue;
            }
            let decision = decision.ok_or("a running bot must decide every new bar")?;
            let snapshot = IndicatorSnapshot::from_candles(&prefix);
            let expected = evaluate_strategy_at_bar(
                runner.spec().strategy,
                &prefix,
                &snapshot,
                prefix.len() - 1,
            );
            assert_eq!(decision.signal, expected, "bar {index}");
            assert_eq!(decision.bar_time, bar.candle.time);
        }
        assert_eq!(runner.window().len(), 40);
        assert_eq!(runner.dropped_bars(), 0);
        Ok(())
    }

    #[test]
    fn a_duplicate_or_older_bar_is_dropped() -> Result<(), Box<dyn std::error::Error>> {
        let mut runner = runner(64)?;
        runner.apply(&BotControl::Start)?;
        assert!(runner.on_bar(&bar(10)?).is_some());
        assert!(runner.on_bar(&bar(10)?).is_none(), "same bar twice");
        assert!(runner.on_bar(&bar(9)?).is_none(), "older bar");
        assert_eq!(runner.dropped_bars(), 2);
        assert_eq!(runner.window().len(), 1);
        Ok(())
    }

    #[test]
    fn a_bot_that_is_not_running_evaluates_nothing() -> Result<(), Box<dyn std::error::Error>> {
        let mut runner = runner(64)?;
        assert!(runner.on_bar(&bar(1)?).is_none(), "created");
        runner.apply(&BotControl::Start)?;
        runner.apply(&BotControl::Pause)?;
        assert!(runner.on_bar(&bar(2)?).is_none(), "paused");
        runner.apply(&BotControl::Resume)?;
        runner.apply(&BotControl::Halt {
            reason: "kill switch".to_owned(),
        })?;
        assert!(runner.on_bar(&bar(3)?).is_none(), "halted");
        runner.apply(&BotControl::ClearHalt)?;
        assert!(runner.on_bar(&bar(4)?).is_none(), "cleared but paused");
        runner.apply(&BotControl::Resume)?;
        assert!(runner.on_bar(&bar(5)?).is_some(), "running again");
        Ok(())
    }

    #[test]
    fn a_foreign_bar_is_ignored() -> Result<(), Box<dyn std::error::Error>> {
        let mut runner = runner(64)?;
        runner.apply(&BotControl::Start)?;
        let mut other = bar(1)?;
        other.symbol = "ETH/USD".to_owned();
        assert!(runner.on_bar(&other).is_none());
        other.symbol = "BTC/USD".to_owned();
        other.timeframe = Timeframe::H1;
        assert!(runner.on_bar(&other).is_none());
        assert_eq!(runner.dropped_bars(), 0, "foreign bars are not drops");
        Ok(())
    }

    #[test]
    fn the_window_keeps_the_newest_bars_and_evaluates_the_tail()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut runner = runner(10)?;
        runner.apply(&BotControl::Start)?;
        for index in 0..25 {
            assert!(runner.on_bar(&bar(index)?).is_some());
        }
        assert_eq!(runner.window().len(), 10);
        assert_eq!(runner.window()[0].time, candle(15)?.time);
        assert_eq!(
            runner.window()[9].time,
            candle(24)?.time,
            "the tail is the newest closed bar"
        );
        let snapshot = IndicatorSnapshot::from_candles(runner.window());
        let expected = evaluate_strategy_at_bar(
            runner.spec().strategy,
            runner.window(),
            &snapshot,
            runner.window().len() - 1,
        );
        let decision = runner.on_bar(&bar(25)?).ok_or("decision")?;
        assert_eq!(decision.signal, expected);
        Ok(())
    }

    #[test]
    fn warm_up_fills_the_window_without_evaluating() -> Result<(), Box<dyn std::error::Error>> {
        let mut runner = runner(10)?;
        let series = (0..30).map(candle).collect::<Result<Vec<_>, _>>()?;
        assert_eq!(runner.warm_up(series)?, 30);
        assert_eq!(runner.window().len(), 10);
        assert_eq!(runner.window()[9].time, candle(29)?.time);
        runner.apply(&BotControl::Start)?;
        assert!(
            runner.on_bar(&bar(29)?).is_none(),
            "duplicate after warm-up"
        );
        assert_eq!(runner.dropped_bars(), 1);
        assert!(runner.on_bar(&bar(30)?).is_some());
        Ok(())
    }

    #[test]
    fn warm_up_refuses_a_series_that_does_not_advance() -> Result<(), Box<dyn std::error::Error>> {
        let mut runner = runner(64)?;
        let series = vec![candle(2)?, candle(3)?, candle(1)?];
        assert!(matches!(
            runner.warm_up(series),
            Err(WarmUpError::NotAscending { .. })
        ));
        assert_eq!(runner.window().len(), 2, "bars before the offender stay");
        Ok(())
    }

    #[test]
    fn the_past_goes_in_front_of_the_live_bars() -> Result<(), Box<dyn std::error::Error>> {
        let mut runner = runner(20)?;
        let series = (0..30).map(candle).collect::<Result<Vec<_>, _>>()?;
        let forming = Some(series[23].time);
        assert!(!runner.needs_history(None), "created");
        runner.apply(&BotControl::Start)?;
        assert!(runner.needs_history(None));
        for index in 20..23 {
            assert!(runner.on_bar(&bar(index)?).is_some());
        }
        let seen = runner.record().bars_seen();

        // The past ends where the live bars begin, even when it holds more.
        assert!(runner.fill(&series, series[20].time, forming)?);
        assert_eq!(runner.window(), &series[3..23]);
        assert_eq!(runner.record().bars_seen(), seen, "none was evaluated");
        assert!(!runner.needs_history(forming));
        let atr = |bars: &[Candle]| {
            decimal_atr(
                IndicatorSnapshot::from_candles(bars)
                    .atr14
                    .last()
                    .copied()
                    .flatten(),
            )
        };
        assert!(runner.stop_atr().is_some(), "a missing stop can be placed");
        assert_eq!(runner.stop_atr(), atr(&series[3..23]));
        let decision = runner.on_bar(&bar(23)?).ok_or("decision")?;
        assert_eq!(decision.bar_time, series[23].time);
        assert_eq!(decision.atr, atr(&series[4..24]));
        Ok(())
    }

    #[test]
    fn a_live_bar_that_the_venue_does_not_have_yet_is_kept()
    -> Result<(), Box<dyn std::error::Error>> {
        let series = (0..30).map(candle).collect::<Result<Vec<_>, _>>()?;
        let mut runner = runner(64)?;
        runner.apply(&BotControl::Start)?;
        for index in 20..23 {
            assert!(runner.on_bar(&bar(index)?).is_some());
        }
        // The venue stops at bar 21. The bot itself saw bar 22 close.
        let forming = series[23].time;
        assert!(runner.fill(&series[..22], forming, Some(forming))?);
        assert_eq!(runner.window(), &series[..23]);
        Ok(())
    }

    #[test]
    fn a_past_that_does_not_reach_the_live_bars_is_refused()
    -> Result<(), Box<dyn std::error::Error>> {
        let series = (0..30).map(candle).collect::<Result<Vec<_>, _>>()?;
        let mut runner = runner(64)?;
        runner.apply(&BotControl::Start)?;
        assert!(runner.on_bar(&bar(22)?).is_some());
        // Bar 21 closed while the past was loaded, before this bot ran.
        assert!(!runner.fill(&series[..21], series[21].time, Some(series[23].time))?);
        assert_eq!(runner.window().len(), 1, "nothing changed");
        assert!(runner.needs_history(None), "it is asked for again");

        let backwards = [series[3], series[2]];
        assert!(runner.fill(&backwards, series[22].time, None).is_err());
        assert_eq!(runner.window().len(), 1);
        assert!(runner.needs_history(None));

        // A market without a past is not asked about for ever.
        assert!(runner.fill(&[], series[22].time, None)?);
        assert_eq!(runner.window().len(), 1);
        assert!(!runner.needs_history(Some(series[23].time)));
        Ok(())
    }

    #[test]
    fn a_resumed_bot_gets_the_bars_that_closed_during_the_pause()
    -> Result<(), Box<dyn std::error::Error>> {
        let series = (0..30).map(candle).collect::<Result<Vec<_>, _>>()?;
        let mut runner = runner(64)?;
        runner.apply(&BotControl::Start)?;
        assert!(runner.fill(&series[..10], series[10].time, Some(series[10].time))?);
        assert!(runner.on_bar(&bar(10)?).is_some());
        runner.apply(&BotControl::Pause)?;
        assert!(runner.on_bar(&bar(11)?).is_none());
        assert!(!runner.needs_history(None), "a paused bot decides nothing");
        runner.apply(&BotControl::Resume)?;
        assert!(runner.needs_history(None));
        assert!(runner.fill(&series[..20], series[20].time, Some(series[20].time))?);
        assert_eq!(runner.window(), &series[..20], "no hole where it paused");
        Ok(())
    }

    #[test]
    fn after_a_gap_a_bot_decides_like_one_that_saw_every_bar()
    -> Result<(), Box<dyn std::error::Error>> {
        let series = (0..120).map(candle).collect::<Result<Vec<_>, _>>()?;
        let at = |index: usize| series[index].time;
        let start = |runner: &mut BotRunner| -> Result<(), Box<dyn std::error::Error>> {
            runner.apply(&BotControl::Start)?;
            assert!(runner.fill(&series[..60], at(60), Some(at(60)))?);
            Ok(())
        };
        let mut awake = runner(64)?;
        start(&mut awake)?;
        for index in 60..90 {
            assert!(awake.on_bar(&bar(index)?).is_some());
        }

        // This one misses bars 62 to 79.
        let mut slept = runner(64)?;
        start(&mut slept)?;
        for index in [60, 61] {
            assert!(slept.on_bar(&bar(index)?).is_some());
        }
        assert!(!slept.needs_history(Some(at(62))), "nothing is missing yet");
        assert!(!slept.needs_history(None), "no price since");
        assert!(slept.needs_history(Some(at(80))));
        // The gap is not forgotten when bars go on before it can be loaded.
        for index in 80..90 {
            assert!(slept.on_bar(&bar(index)?).is_some());
        }
        assert!(slept.needs_history(Some(at(90))));
        assert!(slept.fill(&series[..90], at(90), Some(at(90)))?);
        assert!(!slept.needs_history(Some(at(90))));

        assert_eq!(slept.window(), awake.window());
        for index in 90..120 {
            assert_eq!(slept.on_bar(&bar(index)?), awake.on_bar(&bar(index)?));
        }
        Ok(())
    }

    #[test]
    fn a_bar_that_the_venue_never_had_is_asked_for_once() -> Result<(), Box<dyn std::error::Error>>
    {
        let series = (0..30).map(candle).collect::<Result<Vec<_>, _>>()?;
        let at = |index: usize| series[index].time;
        let mut runner = runner(64)?;
        runner.apply(&BotControl::Start)?;
        assert!(runner.fill(&series[..10], at(10), Some(at(10)))?);
        assert!(runner.on_bar(&bar(10)?).is_some());
        // Nobody traded in bar 11.
        assert!(runner.needs_history(Some(at(12))));
        assert!(runner.fill(&series[..11], at(12), Some(at(12)))?);
        assert!(!runner.needs_history(Some(at(12))));
        assert!(runner.on_bar(&bar(12)?).is_some());
        assert!(!runner.needs_history(Some(at(13))));
        Ok(())
    }

    #[test]
    fn stopping_frees_the_window() -> Result<(), Box<dyn std::error::Error>> {
        let mut runner = runner(64)?;
        runner.apply(&BotControl::Start)?;
        for index in 0..5 {
            assert!(runner.on_bar(&bar(index)?).is_some());
        }
        runner.apply(&BotControl::Stop)?;
        assert!(runner.window().is_empty());
        assert_eq!(runner.last_closed(), None);
        assert!(runner.on_bar(&bar(6)?).is_none());
        Ok(())
    }
}
