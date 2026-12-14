//! The reference's metric block, shared by the spot and margin simulators.
//!
//! This module is a mechanical extraction of the metric computation that used
//! to live inside `Session::metrics` in [`crate::sim`]. The arithmetic, the
//! summation order, and every clamp are byte-for-byte the same expressions:
//! the spot simulator feeds this module exactly the values it used to read
//! from its own fields, so the golden fixtures keep comparing identical
//! numbers. The margin simulator in [`crate::margin`] feeds the same shape of
//! input, converted from its exact-decimal ledger at the report boundary.
//!
//! Everything here is `f64`. Metrics are a report, not accounting: the ledger
//! that produces the equity curve is [`rust_decimal::Decimal`]-exact, and this
//! module only turns finished equity points into ratios.

use std::cmp::Ordering;

use ap_core::enums::Timeframe;
use jiff::Timestamp;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::model::{BacktestMetrics, BacktestRequest, BacktestTrade, EquityPoint};

/// How many bars of a sample make a year, for the Sharpe and Sortino ratios.
///
/// A ratio of per-bar returns is scaled by the square root of this number, so it
/// has to count the bars the market really has. [`Annualization::reference`] is
/// the reference's rule and the parity contract: every market is open around the
/// clock. It overstates the Sharpe ratio of a US equity more than twice (AP-020),
/// so a caller that knows the market's calendar passes
/// [`Annualization::bars_per_year`] instead.
#[derive(Debug, Clone, PartialEq)]
pub struct Annualization {
    periods: f64,
    basis: String,
}

impl Annualization {
    /// The reference's rule: every market trades 24 hours a day, 365 days a year.
    #[must_use]
    pub fn reference(timeframe: Timeframe) -> Self {
        Self::bars_per_year(f64::from(periods_per_year(timeframe)), timeframe, None)
    }

    /// `periods` bars of `timeframe` a year, with the name of the `calendar` they
    /// were counted from, or `None` for a market that never closes. A number that
    /// is not positive counts as one bar.
    #[must_use]
    pub fn bars_per_year(periods: f64, timeframe: Timeframe, calendar: Option<&str>) -> Self {
        let periods = if periods.is_finite() && periods > 0.0 {
            periods
        } else {
            1.0
        };
        let timeframe = timeframe_wire(timeframe);
        Self {
            periods,
            basis: calendar.map_or_else(
                || format!("{periods} periods/yr ({timeframe})"),
                |calendar| format!("{periods} periods/yr ({timeframe}, {calendar})"),
            ),
        }
    }

    /// The sentence a report prints, such as `8760 periods/yr (1h)`.
    #[must_use]
    pub fn basis(&self) -> &str {
        &self.basis
    }
}

/// Everything the reference's metric block reads from one run.
///
/// The `f64` fields are supplied by the caller so this module never converts
/// a price: the spot simulator's `CandleView` already holds the reference's
/// exact double, and the margin simulator converts its decimal equity at the
/// same report boundary.
#[derive(Debug)]
pub(crate) struct MetricsInput<'a> {
    /// Inputs of the run (initial capital).
    pub request: &'a BacktestRequest,
    /// How many bars make a year.
    pub annualization: &'a Annualization,
    /// Number of bars in the sample.
    pub candle_count: usize,
    /// Open time of the first bar.
    pub start_time: Timestamp,
    /// Open time of the last bar.
    pub end_time: Timestamp,
    /// Close of the first bar, the benchmark denominator.
    pub first_close: f64,
    /// Close of the last bar, the benchmark numerator.
    pub last_close: f64,
    /// Mark-to-market equity, one point per bar.
    pub equity_curve: &'a [EquityPoint],
    /// Realized trades.
    pub trades: &'a [BacktestTrade],
    /// Bars with an open position.
    pub bars_in_market: usize,
    /// Per-bar simple returns, from bar one onward.
    pub bar_returns: &'a [f64],
    /// Equity after every position was closed.
    pub final_equity: f64,
}

/// The reference's metric block, in its original summation order.
pub(crate) fn compute(input: &MetricsInput<'_>) -> BacktestMetrics {
    let initial_capital = input.request.initial_capital;
    let final_equity = input.final_equity;
    let net_pnl = final_equity - initial_capital;
    let total_return_pct = (net_pnl / initial_capital) * 100.0;

    let benchmark_buy_hold_pct =
        ((input.last_close - input.first_close) / input.first_close) * 100.0;
    let excess_return_pct = total_return_pct - benchmark_buy_hold_pct;

    let elapsed_years = (millis_between(input.start_time, input.end_time)
        / (365.25 * 86_400_000.0))
        .max(1.0 / 365.25);
    let cagr_pct = if final_equity > 0.0 {
        ((final_equity / initial_capital).powf(1.0 / elapsed_years) - 1.0) * 100.0
    } else {
        -100.0
    };

    let max_drawdown_pct = input
        .equity_curve
        .iter()
        .map(|point| point.drawdown_pct)
        .fold(0.0_f64, f64::max);
    let drawdown_sum: f64 = input
        .equity_curve
        .iter()
        .map(|point| point.drawdown_pct)
        .sum();
    let avg_drawdown_pct = drawdown_sum / count(input.equity_curve.len()).max(1.0);

    let (sharpe_ratio, sortino_ratio) = risk_ratios(input.bar_returns, input.annualization);
    let calmar_ratio = if max_drawdown_pct > 0.0 {
        cagr_pct / max_drawdown_pct
    } else {
        0.0
    };
    let (profit_factor, win_rate_pct, avg_win, avg_loss) = trade_statistics(input.trades);
    let expectancy = if input.trades.is_empty() {
        0.0
    } else {
        net_pnl / count(input.trades.len())
    };
    let exposure_pct = count(input.bars_in_market) / count(input.candle_count) * 100.0;
    let (var95_pct, expected_shortfall95_pct) = tail_risk(input.bar_returns);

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
        total_trades: input.trades.len(),
        avg_win,
        avg_loss,
        expectancy,
        exposure_pct,
        var95_pct,
        expected_shortfall95_pct,
    }
}

/// Annualized Sharpe and Sortino ratios of the per-bar returns.
fn risk_ratios(bar_returns: &[f64], annualization: &Annualization) -> (f64, f64) {
    let ann_factor = annualization.periods.sqrt();
    let sample = bar_returns.len();
    let mean = if sample > 0 {
        bar_returns.iter().sum::<f64>() / count(sample)
    } else {
        0.0
    };
    let std_dev = if sample > 1 {
        let variance = bar_returns
            .iter()
            .map(|value| (value - mean).powi(2))
            .sum::<f64>()
            / count(sample - 1);
        variance.sqrt()
    } else {
        0.0
    };
    let downside: Vec<f64> = bar_returns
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
fn trade_statistics(trades: &[BacktestTrade]) -> (f64, f64, f64, f64) {
    let mut gross_win = 0.0_f64;
    let mut gross_loss = 0.0_f64;
    let mut wins = 0_usize;
    let mut losses = 0_usize;
    for trade in trades {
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
    let win_rate_pct = if trades.is_empty() {
        0.0
    } else {
        count(wins) / count(trades.len()) * 100.0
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
fn tail_risk(bar_returns: &[f64]) -> (f64, f64) {
    let mut sorted = bar_returns.to_vec();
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
fn millis_between(start: jiff::Timestamp, end: jiff::Timestamp) -> f64 {
    (end.as_millisecond() - start.as_millisecond()) as f64
}

/// Converts an exact decimal to the reference's `f64`.
///
/// The spot simulator already holds its prices as `f64`; the margin simulator
/// keeps an exact ledger and converts only here, at the report boundary. Every
/// value that reaches this function is rounded to at most twelve fractional
/// digits, so `to_f64` is correctly rounded.
pub(crate) fn decimal_as_f64(value: Decimal) -> f64 {
    value.to_f64().unwrap_or(0.0)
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
        Timeframe::S1 => "1s",
        Timeframe::M1 => "1m",
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::H1 => "1h",
        Timeframe::H4 => "4h",
        Timeframe::D1 => "1d",
        _ => "custom",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::float_cmp)]

    use super::*;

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
    fn the_ratios_scale_with_the_square_root_of_the_bars_in_a_year() {
        let returns = [0.01, -0.005, 0.007, -0.002, 0.004];
        let reference = Annualization::reference(Timeframe::H1);
        assert_eq!(reference.basis(), "8760 periods/yr (1h)");
        let equities = Annualization::bars_per_year(1_752.5, Timeframe::H1, Some("US_EQUITIES"));
        assert_eq!(equities.basis(), "1752.5 periods/yr (1h, US_EQUITIES)");

        let (sharpe, sortino) = risk_ratios(&returns, &reference);
        let (fewer_sharpe, fewer_sortino) = risk_ratios(&returns, &equities);
        let expected = (8_760.0_f64 / 1_752.5).sqrt();
        assert!((sharpe / fewer_sharpe - expected).abs() < 1e-12);
        assert!((sortino / fewer_sortino - expected).abs() < 1e-12);
    }

    #[test]
    fn a_year_without_bars_never_divides_or_goes_negative() {
        for periods in [0.0, -5.0, f64::NAN, f64::INFINITY] {
            let odd = Annualization::bars_per_year(periods, Timeframe::D1, None);
            assert_eq!(odd.basis(), "1 periods/yr (1d)");
        }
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
        let start = jiff::Timestamp::from_millisecond(1_000).expect("valid instant");
        let end = jiff::Timestamp::from_millisecond(2_500).expect("valid instant");
        assert_eq!(millis_between(start, end), 1_500.0);
        assert_eq!(millis_between(end, start), -1_500.0);
    }
}
