//! What a condition of the DSL v1 asks, in words.
//!
//! The words say what [`super::eval`] computes: the periods are those of
//! [`crate::IndicatorSnapshot::from_candles`]. The reference has no such texts,
//! so they are no part of the parity contract.

use super::predicate::{is_valid_condition, normalize_condition};

/// Says what `condition` asks of a bar, or `None` when it is no condition of
/// the language.
///
/// # Examples
///
/// ```
/// use ap_strategy::dsl::explain_condition;
///
/// assert_eq!(
///     explain_condition("roc_12 > 0").as_deref(),
///     Some("the change of the close over 12 bars, in percent, is above 0")
/// );
/// assert_eq!(explain_condition("go_up"), None);
/// ```
#[must_use]
pub fn explain_condition(condition: &str) -> Option<String> {
    let condition = normalize_condition(condition);
    if !is_valid_condition(&condition) {
        return None;
    }
    let Some(at) = condition.find(['<', '>']) else {
        return state(&condition).map(str::to_owned);
    };
    let (left, rest) = condition.split_at(at);
    let (words, right) = [
        (">=", "is at least"),
        ("<=", "is at most"),
        (">", "is above"),
        ("<", "is below"),
    ]
    .into_iter()
    .find_map(|(sign, words)| rest.strip_prefix(sign).map(|right| (words, right.trim())))?;
    let left = value(left.trim())?;
    // A number stays as its author wrote it.
    let right = value(right).unwrap_or(right);
    Some(format!("{left} {words} {right}"))
}

/// A condition that is one word.
fn state(name: &str) -> Option<&'static str> {
    Some(match name {
        "supertrend_up" => "the Supertrend (10 bars, 3 average true ranges) points up",
        "supertrend_down" => "the Supertrend (10 bars, 3 average true ranges) points down",
        "ichimoku_bullish" => {
            "the Ichimoku conversion line (9 bars) is above the base line (26 bars)"
        }
        "ichimoku_bearish" => {
            "the Ichimoku conversion line (9 bars) is below the base line (26 bars)"
        }
        "volume_above_avg" => "the volume is above its average over 20 bars",
        _ => return None,
    })
}

/// One side of a comparison.
fn value(name: &str) -> Option<&'static str> {
    Some(match name {
        "close" => "the close",
        "ema_20" => "the exponential average of the closes over 20 bars",
        "ema_50" => "the exponential average of the closes over 50 bars",
        "hma_20" => "the Hull average of the closes over 20 bars",
        "vwap" => "the average price since the first loaded bar, weighted by volume",
        "bb_upper" => {
            "the upper Bollinger band (the average of 20 closes plus 2 standard deviations)"
        }
        "bb_lower" => {
            "the lower Bollinger band (the average of 20 closes minus 2 standard deviations)"
        }
        "keltner_upper" => {
            "the upper Keltner channel (the exponential average over 20 bars plus 2 average \
             true ranges)"
        }
        "keltner_lower" => {
            "the lower Keltner channel (the exponential average over 20 bars minus 2 average \
             true ranges)"
        }
        "rsi_14" => "the relative strength index over 14 bars (0 to 100)",
        "adx_14" => {
            "the average directional index over 14 bars (0 to 100: how strong a trend is, up or \
             down)"
        }
        "stoch_k" => "the stochastic %K over 14 bars (0 to 100)",
        "cci_20" => "the commodity channel index over 20 bars",
        "mfi_14" => "the money flow index over 14 bars (0 to 100)",
        "roc_12" => "the change of the close over 12 bars, in percent,",
        "macd_hist" => "the MACD histogram (12, 26, 9), in units of the price,",
        "cmf_20" => "the Chaikin money flow over 20 bars (-1 to 1)",
        _ => return None,
    })
}
