//! Numeric view over a closed [`ap_core::types::Candle`].
//!
//! Indicator math is dimensionless and uses `f64` in the reference. This view
//! is the single conversion boundary; prices and quantities stay exact in every
//! order, ledger, and account path.

use ap_core::types::Candle;
use num_traits::ToPrimitive;

/// OHLCV values converted to `f64` for indicator math.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CandleView {
    /// Opening price.
    pub open: f64,
    /// Highest price.
    pub high: f64,
    /// Lowest price.
    pub low: f64,
    /// Closing price.
    pub close: f64,
    /// Traded volume.
    pub volume: f64,
}

impl CandleView {
    /// Converts one exact candle into the numeric indicator view.
    #[must_use]
    pub fn from_candle(candle: &Candle) -> Self {
        Self {
            open: price_as_f64(candle.open),
            high: price_as_f64(candle.high),
            low: price_as_f64(candle.low),
            close: price_as_f64(candle.close),
            volume: quantity_as_f64(candle.volume),
        }
    }

    /// Converts a closed-candle series in input order.
    #[must_use]
    pub fn series(candles: &[Candle]) -> Vec<Self> {
        candles.iter().map(Self::from_candle).collect()
    }
}

fn price_as_f64(value: ap_core::Price) -> f64 {
    value.amount().to_f64().unwrap_or(f64::NAN)
}

fn quantity_as_f64(value: ap_core::Qty) -> f64 {
    value.amount().to_f64().unwrap_or(f64::NAN)
}
