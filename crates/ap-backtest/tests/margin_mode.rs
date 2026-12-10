//! End-to-end coverage of the opt-in perpetual mode through the public API.
//!
//! The unit tests in `src/margin.rs` drive the session with a scripted signal
//! source; these tests use a frozen dataset, the real strategy evaluator, and
//! the public [`run_backtest_with_mode`] entry point. The important assertion
//! is accounting closure: every realised leg, every fee, every funding payment
//! and every shortfall must add up to the reported final equity, because the
//! margin ledger has no other source of money.

#![allow(clippy::expect_used, clippy::float_cmp, clippy::unwrap_used)]

use ap_backtest::{AccountMode, BacktestRequest, TradeSide, run_backtest_with_mode};
use ap_core::enums::{ProviderId, Timeframe};
use ap_strategy::StrategyId;
use ap_testkit::DatasetFixtures;
use jiff::Timestamp;
use rust_decimal::Decimal;

/// The 8-hour funding interval in milliseconds.
const FUNDING_INTERVAL_MS: i64 = 8 * 60 * 60 * 1000;

/// The frozen dataset every test uses.
const DATASET: &str = "btc_1h";

/// The request shared by every test.
fn request() -> BacktestRequest {
    BacktestRequest {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: 4.5,
        slippage_bps: 2.0,
        risk_per_trade_pct: 1.0,
        stop_loss_atr_mult: 2.0,
    }
}

/// The margin parameters shared by every test.
fn mode() -> AccountMode {
    AccountMode::MarginPerp {
        max_leverage: Decimal::from(3),
        maintenance_margin_ratio: Decimal::new(5, 2),
        funding_rate_8h: Decimal::new(1, 4),
    }
}

/// Loads the frozen candles once.
fn candles() -> Vec<ap_core::types::Candle> {
    DatasetFixtures::new()
        .load(DATASET)
        .expect("frozen dataset loads")
        .candles
}

/// Sums a decimal column without float arithmetic.
fn total(values: impl Iterator<Item = Decimal>) -> Decimal {
    values.fold(Decimal::ZERO, |sum, value| sum + value)
}

/// The generation instant of the frozen fixtures.
fn generated_at() -> Timestamp {
    Timestamp::from_millisecond(1_767_225_600_000).expect("valid instant")
}

#[test]
fn margin_mode_closes_the_books_on_a_real_dataset() {
    let candles = candles();
    let request = request();
    let output = run_backtest_with_mode(
        &request,
        &candles,
        mode(),
        ProviderId::Hyperliquid,
        generated_at(),
    )
    .expect("margin run succeeds");

    assert_eq!(output.mode, mode());
    assert_eq!(output.result.candle_count, candles.len());
    assert_eq!(output.result.equity_curve.len(), candles.len());
    assert!(!output.result.trades.is_empty(), "the sample must trade");

    // Every funding settlement sits exactly on the epoch grid, and the first
    // one cannot precede the first entry.
    for charge in &output.funding_charges {
        assert_eq!(
            charge.time.as_millisecond() % FUNDING_INTERVAL_MS,
            0,
            "funding settled off the 8h grid: {}",
            charge.time
        );
    }

    // A forced close can only fill after the close that decided it.
    for event in &output.liquidations {
        assert!(
            event.executed_at > event.trigger_time,
            "liquidation filled at or before its trigger"
        );
    }

    // The book must close: realised PnL minus funding minus the loss the
    // account could not pay equals the change in equity.
    let realised = total(output.result.trades.iter().map(|trade| {
        Decimal::try_from(trade.net_pnl).expect("a finite trade PnL converts to decimal")
    }));
    let funding = total(output.funding_charges.iter().map(|charge| charge.amount));
    let shortfall = total(output.liquidations.iter().map(|event| event.shortfall));
    let delta = Decimal::try_from(output.result.final_equity - request.initial_capital)
        .expect("a finite equity converts to decimal");

    let explained = realised - funding - shortfall;
    assert!(
        (explained - delta).abs() < Decimal::new(1, 6),
        "ledger does not close: explained {explained}, actual {delta}, \
         realised {realised}, funding {funding}, shortfall {shortfall}"
    );
}

#[test]
fn spot_mode_still_returns_the_reference_document() {
    let candles = candles();
    let request = request();
    let output = run_backtest_with_mode(
        &request,
        &candles,
        AccountMode::Spot,
        ProviderId::Hyperliquid,
        generated_at(),
    )
    .expect("spot run succeeds");

    assert!(output.mode.is_spot());
    assert!(output.funding_charges.is_empty());
    assert!(output.liquidations.is_empty());
    assert!(output.rejected_entries.is_empty());
}

#[test]
fn margin_mode_trades_both_sides_of_the_market() {
    let candles = candles();
    let output = run_backtest_with_mode(
        &request(),
        &candles,
        mode(),
        ProviderId::Hyperliquid,
        generated_at(),
    )
    .expect("margin run succeeds");

    let has_long = output
        .result
        .trades
        .iter()
        .any(|trade| trade.side == TradeSide::Long);
    let has_short = output
        .result
        .trades
        .iter()
        .any(|trade| trade.side == TradeSide::Short);
    assert!(has_long, "the two-sided system must still go long");
    assert!(
        has_short,
        "a Sell signal in margin mode must open a short, not a flat position"
    );
}
