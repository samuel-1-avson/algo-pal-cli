//! DSL v2 evaluation semantics: warm-up, precedence, crosses, parameters,
//! multi-timeframe causality, groups, and determinism.
//!
//! Every candle series here is synthetic and deterministic. No test touches the
//! network or the clock.

#![allow(
    clippy::expect_used,
    clippy::float_cmp,
    clippy::panic,
    clippy::unwrap_used
)]

use std::collections::BTreeMap;
use std::sync::OnceLock;

use ap_core::enums::Timeframe;
use ap_core::types::Candle;
use ap_core::{Price, Qty};
use ap_strategy::dsl::v2::{
    DslV2Context, DslV2ErrorCode, DslV2Strategy, HtfCandles, parse_dsl_v2,
    parse_dsl_v2_with_options,
};
use ap_strategy::{IndicatorSnapshot, StrategySignal};
use ap_testkit::DatasetFixtures;

/// Reuses the frozen dataset's timestamps so tests need no clock or `jiff`
/// dependency; only the OHLCV values are synthetic.
fn template() -> &'static [Candle] {
    static TEMPLATE: OnceLock<Vec<Candle>> = OnceLock::new();
    TEMPLATE
        .get_or_init(|| {
            DatasetFixtures::new()
                .load("btc_1h")
                .expect("frozen btc_1h loads")
                .candles
                .into_iter()
                .take(96)
                .collect()
        })
        .as_slice()
}

fn price(value: f64) -> Price {
    value.to_string().parse().expect("valid price")
}

fn quantity() -> Qty {
    "10".parse().expect("valid quantity")
}

/// Builds one candle at the template bar's timestamp.
fn candle_at(template: &Candle, close: f64) -> Candle {
    Candle {
        time: template.time,
        open: price(close),
        high: price(close + 1.0),
        low: price((close - 1.0).max(0.01)),
        close: price(close),
        volume: quantity(),
        trades: None,
    }
}

/// Builds one hourly candle per close, with the previous close as the open.
fn series(closes: &[f64]) -> Vec<Candle> {
    let template = template();
    closes
        .iter()
        .enumerate()
        .map(|(index, close)| {
            let previous = if index == 0 {
                *close
            } else {
                closes[index - 1]
            };
            let mut candle = candle_at(&template[index], *close);
            candle.open = price(previous);
            candle.high = price(close.max(previous) + 1.0);
            candle.low = price((close.min(previous) - 1.0).max(0.01));
            candle
        })
        .collect()
}

fn flat_series(count: usize, value: f64) -> Vec<Candle> {
    let closes = vec![value; count];
    series(&closes)
}

/// Parses a strategy, failing with the full diagnostic list.
fn strategy(source: &str) -> DslV2Strategy {
    parse_dsl_v2(source).unwrap_or_else(|errors| panic!("{errors:?}"))
}

/// Evaluates every bar with no higher-timeframe data.
fn signals(strategy: &DslV2Strategy, candles: &[Candle]) -> Vec<StrategySignal> {
    let snapshot = IndicatorSnapshot::from_candles(candles);
    let context = DslV2Context::new(strategy, candles, &snapshot, &[])
        .unwrap_or_else(|errors| panic!("{errors:?}"));
    (0..candles.len())
        .map(|index| context.signal(index))
        .collect()
}

const ENTRY_ALWAYS: &str =
    "version: 2\nname: always\nentry:\n  all:\n    - close > 0\nexit:\n  any:\n    - \"false\"\n";

const EXIT_ALWAYS: &str = "version: 2\nname: exit_always\nentry:\n  all:\n    - close > 0\nexit:\n  any:\n    - close > 0\n";

#[test]
fn warm_up_and_out_of_range_are_hold() {
    let candles = flat_series(60, 100.0);
    let strategy = strategy(ENTRY_ALWAYS);
    let signals = signals(&strategy, &candles);
    for (index, signal) in signals.iter().enumerate().take(25) {
        assert_eq!(*signal, StrategySignal::Hold, "bar {index} is warm-up");
    }
    for (index, signal) in signals.iter().enumerate().skip(25) {
        assert_eq!(*signal, StrategySignal::Buy, "bar {index}");
    }
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let context = DslV2Context::new(&strategy, &candles, &snapshot, &[]).unwrap();
    assert_eq!(context.signal(candles.len()), StrategySignal::Hold);
    assert_eq!(context.signal(candles.len() + 100), StrategySignal::Hold);
}

#[test]
fn exit_is_evaluated_before_entry() {
    let candles = flat_series(60, 100.0);
    let signals = signals(&strategy(EXIT_ALWAYS), &candles);
    for (index, signal) in signals.iter().enumerate().skip(25) {
        assert_eq!(*signal, StrategySignal::Sell, "bar {index}");
    }
}

#[test]
fn crosses_compare_with_the_previous_bar() {
    let mut closes = vec![10.0_f64; 35];
    closes.push(4.0); // bar 35: crosses below 5
    closes.push(6.0); // bar 36: crosses above 5
    closes.push(7.0); // bar 37: no longer a cross
    let candles = series(&closes);

    let above = strategy(
        "version: 2\nname: cross_above\nentry:\n  all:\n    - crosses_above(close, 5)\nexit:\n  any:\n    - \"false\"\n",
    );
    let above_signals = signals(&above, &candles);
    assert_eq!(above_signals[34], StrategySignal::Hold);
    assert_eq!(above_signals[35], StrategySignal::Hold);
    assert_eq!(above_signals[36], StrategySignal::Buy);
    assert_eq!(above_signals[37], StrategySignal::Hold);

    let below = strategy(
        "version: 2\nname: cross_below\nentry:\n  all:\n    - \"false\"\nexit:\n  any:\n    - crosses_below(close, 5)\n",
    );
    let below_signals = signals(&below, &candles);
    assert_eq!(below_signals[34], StrategySignal::Hold);
    assert_eq!(below_signals[35], StrategySignal::Sell);
    assert_eq!(below_signals[36], StrategySignal::Hold);
}

#[test]
fn warm_up_null_propagates_with_kleene_logic() {
    let candles = flat_series(60, 100.0);
    let either = strategy(
        "version: 2\nname: either\nentry:\n  all:\n    - rsi(close, 500) > 0 or close > 0\nexit:\n  any:\n    - \"false\"\n",
    );
    assert_eq!(signals(&either, &candles)[25], StrategySignal::Buy);

    let both = strategy(
        "version: 2\nname: both\nentry:\n  all:\n    - rsi(close, 500) > 0 and close > 0\nexit:\n  any:\n    - \"false\"\n",
    );
    assert_eq!(signals(&both, &candles)[25], StrategySignal::Hold);

    let negated = strategy(
        "version: 2\nname: negated\nentry:\n  all:\n    - not (rsi(close, 500) > 0)\nexit:\n  any:\n    - \"false\"\n",
    );
    assert_eq!(signals(&negated, &candles)[25], StrategySignal::Hold);
}

#[test]
fn parameters_change_the_evaluated_constants() {
    let closes: Vec<f64> = (0..60).map(|index| 100.0 + f64::from(index % 10)).collect();
    let candles = series(&closes);
    let source = "version: 2\nname: param_trend\nparams:\n  period: {type: int, default: 5, min: 2, max: 30}\nentry:\n  all:\n    - close > ema(close, $period)\nexit:\n  any:\n    - \"false\"\n";
    let fast = strategy(source);
    let default_signals = signals(&fast, &candles);

    let mut overrides = BTreeMap::new();
    overrides.insert("period".to_owned(), 20.0);
    let slow = parse_dsl_v2_with_options(source, &overrides).unwrap();
    let slow_signals = signals(&slow, &candles);
    assert_ne!(
        default_signals, slow_signals,
        "a different EMA period must change at least one signal"
    );
    assert_eq!(
        default_signals,
        signals(&fast, &candles),
        "repeated evaluation with the same context plan is deterministic"
    );
}

#[test]
fn groups_combine_with_their_declared_kind() {
    let candles = flat_series(60, 100.0);
    let entry_any = strategy(
        "version: 2\nname: entry_any\nentry:\n  any:\n    - \"false\"\n    - close > 0\nexit:\n  any:\n    - \"false\"\n",
    );
    assert_eq!(signals(&entry_any, &candles)[25], StrategySignal::Buy);

    let exit_all = strategy(
        "version: 2\nname: exit_all\nentry:\n  all:\n    - close > 0\nexit:\n  all:\n    - \"false\"\n    - close > 0\n",
    );
    assert_eq!(signals(&exit_all, &candles)[25], StrategySignal::Buy);
}

/// Builds a 1h base series and a 4h series whose sixth bar spikes above 500.
fn htf_fixture() -> (Vec<Candle>, Vec<Candle>) {
    let base = flat_series(48, 100.0);
    let mut htf = Vec::new();
    for index in 0..12_usize {
        let close = if index == 6 { 1000.0 } else { 100.0 };
        htf.push(candle_at(&base[index * 4], close));
    }
    (base, htf)
}

#[test]
fn higher_timeframes_are_causal_and_closed() {
    let (base, htf) = htf_fixture();
    let strategy = strategy(
        "version: 2\nname: mtf\ntimeframe: 1h\nentry:\n  all:\n    - htf(\"4h\", close) > 500\nexit:\n  any:\n    - \"false\"\n",
    );
    let snapshot = IndicatorSnapshot::from_candles(&base);
    let context = DslV2Context::new(
        &strategy,
        &base,
        &snapshot,
        &[HtfCandles {
            timeframe: "4h",
            candles: &htf,
        }],
    )
    .unwrap();

    // Base bar 19 closes at 20:00; the 4h bar closing at 20:00 is bar 4
    // (close 100), while the spiking bar 6 closes at 28:00.
    assert_eq!(context.signal(19), StrategySignal::Hold);
    assert_eq!(context.signal(22), StrategySignal::Hold);
    assert_eq!(context.signal(26), StrategySignal::Hold);
    assert_eq!(context.signal(27), StrategySignal::Buy);
    assert_eq!(context.signal(28), StrategySignal::Buy);
}

#[test]
fn higher_timeframe_inputs_are_validated() {
    let (base, htf) = htf_fixture();
    let strategy = strategy(
        "version: 2\nname: mtf\ntimeframe: 1h\nentry:\n  all:\n    - htf(\"4h\", close) > 500\nexit:\n  any:\n    - \"false\"\n",
    );
    let snapshot = IndicatorSnapshot::from_candles(&base);

    let missing = DslV2Context::new(&strategy, &base, &snapshot, &[]).unwrap_err();
    assert_eq!(missing[0].code, DslV2ErrorCode::MissingTimeframe);

    let extra = DslV2Context::new(
        &strategy,
        &base,
        &snapshot,
        &[
            HtfCandles {
                timeframe: "4h",
                candles: &htf,
            },
            HtfCandles {
                timeframe: "1d",
                candles: &htf,
            },
        ],
    )
    .unwrap_err();
    assert_eq!(extra[0].code, DslV2ErrorCode::UnexpectedTimeframe);

    let duplicate = DslV2Context::new(
        &strategy,
        &base,
        &snapshot,
        &[
            HtfCandles {
                timeframe: "4h",
                candles: &htf,
            },
            HtfCandles {
                timeframe: "4h",
                candles: &htf,
            },
        ],
    )
    .unwrap_err();
    assert_eq!(duplicate[0].code, DslV2ErrorCode::UnexpectedTimeframe);

    let unknown = DslV2Context::new(
        &strategy,
        &base,
        &snapshot,
        &[HtfCandles {
            timeframe: "2h",
            candles: &htf,
        }],
    )
    .unwrap_err();
    assert_eq!(unknown[0].code, DslV2ErrorCode::UnsupportedTimeframe);

    let mut unordered = htf.clone();
    unordered.reverse();
    let order = DslV2Context::new(
        &strategy,
        &base,
        &snapshot,
        &[HtfCandles {
            timeframe: "4h",
            candles: &unordered,
        }],
    )
    .unwrap_err();
    assert_eq!(order[0].code, DslV2ErrorCode::InvalidArgument);
}

#[test]
fn convenience_evaluator_matches_the_context() {
    let candles = flat_series(60, 100.0);
    let always = strategy(ENTRY_ALWAYS);
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    assert_eq!(
        ap_strategy::dsl::v2::evaluate_dsl_v2_at_bar(&always, &candles, &snapshot, 24).unwrap(),
        StrategySignal::Hold
    );
    assert_eq!(
        ap_strategy::dsl::v2::evaluate_dsl_v2_at_bar(&always, &candles, &snapshot, 25).unwrap(),
        StrategySignal::Buy
    );

    let mtf = strategy(
        "version: 2\nname: mtf_only\ntimeframe: 1h\nentry:\n  all:\n    - htf(\"4h\", close) > 0\nexit:\n  any:\n    - \"false\"\n",
    );
    let errors =
        ap_strategy::dsl::v2::evaluate_dsl_v2_at_bar(&mtf, &candles, &snapshot, 25).unwrap_err();
    assert_eq!(errors[0].code, DslV2ErrorCode::MissingTimeframe);
}

#[test]
fn repeated_evaluation_is_deterministic() {
    let closes: Vec<f64> = (0..80)
        .map(|index| {
            let step = u32::try_from((index * 7) % 23).expect("small remainder");
            100.0 + f64::from(step) - 11.0
        })
        .collect();
    let candles = series(&closes);
    let strategy = strategy(
        "version: 2\nname: deterministic\nentry:\n  all:\n    - crosses_above(ema(close, 5), ema(close, 20))\nexit:\n  any:\n    - crosses_below(ema(close, 5), ema(close, 20))\n",
    );
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let first = DslV2Context::new(&strategy, &candles, &snapshot, &[]).unwrap();
    let second = DslV2Context::new(&strategy, &candles, &snapshot, &[]).unwrap();
    for index in 0..candles.len() {
        let signal = first.signal(index);
        assert_eq!(signal, first.signal(index), "same context at {index}");
        assert_eq!(signal, second.signal(index), "second context at {index}");
    }
    assert_eq!(
        strategy.referenced_timeframes(),
        Vec::<Timeframe>::new(),
        "no HTF references"
    );
}
