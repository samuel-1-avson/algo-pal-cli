//! Causality tests: a strategy evaluated on a prefix must agree with the same
//! bar of the full history.
//!
//! AGENTS.md §3.4 forbids lookahead. The strongest cheap check is to delete
//! every bar after `i`, rebuild the snapshot from the prefix, and require the
//! same signal at `i`. A strategy that peeked at the future — directly or
//! through an indicator — would change its answer.

#![allow(clippy::expect_used, clippy::float_cmp, clippy::panic)]

use ap_core::types::Candle;
use ap_strategy::{
    IndicatorSnapshot, Strategy, StrategyId, StrategyRegistry, StrategySignal,
    evaluate_strategy_at_bar,
};
use ap_testkit::DatasetFixtures;

/// The frozen BTC/USD hourly series (3,000 closed bars).
fn candles() -> Vec<Candle> {
    DatasetFixtures::new()
        .load("btc_1h")
        .expect("btc_1h loads")
        .candles
}

#[test]
fn prefix_evaluation_matches_full_history() {
    let candles = candles();
    let full = IndicatorSnapshot::from_candles(&candles);

    for index in [35, 36, 50, 120, 400] {
        let prefix = &candles[..=index];
        let prefix_snapshot = IndicatorSnapshot::from_candles(prefix);
        for id in StrategyId::ALL {
            let strategy = StrategyRegistry::get(id);
            let expected = strategy.evaluate(&candles, &full, index);
            let actual = strategy.evaluate(prefix, &prefix_snapshot, index);
            assert_eq!(
                actual,
                expected,
                "{id}: bar {index} changed when bars {}+ were removed",
                index + 1
            );
        }
    }
}

#[test]
fn prefix_snapshot_equals_the_full_history_prefix() {
    let candles = candles();
    let full = IndicatorSnapshot::from_candles(&candles);
    let index = 120;
    let prefix = IndicatorSnapshot::from_candles(&candles[..=index]);

    assert_eq!(prefix.ema20, full.ema20[..=index]);
    assert_eq!(prefix.ema50, full.ema50[..=index]);
    assert_eq!(prefix.rsi14, full.rsi14[..=index]);
    assert_eq!(prefix.macd_line, full.macd_line[..=index]);
    assert_eq!(prefix.macd_signal, full.macd_signal[..=index]);
    assert_eq!(prefix.macd_hist, full.macd_hist[..=index]);
    assert_eq!(prefix.bb_upper, full.bb_upper[..=index]);
    assert_eq!(prefix.bb_middle, full.bb_middle[..=index]);
    assert_eq!(prefix.bb_lower, full.bb_lower[..=index]);
    assert_eq!(prefix.atr14, full.atr14[..=index]);
    assert_eq!(prefix.adx14, full.adx14[..=index]);
    assert_eq!(prefix.vwap, full.vwap[..=index]);
    assert_eq!(prefix.volume_sma20, full.volume_sma20[..=index]);
    assert_eq!(prefix.donchian_upper, full.donchian_upper[..=index]);
    assert_eq!(prefix.donchian_lower, full.donchian_lower[..=index]);
    assert_eq!(prefix.keltner_upper, full.keltner_upper[..=index]);
    assert_eq!(prefix.keltner_lower, full.keltner_lower[..=index]);
    assert_eq!(prefix.hma20, full.hma20[..=index]);
    assert_eq!(prefix.cmf20, full.cmf20[..=index]);
    assert_eq!(prefix.mfi14, full.mfi14[..=index]);
    assert_eq!(prefix.obv, full.obv[..=index]);
    assert_eq!(prefix.supertrend_dir, full.supertrend_dir[..=index]);
    assert_eq!(prefix.ichimoku_tenkan, full.ichimoku_tenkan[..=index]);
    assert_eq!(prefix.ichimoku_kijun, full.ichimoku_kijun[..=index]);
    assert_eq!(prefix.stoch_k, full.stoch_k[..=index]);
    assert_eq!(prefix.roc12, full.roc12[..=index]);
}

#[test]
fn snapshot_series_align_with_the_candle_series() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let length = candles.len();
    assert_eq!(snapshot.len(), length);
    assert!(!snapshot.is_empty());
    assert!(IndicatorSnapshot::from_candles(&[]).is_empty());

    assert_eq!(snapshot.ema20.len(), length);
    assert_eq!(snapshot.ema50.len(), length);
    assert_eq!(snapshot.rsi14.len(), length);
    assert_eq!(snapshot.macd_line.len(), length);
    assert_eq!(snapshot.macd_signal.len(), length);
    assert_eq!(snapshot.macd_hist.len(), length);
    assert_eq!(snapshot.bb_upper.len(), length);
    assert_eq!(snapshot.bb_middle.len(), length);
    assert_eq!(snapshot.bb_lower.len(), length);
    assert_eq!(snapshot.atr14.len(), length);
    assert_eq!(snapshot.adx14.len(), length);
    assert_eq!(snapshot.vwap.len(), length);
    assert_eq!(snapshot.volume_sma20.len(), length);
    assert_eq!(snapshot.donchian_upper.len(), length);
    assert_eq!(snapshot.donchian_lower.len(), length);
    assert_eq!(snapshot.keltner_upper.len(), length);
    assert_eq!(snapshot.keltner_lower.len(), length);
    assert_eq!(snapshot.hma20.len(), length);
    assert_eq!(snapshot.cmf20.len(), length);
    assert_eq!(snapshot.mfi14.len(), length);
    assert_eq!(snapshot.obv.len(), length);
    assert_eq!(snapshot.supertrend_dir.len(), length);
    assert_eq!(snapshot.ichimoku_tenkan.len(), length);
    assert_eq!(snapshot.ichimoku_kijun.len(), length);
    assert_eq!(snapshot.stoch_k.len(), length);
    assert_eq!(snapshot.roc12.len(), length);
}

#[test]
fn warm_up_windows_are_none() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);

    assert_eq!(snapshot.ema20[18], None);
    assert!(snapshot.ema20[19].is_some());
    assert_eq!(snapshot.ema50[48], None);
    assert!(snapshot.ema50[49].is_some());
    assert_eq!(snapshot.rsi14[13], None);
    assert!(snapshot.rsi14[14].is_some());
    assert_eq!(snapshot.atr14[13], None);
    assert!(snapshot.atr14[14].is_some());
    assert_eq!(snapshot.donchian_upper[18], None);
    assert!(snapshot.donchian_upper[19].is_some());
    assert_eq!(snapshot.ichimoku_kijun[24], None);
    assert!(snapshot.ichimoku_kijun[25].is_some());
    assert_eq!(snapshot.macd_signal[32], None);
    assert!(snapshot.macd_signal[33].is_some());
    assert_eq!(snapshot.adx14[26], None);
    assert!(snapshot.adx14[27].is_some());
    assert_eq!(snapshot.supertrend_dir[9], None);
    assert!(snapshot.supertrend_dir[10].is_some());
}

#[test]
fn guard_bars_return_hold_for_every_strategy() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let empty = IndicatorSnapshot::from_candles(&[]);

    for id in StrategyId::ALL {
        let strategy = StrategyRegistry::get(id);
        for index in [0, 1] {
            assert_eq!(
                strategy.evaluate(&candles, &snapshot, index),
                StrategySignal::Hold,
                "{id}: bar {index} is inside the i<2 guard"
            );
        }
        for index in [candles.len(), candles.len() + 10, usize::MAX] {
            assert_eq!(
                strategy.evaluate(&candles, &snapshot, index),
                StrategySignal::Hold,
                "{id}: bar {index} is past the series"
            );
        }
        assert_eq!(
            strategy.evaluate(&[], &empty, 5),
            StrategySignal::Hold,
            "{id}: empty series"
        );
    }
}

#[test]
fn free_function_and_trait_method_agree() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    for id in StrategyId::ALL {
        let strategy = StrategyRegistry::get(id);
        for index in [35, 36, 100, 500] {
            assert_eq!(
                strategy.evaluate(&candles, &snapshot, index),
                evaluate_strategy_at_bar(id, &candles, &snapshot, index),
                "{id}: dispatcher and trait disagree at bar {index}"
            );
        }
    }
}
