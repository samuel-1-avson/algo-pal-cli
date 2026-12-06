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
    decimal_as_f64(value.amount())
}

fn quantity_as_f64(value: ap_core::Qty) -> f64 {
    decimal_as_f64(value.amount())
}

/// Converts a decimal to f64.
///
/// For values with at most 12 fractional digits the native conversion is
/// correctly rounded and avoids a heap string; high-precision values use the
/// shortest round-trip text so the reference's IEEE double is reproduced. The
/// frozen FX series contains 16-digit prices, while the crypto series used by
/// the 1M-bar gate stays on the fast path.
fn decimal_as_f64(value: rust_decimal::Decimal) -> f64 {
    if value.scale() <= 12 {
        value.to_f64().unwrap_or(f64::NAN)
    } else {
        value.to_string().parse().unwrap_or(f64::NAN)
    }
}
