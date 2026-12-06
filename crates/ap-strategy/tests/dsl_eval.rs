//! Per-bar evaluator tests: warm-up, precedence, null handling, and the
//! numeric comparison form.
//!
//! These run against the frozen `btc_1h` dataset so the indicator values are
//! the parity-tested ones. The golden fixtures already prove the signal stream
//! matches the reference; this file proves the rules underneath it.

#![allow(clippy::expect_used, clippy::float_cmp, clippy::panic)]

use ap_core::types::Candle;
use ap_indicators::CandleView;
use ap_strategy::dsl::{
    EVALUATION_WARMUP_BARS, ParsedYamlStrategy, SUPPORTED_YAML_PREDICATES, eval_single_condition,
    evaluate_yaml_strategy_at_bar,
};
use ap_strategy::{IndicatorSnapshot, StrategySignal};
use ap_testkit::DatasetFixtures;

/// The frozen BTC/USD hourly series.
fn candles() -> Vec<Candle> {
    DatasetFixtures::new()
        .load("btc_1h")
        .expect("btc_1h loads")
        .candles
}

/// Builds a strategy with the given entry and exit conditions.
fn strategy(entry: &[&str], exit: &[&str]) -> ParsedYamlStrategy {
    ParsedYamlStrategy {
        name: "test".to_owned(),
        description: String::new(),
        entry_conditions: entry.iter().map(|value| (*value).to_owned()).collect(),
        exit_conditions: exit.iter().map(|value| (*value).to_owned()).collect(),
        risk_per_trade_pct: 1.0,
        stop_loss_atr_mult: 2.0,
        take_profit_rr: None,
        trailing_stop_atr_mult: None,
        cooldown_bars: 0,
        warnings: Vec::new(),
    }
}

#[test]
fn bars_before_the_warm_up_window_are_hold() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    // Both conditions are true at plenty of bars; the guard must win anyway.
    let strategy = strategy(&["close > vwap"], &["close < vwap"]);
    for index in 0..EVALUATION_WARMUP_BARS {
        assert_eq!(
            evaluate_yaml_strategy_at_bar(&strategy, &candles, &snapshot, index),
            StrategySignal::Hold,
            "bar {index}"
        );
    }
}

#[test]
fn bars_past_the_end_are_hold() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let strategy = strategy(&["close > vwap"], &["close < vwap"]);
    for index in [candles.len(), candles.len() + 1, usize::MAX] {
        assert_eq!(
            evaluate_yaml_strategy_at_bar(&strategy, &candles, &snapshot, index),
            StrategySignal::Hold
        );
    }
}

#[test]
fn an_empty_series_never_signals() {
    let candles: Vec<Candle> = Vec::new();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let strategy = strategy(&["supertrend_up"], &["supertrend_down"]);
    assert_eq!(
        evaluate_yaml_strategy_at_bar(&strategy, &candles, &snapshot, 0),
        StrategySignal::Hold
    );
}

#[test]
fn every_predicate_is_false_on_the_first_bar() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let first = CandleView::from_candle(&candles[0]);
    for predicate in SUPPORTED_YAML_PREDICATES {
        match *predicate {
            // VWAP is cumulative and defined from the first bar, so the
            // price-versus-VWAP predicates follow the real value instead of
            // being null during warm-up.
            "close > vwap" => {
                let vwap = snapshot.vwap[0].expect("VWAP is defined from bar 0");
                assert_eq!(
                    eval_single_condition(predicate, &candles, &snapshot, 0),
                    first.close > vwap,
                    "{predicate}"
                );
            }
            "close < vwap" => {
                let vwap = snapshot.vwap[0].expect("VWAP is defined from bar 0");
                assert_eq!(
                    eval_single_condition(predicate, &candles, &snapshot, 0),
                    first.close < vwap,
                    "{predicate}"
                );
            }
            _ => assert!(
                !eval_single_condition(predicate, &candles, &snapshot, 0),
                "{predicate} must be false while its indicators are warming up"
            ),
        }
    }
    for metric in [
        "rsi_14",
        "adx_14",
        "stoch_k",
        "cci_20",
        "mfi_14",
        "roc_12",
        "macd_hist",
        "cmf_20",
    ] {
        let condition = format!("{metric} > -1000000");
        // `>` against a very low target is true for any real value, so a false
        // result proves the series is still null at bar 0.
        assert!(
            !eval_single_condition(&condition, &candles, &snapshot, 0),
            "{condition} must be false while {metric} is warming up"
        );
    }
}

#[test]
fn unknown_and_malformed_conditions_are_false() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    for condition in [
        "",
        "rm -rf everything",
        "close > banana",
        "rsi_14 = 50",
        "rsi_14 >",
        "RSI_14 > 50",
        "rsi_14 > 50\n",
        "ema_20 > 5",
    ] {
        assert!(
            !eval_single_condition(condition, &candles, &snapshot, 100),
            "{condition:?} must be false"
        );
    }
}

#[test]
fn exit_takes_precedence_over_entry() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let strategy = strategy(&["close > vwap"], &["close > vwap"]);
    let mut checked = 0_usize;
    for index in EVALUATION_WARMUP_BARS..candles.len() {
        if eval_single_condition("close > vwap", &candles, &snapshot, index) {
            assert_eq!(
                evaluate_yaml_strategy_at_bar(&strategy, &candles, &snapshot, index),
                StrategySignal::Sell,
                "bar {index}: exit must win when both sides hold"
            );
            checked += 1;
            if checked == 5 {
                break;
            }
        }
    }
    assert!(checked > 0, "the dataset should contain such a bar");
}

#[test]
fn entry_requires_every_condition() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    // The exit condition is mutually exclusive with the entry, so no bar can
    // return SELL and the entry rule is isolated.
    let both = strategy(&["close > vwap", "supertrend_down"], &["supertrend_up"]);
    let one = strategy(&["supertrend_down"], &["supertrend_up"]);
    let mut checked = 0_usize;
    for index in EVALUATION_WARMUP_BARS..candles.len() {
        let close_above = eval_single_condition("close > vwap", &candles, &snapshot, index);
        let trend_down = eval_single_condition("supertrend_down", &candles, &snapshot, index);
        if close_above && trend_down {
            assert_eq!(
                evaluate_yaml_strategy_at_bar(&both, &candles, &snapshot, index),
                StrategySignal::Buy,
                "bar {index}"
            );
            checked += 1;
            if checked == 5 {
                break;
            }
        }
    }
    assert!(checked > 0, "the dataset should contain such a bar");

    // A bar where the trend is down but price is below VWAP must not signal on
    // the two-condition entry, while the one-condition entry still does.
    for index in EVALUATION_WARMUP_BARS..candles.len() {
        let close_above = eval_single_condition("close > vwap", &candles, &snapshot, index);
        let trend_down = eval_single_condition("supertrend_down", &candles, &snapshot, index);
        if trend_down && !close_above {
            assert_eq!(
                evaluate_yaml_strategy_at_bar(&one, &candles, &snapshot, index),
                StrategySignal::Buy,
                "bar {index}: one condition is enough"
            );
            assert_eq!(
                evaluate_yaml_strategy_at_bar(&both, &candles, &snapshot, index),
                StrategySignal::Hold,
                "bar {index}: the two-condition entry must not fire"
            );
            return;
        }
    }
    panic!("the dataset should contain a bar with a down trend and price below VWAP");
}

#[test]
fn numeric_comparisons_read_the_matching_series() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let index = 200_usize;
    let rsi = snapshot.rsi14[index].expect("rsi is warm at 200");
    for (condition, expected) in [
        (format!("rsi_14 > {}", rsi - 1.0), true),
        (format!("rsi_14 > {rsi}"), false),
        (format!("rsi_14 >= {rsi}"), true),
        (format!("rsi_14 <= {rsi}"), true),
        (format!("rsi_14 < {}", rsi + 1.0), true),
        (format!("rsi_14 < {rsi}"), false),
    ] {
        assert_eq!(
            eval_single_condition(&condition, &candles, &snapshot, index),
            expected,
            "{condition}"
        );
    }

    // A negative target and every operator on CCI, which is computed on demand.
    let cci = ap_indicators_cci(&candles, index);
    assert!(eval_single_condition(
        &format!("cci_20 > {}", cci - 1.0),
        &candles,
        &snapshot,
        index
    ));
    assert!(!eval_single_condition(
        &format!("cci_20 < {}", cci - 1.0),
        &candles,
        &snapshot,
        index
    ));
    assert!(eval_single_condition(
        &format!("cci_20 <= {cci}"),
        &candles,
        &snapshot,
        index
    ));
}

/// CCI at `index` from the full series, for comparison with the DSL's windowed
/// computation.
fn ap_indicators_cci(candles: &[Candle], index: usize) -> f64 {
    ap_indicators::momentum::cci(candles, 20)[index].expect("cci is warm at 200")
}

#[test]
fn supertrend_predicates_agree_with_the_snapshot() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let mut saw_up = false;
    let mut saw_down = false;
    for index in EVALUATION_WARMUP_BARS..candles.len() {
        let up = eval_single_condition("supertrend_up", &candles, &snapshot, index);
        let down = eval_single_condition("supertrend_down", &candles, &snapshot, index);
        assert_ne!(up, down, "bar {index}: exactly one direction holds");
        saw_up |= up;
        saw_down |= down;
    }
    assert!(saw_up && saw_down, "the dataset covers both directions");
}

#[test]
fn out_of_range_indices_are_false_not_panics() {
    let candles = candles();
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    for index in [candles.len(), candles.len() + 10, usize::MAX] {
        assert!(!eval_single_condition(
            "close > vwap",
            &candles,
            &snapshot,
            index
        ));
        assert!(!eval_single_condition(
            "rsi_14 > 50",
            &candles,
            &snapshot,
            index
        ));
    }
}
