//! The chronological, event-driven simulator: a line-for-line port of
//! `runHistoricalBacktest` in `lib/quant/backtest.ts`.

use std::cmp::Ordering;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_indicators::CandleView;
use ap_strategy::{IndicatorSnapshot, StrategyRegistry, StrategySignal, evaluate_strategy_at_bar};
use jiff::Timestamp;

use crate::error::{BacktestError, MINIMUM_CANDLES};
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
    if candles.len() < MINIMUM_CANDLES {
        return Err(BacktestError::InsufficientCandles {
            symbol: request.symbol.clone(),
            received: candles.len(),
            minimum: MINIMUM_CANDLES,
        });
    }
    Ok(Session::new(request, candles, provider, generated_at).run())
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
        let signal = evaluate_strategy_at_bar(
            self.request.strategy_id,
            self.candles,
            &self.snapshot,
            index,
        );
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
                annualization_basis: format!(
                    "{} periods/yr ({})",
                    periods_per_year(self.request.timeframe),
                    timeframe_wire(self.request.timeframe)
                ),
                disclaimer: DISCLAIMER.to_owned(),
            },
            metrics,
            equity_curve: self.equity_curve,
            trades: self.trades,
            generated_at: self.generated_at,
        }
    }

    /// The reference's metric block, in its original summation order.
    fn metrics(&self, final_equity: f64) -> BacktestMetrics {
        let initial_capital = self.request.initial_capital;
        let net_pnl = final_equity - initial_capital;
        let total_return_pct = (net_pnl / initial_capital) * 100.0;

        let last_index = self.candles.len() - 1;
        let last_close = self.views[last_index].close;
        let benchmark_buy_hold_pct = ((last_close - self.first_close) / self.first_close) * 100.0;
        let excess_return_pct = total_return_pct - benchmark_buy_hold_pct;

        let elapsed_years = (millis_between(self.candles[0].time, self.candles[last_index].time)
            / (365.25 * 86_400_000.0))
            .max(1.0 / 365.25);
        let cagr_pct = if final_equity > 0.0 {
            ((final_equity / initial_capital).powf(1.0 / elapsed_years) - 1.0) * 100.0
        } else {
            -100.0
        };

        let max_drawdown_pct = self
            .equity_curve
            .iter()
            .map(|point| point.drawdown_pct)
            .fold(0.0_f64, f64::max);
        let drawdown_sum: f64 = self
            .equity_curve
            .iter()
            .map(|point| point.drawdown_pct)
            .sum();
        let avg_drawdown_pct = drawdown_sum / count(self.equity_curve.len()).max(1.0);

        let (sharpe_ratio, sortino_ratio) = self.risk_ratios();
        let calmar_ratio = if max_drawdown_pct > 0.0 {
            cagr_pct / max_drawdown_pct
        } else {
            0.0
        };
        let (profit_factor, win_rate_pct, avg_win, avg_loss) = self.trade_statistics();
        let expectancy = if self.trades.is_empty() {
            0.0
        } else {
            net_pnl / count(self.trades.len())
        };
        let exposure_pct = count(self.bars_in_market) / count(self.candles.len()) * 100.0;
        let (var95_pct, expected_shortfall95_pct) = self.tail_risk();

        BacktestMetrics {
            total_return_pct,
            net_pnl,
            cagr_pct: cagr_pct.clamp(-100.0, 9999.0),
            benchmark_buy_hold_pct,
            excess_return_pct,
            sharpe_ratio,
            sortino_ratio,
            calmar_ratio,
            max_drawdown_pct,
            avg_drawdown_pct,
            profit_factor,
            win_rate_pct,
            total_trades: self.trades.len(),
            avg_win,
            avg_loss,
            expectancy,
            exposure_pct,
            var95_pct,
            expected_shortfall95_pct,
        }
    }

    /// Annualized Sharpe and Sortino ratios of the per-bar returns.
    fn risk_ratios(&self) -> (f64, f64) {
        let ann_factor = f64::from(periods_per_year(self.request.timeframe)).sqrt();
        let sample = self.bar_returns.len();
        let mean = if sample > 0 {
            self.bar_returns.iter().sum::<f64>() / count(sample)
        } else {
            0.0
        };
        let std_dev = if sample > 1 {
            let variance = self
                .bar_returns
                .iter()
                .map(|value| (value - mean).powi(2))
                .sum::<f64>()
                / count(sample - 1);
            variance.sqrt()
        } else {
            0.0
        };
        let downside: Vec<f64> = self
            .bar_returns
            .iter()
            .copied()
            .filter(|value| *value < 0.0)
            .collect();
        let downside_dev = if downside.is_empty() {
            0.0
        } else {
            (downside.iter().map(|value| value * value).sum::<f64>() / count(sample)).sqrt()
        };

        let sharpe = if std_dev > 0.0 {
            (mean / std_dev) * ann_factor
        } else {
            0.0
        };
        let sortino = if downside_dev > 0.0 {
            (mean / downside_dev) * ann_factor
        } else {
            0.0
        };
        (sharpe, sortino)
    }

    /// Win rate, profit factor, and mean win/loss in the reference's order.
    fn trade_statistics(&self) -> (f64, f64, f64, f64) {
        let mut gross_win = 0.0_f64;
        let mut gross_loss = 0.0_f64;
        let mut wins = 0_usize;
        let mut losses = 0_usize;
        for trade in &self.trades {
            if trade.net_pnl > 0.0 {
                gross_win += trade.net_pnl;
                wins += 1;
            } else {
                gross_loss += trade.net_pnl;
                losses += 1;
            }
        }
        let gross_loss_abs = gross_loss.abs();
        let profit_factor = if gross_loss_abs > 0.0 {
            gross_win / gross_loss_abs
        } else if gross_win > 0.0 {
            99.0
        } else {
            0.0
        };
        let win_rate_pct = if self.trades.is_empty() {
            0.0
        } else {
            count(wins) / count(self.trades.len()) * 100.0
        };
        let avg_win = if wins == 0 {
            0.0
        } else {
            gross_win / count(wins)
        };
        let avg_loss = if losses == 0 {
            0.0
        } else {
            -gross_loss_abs / count(losses)
        };
        (profit_factor, win_rate_pct, avg_win, avg_loss)
    }

    /// Historical 95% `VaR` and expected shortfall of the per-bar returns.
    fn tail_risk(&self) -> (f64, f64) {
        let mut sorted = self.bar_returns.clone();
        sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal));
        if sorted.is_empty() {
            return (0.0, 0.0);
        }

        let var_index = floor_index(count(sorted.len()) * 0.05);
        let var95_pct = sorted[var_index].min(0.0).abs() * 100.0;

        let tail_len = (var_index + 1).max(1).min(sorted.len());
        let tail = &sorted[..tail_len];
        let tail_mean = tail.iter().sum::<f64>() / count(tail.len());
        let expected_shortfall95_pct = tail_mean.min(0.0).abs() * 100.0;
        (var95_pct, expected_shortfall95_pct)
    }
}

/// `Math.max(0, ...)`: the largest value, with an empty curve reading zero.
fn floor_index(value: f64) -> usize {
    // The index is `floor(len * 0.05)`, a non-negative fraction of a length.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = value.floor() as usize;
    index
}

/// Bar count as an `f64`. Counts are far below `2^53`, so the cast is exact.
#[allow(clippy::cast_precision_loss)]
fn count(value: usize) -> f64 {
    value as f64
}

/// Milliseconds between two instants as an `f64`.
///
/// Epoch milliseconds are far below `2^53`, so the cast is exact.
#[allow(clippy::cast_precision_loss)]
fn millis_between(start: Timestamp, end: Timestamp) -> f64 {
    (end.as_millisecond() - start.as_millisecond()) as f64
}

/// Annualization periods the reference uses for each timeframe.
const fn periods_per_year(timeframe: Timeframe) -> u32 {
    match timeframe {
        Timeframe::M1 => 525_600,
        Timeframe::M5 => 105_120,
        Timeframe::M15 => 35_040,
        Timeframe::H1 => 8_760,
        Timeframe::H4 => 2_190,
        Timeframe::D1 | _ => 365,
    }
}

/// Wire spelling of a timeframe, used in the annualization sentence.
const fn timeframe_wire(timeframe: Timeframe) -> &'static str {
    match timeframe {
        Timeframe::M1 => "1m",
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::H1 => "1h",
        Timeframe::H4 => "4h",
        Timeframe::D1 => "1d",
        _ => "custom",
    }
}

/// Uppercase base-36 spelling of the generation instant.
fn base36_upper(milliseconds: i64) -> String {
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

    fn instant(milliseconds: i64) -> Timestamp {
        Timestamp::from_millisecond(milliseconds).expect("valid instant")
    }

    #[test]
    fn base36_matches_javascript_for_the_frozen_clock() {
        assert_eq!(base36_upper(1_767_225_600_000), "MJUOHS00");
        assert_eq!(base36_upper(0), "0");
        assert_eq!(base36_upper(-1), "0");
    }

    #[test]
    fn periods_per_year_match_the_reference_table() {
        assert_eq!(periods_per_year(Timeframe::M1), 525_600);
        assert_eq!(periods_per_year(Timeframe::M5), 105_120);
        assert_eq!(periods_per_year(Timeframe::M15), 35_040);
        assert_eq!(periods_per_year(Timeframe::H1), 8_760);
        assert_eq!(periods_per_year(Timeframe::H4), 2_190);
        assert_eq!(periods_per_year(Timeframe::D1), 365);
    }

    #[test]
    fn timeframe_wire_spellings_match_the_reference() {
        assert_eq!(timeframe_wire(Timeframe::M15), "15m");
        assert_eq!(timeframe_wire(Timeframe::H1), "1h");
        assert_eq!(timeframe_wire(Timeframe::D1), "1d");
    }

    #[test]
    fn floor_index_matches_math_floor() {
        assert_eq!(floor_index(0.0), 0);
        assert_eq!(floor_index(0.999), 0);
        assert_eq!(floor_index(1.0), 1);
        assert_eq!(floor_index(149.95), 149);
    }

    #[test]
    fn millis_between_is_signed_and_exact() {
        let start = instant(1_000);
        let end = instant(2_500);
        assert_eq!(millis_between(start, end), 1_500.0);
        assert_eq!(millis_between(end, start), -1_500.0);
    }
}
