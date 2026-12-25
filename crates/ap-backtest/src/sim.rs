//! The chronological, event-driven simulator: a line-for-line port of
//! `runHistoricalBacktest` in `lib/quant/backtest.ts`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use ap_core::enums::ProviderId;
use ap_core::types::Candle;
use ap_indicators::CandleView;
use ap_strategy::{IndicatorSnapshot, StrategyRegistry, StrategySignal, evaluate_strategy_at_bar};
use jiff::Timestamp;
use rayon::prelude::*;

use crate::error::{BacktestError, MINIMUM_CANDLES};
use crate::metrics::{self, Annualization};
use crate::model::{
    BacktestAssumptions, BacktestMetrics, BacktestRequest, BacktestResult, BacktestTrade,
    EquityPoint, ExitReason, TradeSide,
};

/// The reference's fixed execution-model sentence.
const EXECUTION_MODEL: &str = "Next-bar open fills with conservative intra-bar stop-loss precedence; 1x max unlevered cash cap.";

/// The reference's fixed disclaimer.
const DISCLAIMER: &str = "Historical simulation on genuine market data. Past backtest performance does not guarantee future returns.";

/// Replays `candles` through `request.strategy_id` and returns the reference's
/// `BacktestResult`.
///
/// `provider` is recorded on the result; `generated_at` replaces the
/// reference's `Date.now()` calls, which keeps the function pure and lets a
/// parity test feed the exporter's frozen clock. Both the `BT-<base36>` id and
/// `generatedAt` derive from it.
///
/// # Errors
///
/// Returns [`BacktestError::InsufficientCandles`] when `candles` holds fewer
/// than [`MINIMUM_CANDLES`] bars, before any state is built.
///
/// # Examples
///
/// ```
/// use ap_backtest::{BacktestRequest, MINIMUM_CANDLES, run_historical_backtest};
/// use ap_core::enums::{ProviderId, Timeframe};
/// use ap_strategy::StrategyId;
/// use jiff::Timestamp;
///
/// let request = BacktestRequest {
///     symbol: "BTC/USD".to_owned(),
///     timeframe: Timeframe::H1,
///     strategy_id: StrategyId::EmaCrossover,
///     initial_capital: 100_000.0,
///     fee_bps: 4.0,
///     slippage_bps: 3.0,
///     risk_per_trade_pct: 1.0,
///     stop_loss_atr_mult: 2.0,
/// };
/// let generated_at = Timestamp::from_millisecond(1_767_225_600_000).expect("valid instant");
/// let error = run_historical_backtest(&request, &[], ProviderId::Hyperliquid, generated_at)
///     .expect_err("an empty series is rejected");
/// assert_eq!(MINIMUM_CANDLES, 35);
/// assert!(error.to_string().contains("minimum 35 required"));
/// ```
pub fn run_historical_backtest(
    request: &BacktestRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
) -> Result<BacktestResult, BacktestError> {
    let annualization = Annualization::reference(request.timeframe);
    run_historical_backtest_with(request, candles, provider, generated_at, &annualization)
}

/// [`run_historical_backtest`] with the market's own number of bars in a year.
///
/// The trades, the equity curve and every other metric are the same; only the
/// Sharpe and Sortino ratios and the sentence that says how they were scaled
/// depend on `annualization` (AP-020).
///
/// # Errors
///
/// The same as [`run_historical_backtest`].
pub fn run_historical_backtest_with(
    request: &BacktestRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    annualization: &Annualization,
) -> Result<BacktestResult, BacktestError> {
    if candles.len() < MINIMUM_CANDLES {
        return Err(BacktestError::InsufficientCandles {
            symbol: request.symbol.clone(),
            received: candles.len(),
            minimum: MINIMUM_CANDLES,
        });
    }
    Ok(Session::new(request, candles, provider, generated_at, annualization).run())
}

/// [`run_historical_backtest_with`] with cooperative cancellation and a wall-clock
/// deadline for daemon-served research runs.
///
/// The cancellation flag and deadline are checked before building indicator snapshots,
/// every 64 bars in the simulation loop, and before finalization. Leaving
/// [`run_historical_backtest_with`] untouched keeps the benchmark hot path unchanged.
///
/// # Errors
///
/// Returns [`BacktestError::InsufficientCandles`] below [`MINIMUM_CANDLES`],
/// [`BacktestError::Cancelled`] when `cancel` is set, or [`BacktestError::TimedOut`]
/// once `deadline` has passed.
pub fn run_historical_backtest_cancellable(
    request: &BacktestRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    annualization: &Annualization,
    cancel: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<BacktestResult, BacktestError> {
    if candles.len() < MINIMUM_CANDLES {
        return Err(BacktestError::InsufficientCandles {
            symbol: request.symbol.clone(),
            received: candles.len(),
            minimum: MINIMUM_CANDLES,
        });
    }
    check_budget(cancel, deadline)?;
    let session = Session::new(request, candles, provider, generated_at, annualization);
    session.run_cancellable(cancel, deadline)
}

fn check_budget(cancel: &AtomicBool, deadline: Option<Instant>) -> Result<(), BacktestError> {
    if cancel.load(Ordering::Acquire) {
        return Err(BacktestError::Cancelled);
    }
    if deadline.is_some_and(|limit| Instant::now() >= limit) {
        return Err(BacktestError::TimedOut);
    }
    Ok(())
}

/// What a bot had to work with, for a backtest that is compared with its trades.
#[derive(Debug, Clone, Copy)]
pub struct LiveConditions<'a> {
    /// How many closed bars the bot decides on.
    pub window_bars: usize,
    /// For every candle, whether the bot was there when it closed. One that is
    /// missing at the end counts as `false`.
    pub seen: &'a [bool],
}

/// [`run_historical_backtest`] under the conditions a bot traded in.
///
/// - The strategy sees the last [`LiveConditions::window_bars`] bars and not the
///   whole series. It matters to a strategy that reads the series-anchored VWAP.
/// - No signal comes from a bar that the bot was not there for, so the candles
///   before its start only fill the window.
/// - A stop that such a bar reached fills at the first open after it, because the
///   paper venue stands still while the daemon does.
///
/// # Errors
///
/// The same as [`run_historical_backtest`].
pub fn run_backtest_under(
    request: &BacktestRequest,
    candles: &[Candle],
    provider: ProviderId,
    generated_at: Timestamp,
    conditions: &LiveConditions<'_>,
) -> Result<BacktestResult, BacktestError> {
    if candles.len() < MINIMUM_CANDLES {
        return Err(BacktestError::InsufficientCandles {
            symbol: request.symbol.clone(),
            received: candles.len(),
            minimum: MINIMUM_CANDLES,
        });
    }
    let signals = (0..candles.len())
        .into_par_iter()
        .map(|index| {
            let seen = conditions.seen.get(index).copied().unwrap_or(false);
            seen.then(|| {
                let start = (index + 1).saturating_sub(conditions.window_bars);
                let window = &candles[start..=index];
                let snapshot = IndicatorSnapshot::from_candles(window);
                evaluate_strategy_at_bar(request.strategy_id, window, &snapshot, window.len() - 1)
            })
        })
        .collect();
    let annualization = Annualization::reference(request.timeframe);
    let mut session = Session::new(request, candles, provider, generated_at, &annualization);
    session.live = Some(signals);
    Ok(session.run())
}

/// A queued signal: the reference's `'BUY' | 'SELL' | null`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingOrder {
    /// Enter long at the next bar's open.
    Buy,
    /// Close the long at the next bar's open.
    Sell,
}

/// The single long position the simulator can hold.
#[derive(Debug, Clone, Copy)]
struct OpenPosition {
    /// Filled quantity.
    qty: f64,
    /// Entry fill price, slippage included.
    entry_price: f64,
    /// Entry bar open time.
    entry_time: Timestamp,
    /// Entry taker fee.
    entry_fee: f64,
    /// Cash value of the entry slippage.
    entry_slippage: f64,
    /// Trigger price of the conservative stop.
    stop_price: f64,
}

/// All mutable state of one run.
///
/// The fields mirror the locals of the reference function one for one, so a
/// reader can diff the loop below against the TypeScript source.
#[derive(Debug)]
struct Session<'a> {
    /// Inputs of the run.
    request: &'a BacktestRequest,
    /// Closed bars, in order.
    candles: &'a [Candle],
    /// Numeric view of `candles`.
    views: Vec<CandleView>,
    /// Indicators built once from `candles`.
    snapshot: IndicatorSnapshot,
    /// Provider recorded on the result.
    provider: ProviderId,
    /// Generation instant recorded on the result.
    generated_at: Timestamp,
    /// How many bars make a year.
    annualization: &'a Annualization,
    /// The signal of every bar a bot was there for, when the run follows a bot;
    /// see [`run_backtest_under`].
    live: Option<Vec<Option<StrategySignal>>>,
    /// `max(0, feeBps) / 10_000`.
    fee_rate: f64,
    /// `max(0, slippageBps) / 10_000`.
    slip_rate: f64,
    /// `clamp(riskPerTradePct, 0.1, 5) / 100`.
    risk_pct: f64,
    /// `max(0.5, stopLossAtrMult)`.
    stop_mult: f64,
    /// Close of the first bar, the benchmark denominator.
    first_close: f64,
    /// Cash balance.
    cash: f64,
    /// Open long, if any.
    open: Option<OpenPosition>,
    /// Signal queued for the next bar.
    pending: Option<PendingOrder>,
    /// Bars with an open position.
    bars_in_market: usize,
    /// Realized trades.
    trades: Vec<BacktestTrade>,
    /// Mark-to-market equity, one point per bar.
    equity_curve: Vec<EquityPoint>,
    /// Per-bar simple returns, from bar one onward.
    bar_returns: Vec<f64>,
    /// Running peak of mark-to-market equity.
    peak_equity: f64,
    /// Equity at the previous bar, or the starting capital before bar zero.
    prev_equity: f64,
}

impl<'a> Session<'a> {
    /// Builds the derived state; the caller has already validated the length.
    fn new(
        request: &'a BacktestRequest,
        candles: &'a [Candle],
        provider: ProviderId,
        generated_at: Timestamp,
        annualization: &'a Annualization,
    ) -> Self {
        let views = CandleView::series(candles);
        let first_close = views[0].close;
        Self {
            request,
            candles,
            snapshot: IndicatorSnapshot::from_candles(candles),
            views,
            provider,
            generated_at,
            annualization,
            live: None,
            fee_rate: request.fee_bps.max(0.0) / 10_000.0,
            slip_rate: request.slippage_bps.max(0.0) / 10_000.0,
            risk_pct: request.risk_per_trade_pct.clamp(0.1, 5.0) / 100.0,
            stop_mult: request.stop_loss_atr_mult.max(0.5),
            first_close,
            cash: request.initial_capital,
            open: None,
            pending: None,
            bars_in_market: 0,
            trades: Vec::new(),
            equity_curve: Vec::with_capacity(candles.len()),
            bar_returns: Vec::with_capacity(candles.len().saturating_sub(1)),
            peak_equity: request.initial_capital,
            prev_equity: request.initial_capital,
        }
    }

    /// Runs the bar loop, then the final forced close and the metrics.
    fn run(mut self) -> BacktestResult {
        for index in 0..self.candles.len() {
            let time = self.candles[index].time;
            self.execute_pending(index, time);
            self.check_stop(index, time);
            self.evaluate(index);
            self.mark(index);
        }
        self.finish()
    }

    /// Runs the bar loop while checking `cancel` and `deadline` every 64 bars.
    fn run_cancellable(
        mut self,
        cancel: &AtomicBool,
        deadline: Option<Instant>,
    ) -> Result<BacktestResult, BacktestError> {
        for index in 0..self.candles.len() {
            if index % 64 == 0 {
                check_budget(cancel, deadline)?;
            }
            let time = self.candles[index].time;
            self.execute_pending(index, time);
            self.check_stop(index, time);
            self.evaluate(index);
            self.mark(index);
        }
        check_budget(cancel, deadline)?;
        Ok(self.finish())
    }

    /// Step 1: fills the signal queued by the previous bar at this bar's open.
    ///
    /// A queued order survives a bar in which it cannot act (a `SELL` with no
    /// position), exactly like the reference's `else if` chain.
    fn execute_pending(&mut self, index: usize, time: Timestamp) {
        let bar = self.views[index];
        match (self.pending, self.open.is_some()) {
            (Some(PendingOrder::Buy), false) => {
                self.enter(index, time);
                self.pending = None;
            }
            (Some(PendingOrder::Sell), true) => {
                self.close(bar.open, time, ExitReason::Signal);
                self.pending = None;
            }
            _ => {}
        }
    }

    /// Opens the long with the reference's risk-budget and cash-cap sizing.
    fn enter(&mut self, index: usize, time: Timestamp) {
        let bar = self.views[index];
        let fill_price = bar.open * (1.0 + self.slip_rate);
        let atr = index
            .checked_sub(1)
            .and_then(|previous| self.snapshot.atr14.get(previous).copied().flatten())
            .unwrap_or(bar.open * 0.015);
        let stop_distance = (atr * self.stop_mult).max(fill_price * 0.005);

        let risk_budget = self.cash * self.risk_pct;
        let risk_qty = risk_budget / stop_distance;
        let max_affordable_qty = (self.cash * 0.95) / (fill_price * (1.0 + self.fee_rate));
        let qty = risk_qty.min(max_affordable_qty);

        if qty > 0.0 && qty.is_finite() {
            let notional = qty * fill_price;
            let fee = notional * self.fee_rate;
            self.cash -= notional + fee;
            self.open = Some(OpenPosition {
                qty,
                entry_price: fill_price,
                entry_time: time,
                entry_fee: fee,
                entry_slippage: qty * bar.open * self.slip_rate,
                stop_price: fill_price - stop_distance,
            });
        }
    }

    /// Step 2: the conservative intra-bar stop, checked *after* any fill.
    ///
    /// The fill is `min(open, stop)`: a bar that gaps below the stop cannot
    /// fill at the stop itself, and a bar that opens below it fills at the
    /// open.
    fn check_stop(&mut self, index: usize, time: Timestamp) {
        if self.live.as_ref().is_some_and(|bars| bars[index].is_none()) {
            return;
        }
        let bar = self.views[index];
        let raw_price = {
            let Some(position) = self.open.as_ref() else {
                return;
            };
            if bar.low > position.stop_price {
                return;
            }
            bar.open.min(position.stop_price)
        };
        self.close(raw_price, time, ExitReason::StopLoss);
    }

    /// Step 3: evaluates the strategy on this closed bar and queues the signal.
    fn evaluate(&mut self, index: usize) {
        if index + 1 >= self.candles.len() {
            return;
        }
        let signal = match &self.live {
            Some(bars) => bars[index].unwrap_or(StrategySignal::Hold),
            None => evaluate_strategy_at_bar(
                self.request.strategy_id,
                self.candles,
                &self.snapshot,
                index,
            ),
        };
        match signal {
            StrategySignal::Buy if self.open.is_none() => self.pending = Some(PendingOrder::Buy),
            StrategySignal::Sell if self.open.is_some() => self.pending = Some(PendingOrder::Sell),
            _ => {}
        }
    }

    /// Step 4: counts market exposure and marks the book to the bar close.
    fn mark(&mut self, index: usize) {
        let bar = self.views[index];
        if self.open.is_some() {
            self.bars_in_market += 1;
        }
        let position_value = self.open.map_or(0.0, |position| position.qty * bar.close);
        let equity = self.cash + position_value;
        if equity > self.peak_equity {
            self.peak_equity = equity;
        }
        let drawdown_pct = if self.peak_equity > 0.0 {
            ((self.peak_equity - equity) / self.peak_equity) * 100.0
        } else {
            0.0
        };
        let benchmark = self.request.initial_capital * (bar.close / self.first_close);

        if index > 0 && self.prev_equity > 0.0 {
            self.bar_returns
                .push((equity - self.prev_equity) / self.prev_equity);
        }
        self.prev_equity = equity;

        self.equity_curve.push(EquityPoint {
            time: self.candles[index].time,
            equity,
            drawdown_pct,
            benchmark,
        });
    }

    /// Closes the open long at `raw_price` with slippage and fees applied.
    fn close(&mut self, raw_price: f64, time: Timestamp, reason: ExitReason) {
        let Some(position) = self.open.take() else {
            return;
        };
        let fill_price = raw_price * (1.0 - self.slip_rate);
        let proceeds = position.qty * fill_price;
        let exit_fee = proceeds * self.fee_rate;
        let exit_slippage = position.qty * raw_price * self.slip_rate;
        let gross_pnl = (fill_price - position.entry_price) * position.qty;
        let fees = position.entry_fee + exit_fee;
        let net_pnl = gross_pnl - fees;
        self.cash += proceeds - exit_fee;

        let id = format!("BT-{}", self.trades.len() + 1);
        self.trades.push(BacktestTrade {
            id,
            entry_time: position.entry_time,
            exit_time: time,
            side: TradeSide::Long,
            entry_price: position.entry_price,
            exit_price: fill_price,
            qty: position.qty,
            gross_pnl,
            fees,
            slippage_cost: position.entry_slippage + exit_slippage,
            net_pnl,
            return_pct: if position.entry_price > 0.0 {
                ((fill_price - position.entry_price) / position.entry_price) * 100.0
            } else {
                0.0
            },
            exit_reason: reason,
        });
    }

    /// Final forced close, then the result document.
    fn finish(mut self) -> BacktestResult {
        let last_index = self.candles.len() - 1;
        if self.open.is_some() {
            let close = self.views[last_index].close;
            let time = self.candles[last_index].time;
            self.close(close, time, ExitReason::EndOfData);
        }

        let final_equity = self.cash;
        let metrics = self.metrics(final_equity);
        let definition = StrategyRegistry::definition(self.request.strategy_id);

        BacktestResult {
            id: format!("BT-{}", base36_upper(self.generated_at.as_millisecond())),
            symbol: self.request.symbol.clone(),
            timeframe: self.request.timeframe,
            strategy_id: self.request.strategy_id,
            strategy_name: definition.name.to_owned(),
            provider: self.provider,
            candle_count: self.candles.len(),
            start_time: self.candles[0].time,
            end_time: self.candles[last_index].time,
            initial_capital: self.request.initial_capital,
            final_equity,
            assumptions: BacktestAssumptions {
                fee_bps: self.request.fee_bps,
                slippage_bps: self.request.slippage_bps,
                execution_model: EXECUTION_MODEL.to_owned(),
                annualization_basis: self.annualization.basis().to_owned(),
                disclaimer: DISCLAIMER.to_owned(),
            },
            metrics,
            equity_curve: self.equity_curve,
            trades: self.trades,
            generated_at: self.generated_at,
        }
    }

    /// The reference's metric block, in its original summation order.
    ///
    /// The block itself lives in [`crate::metrics`] so the margin simulator
    /// can share it; the input here is exactly what this method used to read
    /// from `self`, so the spot path's numbers are unchanged.
    fn metrics(&self, final_equity: f64) -> BacktestMetrics {
        let last_index = self.candles.len() - 1;
        metrics::compute(&metrics::MetricsInput {
            request: self.request,
            annualization: self.annualization,
            candle_count: self.candles.len(),
            start_time: self.candles[0].time,
            end_time: self.candles[last_index].time,
            first_close: self.first_close,
            last_close: self.views[last_index].close,
            equity_curve: &self.equity_curve,
            trades: &self.trades,
            bars_in_market: self.bars_in_market,
            bar_returns: &self.bar_returns,
            final_equity,
        })
    }
}

/// Uppercase base-36 spelling of the generation instant.
pub(crate) fn base36_upper(milliseconds: i64) -> String {
    const DIGITS: [char; 36] = [
        '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h',
        'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's', 't', 'u', 'v', 'w', 'x', 'y', 'z',
    ];
    let mut value = u64::try_from(milliseconds).unwrap_or(0);
    if value == 0 {
        return "0".to_owned();
    }
    let mut encoded = String::new();
    while value > 0 {
        let digit = usize::try_from(value % 36).unwrap_or(0);
        encoded.insert(0, DIGITS[digit]);
        value /= 36;
    }
    encoded.to_uppercase()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::float_cmp)]

    use super::*;

    /// Hourly bars of a market that swings by a tenth every 80 hours.
    fn swings(count: i32) -> Vec<Candle> {
        (0..count)
            .map(|hour| {
                let price = |hour: i32| {
                    let wave = (f64::from(hour) / 80.0 * std::f64::consts::TAU).sin();
                    let cents = ((50_000.0 + 5_000.0 * wave) * 100.0).round();
                    rust_decimal::Decimal::from_f64_retain(cents / 100.0)
                        .unwrap()
                        .round_dp(2)
                };
                let (open, close) = (price(hour), price(hour + 1));
                let exact = |value| ap_core::money::Price::new(value).unwrap();
                Candle {
                    time: Timestamp::from_second(1_767_225_600 + i64::from(hour) * 3_600).unwrap(),
                    open: exact(open),
                    high: exact(open.max(close)),
                    low: exact(open.min(close)),
                    close: exact(close),
                    volume: "1".parse().unwrap(),
                    trades: None,
                }
            })
            .collect()
    }

    fn request() -> BacktestRequest {
        BacktestRequest {
            symbol: "BTC/USD".to_owned(),
            timeframe: ap_core::enums::Timeframe::H1,
            strategy_id: ap_strategy::StrategyId::EmaCrossover,
            initial_capital: 5_000.0,
            fee_bps: 4.0,
            slippage_bps: 3.0,
            risk_per_trade_pct: 1.0,
            stop_loss_atr_mult: 2.0,
        }
    }

    fn under(candles: &[Candle], seen: &[bool]) -> Vec<BacktestTrade> {
        let conditions = LiveConditions {
            window_bars: candles.len(),
            seen,
        };
        let now = Timestamp::UNIX_EPOCH;
        run_backtest_under(&request(), candles, ProviderId::Kraken, now, &conditions)
            .unwrap()
            .trades
    }

    #[test]
    fn a_bot_that_saw_every_bar_is_the_plain_backtest() {
        let candles = swings(600);
        let plain = run_historical_backtest(
            &request(),
            &candles,
            ProviderId::Kraken,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        assert!(plain.trades.len() >= 4, "{}", plain.trades.len());
        assert_eq!(under(&candles, &vec![true; candles.len()]), plain.trades);
    }

    #[test]
    fn nothing_is_decided_in_a_bar_the_bot_was_not_there_for() {
        let candles = swings(600);
        let all = under(&candles, &vec![true; candles.len()]);
        let hour = |at: Timestamp| {
            usize::try_from((at.as_second() - candles[0].time.as_second()) / 3_600).unwrap()
        };

        // The bot starts in the middle: what came before only fills its window.
        let start = hour(all[1].entry_time) + 1;
        let seen: Vec<bool> = (0..candles.len()).map(|index| index >= start).collect();
        let later = under(&candles, &seen);
        assert!(!later.is_empty());
        assert!(later.iter().all(|trade| hour(trade.entry_time) > start));

        // Asleep when a signal closes: that trade is not made.
        let signal = hour(all[1].entry_time) - 1;
        let seen: Vec<bool> = (0..candles.len()).map(|index| index != signal).collect();
        let missed = under(&candles, &seen);
        assert_eq!(missed[0].entry_time, all[0].entry_time);
        assert_ne!(missed[1].entry_time, all[1].entry_time);
    }

    #[test]
    fn a_stop_that_is_reached_while_the_daemon_is_off_fills_when_it_is_back() {
        // The market falls through the stop two bars after the first entry.
        let mut candles = swings(600);
        let first = under(&candles, &vec![true; candles.len()])[0].clone();
        let entry = candles
            .iter()
            .position(|bar| bar.time == first.entry_time)
            .unwrap();
        let crash = entry + 2;
        for (index, price) in [(crash, "40000"), (crash + 1, "39000"), (crash + 2, "41000")] {
            let price: ap_core::money::Price = price.parse().unwrap();
            let bar = &mut candles[index];
            (bar.open, bar.high, bar.low, bar.close) = (price, price, price, price);
        }
        let exit = |seen: &[bool]| {
            let trade = under(&candles, seen)[0].clone();
            assert_eq!(trade.exit_reason, ExitReason::StopLoss);
            (trade.exit_time, trade.exit_price)
        };
        let mut seen = vec![true; candles.len()];
        assert_eq!(exit(&seen), (candles[crash].time, 40_000.0 * 0.9997));
        seen[crash] = false;
        seen[crash + 1] = false;
        assert_eq!(exit(&seen), (candles[crash + 2].time, 41_000.0 * 0.9997));
    }

    #[test]
    fn base36_matches_javascript_for_the_frozen_clock() {
        assert_eq!(base36_upper(1_767_225_600_000), "MJUOHS00");
        assert_eq!(base36_upper(0), "0");
        assert_eq!(base36_upper(-1), "0");
    }

    #[test]
    fn cancellable_backtest_matches_standard_and_stops_on_cancel_or_timeout() {
        let candles = swings(200);
        let request = BacktestRequest {
            symbol: "BTC/USD".to_owned(),
            timeframe: ap_core::enums::Timeframe::H1,
            strategy_id: ap_strategy::StrategyId::EmaCrossover,
            initial_capital: 100_000.0,
            fee_bps: 4.0,
            slippage_bps: 3.0,
            risk_per_trade_pct: 1.0,
            stop_loss_atr_mult: 2.0,
        };
        let generated_at = Timestamp::from_millisecond(1_767_225_600_000).unwrap();
        let annualization = Annualization::reference(request.timeframe);
        let expected = run_historical_backtest_with(
            &request,
            &candles,
            ProviderId::Coinbase,
            generated_at,
            &annualization,
        )
        .unwrap();

        let keep_going = AtomicBool::new(false);
        let got = run_historical_backtest_cancellable(
            &request,
            &candles,
            ProviderId::Coinbase,
            generated_at,
            &annualization,
            &keep_going,
            Some(Instant::now() + std::time::Duration::from_secs(30)),
        )
        .unwrap();
        assert_eq!(got, expected);

        let cancelled = AtomicBool::new(true);
        assert_eq!(
            run_historical_backtest_cancellable(
                &request,
                &candles,
                ProviderId::Coinbase,
                generated_at,
                &annualization,
                &cancelled,
                None,
            ),
            Err(BacktestError::Cancelled)
        );

        let expired = Instant::now().checked_sub(std::time::Duration::from_millis(1));
        assert_eq!(
            run_historical_backtest_cancellable(
                &request,
                &candles,
                ProviderId::Coinbase,
                generated_at,
                &annualization,
                &keep_going,
                expired,
            ),
            Err(BacktestError::TimedOut)
        );
    }
}
