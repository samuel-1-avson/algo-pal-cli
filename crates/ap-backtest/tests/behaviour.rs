//! Behavioural tests for the parts of the simulator the golden fixtures do not
//! isolate: the minimum-history guard, causal execution, stop precedence, the
//! forced end-of-data close, cost accounting, sizing clamps, and the equity /
//! benchmark construction.

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::unwrap_used
)]

use ap_backtest::{
    BacktestError, BacktestRequest, BacktestResult, ExitReason, MINIMUM_CANDLES, TradeSide,
    run_historical_backtest,
};
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_core::{Price, Qty};
use ap_strategy::{IndicatorSnapshot, StrategyId, StrategySignal, evaluate_strategy_at_bar};
use jiff::Timestamp;

/// First bar of the synthetic series: 2026-01-01T00:00:00Z.
const BASE_TIME_MS: i64 = 1_767_225_600_000;

/// One hour in milliseconds.
const HOUR_MS: i64 = 3_600_000;

/// The frozen export instant the golden fixtures were generated with.
const GENERATED_AT_MS: i64 = 1_767_225_600_000;

/// Parses an exact price, failing loudly if the literal is out of range.
fn price(value: f64) -> Price {
    value.to_string().parse().expect("valid price literal")
}

/// A fixed volume for every synthetic bar.
fn volume() -> Qty {
    "10".parse().expect("valid quantity literal")
}

/// Reads a price back as an `f64` for arithmetic in assertions.
fn as_f64(value: Price) -> f64 {
    value.to_string().parse().expect("price is numeric")
}

/// Builds one synthetic candle.
fn candle(time_ms: i64, open: f64, high: f64, low: f64, close: f64) -> Candle {
    Candle {
        time: Timestamp::from_millisecond(time_ms).expect("valid instant"),
        open: price(open),
        high: price(high),
        low: price(low),
        close: price(close),
        volume: volume(),
        trades: None,
    }
}

/// A flat bar at `value` for the bar at `index`.
fn flat(index: usize, value: f64) -> Candle {
    let time = BASE_TIME_MS + i64::try_from(index).expect("small index") * HOUR_MS;
    candle(time, value, value, value, value)
}

/// A breakout bar: closes above the 100.0 channel that the flat bars built.
fn breakout(index: usize) -> Candle {
    let time = BASE_TIME_MS + i64::try_from(index).expect("small index") * HOUR_MS;
    candle(time, 100.0, 110.0, 100.0, 110.0)
}

/// A bar with an explicit body, used to gap through a stop.
fn shaped(index: usize, open: f64, high: f64, low: f64, close: f64) -> Candle {
    let time = BASE_TIME_MS + i64::try_from(index).expect("small index") * HOUR_MS;
    candle(time, open, high, low, close)
}

/// The standard request; costs are parameterised so accounting is visible.
fn request(fee_bps: f64, slippage_bps: f64) -> BacktestRequest {
    BacktestRequest {
        symbol: "SYNTH/USD".to_owned(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::DonchianBreakout,
        initial_capital: 100_000.0,
        fee_bps,
        slippage_bps,
        risk_per_trade_pct: 1.0,
        stop_loss_atr_mult: 2.0,
    }
}

/// Runs a synthetic series with the frozen provider and clock.
fn run(request: &BacktestRequest, candles: &[Candle]) -> Result<BacktestResult, BacktestError> {
    run_historical_backtest(
        request,
        candles,
        ProviderId::Hyperliquid,
        Timestamp::from_millisecond(GENERATED_AT_MS).expect("valid instant"),
    )
}

/// 60 bars: flat at 100 through bar 39, a Donchian breakout at bar 40, then
/// `after` shapes bars 41..59.
fn breakout_series(after: impl Fn(usize) -> Candle) -> Vec<Candle> {
    (0..60)
        .map(|index| match index {
            40 => breakout(index),
            0..=39 => flat(index, 100.0),
            _ => after(index),
        })
        .collect()
}

#[test]
fn rejects_a_series_shorter_than_the_reference_minimum() {
    let candles: Vec<Candle> = (0..MINIMUM_CANDLES - 1)
        .map(|index| flat(index, 100.0))
        .collect();
    let error = run(&request(0.0, 0.0), &candles).expect_err("34 candles must be rejected");

    assert_eq!(
        error,
        BacktestError::InsufficientCandles {
            symbol: "SYNTH/USD".to_owned(),
            received: 34,
            minimum: 35,
        }
    );
    assert_eq!(
        error.to_string(),
        "Insufficient historical candles for SYNTH/USD (34 received, minimum 35 required)."
    );
}

#[test]
fn accepts_exactly_the_minimum_number_of_candles() {
    let candles: Vec<Candle> = (0..MINIMUM_CANDLES)
        .map(|index| flat(index, 100.0))
        .collect();
    let result = run(&request(0.0, 0.0), &candles).expect("35 candles are enough");
    assert_eq!(result.candle_count, MINIMUM_CANDLES);
    assert_eq!(result.equity_curve.len(), MINIMUM_CANDLES);
}

#[test]
fn a_signal_on_bar_i_fills_at_bar_i_plus_one_open() {
    // After the breakout the price holds at 110, so the entry at bar 41's open
    // is unambiguous and the position survives to the forced close.
    let candles = breakout_series(|index| flat(index, 110.0));

    // The strategy does emit BUY on the breakout bar's close.
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    assert_eq!(
        evaluate_strategy_at_bar(StrategyId::DonchianBreakout, &candles, &snapshot, 40),
        StrategySignal::Buy,
        "the breakout bar must produce the entry signal"
    );

    let result = run(&request(0.0, 0.0), &candles).expect("series is long enough");
    assert_eq!(result.trades.len(), 1, "one round trip");
    let trade = &result.trades[0];
    assert_eq!(trade.side, TradeSide::Long);
    assert_eq!(
        trade.entry_time, candles[41].time,
        "the fill must be the next bar, never the signal bar"
    );
    assert_eq!(
        trade.entry_price, 110.0,
        "zero slippage fills at the next bar's open"
    );
    assert_eq!(
        trade.exit_reason,
        ExitReason::EndOfData,
        "nothing closes the position before the sample ends"
    );
}

#[test]
fn the_stop_is_checked_after_the_pending_fill_and_exits_in_the_same_bar() {
    // Bar 41 gaps the entry open to 110 and then trades down to 90, far below
    // the stop, so the position must enter and exit inside that one bar.
    let candles = breakout_series(|index| match index {
        41 => shaped(index, 110.0, 111.0, 90.0, 91.0),
        _ => flat(index, 91.0),
    });

    let result = run(&request(0.0, 3.0), &candles).expect("series is long enough");
    assert_eq!(result.trades.len(), 1, "the stop closes the only position");
    let trade = &result.trades[0];

    assert_eq!(trade.exit_reason, ExitReason::StopLoss);
    assert_eq!(trade.entry_time, candles[41].time);
    assert_eq!(
        trade.exit_time, candles[41].time,
        "stop precedence means the exit can be on the entry bar"
    );
    assert_eq!(trade.entry_price, 110.0 * (1.0 + 0.0003));

    let raw_stop_fill = trade.exit_price / (1.0 - 0.0003);
    assert!(
        raw_stop_fill < 110.0,
        "the stop fill is capped at the trigger, not the open"
    );
    assert!(
        raw_stop_fill > 100.0,
        "the stop distance is a fraction of price, not the whole bar"
    );
    assert!(trade.net_pnl < 0.0, "a stop is a losing exit");
}

#[test]
fn a_sell_signal_queued_at_bar_i_fills_at_bar_i_plus_one_open() {
    // Bar 41 holds the position; bar 42 closes below the channel midpoint and
    // queues SELL; bar 43 opens at 100 and must be the exit bar. The base bars
    // are wide enough (95..105) that the ATR stop sits near 90, so bar 42's
    // low of 95 cannot trigger it.
    let candles: Vec<Candle> = (0..60)
        .map(|index| match index {
            40 => candle(
                BASE_TIME_MS + i64::try_from(index).expect("small index") * HOUR_MS,
                100.0,
                111.0,
                100.0,
                110.0,
            ),
            41 => shaped(index, 110.0, 111.0, 105.0, 110.0),
            42 => shaped(index, 110.0, 110.0, 95.0, 100.0),
            _ => shaped(index, 100.0, 105.0, 95.0, 100.0),
        })
        .collect();

    let snapshot = IndicatorSnapshot::from_candles(&candles);
    assert_eq!(
        evaluate_strategy_at_bar(StrategyId::DonchianBreakout, &candles, &snapshot, 42),
        StrategySignal::Sell,
        "the breakdown bar must produce the exit signal"
    );

    let result = run(&request(0.0, 0.0), &candles).expect("series is long enough");
    assert_eq!(result.trades.len(), 1, "one round trip");
    let trade = &result.trades[0];
    assert_eq!(trade.exit_reason, ExitReason::Signal);
    assert_eq!(trade.entry_time, candles[41].time);
    assert_eq!(trade.exit_time, candles[43].time);
    assert_eq!(trade.exit_price, 100.0, "fills at the exit bar's open");
}

#[test]
fn an_open_position_is_closed_at_the_last_close_with_end_of_data() {
    // After the entry at bar 41 the price sits above the stop and never sends a
    // sell, so the forced close must realize the trade on the final bar.
    let candles = breakout_series(|index| flat(index, 110.0));

    let result = run(&request(0.0, 0.0), &candles).expect("series is long enough");
    let last = candles.last().expect("non-empty series");
    assert_eq!(result.trades.len(), 1, "one round trip");
    let trade = &result.trades[0];
    assert_eq!(trade.exit_reason, ExitReason::EndOfData);
    assert_eq!(trade.exit_time, last.time);
    assert_eq!(trade.exit_price, 110.0, "fills at the final close");
}

#[test]
fn fees_and_slippage_reduce_equity_and_net_pnl_sums_to_the_cash_delta() {
    let candles = breakout_series(|index| flat(index, 110.0));

    let free = run(&request(0.0, 0.0), &candles).expect("series is long enough");
    let costly = run(&request(10.0, 5.0), &candles).expect("series is long enough");

    assert!(
        costly.final_equity < free.final_equity,
        "costs must reduce the final equity"
    );
    let trade = &costly.trades[0];
    assert!(trade.fees > 0.0, "both legs charge a taker fee");
    assert!(trade.slippage_cost > 0.0, "both legs pay slippage");
    assert_eq!(
        trade.entry_price,
        110.0 * (1.0 + 0.0005),
        "entry pays adverse slippage"
    );
    assert_eq!(
        trade.exit_price,
        110.0 * (1.0 - 0.0005),
        "exit pays adverse slippage"
    );

    let realized: f64 = costly.trades.iter().map(|trade| trade.net_pnl).sum();
    let cash_delta = costly.final_equity - costly.initial_capital;
    let tolerance = 1e-9 * cash_delta.abs().max(1.0);
    assert!(
        (realized - cash_delta).abs() <= tolerance,
        "net PnL {realized} must equal the cash delta {cash_delta}"
    );
    assert_eq!(free.metrics.total_trades, costly.metrics.total_trades);
}

#[test]
fn sizing_never_exceeds_the_unlevered_cash_cap() {
    // A 1% risk budget against a stop only 0.5% away asks for roughly twice the
    // account, so the 95% cash cap has to be what sizes this trade.
    let candles = breakout_series(|index| flat(index, 110.0));
    let result = run(&request(0.0, 0.0), &candles).expect("series is long enough");
    let trade = &result.trades[0];
    let notional = trade.qty * trade.entry_price;
    assert!(
        notional <= result.initial_capital * 0.95 + 1e-9,
        "notional {notional} must stay under the 95% cash cap"
    );
    assert!(trade.qty > 0.0, "the risk budget still opens a position");
}

#[test]
fn risk_and_stop_clamps_match_the_reference_bounds() {
    let candles = breakout_series(|index| match index {
        41 => shaped(index, 110.0, 111.0, 108.0, 109.0),
        _ => flat(index, 109.0),
    });

    // riskPerTradePct below 0.1 behaves like 0.1.
    let mut below_floor = request(0.0, 0.0);
    below_floor.risk_per_trade_pct = 0.0;
    let mut at_floor = request(0.0, 0.0);
    at_floor.risk_per_trade_pct = 0.1;
    let clamped = run(&below_floor, &candles).expect("series is long enough");
    let floor = run(&at_floor, &candles).expect("series is long enough");
    assert_eq!(clamped.trades, floor.trades);
    assert_eq!(clamped.final_equity, floor.final_equity);

    // riskPerTradePct above 5 behaves like 5.
    let mut above_ceiling = request(0.0, 0.0);
    above_ceiling.risk_per_trade_pct = 50.0;
    let mut at_ceiling = request(0.0, 0.0);
    at_ceiling.risk_per_trade_pct = 5.0;
    let clamped = run(&above_ceiling, &candles).expect("series is long enough");
    let ceiling = run(&at_ceiling, &candles).expect("series is long enough");
    assert_eq!(clamped.trades, ceiling.trades);

    // stopLossAtrMult below 0.5 behaves like 0.5.
    let mut below_stop = request(0.0, 0.0);
    below_stop.stop_loss_atr_mult = 0.0;
    let mut at_stop = request(0.0, 0.0);
    at_stop.stop_loss_atr_mult = 0.5;
    let clamped = run(&below_stop, &candles).expect("series is long enough");
    let floor = run(&at_stop, &candles).expect("series is long enough");
    assert_eq!(clamped.trades, floor.trades);
}

#[test]
fn negative_fees_and_slippage_are_clamped_to_zero() {
    let candles = breakout_series(|index| flat(index, 110.0));
    let negative = run(&request(-50.0, -25.0), &candles).expect("series is long enough");
    let zero = run(&request(0.0, 0.0), &candles).expect("series is long enough");

    assert_eq!(negative.trades, zero.trades);
    assert_eq!(negative.final_equity, zero.final_equity);
    assert_eq!(negative.assumptions.fee_bps, -50.0, "raw value is echoed");
    assert_eq!(
        negative.assumptions.slippage_bps, -25.0,
        "raw value is echoed"
    );
}

#[test]
fn equity_curve_and_benchmark_are_anchored_at_the_initial_capital() {
    let candles = breakout_series(|index| flat(index, 110.0));
    let result = run(&request(4.0, 3.0), &candles).expect("series is long enough");

    assert_eq!(result.candle_count, candles.len());
    assert_eq!(result.equity_curve.len(), candles.len());
    assert_eq!(result.start_time, candles[0].time);
    assert_eq!(result.end_time, candles[candles.len() - 1].time);

    let first = result.equity_curve[0];
    assert_eq!(first.time, candles[0].time);
    assert_eq!(first.equity, result.initial_capital);
    assert_eq!(first.benchmark, result.initial_capital);
    assert_eq!(first.drawdown_pct, 0.0);

    let last_point = result.equity_curve[result.equity_curve.len() - 1];
    let last_close = as_f64(candles[candles.len() - 1].close);
    let first_close = as_f64(candles[0].close);
    let expected_benchmark = result.initial_capital * (last_close / first_close);
    assert_eq!(last_point.benchmark, expected_benchmark);
    assert_eq!(
        result.metrics.benchmark_buy_hold_pct,
        ((last_close - first_close) / first_close) * 100.0
    );

    assert_eq!(
        result.final_equity,
        result.metrics.net_pnl + result.initial_capital
    );

    // The position is held from bar 41 to the final bar 59: 19 of 60 bars.
    assert_eq!(result.metrics.total_trades, 1);
    assert_eq!(result.metrics.exposure_pct, 19.0 / 60.0 * 100.0);
    assert!(
        result.metrics.net_pnl < 0.0,
        "a flat round trip still pays fees and slippage"
    );
    assert_eq!(result.metrics.win_rate_pct, 0.0);
    assert_eq!(result.metrics.profit_factor, 0.0);
    let loss_gap = (result.metrics.avg_loss - result.metrics.net_pnl).abs();
    assert!(
        loss_gap <= 1e-9 * result.metrics.net_pnl.abs(),
        "the single losing trade must explain the whole net PnL"
    );
}
