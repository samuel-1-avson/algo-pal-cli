//! `evalSingleCondition` and `evaluateYamlStrategyAtBar`: the causal per-bar
//! evaluator for a validated DSL v1 strategy.
//!
//! Strictly causal by construction: a condition reads `candles[index]` and the
//! matching snapshot slot only. Nothing here can see bar `index + 1`, which is
//! what lets the same function serve a backtest, a paper bot, and the live
//! prediction-accuracy panel.
//!
//! Null handling is the reference's: a warm-up `None` makes its condition
//! `false` rather than an error, so a strategy simply does not vote until its
//! indicators are ready.

use ap_core::types::Candle;
use ap_indicators::CandleView;
use ap_indicators::trend::TrendDirection;

use super::parse::ParsedYamlStrategy;
use super::predicate::parse_numeric_comparison;
use crate::signal::StrategySignal;
use crate::snapshot::IndicatorSnapshot;

/// First bar index the reference evaluates; earlier bars are warm-up.
pub const EVALUATION_WARMUP_BARS: usize = 25;

/// Evaluates one condition at one bar.
///
/// Named predicates and numeric comparisons are both supported. Anything
/// outside the allowlist is `false`: the parser rejects such conditions before
/// they can reach a strategy, and an unknown string never executes code.
///
/// An out-of-range `index` is `false` rather than a panic, matching the
/// reference's `undefined` reads.
#[must_use]
pub fn eval_single_condition(
    condition: &str,
    candles: &[Candle],
    snapshot: &IndicatorSnapshot,
    index: usize,
) -> bool {
    let Some(candle) = candles.get(index) else {
        return false;
    };
    let candle = CandleView::from_candle(candle);

    match condition {
        "ema_20 > ema_50" => series_value(&snapshot.ema20, index)
            .zip(series_value(&snapshot.ema50, index))
            .is_some_and(|(fast, slow)| fast > slow),
        "ema_20 < ema_50" => series_value(&snapshot.ema20, index)
            .zip(series_value(&snapshot.ema50, index))
            .is_some_and(|(fast, slow)| fast < slow),
        "close > ema_20" => {
            series_value(&snapshot.ema20, index).is_some_and(|ema| candle.close > ema)
        }
        "close < ema_20" => {
            series_value(&snapshot.ema20, index).is_some_and(|ema| candle.close < ema)
        }
        "close > ema_50" => {
            series_value(&snapshot.ema50, index).is_some_and(|ema| candle.close > ema)
        }
        "close < ema_50" => {
            series_value(&snapshot.ema50, index).is_some_and(|ema| candle.close < ema)
        }
        "close > vwap" => {
            series_value(&snapshot.vwap, index).is_some_and(|vwap| candle.close > vwap)
        }
        "close < vwap" => {
            series_value(&snapshot.vwap, index).is_some_and(|vwap| candle.close < vwap)
        }
        "close > hma_20" => {
            series_value(&snapshot.hma20, index).is_some_and(|hma| candle.close > hma)
        }
        "close < hma_20" => {
            series_value(&snapshot.hma20, index).is_some_and(|hma| candle.close < hma)
        }
        "supertrend_up" => supertrend_direction(snapshot, index) == Some(TrendDirection::Up),
        "supertrend_down" => supertrend_direction(snapshot, index) == Some(TrendDirection::Down),
        "ichimoku_bullish" => series_value(&snapshot.ichimoku_tenkan, index)
            .zip(series_value(&snapshot.ichimoku_kijun, index))
            .is_some_and(|(tenkan, kijun)| tenkan > kijun),
        "ichimoku_bearish" => series_value(&snapshot.ichimoku_tenkan, index)
            .zip(series_value(&snapshot.ichimoku_kijun, index))
            .is_some_and(|(tenkan, kijun)| tenkan < kijun),
        "volume_above_avg" => series_value(&snapshot.volume_sma20, index)
            .is_some_and(|average| candle.volume > average),
        "close < bb_lower" => {
            series_value(&snapshot.bb_lower, index).is_some_and(|band| candle.close < band)
        }
        "close > bb_upper" => {
            series_value(&snapshot.bb_upper, index).is_some_and(|band| candle.close > band)
        }
        "close > keltner_upper" => {
            series_value(&snapshot.keltner_upper, index).is_some_and(|band| candle.close > band)
        }
        "close < keltner_lower" => {
            series_value(&snapshot.keltner_lower, index).is_some_and(|band| candle.close < band)
        }
        other => {
            let Some(comparison) = parse_numeric_comparison(other) else {
                return false;
            };
            metric_value(comparison.metric, candles, snapshot, index)
                .is_some_and(|observed| comparison.op.apply(observed, comparison.target))
        }
    }
}

/// Evaluates a validated strategy at one bar.
///
/// The precedence is the reference's: an exit hit returns `SELL` even when the
/// entry conditions also hold, then a full entry hit returns `BUY`, otherwise
/// `HOLD`. Bars before [`EVALUATION_WARMUP_BARS`] and bars past the end of the
/// series are always `HOLD`.
///
/// # Examples
///
/// ```
/// use ap_strategy::dsl::{ParsedYamlStrategy, evaluate_yaml_strategy_at_bar};
/// use ap_strategy::{IndicatorSnapshot, StrategySignal};
///
/// let strategy = ParsedYamlStrategy {
///     name: "demo".to_owned(),
///     description: String::new(),
///     entry_conditions: vec!["supertrend_up".to_owned()],
///     exit_conditions: vec!["supertrend_down".to_owned()],
///     risk_per_trade_pct: 1.0,
///     stop_loss_atr_mult: 2.0,
///     take_profit_rr: None,
///     trailing_stop_atr_mult: None,
///     cooldown_bars: 0,
///     warnings: Vec::new(),
/// };
/// let candles = Vec::new();
/// let snapshot = IndicatorSnapshot::from_candles(&candles);
/// assert_eq!(
///     evaluate_yaml_strategy_at_bar(&strategy, &candles, &snapshot, 0),
///     StrategySignal::Hold
/// );
/// ```
#[must_use]
pub fn evaluate_yaml_strategy_at_bar(
    strategy: &ParsedYamlStrategy,
    candles: &[Candle],
    snapshot: &IndicatorSnapshot,
    index: usize,
) -> StrategySignal {
    if index < EVALUATION_WARMUP_BARS || index >= candles.len() {
        return StrategySignal::Hold;
    }
    let exit_hit = strategy
        .exit_conditions
        .iter()
        .any(|condition| eval_single_condition(condition, candles, snapshot, index));
    if exit_hit {
        return StrategySignal::Sell;
    }
    let entry_hit = strategy
        .entry_conditions
        .iter()
        .all(|condition| eval_single_condition(condition, candles, snapshot, index));
    if entry_hit {
        return StrategySignal::Buy;
    }
    StrategySignal::Hold
}

/// The value of one aligned series at `index`, or `None` during warm-up.
fn series_value(series: &[Option<f64>], index: usize) -> Option<f64> {
    series.get(index).copied().flatten()
}

/// The Supertrend direction at `index`, if the snapshot has one.
fn supertrend_direction(snapshot: &IndicatorSnapshot, index: usize) -> Option<TrendDirection> {
    snapshot.supertrend_dir.get(index).copied().flatten()
}

/// The value of one numeric-comparison metric at `index`.
///
/// Every metric but `cci_20` is a member of [`IndicatorSnapshot`]. CCI is the
/// exception: no built-in strategy reads it, so the shared snapshot does not
/// carry it and it is computed here from the causal prefix `candles[..=index]`.
/// `ap_indicators::momentum::cci` is strictly causal, so the last value of the
/// prefix equals the value at `index` of the full series.
fn metric_value(
    metric: &str,
    candles: &[Candle],
    snapshot: &IndicatorSnapshot,
    index: usize,
) -> Option<f64> {
    let series: &[Option<f64>] = match metric {
        "rsi_14" => &snapshot.rsi14,
        "adx_14" => &snapshot.adx14,
        "stoch_k" => &snapshot.stoch_k,
        "mfi_14" => &snapshot.mfi14,
        "roc_12" => &snapshot.roc12,
        "macd_hist" => &snapshot.macd_hist,
        "cmf_20" => &snapshot.cmf20,
        "cci_20" => return cci_at(candles, index),
        _ => return None,
    };
    series_value(series, index)
}

/// CCI(20) at `index`, computed from the closed bars up to and including it.
///
/// `IndicatorSnapshot` does not carry CCI because none of the 14 built-in
/// strategies reads it, and `snapshot.rs` is outside this module's remit. CCI
/// is a finite-window indicator: the value at a bar depends only on that bar's
/// 20 typical prices, so passing the trailing 20-bar window to
/// `ap_indicators::momentum::cci` returns exactly the value the full series
/// would hold at `index`, at constant cost per bar and without duplicating the
/// indicator math.
fn cci_at(candles: &[Candle], index: usize) -> Option<f64> {
    const PERIOD: usize = 20;
    let end = index.checked_add(1)?;
    let start = end.checked_sub(PERIOD)?;
    let window = candles.get(start..end)?;
    ap_indicators::momentum::cci(window, PERIOD).pop().flatten()
}
